use super::super::thinking::cleanup_thinking_content;
use super::super::tool_detect::detect_json_tool_calls;
use super::super::{next_chunk_or_timeout_or_interrupt, StreamWait};
use crate::agent::tool_parser::{
    is_degenerate_final_output, parse_tool_calls, remove_tool_calls_from_response,
};
use crate::agent::types::{AgentEvent, AgentMessage};
use futures::Stream;
use std::pin::Pin;
use std::time::{Duration, Instant};

use super::state::*;
use super::*;

pub(super) enum StreamPhaseOutcome {
    Proceed,
    ContinueLoop,
    BreakLoop,
    ReturnEarly,
}

pub(super) fn run_stream_phase<'a>(
    rt: &'a mut ReactTurnState,
) -> Pin<Box<dyn Stream<Item = PhaseItem<StreamPhaseOutcome>> + Send + 'a>> {
    Box::pin(async_stream::stream! {
            // === PHASE 1: Stream initial response (thinking + content + tool calls) ===
            // Bounded `next()`: a zero-chunk stall (upstream LLM never yields)
            // force-breaks the round instead of hanging forever. The wait
            // is ALSO cancel-aware: on local backends the first-chunk wait
            // (slot queueing + prefill) can run a minute, and a user
            // cancel during it must not sit unprocessed until the first
            // token arrives (live 2026-10-19: 55s cancel latency, the
            // zombie request blocking the backend's only slot while every
            // retry queued behind it).
            loop {
                let result = match next_chunk_or_timeout_or_interrupt(
                    &mut rt.stream,
                    rt.safeguards.max_stream_duration,
                    rt.safeguards.interrupt_signal.as_ref(),
                )
                .await
                {
                    StreamWait::Chunk(Some(item)) => item,
                    // Stream ended (or stalled past max duration) —
                    // fall through to tool-call processing below.
                    StreamWait::Chunk(None) => break,
                    StreamWait::Interrupted => {
                        tracing::info!("Stream interrupted by user");
                        {
                            let mut state = rt.internal_state.write().await;
                            state.task_state.abandon_owned_operations_on_interrupt(
                                &rt.stream_owner,
                                "user interrupt during stream wait",
                            );
                        }
                        yield PhaseItem::Event(AgentEvent::content("\n\n[Interrupted]"));
                        let end_ev = {
                            let mut state = rt.internal_state.write().await;
                            let reason =
                                crate::agent::task_continuity::StreamEndReason::Interrupted;
                            let goal = state.task_state.system_goal_status();
                            state.stamp_final_goal_on_last_assistant(goal, reason);
                            AgentEvent::final_end(&state.task_state, reason, None)
                        };
                        yield PhaseItem::Event(end_ev);
                        yield PhaseItem::Done(StreamPhaseOutcome::ReturnEarly);
                        return;
                    }
                };
                if rt.first_chunk_at.is_none() {
                    rt.first_chunk_at = Some(Instant::now());
                }
                let elapsed = rt.stream_start.elapsed();

                // Check timeout with early warning at 80% of max duration
                let timeout_threshold = rt.safeguards.max_stream_duration;
                let warning_threshold = timeout_threshold.mul_f32(0.8);

                if elapsed > timeout_threshold {
                    tracing::warn!("Stream timeout ({:?} elapsed, max: {:?}), forcing completion", elapsed, timeout_threshold);
                    // Don't break here - let tool calls be processed
                    // Just log the timeout and continue to check for tool calls
                    if rt.tool_calls_detected {
                        tracing::debug!("Timeout with tool calls detected, proceeding to execution");
                        break;
                    } else {
                        yield PhaseItem::Event(AgentEvent::error(format!("Request timeout ({:.1}s elapsed), completing processing...", elapsed.as_secs_f64())));
                        break;
                    }
                } else if elapsed > warning_threshold && !rt.timeout_warned {
                    tracing::warn!("Stream approaching timeout ({:.1}s elapsed, max: {:.1}s)", elapsed.as_secs_f64(), timeout_threshold.as_secs_f64());
                    yield PhaseItem::Event(AgentEvent::warning(format!("Response is taking longer ({:.1}s elapsed), please wait...", elapsed.as_secs_f64())));
                    rt.timeout_warned = true;
                }

                // Special warning for extended thinking with no content.
                // Timed from the FIRST CHUNK, not stream start: the
                // queue+prefill wait before it is backend latency, not
                // the model thinking (live 2026-10-19: this fired during
                // a 42s slot-queue wait with zero tokens generated).
                let generating_elapsed =
                    rt.first_chunk_at.map(|t| t.elapsed()).unwrap_or_default();
                if rt.has_thinking && !rt.has_content
                    && generating_elapsed > Duration::from_secs(60)
                    && !rt.long_thinking_warned
                {
                    tracing::warn!("Extended thinking detected ({:.1}s) with no content yet", generating_elapsed.as_secs_f64());
                    yield PhaseItem::Event(AgentEvent::warning("The model is performing deep thinking, this may take longer...".to_string()));
                    rt.long_thinking_warned = true;
                }

                // Check for interrupt signal
                // We clone the value to avoid holding the guard across await
                let is_interrupted = rt.safeguards.interrupt_signal.as_ref().map(|rx| *rx.borrow()).unwrap_or(false);
                if is_interrupted {
                    tracing::info!("Stream interrupted by user");
                    {
                        let mut state = rt.internal_state.write().await;
                        state.task_state.abandon_owned_operations_on_interrupt(
                            &rt.stream_owner,
                            "user interrupt",
                        );
                    }
                    yield PhaseItem::Event(AgentEvent::content("\n\n[Interrupted]"));
                    let end_ev = {
                        let mut state = rt.internal_state.write().await;
                        let reason =
                            crate::agent::task_continuity::StreamEndReason::Interrupted;
                        let goal = state.task_state.system_goal_status();
                        state.stamp_final_goal_on_last_assistant(goal, reason);
                        AgentEvent::final_end(&state.task_state, reason, None)
                    };
                    yield PhaseItem::Event(end_ev);
                    yield PhaseItem::Done(StreamPhaseOutcome::ReturnEarly);
                    return;
                }

                // === KEEPALIVE: Send heartbeat if no events for too long ===
                if rt.last_event_time.elapsed() > rt.safeguards.heartbeat_interval {
                    yield PhaseItem::Event(AgentEvent::heartbeat());
                    rt.last_event_time = Instant::now();
                }

                // === PROGRESS: Send progress update during long operations ===
                if rt.last_progress_time.elapsed() > rt.safeguards.progress_interval {
                    let stage_name = if rt.has_thinking && !rt.has_content {
                        "thinking"
                    } else if rt.tool_calls_detected {
                        "executing"
                    } else {
                        "generating"
                    };
                    let elapsed_ms = elapsed.as_millis() as u64;
                    yield PhaseItem::Event(AgentEvent::progress(
                        format!("{}...", match stage_name {
                            "thinking" => "Thinking",
                            "executing" => "Executing tools",
                            _ => "Generating response",
                        }),
                        stage_name,
                        elapsed_ms
                    ));
                    rt.last_progress_time = Instant::now();
                }

                match result {
                    Ok((text, is_thinking)) => {
                        if text.is_empty() {
                            continue;
                        }

                        // === SAFEGUARD: Repetition detection ===
                        rt.recent_chunks.push(text.clone());
                        if rt.recent_chunks.len() > RECENT_CHUNK_WINDOW {
                            rt.recent_chunks.remove(0);
                        }

                        // NOTE: Per-chunk repetition detection removed — it caused false positives
                        // when the LLM legitimately discusses multiple devices/sensors and words
                        // like "温度", "传感器" appear many times in a normal analysis report.

                        if is_thinking {
                            // Track thinking start time
                            if rt.thinking_start_time.is_none() {
                                rt.thinking_start_time = Some(Instant::now());
                            }

                            // Check for thinking timeout
                            if let Some(start) = rt.thinking_start_time {
                                let thinking_elapsed = start.elapsed();
                                if thinking_elapsed > Duration::from_secs(THINKING_TIMEOUT_SECS) && !rt.thinking_timeout_warned {
                                    tracing::warn!(
                                        "Thinking timeout detected ({:.1}s elapsed). Model may be stuck in thinking loop.",
                                        thinking_elapsed.as_secs_f64()
                                    );
                                    yield PhaseItem::Event(AgentEvent::warning(
                                        "The model is taking longer than expected to think. This may indicate a complex query or the model getting stuck. Please wait...".to_string()
                                    ));
                                    rt.thinking_timeout_warned = true;
                                }

                                // Hard abort: a pure-thinking stall in THIS
                                // stream (see THINKING_STALL_ABORT_SECS).
                                // The gate excludes any stream that has
                                // produced content or a tool call — only a
                                // wedged think-loop reaches this. Breaks the
                                // chunk-consume loop; the empty buffer then
                                // flows into the empty-content no-thinking
                                // retry below, so the turn still answers.
                                if !rt.has_content
                                    && !rt.tool_calls_detected
                                    && (thinking_elapsed
                                        > Duration::from_secs(THINKING_STALL_ABORT_SECS)
                                        || rt.thinking_content.chars().count()
                                            > THINKING_STALL_ABORT_CHARS)
                                {
                                    tracing::warn!(
                                        elapsed_secs = thinking_elapsed.as_secs(),
                                        thinking_chars =
                                            rt.thinking_content.chars().count(),
                                        "Thinking-only stall: aborting the stream, falling through to the no-thinking retry"
                                    );
                                    yield PhaseItem::Event(AgentEvent::warning(
                                        "The model is stuck in a thinking loop — cutting it off and retrying without thinking. / 模型陷入思考循环，正在切断并以禁用思考的方式重试。".to_string()
                                    ));
                                    break;
                                }
                            }

                            // No thinking limit - let the model think as much as needed
                            // First, add the new text to thinking content
                            rt.thinking_content.push_str(&text);
                            rt.has_thinking = true;

                            // === IMPORTANT: Check for tool calls BEFORE yielding thinking event ===
                            // Some models (like qwen3-vl:2b) output tool calls within thinking field
                            // We need to detect and extract them BEFORE sending to frontend
                            let mut text_to_yield = text.clone();
                            let thinking_with_new = rt.thinking_content.as_str();
                            let mut had_tool_calls = false;

                            // Check for XML tool calls in thinking: <tool_calls>...</tool_calls>
                            if let Some(tool_start) = thinking_with_new.find("<tool_calls>") {
                                if let Some(rel_end) = thinking_with_new[tool_start..].find("</tool_calls>") {
                                    let tool_end = tool_start + rel_end;
                                    let tool_content = thinking_with_new[tool_start..tool_end + 13].to_string();

                                    // Parse the tool calls from thinking
                                    if let Ok((_, calls)) = parse_tool_calls(&tool_content) {
                                        if !calls.is_empty() {
                                            rt.tool_calls_detected = true;
                                            rt.tool_calls.extend(calls);
                                            had_tool_calls = true;
                                            // Remove tool calls from thinking content
                                            rt.thinking_content = format!("{}{}", &thinking_with_new[..tool_start], &thinking_with_new[tool_end + 13..]);
                                            // Don't yield tool call XML as thinking content
                                            text_to_yield = String::new();
                                            tracing::debug!("Extracted {} tool calls from thinking content", rt.tool_calls.len());
                                        }
                                    }
                                }
                            }
                            // Also check for JSON tool calls in thinking
                            else if let Some((json_start, tool_json, remaining)) = detect_json_tool_calls(thinking_with_new) {
                                if let Ok((_, calls)) = parse_tool_calls(&tool_json) {
                                    if !calls.is_empty() {
                                        rt.tool_calls_detected = true;
                                        rt.tool_calls.extend(calls);
                                        had_tool_calls = true;
                                        // Remove tool calls from thinking content
                                        rt.thinking_content = format!("{}{}", &thinking_with_new[..json_start], remaining);
                                        // Don't yield tool call JSON as thinking content
                                        text_to_yield = String::new();
                                        tracing::debug!("Extracted {} JSON tool calls from thinking content", rt.tool_calls.len());
                                    }
                                }
                            }

                            // Only yield non-empty thinking content (without tool calls)
                            if !text_to_yield.is_empty() {
                                yield PhaseItem::Event(AgentEvent::thinking(text_to_yield));
                            } else if had_tool_calls {
                                // If we had tool calls but no other thinking content, yield empty thinking
                                // to ensure the frontend knows thinking phase is happening
                                yield PhaseItem::Event(AgentEvent::thinking(String::new()));
                            }
                            rt.last_event_time = Instant::now();
                            continue;
                        }

                        // content: need to check for tool calls
                        rt.has_content = true;
                        rt.last_event_time = Instant::now();

                        if rt.safeguards.max_content_length != usize::MAX
                            && rt.content_before_tools.len() + rt.buffer.len() + text.len() > rt.safeguards.max_content_length
                        {
                            tracing::warn!("Content exceeded max length ({}), stopping stream", rt.safeguards.max_content_length);
                            yield PhaseItem::Event(AgentEvent::error("Response too long - content limit reached".to_string()));
                            break;
                        }

                        // Add text to buffer
                        rt.buffer.push_str(&text);

                        // Check for tool calls in buffer (support both XML and JSON formats)
                        // Try JSON format first: [{"name": "tool", "arguments": {...}}]
                        let json_tool_check = detect_json_tool_calls(&rt.buffer);
                        if let Some((json_start, tool_json, _remaining)) = json_tool_check {
                            // Found JSON tool calls - only yield content NOT already yielded
                            if json_start > rt.yielded_up_to {
                                let new_content = &rt.buffer[rt.yielded_up_to..json_start];
                                if !new_content.is_empty() {
                                    rt.content_before_tools.push_str(new_content);
                                    yield PhaseItem::Event(AgentEvent::content(new_content));
                                }
                            }
                            // Still track ALL content before tools for memory saving
                            let before_tool = &rt.buffer[..json_start];
                            if before_tool.len() > rt.content_before_tools.len() {
                                rt.content_before_tools = before_tool.to_string();
                            }

                            // Parse the JSON tool calls
                            if let Ok((_, calls)) = parse_tool_calls(&tool_json) {
                                if !calls.is_empty() {
                                    rt.tool_calls_detected = true;
                                    rt.tool_calls.extend(calls);
                                }
                            }

                            // Discard remaining content after embedded tool calls.
                            // Models often fabricate tool results after outputting JSON tool calls
                            // in text — these hallucinated results should not be shown to the user.
                            // The real results will come from actual tool execution.
                            rt.buffer.clear();
                            rt.yielded_up_to = 0;
                        } else {
                            // No JSON tool calls detected - check for XML format
                            if let Some(tool_start) = rt.buffer.find("<tool_calls>") {
                                // Only yield content NOT already yielded
                                if tool_start > rt.yielded_up_to {
                                    let new_content = &rt.buffer[rt.yielded_up_to..tool_start];
                                    if !new_content.is_empty() {
                                        rt.content_before_tools.push_str(new_content);
                                        yield PhaseItem::Event(AgentEvent::content(new_content));
                                    }
                                }
                                let before_tool = &rt.buffer[..tool_start];
                                if before_tool.len() > rt.content_before_tools.len() {
                                    rt.content_before_tools = before_tool.to_string();
                                }

                                if let Some(rel_end) = rt.buffer[tool_start..].find("</tool_calls>") {
                                    let tool_end = tool_start + rel_end;
                                    let tool_content = rt.buffer[tool_start..tool_end + 13].to_string();
                                    // Discard remaining content after XML tool calls (same reason as JSON)
                                    rt.buffer.clear();
                                    rt.yielded_up_to = 0;

                                    if let Ok((_, calls)) = parse_tool_calls(&tool_content) {
                                        if !calls.is_empty() {
                                            rt.tool_calls_detected = true;
                                            rt.tool_calls.extend(calls);
                                        }
                                    }
                                }
                            } else {
                                // Check if buffer might contain the START of a JSON tool call.
                                // Hold back suspicious content to prevent partial JSON
                                // from being yielded before the full JSON is detected.
                                let might_be_json_start = rt.buffer.ends_with("[{")
                                    || rt.buffer.ends_with("{\"")
                                    || rt.buffer.ends_with("\"name\"")
                                    || rt.buffer.ends_with("```")
                                    || rt.buffer.ends_with("```json")
                                    || (rt.buffer.contains("[{\"name") && !rt.buffer.contains("]}"))
                                    || (rt.buffer.contains("{\"name\"") && !rt.buffer.contains("}]}"))
                                    // Nudge/redirect round: the model was ordered to
                                    // answer with a JSON array — a leading `[` is
                                    // suspicious even before anything else arrives.
                                    || (rt.round_forces_tool_array_guard
                                        && rt.buffer.trim_start().starts_with('['));

                                if might_be_json_start {
                                    // Don't yield yet — wait for more chunks to determine
                                    // if this is a tool call JSON or normal text.
                                    // Find the earliest suspicious position
                                    let suspicious_pos = {
                                        let mut pos = rt.buffer.len();
                                        if let Some(p) = rt.buffer.rfind("[{") { pos = pos.min(p); }
                                        if let Some(p) = rt.buffer.rfind("{\"") { pos = pos.min(p); }
                                        if let Some(p) = rt.buffer.rfind("```") { pos = pos.min(p); }
                                        if rt.round_forces_tool_array_guard
                                            && rt.buffer.trim_start().starts_with('[')
                                        {
                                            if let Some(p) = rt.buffer.find('[') { pos = pos.min(p); }
                                        }
                                        pos
                                    };
                                    if suspicious_pos > rt.yielded_up_to {
                                        let safe_content = &rt.buffer[rt.yielded_up_to..suspicious_pos];
                                        if !safe_content.is_empty() {
                                            rt.content_before_tools.push_str(safe_content);
                                            yield PhaseItem::Event(AgentEvent::content(safe_content));
                                        }
                                        rt.yielded_up_to = suspicious_pos;
                                    }
                                } else if !text.is_empty() {
                                    // Safe to yield — no JSON pattern detected
                                    yield PhaseItem::Event(AgentEvent::content(text.clone()));
                                    rt.yielded_up_to = rt.buffer.len();
                                }
                                if !rt.tool_calls_detected
                                    && !text.is_empty()
                                    && rt.buffer.len() >= 256
                                    && rt.buffer.len().saturating_sub(rt.last_loop_check_bytes) >= 96
                                {
                                    rt.last_loop_check_bytes = rt.buffer.len();
                                    if neomind_llm_loop::narration_guard::is_repetitive_output_loop(&rt.buffer) {
                                        tracing::warn!(
                                            round = rt.tool_iteration_count + 1,
                                            bytes = rt.buffer.len(),
                                            chars = rt.buffer.chars().count(),
                                            "Mid-stream repetitive prose loop detected — aborting stream early"
                                        );
                                        rt.stream_loop_aborted = true;
                                        // Drop the active HTTP response stream immediately so single-slot
                                        // backends (RK1828 NPU / llama-server) cancel decoding before any
                                        // follow-up foreshadow_continue or summary call opens a new request.
                                        rt.stream = Box::pin(futures::stream::empty());
                                        break;
                                    }
                                }
                            }
                        }
                    }
                    Err(e) => {
                        tracing::error!("Stream error: {}", e);
                        rt.stream_aborted_on_error = true;
                        yield PhaseItem::Event(AgentEvent::error(format!("Stream error: {}", e)));
                        // Drop any superseded transient bare-promise narration so a stream
                        // failure never leaves discarded narration or duplicate assistant messages.
                        {
                            let mut state = rt.internal_state.write().await;
                            if let Some(prev) = rt.transient_guard_assistant.take() {
                                state.pop_trailing_transient_assistant(&prev);
                            }
                        }
                        // Save partial response on error to maintain conversation context
                        // This prevents the next message from having incomplete context
                        if !rt.buffer.is_empty() || !rt.content_before_tools.is_empty() || !rt.thinking_content.is_empty() {
                            let partial_content = if rt.content_before_tools.is_empty() {
                                rt.buffer.clone()
                            } else {
                                rt.content_before_tools.clone()
                            };
                            // Don't persist incomplete tool-call JSON — it would poison the
                            // next turn's context (the LLM sees its own malformed JSON as a
                            // prior assistant message). Only save when it looks like real
                            // content, i.e. not a truncated {/[ fragment with tool markers.
                            let looks_incomplete_tool_json = {
                                let t = partial_content.trim();
                                (t.starts_with('{') || t.starts_with('['))
                                    && (t.contains("\"name\"")
                                        || t.contains("\"arguments\"")
                                        || t.contains("\"tool\""))
                                    && !(t.ends_with('}') || t.ends_with(']'))
                            };
                            if looks_incomplete_tool_json {
                                tracing::warn!(
                                    "Stream error with incomplete tool-call JSON in buffer ({} chars) \
                                     — not persisting to avoid context poisoning",
                                    partial_content.len()
                                );
                            } else {
                                let sanitized_partial =
                                    neomind_llm_loop::narration_guard::trim_repetitive_loop_tail(
                                        &remove_tool_calls_from_response(&partial_content),
                                    );
                                if !sanitized_partial.trim().is_empty() || !rt.thinking_content.is_empty() {
                                    let partial_msg = if !rt.thinking_content.is_empty() {
                                        let cleaned_thinking = cleanup_thinking_content(&rt.thinking_content);
                                        AgentMessage::assistant_with_thinking(&sanitized_partial, &cleaned_thinking)
                                            .with_raw_thinking(&rt.thinking_content)
                                    } else {
                                        AgentMessage::assistant(&sanitized_partial)
                                    };
                                    rt.internal_state.write().await.push_message(partial_msg);
                                    tracing::debug!(
                                        "Saved partial response on error: {} chars content, {} chars thinking",
                                        sanitized_partial.len(),
                                        rt.thinking_content.len()
                                    );
                                }
                            }
                        }
                        yield PhaseItem::Done(StreamPhaseOutcome::BreakLoop);
                        return;
                    }
                }
            }

            if let Some(prompt_tokens) = rt.llm_interface.peek_last_prompt_tokens().await {
                // Invalid (0/MAX) meters stay on last_prompt_tokens for End,
                // but must not paint the context ring as a real bill.
                if neomind_core::plausible_prompt_token_meter(prompt_tokens) {
                    // S3-3: fold measured prompt_eval into EWMA, then emit a
                    // calibrated breakdown that never exceeds measured total.
                    rt.llm_interface
                        .observe_prompt_calibration(prompt_tokens)
                        .await;
                    let (system_prompt_tokens, tool_tokens) = rt.llm_interface
                        .calibrated_context_breakdown(prompt_tokens, rt.has_user_images)
                        .await;
                    yield PhaseItem::Event(AgentEvent::ContextUsage {
                        prompt_tokens,
                        system_prompt_tokens,
                        tool_tokens,
                        max_context_tokens: rt.llm_interface.max_context_length().await,
                    });
                }
            }

            let structured_stream_calls = rt.llm_interface.take_last_stream_tool_calls().await;
            if !structured_stream_calls.is_empty() {
                rt.tool_calls_detected = true;
                for tc in structured_stream_calls {
                    if !rt.tool_calls.iter().any(|existing| {
                        existing.id == tc.id
                            && existing.name == tc.name
                            && existing.arguments == tc.arguments
                    }) {
                        rt.tool_calls.push(tc);
                    }
                }
                if !rt.buffer.is_empty() && rt.yielded_up_to < rt.buffer.len() {
                    let remaining = rt.buffer[rt.yielded_up_to..].to_string();
                    rt.yielded_up_to = rt.buffer.len();
                    if !remaining.trim().is_empty() {
                        rt.content_before_tools.push_str(&remaining);
                        yield PhaseItem::Event(AgentEvent::content(remaining));
                    }
                } else if rt.content_before_tools.is_empty() && !rt.buffer.is_empty() {
                    rt.content_before_tools = rt.buffer.clone();
                }
            }

            let saw_finish_length = matches!(
                rt.llm_interface.take_last_finish_reason().await,
                Some(neomind_core::llm::backend::FinishReason::Length)
            );
            let trunc_budget = super::super::turn_policy::TurnBudget {
                iteration: rt.tool_iteration_count,
                max_iterations: MAX_TOOL_ITERATIONS,
                wall_clock_exhausted: rt.turn_started_at.elapsed() >= rt.turn_wall_clock_budget,
                truncation_retries: rt.truncation_retries,
                max_truncation_retries: 1,
                narration_nudges: rt.narration_nudges,
                max_narration_nudges: NARRATION_NUDGE_MAX,
                foreshadow_continues: rt.foreshadow_continues,
                max_foreshadow_continues: FORESHADOW_CONTINUE_MAX,
                consecutive_foreshadow_stalls: rt.consecutive_foreshadow_stalls,
                device_onboarding_redirects: rt.device_onboarding_redirects,
                max_device_onboarding_redirects: DEVICE_ONBOARDING_REDIRECT_MAX,
                agent_conclusion_redirect_sent: rt.agent_conclusion_redirect_sent,
                forced_continue_max: FORCED_CONTINUE_MAX,
            };
            let trunc_policy = super::super::turn_policy::GuardPolicy {
                behavioral_guards: rt.behavioral_guards,
                guards_disabled: rt.guards_disabled,
                no_execution_requested: rt.no_execution_requested,
                greeting_input: rt.greeting_input,
                native_tools: rt.llm_interface.supports_native_tools().await,
                prefers_chinese: crate::agent::text_prefers_chinese(&rt.user_message),
                task_state_primary_signal: true,
            };
            if saw_finish_length && !rt.tool_calls_detected {
                rt.incomplete_tool_json = true;
            }
            if let Some(super::super::turn_policy::NextAction::RecoverTruncated { directive }) =
                super::super::turn_policy::decide_truncation_recovery(
                    saw_finish_length,
                    rt.tool_calls_detected,
                    rt.yielded_up_to,
                    rt.buffer.trim().chars().count(),
                    &trunc_budget,
                    &trunc_policy,
                )
            {
                rt.truncation_retries += 1;
                tracing::warn!(
                    round = rt.tool_iteration_count + 1,
                    "Stream hit finish_reason=length with no valid tool calls — retrying once concisely"
                );
                yield PhaseItem::Event(AgentEvent::progress(
                    "Retrying after truncated response...".to_string(),
                    "executing",
                    0,
                ));
                rt.tool_iteration_count += 1;
                rt.truncation_retry_pending = Some(directive.to_string());
                rt.incomplete_tool_json = false;
                yield PhaseItem::Event(AgentEvent::TransientIntermediateEnd);
                yield PhaseItem::Done(StreamPhaseOutcome::ContinueLoop);
                return;
            }

            // Release any held-back content if it turned out NOT to be a tool call.
            // If tool_calls_detected is true, the held content IS part of the tool call JSON
            // and should be discarded (it will not be displayed).
            if !rt.tool_calls_detected && rt.yielded_up_to < rt.buffer.len() {
                let remaining = &rt.buffer[rt.yielded_up_to..];
                // Filter out incomplete tool call JSON patterns that leaked through
                // (happens when LLM hits max_tokens mid-tool-call or stream ends abruptly)
                let should_suppress = remaining.trim_start().starts_with('[')
                    && (remaining.contains("\"name\"") || remaining.contains("\"arguments\""))
                    && !remaining.trim_end().ends_with(']');
                // Nudge round whose ENTIRE output is a bare empty JSON
                // container: the model complied with "output the tool
                // calls" literally (live 2026-10-20: `[]` on screen after
                // a complete answer). Suppress it here — the post-nudge
                // degenerate guard near the final save restores the
                // pre-nudge narration as the turn's reply.
                let degenerate_nudge_output =
                    rt.round_is_nudge && is_degenerate_final_output(remaining);
                if degenerate_nudge_output {
                    rt.guard_ledger.record(
                        super::super::guard::GuardKind::DegenerateSuppressed,
                        super::super::guard::GuardOutcome::Fired,
                        rt.tool_iteration_count + 1,
                        "bare_empty_container",
                    );
                    tracing::warn!(
                        len = remaining.len(),
                        "Nudge round produced only a bare empty JSON container — suppressing display; the pre-nudge narration will be restored as the final reply"
                    );
                } else if !remaining.is_empty() && !should_suppress {
                    rt.content_before_tools.push_str(remaining);
                    yield PhaseItem::Event(AgentEvent::content(remaining));
                } else if should_suppress {
                    tracing::warn!(
                        "Detected incomplete tool call JSON ({} chars) — LLM stopped mid-output. \
                         Will trigger summary to guide next step.",
                        remaining.len()
                    );
                    rt.incomplete_tool_json = true;
                }
                rt.yielded_up_to = rt.buffer.len();
            }


        yield PhaseItem::Done(StreamPhaseOutcome::Proceed);
    })
}

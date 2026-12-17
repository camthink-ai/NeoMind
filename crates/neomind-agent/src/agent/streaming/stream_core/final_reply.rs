use super::super::dedup::deduplicate_tool_results;
use super::super::result_format::format_tool_results;
use super::super::thinking::cleanup_thinking_content;
use super::super::{StreamWait, next_chunk_or_timeout_or_interrupt};
use crate::agent::tool_parser::{parse_tool_calls, remove_tool_calls_from_response};
use crate::agent::types::{AgentEvent, AgentInternalState, AgentMessage};
use crate::llm::LlmInterface;
use futures::Stream;
use std::pin::Pin;
use std::sync::Arc;

use super::state::ReactTurnState;
use super::tool_commit::ToolLoopEndInfo;
use super::*;

pub(super) fn run_tool_loop_end<'a>(
    rt: &'a mut ReactTurnState,
    info: ToolLoopEndInfo,
) -> Pin<Box<dyn Stream<Item = PhaseItem<()>> + Send + 'a>> {
    Box::pin(async_stream::stream! {
        let ToolLoopEndInfo {
            round_has_errors,
            force_summary,
            skill_exploration_exhausted,
        } = info;
                // === LOOP END: iteration limit or duplicate detected ===
                // The LLM will see tool results in history on the next turn.
                // Save final round thinking for persistence.
                let last_round = rt.display_round() as u32;
                if !rt.thinking_content.is_empty() {
                    let cleaned = cleanup_thinking_content(&rt.thinking_content);
                    rt.round_thinking_map.insert(last_round, cleaned.clone());
                    rt.all_rounds_thinking.push_str(&cleaned);
                }

                // Convert round maps to serde_json::Value for AgentMessage
                let round_thinking_val = if !rt.round_thinking_map.is_empty() {
                    Some(serde_json::to_value(&rt.round_thinking_map).unwrap_or(serde_json::Value::Null))
                } else {
                    None
                };
                let round_contents_val = if !rt.round_contents_map.is_empty() {
                    Some(serde_json::to_value(&rt.round_contents_map).unwrap_or(serde_json::Value::Null))
                } else {
                    None
                };

                // Fallback: try a summary call when the last round had errors,
                // OR when LLM didn't produce content before tools.
                // Without tool definitions, the model must output text instead of more tool calls.
                let deduped_results = deduplicate_tool_results(&rt.all_round_tool_results);
                // Only the LAST round's structured outcome decides the
                // summary prompt. Payload words ("error"/"invalid" as
                // device field names) are not failures; scanning all-round
                // text misclassified 30 successful reads as tool errors.
                let last_round_has_errors = round_has_errors;
                // The preamble "Let me check..." is NOT a final answer.
                // Force summary when tool errors exist, regardless of content_before_tools.
                // Chars, not bytes: `.len()` counted ~3 bytes per CJK
                // char, so a 100-char Chinese preamble (300 bytes) read
                // as a substantial answer and skipped the forced summary.
                let content_is_preamble =
                    rt.content_before_tools.trim().chars().count() < 200;

                if force_summary || rt.content_before_tools.is_empty() || (last_round_has_errors && content_is_preamble) {

                    // Notify user that we're generating a final response
                    if last_round_has_errors {
                        yield PhaseItem::Event(AgentEvent::progress(
                            "Generating final response...".to_string(),
                            "summarizing",
                            0,
                        ));
                    }

                    let mut final_content = String::new();
                    // Build compact history for the summary call. Even when the
                    // guide-exploration budget is exhausted the summary still
                    // sees this turn's (masked/compacted) tool results, so the
                    // reply can report what was actually found instead of being
                    // generated from the bare user message alone.
                    if skill_exploration_exhausted {
                        rt.llm_interface.clear_skill_context().await;
                    }
                    let summary_history: Vec<neomind_core::Message> = {
                        let mut state_guard = rt.internal_state.write().await;
                        let (compacted, _) = rt.turn_context.build_for_llm_with_masking(&mut state_guard, rt.effective_max, &rt.llm_interface);
                        crate::agent::types::agent_messages_to_core(&compacted)
                    };

                    // Detect whether tool results contain errors or turn halted to tailor the prompt
                    let has_errors = last_round_has_errors;
                    let is_halted = matches!(
                        rt.internal_state.read().await.task_state.status,
                        crate::agent::task_continuity::TaskStatus::Halted { .. }
                    );
                    let has_unverified_or_error =
                        has_errors || rt.has_unrecovered_tool_failure || is_halted;

                    let summary_base = if skill_exploration_exhausted {
                        super::super::guard::guide_exploration_brief().to_string()
                    } else if force_summary {
                        super::super::guard::forced_summary_prompt_for_state(
                            has_unverified_or_error,
                        )
                    } else if has_unverified_or_error {
                        "Some tool calls above returned errors. Answer using ONLY facts \
                        supported by successful tool results. NEVER fabricate, guess, or \
                        report outputs from failed tool calls as if they succeeded — \
                        explicitly state what failed or remains unverified and suggest what the \
                        user can do. Reply in the same language as the user. Do NOT output any tool calls — give a direct text response.".to_string()
                    } else {
                        "Based on the tool execution results in the conversation above, \
                        answer the user's question concisely. Reply in the same language as the user. Do NOT output any tool calls. \
                        If information that ONLY the user can provide is missing, ask ONE \
                        concise clarifying question instead of guessing.".to_string()
                    };
                    let summary_fact_block = if skill_exploration_exhausted {
                        None
                    } else {
                        rt.internal_state
                            .read()
                            .await
                            .task_state
                            .build_summary_goal_status_fact_block(
                                rt.current_turn_id,
                                rt.has_unrecovered_tool_failure || has_errors,
                            )
                    };
                    let running_bg = rt
                        .tools
                        .get("shell")
                        .and_then(|t| {
                            t.try_as_any()
                                .and_then(|a| a.downcast_ref::<crate::toolkit::shell::ShellTool>())
                                .map(|s| s.list_running_background_tasks())
                        })
                        .unwrap_or_default();
                    let mut summary_prompt = match summary_fact_block {
                        Some(block) => format!("{summary_base}\n\n{block}"),
                        None => summary_base,
                    };
                    if let Some(bg_note) = super::round_prep::format_running_bg_tasks_note(&running_bg, false) {
                        summary_prompt.push_str(&bg_note);
                    }

                    let summary_result = rt.llm_interface.chat_stream_summary_for_task(
                        rt.original_request_for_llm(),
                        &summary_prompt,
                        &summary_history,
                        false,
                    ).await;

                    let needs_summary_transient_reset = !rt.content_before_tools.is_empty();
                    let mut summary_emitted_transient = false;
                    let mut summary_loop_aborted = false;
                    let mut summary_interrupted = false;
                    // Buffer forced/halted summaries so unvalidated future-tense promises
                    // never stream live to the UI before post-generation validation runs.
                    let emit_summary_live = !skill_exploration_exhausted && !force_summary;

                    match summary_result {
                        Ok(sum_stream) => {
                            let mut stream = stream_filtered_summary(
                                Box::pin(sum_stream),
                                rt.safeguards.max_stream_duration,
                                rt.safeguards.interrupt_signal.clone(),
                                emit_summary_live,
                                true,
                                needs_summary_transient_reset,
                                "tool-phase summary",
                            );
                            while let Some(item) = futures::StreamExt::next(&mut stream).await {
                                match item {
                                    PhaseItem::Event(ev) => yield PhaseItem::Event(ev),
                                    PhaseItem::Done(out) => {
                                        final_content = out.raw_content;
                                        summary_emitted_transient = out.emitted_any;
                                        summary_loop_aborted = out.loop_aborted;
                                        summary_interrupted = out.interrupted;
                                    }
                                }
                            }
                        }
                        Err(e) => {
                            tracing::error!("Summary call failed: {}", e);
                        }
                    }

                    if skill_exploration_exhausted {
                        // Validate before display; the fallback is a last resort,
                        // not the normal wording of every guarded turn.
                        let cleaned_raw = remove_tool_calls_from_response(&final_content);
                        let cleaned = if summary_loop_aborted {
                            neomind_llm_loop::narration_guard::trim_repetitive_loop_tail_aborted(
                                &cleaned_raw,
                            )
                        } else {
                            neomind_llm_loop::narration_guard::trim_repetitive_loop_tail(
                                &cleaned_raw,
                            )
                        };
                        final_content = if super::super::guard::usable_exploration_reply(&cleaned) {
                            cleaned
                        } else {
                            super::super::guard::guide_exploration_reply_for_lang(
                                rt.session_prefers_chinese,
                            )
                            .to_string()
                        };
                        if needs_summary_transient_reset {
                            yield PhaseItem::Event(AgentEvent::TransientIntermediateEnd);
                        }
                        yield PhaseItem::Event(AgentEvent::content(final_content.clone()));
                    } else {
                        let clean_summary = |raw: &str, aborted: bool| -> String {
                            let stripped = remove_tool_calls_from_response(raw);
                            if aborted {
                                neomind_llm_loop::narration_guard::trim_repetitive_loop_tail_aborted(
                                    &stripped,
                                )
                            } else {
                                neomind_llm_loop::narration_guard::trim_repetitive_loop_tail(
                                    &stripped,
                                )
                            }
                        };
                        let mut cleaned_final = clean_summary(&final_content, summary_loop_aborted);
                        let strict_narration = force_summary || is_halted;
                        let mut needs_retry_or_fallback =
                            !is_acceptable_summary_for_mode(&cleaned_final, strict_narration);
                        if !summary_interrupted && needs_retry_or_fallback && force_summary {
                            let retry_instruction = format!(
                                "{summary_prompt}\n\nYour previous draft was rejected because it was empty, leaked tool syntax, or made a future-tense promise ('I will try...'). Output ONLY the direct final facts and failure/block status right now."
                            );
                            if let Ok(retry_stream) = rt
                                .llm_interface
                                .chat_stream_summary_for_task(
                                    rt.original_request_for_llm(),
                                    &retry_instruction,
                                    &summary_history,
                                    true,
                                )
                                .await
                            {
                                let mut stream = stream_filtered_summary(
                                    Box::pin(retry_stream),
                                    rt.safeguards.max_stream_duration,
                                    rt.safeguards.interrupt_signal.clone(),
                                    false,
                                    true,
                                    false,
                                    "tool-phase summary retry",
                                );
                                let mut retry_raw = String::new();
                                let mut retry_aborted = false;
                                let mut retry_interrupted = false;
                                while let Some(item) = futures::StreamExt::next(&mut stream).await {
                                    match item {
                                        PhaseItem::Event(ev) => yield PhaseItem::Event(ev),
                                        PhaseItem::Done(out) => {
                                            retry_raw = out.raw_content;
                                            retry_aborted = out.loop_aborted;
                                            retry_interrupted = out.interrupted;
                                        }
                                    }
                                }
                                if retry_interrupted {
                                    summary_interrupted = true;
                                    // Never persist the rejected Attempt-1 draft after interrupt.
                                    cleaned_final.clear();
                                } else {
                                    let retry_cleaned = clean_summary(&retry_raw, retry_aborted);
                                    if is_acceptable_summary_for_mode(&retry_cleaned, strict_narration)
                                    {
                                        cleaned_final = retry_cleaned;
                                        summary_loop_aborted = retry_aborted;
                                        needs_retry_or_fallback = false;
                                    }
                                }
                            }
                        }

                        if summary_interrupted {
                            if needs_retry_or_fallback {
                                cleaned_final.clear();
                            }
                            rt.stream_aborted_on_error = true;
                            final_content = cleaned_final;
                        } else if needs_retry_or_fallback {
                            final_content = build_halt_aware_fallback(
                                &deduped_results,
                                is_halted || has_unverified_or_error,
                                rt.session_prefers_chinese,
                            );
                            tracing::info!(
                                "Summary call rejected or empty (halted={}), using halt-aware fallback ({} chars)",
                                is_halted,
                                final_content.len()
                            );
                            if needs_summary_transient_reset || summary_emitted_transient {
                                yield PhaseItem::Event(AgentEvent::TransientIntermediateEnd);
                            }
                            yield PhaseItem::Event(AgentEvent::content(final_content.clone()));
                        } else if summary_loop_aborted
                            || cleaned_final != final_content.trim()
                            || !summary_emitted_transient
                        {
                            if needs_summary_transient_reset || summary_emitted_transient {
                                yield PhaseItem::Event(AgentEvent::TransientIntermediateEnd);
                            }
                            yield PhaseItem::Event(AgentEvent::content(cleaned_final.clone()));
                            final_content = cleaned_final;
                        } else {
                            final_content = cleaned_final;
                        }
                        tracing::info!(
                            "Summary call succeeded ({} chars)",
                            final_content.len()
                        );
                    }

                    // Save as assistant message with round metadata
                    let mut final_msg = AgentMessage::assistant(&final_content);
                    final_msg.thinking = if rt.all_rounds_thinking.is_empty() { None } else { Some(rt.all_rounds_thinking.clone()) };
                    final_msg.round_thinking = round_thinking_val;
                    final_msg.round_contents = round_contents_val;
                    let mut state = rt.internal_state.write().await;
                    if let Some(prev) = rt.transient_guard_assistant.take() {
                        state.pop_trailing_transient_assistant(&prev);
                    }
                    if !(summary_interrupted && final_content.trim().is_empty()) {
                        state.register_response(&final_content);
                        state.push_message(final_msg);
                    }
                } else {
                    // LLM produced some content before tools in this last round
                    // Clean and save it as the final response
                    let cleaned_content = neomind_llm_loop::narration_guard::trim_repetitive_loop_tail(
                        &remove_tool_calls_from_response(&rt.content_before_tools),
                    );
                    let mut final_msg = AgentMessage::assistant(&cleaned_content);
                    final_msg.thinking = if rt.all_rounds_thinking.is_empty() { None } else { Some(rt.all_rounds_thinking.clone()) };
                    final_msg.round_thinking = round_thinking_val;
                    final_msg.round_contents = round_contents_val;
                    let mut state = rt.internal_state.write().await;
                    if let Some(prev) = rt.transient_guard_assistant.take() {
                        state.pop_trailing_transient_assistant(&prev);
                    }
                    state.register_response(&cleaned_content);
                    state.push_message(final_msg);
                }

                tracing::debug!("ReAct loop completed after {} tool iterations", rt.tool_iteration_count + 1);

        yield PhaseItem::Done(());
    })
}

pub(super) async fn build_final_end_event(rt: &mut ReactTurnState) -> AgentEvent {
    rt.guard_ledger.emit_summary();

    // Read token usage from LLM interface (captured from Ollama backend stream)
    let prompt_tokens = rt.llm_interface.take_last_prompt_tokens().await;
    let usage = match prompt_tokens {
        Some(pt) => {
            // Calibration may already have consumed the paired raw
            // estimate at ContextUsage time — observe is a no-op then.
            rt.llm_interface.observe_prompt_calibration(pt).await;
            let (system_tokens, tool_tokens) = rt
                .llm_interface
                .calibrated_context_breakdown(pt, rt.has_user_images)
                .await;
            Some((pt, system_tokens, tool_tokens))
        }
        None => None,
    };
    // Unified End: system goal status + reason (never bare end()).
    // Stamp the same snapshot onto the turn's last assistant message
    // so history reload returns stored values as-is (no TaskState recompute).
    let mut state = rt.internal_state.write().await;
    let reason = if rt.stream_aborted_on_error {
        crate::agent::task_continuity::StreamEndReason::Error
    } else {
        match &state.task_state.status {
            crate::agent::task_continuity::TaskStatus::Halted { .. } => {
                crate::agent::task_continuity::StreamEndReason::CannotContinue
            }
            crate::agent::task_continuity::TaskStatus::Cancelled => {
                crate::agent::task_continuity::StreamEndReason::Cancelled
            }
            _ => crate::agent::task_continuity::StreamEndReason::Normal,
        }
    };
    let goal = state.task_state.system_goal_status();
    if !rt.stream_aborted_on_error {
        state.stamp_final_goal_on_last_assistant(goal, reason);
    }
    AgentEvent::final_end(&state.task_state, reason, usage)
}

/// Run a bounded tool-free summary/recovery call (`include_tools = false`)
/// over a compact tail of conversation history, popping any trailing transient
/// bare-promise message first so recovery never echoes or learns from an
/// unfulfilled promise turn.
#[allow(clippy::too_many_arguments)]
pub(super) async fn collect_tool_free_summary(
    llm_interface: &LlmInterface,
    internal_state: &Arc<tokio::sync::RwLock<AgentInternalState>>,
    turn_context: &super::super::context::TurnContext,
    effective_max: usize,
    max_non_system_msgs: usize,
    user_message: &str,
    summary_prompt: &str,
    transient_guard_assistant: &mut Option<String>,
    force_disable_thinking: bool,
    interrupt_signal: Option<&tokio::sync::watch::Receiver<bool>>,
) -> anyhow::Result<(String, String)> {
    let mut state_guard = internal_state.write().await;
    if let Some(prev) = transient_guard_assistant.take() {
        state_guard.pop_trailing_transient_assistant(&prev);
    }
    let keep_full_kv_history = llm_interface.supports_kv_preserving_summary().await;
    let retry_history: Vec<neomind_core::Message> = {
        let (context, _) =
            turn_context.build_for_llm_with_masking(&mut state_guard, effective_max, llm_interface);
        if keep_full_kv_history {
            crate::agent::types::agent_messages_to_core(&context)
        } else {
            let keep = context.len().saturating_sub(max_non_system_msgs);
            let selected: Vec<AgentMessage> = context
                .iter()
                .filter(|m| m.role == "system")
                .chain(context[keep..].iter().filter(|m| m.role != "system"))
                .cloned()
                .collect();
            crate::agent::types::agent_messages_to_core(&selected)
        }
    };
    drop(state_guard);

    const RETRY_IDLE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(120);
    const RETRY_TOTAL_BUDGET: std::time::Duration = std::time::Duration::from_secs(180);
    let retry_started = std::time::Instant::now();

    async fn run_summary_pass(
        llm_interface: &LlmInterface,
        user_message: &str,
        summary_prompt: &str,
        retry_history: &[neomind_core::Message],
        force_disable_thinking: bool,
        interrupt_signal: Option<&tokio::sync::watch::Receiver<bool>>,
        retry_started: std::time::Instant,
        idle_timeout: std::time::Duration,
        total_budget: std::time::Duration,
    ) -> anyhow::Result<(String, usize, bool, bool)> {
        let retry_stream = llm_interface
            .chat_stream_summary_for_task(
                user_message,
                summary_prompt,
                retry_history,
                force_disable_thinking,
            )
            .await
            .map_err(|e| anyhow::anyhow!("{e}"))?;

        let mut retry_content = String::new();
        let mut retry_thinking_chars = 0usize;
        let mut loop_check_bytes = 0usize;
        let mut summary_loop_aborted = false;
        let mut interrupted = false;
        let mut pin = Box::pin(retry_stream);
        loop {
            if retry_started.elapsed() >= total_budget {
                tracing::warn!(
                    chars_so_far = retry_content.chars().count(),
                    "Tool-free summary exceeded its total budget — using whatever arrived"
                );
                break;
            }
            let chunk =
                match next_chunk_or_timeout_or_interrupt(&mut pin, idle_timeout, interrupt_signal)
                    .await
                {
                    StreamWait::Chunk(Some(c)) => c,
                    StreamWait::Chunk(None) => break,
                    StreamWait::Interrupted => {
                        tracing::info!("Tool-free summary interrupted by cancel signal");
                        interrupted = true;
                        break;
                    }
                };
            match chunk {
                Ok((text, is_thinking)) => {
                    if is_thinking {
                        retry_thinking_chars += text.chars().count();
                    } else {
                        retry_content.push_str(&text);
                        if retry_content.len() >= 256
                            && retry_content.len().saturating_sub(loop_check_bytes) >= 96
                        {
                            loop_check_bytes = retry_content.len();
                            if neomind_llm_loop::narration_guard::is_repetitive_output_loop(
                                &retry_content,
                            ) {
                                tracing::warn!(
                                    "Mid-stream repetitive loop detected in tool-free summary retry — aborting early"
                                );
                                summary_loop_aborted = true;
                                break;
                            }
                        }
                    }
                }
                Err(e) => {
                    tracing::error!("Retry stream error: {}", e);
                    break;
                }
            }
        }
        Ok((
            retry_content,
            retry_thinking_chars,
            summary_loop_aborted,
            interrupted,
        ))
    }

    let (mut retry_content, retry_thinking_chars, mut summary_loop_aborted, interrupted) =
        run_summary_pass(
            llm_interface,
            user_message,
            summary_prompt,
            &retry_history,
            force_disable_thinking,
            interrupt_signal,
            retry_started,
            RETRY_IDLE_TIMEOUT,
            RETRY_TOTAL_BUDGET,
        )
        .await?;

    if !interrupted && retry_content.trim().is_empty() && retry_thinking_chars > 0 {
        tracing::warn!(
            retry_thinking_chars,
            force_disable_thinking,
            "Tool-free summary produced empty content while emitting thinking tokens"
        );
        if !force_disable_thinking
            && retry_started.elapsed() < RETRY_TOTAL_BUDGET
            && let Ok((fallback_content, _, fallback_aborted, _)) = run_summary_pass(
                llm_interface,
                user_message,
                summary_prompt,
                &retry_history,
                true,
                interrupt_signal,
                retry_started,
                RETRY_IDLE_TIMEOUT,
                RETRY_TOTAL_BUDGET,
            )
            .await
            && !fallback_content.trim().is_empty()
        {
            retry_content = fallback_content;
            summary_loop_aborted = fallback_aborted;
        }
    }

    let cleaned = match parse_tool_calls(&retry_content) {
        Ok((content, calls)) if !calls.is_empty() => {
            tracing::warn!(
                calls_count = calls.len(),
                "Tool-free summary still emitted tool JSON, stripping it"
            );
            content
        }
        _ => retry_content.clone(),
    };
    let cleaned = if summary_loop_aborted {
        neomind_llm_loop::narration_guard::trim_repetitive_loop_tail_aborted(&cleaned)
    } else {
        neomind_llm_loop::narration_guard::trim_repetitive_loop_tail(&cleaned)
    };
    Ok((cleaned, retry_content))
}

pub(super) struct FilteredSummaryOutcome {
    pub(super) raw_content: String,
    pub(super) emitted_any: bool,
    pub(super) loop_aborted: bool,
    pub(super) interrupted: bool,
}

pub(super) fn stream_filtered_summary(
    sum_stream: LlmChunkStream,
    max_stream_duration: std::time::Duration,
    interrupt_signal: Option<tokio::sync::watch::Receiver<bool>>,
    emit_enabled: bool,
    defer_leading_whitespace: bool,
    needs_transient_reset_on_first: bool,
    log_label: &'static str,
) -> Pin<Box<dyn Stream<Item = PhaseItem<FilteredSummaryOutcome>> + Send>> {
    Box::pin(async_stream::stream! {
        let mut raw_content = String::new();
        let mut emitted_any = false;
        let mut pending_ws = String::new();
        let mut loop_check_bytes = 0usize;
        let mut loop_aborted = false;
        let mut interrupted = false;
        let mut xml_filter = super::stream_phase::XmlToolStreamFilter::default();
        let mut pin = sum_stream;

        loop {
            let chunk = match next_chunk_or_timeout_or_interrupt(
                &mut pin,
                max_stream_duration,
                interrupt_signal.as_ref(),
            )
            .await
            {
                StreamWait::Chunk(Some(c)) => c,
                StreamWait::Chunk(None) => break,
                StreamWait::Interrupted => {
                    tracing::info!("{log_label} interrupted by cancel signal");
                    interrupted = true;
                    break;
                }
            };
            match chunk {
                Ok((text, is_thinking)) => {
                    if !is_thinking {
                        raw_content.push_str(&text);
                        let emit_text = xml_filter.push(&text);
                        if emit_enabled && !emit_text.is_empty() {
                            if defer_leading_whitespace && !emitted_any {
                                pending_ws.push_str(&emit_text);
                                if !pending_ws.trim().is_empty() {
                                    if needs_transient_reset_on_first {
                                        yield PhaseItem::Event(AgentEvent::TransientIntermediateEnd);
                                    }
                                    emitted_any = true;
                                    yield PhaseItem::Event(AgentEvent::content(std::mem::take(&mut pending_ws)));
                                }
                            } else {
                                emitted_any = true;
                                yield PhaseItem::Event(AgentEvent::content(emit_text));
                            }
                        }
                        if raw_content.len() >= 256
                            && raw_content.len().saturating_sub(loop_check_bytes) >= 96
                        {
                            loop_check_bytes = raw_content.len();
                            if neomind_llm_loop::narration_guard::is_repetitive_output_loop(&raw_content) {
                                tracing::warn!(
                                    "Mid-stream repetitive loop detected in {log_label} — aborting early"
                                );
                                loop_aborted = true;
                                break;
                            }
                        }
                    }
                }
                Err(e) => {
                    tracing::error!("{log_label} stream error: {}", e);
                    break;
                }
            }
        }

        if emit_enabled && !loop_aborted && !interrupted {
            let tail = xml_filter.flush();
            if !tail.is_empty() {
                if defer_leading_whitespace && !emitted_any {
                    pending_ws.push_str(&tail);
                    if !pending_ws.trim().is_empty() {
                        if needs_transient_reset_on_first {
                            yield PhaseItem::Event(AgentEvent::TransientIntermediateEnd);
                        }
                        emitted_any = true;
                        yield PhaseItem::Event(AgentEvent::content(std::mem::take(&mut pending_ws)));
                    }
                } else {
                    emitted_any = true;
                    yield PhaseItem::Event(AgentEvent::content(tail));
                }
            }
        }

        yield PhaseItem::Done(FilteredSummaryOutcome {
            raw_content,
            emitted_any,
            loop_aborted,
            interrupted,
        });
    })
}

pub(super) fn forced_summary_reject_reason(text: &str) -> Option<&'static str> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Some("empty");
    }
    if crate::agent::tool_parser::contains_pseudo_tool_call_leak(trimmed) {
        return Some("pseudo_tool_call_leak");
    }
    if crate::agent::is_narration_without_action(trimmed) {
        return Some("narration_without_action");
    }
    if crate::agent::tool_parser::is_degenerate_final_output(trimmed) {
        return Some("degenerate_final_output");
    }
    None
}

pub(super) fn is_acceptable_summary_for_mode(text: &str, strict_narration: bool) -> bool {
    let trimmed = text.trim();
    !trimmed.is_empty()
        && !crate::agent::tool_parser::contains_pseudo_tool_call_leak(trimmed)
        && (!strict_narration || !crate::agent::is_narration_without_action(trimmed))
        && !crate::agent::tool_parser::is_degenerate_final_output(trimmed)
}

pub(super) fn is_acceptable_forced_summary(text: &str) -> bool {
    is_acceptable_summary_for_mode(text, true)
}

fn build_halt_aware_fallback(
    deduped_results: &[(String, String)],
    halted_or_error: bool,
    prefer_chinese: bool,
) -> String {
    if !halted_or_error {
        return format_tool_results(deduped_results);
    }
    let header = if prefer_chinese {
        "任务因工具调用未取得有效进展或连续失败而停止，未能完成最终汇总。"
    } else {
        "Execution stopped after repeated unsuccessful tool attempts without reaching a verified result."
    };
    if deduped_results.is_empty() {
        return header.to_string();
    }
    let body = format_tool_results(deduped_results);
    format!("{header}\n\n{body}")
}

#[cfg(test)]
mod forced_summary_tests {
    use super::*;

    #[test]
    fn forced_summary_rejects_dangling_promise_and_builds_honest_halt_fallback() {
        assert!(!is_acceptable_forced_summary(
            "I'll try a different, reliable path to retrieve the device inventory."
        ));
        assert!(!is_acceptable_forced_summary(""));
        assert!(is_acceptable_forced_summary(
            "The command `neomind list` failed because `list` is not a valid top-level subcommand; use `neomind device list` instead."
        ));

        let fb_zh = build_halt_aware_fallback(&[], true, true);
        assert!(fb_zh.contains("停止"), "{fb_zh}");
        let fb_en = build_halt_aware_fallback(&[], true, false);
        assert!(fb_en.contains("Execution stopped"), "{fb_en}");
    }
}

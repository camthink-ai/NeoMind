use super::super::{next_chunk_or_timeout_or_interrupt, StreamWait};
use crate::agent::tool_parser::remove_tool_calls_from_response;
use crate::agent::types::{AgentEvent, AgentMessage};
use futures::Stream;
use std::pin::Pin;

use super::state::*;
use super::turn_prep::hard_budget_degrade_note;
use super::*;

pub(super) enum RoundPrepOutcome {
    Proceed,
    BreakLoop,
}

pub(super) fn run_round_prep<'a>(
    rt: &'a mut ReactTurnState,
) -> Pin<Box<dyn Stream<Item = PhaseItem<RoundPrepOutcome>> + Send + 'a>> {
    Box::pin(async_stream::stream! {
            rt.first_chunk_at = None;
            rt.long_thinking_warned = false;
            // Calls in THIS round whose (tool + arguments) signature has
            // not been seen yet this turn — the progress signal.
            rt.round_new_calls = 0;
            rt.guide_recovery_this_round = rt.guide_recovery_pending;
            rt.guide_recovery_pending = false;
            if rt.tool_iteration_count > 0 {
                tracing::debug!("Starting tool iteration round {}", rt.tool_iteration_count + 1);

                // For subsequent rounds, we need a new LLM call with tools enabled.
                // Use the same budget-managed context builder as the initial call.
                let mut state_guard = rt.internal_state.write().await;
                let mut pending_budget_note: Option<String> = None;

                let history_for_llm: Vec<neomind_core::Message> = {
                    // Build context with the same budget-managed context
                    // builder as the initial call. Outer builder may
                    // auto-recover once before marking drop.
                    let (compacted, outer_feedback_dropped) = rt.turn_context.build_for_llm_with_masking(&mut state_guard, rt.effective_max, &rt.llm_interface);
                    // Keep the per-turn skill dedupe honest: a guide whose body
                    // no longer reaches the model (compacted/evicted) must be
                    // re-served in full on the next `load`, not acked.
                    if !rt.guide_recovery_this_round {
                        rt.turn_loaded_skills.retain_visible(
                            &crate::toolkit::skill_tool::TurnLoadedSkills::visible_guide_keys(&compacted),
                        );
                    }
                    if outer_feedback_dropped {
                        // Tool-capable request follows: feed the assemble gate so tools
                        // are refused when the newest tool feedback was evicted (the inner
                        // selector cannot see the loss). At most one user-visible note
                        // per turn — the first-call case is noted before the loop.
                        rt.llm_interface.mark_history_window_dropped_latest_feedback();
                        if !rt.hard_budget_degrade_note_sent {
                            rt.hard_budget_degrade_note_sent = true;
                            let note = hard_budget_degrade_note().to_string();
                            rt.turn_system_notes.push(note.clone());
                            pending_budget_note = Some(note);
                        }
                    }
                    compacted.iter().map(|msg| {
                        if !rt.guide_recovery_this_round { return msg.to_core(); }
                        let mut clean = msg.clone();
                        if let Some(calls) = clean.tool_calls.as_mut() {
                            for call in calls {
                                if crate::tools::resolve_tool_name(&call.name) == "skill" { call.result = None; }
                            }
                        }
                        if clean.role == "tool" && clean.tool_call_name.as_deref() == Some("skill") {
                            clean.content = "Workflow guide already consulted; no new task evidence.".into();
                        }
                        clean.to_core()
                    }).collect::<Vec<_>>()
                };

                // Build context for subsequent rounds - tell LLM what happened before
                let recently_executed: Vec<&str> = rt.recently_executed_tools.iter().map(|s| s.as_str()).collect();
                drop(state_guard);
                if let Some(note) = pending_budget_note {
                    yield PhaseItem::Event(AgentEvent::system_note(note));
                }

                rt.round_is_nudge = rt.narration_nudge_pending.is_some();
                rt.round_forces_tool_array_guard = rt.round_is_nudge;
                let mut is_generic_tool_followup = false;
                let context_msg = if rt.guide_recovery_this_round {
                    super::super::guard::guide_recovery_directive().to_string()
                } else if let Some(trunc_retry) = rt.truncation_retry_pending.take() {
                    trunc_retry
                } else if let Some(nudge) = rt.narration_nudge_pending.take() {
                    // Foreshadow-continue retry: a pointed nudge replaces the
                    // generic round prompt so the model can't pattern-match
                    // its way around it.
                    nudge
                } else if recently_executed.is_empty() {
                    if rt.session_prefers_chinese {
                        format!(
                            "第 {} 轮处理：请使用中文思考并回复。如需调用多个工具，请在一次 JSON 数组中批量调用；若无需更多工具，请直接给出最终回答。",
                            rt.tool_iteration_count + 1
                        )
                    } else {
                        format!(
                            "Round {} of processing. Call ALL needed tools in ONE batch using JSON array format. Give the final response if no more tools needed.",
                            rt.tool_iteration_count + 1
                        )
                    }
                } else {
                    let executed_summary = if rt.recently_executed_commands.is_empty() {
                        recently_executed.iter()
                            .map(|s| format!("- {}", s))
                            .collect::<Vec<_>>()
                            .join("\n")
                    } else {
                        rt.recently_executed_commands.iter()
                            .map(|s| format!("- {}", s))
                            .collect::<Vec<_>>()
                            .join("\n")
                    };

                    let goal_fact_block = {
                        let state_guard = rt.internal_state.read().await;
                        state_guard
                            .task_state
                            .build_summary_goal_status_fact_block(
                                rt.current_turn_id,
                                rt.has_unrecovered_tool_failure,
                            )
                    };
                    let failure_guard = match goal_fact_block {
                        Some(block) => format!("\n\n{block}"),
                        None => String::new(),
                    };
                    let vision_available = rt.llm_interface
                        .is_vision_tool_exposed(
                            rt.has_user_images,
                            rt.tool_graph_bb.has_entity(crate::tool_graph::EntityKind::ImageUrl),
                        )
                        .await;

                    is_generic_tool_followup = true;
                    let tg_frontier_hint = if crate::tool_graph::is_enabled() {
                        crate::tool_graph::build_frontier_hint_for_turn(
                            &rt.user_message,
                            &mut rt.tool_graph_bb,
                            rt.tg_prior_tools,
                            vision_available,
                        )
                        .map(|h| format!("\n\n{h}"))
                        .unwrap_or_default()
                    } else {
                        String::new()
                    };
                    if rt.session_prefers_chinese {
                        format!(
                            "第 {} 轮处理（请保持与用户一致的中文回复；仅依据上方已有工具结果作答，若结果不足或搜索不可用请如实说明，切勿编造或重复无效搜索）。\n\n\
                            已执行的工具（结果见上方上下文）：\n{}\n\n\
                            请先判断：是否还需要更多工具，或已可直接回答？\n\
                            - 若上方工具结果已包含所需信息 → 立即给出最终中文回复，不要再重复调用工具。\n\
                            - 若缺少只有用户能提供的信息 → 在最终回复中简洁向用户确认一次，不要猜测或反复搜索。\n\
                            - 若原始目标尚未端到端完成（预期数据未返回或资源尚未可读）→ 立即执行下一步工具调用，仅列计划不算完成。\n\
                            - 若需要调用其他工具 → 在一次 JSON 数组中批量调用：[{{\"name\":\"tool\",\"arguments\":{{...}}}}]{}{}",
                            rt.tool_iteration_count + 1,
                            executed_summary,
                            failure_guard,
                            tg_frontier_hint
                        )
                    } else {
                        format!(
                            "Round {} of processing.\n\n\
                            Previously executed tools (results are in context above):\n{}\n\n\
                            STOP AND THINK: Do you need MORE tools, or can you answer from the results above?\n\
                            - If tools above already returned the data you need → give the final response NOW. Do NOT call them again.\n\
                            - If information that ONLY the user can provide is missing → ask ONE concise clarifying question in your final answer; do not guess and do not keep calling tools to search for it.\n\
                            - If the original goal is NOT yet verified end-to-end (expected data not returned, created resource not yet readable) → continue with the next tool call now — a plan alone is not a completed task.\n\
                            - If you need different tools → call them in ONE batch using JSON array: [{{\"name\":\"tool\",\"arguments\":{{...}}}}]\n\
                            - Repeat a read-only call only when fresh state is needed to verify progress; otherwise use the results already in context.{}{}",
                            rt.tool_iteration_count + 1,
                            executed_summary,
                            failure_guard,
                            tg_frontier_hint
                        )
                    }
                };

                tracing::debug!("Multi-round context: {}", context_msg);

                // Disable thinking for post-tool-execution rounds to preserve generation
                // budget for content output. Small thinking models (qwen3.5:2b) often
                // consume all num_predict tokens on thinking, leaving content=0.
                // Skip on RKNN3 append-only endpoints where flipping `enable_thinking`
                // alters `default_system` at token 3 and breaks KV tail reuse
                // (`neomind-rkllm-server` already bounds thinking via `--reasoning-budget`).
                let thinking_override = {
                    let current_thinking = rt.llm_interface.get_thinking_enabled().await;
                    if current_thinking == Some(true)
                        && !rt.llm_interface.is_rknn3_append_only().await
                    {
                        tracing::info!(
                            round = rt.tool_iteration_count + 1,
                            "Disabling thinking for post-tool round to preserve content budget"
                        );
                        Some(false)
                    } else {
                        None
                    }
                };

                let round_tool_choice = rt.forced_tool_choice_pending.take();
                let round_stream_result = if crate::tool_graph::is_enabled()
                    && rt.intent_tier == crate::tool_graph::IntentTier::T0PureAdvisory
                {
                    rt.llm_interface
                        .chat_stream_without_tools(&context_msg, &history_for_llm)
                        .await
                } else if rt.guide_recovery_this_round {
                    // Result persistence may have reattached the last guide.
                    // Clear it immediately before constructing this request.
                    rt.llm_interface.clear_skill_context().await;
                    rt.llm_interface.chat_stream_tool_followup_without_guides(
                        &rt.user_message, &context_msg, &history_for_llm, thinking_override,
                    ).await
                } else {
                    rt.llm_interface.chat_stream_tool_followup_with_choice_and_mode(
                        &rt.user_message,
                        &context_msg,
                        &history_for_llm,
                        thinking_override,
                        round_tool_choice,
                        is_generic_tool_followup,
                    ).await
                };

                let round_stream = match round_stream_result {
                    Ok(s) => s,
                    Err(e) => {
                        tracing::error!("Round {} LLM call failed: {}", rt.tool_iteration_count + 1, e);

                        // P1-c-4: Route backend failure through TurnPolicy + structured
                        // `any_failed_tool_call` (never string-scan `error`/`failed`/`invalid`
                        // on device field names).
                        if matches!(
                            super::super::turn_policy::decide_backend_error(!rt.all_round_tool_results.is_empty()),
                            super::super::turn_policy::NextAction::FinalizeWithSummary {
                                reason: super::super::turn_policy::FinalizeReason::BackendUnavailable
                            }
                        ) {
                            let has_errors = rt.has_unrecovered_tool_failure;

                            let fallback_base = if has_errors {
                                "The tool calls above encountered errors and the LLM failed to generate a follow-up response. \
                                Summarize what was attempted and explain the errors to the user in plain language. \
                                Suggest what the user can do next. Do NOT output any tool calls."
                            } else {
                                "The tool calls above completed but the LLM failed to generate a follow-up response. \
                                Summarize the results for the user. Do NOT output any tool calls."
                            };
                            let fallback_fact_block = {
                                let state_guard = rt.internal_state.read().await;
                                state_guard
                                    .task_state
                                    .build_summary_goal_status_fact_block(
                                        rt.current_turn_id,
                                        has_errors,
                                    )
                            };
                            let fallback_prompt = match fallback_fact_block {
                                Some(block) => format!("{fallback_base}\n\n{block}"),
                                None => fallback_base.to_string(),
                            };

                            let summary_history: Vec<neomind_core::Message> = {
                                let mut state_guard = rt.internal_state.write().await;
                                let (compacted, _) = rt.turn_context.build_for_llm_with_masking(&mut state_guard, rt.effective_max, &rt.llm_interface);
                                compacted.iter().map(|msg| msg.to_core()).collect()
                            };

                            let summary_result = rt.llm_interface.chat_stream_summary_for_task(
                                &rt.user_message,
                                &fallback_prompt,
                                &summary_history,
                                false,
                            ).await;

                            match summary_result {
                                Ok(s) => {
                                    let mut summary_buf = String::new();
                                    let mut check_bytes = 0usize;
                                    let mut aborted = false;
                                    let mut interrupted = false;
                                    let mut pin = Box::pin(s);
                                    loop {
                                        let chunk = match next_chunk_or_timeout_or_interrupt(
                                            &mut pin,
                                            rt.safeguards.max_stream_duration,
                                            rt.safeguards.interrupt_signal.as_ref(),
                                        )
                                        .await
                                        {
                                            StreamWait::Chunk(Some(c)) => c,
                                            StreamWait::Chunk(None) => break,
                                            StreamWait::Interrupted => {
                                                interrupted = true;
                                                break;
                                            }
                                        };
                                        match chunk {
                                            Ok((text, is_thinking)) => {
                                                if !is_thinking {
                                                    summary_buf.push_str(&text);
                                                    yield PhaseItem::Event(AgentEvent::content(text));
                                                    if summary_buf.len() >= 256
                                                        && summary_buf.len().saturating_sub(check_bytes) >= 96
                                                    {
                                                        check_bytes = summary_buf.len();
                                                        if neomind_llm_loop::narration_guard::is_repetitive_output_loop(&summary_buf) {
                                                            tracing::warn!("Mid-stream repetitive loop detected in backend-error fallback summary — aborting early");
                                                            aborted = true;
                                                            break;
                                                        }
                                                    }
                                                }
                                            }
                                            Err(_) => break,
                                        }
                                    }
                                    let cleaned_raw = remove_tool_calls_from_response(&summary_buf);
                                    let cleaned = if aborted {
                                        neomind_llm_loop::narration_guard::trim_repetitive_loop_tail_aborted(&cleaned_raw)
                                    } else {
                                        neomind_llm_loop::narration_guard::trim_repetitive_loop_tail(&cleaned_raw)
                                    };
                                    if aborted || cleaned != cleaned_raw.trim() {
                                        yield PhaseItem::Event(AgentEvent::TransientIntermediateEnd);
                                        if !cleaned.trim().is_empty() {
                                            yield PhaseItem::Event(AgentEvent::content(cleaned.clone()));
                                        }
                                    }
                                    if !cleaned.trim().is_empty() {
                                        let mut state = rt.internal_state.write().await;
                                        state.register_response(&cleaned);
                                        state.push_message(AgentMessage::assistant(&cleaned));
                                    } else if !interrupted {
                                        tracing::warn!("Fallback summary returned empty content after backend error");
                                        rt.stream_aborted_on_error = true;
                                        yield PhaseItem::Event(AgentEvent::error(format!("Processing failed: {}", e)));
                                    } else {
                                        rt.stream_aborted_on_error = true;
                                    }
                                }
                                Err(se) => {
                                    tracing::error!("Fallback summary also failed: {}", se);
                                    rt.stream_aborted_on_error = true;
                                    yield PhaseItem::Event(AgentEvent::error(format!("Processing failed: {}", e)));
                                }
                            }
                        } else {
                            rt.stream_aborted_on_error = true;
                            yield PhaseItem::Event(AgentEvent::error(format!("Processing failed: {}", e)));
                        }
                        yield PhaseItem::Done(RoundPrepOutcome::BreakLoop);
                        return;
                    }
                };

                rt.stream = Box::pin(round_stream);
                rt.buffer = String::new();
                rt.yielded_up_to = 0;
                rt.last_loop_check_bytes = 0;
                rt.stream_loop_aborted = false;
                rt.tool_calls.clear();
                rt.content_before_tools = String::new();
                // Per-round stream state: the thinking-stall clock (and
                // the progress stage hints) must measure THIS round's
                // stream. The old cross-round accumulation made the 300s
                // warning fire 300s after the TURN's first thinking
                // chunk (live 2026-10-27: warned at R5+133s while that
                // stream itself was only 2m13s old), and the hard abort
                // below inherits the same per-round semantics.
                rt.thinking_start_time = None;
                rt.thinking_timeout_warned = false;
                rt.thinking_content.clear();
                rt.has_thinking = false;
                rt.has_content = false;
                // Reset repetition tracking for the new round to prevent
                // carry-over from previous rounds causing false positives
                rt.recent_chunks.clear();
            }

        yield PhaseItem::Done(RoundPrepOutcome::Proceed);
    })
}

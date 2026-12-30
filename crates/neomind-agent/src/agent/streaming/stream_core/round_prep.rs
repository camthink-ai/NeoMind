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
            if rt.tool_iteration_count > 0 {
                tracing::debug!("Starting tool iteration round {}", rt.tool_iteration_count + 1);

                // Atomically drain finished background tasks and snapshot still-running tasks
                // BEFORE building the next round's context window so both history persistence
                // and this round's LLM request stay disjoint and consistent. (Never mutate
                // `tool_definitions` mid-turn so KV-prefix remains byte-identical.)
                let (completed_bg, running_bg) = rt
                    .tools
                    .get("shell")
                    .and_then(|t| {
                        t.try_as_any()
                            .and_then(|a| a.downcast_ref::<crate::toolkit::shell::ShellTool>())
                            .map(|s| s.drain_completed_and_list_running_background_tasks())
                    })
                    .unwrap_or_default();
                let max_context = rt.llm_interface.max_context_length().await;

                // For subsequent rounds, we need a new LLM call with tools enabled.
                // Use the same budget-managed context builder as the initial call.
                let mut state_guard = rt.internal_state.write().await;
                let recorded = crate::agent::process::build_and_record_background_results(
                    &mut state_guard,
                    &completed_bg,
                    rt.display_round(),
                    max_context,
                );
                let (bg_events, bg_task_ids) = (recorded.events, recorded.task_ids);
                rt.all_round_tool_results.extend(recorded.tool_results);
                if recorded.any_failed {
                    rt.has_unrecovered_tool_failure = true;
                }
                let mut pending_budget_note: Option<String> = None;

                let history_for_llm: Vec<neomind_core::Message> = {
                    // Build context with the same budget-managed context
                    // builder as the initial call. Outer builder may
                    // auto-recover once before marking drop.
                    let (compacted, outer_feedback_dropped) = rt.turn_context.build_for_llm_with_masking(&mut state_guard, rt.effective_max, &rt.llm_interface);
                    // Keep the per-turn skill dedupe honest: a guide whose body
                    // no longer reaches the model (compacted/evicted) must be
                    // re-served in full on the next `load`, not acked.
                    rt.turn_loaded_skills.retain_visible(
                        &crate::toolkit::skill_tool::TurnLoadedSkills::visible_guide_keys(&compacted),
                    );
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
                    crate::agent::types::agent_messages_to_core(&compacted)
                };

                // Build context for subsequent rounds - tell LLM what happened before
                let recently_executed: Vec<&str> = rt.recently_executed_tools.iter().map(|s| s.as_str()).collect();
                drop(state_guard);
                for ev in bg_events {
                    yield PhaseItem::Event(ev);
                }
                if let Some(note) = pending_budget_note {
                    yield PhaseItem::Event(AgentEvent::system_note(note));
                }

                rt.round_is_nudge = rt.narration_nudge_pending.is_some();
                let mut is_generic_tool_followup = false;
                let mut context_msg = if let Some(trunc_retry) = rt.truncation_retry_pending.take() {
                    trunc_retry
                } else if let Some(nudge) = rt.narration_nudge_pending.take() {
                    // Foreshadow-continue retry: a pointed nudge replaces the
                    // generic round prompt so the model can't pattern-match
                    // its way around it.
                    nudge
                } else if recently_executed.is_empty() {
                    let native_tools = rt.llm_interface.supports_native_tools().await;
                    let batch_prompt = if native_tools {
                        "Call ALL needed tools directly in one batch. Give the final response in the user's language if no more tools are needed."
                    } else {
                        "Call ALL needed tools in ONE batch using JSON array format. Give the final response in the user's language if no more tools are needed."
                    };
                    format!(
                        "Round {} of processing. {}",
                        rt.tool_iteration_count + 1,
                        batch_prompt
                    )
                } else {
                    let executed_summary =
                        format_executed_summary(&recently_executed, &rt.recently_executed_commands);

                    is_generic_tool_followup = true;
                    let relevant_running_bg = rt.filter_turn_relevant_running_bg(&running_bg);
                    let (first_bullet, third_bullet) = if relevant_running_bg.is_empty() {
                        (
                            "- If tools above already returned the data you need → give the final response NOW. Do NOT call them again.",
                            "- If the original goal is NOT yet verified end-to-end (expected data not returned, created resource not yet readable) → continue with the next tool call now — a plan alone is not a completed task.",
                        )
                    } else {
                        (
                            "- If no further tool calls are needed while background task(s) finish → reply in 1–2 brief sentences noting the still-running task(s) and stop so the session auto-resumes on exit; do NOT write the full final summary yet.",
                            "- Background task(s) finish asynchronously — do NOT stop or restart a running background task just because it has not exited yet.",
                        )
                    };
                    let native_tools = rt.llm_interface.supports_native_tools().await;
                    let batch_bullet = if native_tools {
                        "- If you need different tools → call them directly in ONE batch."
                    } else {
                        "- If you need different tools → call them in ONE batch using JSON array: [{\"name\":\"tool\",\"arguments\":{...}}]"
                    };
                    let lang_directive = if rt.session_prefers_chinese {
                        "reply in Simplified Chinese (简体中文)"
                    } else if rt.user_message.is_ascii()
                        && rt.user_message.chars().any(|c| c.is_ascii_alphabetic())
                    {
                        "reply in English"
                    } else {
                        "reply in the same language as the user"
                    };
                    format!(
                        "Round {} of processing ({lang_directive}; answer strictly from the tool results above and never fabricate missing data).\n\n\
                        Previously executed tools (results are in context above):\n{}\n\n\
                        STOP AND THINK: Do you need MORE tools, or can you answer from the results above?\n\
                        {}\n\
                        - If information that ONLY the user can provide is missing → ask ONE concise clarifying question in your final answer; do not guess and do not keep calling tools to search for it.\n\
                        {}\n\
                        {}\n\
                        - Repeat a read-only call only when fresh state is needed to verify progress; otherwise use the results already in context.",
                        rt.tool_iteration_count + 1,
                        executed_summary,
                        first_bullet,
                        third_bullet,
                        batch_bullet
                    )
                };

                if !bg_task_ids.is_empty() {
                    is_generic_tool_followup = false;
                    let ids_joined = bg_task_ids.join(", ");
                    context_msg.push_str(&format!(
                        "\n\n[Background task(s) {} finished — full results are recorded in the tool messages above.]",
                        ids_joined
                    ));
                }
                let relevant_running_bg = rt.filter_turn_relevant_running_bg(&running_bg);
                if let Some(running_note) = format_running_bg_tasks_note(&relevant_running_bg, true) {
                    is_generic_tool_followup = false;
                    context_msg.push_str(&running_note);
                }

                tracing::debug!("Multi-round context: {}", context_msg);

                let round_tool_choice = rt.forced_tool_choice_pending.take();
                let force_tool_choice = matches!(
                    round_tool_choice,
                    Some(
                        neomind_core::llm::backend::ToolChoice::Required
                            | neomind_core::llm::backend::ToolChoice::Named(_)
                    )
                );
                let thinking_override = if force_tool_choice
                    && !rt.llm_interface.is_rknn3_append_only().await
                    && !rt.llm_interface.supports_kv_preserving_summary().await
                {
                    tracing::info!(
                        round = rt.tool_iteration_count + 1,
                        force_tool_choice,
                        "Disabling thinking for forced-tool round"
                    );
                    Some(false)
                } else {
                    None
                };
                // Clear previous-round buffered text before starting this round's
                // stream so backend-error fallbacks never react to stale text.
                rt.content_before_tools.clear();
                let turn_thinking_chars = rt.all_rounds_thinking.chars().count();
                let round_stream_result = rt
                    .llm_interface
                    .chat_stream_tool_followup_with_budget(
                        rt.original_request_for_llm(),
                        &context_msg,
                        &history_for_llm,
                        thinking_override,
                        round_tool_choice,
                        is_generic_tool_followup,
                        rt.tool_iteration_count,
                        turn_thinking_chars,
                    )
                    .await;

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
                                Suggest what the user can do next. Reply in the same language as the user. Do NOT output any tool calls."
                            } else {
                                "The tool calls above completed but the LLM failed to generate a follow-up response. \
                                Summarize the results for the user. Reply in the same language as the user. Do NOT output any tool calls."
                            };
                            let mut fallback_prompt = fallback_base.to_string();
                            if let Some(bg_note) =
                                format_running_bg_tasks_note(&relevant_running_bg, false)
                            {
                                fallback_prompt.push_str(&bg_note);
                            }

                            let summary_history: Vec<neomind_core::Message> = {
                                let mut state_guard = rt.internal_state.write().await;
                                let (compacted, _) = rt.turn_context.build_for_llm_with_masking(&mut state_guard, rt.effective_max, &rt.llm_interface);
                                crate::agent::types::agent_messages_to_core(&compacted)
                            };

                            let summary_result = rt.llm_interface.chat_stream_summary_for_task(
                                rt.original_request_for_llm(),
                                &fallback_prompt,
                                &summary_history,
                                false,
                            ).await;

                            match summary_result {
                                Ok(s) => {
                                    let mut summary_buf = String::new();
                                    let mut aborted = false;
                                    let mut interrupted = false;
                                    let mut stream = super::final_reply::stream_filtered_summary(
                                        Box::pin(s),
                                        rt.safeguards.max_stream_duration,
                                        rt.safeguards.interrupt_signal.clone(),
                                        false,
                                        false,
                                        false,
                                        "backend-error fallback summary",
                                    );
                                    while let Some(item) = futures::StreamExt::next(&mut stream).await {
                                        match item {
                                            PhaseItem::Event(ev) => yield PhaseItem::Event(ev),
                                            PhaseItem::Done(out) => {
                                                summary_buf = out.raw_content;
                                                aborted = out.loop_aborted;
                                                interrupted = out.interrupted;
                                            }
                                        }
                                    }
                                    let cleaned_raw = remove_tool_calls_from_response(&summary_buf);
                                    let cleaned = if aborted {
                                        neomind_llm_loop::narration_guard::trim_repetitive_loop_tail_aborted(&cleaned_raw)
                                    } else {
                                        neomind_llm_loop::narration_guard::trim_repetitive_loop_tail(&cleaned_raw)
                                    };
                                    if !interrupted
                                        && super::final_reply::is_acceptable_forced_summary(
                                            &cleaned,
                                        )
                                    {
                                        if !rt.content_before_tools.is_empty() {
                                            yield PhaseItem::Event(
                                                AgentEvent::TransientIntermediateEnd,
                                            );
                                        }
                                        yield PhaseItem::Event(AgentEvent::content(cleaned.clone()));
                                        let mut state = rt.internal_state.write().await;
                                        state.push_message(AgentMessage::assistant(&cleaned));
                                    } else {
                                        let reason =
                                            super::final_reply::forced_summary_reject_reason(
                                                &cleaned,
                                            )
                                            .unwrap_or("unacceptable");
                                        tracing::warn!(
                                            reason,
                                            interrupted,
                                            "Fallback summary rejected after backend error"
                                        );
                                        if !rt.content_before_tools.is_empty() {
                                            yield PhaseItem::Event(
                                                AgentEvent::TransientIntermediateEnd,
                                            );
                                        }
                                        rt.stream_aborted_on_error = true;
                                        if !interrupted {
                                            yield PhaseItem::Event(AgentEvent::error(format!(
                                                "Processing failed: {}",
                                                e
                                            )));
                                        }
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
                rt.stream_start = std::time::Instant::now();
                rt.timeout_warned = false;
                rt.buffer = String::new();
                rt.yielded_up_to = 0;
                rt.last_loop_check_bytes = 0;
                rt.stream_loop_aborted = false;
                rt.incomplete_tool_json = false;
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
            }

        yield PhaseItem::Done(RoundPrepOutcome::Proceed);
    })
}

pub(in crate::agent) fn format_running_bg_tasks_note(
    tasks: &[crate::toolkit::shell::tasks::BackgroundTaskSnapshot],
    tools_available: bool,
) -> Option<String> {
    if tasks.is_empty() {
        return None;
    }
    let lines: Vec<String> = tasks
        .iter()
        .map(|t| {
            let cmd = t.command.trim();
            let mut chars = cmd.chars();
            let preview: String = chars.by_ref().take(120).collect();
            let cmd_preview = if chars.next().is_some() {
                format!("{preview}...")
            } else {
                preview
            };
            let elapsed_s = t.elapsed_ms as f64 / 1000.0;
            format!("- {} (`{}`, {:.0}s)", t.id, cmd_preview, elapsed_s)
        })
        .collect();
    let list = lines.join("\n");
    let first_id = tasks[0].id.as_str();
    let guidance = if tools_available {
        format!(
            "Note: these background processes are STILL running, so the overall task is NOT finished yet. If the task requires stopping/cleaning them up, call `task({{\"action\":\"stop\",\"task_id\":\"{first_id}\"}})` first and never claim they are stopped beforehand; if they should run to completion in the background, do NOT claim completion or write the full final summary yet — output only a 1–2 sentence status note in the user's language naming the still-running task(s) and finish this reply now to auto-resume on exit."
        )
    } else {
        "Note: these background processes are STILL running, so the overall task is NOT finished yet. Do NOT output any tool calls and do NOT claim they are stopped or completed — output only a 1–2 sentence status note in the user's language naming the still-running task(s) and finish this reply now to auto-resume on exit.".to_string()
    };
    Some(format!(
        "\n\n[Still-running background task(s):\n{list}\n{guidance}]"
    ))
}

fn format_executed_summary(
    recently_executed: &[&str],
    commands: &std::collections::VecDeque<String>,
) -> String {
    if commands.is_empty() {
        recently_executed
            .iter()
            .map(|s| format!("- {}", s))
            .collect::<Vec<_>>()
            .join("\n")
    } else {
        let mut lines: Vec<String> = recently_executed
            .iter()
            .filter(|&&t| crate::tools::resolve_tool_name(t) != "shell")
            .map(|s| format!("- {}", s))
            .collect();
        lines.extend(
            commands
                .iter()
                .filter(|s| !s.ends_with(" [params]"))
                .map(|s| format!("- {}", s)),
        );
        lines.join("\n")
    }
}

#[cfg(test)]
mod tests {
    use super::format_executed_summary;
    use std::collections::VecDeque;

    #[test]
    fn format_executed_summary_keeps_non_shell_tools_alongside_commands() {
        let tools = vec!["shell", "file_write", "image_edit"];
        let cmds = VecDeque::from(vec![
            "neomind device list".to_string(),
            "neomind device control display-01 ping".to_string(),
        ]);
        let summary = format_executed_summary(&tools, &cmds);
        assert_eq!(
            summary,
            "- file_write\n- image_edit\n- neomind device list\n- neomind device control display-01 ping"
        );
    }

    #[test]
    fn format_executed_summary_lists_tools_when_no_shell_commands() {
        let tools = vec!["file_write", "image_edit"];
        let cmds = VecDeque::new();
        assert_eq!(
            format_executed_summary(&tools, &cmds),
            "- file_write\n- image_edit"
        );
    }
}

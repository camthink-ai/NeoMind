use super::super::dedup::deduplicate_tool_results;
use super::super::intent::{
    build_agent_conclusion_redirect_with_results, build_device_onboarding_redirect,
};
use super::super::next_chunk_or_timeout;
use super::super::result_format::format_tool_results;
use super::super::thinking::cleanup_thinking_content;
use crate::agent::tool_parser::{is_degenerate_final_output, remove_tool_calls_from_response};
use crate::agent::types::{AgentEvent, AgentMessage};
use futures::Stream;
use std::pin::Pin;

use super::final_reply::collect_tool_free_summary;
use super::state::*;
use super::*;

pub(super) enum NoToolOutcome {
    ContinueLoop,
    BreakLoop,
}

pub(super) fn run_no_tool_reply<'a>(
    rt: &'a mut ReactTurnState,
) -> Pin<Box<dyn Stream<Item = PhaseItem<NoToolOutcome>> + Send + 'a>> {
    Box::pin(async_stream::stream! {
                // No tool calls - save response directly.
                // Nudge effectiveness: the retried round STILL did not act.
                if rt.round_is_nudge {
                    rt.guard_ledger.record(
                        super::super::guard::GuardKind::NarrationNudgeOutcome,
                        super::super::guard::GuardOutcome::Skipped,
                        rt.tool_iteration_count + 1,
                        "no_tool_call_in_nudge_round",
                    );
                }
                let mut raw_response = rt.buffer.clone();

                // === NARRATION-COLLAPSE / FORESHADOW CONTINUE ===
                // The model promised an action in words but emitted no tool
                // call. Intercept BEFORE the final-save path: record what it
                // said, continue once, and run another round.
                //
                // Two gates share the same recovery round:
                //   1. opt-in `behavioral_guards` narration nudge (full suite)
                //   2. NM-250 foreshadow continue — default chat policy
                //      (`behavioral_guards` off): this round ended
                //      foreshadow-only → exactly one bounded continue,
                //      even if earlier rounds already searched/listed.
                //      Does NOT enable list-only coercion / explore recovery.
                let is_narration_reply =
                    crate::agent::is_narration_without_action(&raw_response);
                let turn_budget = super::super::turn_policy::TurnBudget {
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
                let cmds_for_redirect: Vec<&str> =
                    rt.recently_executed_commands.iter().map(|s| s.as_str()).collect();
                let not_found_pause = crate::tool_graph::is_enabled()
                    && rt.tool_graph_bb.has_not_found()
                    && rt.successful_mutations.is_empty();
                let ambiguous_pause = crate::tool_graph::is_enabled()
                    && rt.tool_graph_bb.ambiguous_write_turn
                    && rt.successful_mutations.is_empty();
                let finalize_pause_allowed = ambiguous_pause || not_found_pause;
                let redirect_prompt = if rt.guards_disabled
                    || finalize_pause_allowed
                    || turn_budget.turn_end_forced_used() >= FORCED_CONTINUE_MAX
                {
                    None
                } else {
                    build_agent_conclusion_redirect_with_results(
                        &rt.user_message,
                        &cmds_for_redirect,
                        &rt.all_round_tool_results,
                    )
                };
                let onboarding_prompt = if rt.guards_disabled
                    || finalize_pause_allowed
                    || (crate::tool_graph::is_enabled()
                        && (rt.tool_graph_bb.completed_nodes.contains("device:drafts:list")
                            || rt.tool_graph_bb.ambiguous_write_turn))
                    || turn_budget.turn_end_forced_used() >= FORCED_CONTINUE_MAX
                {
                    None
                } else {
                    build_device_onboarding_redirect(&rt.user_message, &cmds_for_redirect)
                };
                let has_shell_tool = rt.llm_interface
                    .get_tool_definitions()
                    .await
                    .iter()
                    .any(|t| t.name == "shell");
                let native_tools = rt.llm_interface.supports_native_tools().await;
                let policy_cfg = super::super::turn_policy::GuardPolicy {
                    behavioral_guards: rt.behavioral_guards,
                    guards_disabled: rt.guards_disabled,
                    no_execution_requested: rt.no_execution_requested,
                    greeting_input: rt.greeting_input,
                    native_tools,
                    prefers_chinese: rt.session_prefers_chinese,
                    task_state_primary_signal: true,
                };
                let trimmed_reply = raw_response.trim();
                let (ts_active_unfinished, ts_unknown_current, clear_stale_progress_loop) = {
                    let st = rt.internal_state.read().await;
                    let has_active_op_in_turn = st.task_state.operations.iter().any(|op| {
                        op.origin_turn_id == rt.current_turn_id
                            && matches!(
                                op.status,
                                crate::agent::task_continuity::OperationStatus::Prepared
                                    | crate::agent::task_continuity::OperationStatus::Running
                            )
                    });
                    let cur_op_id = st.task_state.current_operation_id.as_str();
                    let unknown = st.task_state.operation(cur_op_id).is_some_and(|op| {
                        op.origin_turn_id == rt.current_turn_id
                            && op.status == crate::agent::task_continuity::OperationStatus::Unknown
                    });
                    // On a Continue follow-up turn, the carried-over Unknown op
                    // from an earlier turn must retain its `InquireUnknown`
                    // next_action rather than being pruned as stale.
                    let has_unresolved_unknown_op = st.task_state.operation(cur_op_id).is_some_and(
                        |op| op.status == crate::agent::task_continuity::OperationStatus::Unknown,
                    );
                    let mut stale = false;
                    let next_action_unfinished = st.task_state.next_action.as_ref().is_some_and(|next| {
                        stale = next.source == "progress_loop"
                            && !has_unresolved_unknown_op
                            && (!rt.successful_mutations.is_empty()
                                || !is_narration_reply
                                || rt.has_unrecovered_tool_failure);
                        !stale
                    });
                    let active = st.task_state.status == crate::agent::task_continuity::TaskStatus::Active
                        && (next_action_unfinished || has_active_op_in_turn);
                    (active, unknown, stale)
                };
                if clear_stale_progress_loop {
                    let mut st = rt.internal_state.write().await;
                    if st
                        .task_state
                        .next_action
                        .as_ref()
                        .is_some_and(|n| n.source == "progress_loop")
                    {
                        st.task_state.next_action = None;
                    }
                }
                let is_clarifying_q = trimmed_reply.ends_with('?') || trimmed_reply.ends_with('？');
                let clarify_pause_allowed =
                    not_found_pause || (ambiguous_pause && is_clarifying_q);
                let undelivered_action = !rt.guards_disabled
                    && !rt.no_execution_requested
                    && !rt.greeting_input
                    && !is_clarifying_q
                    && !clarify_pause_allowed
                    && !rt.last_round_had_failed_tool_call
                    && trimmed_reply.chars().count() < 260
                    && super::super::intent::is_action_undelivered_with_results(
                        &rt.user_message,
                        &cmds_for_redirect,
                        &rt.successful_mutations,
                        &rt.all_round_tool_results,
                    );
                let task_view = super::super::turn_policy::TaskStateView {
                    has_active_unfinished_op: !rt.no_execution_requested
                        && !rt.greeting_input
                        && !is_clarifying_q
                        && !finalize_pause_allowed
                        && (ts_active_unfinished || undelivered_action),
                    has_successful_mutations: !rt.successful_mutations.is_empty(),
                    any_failed_tool_call: rt.has_unrecovered_tool_failure,
                    failed_tool_calls: rt.recent_failed_tool_calls,
                    has_unknown_current_op: ts_unknown_current,
                };
                let no_tool_obs = super::super::turn_policy::NoToolObservation {
                    is_narration_reply,
                    is_degenerate_output: is_degenerate_final_output(&raw_response),
                    is_repetitive_loop: rt.stream_loop_aborted
                        || neomind_llm_loop::narration_guard::is_repetitive_output_loop(
                            &raw_response,
                        ),
                    round_is_nudge: rt.round_is_nudge,
                    has_saved_nudge_narration: rt.nudge_saved_narration
                        .as_deref()
                        .is_some_and(|s| !s.trim().is_empty()),
                    has_shell_tool,
                    reply_chars: trimmed_reply.chars().count(),
                    conclusion_redirect_prompt: redirect_prompt,
                    onboarding_redirect_prompt: onboarding_prompt,
                    search_breaker_tripped: rt.web_search_tracker.lock().unwrap().tripped,
                };
                let decision = super::super::turn_policy::decide_no_tool(
                    &no_tool_obs,
                    &turn_budget,
                    &task_view,
                    &policy_cfg,
                    &rt.user_message,
                    &raw_response,
                );
                let mut post_mutation_summary_requested = false;
                let mut label_allowed_from_policy = false;

                // Record ledger events except DegenerateRestore/NarrationLabel if a
                // restore triggers a fresh label evaluation on the restored text below.
                let is_restore = matches!(
                    decision.action,
                    super::super::turn_policy::NextAction::RestoreDegenerateNudge
                );
                for (kind, outcome, reason) in &decision.ledger_events {
                    if is_restore && matches!(kind, super::super::guard::GuardKind::NarrationLabel) {
                        continue;
                    }
                    if matches!(kind, super::super::guard::GuardKind::NarrationLabel)
                        && *outcome == super::super::guard::GuardOutcome::Fired
                    {
                        label_allowed_from_policy = true;
                    }
                    rt.guard_ledger.record(*kind, *outcome, rt.tool_iteration_count + 1, reason);
                }

                match decision.action {
                    super::super::turn_policy::NextAction::ForceToolRound {
                        kind,
                        tool_choice,
                        directive,
                        reason: _,
                        save_as_nudge_source,
                    } => {
                        let (progress_msg, log_msg) = match kind {
                            super::super::guard::GuardKind::AgentConclusionRedirect => {
                                rt.agent_conclusion_redirect_sent = true;
                                rt.agent_conclusion_redirect_pending = Some(directive);
                                (
                                    "Retrying — agent conclusion not read yet...",
                                    "Agent status answer without conclusion — bounded redirect once",
                                )
                            }
                            super::super::guard::GuardKind::DeviceOnboardingRedirect => {
                                rt.device_onboarding_redirects += 1;
                                rt.device_onboarding_redirect_pending = Some(directive);
                                (
                                    "Retrying — device not created yet...",
                                    "Guided onboarding answer without create — bounded redirect once",
                                )
                            }
                            super::super::guard::GuardKind::ForeshadowContinue => {
                                rt.foreshadow_continues += 1;
                                rt.consecutive_foreshadow_stalls += 1;
                                rt.narration_nudge_pending = Some(directive);
                                (
                                    "Retrying — promised action was not executed...",
                                    "Foreshadow without tool — bounded foreshadow continue",
                                )
                            }
                            _ => {
                                rt.narration_nudges += 1;
                                rt.narration_nudge_pending = Some(directive);
                                (
                                    "Retrying — promised action was not executed...",
                                    "Narration without tool call — nudging once",
                                )
                            }
                        };
                        tracing::info!(
                            round = rt.tool_iteration_count + 1,
                            chars = raw_response.chars().count(),
                            "{log_msg}"
                        );
                        yield PhaseItem::Event(AgentEvent::progress(
                            progress_msg.to_string(),
                            "executing",
                            0,
                        ));
                        let said =
                            neomind_llm_loop::narration_guard::sanitize_repetitive_loop_for_history(
                                &remove_tool_calls_from_response(&raw_response),
                            );
                        if save_as_nudge_source {
                            rt.nudge_saved_narration = Some(said.clone());
                        }
                        {
                            let mut state = rt.internal_state.write().await;
                            if let Some(prev) = rt.transient_guard_assistant.take() {
                                state.pop_trailing_transient_assistant(&prev);
                            }
                            state.push_message(AgentMessage::assistant(&said));
                        }
                        rt.transient_guard_assistant = Some(said);
                        rt.tool_iteration_count += 1;
                        rt.forced_tool_choice_pending = tool_choice;
                        yield PhaseItem::Event(AgentEvent::TransientIntermediateEnd);
                        yield PhaseItem::Done(NoToolOutcome::ContinueLoop);
                    return;
                    }
                    super::super::turn_policy::NextAction::RestoreDegenerateNudge => {
                        if let Some(restored) = rt.nudge_saved_narration.take() {
                            if restored.trim().is_empty() {
                                tracing::warn!(
                                    "Post-nudge round degenerated, but the saved narration cleaned to empty — falling through to the retry path"
                                );
                            } else {
                                tracing::warn!(
                                    restored_chars = restored.chars().count(),
                                    degenerate_chars = raw_response.chars().count(),
                                    "Post-nudge round degenerated to an empty JSON container — restoring the pre-nudge narration as the final reply"
                                );
                                raw_response = restored.clone();
                                if rt.yielded_up_to > 0 {
                                    yield PhaseItem::Event(AgentEvent::TransientIntermediateEnd);
                                }
                                yield PhaseItem::Event(AgentEvent::content(restored));
                                rt.yielded_up_to = rt.buffer.len();
                            }
                        }
                        let label_narration =
                            crate::agent::is_narration_without_action(&raw_response);
                        label_allowed_from_policy = !rt.guards_disabled
                            && super::super::guard::should_label_narration(
                                label_narration,
                                rt.no_execution_requested,
                                rt.greeting_input,
                            );
                        if label_narration {
                            rt.guard_ledger.record(
                                super::super::guard::GuardKind::NarrationLabel,
                                if label_allowed_from_policy {
                                    super::super::guard::GuardOutcome::Fired
                                } else {
                                    super::super::guard::GuardOutcome::Suppressed
                                },
                                rt.tool_iteration_count + 1,
                                if label_allowed_from_policy {
                                    "turn_ends_on_promise"
                                } else if rt.guards_disabled {
                                    "guard_mode_off"
                                } else if rt.no_execution_requested {
                                    "plan_only"
                                } else {
                                    "greeting_input"
                                },
                            );
                        }
                        post_mutation_summary_requested =
                            label_allowed_from_policy && !rt.successful_mutations.is_empty();
                    }
                    super::super::turn_policy::NextAction::FinalizeWithSummary {
                        reason: super::super::turn_policy::FinalizeReason::PostMutationSummary,
                    } => {
                        post_mutation_summary_requested = true;
                    }
                    _ => {}
                }
                let label_allowed = label_allowed_from_policy;
                let mut recovered_foreshadow_via_summary = false;
                if post_mutation_summary_requested {
                    let summary_base = if crate::agent::text_prefers_chinese(&rt.user_message) {
                        "工具调用阶段已结束。请严格基于上方已执行的工具结果，直接用中文简明总结已经完成的操作、关键返回数据，以及尚未验证或未完成的部分。不要承诺后续工具调用，也不要输出 JSON 或工具调用。"
                    } else {
                        "Tool execution has ended. Based strictly on the tool results already in the conversation above, concisely summarize what succeeded, the key returned data, and anything still unverified. Do NOT promise further tool calls or output JSON."
                    };
                    let fact_block = rt.internal_state
                        .read()
                        .await
                        .task_state
                        .build_summary_goal_status_fact_block(
                            rt.current_turn_id,
                            rt.has_unrecovered_tool_failure,
                        );
                    let summary_prompt = match fact_block {
                        Some(block) => format!("{summary_base}\n\n{block}"),
                        None => summary_base.to_string(),
                    };
                    if let Ok((cleaned, _)) = collect_tool_free_summary(
                        &rt.llm_interface,
                        &rt.internal_state,
                        &rt.turn_context,
                        rt.effective_max,
                        8,
                        &rt.user_message,
                        &summary_prompt,
                        &mut rt.transient_guard_assistant,
                    )
                    .await
                    {
                        if !cleaned.trim().is_empty()
                            && !crate::agent::is_narration_without_action(&cleaned)
                        {
                            tracing::info!(
                                chars = cleaned.chars().count(),
                                mutations = rt.successful_mutations.len(),
                                "Foreshadow stall after completed mutations recovered via tool-free summary"
                            );
                            yield PhaseItem::Event(AgentEvent::TransientIntermediateEnd);
                            raw_response = cleaned.clone();
                            rt.buffer = cleaned.clone();
                            rt.yielded_up_to = rt.buffer.len();
                            yield PhaseItem::Event(AgentEvent::content(cleaned));
                            recovered_foreshadow_via_summary = true;
                            rt.stream_loop_aborted = false;
                            rt.incomplete_tool_json = false;
                        }
                    }
                }
                if label_allowed && !recovered_foreshadow_via_summary {
                    // NM-250: after the foreshadow continue already spent
                    // its one shot (or default chat ends foreshadow-only
                    // without asking the user to type 继续), prefer an
                    // honest "no result" note. Opt-in behavioural path
                    // keeps the legacy "Send continue" progress report.
                    let used_foreshadow_continue = rt.foreshadow_continues > 0;
                    let default_chat_foreshadow_end =
                        !rt.behavioral_guards && is_narration_reply;
                    let note = if used_foreshadow_continue || default_chat_foreshadow_end
                    {
                        tracing::warn!(
                            round = rt.tool_iteration_count + 1,
                            foreshadow_continues = rt.foreshadow_continues,
                            "Turn ending on foreshadow without a result — appending no-result note"
                        );
                        super::super::guard::foreshadow_no_result_note(&rt.user_message)
                    } else {
                        tracing::warn!(
                            round = rt.tool_iteration_count + 1,
                            nudges = rt.narration_nudges,
                            "Turn ending on an action promise with guard budget spent — appending progress note"
                        );
                        // English only (decision 2026-10-10) — one fixed
                        // language, locale-independent.
                        "The turn ended here (guard budget spent): the reply above is a progress report, not a completed result — the promised next step did NOT run. Send \"continue\" to resume from this point.".to_string()
                    };
                    yield PhaseItem::Event(AgentEvent::system_note(note.clone()));
                    rt.turn_system_notes.push(note);
                } else if !rt.guards_disabled
                    && (!label_allowed || recovered_foreshadow_via_summary)
                    && !clarify_pause_allowed
                {
                    // === TURN-END ACTION-COMPLETENESS NOTE ===
                    // Live incident: a 400s turn ended with the requested
                    // "add to dashboard" NEVER executed (files written,
                    // install/add-components skipped) while the summary
                    // (>500 chars, so the promise guard's cap exempted it)
                    // framed the task as done. A follow-up run then ended
                    // with the action ATTEMPTED but every mutation FAILING
                    // — "a command ran" was not enough. Round 7 added the
                    // third shape: a DIFFERENT domain's mutation succeeded
                    // (widget create) while the requested one never ran.
                    // The predicate is now "no successful mutation
                    // DELIVERS the requested (domain, action)".
                    let cmds: Vec<&str> =
                        rt.recently_executed_commands.iter().map(|s| s.as_str()).collect();
                    if let Some(note) =
                        super::super::intent::build_incomplete_action_note_with_results(
                            &rt.user_message,
                            &cmds,
                            &rt.successful_mutations,
                            &rt.all_round_tool_results,
                        )
                    {
                        rt.guard_ledger.record(
                            super::super::guard::GuardKind::IncompleteActionNote,
                            super::super::guard::GuardOutcome::Fired,
                            rt.tool_iteration_count + 1,
                            "requested_action_not_delivered",
                        );
                        tracing::warn!(
                            "Turn ending with the requested ACTION never executed — appending completeness note"
                        );
                        yield PhaseItem::Event(AgentEvent::system_note(note.clone()));
                        rt.turn_system_notes.push(note);
                    }
                }

                // `buffer` holds *every* streamed chunk for this round and is the
                // complete response. `content_before_tools` is only ever assigned
                // the slice of content sitting in front of a suspected tool-call
                // by the `might_be_json_start` hold-back heuristic — so when the
                // model's answer quotes a JSON payload mid-text (e.g. a push log
                // echoed as `{"source_id": ...}` inside a markdown table cell),
                // that heuristic leaves a stale fragment behind (e.g. `":`) while
                // the real summary lives on in `buffer`. Trusting the fragment
                // over `buffer` here corrupted those summaries. Since no tool
                // call was detected this round, nothing needs excluding — use the
                // full buffer. Any residual tool-call JSON is stripped below by
                // remove_tool_calls_from_response.

                // === RECOVERY: Incomplete tool call JSON ===
                // LLM stopped mid-tool-call (e.g. backend token limit).
                // Use summary call to explain the situation and guide the user.
                if rt.incomplete_tool_json {
                    tracing::info!(
                        round = rt.tool_iteration_count + 1,
                        "Triggering summary for incomplete tool call JSON"
                    );
                    yield PhaseItem::Event(AgentEvent::progress(
                        "Generating response from partial results...".to_string(),
                        "summarizing",
                        0,
                    ));

                    let summary_history: Vec<neomind_core::Message> = {
                        let mut state_guard = rt.internal_state.write().await;
                        let (compacted, _) = rt.turn_context.build_for_llm_with_masking(&mut state_guard, rt.effective_max, &rt.llm_interface);
                        compacted.iter().map(|msg| msg.to_core()).collect()
                    };

                    let deduped_results = deduplicate_tool_results(&rt.all_round_tool_results);
                    let summary_prompt = if deduped_results.is_empty() {
                        "The previous tool call was interrupted mid-execution. \
                         Summarize what you were trying to do and ask the user \
                         if they want you to continue. \
                         Do NOT output any tool calls — give a direct text response. \
                         Speak directly to the user; never quote internal task-state headers, tool rules, or meta-notes."
                    } else {
                        "Based on the tool execution results gathered so far, \
                         provide a concise summary of what was accomplished. \
                         If the task is incomplete, explain what still needs to be done \
                         and ask the user if they want to continue. \
                         Do NOT output any tool calls — give a direct text response. \
                         Speak directly to the user; never quote internal task-state headers, tool rules, or meta-notes."
                    };

                    let summary_result = rt.llm_interface.chat_stream_summary_for_task(
                        &rt.user_message,
                        summary_prompt,
                        &summary_history,
                    ).await;

                    match summary_result {
                        Ok(sum_stream) => {
                            let mut summary_content = String::new();
                            let mut emitted_transient_reset = false;
                            let mut pending_ws = String::new();
                            let mut loop_check_bytes = 0usize;
                            let mut summary_loop_aborted = false;
                            let needs_transient_reset = !raw_response.is_empty()
                                || rt.stream_loop_aborted
                                || rt.yielded_up_to > 0;
                            let mut pin = Box::pin(sum_stream);
                            while let Some(chunk) =
                                next_chunk_or_timeout(&mut pin, rt.safeguards.max_stream_duration).await
                            {
                                match chunk {
                                    Ok((text, is_thinking)) => {
                                        if !is_thinking {
                                            summary_content.push_str(&text);
                                            if !emitted_transient_reset {
                                                pending_ws.push_str(&text);
                                                if !pending_ws.trim().is_empty() {
                                                    if needs_transient_reset {
                                                        yield PhaseItem::Event(AgentEvent::TransientIntermediateEnd);
                                                    }
                                                    emitted_transient_reset = true;
                                                    yield PhaseItem::Event(AgentEvent::content(std::mem::take(&mut pending_ws)));
                                                }
                                            } else {
                                                yield PhaseItem::Event(AgentEvent::content(text));
                                            }
                                            if summary_content.len() >= 256
                                                && summary_content.len().saturating_sub(loop_check_bytes) >= 96
                                            {
                                                loop_check_bytes = summary_content.len();
                                                if neomind_llm_loop::narration_guard::is_repetitive_output_loop(&summary_content) {
                                                    tracing::warn!("Mid-stream repetitive loop detected in incomplete_tool_json summary — aborting early");
                                                    summary_loop_aborted = true;
                                                    break;
                                                }
                                            }
                                        }
                                    }
                                    Err(e) => {
                                        tracing::error!("Incomplete JSON summary stream error: {}", e);
                                        break;
                                    }
                                }
                            }
                            if !summary_content.trim().is_empty() {
                                let cleaned_raw = remove_tool_calls_from_response(&summary_content);
                                let cleaned_summary = if summary_loop_aborted {
                                    neomind_llm_loop::narration_guard::trim_repetitive_loop_tail_aborted(
                                        &cleaned_raw,
                                    )
                                } else {
                                    neomind_llm_loop::narration_guard::trim_repetitive_loop_tail(
                                        &cleaned_raw,
                                    )
                                };
                                if cleaned_summary.trim().is_empty() {
                                    if needs_transient_reset || emitted_transient_reset {
                                        yield PhaseItem::Event(AgentEvent::TransientIntermediateEnd);
                                    }
                                    raw_response.clear();
                                    recovered_foreshadow_via_summary = false;
                                } else if summary_loop_aborted
                                    || cleaned_summary != summary_content.trim()
                                    || !emitted_transient_reset
                                {
                                    if needs_transient_reset || emitted_transient_reset {
                                        yield PhaseItem::Event(AgentEvent::TransientIntermediateEnd);
                                    }
                                    yield PhaseItem::Event(AgentEvent::content(cleaned_summary.clone()));
                                    rt.yielded_up_to = rt.buffer.len();
                                    raw_response = cleaned_summary;
                                    recovered_foreshadow_via_summary =
                                        !neomind_llm_loop::narration_guard::is_repetitive_output_loop(&raw_response);
                                    if recovered_foreshadow_via_summary {
                                        rt.stream_loop_aborted = false;
                                    }
                                } else {
                                    rt.yielded_up_to = rt.buffer.len();
                                    raw_response = cleaned_summary;
                                    recovered_foreshadow_via_summary =
                                        !neomind_llm_loop::narration_guard::is_repetitive_output_loop(&raw_response);
                                    if recovered_foreshadow_via_summary {
                                        rt.stream_loop_aborted = false;
                                    }
                                }
                            }
                        }
                        Err(e) => {
                            tracing::error!("Incomplete JSON summary call failed: {}", e);
                        }
                    }
                }

                if (rt.stream_loop_aborted
                    || neomind_llm_loop::narration_guard::is_repetitive_output_loop(&raw_response))
                    && !recovered_foreshadow_via_summary
                {
                    let cleaned_raw = remove_tool_calls_from_response(&raw_response);
                    let sanitized = if rt.stream_loop_aborted {
                        neomind_llm_loop::narration_guard::trim_repetitive_loop_tail_aborted(
                            &cleaned_raw,
                        )
                    } else {
                        neomind_llm_loop::narration_guard::trim_repetitive_loop_tail(&cleaned_raw)
                    };
                    if sanitized.trim().is_empty() && rt.stream_loop_aborted {
                        yield PhaseItem::Event(AgentEvent::TransientIntermediateEnd);
                        rt.yielded_up_to = rt.buffer.len();
                        raw_response.clear();
                    } else if !sanitized.is_empty() && sanitized != raw_response {
                        yield PhaseItem::Event(AgentEvent::TransientIntermediateEnd);
                        yield PhaseItem::Event(AgentEvent::content(sanitized.clone()));
                        rt.yielded_up_to = rt.buffer.len();
                        raw_response = sanitized;
                    }
                    rt.stream_loop_aborted = false;
                }

                // === RECOVERY: Retry without thinking when content is empty ===
                // This handles the case where thinking models consume all generation
                // budget on thinking tokens, producing no content. Retry once with
                // thinking forcefully disabled so the model outputs content directly.
                // Also covers degenerate output — fence-only (e.g. DeepSeek emitting
                // just "```" as the final answer) and bare empty JSON containers
                // (`[]`/`{}`) — treated as empty so the retry fires.
                if is_degenerate_final_output(&raw_response) {
                    let had_thinking = !rt.thinking_content.is_empty();
                    let orig_len = raw_response.len();
                    // Blank out the degenerate buffer so the retry fully replaces it
                    // (the "```" was already streamed to the client, but the persisted
                    // assistant_message will use the retry content below).
                    raw_response.clear();
                    tracing::warn!(
                        had_thinking = had_thinking,
                        orig_len = orig_len,
                        "Stream completed with empty/fence-only content, attempting retry without thinking"
                    );

                    // Build a compact history for the tool-free summary retry
                    // (keep last few messages so the prompt stays small).
                    let retry_base = if !rt.all_round_tool_results.is_empty() {
                        "Based on the tool execution results already in the conversation above, \
                         provide a direct and concise final answer to the user's request. \
                         Do NOT output any tool calls or JSON arrays — respond in plain text only."
                    } else {
                        "Please respond to the user's message directly and concisely in plain text. \
                         Do NOT output any tool calls or JSON arrays."
                    };
                    let retry_fact_block = rt.internal_state
                        .read()
                        .await
                        .task_state
                        .build_summary_goal_status_fact_block(
                            rt.current_turn_id,
                            rt.has_unrecovered_tool_failure,
                        );
                    let retry_prompt = match retry_fact_block {
                        Some(block) => format!("{retry_base}\n\n{block}"),
                        None => retry_base.to_string(),
                    };

                    match collect_tool_free_summary(
                        &rt.llm_interface,
                        &rt.internal_state,
                        &rt.turn_context,
                        rt.effective_max,
                        6,
                        &rt.user_message,
                        &retry_prompt,
                        &mut rt.transient_guard_assistant,
                    )
                    .await
                    {
                        Ok((cleaned, retry_content)) => {
                            let needs_transient_reset = orig_len > 0 || rt.yielded_up_to > 0;
                            if !cleaned.trim().is_empty() {
                                if needs_transient_reset {
                                    yield PhaseItem::Event(AgentEvent::TransientIntermediateEnd);
                                }
                                raw_response = cleaned.clone();
                                rt.yielded_up_to = rt.buffer.len();
                                yield PhaseItem::Event(AgentEvent::content(cleaned));
                                recovered_foreshadow_via_summary = true;
                                rt.stream_loop_aborted = false;
                                tracing::info!(
                                    content_len = raw_response.len(),
                                    "Tool-free no-thinking recovery succeeded"
                                );
                            } else if !rt.all_round_tool_results.is_empty() {
                                if needs_transient_reset {
                                    yield PhaseItem::Event(AgentEvent::TransientIntermediateEnd);
                                }
                                let deduped = deduplicate_tool_results(&rt.all_round_tool_results);
                                let formatted = format_tool_results(&deduped);
                                tracing::warn!(
                                    formatted_len = formatted.len(),
                                    "Tool-free recovery produced empty content; falling back to formatted tool results"
                                );
                                raw_response = formatted.clone();
                                rt.yielded_up_to = rt.buffer.len();
                                yield PhaseItem::Event(AgentEvent::content(formatted));
                                recovered_foreshadow_via_summary = true;
                                rt.stream_loop_aborted = false;
                            } else {
                                if needs_transient_reset {
                                    yield PhaseItem::Event(AgentEvent::TransientIntermediateEnd);
                                }
                                let retry_was_tool_calls = !retry_content.trim().is_empty();
                                tracing::warn!(
                                    thinking_chars = rt.thinking_content.chars().count(),
                                    first_attempt_chars = orig_len,
                                    retry_chars = retry_content.chars().count(),
                                    retry_was_tool_calls,
                                    "Stream and no-thinking retry both produced no usable \
                                     content — root-cause hint: thinking_chars >> 0 means a \
                                     thinking-loop wedge against the token budget; all zeros \
                                     means the backend stalled or rejected the request shape"
                                );
                                let fallback =
                                    "Sorry, the model could not produce a response. Please retry.\n[reason: the model returned empty content after retry — the backend may be slow, over its real context limit, or rejecting the request shape]"
                                        .to_string();
                                raw_response = fallback.clone();
                                rt.yielded_up_to = rt.buffer.len();
                                yield PhaseItem::Event(AgentEvent::content(fallback));
                                recovered_foreshadow_via_summary = true;
                                rt.stream_loop_aborted = false;
                            }
                        }
                        Err(e) => {
                            tracing::error!("Retry LLM call failed: {}", e);
                            if orig_len > 0 || rt.yielded_up_to > 0 {
                                yield PhaseItem::Event(AgentEvent::TransientIntermediateEnd);
                            }
                            let fallback = if !rt.all_round_tool_results.is_empty() {
                                let deduped = deduplicate_tool_results(&rt.all_round_tool_results);
                                format_tool_results(&deduped)
                            } else {
                                format!(
                                    "Sorry, the model could not produce a response. Please retry.\n[error: {e}]"
                                )
                            };
                            raw_response = fallback.clone();
                            rt.yielded_up_to = rt.buffer.len();
                            yield PhaseItem::Event(AgentEvent::content(fallback));
                            recovered_foreshadow_via_summary = true;
                            rt.stream_loop_aborted = false;
                        }
                    }
                }

                // Clean any embedded tool call JSON and truncate repetitive loop poison before saving
                let cleaned_for_save = remove_tool_calls_from_response(&raw_response);
                let response_to_save = if rt.stream_loop_aborted && !recovered_foreshadow_via_summary {
                    neomind_llm_loop::narration_guard::trim_repetitive_loop_tail_aborted(
                        &cleaned_for_save,
                    )
                } else {
                    neomind_llm_loop::narration_guard::trim_repetitive_loop_tail(&cleaned_for_save)
                };

                let mut initial_msg = if !rt.thinking_content.is_empty() {
                    let cleaned_thinking = cleanup_thinking_content(&rt.thinking_content);
                    AgentMessage::assistant_with_thinking(&response_to_save, &cleaned_thinking)
                        .with_raw_thinking(&rt.thinking_content)
                } else {
                    AgentMessage::assistant(&response_to_save)
                };
                if !rt.turn_system_notes.is_empty() {
                    initial_msg.system_notes = Some(rt.turn_system_notes.clone());
                }
                {
                    let mut state = rt.internal_state.write().await;
                    if let Some(prev) = rt.transient_guard_assistant.take() {
                        state.pop_trailing_transient_assistant(&prev);
                    }
                    // Register response for cross-turn repetition detection
                    state.register_response(&response_to_save);
                    state.push_message(initial_msg);
                }

                // Yield any remaining un-yielded content from buffer
                if rt.buffer.len() > rt.yielded_up_to {
                    let remaining = rt.buffer[rt.yielded_up_to..].to_string();
                    if !remaining.is_empty() {
                        yield PhaseItem::Event(AgentEvent::content(remaining));
                    }
                }

            // Break the loop after processing


        yield PhaseItem::Done(NoToolOutcome::BreakLoop);
    })
}

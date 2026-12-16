use super::super::dedup::deduplicate_tool_results;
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

pub(super) fn should_treat_bg_tasks_as_active_for_no_tool_turn(
    has_running_bg: bool,
    undelivered_action: bool,
    tool_iteration_count: usize,
    all_round_tool_results_empty: bool,
    synthetic_continuation: bool,
) -> bool {
    has_running_bg
        && !undelivered_action
        && (tool_iteration_count > 0 || !all_round_tool_results_empty || synthetic_continuation)
}

/// Conservative multi-turn live-verification guard (0% single-turn Q&A tax):
/// fires only when prior turns in this conversation already used tools AND
/// the current prompt asks to verify/check/confirm/audit concrete artifacts
/// while the model tried to reply with zero tool calls.
#[allow(clippy::too_many_arguments)]
pub(super) fn needs_live_verification_tool_round(
    user_message: &str,
    had_prior_history_tools: bool,
    tool_iteration_count: usize,
    all_round_tool_results_empty: bool,
    is_clarifying_q: bool,
    round_is_nudge: bool,
    no_execution_requested: bool,
    greeting_input: bool,
) -> bool {
    if !had_prior_history_tools
        || tool_iteration_count > 0
        || !all_round_tool_results_empty
        || is_clarifying_q
        || round_is_nudge
        || no_execution_requested
        || greeting_input
    {
        return false;
    }
    let lower = user_message.to_ascii_lowercase();
    let asks_verify = lower.contains("verify")
        || lower.contains("re-check")
        || lower.contains("recheck")
        || lower.contains("audit")
        || lower.contains("confirm")
        || user_message.contains("核验")
        || user_message.contains("核查")
        || user_message.contains("校验")
        || user_message.contains("验证")
        || user_message.contains("确认");
    if !asks_verify {
        return false;
    }
    user_message.contains('`')
        || lower.contains("rule")
        || lower.contains("dashboard")
        || lower.contains("device")
        || lower.contains("channel")
        || lower.contains("transform")
        || lower.contains("agent")
        || user_message.contains("规则")
        || user_message.contains("看板")
        || user_message.contains("设备")
        || user_message.contains("渠道")
        || user_message.contains("文件")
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
                    foreshadow_continues: rt.foreshadow_continues,
                    post_failure_foreshadow_continues: rt.post_failure_foreshadow_continues,
                    max_foreshadow_continues: FORESHADOW_CONTINUE_MAX,
                    consecutive_foreshadow_stalls: rt.consecutive_foreshadow_stalls,
                    forced_continue_max: FORCED_CONTINUE_MAX,
                };
                let cmds_for_redirect: Vec<&str> =
                    rt.recently_executed_commands.iter().map(|s| s.as_str()).collect();
                let has_platform_mutation = rt
                    .successful_mutations
                    .iter()
                    .any(|m| !super::super::intent::is_local_file_mutation_record(m));
                let not_found_pause = crate::tool_graph::is_enabled()
                    && rt.tool_graph_bb.has_not_found()
                    && !has_platform_mutation;
                let ambiguous_pause = crate::tool_graph::is_enabled()
                    && rt.tool_graph_bb.ambiguous_write_turn
                    && !has_platform_mutation;
                let finalize_pause_allowed = ambiguous_pause || not_found_pause;
                let native_tools = rt.llm_interface.supports_native_tools().await;
                let policy_cfg = super::super::turn_policy::GuardPolicy {
                    guards_disabled: rt.guards_disabled,
                    no_execution_requested: rt.no_execution_requested,
                    greeting_input: rt.greeting_input,
                    native_tools,
                    task_state_primary_signal: true,
                };
                let trimmed_reply = raw_response.trim();
                let (ts_active_unfinished, clear_stale_progress_loop, had_prior_history_tools) = {
                    let st = rt.internal_state.read().await;
                    let had_prior_tools = st.memory.iter().any(|m| {
                        m.role == "tool" || m.tool_calls.as_ref().is_some_and(|tcs| !tcs.is_empty())
                    });
                    let has_active_op_in_turn = st.task_state.operations.iter().any(|op| {
                        op.origin_turn_id == rt.current_turn_id
                            && matches!(
                                op.status,
                                crate::agent::task_continuity::OperationStatus::Prepared
                                    | crate::agent::task_continuity::OperationStatus::Running
                            )
                    });
                    let cur_op_id = st.task_state.current_operation_id.as_str();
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
                    (active, stale, had_prior_tools)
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
                let running_bg = rt
                    .tools
                    .get("shell")
                    .and_then(|t| {
                        t.try_as_any()
                            .and_then(|a| a.downcast_ref::<crate::toolkit::shell::ShellTool>())
                            .map(|s| s.list_running_background_tasks())
                    })
                    .unwrap_or_default();
                let has_running_bg_tasks = should_treat_bg_tasks_as_active_for_no_tool_turn(
                    !running_bg.is_empty(),
                    undelivered_action,
                    rt.tool_iteration_count,
                    rt.all_round_tool_results.is_empty(),
                    rt.synthetic_continuation,
                );
                let has_unverified_post_run_edit = rt.unverified_edited_file.is_some()
                    && rt.unverified_edit_nudges == 0
                    && !rt.no_execution_requested
                    && !rt.greeting_input
                    && !is_clarifying_q
                    && !finalize_pause_allowed
                    && !rt.last_round_had_failed_tool_call
                    && !rt.round_is_nudge;
                let needs_live_verification = !rt.guards_disabled
                    && rt.foreshadow_continues == 0
                    && needs_live_verification_tool_round(
                        &rt.user_message,
                        had_prior_history_tools,
                        rt.tool_iteration_count,
                        rt.all_round_tool_results.is_empty(),
                        is_clarifying_q,
                        rt.round_is_nudge,
                        rt.no_execution_requested,
                        rt.greeting_input,
                    );
                let task_view = super::super::turn_policy::TaskStateView {
                    has_active_unfinished_op: !rt.no_execution_requested
                        && !rt.greeting_input
                        && !is_clarifying_q
                        && !finalize_pause_allowed
                        && (ts_active_unfinished || undelivered_action || needs_live_verification),
                    has_successful_mutations: !rt.successful_mutations.is_empty(),
                    any_failed_tool_call: rt.has_unrecovered_tool_failure,
                    failed_tool_calls: rt.recent_failed_tool_calls,
                    has_unverified_post_run_edit,
                    file_rewrite_stalled: rt.file_rewrite_blocks > 0
                        || rt.total_file_rewrite_blocks > 0
                        || rt
                            .consecutive_same_file_write
                            .as_ref()
                            .is_some_and(|(_, streak)| {
                                *streak >= super::loop_guards::MAX_CONSECUTIVE_UNVERIFIED_FILE_WRITES
                            }),
                    has_running_bg_tasks,
                };
                let no_tool_obs = super::super::turn_policy::NoToolObservation {
                    is_narration_reply,
                    tail_promises_action:
                        neomind_llm_loop::narration_guard::tail_promises_next_tool_action(
                            trimmed_reply,
                        ),
                    is_degenerate_output: is_degenerate_final_output(&raw_response),
                    is_repetitive_loop: rt.stream_loop_aborted
                        || neomind_llm_loop::narration_guard::is_repetitive_output_loop(
                            &raw_response,
                        ),
                    round_is_nudge: rt.round_is_nudge,
                    reply_chars: trimmed_reply.chars().count(),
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

                for (kind, outcome, reason) in &decision.ledger_events {
                    if matches!(kind, super::super::guard::GuardKind::NarrationLabel)
                        && *outcome == super::super::guard::GuardOutcome::Fired
                    {
                        label_allowed_from_policy = true;
                    }
                    rt.guard_ledger.record(*kind, *outcome, rt.tool_iteration_count + 1, reason);
                }

                match decision.action {
                    super::super::turn_policy::NextAction::ForceToolRound {
                        kind: _,
                        tool_choice,
                        mut directive,
                        reason,
                    } => {
                        if reason == "unverified_post_run_edit"
                            || (has_unverified_post_run_edit
                                && tool_choice
                                    == Some(neomind_core::llm::backend::ToolChoice::Named(
                                        "shell".to_string(),
                                    )))
                        {
                            rt.unverified_edit_nudges += 1;
                            if let Some(ref edited_path) = rt.unverified_edited_file {
                                directive = format!("[Unverified edit: {edited_path}] {directive}");
                            }
                        } else if needs_live_verification {
                            directive = "You must verify the live platform/workspace state directly with a tool call (e.g. `shell` or `file_read`) in this turn before stating verification results.".to_string();
                        }
                        rt.foreshadow_continues += 1;
                        if rt.has_unrecovered_tool_failure || rt.recent_failed_tool_calls > 0 {
                            rt.post_failure_foreshadow_continues += 1;
                        }
                        rt.consecutive_foreshadow_stalls += 1;
                        rt.narration_nudge_pending = Some(directive);
                        tracing::info!(
                            round = rt.tool_iteration_count + 1,
                            chars = raw_response.chars().count(),
                            "Foreshadow without tool — bounded foreshadow continue"
                        );
                        yield PhaseItem::Event(AgentEvent::progress(
                            "Retrying — promised action was not executed...".to_string(),
                            "executing",
                            0,
                        ));
                        let said =
                            neomind_llm_loop::narration_guard::sanitize_repetitive_loop_for_history(
                                &remove_tool_calls_from_response(&raw_response),
                            );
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
                    let summary_base = "Tool execution has ended. Based strictly on the tool results already in the conversation above, concisely summarize what succeeded, the key returned data, and anything still unverified. Reply in the same language as the user. Do NOT promise further tool calls or output JSON.";
                    let fact_block = rt.internal_state
                        .read()
                        .await
                        .task_state
                        .build_summary_goal_status_fact_block(
                            rt.current_turn_id,
                            rt.has_unrecovered_tool_failure,
                        );
                    let mut summary_prompt = match fact_block {
                        Some(block) => format!("{summary_base}\n\n{block}"),
                        None => summary_base.to_string(),
                    };
                    if let Some(bg_note) = super::round_prep::format_running_bg_tasks_note(&running_bg, false) {
                        summary_prompt.push_str(&bg_note);
                    }
                    let orig_req = rt.original_request_for_llm().to_string();
                    if let Ok((cleaned, _)) = collect_tool_free_summary(
                        &rt.llm_interface,
                        &rt.internal_state,
                        &rt.turn_context,
                        rt.effective_max,
                        8,
                        &orig_req,
                        &summary_prompt,
                        &mut rt.transient_guard_assistant,
                        false,
                        rt.safeguards.interrupt_signal.as_ref(),
                    )
                    .await
                        && !cleaned.trim().is_empty()
                            && !is_degenerate_final_output(&cleaned)
                            && !crate::agent::is_narration_without_action(&cleaned)
                            && !crate::agent::tool_parser::contains_pseudo_tool_call_leak(&cleaned)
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
                        } else if !rt.all_round_tool_results.is_empty()
                            && !rt
                                .safeguards
                                .interrupt_signal
                                .as_ref()
                                .is_some_and(|rx| *rx.borrow())
                        {
                            let deduped = deduplicate_tool_results(&rt.all_round_tool_results);
                            let formatted = format_tool_results(&deduped);
                            if !formatted.trim().is_empty() {
                                tracing::warn!(
                                    formatted_len = formatted.len(),
                                    mutations = rt.successful_mutations.len(),
                                    "Post-mutation tool-free summary returned unusable content; falling back to formatted tool results"
                                );
                                yield PhaseItem::Event(AgentEvent::TransientIntermediateEnd);
                                raw_response = formatted.clone();
                                rt.buffer = formatted.clone();
                                rt.yielded_up_to = rt.buffer.len();
                                yield PhaseItem::Event(AgentEvent::content(formatted));
                                recovered_foreshadow_via_summary = true;
                                rt.stream_loop_aborted = false;
                                rt.incomplete_tool_json = false;
                            }
                        }
                }
                if label_allowed && !recovered_foreshadow_via_summary {
                    tracing::warn!(
                        round = rt.tool_iteration_count + 1,
                        foreshadow_continues = rt.foreshadow_continues,
                        "Turn ending on foreshadow without a result — appending no-result note"
                    );
                    let note = super::super::guard::foreshadow_no_result_note_for_lang(
                        rt.session_prefers_chinese,
                    );
                    yield PhaseItem::Event(AgentEvent::system_note(note.clone()));
                    rt.turn_system_notes.push(note);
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
                        crate::agent::types::agent_messages_to_core(&compacted)
                    };

                    let deduped_results = deduplicate_tool_results(&rt.all_round_tool_results);
                    let summary_base = if deduped_results.is_empty() {
                            "The previous tool call was interrupted mid-execution. \
                             Summarize what you were trying to do and ask the user \
                             if they want you to continue. Reply in the same language as the user. \
                             Do NOT output any tool calls — give a direct text response. \
                             Speak directly to the user; never quote internal task-state headers, tool rules, or meta-notes."
                    } else {
                            "Based on the tool execution results gathered so far, \
                             provide a concise summary of what was accomplished. \
                             If the task is incomplete, explain what still needs to be done \
                             and ask the user if they want to continue. \
                             Reply in the same language as the user. \
                             Do NOT output any tool calls — give a direct text response. \
                             Speak directly to the user; never quote internal task-state headers, tool rules, or meta-notes."
                    };
                    let mut summary_prompt = summary_base.to_string();
                    if let Some(bg_note) = super::round_prep::format_running_bg_tasks_note(&running_bg, false) {
                        summary_prompt.push_str(&bg_note);
                    }

                    let summary_result = rt.llm_interface.chat_stream_summary_for_task(
                        rt.original_request_for_llm(),
                        &summary_prompt,
                        &summary_history,
                        false,
                    ).await;

                    match summary_result {
                        Ok(sum_stream) => {
                            let needs_transient_reset = !raw_response.is_empty()
                                || rt.stream_loop_aborted
                                || rt.yielded_up_to > 0;
                            let mut summary_content = String::new();
                            let mut emitted_transient_reset = false;
                            let mut summary_loop_aborted = false;
                            let mut stream = super::final_reply::stream_filtered_summary(
                                Box::pin(sum_stream),
                                rt.safeguards.max_stream_duration,
                                rt.safeguards.interrupt_signal.clone(),
                                true,
                                true,
                                needs_transient_reset,
                                "incomplete_tool_json summary",
                            );
                            while let Some(item) = futures::StreamExt::next(&mut stream).await {
                                match item {
                                    PhaseItem::Event(ev) => yield PhaseItem::Event(ev),
                                    PhaseItem::Done(out) => {
                                        summary_content = out.raw_content;
                                        emitted_transient_reset = out.emitted_any;
                                        summary_loop_aborted = out.loop_aborted;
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
                                if cleaned_summary.trim().is_empty()
                                    || crate::agent::tool_parser::contains_pseudo_tool_call_leak(
                                        &cleaned_summary,
                                    )
                                {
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
                let (fresh_running_bg, has_unconsumed_bg) = rt
                    .tools
                    .get("shell")
                    .and_then(|t| {
                        t.try_as_any()
                            .and_then(|a| a.downcast_ref::<crate::toolkit::shell::ShellTool>())
                            .map(|s| {
                                (
                                    s.list_running_background_tasks(),
                                    s.has_unconsumed_completed_background_tasks(),
                                )
                            })
                    })
                    .unwrap_or_default();
                if is_degenerate_final_output(&raw_response) && !fresh_running_bg.is_empty() {
                    let orig_len = raw_response.len();
                    let running_ids = fresh_running_bg
                        .iter()
                        .map(|t| t.id.as_str())
                        .collect::<Vec<_>>()
                        .join(", ");
                    let waiting_note = if rt.session_prefers_chinese {
                        format!(
                            "后台任务 {running_ids} 正在运行中，完成后将自动继续并更新最终结果。"
                        )
                    } else {
                        format!(
                            "Background task(s) {running_ids} are running — will automatically resume and update the final result once finished."
                        )
                    };
                    if orig_len > 0 || rt.yielded_up_to > 0 {
                        yield PhaseItem::Event(AgentEvent::TransientIntermediateEnd);
                    }
                    raw_response = waiting_note.clone();
                    rt.yielded_up_to = rt.buffer.len();
                    yield PhaseItem::Event(AgentEvent::content(waiting_note));
                    recovered_foreshadow_via_summary = true;
                    rt.stream_loop_aborted = false;
                } else if is_degenerate_final_output(&raw_response)
                    && !running_bg.is_empty()
                    && has_unconsumed_bg
                {
                    let orig_len = raw_response.len();
                    let finished_note = if rt.session_prefers_chinese {
                        "后台任务已完成，正在自动整理最终结果。".to_string()
                    } else {
                        "Background task(s) finished — automatically resuming with the final result.".to_string()
                    };
                    if orig_len > 0 || rt.yielded_up_to > 0 {
                        yield PhaseItem::Event(AgentEvent::TransientIntermediateEnd);
                    }
                    raw_response = finished_note.clone();
                    rt.yielded_up_to = rt.buffer.len();
                    yield PhaseItem::Event(AgentEvent::content(finished_note));
                    recovered_foreshadow_via_summary = true;
                    rt.stream_loop_aborted = false;
                } else if is_degenerate_final_output(&raw_response) {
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
                         Reply in the same language as the user. \
                         Do NOT output any tool calls or JSON arrays — respond in plain text only."
                    } else {
                        "Please respond to the user's message directly and concisely in plain text. \
                         Reply in the same language as the user. \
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

                    let orig_req = rt.original_request_for_llm().to_string();
                    match collect_tool_free_summary(
                        &rt.llm_interface,
                        &rt.internal_state,
                        &rt.turn_context,
                        rt.effective_max,
                        6,
                        &orig_req,
                        &retry_prompt,
                        &mut rt.transient_guard_assistant,
                        true,
                        rt.safeguards.interrupt_signal.as_ref(),
                    )
                    .await
                    {
                        Ok((cleaned, retry_content)) => {
                            let needs_transient_reset = orig_len > 0 || rt.yielded_up_to > 0;
                            if !cleaned.trim().is_empty()
                                && !is_degenerate_final_output(&cleaned)
                                && !crate::agent::tool_parser::contains_pseudo_tool_call_leak(
                                    &cleaned,
                                )
                            {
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
                            } else if !rt.all_round_tool_results.is_empty()
                            && !rt
                                .safeguards
                                .interrupt_signal
                                .as_ref()
                                .is_some_and(|rx| *rx.borrow())
                        {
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

#[cfg(test)]
mod verification_guard_tests {
    use super::needs_live_verification_tool_round;

    #[test]
    fn verification_guard_skips_single_turn_and_fires_on_multiturn_zero_tool_verify() {
        // Standalone Q&A (no prior tools in conversation) -> never fires.
        assert!(!needs_live_verification_tool_round(
            "Verify what rule syntax is valid.",
            false,
            0,
            true,
            false,
            false,
            false,
            false,
        ));
        // Multi-turn operational verification with 0 tools -> fires.
        assert!(needs_live_verification_tool_round(
            "Verify `failover_handover.md` and rule `coldroom-a06-failover-guard`.",
            true,
            0,
            true,
            false,
            false,
            false,
            false,
        ));
        // Already executed at least 1 tool in this turn -> never fires.
        assert!(!needs_live_verification_tool_round(
            "Verify `failover_handover.md` and rule `coldroom-a06-failover-guard`.",
            true,
            1,
            false,
            false,
            false,
            false,
            false,
        ));
    }
}

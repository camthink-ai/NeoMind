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
    ReturnEarly,
}

fn is_interrupted(rt: &ReactTurnState) -> bool {
    rt.safeguards
        .interrupt_signal
        .as_ref()
        .is_some_and(|rx| *rx.borrow())
}

async fn build_interrupt_end_event(
    internal_state: &Arc<tokio::sync::RwLock<AgentInternalState>>,
    stream_owner: &str,
    reason_label: &str,
) -> AgentEvent {
    let mut state = internal_state.write().await;
    state
        .task_state
        .abandon_owned_operations_on_interrupt(stream_owner, reason_label);
    let reason = crate::agent::task_continuity::StreamEndReason::Interrupted;
    let goal = state.task_state.system_goal_status();
    state.stamp_final_goal_on_last_assistant(goal, reason);
    AgentEvent::final_end(&state.task_state, reason, None)
}

pub(super) fn should_treat_bg_tasks_as_active_for_no_tool_turn(
    has_running_bg: bool,
    _tool_iteration_count: usize,
    all_round_tool_results_empty: bool,
    synthetic_continuation: bool,
) -> bool {
    has_running_bg && (!all_round_tool_results_empty || synthetic_continuation)
}

pub(crate) fn should_suppress_stub_gate_for_pending_confirm(
    pending_bulk_delete_turn: Option<u64>,
    current_turn: u64,
    has_pending_confirm_requests: bool,
) -> bool {
    pending_bulk_delete_turn == Some(current_turn) || has_pending_confirm_requests
}

pub(crate) fn should_trigger_loop_abort_recovery(is_repetitive: bool, raw_response: &str) -> bool {
    if !is_repetitive {
        return false;
    }
    let cleaned = remove_tool_calls_from_response(raw_response);
    let trimmed = neomind_llm_loop::narration_guard::trim_repetitive_loop_tail_aborted(&cleaned);
    trimmed.trim().chars().count() < 160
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

                // === STRUCTURAL TASK-STATE / POST-RUN EDIT RECOVERY ===
                let turn_budget = super::super::turn_policy::TurnBudget {
                    iteration: rt.tool_iteration_count,
                    max_iterations: rt.effective_max_tool_iterations(),
                    wall_clock_exhausted: rt.turn_started_at.elapsed() >= rt.turn_wall_clock_budget,
                    truncation_retries: rt.truncation_retries,
                    max_truncation_retries: 1,
                    foreshadow_continues: rt.foreshadow_continues,
                    max_foreshadow_continues: FORESHADOW_CONTINUE_MAX,
                    forced_continue_max: FORCED_CONTINUE_MAX,
                };
                let native_tools = rt.llm_interface.supports_native_tools().await;
                let policy_cfg = super::super::turn_policy::GuardPolicy {
                    guards_disabled: rt.guards_disabled,
                    native_tools,
                };
                let trimmed_reply = raw_response.trim();
                let (
                    ts_active_unfinished,
                    clear_stale_progress_loop,
                    is_continuation,
                    has_same_turn_pending_confirm,
                ) = {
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
                    // On a Continue follow-up turn, the carried-over Unknown op
                    // from an earlier turn must retain its `InquireUnknown`
                    // next_action rather than being pruned as stale.
                    let has_unresolved_unknown_op = st
                        .task_state
                        .operation(cur_op_id)
                        .is_some_and(|op| {
                            op.status == crate::agent::task_continuity::OperationStatus::Unknown
                        })
                        || st.task_state.operations.iter().any(|op| {
                            op.origin_turn_id == rt.current_turn_id
                                && op.status
                                    == crate::agent::task_continuity::OperationStatus::Unknown
                        });
                    let mut stale = false;
                    let next_action_unfinished = st.task_state.next_action.as_ref().is_some_and(|next| {
                        stale = next.source == "progress_loop"
                            && !has_unresolved_unknown_op
                            && (!rt.successful_mutations.is_empty()
                                || rt.has_unrecovered_tool_failure);
                        !stale
                    });
                    let active = st.task_state.status == crate::agent::task_continuity::TaskStatus::Active
                        && (next_action_unfinished || has_active_op_in_turn);
                    let has_prior_tool_activity = !st.task_state.operations.is_empty()
                        || st.memory.iter().any(|m| {
                            m.role == "tool"
                                || m.tool_calls
                                    .as_ref()
                                    .is_some_and(|calls| !calls.is_empty())
                        });
                    let is_cont = (crate::agent::task_continuity::is_continuation_phrase(
                        &rt.user_message,
                    ) || crate::agent::task_continuity::has_continuation_lead_in(
                        &rt.user_message,
                    )) && has_prior_tool_activity;
                    let now_ms = crate::agent::task_continuity::TaskState::now_ms();
                    let has_current_turn_confirm = st
                        .task_state
                        .pending_confirm_requests
                        .iter()
                        .any(|c| c.issued_turn == rt.call_site_turn && c.valid_until_ms > now_ms);
                    let pending_confirm = should_suppress_stub_gate_for_pending_confirm(
                        st.task_state
                            .pending_bulk_delete
                            .as_ref()
                            .filter(|p| !p.subset_narrowed)
                            .map(|p| p.turn),
                        rt.call_site_turn,
                        has_current_turn_confirm,
                    );
                    (active, stale, is_cont, pending_confirm)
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
                let raw_running_bg = rt
                    .tools
                    .get("shell")
                    .and_then(|t| {
                        t.try_as_any()
                            .and_then(|a| a.downcast_ref::<crate::toolkit::shell::ShellTool>())
                            .map(|s| s.list_running_background_tasks())
                    })
                    .unwrap_or_default();
                let running_bg = rt.filter_turn_relevant_running_bg(&raw_running_bg);
                let has_running_bg_tasks = should_treat_bg_tasks_as_active_for_no_tool_turn(
                    !running_bg.is_empty(),
                    rt.tool_iteration_count,
                    rt.all_round_tool_results.is_empty(),
                    rt.synthetic_continuation,
                );
                let task_view = super::super::turn_policy::TaskStateView {
                    has_active_unfinished_op: !is_clarifying_q && ts_active_unfinished,
                    has_successful_mutations: !rt.successful_mutations.is_empty(),
                    has_running_bg_tasks,
                    has_same_turn_pending_confirm,
                    is_continuation,
                };
                let registered_tools = rt.tools.list();
                let data_dir = rt
                    .tools
                    .get("file_read")
                    .and_then(|t| {
                        t.try_as_any()
                            .and_then(|a| a.downcast_ref::<crate::toolkit::file_read::FileReadTool>())
                    })
                    .map(|f| f.data_dir().to_path_buf())
                    .or_else(|| std::env::var_os("NEOMIND_DATA_DIR").map(std::path::PathBuf::from));
                let unread_requested_files = if rt.tool_iteration_count > 0 {
                    let shell_cmds: Vec<String> =
                        rt.recently_executed_commands.iter().cloned().collect();
                    super::super::turn_policy::extract_unread_requested_files(
                        &rt.user_message,
                        data_dir.as_deref(),
                        &rt.touched_file_paths,
                        &shell_cmds,
                    )
                } else {
                    Vec::new()
                };
                let unexecuted_cli_command = if rt.tool_iteration_count > 0
                    && !rt.has_unrecovered_tool_failure
                    && !is_clarifying_q
                    && !super::super::turn_policy::user_requests_plan_only_or_no_exec(
                        &rt.user_message,
                    )
                    && !super::super::turn_policy::user_requests_howto_or_example(
                        &rt.user_message,
                    )
                {
                    let shell_cmds: Vec<String> =
                        rt.recently_executed_commands.iter().cloned().collect();
                    super::super::turn_policy::extract_unexecuted_mutating_neomind_command(
                        &raw_response,
                        &shell_cmds,
                    )
                } else {
                    None
                };
                let is_degenerate = is_degenerate_final_output(&raw_response);
                let is_repetitive = rt.stream_loop_aborted
                    || neomind_llm_loop::narration_guard::is_repetitive_output_loop(&raw_response);
                let will_loop_abort_recover =
                    should_trigger_loop_abort_recovery(is_repetitive, &raw_response);
                let search_breaker_tripped = rt.last_round_hit_search_breaker;

                let stop_gate_reply_trimmed = if is_repetitive && !will_loop_abort_recover {
                    let cleaned_raw = remove_tool_calls_from_response(&raw_response);
                    if rt.stream_loop_aborted {
                        neomind_llm_loop::narration_guard::trim_repetitive_loop_tail_aborted(
                            &cleaned_raw,
                        )
                    } else {
                        neomind_llm_loop::narration_guard::trim_repetitive_loop_tail(&cleaned_raw)
                    }
                } else {
                    raw_response.clone()
                };
                let trimmed_summary_chars = stop_gate_reply_trimmed.trim().chars().count();
                let has_long_post_mutation_summary = task_view.has_successful_mutations
                    && !rt.stream_loop_aborted
                    && trimmed_summary_chars >= 200;
                let skip_gate_for_long_post_mutation_report = task_view.has_successful_mutations
                    && !rt.has_unrecovered_tool_failure
                    && !rt.stream_loop_aborted
                    && !is_repetitive
                    && trimmed_summary_chars >= 1500;
                let soft_nudge_escalatable = rt.round_is_nudge
                    && rt.last_nudge_was_soft_stub
                    && !has_long_post_mutation_summary
                    && turn_budget.shared_continue_budget_left()
                    && turn_budget.iteration_budget_left()
                    && !turn_budget.wall_clock_exhausted;
                let budget_slot_exhausted = turn_budget.wall_clock_exhausted
                    || !turn_budget.iteration_budget_left()
                    || !turn_budget.shared_continue_budget_left()
                    || turn_budget.foreshadow_continues >= turn_budget.max_foreshadow_continues;
                let has_dedicated_stop_gate =
                    super::super::stop_gate_sysone::has_active_dedicated_stop_gate(
                        &rt.llm_interface,
                    );
                let budget_exhausted_after_tools = rt.tool_iteration_count > 0
                    && !has_long_post_mutation_summary
                    && budget_slot_exhausted;
                // Avoid incurring an extra main-LLM GBNF classification round on
                // non-System-One nudge replies that already contain a substantive
                // answer (>= 120 chars) with no unrecovered tool failure.
                let non_escalatable_nudge_finalize = rt.round_is_nudge
                    && rt.tool_iteration_count > 0
                    && !has_long_post_mutation_summary
                    && (has_dedicated_stop_gate
                        || trimmed_summary_chars < 120
                        || rt.has_unrecovered_tool_failure);
                let deterministic_recovery_will_fire = !rt.round_is_nudge
                    && !search_breaker_tripped
                    && !budget_slot_exhausted
                    && (will_loop_abort_recover
                        || task_view.has_active_unfinished_op
                        || !unread_requested_files.is_empty()
                        || unexecuted_cli_command.is_some());
                let can_trigger_stub_gate = !policy_cfg.guards_disabled
                    && (!rt.round_is_nudge
                        || soft_nudge_escalatable
                        || non_escalatable_nudge_finalize)
                    && !rt.incomplete_tool_json
                    && !is_degenerate
                    && !deterministic_recovery_will_fire
                    && !task_view.has_running_bg_tasks
                    && !has_same_turn_pending_confirm
                    && (((turn_budget.foreshadow_continues < turn_budget.max_foreshadow_continues
                        || soft_nudge_escalatable
                        || non_escalatable_nudge_finalize)
                        && turn_budget.shared_continue_budget_left()
                        && turn_budget.iteration_budget_left()
                        && !turn_budget.wall_clock_exhausted)
                        || (rt.tool_iteration_count > 0 && search_breaker_tripped)
                        || budget_exhausted_after_tools
                        || non_escalatable_nudge_finalize);

                let skip_gate_for_phatic = rt.tool_iteration_count == 0
                    && !task_view.is_continuation
                    && !rt.has_user_images
                    && super::super::turn_policy::is_pure_phatic_user_message(&rt.user_message)
                    && !rt.thinking_content.contains("<tool_call>")
                    && !rt.thinking_content.contains("<tool_calls>")
                    && !raw_response.contains("<tool_call>")
                    && !raw_response.contains("<tool_calls>");
                let is_unexecuted_action_stub = if can_trigger_stub_gate
                    && !skip_gate_for_phatic
                    && !skip_gate_for_long_post_mutation_report
                    && !rt.safeguards.skip_semantic_stop_gate
                {
                    match super::super::turn_policy::precheck_semantic_stop_gate_for_turn(
                        &stop_gate_reply_trimmed,
                        &rt.thinking_content,
                        !registered_tools.is_empty(),
                        rt.tool_iteration_count > 0 || task_view.is_continuation,
                        has_dedicated_stop_gate,
                    ) {
                        super::super::turn_policy::StopGatePrecheck::Skip => false,
                        super::super::turn_policy::StopGatePrecheck::ImmediateStub => true,
                        super::super::turn_policy::StopGatePrecheck::NeedsClassifier
                            if turn_budget.wall_clock_exhausted =>
                        {
                            false
                        }
                        super::super::turn_policy::StopGatePrecheck::NeedsClassifier => {
                            super::super::stop_gate_sysone::evaluate_semantic_stop_gate_structured(
                                &rt.llm_interface,
                                super::super::stop_gate_sysone::StopGateInput {
                                    user_message: &rt.user_message,
                                    reply: &stop_gate_reply_trimmed,
                                    completed_actions: &rt.successful_mutations,
                                    has_unrecovered_failure: rt.has_unrecovered_tool_failure,
                                },
                                rt.tool_iteration_count + 1,
                            )
                            .await
                        }
                    }
                } else {
                    false
                };

                let attempted_tool_degenerate = is_degenerate
                    && !rt.round_is_nudge
                    && !registered_tools.is_empty()
                    && (rt.thinking_content.contains("<tool_call>")
                        || rt.thinking_content.contains("<tool_calls>")
                        || serde_json::from_str::<serde_json::Value>(raw_response.trim())
                            .ok()
                            .and_then(|v| {
                                v.as_object().map(|o| {
                                    o.contains_key("command") || o.contains_key("_new_operation")
                                })
                            })
                            .unwrap_or(false));
                if attempted_tool_degenerate
                    && !policy_cfg.guards_disabled
                    && !has_same_turn_pending_confirm
                    && !task_view.has_running_bg_tasks
                    && turn_budget.foreshadow_continues < turn_budget.max_foreshadow_continues
                    && turn_budget.shared_continue_budget_left()
                    && turn_budget.iteration_budget_left()
                    && !turn_budget.wall_clock_exhausted
                {
                    rt.foreshadow_continues += 1;
                    rt.last_nudge_was_soft_stub = false;
                    let tool_choice = if policy_cfg.native_tools && !task_view.has_successful_mutations {
                        Some(neomind_core::llm::backend::ToolChoice::Required)
                    } else {
                        None
                    };
                    rt.narration_nudge_pending = Some(
                        neomind_llm_loop::narration_guard::narration_required_tool_prompt_for_mode(
                            policy_cfg.native_tools,
                        )
                        .to_string(),
                    );
                    rt.guard_ledger.record(
                        super::super::guard::GuardKind::ForeshadowContinue,
                        super::super::guard::GuardOutcome::Fired,
                        rt.tool_iteration_count + 1,
                        "attempted_tool_degenerate",
                    );
                    yield PhaseItem::Event(AgentEvent::progress(
                        "Retrying — tool call format was incomplete...".to_string(),
                        "executing",
                        0,
                    ));
                    rt.tool_iteration_count += 1;
                    rt.forced_tool_choice_pending = tool_choice;
                    yield PhaseItem::Event(AgentEvent::TransientIntermediateEnd);
                    yield PhaseItem::Done(NoToolOutcome::ContinueLoop);
                    return;
                }

                let unread_requested_files = if unread_requested_files.is_empty()
                    && rt.tool_iteration_count == 0
                    && is_unexecuted_action_stub
                {
                    let shell_cmds: Vec<String> =
                        rt.recently_executed_commands.iter().cloned().collect();
                    super::super::turn_policy::extract_unread_requested_files(
                        &rt.user_message,
                        data_dir.as_deref(),
                        &rt.touched_file_paths,
                        &shell_cmds,
                    )
                } else {
                    unread_requested_files
                };

                let no_tool_obs = super::super::turn_policy::NoToolObservation {
                    is_degenerate_output: is_degenerate,
                    is_repetitive_loop: will_loop_abort_recover,
                    is_unexecuted_action_stub,
                    round_is_nudge: rt.round_is_nudge,
                    soft_nudge_escalatable,
                    search_breaker_tripped,
                    unread_requested_files,
                    unexecuted_cli_command,
                };
                let decision = super::super::turn_policy::decide_no_tool(
                    &no_tool_obs,
                    &turn_budget,
                    &task_view,
                    &policy_cfg,
                );
                for (kind, outcome, reason) in &decision.ledger_events {
                    rt.guard_ledger.record(*kind, *outcome, rt.tool_iteration_count + 1, reason);
                }

                if let super::super::turn_policy::NextAction::ForceToolRound {
                    kind: _,
                    tool_choice,
                    directive,
                    reason,
                } = decision.action
                {
                    rt.foreshadow_continues += 1;
                    rt.last_nudge_was_soft_stub =
                        matches!(reason, "unexecuted_action_stub" | "repetitive_loop_abort")
                            && tool_choice.is_none();
                    rt.narration_nudge_pending = Some(directive);
                    tracing::info!(
                        round = rt.tool_iteration_count + 1,
                        chars = raw_response.chars().count(),
                        reason = reason,
                        "Foreshadow without tool — bounded foreshadow continue"
                    );
                    let progress_msg = if rt.last_nudge_was_soft_stub
                        && task_view.has_successful_mutations
                    {
                        "Checking whether any requested step remains..."
                    } else {
                        "Retrying — promised action was not executed..."
                    };
                    yield PhaseItem::Event(AgentEvent::progress(
                        progress_msg.to_string(),
                        "executing",
                        0,
                    ));
                    // Do NOT push the UI-wiped transient draft into `state.memory` —
                    // keeping uncommitted retry text out of persisted history avoids
                    // push/pop desync across interrupts, background tasks, and summaries.
                    rt.tool_iteration_count += 1;
                    rt.forced_tool_choice_pending = tool_choice;
                    yield PhaseItem::Event(AgentEvent::TransientIntermediateEnd);
                    yield PhaseItem::Done(NoToolOutcome::ContinueLoop);
                    return;
                }
                rt.last_nudge_was_soft_stub = false;
                let finalize_reason = match decision.action {
                    super::super::turn_policy::NextAction::FinalizeWithSummary { reason } => {
                        Some(reason)
                    }
                    _ => None,
                };
                let finalize_via_summary = finalize_reason.is_some();
                let mut recovered_foreshadow_via_summary = false;
                // Defer `no-result` note until after incomplete_tool_json / empty recovery blocks.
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

                // === RECOVERY: Incomplete tool call JSON or post-breaker stub ===
                // LLM stopped mid-tool-call (e.g. backend token limit) or emitted a
                // short continuation stub after the web_search breaker already tripped.
                // Use a tool-free summary call to answer honestly and wipe the stub.
                if rt.incomplete_tool_json || finalize_via_summary {
                    let is_search_breaker_stub = !rt.incomplete_tool_json
                        && matches!(
                            finalize_reason,
                            Some(super::super::turn_policy::FinalizeReason::RepeatedNoProgress)
                        );
                    if is_search_breaker_stub {
                        tracing::info!(
                            round = rt.tool_iteration_count + 1,
                            "Triggering tool-free summary for search-breaker narration stub"
                        );
                    } else {
                        tracing::info!(
                            round = rt.tool_iteration_count + 1,
                            "Triggering summary for incomplete tool call JSON"
                        );
                    }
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
                    let summary_base = if is_search_breaker_stub {
                            "Additional web searches are blocked for this turn — do NOT attempt or announce another search. \
                             Based on the tool results gathered so far, give the user a direct, honest final answer in the user's language: \
                             report what was found, clearly state any missing information or search limitations, and suggest concrete next steps. \
                             Do NOT output any tool calls or JSON. \
                             Speak directly to the user; never quote internal task-state headers, tool rules, or meta-notes."
                    } else if deduped_results.is_empty() {
                            "The previous attempt did not complete a tool call. \
                             Answer the user's latest request directly and completely in plain text \
                             in the same language as the user (never claim you already answered it earlier \
                             in this turn or ask only whether to continue). \
                             Do NOT output any tool calls or JSON. \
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

                    let force_disable_thinking = turn_budget.wall_clock_exhausted
                        || rt.thinking_content.chars().count() >= 1500;
                    let summary_result = rt.llm_interface.chat_stream_summary_for_task(
                        rt.original_request_for_llm(),
                        &summary_prompt,
                        &summary_history,
                        force_disable_thinking,
                    ).await;

                    match summary_result {
                        Ok(sum_stream) => {
                            let needs_transient_reset = !raw_response.is_empty()
                                || rt.stream_loop_aborted
                                || rt.yielded_up_to > 0;
                            let mut summary_content = String::new();
                            let mut emitted_transient_reset = false;
                            let mut summary_loop_aborted = false;
                            let summary_label = if is_search_breaker_stub {
                                "search_breaker_stub summary"
                            } else {
                                "incomplete_tool_json summary"
                            };
                            let mut stream = super::final_reply::stream_filtered_summary(
                                Box::pin(sum_stream),
                                rt.safeguards.max_stream_duration,
                                rt.safeguards.interrupt_signal.clone(),
                                true,
                                true,
                                needs_transient_reset,
                                summary_label,
                            );
                            let mut summary_interrupted = false;
                            while let Some(item) = futures::StreamExt::next(&mut stream).await {
                                match item {
                                    PhaseItem::Event(ev) => yield PhaseItem::Event(ev),
                                    PhaseItem::Done(out) => {
                                        summary_content = out.raw_content;
                                        emitted_transient_reset = out.emitted_any;
                                        summary_loop_aborted = out.loop_aborted;
                                        summary_interrupted = out.interrupted;
                                    }
                                }
                            }
                            if summary_interrupted || is_interrupted(rt) {
                                tracing::info!(
                                    "Stream interrupted during no-tool recovery summary"
                                );
                                yield PhaseItem::Event(
                                    build_interrupt_end_event(
                                        &rt.internal_state,
                                        &rt.stream_owner,
                                        "user interrupt during summary recovery",
                                    )
                                    .await,
                                );
                                yield PhaseItem::Done(NoToolOutcome::ReturnEarly);
                                return;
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
                            } else {
                                if needs_transient_reset || emitted_transient_reset {
                                    yield PhaseItem::Event(AgentEvent::TransientIntermediateEnd);
                                }
                                rt.yielded_up_to = rt.buffer.len();
                                raw_response.clear();
                                recovered_foreshadow_via_summary = false;
                            }
                        }
                        Err(e) => {
                            tracing::error!("Incomplete JSON summary call failed: {}", e);
                            if !raw_response.is_empty() || rt.yielded_up_to > 0 {
                                yield PhaseItem::Event(AgentEvent::TransientIntermediateEnd);
                            }
                            rt.yielded_up_to = rt.buffer.len();
                            raw_response.clear();
                            recovered_foreshadow_via_summary = false;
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
                    if sanitized.trim().is_empty()
                        && (rt.stream_loop_aborted
                            || neomind_llm_loop::narration_guard::is_repetitive_output_loop(
                                &raw_response,
                            ))
                    {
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
                let (fresh_raw_running_bg, has_unconsumed_bg) = rt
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
                let fresh_running_bg = rt.filter_turn_relevant_running_bg(&fresh_raw_running_bg);
                if is_degenerate_final_output(&raw_response)
                    && task_view.has_running_bg_tasks
                    && !fresh_running_bg.is_empty()
                {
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
                } else if (is_degenerate_final_output(&raw_response)
                    || crate::agent::tool_parser::contains_pseudo_tool_call_leak(&raw_response))
                    && is_interrupted(rt)
                {
                    tracing::info!("Stream interrupted before tool-free empty-reply retry");
                    yield PhaseItem::Event(
                        build_interrupt_end_event(
                            &rt.internal_state,
                            &rt.stream_owner,
                            "user interrupt before empty-reply retry",
                        )
                        .await,
                    );
                    yield PhaseItem::Done(NoToolOutcome::ReturnEarly);
                    return;
                } else if is_degenerate_final_output(&raw_response)
                    || crate::agent::tool_parser::contains_pseudo_tool_call_leak(&raw_response)
                {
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
                    let retry_prompt = if !rt.all_round_tool_results.is_empty() {
                        "Based on the tool execution results already in the conversation above, \
                         provide a direct and concise final answer to the user's request. \
                         Reply in the same language as the user. \
                         Do NOT output any tool calls or JSON arrays — respond in plain text only."
                    } else {
                        "Please respond to the user's message directly and concisely in plain text. \
                         Reply in the same language as the user. \
                         Do NOT output any tool calls or JSON arrays."
                    };

                    let orig_req = rt.original_request_for_llm().to_string();
                    match collect_tool_free_summary(
                        &rt.llm_interface,
                        &rt.internal_state,
                        &rt.turn_context,
                        rt.effective_max,
                        6,
                        &orig_req,
                        retry_prompt,
                        true,
                        rt.safeguards.interrupt_signal.as_ref(),
                    )
                    .await
                    {
                        Ok((cleaned, retry_content)) => {
                            if is_interrupted(rt) {
                                tracing::info!(
                                    "Stream interrupted during tool-free no-thinking retry"
                                );
                                yield PhaseItem::Event(
                                    build_interrupt_end_event(
                                        &rt.internal_state,
                                        &rt.stream_owner,
                                        "user interrupt during tool-free retry",
                                    )
                                    .await,
                                );
                                yield PhaseItem::Done(NoToolOutcome::ReturnEarly);
                                return;
                            }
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
                                rt.thinking_content.clear();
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
                                rt.thinking_content.clear();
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
                                rt.thinking_content.clear();
                                yield PhaseItem::Event(AgentEvent::content(fallback));
                                recovered_foreshadow_via_summary = true;
                                rt.stream_loop_aborted = false;
                            }
                        }
                        Err(e) => {
                            if is_interrupted(rt) {
                                tracing::info!(
                                    "Stream interrupted while tool-free no-thinking retry failed"
                                );
                                yield PhaseItem::Event(
                                    build_interrupt_end_event(
                                        &rt.internal_state,
                                        &rt.stream_owner,
                                        "user interrupt during tool-free retry",
                                    )
                                    .await,
                                );
                                yield PhaseItem::Done(NoToolOutcome::ReturnEarly);
                                return;
                            }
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
                            rt.thinking_content.clear();
                            yield PhaseItem::Event(AgentEvent::content(fallback));
                            recovered_foreshadow_via_summary = true;
                            rt.stream_loop_aborted = false;
                        }
                    }
                }

                if is_interrupted(rt) {
                    tracing::info!("Stream interrupted before persisting no-tool reply");
                    yield PhaseItem::Event(
                        build_interrupt_end_event(
                            &rt.internal_state,
                            &rt.stream_owner,
                            "user interrupt before persist",
                        )
                        .await,
                    );
                    yield PhaseItem::Done(NoToolOutcome::ReturnEarly);
                    return;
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

                // If post-stream dedup/loop-trim rewrote already-streamed prose
                // (e.g. a 2x duplicated essay after a stray `</think>`), replace
                // the live UI copy so display matches persisted session history.
                if response_to_save != cleaned_for_save
                    && !response_to_save.trim().is_empty()
                    && rt.yielded_up_to > 0
                {
                    tracing::info!(
                        before_chars = cleaned_for_save.chars().count(),
                        after_chars = response_to_save.chars().count(),
                        "Post-stream repetition/duplicate trim applied; syncing live output"
                    );
                    yield PhaseItem::Event(AgentEvent::TransientIntermediateEnd);
                    yield PhaseItem::Event(AgentEvent::content(response_to_save.clone()));
                    rt.yielded_up_to = rt.buffer.len();
                }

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
mod tests {
    use super::super::state::filter_turn_relevant_bg_tasks;
    use super::{
        should_suppress_stub_gate_for_pending_confirm, should_trigger_loop_abort_recovery,
    };
    use crate::toolkit::shell::tasks::BackgroundTaskSnapshot;
    use std::collections::HashSet;

    fn sample_bg_task(id: &str) -> BackgroundTaskSnapshot {
        BackgroundTaskSnapshot {
            id: id.to_string(),
            session_id: "s1".to_string(),
            command: "sleep 60".to_string(),
            status: "running".to_string(),
            started_at_ms: 0,
            finished_at_ms: None,
            elapsed_ms: 5_000,
            exit_code: None,
            output_tail: String::new(),
            manually_stopped: false,
            ttl_remaining_secs: Some(295),
        }
    }

    #[test]
    fn turn_relevant_running_bg_tasks_ignores_preexisting_tasks_on_new_turns() {
        let old = sample_bg_task("bg_old");
        let new = sample_bg_task("bg_new");
        let initial: HashSet<String> = ["bg_old".to_string()].into_iter().collect();

        // Pre-existing task alone on a normal unrelated turn must NOT suppress Stop Gate
        // or inject background-wait stop hints into `round_prep`.
        assert!(
            filter_turn_relevant_bg_tasks(std::slice::from_ref(&old), &initial, false, false)
                .is_empty()
        );
        // Synthetic auto-resume continuation or explicit `task` tool call keeps it active.
        assert_eq!(
            filter_turn_relevant_bg_tasks(std::slice::from_ref(&old), &initial, true, false).len(),
            1
        );
        assert_eq!(
            filter_turn_relevant_bg_tasks(std::slice::from_ref(&old), &initial, false, true).len(),
            1
        );
        // A brand-new background task spawned during THIS turn is returned while filtering out stale ones.
        let filtered = filter_turn_relevant_bg_tasks(&[old, new], &initial, false, false);
        assert_eq!(filtered.len(), 1);
        assert_eq!(filtered[0].id, "bg_new");
    }

    #[test]
    fn suppress_stub_gate_for_pending_confirm_cases() {
        assert!(should_suppress_stub_gate_for_pending_confirm(
            Some(5),
            5,
            false
        ));
        assert!(!should_suppress_stub_gate_for_pending_confirm(
            Some(4),
            5,
            false
        ));
        assert!(should_suppress_stub_gate_for_pending_confirm(None, 5, true));
        assert!(!should_suppress_stub_gate_for_pending_confirm(
            None, 5, false
        ));
    }

    #[test]
    fn loop_abort_recovery_only_wipes_short_stalls_not_substantive_replies() {
        let hesitation_loop = "我现在调用 shell 运行脚本。\n执行。\n好，现在调用。\n".repeat(16);
        assert!(!should_trigger_loop_abort_recovery(false, &hesitation_loop));
        assert!(should_trigger_loop_abort_recovery(true, &hesitation_loop));

        let substantive_prefix = "\
冷库区域温度在过去两小时内保持平稳运行，巡检日志未见制冷压缩机异常停机记录。
配电房三相电压均在额定误差范围内波动，UPS 后备电池健康度检测维持正常水平。
仓储车间湿度传感器已完成季度人工校准，当前采集频率满足厂区节能审计要求。
外排风系统变频风机运行噪声低于环保标准上限，滤网压差仍在免清洗区间之内。
建议下周一例行巡检时重点抽检北侧货梯门封条密封性，并同步归档本周期维保工单。\n";
        let trailing_loop = "\n（以上为完整汇总。）\n\n（说明：以上为完整汇总，如需后续动作请明确指示。）\n\n（当前状态：汇总已完成，等待指示。）\n\n（若任务到此为止，可给出摘要。）\n\n（如需继续，请给出明确方向。）";
        let full = format!("{substantive_prefix}{trailing_loop}");
        assert!(!should_trigger_loop_abort_recovery(true, &full));
    }
}

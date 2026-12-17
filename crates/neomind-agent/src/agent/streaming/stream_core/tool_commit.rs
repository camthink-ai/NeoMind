use super::super::thinking::cleanup_thinking_content;
use crate::agent::tool_parser::remove_tool_calls_from_response;
use crate::agent::types::{AgentEvent, AgentMessage, ToolCall};
use futures::Stream;
use neomind_llm_loop::result_sanitizer::sanitize_tool_result_for_prompt;
use std::pin::Pin;

use super::loop_guards::{
    SHELL_FILE_WRITE_BLOCK_PREFIX, extract_last_device_image_url, extract_shell_file_write_target,
    failing_or_similar_shell_streak, file_rewrite_loop_hint, image_failure_progress,
    is_bulk_shell_list_command, shell_loop_hint_for_command, synthesize_device_control_mutation,
    total_file_rewrite_loop_hint, unexecuted_shell_file_write_hint, windowed_churn_loop_hint,
};
use super::state::*;
use super::tool_batch::ToolBatchExecuted;
use super::turn_prep::extract_tool_graph_observation;
use super::*;

pub(super) struct ToolLoopEndInfo {
    pub(super) round_has_errors: bool,
    pub(super) force_summary: bool,
    pub(super) skill_exploration_exhausted: bool,
}

pub(super) enum ToolCommitOutcome {
    ContinueLoop,
    LoopEnded(ToolLoopEndInfo),
}

pub(super) fn run_tool_commit<'a>(
    rt: &'a mut ReactTurnState,
    batch: ToolBatchExecuted,
) -> Pin<Box<dyn Stream<Item = PhaseItem<ToolCommitOutcome>> + Send + 'a>> {
    Box::pin(async_stream::stream! {
        let ToolBatchExecuted {
            tool_calls_to_execute,
            tool_results_executed,
            pre_observed_indices,
            pre_invalidated_indices,
        } = batch;
                let mut tool_calls_with_results: Vec<ToolCall> = Vec::new();
                let mut tool_call_results: Vec<(String, String)> = Vec::new();
                // Compare actual outcomes before advisory/cache-reference
                // decoration; those annotations are not new information.
                let mut round_progress_results: Vec<(String, String)> = Vec::new();
                let mut round_has_errors = false;
                let mut round_had_recovery_success = false;
                let mut round_had_non_edit_success = false;
                let mut round_other_progress = false;
                let mut round_had_skill = false;
                let mut round_had_successful_mutation = false;
                let mut round_edited_paths: Vec<String> = Vec::new();
                let mut round_had_file_edit_success = false;
                let mut round_effective_file_writes: Vec<String> = Vec::new();
                let mut round_last_effective_file_write: Option<String> = None;
                let mut round_had_shell_success = false;
                let mut round_had_shell_failure = false;
                let mut round_had_real_shell_exec = false;
                let mut round_had_non_neomind_shell_exec = false;
                let mut round_shell_file_writes: Vec<String> = Vec::new();
                let mut round_had_consec_rewrite_block = false;
                let mut round_had_total_rewrite_block = false;
                let round_had_task_stop = tool_results_executed.iter().any(|(_, name, exec)| {
                    let real_name = crate::tools::resolve_tool_name(name);
                    super::tool_batch::is_task_stop_call(&real_name, &exec.arguments)
                        && exec
                            .result
                            .as_ref()
                            .is_ok_and(|out| crate::toolkit::tool::effective_success(&real_name, out))
                });
                let mut round_had_fresh_bg_handoff = false;
                let mut this_round_success_sigs: std::collections::HashSet<String> =
                    std::collections::HashSet::new();
                for (idx, name, execution) in tool_results_executed {
                    // Use arguments from the execution result (preserves per-call arguments for same-name tools)
                    // NM-247: strip host PreparedInvoke carriage before
                    // model-visible tool-call persistence / history.
                    let mut exec_arguments = execution.arguments.clone();
                    crate::agent::task_continuity::strip_host_prepared_from_arguments(
                        &mut exec_arguments,
                    );
                    // Unified canonical fingerprint shared across read-only
                    // loop detection, duplicate advisory, and write ledger.
                    let real_name = crate::tools::resolve_tool_name(&name);
                    let canonical_sig = super::super::intent::canonical_tool_call_fingerprint(
                        &name,
                        &exec_arguments,
                    );
                    let is_new_call = rt.seen_tool_sigs.insert(canonical_sig.clone());
                    if crate::tool_graph::is_enabled() && !pre_observed_indices.contains(&idx) {
                        if let Err(crate::toolkit::error::ToolError::Execution(msg)) = &execution.result
                            && msg.contains("Catastrophic host reset/reboot") {
                                rt.tool_graph_bb.pending_host_mutation_turn =
                                    Some(u32::try_from(rt.call_site_turn).unwrap_or(u32::MAX));
                            }
                        let (tg_ok, tg_stdout) =
                            extract_tool_graph_observation(&real_name, &execution.result);
                        rt.tool_graph_bb.observe_tool_result(&name, &exec_arguments, tg_ok, &tg_stdout);
                    }
                    if !execution.start_emitted {
                        yield PhaseItem::Event(AgentEvent::tool_call_start_round(
                            &name,
                            exec_arguments.clone(),
                            rt.display_round(),
                        ));
                    }

                    let resumed = matches!(
                        &execution.result,
                        Ok(out) if out.data.get("_operation_resume").and_then(|v| v.as_bool()) == Some(true)
                            || out.data.get("_not_reexecuted").and_then(|v| v.as_bool()) == Some(true)
                    );
                    let is_bg_task_action =
                        super::loop_guards::is_background_task_action(&real_name, &exec_arguments);
                    let is_background_handoff = real_name == "shell"
                        && !is_bg_task_action
                        && matches!(
                            &execution.result,
                            Ok(out) if out.data.get("background").and_then(|v| v.as_bool()) == Some(true)
                        );
                    let is_already_running_bg = is_background_handoff
                        && matches!(
                            &execution.result,
                            Ok(out) if out.data.get("already_running").and_then(|v| v.as_bool()) == Some(true)
                        );
                    let is_fresh_bg_handoff = is_background_handoff && !is_already_running_bg;
                    if is_fresh_bg_handoff {
                        round_had_fresh_bg_handoff = true;
                    }

                    // Mutation-flavored SHELL commands that effectively
                    // SUCCEEDED this turn (and were actually executed, not
                    // PreferKnown resumes or background handoffs still running),
                    // as raw strings — feeds the turn-end completeness note.
                    if !resumed && !is_background_handoff && real_name == "shell" {
                        if let Some(cmd) =
                            exec_arguments.get("command").and_then(|v| v.as_str())
                            && matches!(
                                &execution.result,
                                Ok(out) if crate::toolkit::tool::effective_success("shell", out)
                            ) {
                                if super::super::intent::is_mutation_command(cmd) {
                                    rt.successful_mutations.push(cmd.to_string());
                                }
                                for (domain, target) in
                                    super::super::tool_exec::extract_all_neomind_delete_targets(cmd)
                                {
                                    let seen = rt.turn_delete_targets.entry(domain).or_default();
                                    if !target.is_empty() && !seen.contains(&target) {
                                        seen.push(target);
                                    }
                                }
                            }
                    } else if !resumed
                        && real_name == "device_command"
                        && matches!(
                            &execution.result,
                            Ok(out) if crate::toolkit::tool::effective_success("device_command", out)
                        )
                    {
                        // Structured device_command never entered
                        // successful_mutations (shell-only), so turn-end
                        // emitted a false Delivery mismatch when the
                        // intended control already delivered.
                        if let Some(synth) =
                            synthesize_device_control_mutation(&exec_arguments)
                        {
                            rt.successful_mutations.push(synth);
                        }
                    } else if !resumed
                        && matches!(real_name.as_str(), "file_write" | "file_edit")
                        && matches!(
                            &execution.result,
                            Ok(out)
                                if crate::toolkit::tool::effective_success(&real_name, out)
                                    && out
                                        .data
                                        .get("identical")
                                        .and_then(|v| v.as_bool())
                                        != Some(true)
                        )
                    {
                        let path = exec_arguments
                            .get("path")
                            .or_else(|| exec_arguments.get("file_path"))
                            .and_then(|v| v.as_str())
                            .unwrap_or("");
                        rt.successful_mutations
                            .push(format!("{real_name} {path}").trim().to_string());
                    }
                    // Round 2: finalize Operation status + confirm steps.
                    // PreferKnown resume skips finalize (already terminal).
                    let mut workspace_modified = false;
                    {
                        let mut state = rt.internal_state.write().await;
                        if crate::tool_graph::is_enabled() {
                            rt.tool_graph_bb.merge_persistent_into(&mut state.tool_graph_blackboard);
                        }
                        if let Some(op_id) = execution.operation_id.as_deref() {
                            let in_progress = matches!(
                                &execution.result,
                                Ok(out) if out.data.get("_operation_in_progress").and_then(|v| v.as_bool()) == Some(true)
                            );
                            if !resumed && is_background_handoff {
                                // Still running asynchronously — release the write lease
                                // without locking `Succeeded` or turning into `Unknown`.
                                if state.task_state.release_background_handoff_operation(op_id) {
                                    state.persist_op_ledger_terminal_best_effort();
                                }
                            } else if !resumed && !in_progress {
                                let mut cache =
                                    std::mem::take(&mut state.large_data_cache);
                                crate::agent::task_continuity::finalize_operation_from_tool_result(
                                    &mut state.task_state,
                                    &mut cache,
                                    op_id,
                                    &name,
                                    &execution.result,
                                );
                                state.large_data_cache = cache;
                                // Persist terminal Succeeded/Failed/Unknown
                                // after the side-effect tool settles.
                                state.persist_op_ledger_terminal_best_effort();
                            }
                        }
                        if !resumed
                            && !is_background_handoff
                            && matches!(
                                &execution.result,
                                Ok(out) if crate::toolkit::tool::effective_success(
                                    &real_name, out
                                )
                            )
                        {
                            let result_body = match &execution.result {
                                Ok(out) => out.data.to_string(),
                                Err(e) => e.to_string(),
                            };
                            let result_fp =
                                crate::agent::task_continuity::result_fingerprint(&result_body);
                            let target = crate::agent::task_continuity::extract_operation_target(
                                &exec_arguments,
                            );
                            let summary =
                                crate::agent::task_continuity::build_structured_summary(
                                    &real_name,
                                    "succeeded",
                                    &result_body,
                                    target.as_deref(),
                                    None,
                                );
                            state.task_state.confirm_step_from_tool(
                                &real_name,
                                &canonical_sig,
                                &result_fp,
                                summary,
                            );
                            let is_identical_noop_write = real_name == "file_write"
                                && execution.result.as_ref().is_ok_and(|out| {
                                    out.data.get("identical").and_then(|v| v.as_bool())
                                        == Some(true)
                                });
                            let is_host_mutating_shell = real_name == "shell"
                                && exec_arguments
                                    .get("command")
                                    .and_then(|v| v.as_str())
                                    .is_some_and(|cmd| {
                                        !cmd.trim_start().starts_with("neomind ")
                                            && super::super::intent::is_mutation_command(&cmd.to_lowercase())
                                    });
                            let is_workspace_file_mutation =
                                matches!(real_name.as_str(), "file_write" | "file_edit")
                                    && !is_identical_noop_write;
                            if !pre_invalidated_indices.contains(&idx)
                                && (is_workspace_file_mutation || is_host_mutating_shell)
                            {
                                state.task_state.invalidate_failed_shell_operations();
                                state
                                    .task_state
                                    .invalidate_succeeded_workspace_shell_operations();
                                workspace_modified = true;
                            }
                            if let Ok(out) = &execution.result {
                                let op_id = execution.operation_id.clone();
                                state.task_state.observe_tool_result_for_goal(
                                    &real_name,
                                    &exec_arguments,
                                    &out.data,
                                    op_id.as_deref(),
                                );
                                // P2-2: if `neomind operation get <op_id>` confirmed a previously
                                // `Unknown` operation reached a terminal state (`succeeded`/`failed`),
                                // reconcile TaskState, persist the ledger, and sync `_new_operation`
                                // protocol exposure below.
                                if state.task_state.reconcile_operation_lookup_tool_result(
                                    &real_name,
                                    &exec_arguments,
                                    &out.data,
                                ) {
                                    state.persist_op_ledger_terminal_best_effort();
                                }
                            }
                        }
                    }
                    if workspace_modified {
                        rt.failed_tool_signatures
                            .lock()
                            .unwrap()
                            .retain(|k, _| !super::tool_batch::is_workspace_shell_failure_key(k));
                        if let Some(shell) = rt.tools.get("shell").and_then(|t| {
                            t.try_as_any()
                                .and_then(|a| a.downcast_ref::<crate::toolkit::shell::ShellTool>())
                        }) {
                            shell.mark_workspace_modified();
                        }
                    }
                    // Drain any confirm-removed notices emitted by operation reconciliation.
                    {
                        let recon_notices = rt.internal_state
                            .write()
                            .await
                            .task_state
                            .drain_confirm_lifecycle_notices();
                        for notice in recon_notices {
                            match notice {
                                crate::agent::task_continuity::ConfirmLifecycleNotice::Requested(
                                    confirm,
                                ) => {
                                    yield PhaseItem::Event(AgentEvent::authorize_confirm_request(&confirm));
                                }
                                crate::agent::task_continuity::ConfirmLifecycleNotice::Removed {
                                    request_id,
                                    reason,
                                } => {
                                    yield PhaseItem::Event(AgentEvent::authorize_confirm_removed(request_id, reason));
                                }
                            }
                        }
                    }

                    // Duplicate-call advisory (read-only layer, canonical fingerprint):
                    // non-reusable tool, identical canonical signature, succeeded LAST
                    // round. Tag the result value; execution already happened.
                    let skip_dup_check = REUSABLE_TOOLS.contains(&real_name.as_str())
                        || is_bg_task_action
                        || is_fresh_bg_handoff
                        || (round_had_task_stop && real_name == "shell");
                    let was_dup =
                        !skip_dup_check && rt.last_round_success_sigs.contains(&canonical_sig);

                    let outcome = match &execution.result {
                        Ok(output) => serde_json::json!({
                            "success": output.success,
                            "data": output.data,
                            "error": output.error,
                        }).to_string(),
                        Err(error) => error.to_string(),
                    };
                    let progress_outcome = if is_already_running_bg
                        && let Ok(output) = &execution.result
                    {
                        super::loop_guards::already_running_progress_outcome(&output.data)
                    } else {
                        outcome
                    };
                    let succeeded = execution.result.as_ref().is_ok_and(|output|
                        crate::toolkit::tool::effective_success(
                            &real_name, output,
                        )
                    );
                    if let Err(err) = &execution.result
                        && matches!(real_name.as_str(), "file_write" | "shell")
                    {
                        let err_msg = err.to_string();
                        if err_msg.contains(super::loop_guards::FILE_REWRITE_BLOCK_PREFIX) {
                            round_had_consec_rewrite_block = true;
                        }
                        if err_msg.contains(super::loop_guards::TOTAL_FILE_REWRITE_BLOCK_PREFIX)
                            || err_msg.contains(SHELL_FILE_WRITE_BLOCK_PREFIX)
                        {
                            round_had_total_rewrite_block = true;
                        }
                    }
                    let is_skill_mutation = real_name == "skill"
                        && matches!(
                            exec_arguments.get("action").and_then(|v| v.as_str()),
                            Some("create" | "update" | "delete")
                        );
                    round_had_skill |= real_name == "skill" && !is_skill_mutation;
                    let is_identical_noop_write = real_name == "file_write"
                        && execution.result.as_ref().is_ok_and(|out| {
                            out.data.get("identical").and_then(|v| v.as_bool()) == Some(true)
                        });
                    if real_name == "shell" {
                        if succeeded {
                            round_had_shell_success = true;
                        } else {
                            round_had_shell_failure = true;
                        }
                        let cmd = exec_arguments
                            .get("command")
                            .and_then(|v| v.as_str())
                            .unwrap_or("");
                        if let Some(target) = extract_shell_file_write_target(cmd) {
                            if succeeded {
                                round_effective_file_writes.push(target.clone());
                                round_last_effective_file_write = Some(target.clone());
                                round_shell_file_writes.push(target);
                            }
                        } else if execution.result.is_ok()
                            && !super::loop_guards::is_trivial_non_exec_shell_cmd(cmd)
                        {
                            round_had_real_shell_exec = true;
                            if !super::super::dedup::is_neomind_cli_command(cmd) {
                                round_had_non_neomind_shell_exec = true;
                            }
                        }
                    } else if succeeded
                        && !is_identical_noop_write
                        && matches!(real_name.as_str(), "file_edit" | "file_write")
                        && let Some(p) = execution
                            .result
                            .as_ref()
                            .ok()
                            .and_then(|out| out.data.get("path").and_then(|v| v.as_str()))
                            .or_else(|| {
                                exec_arguments
                                    .get("path")
                                    .or_else(|| exec_arguments.get("file_path"))
                                    .and_then(|v| v.as_str())
                            })
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                    {
                        round_edited_paths.push(p.to_string());
                        if real_name == "file_edit" {
                            round_had_file_edit_success = true;
                        } else if real_name == "file_write" {
                            round_effective_file_writes.push(p.to_string());
                            round_last_effective_file_write = Some(p.to_string());
                        }
                    }
                    let (
                        mut edit_input_img,
                        mut edit_stacked_same_turn,
                        mut edit_stacked_any_edit,
                        mut edit_orig_ref,
                        mut edit_is_reused,
                    ) = (String::new(), false, false, None::<String>, false);
                    let is_empty_cached_search = real_name == "file_read"
                        && execution.result.as_ref().is_ok_and(|out| {
                            out.data.get("reference").and_then(|v| v.as_str()).is_some_and(|r| r.starts_with("$cached:"))
                                && out.data.get("match_count").and_then(|v| v.as_u64()) == Some(0)
                        });
                    let is_vision_repeat_advisory = real_name == "vision"
                        && execution.result.as_ref().is_ok_and(|out| {
                            out.data.get("reused_summary") == Some(&serde_json::Value::Bool(true))
                        });
                    if succeeded {
                        if !is_identical_noop_write
                            && !is_empty_cached_search
                            && !is_vision_repeat_advisory
                            && (real_name != "skill" || is_skill_mutation)
                        {
                            round_had_recovery_success = true;
                            if !matches!(real_name.as_str(), "file_write" | "file_edit") {
                                round_had_non_edit_success = true;
                            }
                        }
                        if real_name == "image_edit" {
                            if let Ok(output) = &execution.result {
                                let is_reused = output
                                    .data
                                    .get("_reused")
                                    .is_some_and(|v| !v.is_null());
                                let input_img = exec_arguments
                                    .get("image")
                                    .and_then(|v| v.as_str())
                                    .unwrap_or("")
                                    .trim()
                                    .to_string();
                                let stacked_same_turn = !is_reused
                                    && !input_img.is_empty()
                                    && rt.this_turn_edited_urls.contains(&input_img);
                                let src_ref = output
                                    .data
                                    .get("source_image")
                                    .and_then(|v| v.as_str())
                                    .or_else(|| {
                                        exec_arguments.get("image").and_then(|v| v.as_str())
                                    });
                                let mut state = rt.internal_state.write().await;
                                let stacked_any_edit = stacked_same_turn
                                    || (!is_reused
                                        && !input_img.is_empty()
                                        && state.large_data_cache.is_edited_image_ref(&input_img));
                                if let Some(src) = src_ref {
                                    state.large_data_cache.store_source_image_ref(src);
                                }
                                if let Some(url) = output.data.get("url").and_then(|v| v.as_str()) {
                                    state.large_data_cache.store_latest_image_ref(url);
                                }
                                let orig_ref = state
                                    .large_data_cache
                                    .original_source_image_ref()
                                    .map(str::to_string);
                                drop(state);
                                if !is_reused {
                                    rt.successful_image_edits_this_turn += 1;
                                    rt.consecutive_unverified_image_edits += 1;
                                    if let Some(url) =
                                        output.data.get("url").and_then(|v| v.as_str())
                                    {
                                        rt.this_turn_edited_urls.insert(url.to_string());
                                        rt.last_turn_edited_url = Some(url.to_string());
                                    }
                                }
                                edit_input_img = input_img;
                                edit_stacked_same_turn = stacked_same_turn;
                                edit_stacked_any_edit = stacked_any_edit;
                                edit_orig_ref = orig_ref;
                                edit_is_reused = is_reused;
                            }
                        } else if real_name == "vision" {
                            if !is_vision_repeat_advisory {
                                rt.consecutive_unverified_image_edits = 0;
                            }
                            if let Some(img_ref) =
                                exec_arguments.get("image").and_then(|v| v.as_str())
                            {
                                rt.internal_state
                                    .write()
                                    .await
                                    .large_data_cache
                                    .store_source_image_ref(img_ref);
                            }
                            if let Ok(output) = &execution.result
                                && output.success
                                && !output.data.get("_reused").is_some_and(|v| {
                                    !v.is_null() && *v != serde_json::Value::Bool(false)
                                })
                                && output
                                    .data
                                    .get("reused_summary")
                                    .and_then(|v| v.as_bool())
                                    != Some(true)
                                && let Some(img_key) =
                                    super::loop_guards::canonical_vision_image_set(&exec_arguments)
                            {
                                let excerpt: String = output
                                    .data
                                    .get("analysis")
                                    .and_then(|v| v.as_str())
                                    .map(|s| s.trim().chars().take(360).collect())
                                    .unwrap_or_default();
                                let entry = rt
                                    .vision_image_set_counts
                                    .entry(img_key)
                                    .or_insert_with(|| (0, String::new()));
                                entry.0 += 1;
                                if !excerpt.is_empty() {
                                    entry.1 = excerpt;
                                }
                            }
                        } else if real_name == "shell"
                            && let Ok(output) = &execution.result {
                                let cmd = exec_arguments
                                    .get("command")
                                    .and_then(|v| v.as_str())
                                    .unwrap_or("");
                                if !is_bulk_shell_list_command(cmd)
                                    && let Some(dev_img) =
                                        extract_last_device_image_url(&output.data)
                                    {
                                        rt.internal_state
                                            .write()
                                            .await
                                            .large_data_cache
                                            .store_source_image_ref(&dev_img);
                                    }
                            }
                        if real_name == "skill" && !is_skill_mutation {
                            round_had_skill = true;
                            if let Ok(output) = &execution.result {
                                rt.skill_exploration.observe(&exec_arguments, &output.data);
                            }
                        } else if is_vision_repeat_advisory {
                            // Repeat-vision advisories must normalize across reworded prompts
                            // without supplying new evidence toward `round_other_progress`.
                            let img_key = super::loop_guards::canonical_vision_image_set(&exec_arguments)
                                .unwrap_or_else(|| canonical_sig.clone());
                            rt.seen_non_skill_outcomes
                                .insert(format!("vision_repeat:{img_key}|already_analyzed"));
                        } else {
                            let command = exec_arguments.get("command").and_then(|v| v.as_str()).unwrap_or("");
                            // Re-reading volatile host status does not supply
                            // new vendor evidence; new telemetry/query results do.
                            let progress_key = if real_name == "shell" && super::super::dedup::command_similarity_key(command) == "system info" {
                                "host_system_info".to_string()
                            } else {
                                format!("{}|{}", canonical_sig, progress_outcome)
                            };
                            round_other_progress |= rt.seen_non_skill_outcomes.insert(progress_key);
                            if !resumed && !is_background_handoff {
                                round_had_successful_mutation |= (real_name == "shell" && super::super::intent::is_mutation_command(&command.to_lowercase()))
                                    || matches!(real_name.as_str(), "run_now" | "file_write" | "file_edit" | "image_edit")
                                    || is_skill_mutation;
                            }
                        }
                    }
                    round_has_errors |= !succeeded;
                    if !succeeded {
                        rt.has_unrecovered_tool_failure = true;
                        rt.recent_failed_tool_calls += 1;
                    }
                    let image_failure = image_failure_progress(&name, &exec_arguments, &execution.result);
                    if is_new_call && image_failure.is_none() && !is_vision_repeat_advisory {
                        rt.round_new_calls += 1;
                    }
                    let normalized_progress = if is_vision_repeat_advisory {
                        let img_key = super::loop_guards::canonical_vision_image_set(&exec_arguments)
                            .unwrap_or_else(|| canonical_sig.clone());
                        (
                            format!("vision_repeat:{img_key}"),
                            "already_analyzed".to_string(),
                        )
                    } else {
                        image_failure.unwrap_or((canonical_sig.clone(), progress_outcome))
                    };
                    round_progress_results.push(normalized_progress);

                    match execution.result {
                        Ok(output) => {
                            if !is_already_running_bg
                                && !is_fresh_bg_handoff
                                && crate::toolkit::tool::effective_success(&real_name, &output)
                            {
                                this_round_success_sigs.insert(canonical_sig.clone());
                            }
                            let mut result_value = output.prompt_value();
                            if real_name == "image_edit" && succeeded && !edit_is_reused
                                && let Some(obj) = result_value.as_object_mut() {
                                    if let Some(orig) = edit_orig_ref.as_deref()
                                        && !orig.is_empty() && orig != edit_input_img {
                                            obj.insert(
                                                "original_source_image".into(),
                                                serde_json::json!(orig),
                                            );
                                        }
                                    let note_text = if edit_stacked_same_turn {
                                        match edit_orig_ref.as_deref() {
                                            Some(orig) => format!(
                                                "Warning: you passed this turn's already-edited output `{edit_input_img}` into `image_edit`, stacking duplicate overlays on top of earlier edits. To start clean from the original image, pass `original_source_image`: `{orig}` (call `vision(image=\"{orig}\", locate=\"<target>\")` first for exact pixel coordinates)."
                                            ),
                                            None => format!(
                                                "Warning: you passed this turn's already-edited output `{edit_input_img}` into `image_edit`, stacking duplicate overlays on top of earlier edits. Call `vision` first to verify or restart from the clean original image."
                                            ),
                                        }
                                    } else if edit_stacked_any_edit {
                                        if let Some(orig) = edit_orig_ref.as_deref() {
                                            format!(
                                                "Note: `{edit_input_img}` is a previously edited image, NOT the original photo. Unless you intentionally meant to draw on top of that edit, redraw from the clean `original_source_image`: `{orig}` (and call `vision(image=\"{orig}\", locate=\"<target>\")` first if placing a detection box)."
                                            )
                                        } else {
                                            "Note: input appears to be a previously edited image. Unless intentionally stacking onto that edit, start from an [ORIGINAL] image instead.".to_string()
                                        }
                                    } else if rt.successful_image_edits_this_turn >= 2 {
                                        match (
                                            output.data.get("url").and_then(|v| v.as_str()),
                                            edit_orig_ref.as_deref(),
                                        ) {
                                            (Some(out_url), Some(orig)) => format!(
                                                "This turn already produced {} edited images (latest: `{out_url}`). Do NOT blindly re-draw again — return `{out_url}` to the user, or call `vision` first to verify or locate coordinates. To redo from scratch, pass `original_source_image`: `{orig}`.",
                                                rt.successful_image_edits_this_turn
                                            ),
                                            (_, Some(orig)) => format!(
                                                "This turn already produced {} edited images. Do NOT blindly re-draw again — return the final output URL to the user, or call `vision` first to verify it. To redo from scratch, pass `original_source_image`: `{orig}`.",
                                                rt.successful_image_edits_this_turn
                                            ),
                                            (Some(out_url), None) => format!(
                                                "This turn already produced {} edited images (latest: `{out_url}`). Do NOT blindly re-draw again — return `{out_url}` to the user, or call `vision` first to verify it.",
                                                rt.successful_image_edits_this_turn
                                            ),
                                            (None, None) => format!(
                                                "This turn already produced {} edited images. Do NOT blindly re-draw again — return the final output URL to the user, or call `vision` first to verify it.",
                                                rt.successful_image_edits_this_turn
                                            ),
                                        }
                                    } else {
                                        String::new()
                                    };
                                    if !note_text.is_empty() {
                                        obj.entry("_note").or_insert(serde_json::json!(note_text));
                                    }
                                }
                            if was_dup {
                                let advisory = serde_json::json!(
                                    "you made this EXACT call (same tool + arguments) last round and it already succeeded — if you are verifying a change, state what changed; otherwise do NOT repeat it again"
                                );
                                if let Some(obj) = result_value.as_object_mut() {
                                    obj.insert("_duplicate".into(), advisory);
                                } else {
                                    result_value = serde_json::json!({
                                        "data": result_value, "_duplicate": advisory,
                                    });
                                }
                                tracing::info!(tool = %name, "Advisory: identical non-reusable call succeeded last round");
                            }
                            let result_str = result_value.to_string();

                            // Slim large strings and oversized structured payloads using the
                            // active context-window threshold: walk the JSON tree, store
                            // large values / big JSON arrays into cache under deterministic
                            // keys, and replace with `$cached:` ref + anomaly-first digest.
                            let slimmed_str = {
                                let max_context = rt.llm_interface.max_context_length().await;
                                let mut state = rt.internal_state.write().await;
                                match serde_json::from_str::<serde_json::Value>(&result_str) {
                                    Ok(mut v) => {
                                        let n = state.large_data_cache.slim_tool_result_for_context(
                                            &mut v,
                                            &name,
                                            max_context,
                                        );
                                        if n > 0 {
                                            tracing::debug!(
                                                tool = %name,
                                                max_context = max_context,
                                                slimmed_values = n,
                                                "Slimmed large tool payload into cache"
                                            );
                                        }
                                        serde_json::to_string(&v)
                                            .unwrap_or_else(|_| result_str.clone())
                                    }
                                    Err(_) => result_str.clone(),
                                }
                            };

                            // [stored-value sanitize] Sanitize the value that is
                            // STORED too, not just the display copy. Slimming only
                            // engages >=64KB, so data URLs / base64 between ~4KB and
                            // 64KB used to flow verbatim into every subsequent LLM
                            // round and into sessions.redb. The sanitizer strips
                            // data:image URLs and large base64 blobs to placeholders.
                            let sanitized_str = sanitize_tool_result_for_prompt(&slimmed_str);
                            let display_str = sanitized_str.clone();

                            // The call record carries the same slimmed copy as
                            // the tool message. It used to keep the raw
                            // `result_value`: nothing reads more than a
                            // 120-character preview of it, yet the whole body
                            // went into sessions.redb, into the history the
                            // browser loads, and back into memory every turn.
                            // A 273.9KB `device history` output (already a
                            // `$cached:` pointer in its tool message) left a
                            // 309,819-character string here (T4 2026-11-23).
                            // The sanitized text is normally the same JSON;
                            // if sanitizing made it unparseable, keep the
                            // slimmed value rather than fall back to raw.
                            let stored_result = serde_json::from_str::<serde_json::Value>(
                                &sanitized_str,
                            )
                            .or_else(|_| {
                                serde_json::from_str::<serde_json::Value>(&slimmed_str)
                            })
                            .unwrap_or_else(|_| result_value.clone());
                            let display_round = rt.display_round();
                            tool_calls_with_results.push(ToolCall {
                                name: name.clone(),
                                id: execution.call_id.clone(),
                                arguments: exec_arguments,
                                result: Some(stored_result),
                                round: Some(display_round),
                            });

                            yield PhaseItem::Event(AgentEvent::tool_call_end_with_id(
                                &name,
                                &display_str,
                                succeeded,
                                display_round,
                                (!execution.call_id.is_empty()).then(|| execution.call_id.clone()),
                                Some(execution.duration_ms),
                            ));

                            tool_call_results.push((name.clone(), sanitized_str));
                        }
                        Err(e) => {
                            let mut error_msg = format!("Tool execution failed: {}", e);
                            // Weak models sometimes emit a whole `neomind ...` command or a
                            // CLI domain as the tool name. Redirect to `shell` so they recover
                            // next round instead of looping. No-op for real tool names.
                            if let Some(hint) =
                                neomind_llm_loop::tool_parser::hallucinated_tool_hint(&name)
                            {
                                error_msg.push_str(&hint);
                            }
                            let error_value = serde_json::json!({"error": error_msg});

                            let display_round = rt.display_round();
                            tool_calls_with_results.push(ToolCall {
                                name: name.clone(),
                                id: execution.call_id.clone(),
                                arguments: exec_arguments,
                                result: Some(error_value.clone()),
                                round: Some(display_round),
                            });

                            yield PhaseItem::Event(AgentEvent::tool_call_end_with_id(
                                &name,
                                &error_msg,
                                false,
                                display_round,
                                (!execution.call_id.is_empty()).then(|| execution.call_id.clone()),
                                Some(execution.duration_ms),
                            ));
                            tool_call_results.push((name.clone(), error_msg));
                        }
                    }
                }

                rt.last_round_success_sigs = this_round_success_sigs;
                let pending_shell_failure_unverified =
                    rt.had_shell_failure_before_edit && !round_had_shell_success;
                if !round_has_errors && round_had_recovery_success && !pending_shell_failure_unverified {
                    rt.has_unrecovered_tool_failure = false;
                    rt.recent_failed_tool_calls = 0;
                    rt.post_failure_foreshadow_continues = 0;
                }
                // Update recently executed tools list (for multi-round context)
                rt.all_round_tool_results.extend(tool_call_results.iter().cloned());
                for (name, _result) in &tool_call_results {
                    if !rt.recently_executed_tools.iter().any(|n| n == name) {
                        rt.recently_executed_tools.push_back(name.clone());
                        if rt.recently_executed_tools.len() > 10 {
                            rt.recently_executed_tools.pop_front();
                        }
                        tracing::debug!("Added '{}' to recently executed tools (now: {:?})", name, rt.recently_executed_tools);
                    }
                }
                let shell_ran_this_round = tool_calls_to_execute
                    .iter()
                    .any(|tc| crate::tools::resolve_tool_name(&tc.name) == "shell");
                for tc in &tool_calls_to_execute {
                    if crate::tools::resolve_tool_name(&tc.name) == "shell"
                        && let Some(cmd) = tc.arguments.get("command").and_then(|v| v.as_str())
                    {
                        rt.recently_executed_commands.push_back(cmd.to_string());
                        if rt.recently_executed_commands.len() > 20 {
                            rt.recently_executed_commands.pop_front();
                        }
                    }
                }
                let looks_like_runnable_script = |path: &str| -> bool {
                    let ext = std::path::Path::new(path.trim())
                        .extension()
                        .and_then(|s| s.to_str())
                        .map(|s| s.to_ascii_lowercase());
                    matches!(
                        ext.as_deref(),
                        Some(
                            "py" | "sh"
                                | "bash"
                                | "zsh"
                                | "js"
                                | "mjs"
                                | "ts"
                                | "rb"
                                | "pl"
                                | "rs"
                                | "go"
                                | "c"
                                | "cc"
                                | "cpp"
                        ) | None
                    )
                };
                if round_had_real_shell_exec {
                    rt.unverified_edited_file = None;
                    rt.unverified_edit_nudges = 0;
                    rt.had_shell_failure_before_edit =
                        round_had_shell_failure && !round_had_shell_success;
                } else if !round_edited_paths.is_empty()
                    && let Some(edited) = round_edited_paths.iter().find(|p| {
                        (rt.had_shell_failure_before_edit && looks_like_runnable_script(p))
                            || rt.recently_executed_commands
                                .iter()
                                .any(|cmd| shell_cmd_references_path(cmd, p))
                    })
                {
                    rt.unverified_edited_file = Some(edited.clone());
                    rt.unverified_edit_nudges = 0;
                }

                // [loop-steering hint] Non-aborting nudge when the model keeps
                // executing similar shell commands without converging (the
                // 2026-08-17 full eval: 19/154 cases burned their whole budget
                // circling at 9–15 consecutive similar commands). The hint is
                // appended to this round's shell tool result, so the LLM sees it
                // with the next prompt. Deliberately a HINT, not a stop — chat
                // never force-aborts (by-design; hard brakes are for scheduled
                // agents only). Fires at streak 4 and every +4 after that.
                let mut injected_shell_hint = false;
                if shell_ran_this_round
                    && (round_has_errors || round_had_task_stop || !round_had_fresh_bg_handoff)
                    && let Some((key, streak)) =
                        failing_or_similar_shell_streak(&rt.recently_executed_commands, round_has_errors)
                    {
                        let is_neomind_cli = rt.recently_executed_commands
                            .back()
                            .is_some_and(|c| super::super::dedup::is_neomind_cli_command(c));
                        if let Some(hint) = shell_loop_hint_for_command(
                            &key,
                            streak,
                            round_has_errors,
                            is_neomind_cli,
                        )
                            && let Some(last_shell) = tool_call_results
                                .iter_mut()
                                .rev()
                                .find(|(n, _)| crate::tools::resolve_tool_name(n) == "shell")
                            {
                                last_shell.1.push_str(&hint);
                                injected_shell_hint = true;
                                tracing::info!(
                                    "[streaming] loop-steering hint injected (streak {} of '{}', errors={})",
                                    streak, key, round_has_errors
                                );
                            }
                    }
                if shell_ran_this_round
                    && !injected_shell_hint
                    && (round_has_errors || round_had_task_stop || !round_had_fresh_bg_handoff)
                    && let Some((key, count, window)) =
                        super::super::dedup::windowed_command_churn(&rt.recently_executed_commands)
                    && (round_has_errors
                        || count >= 5
                        || !(super::super::dedup::is_multi_resource_create_key(&key)
                            || (round_had_shell_success
                                && !rt.has_unrecovered_tool_failure
                                && count <= super::super::dedup::WINDOW_CHURN_THRESHOLD)))
                    {
                        let is_neomind_cli = rt.recently_executed_commands
                            .back()
                            .is_some_and(|c| super::super::dedup::is_neomind_cli_command(c));
                        if let Some(hint) =
                            windowed_churn_loop_hint(&key, count, window, is_neomind_cli)
                            && let Some(last_shell) = tool_call_results
                                .iter_mut()
                                .rev()
                                .find(|(n, _)| crate::tools::resolve_tool_name(n) == "shell")
                            {
                                last_shell.1.push_str(&hint);
                                tracing::info!(
                                    "[streaming] windowed churn hint injected ({} of '{}' in last {})",
                                    count, key, window
                                );
                            }
                    }

                if round_had_non_neomind_shell_exec {
                    rt.unexecuted_shell_file_writes = 0;
                } else if !round_shell_file_writes.is_empty() {
                    rt.unexecuted_shell_file_writes = rt
                        .unexecuted_shell_file_writes
                        .saturating_add(round_shell_file_writes.len());
                }
                for raw_path in &round_effective_file_writes {
                    let norm_key = super::loop_guards::normalize_file_write_key(raw_path);
                    *rt.total_file_writes_by_path.entry(norm_key).or_insert(0) += 1;
                }
                let round_had_rewrite_block =
                    round_had_consec_rewrite_block || round_had_total_rewrite_block;
                if round_had_total_rewrite_block {
                    rt.total_file_rewrite_blocks = rt.total_file_rewrite_blocks.saturating_add(1);
                }
                let mut consecutive_rewrite_hint_injected = false;
                if round_had_real_shell_exec || round_had_file_edit_success {
                    rt.consecutive_same_file_write = None;
                    rt.file_rewrite_blocks = 0;
                } else if round_had_consec_rewrite_block {
                    rt.file_rewrite_blocks = rt.file_rewrite_blocks.saturating_add(1);
                } else if let Some(ref raw_path) = round_last_effective_file_write {
                    for write_path in &round_effective_file_writes {
                        let norm_key = super::loop_guards::normalize_file_write_key(write_path);
                        let streak = match &rt.consecutive_same_file_write {
                            Some((prev_key, prev_streak)) if prev_key == &norm_key => {
                                prev_streak + 1
                            }
                            _ => 1,
                        };
                        rt.consecutive_same_file_write = Some((norm_key, streak));
                    }
                    let streak = rt
                        .consecutive_same_file_write
                        .as_ref()
                        .map(|(_, s)| *s)
                        .unwrap_or(1);
                    if let Some(hint) = file_rewrite_loop_hint(raw_path, streak)
                        && let Some(last_write) = tool_call_results.iter_mut().rev().find(|(n, _)| {
                            matches!(
                                crate::tools::resolve_tool_name(n).as_str(),
                                "file_write" | "shell"
                            )
                        })
                    {
                        last_write.1.push_str(&hint);
                        consecutive_rewrite_hint_injected = true;
                        tracing::info!(
                            "[streaming] file-rewrite loop hint injected (streak {} of '{}')",
                            streak,
                            raw_path
                        );
                    }
                }
                if !consecutive_rewrite_hint_injected
                    && !round_had_rewrite_block
                    && let Some(ref raw_path) = round_last_effective_file_write
                {
                    let norm_key = super::loop_guards::normalize_file_write_key(raw_path);
                    let total = rt
                        .total_file_writes_by_path
                        .get(&norm_key)
                        .copied()
                        .unwrap_or(0);
                    if let Some(hint) = total_file_rewrite_loop_hint(raw_path, total)
                        && let Some(last_write) = tool_call_results.iter_mut().rev().find(|(n, _)| {
                            matches!(
                                crate::tools::resolve_tool_name(n).as_str(),
                                "file_write" | "shell"
                            )
                        })
                    {
                        last_write.1.push_str(&hint);
                        tracing::info!(
                            "[streaming] total file-rewrite loop hint injected (total {} of '{}')",
                            total,
                            raw_path
                        );
                    }
                }
                if !round_had_rewrite_block
                    && let Some(last_shell_path) = round_shell_file_writes.last()
                    && let Some(hint) = unexecuted_shell_file_write_hint(
                        last_shell_path,
                        rt.unexecuted_shell_file_writes,
                    )
                    && let Some(last_shell) = tool_call_results
                        .iter_mut()
                        .rev()
                        .find(|(n, _)| crate::tools::resolve_tool_name(n) == "shell")
                {
                    last_shell.1.push_str(&hint);
                    tracing::info!(
                        "[streaming] unexecuted shell file-write hint injected (count {} of '{}')",
                        rt.unexecuted_shell_file_writes,
                        last_shell_path
                    );
                }

                // === UNIFIED ReAct LOOP: Save results and continue ===
                // Always save assistant+tool_calls and tool results to history,
                // then let the LLM decide in the next round whether to call more tools
                // or give the final answer.

                // Check iteration limit, wall-clock budget and duplicate detection
                let wall_clock_exhausted = rt.turn_started_at.elapsed() >= rt.turn_wall_clock_budget;
                if wall_clock_exhausted {
                    tracing::warn!(
                        elapsed = ?rt.turn_started_at.elapsed(),
                        budget_secs = rt.turn_wall_clock_budget.as_secs(),
                        rounds = rt.tool_iteration_count + 1,
                        "Turn wall-clock budget exhausted — exiting tool loop for the final summary"
                    );
                    yield PhaseItem::Event(AgentEvent::progress(
                        "Time budget reached — generating final response...".to_string(),
                        "summarizing",
                        0,
                    ));
                }
                // Loop signal: the SAME calls returning BYTE-IDENTICAL
                // results across rounds. A verification poll whose result
                // changed (online→offline, a new metric) or any new call
                // resets the counter — exploration and verify-after-write
                // are not loops. Only repeated no-op rounds are.
                let identical_rounds = rt.loop_progress.observe(
                    rt.round_new_calls, &round_progress_results,
                );
                // Round 3: status-poll with changing evidence gets a timed
                // allow; identical no-progress still halts (≠ success).
                let call_fps: Vec<String> = round_progress_results
                    .iter()
                    .map(|(sig, _)| sig.clone())
                    .collect();
                let results_changed = identical_rounds == 0;
                if results_changed
                    && call_fps
                        .iter()
                        .any(|fp| crate::agent::task_continuity::looks_like_status_poll(fp))
                {
                    rt.status_poll_progress_rounds =
                        rt.status_poll_progress_rounds.saturating_add(1);
                }
                // Only the *current* Operation from THIS turn if it is Unknown — never
                // let a stale Unknown from a prior turn halt every subsequent read-only turn.
                let write_unknown_op = {
                    let state = rt.internal_state.read().await;
                    let cur = state.task_state.current_operation_id.clone();
                    state
                        .task_state
                        .operation(&cur)
                        .filter(|op| {
                            op.origin_turn_id == rt.current_turn_id
                                && op.status == crate::agent::task_continuity::OperationStatus::Unknown
                        })
                        .map(|op| op.operation_id.clone())
                };
                if round_has_errors
                    && !round_had_recovery_success
                    && let Some((_, last_res)) = tool_call_results.last_mut()
                    && !last_res.contains("GROUNDING:")
                {
                    last_res.push_str(super::loop_guards::all_failed_round_grounding_note());
                }
                let thrash_halted =
                    rt.thrash_guard
                        .observe_round(round_has_errors, round_had_non_edit_success);
                let file_rewrite_stalled_halt =
                    rt.file_rewrite_blocks >= 2 || rt.total_file_rewrite_blocks >= 2;
                let mut progress_decision =
                    crate::agent::task_continuity::progress_loop_decision(
                        identical_rounds,
                        CHAT_IDENTICAL_ROUNDS_LIMIT,
                        &call_fps,
                        results_changed,
                        rt.status_poll_progress_rounds,
                        write_unknown_op.as_deref(),
                    );
                if matches!(
                    progress_decision,
                    crate::agent::task_continuity::ProgressDecision::Allow
                ) && file_rewrite_stalled_halt
                {
                    progress_decision =
                        crate::agent::task_continuity::ProgressDecision::HaltNoProgress {
                            identical_rounds: rt
                                .file_rewrite_blocks
                                .max(rt.total_file_rewrite_blocks),
                        };
                }
                if matches!(
                    progress_decision,
                    crate::agent::task_continuity::ProgressDecision::Allow
                ) && thrash_halted
                {
                    progress_decision =
                        crate::agent::task_continuity::ProgressDecision::HaltNoProgress {
                            identical_rounds: rt
                                .thrash_guard
                                .consecutive_failed_rounds
                                .max(rt.thrash_guard.unverified_failure_streak),
                        };
                }
                let chat_repeating = matches!(
                    progress_decision,
                    crate::agent::task_continuity::ProgressDecision::HaltNoProgress { .. }
                        | crate::agent::task_continuity::ProgressDecision::InquireUnknown { .. }
                );
                if chat_repeating {
                    // G3 / Round-3 stop: write halt reason — never leave Active.
                    {
                        let mut state = rt.internal_state.write().await;
                        let stopped = crate::agent::task_continuity::apply_progress_stop(
                            &mut state.task_state,
                            &progress_decision,
                        );
                        debug_assert!(stopped);
                        debug_assert!(matches!(
                            state.task_state.status,
                            crate::agent::task_continuity::TaskStatus::Halted { .. }
                        ));
                    }
                    tracing::warn!(
                        rounds = rt.tool_iteration_count + 1,
                        identical_rounds,
                        new_calls = rt.round_new_calls,
                        ?progress_decision,
                        counts_as_task_success = false,
                        "Chat tool loop / unknown-write stop — forcing final summary (halt ≠ success)"
                    );
                    let progress_msg = match progress_decision {
                        crate::agent::task_continuity::ProgressDecision::InquireUnknown { .. } => {
                            "An operation timed out with an unknown outcome — generating final response..."
                                .to_string()
                        }
                        _ if file_rewrite_stalled_halt => {
                            "Repeated full-file rewrites without running or verifying the file — generating final response..."
                                .to_string()
                        }
                        _ if thrash_halted => {
                            "Repeated failing tool calls without progress — generating final response..."
                                .to_string()
                        }
                        _ => "Repeated the same calls with no new information — generating final response..."
                            .to_string(),
                    };
                    yield PhaseItem::Event(AgentEvent::progress(progress_msg, "summarizing", 0));
                }
                // Sync dynamic `_new_operation` schema exposure after this
                // round's operations settled in TaskState (only tools with a
                // terminal Succeeded/Failed/Unknown write expose it).
                {
                    let new_op_tools = rt.internal_state
                        .read()
                        .await
                        .task_state
                        .tools_needing_new_operation_protocol();
                    rt.llm_interface
                        .set_new_operation_protocol_tools(new_op_tools)
                        .await;
                }
                // Tool schemas (`shell` + `task`) are static; only `_new_operation` changes above.

                // Tools in a batch execute concurrently. Decide progress only
                // after ALL results, independent of their emission order.
                if round_had_successful_mutation {
                    rt.skill_exploration = super::super::guard::SkillExplorationBudget::default();
                }
                let guide_stalled = round_had_skill && !round_other_progress && rt.skill_exploration.exhausted();
                let try_guide_recovery = guide_stalled && !rt.guide_recovery_used
                    && !wall_clock_exhausted && !chat_repeating
                    && rt.tool_iteration_count < MAX_TOOL_ITERATIONS - 1;
                if try_guide_recovery {
                    rt.guide_recovery_used = true;
                    rt.guide_recovery_pending = true;
                    rt.llm_interface.clear_skill_context().await;
                    rt.guard_ledger.record(super::super::guard::GuardKind::SkillRecovery,
                        super::super::guard::GuardOutcome::Fired, rt.tool_iteration_count + 1,
                        "retry_without_repeated_guide_tool");
                }
                let skill_exploration_exhausted = guide_stalled && !try_guide_recovery;
                if skill_exploration_exhausted {
                    rt.guard_ledger.record(
                        super::super::guard::GuardKind::SkillExploration,
                        super::super::guard::GuardOutcome::Fired,
                        rt.tool_iteration_count + 1,
                        "workflow_guide_budget_exhausted",
                    );
                    yield PhaseItem::Event(AgentEvent::progress(
                        "Workflow-guide exploration made no further progress — generating final response...".to_string(),
                        "summarizing", 0,
                    ));
                }
                let post_obs = super::super::turn_policy::PostToolObservation {
                    wall_clock_exhausted,
                    chat_repeating,
                    try_guide_recovery,
                    skill_exploration_exhausted,
                    iteration_at_cap: rt.tool_iteration_count >= MAX_TOOL_ITERATIONS - 1,
                };
                let post_decision = super::super::turn_policy::decide_post_tool(&post_obs);
                let force_summary = matches!(
                    post_decision,
                    super::super::turn_policy::NextAction::FinalizeWithSummary { .. }
                );
                // === Save assistant message with tool_calls BEFORE tool results ===
                let response_to_save = if rt.content_before_tools.is_empty() {
                    String::new()
                } else {
                    neomind_llm_loop::narration_guard::trim_repetitive_loop_tail(
                        &remove_tool_calls_from_response(&rt.content_before_tools),
                    )
                };
                let initial_msg = if !rt.thinking_content.is_empty() {
                    let cleaned_thinking = cleanup_thinking_content(&rt.thinking_content);
                    AgentMessage::assistant_with_tools_and_thinking(
                        &response_to_save,
                        tool_calls_with_results.clone(),
                        &cleaned_thinking,
                    )
                    .with_raw_thinking(&rt.thinking_content)
                } else {
                    AgentMessage::assistant_with_tools(&response_to_save, tool_calls_with_results.clone())
                };
                tracing::debug!("[streaming] Saving assistant message with {} tool_calls (round {})",
                    initial_msg.tool_calls.as_ref().map_or(0, |c| c.len()), rt.tool_iteration_count + 1);
                {
                    let mut state = rt.internal_state.write().await;
                    if let Some(prev) = rt.transient_guard_assistant.take() {
                        state.pop_trailing_transient_assistant(&prev);
                    }
                    state.push_message(initial_msg);
                }

                // Save ALL tool results (including `skill`) as `tool` messages in
                // conversation history. Mid-turn `skill(load)` no longer mutates
                // the system prompt, keeping the KV-prefix cache byte-identical
                // across ReAct rounds within a turn.
                {
                    let mut state = rt.internal_state.write().await;
                    for (tool_name, result_str) in &tool_call_results {
                        let tool_result_msg = AgentMessage::tool_result(tool_name, result_str);
                        state.push_message(tool_result_msg);
                    }
                }

                // NOTE: Mid-task compaction removed — build_context_window_with_config
                // (called above at each round) already handles LLM context trimming
                // without modifying the stored history. In-place compaction caused
                // persisted history to shrink after session switch (messages permanently
                // lost when compact_memory_mid_task modified state.memory).

                // If we should continue the ReAct loop, save round state and loop back
                if !force_summary {
                    let round_num = rt.display_round() as u32;
                    rt.tool_iteration_count += 1;

                    // Save per-round thinking and content for persistence
                    if !rt.thinking_content.is_empty() {
                        rt.round_thinking_map.insert(round_num, rt.thinking_content.clone());
                        rt.all_rounds_thinking.push_str(&rt.thinking_content);
                    }
                    if !rt.content_before_tools.is_empty() {
                        let cleaned = remove_tool_calls_from_response(&rt.content_before_tools);
                        let cleaned = cleaned.trim()
                            .trim_start_matches("```json").trim_start_matches("```")
                            .trim();
                        if !cleaned.is_empty() {
                            let is_loop = neomind_llm_loop::narration_guard::is_repetitive_output_loop(cleaned);
                            let sanitized = neomind_llm_loop::narration_guard::trim_repetitive_loop_tail(cleaned);
                            if is_loop && sanitized != cleaned {
                                yield PhaseItem::Event(AgentEvent::TransientIntermediateEnd);
                                if !sanitized.trim().is_empty() {
                                    yield PhaseItem::Event(AgentEvent::content(sanitized.clone()));
                                }
                            }
                            if !sanitized.trim().is_empty() {
                                rt.round_contents_map.insert(round_num, sanitized);
                            }
                        }
                    }

                    rt.tool_calls_detected = false;
                    rt.tool_calls.clear();
                    rt.content_before_tools.clear();
                    rt.thinking_content.clear();
                    rt.last_round_had_failed_tool_call = round_has_errors;

                    yield PhaseItem::Event(AgentEvent::IntermediateEnd);
                    yield PhaseItem::Done(ToolCommitOutcome::ContinueLoop);
                    return;
                }

        yield PhaseItem::Done(ToolCommitOutcome::LoopEnded(ToolLoopEndInfo {
            round_has_errors,
            force_summary,
            skill_exploration_exhausted,
        }));
    })
}

fn shell_cmd_references_path(cmd: &str, path: &str) -> bool {
    if crate::agent::task_continuity::contains_path_token(cmd, path) {
        return true;
    }
    std::path::Path::new(path)
        .file_name()
        .and_then(|s| s.to_str())
        .is_some_and(|name| {
            name.len() >= 4 && crate::agent::task_continuity::contains_path_token(cmd, name)
        })
}

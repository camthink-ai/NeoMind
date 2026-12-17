use super::super::context::ToolExecutionResult;
use super::super::resolve::resolve_cached_arguments;
use super::super::tool_exec::{execute_tool_with_retry, shell_policy_block};
use crate::agent::types::{AgentEvent, ToolCall};
use futures::Stream;
use std::pin::Pin;
use std::sync::Arc;

use super::loop_guards::{
    FAMILY_LOOP_BREAK_AFTER_FAILURES, LOOP_BREAK_AFTER_FAILURES, UNKNOWN_TOOL_FAILURE_KEY,
    loop_break_message, loop_break_message_with_limit, unknown_tool_loop_break_message,
};
use super::state::*;
use super::turn_prep::extract_tool_graph_observation;
use super::*;

pub(super) struct ToolBatchExecuted {
    pub(super) tool_calls_to_execute: Vec<ToolCall>,
    pub(super) tool_results_executed: Vec<(usize, String, ToolExecutionResult)>,
    pub(super) pre_observed_indices: std::collections::HashSet<usize>,
    pub(super) pre_invalidated_indices: std::collections::HashSet<usize>,
}

pub(super) fn should_defer_after_file_mutation(
    idx: usize,
    real_name: &str,
    first_file_mut_idx: Option<usize>,
) -> bool {
    first_file_mut_idx
        .is_some_and(|m| idx > m && matches!(real_name, "shell" | "task" | "file_read"))
}

pub(super) fn is_task_stop_call(real_name: &str, arguments: &serde_json::Value) -> bool {
    let action = arguments
        .get("action")
        .or_else(|| arguments.get("task_action"))
        .and_then(|v| v.as_str())
        .map(str::trim);
    let is_explicit_task_target = real_name == "task"
        || (real_name == "shell"
            && arguments
                .get("task_id")
                .or_else(|| arguments.get("id"))
                .and_then(|v| v.as_str())
                .is_some_and(|s| !s.trim().is_empty()));
    if is_explicit_task_target && action.is_some_and(|a| a.eq_ignore_ascii_case("stop")) {
        return true;
    }
    real_name == "shell"
        && arguments
            .get("command")
            .and_then(|v| v.as_str())
            .is_some_and(crate::toolkit::shell::is_shell_task_stop_misuse)
}

pub(super) fn should_defer_after_task_stop(
    real_name: &str,
    is_stop_call: bool,
    has_task_stop: bool,
) -> bool {
    !is_stop_call && has_task_stop && matches!(real_name, "shell" | "task")
}

pub(super) enum ToolBatchOutcome {
    Executed(ToolBatchExecuted),
    ReturnEarly,
}

pub(super) fn run_tool_batch<'a>(
    rt: &'a mut ReactTurnState,
) -> Pin<Box<dyn Stream<Item = PhaseItem<ToolBatchOutcome>> + Send + 'a>> {
    Box::pin(async_stream::stream! {
                // Real tool progress resets consecutive foreshadow stall tracking.
                rt.consecutive_foreshadow_stalls = 0;
                // Nudge effectiveness: the retried round actually acted.
                if rt.round_is_nudge {
                    rt.guard_ledger.record(
                        super::super::guard::GuardKind::NarrationNudgeOutcome,
                        super::super::guard::GuardOutcome::Fired,
                        rt.tool_iteration_count + 1,
                        "tool_call_in_nudge_round",
                    );
                }
                tracing::debug!("Starting tool execution round {}", rt.tool_iteration_count + 1);

                // Send progress event to inform user about tool iteration
                let current_elapsed = rt.stream_start.elapsed();
                yield PhaseItem::Event(AgentEvent::progress(
                    format!("Executing tools (round {}/{})", rt.tool_iteration_count + 1, super::state::MAX_TOOL_ITERATIONS),
                    "executing",
                    current_elapsed.as_millis() as u64,
                ));

                if rt.tool_calls.len() > rt.safeguards.max_tool_iterations {
                    tracing::warn!(
                        "Too many tool calls ({}) requested, limiting to {}",
                        rt.tool_calls.len(),
                        rt.safeguards.max_tool_iterations
                    );
                    yield PhaseItem::Event(AgentEvent::error(format!(
                        "Too many tool calls requested ({}), limiting to {}",
                        rt.tool_calls.len(),
                        rt.safeguards.max_tool_iterations
                    )));
                    rt.tool_calls.truncate(rt.safeguards.max_tool_iterations);
                }
                let tool_calls_to_execute = rt.tool_calls.clone();

                // Resolve cached data references in tool arguments and snapshot
                // the last 3 user messages for pre-execution display_url source checks.
                let (large_cache, cache, recent_user_messages) = {
                    let state = rt.internal_state.read().await;
                    let mut users: Vec<String> = state
                        .memory
                        .iter()
                        .filter(|m| m.role == "user")
                        .map(|m| m.content.to_string())
                        .collect();
                    if !rt.synthetic_continuation
                        && users.last().map(|s| s.as_str()) != Some(rt.user_message.as_str())
                    {
                        users.push(rt.user_message.clone());
                    }
                    // Keep last 3 user messages (same window as recent protected users).
                    const RECENT_USER_MSGS: usize = 3;
                    if users.len() > RECENT_USER_MSGS {
                        let drop_n = users.len() - RECENT_USER_MSGS;
                        users.drain(0..drop_n);
                    }
                    (
                        state.large_data_cache.clone(),
                        state.tool_result_cache.clone(),
                        Arc::new(users),
                    )
                };

                // Execute tool calls with bounded concurrency (max 6 parallel)
                const MAX_TOOL_CONCURRENCY: usize = 6;

                // Collect into owned tuples to avoid lifetime issues with async_stream.
                // Carry the emission index so we can restore LLM-emission order after
                // `buffer_unordered` (which completes out of order) — the stuck
                // detector's ping-pong pattern needs chronological action order.
                // The 4th element is the `$cached:` read-back short-circuit:
                // file_read with a $cached path is served from the cache itself.
                let max_context = rt.llm_interface.max_context_length().await;
                let tool_inputs: Vec<(usize, String, serde_json::Value, Option<crate::toolkit::ToolOutput>)> =
                    tool_calls_to_execute
                        .iter()
                        .enumerate()
                        .map(|(i, tc)| {
                            let cached_read = super::super::resolve::try_cached_file_read_with_context(
                                &rt.tools,
                                &tc.name,
                                &tc.arguments,
                                &large_cache,
                                Some(max_context),
                            );
                            let mut resolved_args =
                                resolve_cached_arguments(&tc.arguments, &large_cache, &tc.name);
                            if crate::tools::resolve_tool_name(&tc.name) == "shell" {
                                crate::toolkit::shell::unwrap_nested_shell_json_args(
                                    &mut resolved_args,
                                );
                                crate::toolkit::shell::sanitize_leaked_xml_tool_fragments(
                                    &mut resolved_args,
                                );
                            }
                            (
                                i,
                                tc.name.clone(),
                                resolved_args,
                                cached_read,
                            )
                        })
                        .collect();

                // Pre-batch behavior-based bulk-delete scan:
                // Inspect ALL `neomind <domain> delete <target>` calls in this batch
                // combined with prior rounds of this turn. If >= 2 distinct targets
                // in a domain (or Turn-1 explicit bulk phrase) are attempted without
                // a 1-turn-TTL PendingBulkDelete confirmation, block the ENTIRE batch
                // before executing even the first delete and emit BulkDeleteConfirmRequest
                // for the UI confirmation card.
                let mut blocked_bulk_domains: std::collections::HashMap<String, Vec<String>> =
                    std::collections::HashMap::new();
                let mut confirmed_bulk_domains: std::collections::HashSet<String> =
                    std::collections::HashSet::new();
                if !(crate::tool_graph::is_enabled()
                    && rt.intent_tier == crate::tool_graph::IntentTier::T0PureAdvisory)
                {
                    let latest_user = recent_user_messages.last().map(String::as_str).unwrap_or("");
                    let mut batch_by_domain: std::collections::HashMap<String, Vec<String>> =
                        std::collections::HashMap::new();
                    for (_, name, arguments, _) in &tool_inputs {
                        if crate::tools::resolve_tool_name(name) == "shell" {
                            let canonical =
                                crate::agent::task_continuity::canonicalize_tool_arguments(
                                    name, arguments,
                                );
                            if let Some(cmd) =
                                canonical.get("command").and_then(|v| v.as_str())
                            {
                                for (domain, target) in
                                    super::super::tool_exec::extract_all_neomind_delete_targets(cmd)
                                {
                                    let entry = batch_by_domain.entry(domain).or_default();
                                    if !target.is_empty() && !entry.contains(&target) {
                                        entry.push(target);
                                    }
                                }
                            }
                        }
                    }
                    for (domain, batch_targets) in batch_by_domain {
                        // Combine targets that ALREADY SUCCEEDED earlier in this turn
                        // with targets in THIS batch (failed 404/parse retries must
                        // never accumulate into a false-positive bulk delete).
                        let mut all_targets = rt.turn_delete_targets
                            .get(&domain)
                            .cloned()
                            .unwrap_or_default();
                        for t in &batch_targets {
                            if !all_targets.contains(t) {
                                all_targets.push(t.clone());
                            }
                        }
                        let narrowed = super::super::tool_exec::user_narrowed_to_single_delete(latest_user);
                        let narrowed_single = all_targets.len() == 1
                            && !all_targets[0].is_empty()
                            && narrowed
                            && super::super::tool_exec::message_names_target_token(
                                latest_user,
                                &all_targets[0],
                            );
                        let narrowed_wrong_target = all_targets.len() == 1
                            && !all_targets[0].is_empty()
                            && narrowed
                            && !super::super::tool_exec::message_names_target_token(
                                latest_user,
                                &all_targets[0],
                            );
                        let bulk_behavior = all_targets.len() >= 2
                            || narrowed_wrong_target
                            || (!narrowed_single
                                && super::super::tool_exec::user_requests_bulk_delete(latest_user));
                        if !bulk_behavior {
                            continue;
                        }
                        // Also recognize explicit Turn-2 confirmation ONLY from the
                        // immediately preceding user turn (never jumping across an
                        // intervening Cancel/unrelated turn).
                        let (confirmed, pending_to_clear) =
                            if rt.turn_confirmed_bulk_domains.contains(&domain) {
                                (true, None)
                            } else {
                                let mut st = rt.internal_state.write().await;
                                let prev_msg = recent_user_messages
                                    .get(recent_user_messages.len().saturating_sub(2));
                                let conflict_pending = st
                                    .task_state
                                    .pending_bulk_delete
                                    .as_ref()
                                    .is_some_and(|p| p.domain != domain);
                                let turn2_same_domain = !conflict_pending
                                    && recent_user_messages.len() >= 2
                                    && super::super::tool_exec::user_confirms_follow_up(latest_user)
                                    && prev_msg.is_some_and(|prev| {
                                        super::super::tool_exec::user_requests_bulk_delete(prev)
                                            && super::super::tool_exec::bulk_delete_message_matches_domain(
                                                prev, &domain,
                                            )
                                    });
                                if st.task_state.is_bulk_delete_confirmed(
                                    &domain,
                                    rt.call_site_turn,
                                    latest_user,
                                ) || turn2_same_domain
                                {
                                    (true, st.task_state.clear_pending_bulk_delete())
                                } else {
                                    (false, None)
                                }
                            };
                        if confirmed {
                            rt.turn_confirmed_bulk_domains.insert(domain.clone());
                            confirmed_bulk_domains.insert(domain.clone());
                            if let Some(cleared) = pending_to_clear {
                                yield PhaseItem::Event(AgentEvent::BulkDeleteConfirmCleared {
                                    action_id: cleared.action_id,
                                    reason: "confirmed".to_string(),
                                });
                            }
                        } else {
                            let pending = {
                                let mut st = rt.internal_state.write().await;
                                st.task_state.record_pending_bulk_delete(
                                    domain.clone(),
                                    all_targets.clone(),
                                    rt.call_site_turn,
                                )
                            };
                            let ui_msg = if crate::agent::text_prefers_chinese(latest_user) {
                                let zh_domain = match pending.domain.as_str() {
                                    "device" => "设备",
                                    "rule" => "规则",
                                    "agent" => "智能体",
                                    "dashboard" => "仪表盘",
                                    "extension" => "扩展",
                                    "transform" => "数据转换",
                                    "message" => "消息通道",
                                    "llm" => "模型后端",
                                    other => other,
                                };
                                format!(
                                    "即将永久删除 {} 个{}资源，请确认后继续。",
                                    pending.targets.len().max(1),
                                    zh_domain
                                )
                            } else {
                                format!(
                                    "About to permanently delete {} {} resource(s). Please confirm to proceed.",
                                    pending.targets.len().max(1),
                                    pending.domain
                                )
                            };
                            yield PhaseItem::Event(AgentEvent::BulkDeleteConfirmRequest {
                                action_id: pending.action_id,
                                domain: pending.domain,
                                targets: pending.targets.clone(),
                                message: ui_msg,
                            });
                            blocked_bulk_domains.insert(domain, all_targets);
                        }
                    }
                }

                let reuse_map = rt.executed_tool_signatures.clone();
                let failed_map = rt.failed_tool_signatures.clone();
                let web_search_tracker_for_tools = rt.web_search_tracker.clone();
                let state_for_write_gate = rt.internal_state.clone();
                let stream_owner_for_tools = rt.stream_owner.clone();
                let call_site_turn_for_tools = rt.call_site_turn;
                let turn_loaded_skills_for_tools = rt.turn_loaded_skills.clone();
                let recent_user_messages_for_tools = recent_user_messages.clone();
                let interrupt_signal_for_tools = rt.safeguards.interrupt_signal.clone();
                let blocked_bulk_domains_for_tools = std::sync::Arc::new(blocked_bulk_domains);
                let confirmed_bulk_domains_for_tools = std::sync::Arc::new(confirmed_bulk_domains);
                let tg_user_msg_for_tools = std::sync::Arc::new(rt.user_message.clone());

                type ToolWaveItem = (
                    usize,
                    String,
                    serde_json::Value,
                    Option<crate::toolkit::tool::ToolOutput>,
                );
                // Split same-batch prerequisite reads before Gate-3-dependent writes AND split
                // trailing verification/shell/task/file_read calls behind an earlier
                // file_write/file_edit so Wave 2 runs against the updated disk state and
                // cleared PreferKnown/failed-shell strikes.
                let first_file_mut_idx = tool_inputs.iter().find_map(|item| {
                    matches!(
                        crate::tools::resolve_tool_name(&item.1).as_str(),
                        "file_write" | "file_edit"
                    )
                    .then_some(item.0)
                });
                let has_task_stop = tool_inputs.iter().any(|item| {
                    let real_name = crate::tools::resolve_tool_name(&item.1);
                    is_task_stop_call(&real_name, &item.2)
                });
                let tg_enabled = crate::tool_graph::is_enabled();
                let waves: Vec<Vec<ToolWaveItem>> =
                    if tool_inputs.len() > 1 {
                        let mut wave1 = Vec::new();
                        let mut wave2 = Vec::new();
                        for item in tool_inputs {
                            let real_name = crate::tools::resolve_tool_name(&item.1);
                            let is_stop_call = is_task_stop_call(&real_name, &item.2);
                            let defer_after_edit = !is_stop_call
                                && should_defer_after_file_mutation(
                                    item.0,
                                    &real_name,
                                    first_file_mut_idx,
                                );
                            let defer_after_stop = should_defer_after_task_stop(
                                &real_name,
                                is_stop_call,
                                has_task_stop,
                            );
                            let defer_by_tg = tg_enabled
                                && !is_stop_call
                                && crate::tool_graph::check_precondition_gate(
                                    &item.1,
                                    &item.2,
                                    &rt.tool_graph_bb,
                                    rt.intent_tier,
                                    &rt.user_message,
                                )
                                .is_some();
                            if defer_after_edit || defer_after_stop || defer_by_tg {
                                wave2.push(item);
                            } else {
                                wave1.push(item);
                            }
                        }
                        if !wave1.is_empty() && !wave2.is_empty() {
                            vec![wave1, wave2]
                        } else {
                            wave1.extend(wave2);
                            vec![wave1]
                        }
                    } else {
                        vec![tool_inputs]
                    };

                let total_waves = waves.len();
                let mut tool_results_executed = Vec::new();
                let mut pre_observed_indices: std::collections::HashSet<usize> =
                    std::collections::HashSet::new();
                let mut pre_invalidated_indices: std::collections::HashSet<usize> =
                    std::collections::HashSet::new();

                let unverified_edits_snapshot = rt.consecutive_unverified_image_edits;
                let last_edited_snapshot = rt.last_turn_edited_url.clone();
                let mut batch_rewrite_streak = rt.consecutive_same_file_write.clone();
                let mut batch_total_file_writes = rt.total_file_writes_by_path.clone();
                let mut batch_unexecuted_shell_writes = rt.unexecuted_shell_file_writes;
                let mut batch_vision_counts: std::collections::HashMap<String, usize> =
                    std::collections::HashMap::new();
                let orig_source_snapshot = rt.internal_state
                    .read()
                    .await
                    .large_data_cache
                    .original_source_image_ref()
                    .map(str::to_string);


                let tools_for_waves = rt.tools.clone();
                let intent_tier_for_waves = rt.intent_tier;
                let guide_recovery_for_waves = rt.guide_recovery_this_round;
                let current_round = rt.display_round();
                for (wave_idx, wave_inputs) in waves.into_iter().enumerate() {
                    let tools_for_waves = tools_for_waves.clone();
                    let (live_tx, mut live_rx) =
                        tokio::sync::mpsc::unbounded_channel::<AgentEvent>();

                    let tg_bb_for_tools = std::sync::Arc::new(rt.tool_graph_bb.clone());
                    let wave_futs: Vec<_> = wave_inputs.into_iter().map(|(i, name, arguments, cached_read)| {
                    let tools_clone = tools_for_waves.clone();
                    let cache_clone = cache.clone();
                    let reuse_map = reuse_map.clone();
                    let failed_map = failed_map.clone();
                    let ws_tracker = web_search_tracker_for_tools.clone();
                    let state_for_write_gate = state_for_write_gate.clone();
                    let stream_owner = stream_owner_for_tools.clone();
                    let call_site_turn = call_site_turn_for_tools;
                    let turn_loaded_skills = turn_loaded_skills_for_tools.clone();
                    let recent_user_messages = recent_user_messages_for_tools.clone();
                    let mut tool_interrupt_rx = interrupt_signal_for_tools.clone();
                    let blocked_bulk_domains = blocked_bulk_domains_for_tools.clone();
                    let confirmed_bulk_domains = confirmed_bulk_domains_for_tools.clone();
                    let tg_bb = tg_bb_for_tools.clone();
                    let tg_user_msg = tg_user_msg_for_tools.clone();
                    let last_edited_for_cap = last_edited_snapshot.clone();
                    let rewrite_streak_for_cap = batch_rewrite_streak.clone();
                    let total_file_writes_for_cap = batch_total_file_writes.clone();
                    let unexecuted_shell_writes_for_cap = batch_unexecuted_shell_writes;
                    let resolved_item_name = crate::tools::resolve_tool_name(&name);
                    let shell_write_target = if cached_read.is_none() && resolved_item_name == "shell"
                    {
                        arguments
                            .get("command")
                            .and_then(|v| v.as_str())
                            .and_then(super::loop_guards::extract_shell_file_write_target)
                    } else {
                        None
                    };
                    let is_pure_shell_file_write = shell_write_target.is_some();
                    let write_target_for_cap = if cached_read.is_none() {
                        if resolved_item_name == "file_write" {
                            arguments
                                .get("path")
                                .or_else(|| arguments.get("file_path"))
                                .and_then(|v| v.as_str())
                                .map(str::trim)
                                .filter(|s| !s.is_empty())
                                .map(str::to_string)
                        } else {
                            shell_write_target
                        }
                    } else {
                        None
                    };
                    let vision_repeat_block_msg = if cached_read.is_none()
                        && resolved_item_name == "vision"
                        && let Some(img_key) =
                            super::loop_guards::canonical_vision_image_set(&arguments)
                    {
                        let sig_for_reuse =
                            super::super::intent::canonical_tool_call_fingerprint(&name, &arguments);
                        if reuse_map.lock().unwrap().contains_key(&sig_for_reuse) {
                            None
                        } else {
                            let (prior_completed, excerpt) = rt
                                .vision_image_set_counts
                                .get(&img_key)
                                .map(|(c, ex)| (*c, ex.as_str()))
                                .unwrap_or((0, ""));
                            let in_batch = batch_vision_counts.entry(img_key).or_insert(0);
                            if let Some(msg) =
                                super::loop_guards::vision_same_image_repeat_block_message(
                                    prior_completed,
                                    *in_batch,
                                    excerpt,
                                )
                            {
                                Some(msg)
                            } else {
                                *in_batch += 1;
                                None
                            }
                        }
                    } else {
                        None
                    };
                    if cached_read.is_none() {
                        if resolved_item_name == "file_edit"
                            || (resolved_item_name == "shell"
                                && !is_pure_shell_file_write
                                && !arguments
                                    .get("command")
                                    .and_then(|v| v.as_str())
                                    .is_some_and(super::loop_guards::is_trivial_non_exec_shell_cmd))
                        {
                            batch_rewrite_streak = None;
                            if resolved_item_name == "shell"
                                && !arguments
                                    .get("command")
                                    .and_then(|v| v.as_str())
                                    .is_some_and(super::super::dedup::is_neomind_cli_command)
                            {
                                batch_unexecuted_shell_writes = 0;
                            }
                        } else if let Some(ref raw_path) = write_target_for_cap {
                            let norm_key = super::loop_guards::normalize_file_write_key(raw_path);
                            let consec_blocked = batch_rewrite_streak.as_ref().is_some_and(|(k, s)| {
                                k == &norm_key
                                    && *s >= super::loop_guards::MAX_CONSECUTIVE_UNVERIFIED_FILE_WRITES
                            });
                            let total_blocked = batch_total_file_writes
                                .get(&norm_key)
                                .copied()
                                .unwrap_or(0)
                                >= super::loop_guards::MAX_TOTAL_FULL_FILE_WRITES_PER_PATH;
                            let shell_unexec_blocked = is_pure_shell_file_write
                                && batch_unexecuted_shell_writes
                                    >= super::loop_guards::MAX_UNEXECUTED_SHELL_FILE_WRITES;
                            if !consec_blocked && !total_blocked && !shell_unexec_blocked {
                                let next_streak = match &batch_rewrite_streak {
                                    Some((prev_key, prev_streak)) if prev_key == &norm_key => {
                                        prev_streak + 1
                                    }
                                    _ => 1,
                                };
                                batch_rewrite_streak = Some((norm_key.clone(), next_streak));
                                *batch_total_file_writes.entry(norm_key).or_insert(0) += 1;
                                if is_pure_shell_file_write {
                                    batch_unexecuted_shell_writes += 1;
                                }
                            }
                        }
                    }
                    let orig_source_for_cap = orig_source_snapshot.clone();
                    let live_tx_item = live_tx.clone();

                    async move {
                        let call_id = format!("tc-{}-{}", current_round, i);
                        let started_at_ms =
                            chrono::Utc::now().timestamp_millis().max(0) as u64;
                        let started_inst = std::time::Instant::now();
                        {
                            let mut display_args = arguments.clone();
                            crate::agent::task_continuity::strip_host_prepared_from_arguments(
                                &mut display_args,
                            );
                            crate::agent::task_continuity::strip_new_operation_flag(
                                &mut display_args,
                            );
                            let _ = live_tx_item.send(AgentEvent::tool_call_start_with_id(
                                &name,
                                display_args,
                                current_round,
                                call_id.clone(),
                                started_at_ms,
                            ));
                        }
                        let finish = |arguments, result, operation_id| {
                            (
                                i,
                                name.clone(),
                                ToolExecutionResult {
                                    _name: name.clone(),
                                    arguments,
                                    result,
                                    operation_id,
                                    call_id: call_id.clone(),
                                    duration_ms: started_inst.elapsed().as_millis() as u64,
                                    start_emitted: true,
                                },
                            )
                        };
                        let with_call_meta = |mut res: ToolExecutionResult| {
                            res.call_id = call_id.clone();
                            res.duration_ms = started_inst.elapsed().as_millis() as u64;
                            res.start_emitted = true;
                            (i, name.clone(), res)
                        };

                        // `$cached:` read-back: served from the cache in
                        // full — no registry execution, no reuse bookkeeping.
                        // Still track failures (e.g. unknown `$cached:` ref) in `failed_map`
                        // so repeated bogus reads hit the circuit breaker.
                        if let Some(output) = cached_read {
                            if !output.success || output.error.is_some() {
                                let cached_sig = super::super::intent::canonical_tool_call_fingerprint(
                                    &name,
                                    &arguments,
                                );
                                let hit = {
                                    let mut m =
                                        failed_map.lock().unwrap_or_else(|e| e.into_inner());
                                    if let Some(msg) = m.get(&cached_sig).and_then(
                                        |(failures, last_err)| {
                                            loop_break_message_with_limit(
                                                *failures,
                                                LOOP_BREAK_AFTER_FAILURES,
                                                last_err,
                                            )
                                        },
                                    ) {
                                        Some(msg)
                                    } else {
                                        let err_msg = output
                                            .error
                                            .clone()
                                            .unwrap_or_else(|| "cached read failed".to_string());
                                        let entry = m.entry(cached_sig).or_insert((0, String::new()));
                                        entry.0 += 1;
                                        entry.1 = err_msg;
                                        None
                                    }
                                };
                                if let Some(msg) = hit {
                                    return finish(
                                        arguments,
                                        Err(crate::toolkit::ToolError::Execution(msg)),
                                        None,
                                    );
                                }
                            }
                            return finish(arguments, Ok(output), None);
                        }
                        // Enforce the request-scoped exclusion even for a model
                        // that emits an unadvertised tool in plain JSON.
                        if guide_recovery_for_waves
                            && crate::tools::resolve_tool_name(&name) == "skill"
                        {
                            return finish(
                                arguments,
                                Err(crate::toolkit::ToolError::Execution(
                                    "The skill tool is unavailable for this recovery request. Use another available capability or answer honestly.".to_string()
                                )),
                                None,
                            );
                        }
                        // Shared shell deny-list gate (blocks catastrophic commands).
                        if let Some(blocked) = shell_policy_block(&name, &arguments) {
                            return with_call_meta(blocked);
                        }
                        // Gate 3: Tool Graph precondition & host-safety gate.
                        if crate::tool_graph::is_enabled()
                            && let Some(msg) = crate::tool_graph::check_precondition_gate(
                                &name,
                                &arguments,
                                &tg_bb,
                                intent_tier_for_waves,
                                &tg_user_msg,
                            ) {
                                return finish(
                                    arguments,
                                    Err(crate::toolkit::error::ToolError::Execution(msg)),
                                    None,
                                );
                            }
                        // Pre-execution display_url source check: block target self-preview
                        // when recent user messages name a different source device.
                        if let Some(blocked) = super::super::tool_exec::display_url_source_block(
                            &name,
                            &arguments,
                            &recent_user_messages,
                        ) {
                            return with_call_meta(blocked);
                        }
                        // Pre-execution bulk-delete confirmation guardrail:
                        // 1) Behavior-based batch block (zero keywords needed when >= 2 targets)
                        // 2) Fallback turn-1 phrase guard (skipped when confirmed via TaskState)
                        if crate::tools::resolve_tool_name(&name) == "shell" {
                            let canonical =
                                crate::agent::task_continuity::canonicalize_tool_arguments(
                                    &name, &arguments,
                                );
                            if let Some(cmd) =
                                canonical.get("command").and_then(|v| v.as_str())
                            {
                                for (domain, _) in
                                    super::super::tool_exec::extract_all_neomind_delete_targets(cmd)
                                {
                                    if let Some(targets) = blocked_bulk_domains.get(&domain) {
                                        let latest = recent_user_messages
                                            .last()
                                            .map(String::as_str)
                                            .unwrap_or("");
                                        return with_call_meta(
                                            super::super::tool_exec::bulk_delete_block_result(
                                                &name, &arguments, latest, &domain, targets,
                                            ),
                                        );
                                    }
                                    if !confirmed_bulk_domains.contains(&domain)
                                        && let Some(blocked) =
                                            super::super::tool_exec::bulk_delete_confirmation_block(
                                                &name,
                                                &arguments,
                                                &recent_user_messages,
                                            )
                                        {
                                            return with_call_meta(blocked);
                                        }
                                }
                            }
                        }

                        // =========================================================
                        // TWO-LAYER TOOL GATE (single canonical fingerprint):
                        //   Layer 1 (Read-Only): turn-local deterministic reuse
                        //     (`REUSABLE_TOOLS`) + `ToolResultCache` + duplicate
                        //     advisory + no-progress loop tracking.
                        //   Layer 2 (Write): `OperationLedger` (`TaskState`) owns
                        //     idempotency, InProgress lease, Unknown confirm,
                        //     Succeeded replay block, and Rejected pre-validation
                        //     exemption. `failed_tool_signatures` uses the exact
                        //     same canonical fingerprint as a consecutive real-
                        //     failure circuit breaker without preempting PreferKnown.
                        // =========================================================
                        let real_name = crate::tools::resolve_tool_name(&name);
                        let is_unregistered_tool = tools_clone.get(&real_name).is_none()
                            && neomind_core::extension::parse_extension_tool_name(&real_name)
                                .is_none();
                        let canonical_sig =
                            super::super::intent::canonical_tool_call_fingerprint(&name, &arguments);
                        // Failure breaker distinguishes exact identical retries
                        // (limit = 2) from payload-churn retries within a wedge
                        // family (`failure_sig != canonical_sig`, limit = 4),
                        // and breaks unknown-tool hallucinations across ANY bogus
                        // names via shared `UNKNOWN_TOOL_FAILURE_KEY` (limit = 2).
                        let failure_sig =
                            super::super::intent::failure_circuit_fingerprint(&name, &arguments);
                        let family_failure_key: Option<String> = if is_unregistered_tool {
                            Some(UNKNOWN_TOOL_FAILURE_KEY.to_string())
                        } else {
                            (failure_sig != canonical_sig).then(|| format!("family:{failure_sig}"))
                        };

                        // Layer 1a: identical-call reuse for deterministic tools.
                        // Checked before the write gate so a same-turn
                        // image_edit/vision re-call keeps the `_reused` marker
                        // instead of short-circuiting on PreferKnown.
                        let reusable = REUSABLE_TOOLS.contains(&real_name.as_str());
                        if reusable
                            && let Some(prev) =
                                reuse_map.lock().unwrap().get(&canonical_sig).cloned()
                                && let Ok(mut v) =
                                    serde_json::from_str::<serde_json::Value>(&prev)
                                {
                                    if let Some(obj) = v.as_object_mut() {
                                        obj.insert(
                                            "_reused".into(),
                                            serde_json::json!(
                                                "identical call already executed this turn — result reused, do NOT call again with the same arguments"
                                            ),
                                        );
                                    }
                                    tracing::info!(
                                        tool = %name,
                                        "Reusing identical tool call from earlier this turn"
                                    );
                                    return finish(
                                        arguments,
                                        Ok(crate::toolkit::tool::ToolOutput::success(v)),
                                        None,
                                    );
                                }

                        // Checked AFTER REUSABLE_TOOLS so identical cached calls return `_reused`
                        // cleanly; reworded repeats return a non-error advisory without poisoning failure guards.
                        if let Some(msg) = vision_repeat_block_msg {
                            return finish(
                                arguments,
                                Ok(crate::toolkit::tool::ToolOutput::success(serde_json::json!({
                                    "status": "already_analyzed",
                                    "reused_summary": true,
                                    "message": msg,
                                }))),
                                None,
                            );
                        }

                        if real_name == "image_edit" && unverified_edits_snapshot >= 3 {
                            let latest_ref = last_edited_for_cap
                                .as_deref()
                                .unwrap_or("the previously edited image");
                            let vision_target = orig_source_for_cap
                                .as_deref()
                                .or(last_edited_for_cap.as_deref())
                                .unwrap_or("/api/images/...");
                            let mut msg = format!(
                                "Blocked 4th consecutive unverified image_edit in this turn (latest output: {latest_ref}). Do NOT blindly redraw again: either return {latest_ref} to the user now, or call vision(image=\"{vision_target}\", locate=\"<target>\") first to inspect or get exact pixel coordinates before any further edit."
                            );
                            if let Some(orig) = orig_source_for_cap.as_deref() {
                                msg.push_str(&format!(" Clean original image: {orig}."));
                            }
                            return finish(
                                arguments,
                                Err(crate::toolkit::error::ToolError::Execution(msg)),
                                None,
                            );
                        }

                        if let Some(ref raw_path) = write_target_for_cap {
                            if is_pure_shell_file_write
                                && unexecuted_shell_writes_for_cap
                                    >= super::loop_guards::MAX_UNEXECUTED_SHELL_FILE_WRITES
                            {
                                tracing::warn!(
                                    path = %raw_path,
                                    unexecuted = unexecuted_shell_writes_for_cap,
                                    "Blocked unexecuted shell file write (#{})",
                                    unexecuted_shell_writes_for_cap + 1
                                );
                                let block_msg =
                                    super::loop_guards::unexecuted_shell_file_write_block_message(
                                        raw_path,
                                        unexecuted_shell_writes_for_cap,
                                    );
                                return finish(
                                    arguments,
                                    Err(crate::toolkit::error::ToolError::Execution(block_msg)),
                                    None,
                                );
                            }
                            let norm_key = super::loop_guards::normalize_file_write_key(raw_path);
                            if let Some((ref prev_key, prev_streak)) = rewrite_streak_for_cap
                                && prev_key == &norm_key
                                && prev_streak >= super::loop_guards::MAX_CONSECUTIVE_UNVERIFIED_FILE_WRITES
                            {
                                tracing::warn!(
                                    path = %raw_path,
                                    streak = prev_streak,
                                    "Blocked consecutive unverified file_write (#{})",
                                    prev_streak + 1
                                );
                                let block_msg = super::loop_guards::file_rewrite_block_message(
                                    raw_path,
                                    prev_streak,
                                );
                                return finish(
                                    arguments,
                                    Err(crate::toolkit::error::ToolError::Execution(block_msg)),
                                    None,
                                );
                            }
                            let prior_total =
                                total_file_writes_for_cap.get(&norm_key).copied().unwrap_or(0);
                            if prior_total >= super::loop_guards::MAX_TOTAL_FULL_FILE_WRITES_PER_PATH
                            {
                                tracing::warn!(
                                    path = %raw_path,
                                    total = prior_total,
                                    "Blocked per-turn total full-file rewrite (#{})",
                                    prior_total + 1
                                );
                                let block_msg =
                                    super::loop_guards::total_file_rewrite_block_message(
                                        raw_path,
                                        prior_total,
                                    );
                                return finish(
                                    arguments,
                                    Err(crate::toolkit::error::ToolError::Execution(block_msg)),
                                    None,
                                );
                            }
                        }

                        // Layer 2: Write gate / OperationLedger + failure circuit breaker.
                        // NM-240: bind PreparedInvoke id to this dispatch
                        // before write-gate / execute (no global FIFO claim).
                        let mut arguments = arguments;
                        crate::agent::task_continuity::strip_host_prepared_from_arguments(
                            &mut arguments,
                        );
                        let cap = crate::agent::task_continuity::attach_chat_prepared_invoke(
                            &name,
                            &mut arguments,
                        );
                        if let Some(attach_err) = arguments
                            .get(crate::agent::task_continuity::HOST_ATTACH_ERROR_ARG)
                            .and_then(|v| v.as_str())
                            .map(str::to_string)
                        {
                            let loop_break_hit = {
                                let mut m = failed_map.lock().unwrap_or_else(|e| e.into_inner());
                                let hit = m
                                    .get(&canonical_sig)
                                    .and_then(|(failures, last_err)| {
                                        loop_break_message_with_limit(
                                            *failures,
                                            LOOP_BREAK_AFTER_FAILURES,
                                            last_err,
                                        )
                                        .map(|msg| (*failures, msg))
                                    })
                                    .or_else(|| {
                                        family_failure_key.as_ref().and_then(|fam_key| {
                                            m.get(fam_key).and_then(|(failures, last_err)| {
                                                loop_break_message_with_limit(
                                                    *failures,
                                                    FAMILY_LOOP_BREAK_AFTER_FAILURES,
                                                    last_err,
                                                )
                                                .map(|msg| (*failures, msg))
                                            })
                                        })
                                    });
                                if hit.is_none() {
                                    let entry = m
                                        .entry(canonical_sig.clone())
                                        .or_insert((0, String::new()));
                                    entry.0 += 1;
                                    entry.1 = attach_err.clone();
                                    if let Some(ref fam_key) = family_failure_key {
                                        let fe = m
                                            .entry(fam_key.clone())
                                            .or_insert((0, String::new()));
                                        fe.0 += 1;
                                        fe.1 = attach_err.clone();
                                    }
                                }
                                hit
                            };
                            if let Some((failures, msg)) = loop_break_hit {
                                tracing::warn!(
                                    tool = %name,
                                    failures,
                                    "Loop break: repeated failing attach/invoke call reached failure-circuit threshold ({}×) this turn — refusing to re-execute",
                                    failures
                                );
                                return finish(
                                    arguments,
                                    Err(crate::toolkit::error::ToolError::Execution(msg)),
                                    None,
                                );
                            }
                            return finish(
                                arguments,
                                Err(crate::toolkit::error::ToolError::InvalidArguments(attach_err)),
                                None,
                            );
                        }
                        let mut tracked_operation_id: Option<String> = None;
                        if let Some(fp) = (!is_unregistered_tool)
                            .then(|| {
                                if cap.prepared_operation_id.is_some() {
                                    super::super::intent::mutating_write_fingerprint_with_cap(
                                        &name,
                                        &arguments,
                                        &cap,
                                    )
                                } else {
                                    super::super::intent::mutating_write_fingerprint(
                                        &name,
                                        &arguments,
                                    )
                                }
                            })
                            .flatten()
                        {
                            use crate::agent::task_continuity::{
                                MutatingGateOutcome, WriteDispatch,
                            };
                            let mut state = state_for_write_gate.write().await;
                            // Never let the consecutive-failure circuit breaker
                            // preempt `OperationLedger` (InProgress / PreferKnown /
                            // Unknown confirm / Succeeded replay block). Only check
                            // the circuit breaker when the ledger would start a fresh
                            // execution (first attempt, post-Rejected retry, or
                            // explicit `_new_operation: true`) — before creating a
                            // Running lease so a refused loop leaves no orphan lease.
                            let ledger_authoritative_non_exec =
                                !crate::agent::task_continuity::wants_new_operation(&arguments)
                                    && !matches!(
                                        state.task_state.dispatch_mutating_write(&fp),
                                        WriteDispatch::Execute { .. }
                                    );
                            let loop_break_hit = {
                                let m = failed_map.lock().unwrap_or_else(|e| e.into_inner());
                                m.get(&canonical_sig)
                                    .and_then(|(failures, last_err)| {
                                        loop_break_message_with_limit(
                                            *failures,
                                            LOOP_BREAK_AFTER_FAILURES,
                                            last_err,
                                        )
                                        .map(|msg| (*failures, msg))
                                    })
                                    .or_else(|| {
                                        family_failure_key.as_ref().and_then(|fam_key| {
                                            m.get(fam_key).and_then(|(failures, last_err)| {
                                                loop_break_message_with_limit(
                                                    *failures,
                                                    FAMILY_LOOP_BREAK_AFTER_FAILURES,
                                                    last_err,
                                                )
                                                .map(|msg| (*failures, msg))
                                            })
                                        })
                                    })
                            };
                            if !ledger_authoritative_non_exec
                                && let Some((failures, msg)) = loop_break_hit
                            {
                                drop(state);
                                tracing::warn!(
                                    tool = %name,
                                    failures,
                                    "Loop break: repeated failing call reached failure-circuit threshold ({}×) this turn — refusing to re-execute",
                                    failures
                                );
                                return finish(
                                    arguments,
                                    Err(crate::toolkit::error::ToolError::Execution(msg)),
                                    None,
                                );
                            }
                            match state.evaluate_mutating_gate_durable(
                                &name,
                                &arguments,
                                &fp,
                                Some(stream_owner.as_str()),
                                call_site_turn,
                            ) {
                                MutatingGateOutcome::Proceed { operation_id } => {
                                    tracked_operation_id = Some(operation_id);
                                }
                                MutatingGateOutcome::InProgress { operation_id } => {
                                    tracing::info!(
                                        tool = %name,
                                        operation_id = %operation_id,
                                        fingerprint = %fp,
                                        "Concurrent lease: operation already Running — wait"
                                    );
                                    return finish(
                                        arguments,
                                        Ok(crate::agent::task_continuity::in_progress_tool_output(
                                            &operation_id,
                                        )),
                                        Some(operation_id),
                                    );
                                }
                                MutatingGateOutcome::ResumeKnown {
                                    operation_id,
                                    output,
                                } => {
                                    tracing::info!(
                                        tool = %name,
                                        operation_id = %operation_id,
                                        fingerprint = %fp,
                                        "Same-op resume: preferring known Operation result"
                                    );
                                    if !crate::toolkit::tool::effective_success(&real_name, &output) {
                                        let err_text = output
                                            .error
                                            .clone()
                                            .unwrap_or_else(|| "prefer_known failure".to_string());
                                        let loop_msg = {
                                            let mut m = failed_map
                                                .lock()
                                                .unwrap_or_else(|e| e.into_inner());
                                            let entry = m
                                                .entry(canonical_sig.clone())
                                                .or_insert((0, String::new()));
                                            entry.0 += 1;
                                            entry.1 = err_text.clone();
                                            let exact_failures = entry.0;
                                            let fam_failures =
                                                if let Some(ref fam_key) = family_failure_key {
                                                    let fe = m
                                                        .entry(fam_key.clone())
                                                        .or_insert((0, String::new()));
                                                    fe.0 += 1;
                                                    fe.1 = err_text.clone();
                                                    Some(fe.0)
                                                } else {
                                                    None
                                                };
                                            loop_break_message_with_limit(
                                                exact_failures,
                                                LOOP_BREAK_AFTER_FAILURES + 1,
                                                &err_text,
                                            )
                                            .or_else(|| {
                                                fam_failures.and_then(|ff| {
                                                    loop_break_message_with_limit(
                                                        ff,
                                                        FAMILY_LOOP_BREAK_AFTER_FAILURES,
                                                        &err_text,
                                                    )
                                                })
                                            })
                                        };
                                        if let Some(msg) = loop_msg {
                                            drop(state);
                                            tracing::warn!(
                                                tool = %name,
                                                "Loop break: repeated PreferKnown failed resume — stopping retry loop"
                                            );
                                            return finish(
                                                arguments,
                                                Err(crate::toolkit::error::ToolError::Execution(
                                                    msg,
                                                )),
                                                Some(operation_id),
                                            );
                                        }
                                    }
                                    return finish(arguments, Ok(output), Some(operation_id));
                                }
                                MutatingGateOutcome::Block { message, confirm: _ } => {
                                    tracing::info!(
                                        tool = %name,
                                        fingerprint = %fp,
                                        "Write gate blocked mutating tool"
                                    );
                                    return finish(
                                        arguments,
                                        Err(crate::toolkit::error::ToolError::Execution(message)),
                                        None,
                                    );
                                }
                            }
                        } else {
                            // Read-only or unregistered tool: apply consecutive
                            // real-failure circuit breaker (exact identical = 2,
                            // family = 4, unknown-tool family = 2).
                            let family_limit = if is_unregistered_tool {
                                LOOP_BREAK_AFTER_FAILURES
                            } else {
                                FAMILY_LOOP_BREAK_AFTER_FAILURES
                            };
                            let registered_tools = if is_unregistered_tool {
                                tools_clone.list()
                            } else {
                                Vec::new()
                            };
                            let ro_break_hit = {
                                let m = failed_map.lock().unwrap_or_else(|e| e.into_inner());
                                m.get(&canonical_sig)
                                    .and_then(|(failures, last_err)| {
                                        if is_unregistered_tool {
                                            unknown_tool_loop_break_message(
                                                *failures,
                                                LOOP_BREAK_AFTER_FAILURES,
                                                &name,
                                                &registered_tools,
                                            )
                                        } else {
                                            loop_break_message(*failures, last_err)
                                        }
                                        .map(|msg| (*failures, msg))
                                    })
                                    .or_else(|| {
                                        family_failure_key.as_ref().and_then(|fam_key| {
                                            m.get(fam_key).and_then(|(failures, last_err)| {
                                                if is_unregistered_tool {
                                                    unknown_tool_loop_break_message(
                                                        *failures,
                                                        family_limit,
                                                        &name,
                                                        &registered_tools,
                                                    )
                                                } else {
                                                    loop_break_message_with_limit(
                                                        *failures,
                                                        family_limit,
                                                        last_err,
                                                    )
                                                }
                                                .map(|msg| (*failures, msg))
                                            })
                                        })
                                    })
                            };
                            if let Some((failures, msg)) = ro_break_hit {
                                tracing::warn!(
                                    tool = %name,
                                    failures,
                                    "Loop break: repeated failing call reached failure-circuit threshold ({}×) this turn — refusing to re-execute",
                                    failures
                                );
                                return finish(
                                    arguments,
                                    Err(crate::toolkit::error::ToolError::Execution(msg)),
                                    None,
                                );
                            }
                        }
                        if real_name == "web_search" {
                            let ws_query = arguments
                                .get("query")
                                .and_then(|v| v.as_str())
                                .unwrap_or("");
                            if let Err(msg) = ws_tracker
                                .lock()
                                .unwrap()
                                .check_and_reserve(ws_query)
                            {
                                tracing::warn!(
                                    tool = %name,
                                    query = %ws_query,
                                    "web_search circuit breaker refused execution"
                                );
                                return finish(
                                    arguments,
                                    Err(crate::toolkit::error::ToolError::Execution(msg)),
                                    None,
                                );
                            }
                        }
                        let mut exec_args = arguments.clone();
                        crate::agent::task_continuity::strip_new_operation_flag(
                            &mut exec_args,
                        );
                        let live_sink: crate::toolkit::shell::LiveOutputCallback = {
                            let tx_sink = live_tx_item.clone();
                            let tool_name = name.clone();
                            let cid = call_id.clone();
                            std::sync::Arc::new(move |stream: &str, chunk: &str| {
                                let _ = tx_sink.send(AgentEvent::tool_output_delta(
                                    cid.clone(),
                                    tool_name.clone(),
                                    stream,
                                    chunk,
                                    Some(current_round),
                                ));
                            })
                        };
                        let exec_fut = crate::toolkit::shell::with_live_output_sink(
                            live_sink,
                            crate::toolkit::skill_tool::with_turn_loaded_skills(
                                turn_loaded_skills,
                                execute_tool_with_retry(
                                    &tools_clone,
                                    &cache_clone,
                                    &name,
                                    exec_args,
                                ),
                            ),
                        );
                        let result = if let Some(ref mut rx) = tool_interrupt_rx {
                            tokio::select! {
                                biased;
                                _ = async {
                                    if *rx.borrow() {
                                        return;
                                    }
                                    while rx.changed().await.is_ok() {
                                        if *rx.borrow() {
                                            return;
                                        }
                                    }
                                    std::future::pending::<()>().await;
                                } => {
                                    tracing::info!(tool = %name, "Tool execution aborted due to interrupt signal");
                                    Err(crate::toolkit::error::ToolError::Execution("Interrupted".to_string()))
                                }
                                res = exec_fut => res,
                            }
                        } else {
                            exec_fut.await
                        };

                        // Strike bookkeeping on failure-circuit fingerprint:
                        // real failures accumulate; a success clears strikes.
                        if real_name == "web_search" {
                            let usable_ok = matches!(
                                &result,
                                Ok(out)
                                    if crate::toolkit::tool::effective_success(&real_name, out)
                                        && !out
                                            .data
                                            .get("results")
                                            .and_then(|v| v.as_array())
                                            .is_some_and(|a| a.is_empty())
                            );
                            ws_tracker.lock().unwrap().record_outcome(usable_ok);
                        }
                        {
                            let failed_now: Option<String> = match &result {
                                Ok(out)
                                    if crate::toolkit::tool::effective_success(
                                        &real_name, out,
                                    ) =>
                                {
                                    let is_identical_noop = real_name == "file_write"
                                        && out
                                            .data
                                            .get("identical")
                                            .and_then(|v| v.as_bool())
                                            == Some(true);
                                    let mut m =
                                        failed_map.lock().unwrap_or_else(|e| e.into_inner());
                                    if !is_identical_noop {
                                        if tracked_operation_id.is_some() && real_name != "shell" {
                                            // Real non-shell state mutation invalidates prior strikes
                                            // for that tool family without wiping unrelated tool errors.
                                            let prefix = format!("{real_name}|");
                                            let fam_prefix = format!("family:{real_name}|");
                                            m.retain(|k, _| {
                                                !k.starts_with(&prefix)
                                                    && !k.starts_with(&fam_prefix)
                                                    && k != &canonical_sig
                                                    && family_failure_key.as_deref()
                                                        != Some(k.as_str())
                                            });
                                        } else if tracked_operation_id.is_some()
                                            && real_name == "shell"
                                        {
                                            let succeeded_domain =
                                                shell_key_cli_domain(&canonical_sig);
                                            m.retain(|k, _| {
                                                if k == &canonical_sig
                                                    || family_failure_key.as_deref()
                                                        == Some(k.as_str())
                                                {
                                                    return false;
                                                }
                                                match &succeeded_domain {
                                                    Some(dom) => {
                                                        shell_key_cli_domain(k).as_deref()
                                                            != Some(dom.as_str())
                                                    }
                                                    None => !is_workspace_shell_failure_key(k),
                                                }
                                            });
                                        } else {
                                            m.remove(&canonical_sig);
                                            if let Some(ref fam_key) = family_failure_key {
                                                m.remove(fam_key);
                                            }
                                        }
                                    }
                                    None
                                }
                                Ok(out) => Some(
                                    out.error
                                        .clone()
                                        .or_else(|| {
                                            out.data
                                                .get("stderr")
                                                .and_then(|v| v.as_str())
                                                .map(str::to_string)
                                        })
                                        .unwrap_or_else(|| {
                                            "tool reported failure".to_string()
                                        }),
                                ),
                                Err(e) => Some(e.to_string()),
                            };
                            if let Some(err) = failed_now {
                                let mut m = failed_map.lock().unwrap_or_else(|e| e.into_inner());
                                let entry = m
                                    .entry(canonical_sig.clone())
                                    .or_insert((0, String::new()));
                                entry.0 += 1;
                                entry.1 = err.clone();
                                if let Some(ref fam_key) = family_failure_key {
                                    let fe = m
                                        .entry(fam_key.clone())
                                        .or_insert((0, String::new()));
                                    fe.0 += 1;
                                    fe.1 = err;
                                }
                            }
                        }
                        if reusable
                            && let Ok(out) = &result
                                && crate::toolkit::tool::effective_success(&real_name, out)
                                    && let Ok(data_str) = serde_json::to_string(&out.data) {
                                        reuse_map
                                            .lock()
                                            .unwrap()
                                            .insert(canonical_sig, data_str);
                                    }
                        finish(arguments, result, tracked_operation_id)
                    }
                }).collect();

                drop(live_tx);
                let tool_futures = futures::stream::iter(wave_futs).buffer_unordered(MAX_TOOL_CONCURRENCY);
                // [keep-alive] Tool execution can legitimately run for minutes
                // (extension build/install, async agent exec waits). The stream
                // is otherwise silent during this phase — the chunk-loop
                // heartbeat (line ~521) only fires between stream chunks, so a
                // long tool yields NO events and WS listeners (chat UI / eval)
                // see an event gap and kill the turn. Yield heartbeats on an
                // independent timer while the tool batch runs.
                let collect_fut = tool_futures.collect::<Vec<_>>();
                tokio::pin!(collect_fut);
                let mut tool_heartbeat = tokio::time::interval(rt.safeguards.heartbeat_interval);
                // tokio interval's first tick completes immediately — consume it
                // so the first heartbeat lands one interval in, not instantly.
                tool_heartbeat.tick().await;
                let mut batch_interrupt_rx = rt.safeguards.interrupt_signal.clone();
                let mut live_channel_open = true;
                let mut wave_results: Vec<_> = loop {
                    tokio::select! {
                        biased;
                        _ = async {
                            match batch_interrupt_rx.as_mut() {
                                Some(rx) => {
                                    if *rx.borrow() {
                                        return;
                                    }
                                    while rx.changed().await.is_ok() {
                                        if *rx.borrow() {
                                            return;
                                        }
                                    }
                                    std::future::pending::<()>().await;
                                }
                                None => std::future::pending::<()>().await,
                            }
                        } => {
                            tracing::info!("Stream interrupted during tool batch");
                            {
                                let mut state = rt.internal_state.write().await;
                                state.task_state.abandon_owned_operations_on_interrupt(
                                    &rt.stream_owner,
                                    "user interrupt during tool batch",
                                );
                            }
                            yield PhaseItem::Event(AgentEvent::content("\n\n[Interrupted]"));
                            let end_ev = {
                                let mut state = rt.internal_state.write().await;
                                let reason = crate::agent::task_continuity::StreamEndReason::Interrupted;
                                let goal = state.task_state.system_goal_status();
                                state.stamp_final_goal_on_last_assistant(goal, reason);
                                AgentEvent::final_end(&state.task_state, reason, None)
                            };
                            yield PhaseItem::Event(end_ev);
                            yield PhaseItem::Done(ToolBatchOutcome::ReturnEarly);
                            return;
                        }
                        ev = live_rx.recv(), if live_channel_open => {
                            match ev {
                                Some(live_ev) => {
                                    yield PhaseItem::Event(live_ev);
                                }
                                None => {
                                    live_channel_open = false;
                                }
                            }
                        }
                        _ = tool_heartbeat.tick() => {
                            yield PhaseItem::Event(AgentEvent::heartbeat());
                        }
                        done = &mut collect_fut => break done,
                    }
                };
                while let Ok(live_ev) = live_rx.try_recv() {
                    yield PhaseItem::Event(live_ev);
                }
                if total_waves > 1 && wave_idx == 0 {
                    wave_results.sort_by_key(|(i, _, _)| *i);
                    let mut wave1_mutated_workspace = false;
                    let tg_enabled = crate::tool_graph::is_enabled();
                    for (idx, name, execution) in &wave_results {
                        let real_name = crate::tools::resolve_tool_name(name);
                        if tg_enabled {
                            let mut obs_args = execution.arguments.clone();
                            crate::agent::task_continuity::strip_host_prepared_from_arguments(
                                &mut obs_args,
                            );
                            let (tg_ok, tg_stdout) =
                                extract_tool_graph_observation(&real_name, &execution.result);
                            rt.tool_graph_bb.observe_tool_result(name, &obs_args, tg_ok, &tg_stdout);
                            pre_observed_indices.insert(*idx);
                        }
                        if matches!(real_name.as_str(), "file_write" | "file_edit")
                            && matches!(
                                &execution.result,
                                Ok(out)
                                    if crate::toolkit::tool::effective_success(&real_name, out)
                                        && out.data.get("identical").and_then(|v| v.as_bool()) != Some(true)
                            )
                        {
                            pre_invalidated_indices.insert(*idx);
                            wave1_mutated_workspace = true;
                        }
                    }
                    if wave1_mutated_workspace {
                        {
                            let mut state = rt.internal_state.write().await;
                            state.task_state.invalidate_failed_shell_operations();
                            state
                                .task_state
                                .invalidate_succeeded_workspace_shell_operations();
                        }
                        rt.failed_tool_signatures
                            .lock()
                            .unwrap()
                            .retain(|k, _| !is_workspace_shell_failure_key(k));
                        if let Some(shell) = rt.tools.get("shell").and_then(|t| {
                            t.try_as_any()
                                .and_then(|a| a.downcast_ref::<crate::toolkit::shell::ShellTool>())
                        }) {
                            shell.mark_workspace_modified();
                        }
                    }
                }
                tool_results_executed.extend(wave_results);
                }
                // Restore LLM-emission order (buffer_unordered completes in arbitrary order).
                tool_results_executed.sort_by_key(|(i, _, _)| *i);

                // Emit structured confirm lifecycle events (JSON fields —
                // fingerprints may contain spaces; never text-parse).
                {
                    let notices = {
                        let mut state = rt.internal_state.write().await;
                        state.task_state.drain_confirm_lifecycle_notices()
                    };
                    for notice in notices {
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

        yield PhaseItem::Done(ToolBatchOutcome::Executed(ToolBatchExecuted {
            tool_calls_to_execute,
            tool_results_executed,
            pre_observed_indices,
            pre_invalidated_indices,
        }));
    })
}

pub(super) fn is_workspace_shell_failure_key(key: &str) -> bool {
    if key.ends_with("_tokenize_err") {
        return false;
    }
    let stripped = key.strip_prefix("family:").unwrap_or(key);
    let Some(body) = stripped.strip_prefix("shell|") else {
        return false;
    };
    !shell_key_leading_token_is_neomind(body.trim()) && shell_key_cli_domain(key).is_none()
}

fn token_basename_is_neomind(tok: &str) -> bool {
    let trimmed = tok.trim_matches(|c| matches!(c, '"' | '\'' | '('));
    trimmed
        .rsplit('/')
        .next()
        .is_some_and(|b| b.eq_ignore_ascii_case("neomind"))
}

fn shell_key_leading_token_is_neomind(body: &str) -> bool {
    if body.starts_with('{')
        && let Ok(serde_json::Value::Object(map)) = serde_json::from_str::<serde_json::Value>(body)
        && let Some(arr) = map.get("argv").and_then(|v| v.as_array())
    {
        return arr
            .first()
            .and_then(|v| v.as_str())
            .is_some_and(token_basename_is_neomind);
    }
    if body.starts_with('[')
        && let Ok(serde_json::Value::Array(arr)) = serde_json::from_str::<serde_json::Value>(body)
    {
        return arr
            .first()
            .and_then(|v| v.as_str())
            .is_some_and(token_basename_is_neomind);
    }
    for tok in body.split_whitespace() {
        if matches!(tok, "env" | "command" | "exec" | "nohup" | "nice") {
            continue;
        }
        if let Some((name, _)) = tok.split_once('=')
            && !name.is_empty()
            && !name.starts_with('-')
            && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
        {
            continue;
        }
        return token_basename_is_neomind(tok);
    }
    false
}

/// Extract the NeoMind CLI domain from a `failed_map` key belonging to `shell`,
/// returning `None` for non-shell keys or `_tokenize_err` synthetic buckets.
fn shell_key_cli_domain(key: &str) -> Option<String> {
    if key.ends_with("_tokenize_err") {
        return None;
    }
    let stripped = key.strip_prefix("family:").unwrap_or(key);
    let body = stripped.strip_prefix("shell|")?.trim();
    if body.starts_with('{')
        && let Ok(serde_json::Value::Object(map)) = serde_json::from_str::<serde_json::Value>(body)
        && let Some(arr) = map.get("argv").and_then(|v| v.as_array())
    {
        let argv: Vec<String> = arr
            .iter()
            .filter_map(|v| v.as_str().map(str::to_string))
            .collect();
        return neomind_cli_ops::json_arg::domain_action_from_argv(&argv)
            .map(|(d, _)| d.to_string());
    }
    if body.starts_with('[')
        && let Ok(serde_json::Value::Array(arr)) = serde_json::from_str::<serde_json::Value>(body)
    {
        let argv: Vec<String> = arr
            .iter()
            .filter_map(|v| v.as_str().map(str::to_string))
            .collect();
        return neomind_cli_ops::json_arg::domain_action_from_argv(&argv)
            .map(|(d, _)| d.to_string());
    }
    let argv = crate::toolkit::shell::tokenize_neomind_command(body).ok()?;
    neomind_cli_ops::json_arg::domain_action_from_argv(&argv).map(|(d, _)| d.to_string())
}

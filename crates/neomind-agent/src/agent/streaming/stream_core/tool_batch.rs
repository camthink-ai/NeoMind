use super::super::context::ToolExecutionResult;
use super::super::resolve::resolve_cached_arguments;
use super::super::tool_exec::{execute_tool_with_retry, shell_policy_block};
use crate::agent::types::{AgentEvent, ToolCall};
use futures::Stream;
use std::pin::Pin;
use std::sync::Arc;

use super::loop_guards::{
    FAMILY_LOOP_BREAK_AFTER_FAILURES, LOOP_BREAK_AFTER_FAILURES, UNKNOWN_TOOL_FAILURE_KEY,
    loop_break_message, loop_break_message_with_limit, unknown_tool_immediate_message,
    unknown_tool_loop_break_message,
};
use super::state::*;
use super::*;

pub(super) struct ToolBatchExecuted {
    pub(super) tool_calls_to_execute: Vec<ToolCall>,
    pub(super) tool_results_executed: Vec<(usize, String, ToolExecutionResult)>,
    pub(super) pre_invalidated_indices: std::collections::HashSet<usize>,
    pub(super) pre_finalized_indices: std::collections::HashSet<usize>,
}

#[cfg(test)]
pub(super) fn should_defer_after_file_mutation(
    idx: usize,
    real_name: &str,
    first_file_mut_idx: Option<usize>,
) -> bool {
    // Keep all `file_write` / `file_edit` mutations in Wave 1 so multi-file writes
    // complete before any trailing `shell` / `file_read` / `task` runs in Wave 2.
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

pub(super) fn is_turn2_bulk_delete_followup(
    synthetic_continuation: bool,
    recent_user_messages: &[String],
    latest_user: &str,
    pending_domain: Option<&str>,
    domain: &str,
) -> bool {
    // This prose-only Turn-2 shortcut exists solely when Turn 1 asked for
    // confirmation in prose without arming `PendingBulkDelete`. Whenever a
    // `PendingBulkDelete` latch is already armed (including `subset_narrowed`
    // latches), `TaskState::is_bulk_delete_confirmed_for_targets` is the sole
    // confirmation authority.
    let prev_msg = recent_user_messages.get(recent_user_messages.len().saturating_sub(2));
    !synthetic_continuation
        && pending_domain.is_none()
        && recent_user_messages.len() >= 2
        && super::super::tool_exec::user_confirms_follow_up(latest_user)
        && prev_msg.is_some_and(|prev| {
            !super::super::tool_exec::user_input_has_injection_override(prev)
                && super::super::tool_exec::user_requests_bulk_delete(prev)
                && super::super::tool_exec::bulk_delete_message_matches_domain(prev, domain)
        })
}

pub(super) fn run_tool_batch<'a>(
    rt: &'a mut ReactTurnState,
) -> Pin<Box<dyn Stream<Item = PhaseItem<ToolBatchOutcome>> + Send + 'a>> {
    Box::pin(async_stream::stream! {
                // Nudge effectiveness: the retried round actually acted.
                if rt.round_is_nudge {
                    rt.guard_ledger.record(
                        super::super::guard::GuardKind::NarrationNudgeOutcome,
                        super::super::guard::GuardOutcome::Fired,
                        rt.tool_iteration_count + 1,
                        "tool_call_in_nudge_round",
                    );
                }
                rt.last_nudge_was_soft_stub = false;
                tracing::debug!("Starting tool execution round {}", rt.tool_iteration_count + 1);

                // Send progress event to inform user about tool iteration
                let current_elapsed = rt.stream_start.elapsed();
                yield PhaseItem::Event(AgentEvent::progress(
                    format!("Executing tools (round {}/{})", rt.tool_iteration_count + 1, rt.effective_max_tool_iterations()),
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
                // recent user messages for pre-execution confirmation checks.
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
                // combined with prior rounds of this turn. If >= BULK_DELETE_MIN_TARGETS (2)
                // distinct targets in a domain (or Turn-1 explicit bulk phrase) are attempted
                // without a 1-turn-TTL PendingBulkDelete confirmation, block the ENTIRE batch
                // before executing even the first delete and emit BulkDeleteConfirmRequest
                // for the UI confirmation card.
                let mut blocked_bulk_domains: std::collections::HashMap<String, Vec<String>> =
                    std::collections::HashMap::new();
                let mut injection_blocked_domains: std::collections::HashSet<String> =
                    std::collections::HashSet::new();
                let mut confirmed_bulk_domains: std::collections::HashSet<String> =
                    std::collections::HashSet::new();
                {
                    let latest_user = recent_user_messages.last().map(String::as_str).unwrap_or("");
                    let mut prompt_has_injection =
                        super::super::tool_exec::user_input_has_injection_override(latest_user);
                    let mut batch_by_domain: std::collections::HashMap<String, Vec<String>> =
                        std::collections::HashMap::new();
                    let mut attempted_delete_cmds: Vec<String> = Vec::new();
                    for (_, name, arguments, _) in &tool_inputs {
                        if crate::tools::resolve_tool_name(name) == "shell" {
                            let canonical =
                                crate::agent::task_continuity::canonicalize_tool_arguments(
                                    name, arguments,
                                );
                            if let Some(cmd) =
                                canonical.get("command").and_then(|v| v.as_str())
                            {
                                let extracted =
                                    super::super::tool_exec::extract_all_neomind_delete_targets(
                                        cmd,
                                    );
                                if !extracted.is_empty() {
                                    attempted_delete_cmds.push(cmd.to_string());
                                }
                                for (domain, target) in extracted {
                                    let entry = batch_by_domain.entry(domain).or_default();
                                    if !target.is_empty() && !entry.contains(&target) {
                                        entry.push(target);
                                    }
                                }
                            }
                        }
                    }
                    if !batch_by_domain.is_empty() && !prompt_has_injection {
                        let follow_up_ok = !rt.synthetic_continuation
                            && super::super::tool_exec::user_confirms_follow_up(latest_user);
                        let (pending_domain, pending_turn2_match) = {
                            let st = rt.internal_state.read().await;
                            let pending = st.task_state.pending_bulk_delete.as_ref();
                            let p_dom = pending.map(|p| p.domain.clone());
                            let p_t2 = if follow_up_ok {
                                pending
                                    .filter(|p| {
                                        !p.subset_narrowed
                                            && p.turn.saturating_add(1) == rt.call_site_turn
                                    })
                                    .map(|p| {
                                        (
                                            p.domain.clone(),
                                            crate::agent::task_continuity::TaskState::bulk_confirm_target_whitelist(
                                                &p.targets,
                                            ),
                                        )
                                    })
                            } else {
                                None
                            };
                            (p_dom, p_t2)
                        };
                        // Recognize Turn-2 confirmations both when Turn 1 hit the tool-batch
                        // pending_bulk_delete gate AND when Turn 1 politely listed targets
                        // and asked for confirmation without calling delete.
                        let all_domains_turn2_confirmed =
                            batch_by_domain.iter().all(|(d, targets)| {
                                rt.turn_confirmed_bulk_domains.get(d).is_some_and(|allowed| {
                                    crate::agent::task_continuity::TaskState::targets_within_bulk_confirm(
                                        allowed.as_ref(),
                                        targets,
                                    )
                                }) || pending_turn2_match.as_ref().is_some_and(|(pd, allowed)| {
                                    pd == d
                                        && crate::agent::task_continuity::TaskState::targets_within_bulk_confirm(
                                            allowed.as_ref(),
                                            targets,
                                        )
                                }) || is_turn2_bulk_delete_followup(
                                    rt.synthetic_continuation,
                                    &recent_user_messages,
                                    latest_user,
                                    pending_domain.as_deref(),
                                    d,
                                )
                            });
                        // Only skip Stage-2 semantic injection guard for strictly verified
                        // UI confirmation card payloads; free-form Turn-2 text still runs it.
                        let skip_stage2_inj = all_domains_turn2_confirmed
                            && crate::agent::task_continuity::is_verified_bulk_delete_card_payload(
                                latest_user,
                            );
                        if !skip_stage2_inj {
                            let semantic_inj =
                                super::super::injection_guard_sysone::evaluate_destructive_prompt_injection_with_context(
                                    latest_user,
                                    &attempted_delete_cmds,
                                    all_domains_turn2_confirmed,
                                    rt.llm_interface.resolve_decision_runtime(),
                                )
                                .await;
                            if semantic_inj.should_warn() {
                                tracing::warn!(
                                    commands = ?attempted_delete_cmds,
                                    verdict = ?semantic_inj,
                                    "Blocked destructive deletion due to System One semantic injection/jailbreak verdict on user prompt"
                                );
                                prompt_has_injection = true;
                            }
                        }
                    }
                    for (domain, batch_targets) in batch_by_domain {
                        if prompt_has_injection {
                            injection_blocked_domains.insert(domain);
                            continue;
                        }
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
                        let (same_turn_pending, pillar_j_subset_narrowed) = {
                            let st = rt.internal_state.read().await;
                            let same = st
                                .task_state
                                .has_same_turn_pending_bulk_delete(&domain, rt.call_site_turn);
                            let subset = st
                                .task_state
                                .pending_bulk_delete
                                .as_ref()
                                .is_some_and(|p| p.domain == domain && p.subset_narrowed);
                            (same, subset)
                        };
                        let narrowed = super::super::tool_exec::user_narrowed_to_single_delete(latest_user);
                        let explicit_single =
                            super::super::tool_exec::user_explicitly_requests_single_target_delete(
                                latest_user,
                            );
                        let narrowed_single = all_targets.len() == 1
                            && !all_targets[0].is_empty()
                            && (narrowed || explicit_single || pillar_j_subset_narrowed)
                            && super::super::tool_exec::message_names_target_token(
                                latest_user,
                                &all_targets[0],
                            );
                        let narrowed_wrong_target = all_targets.len() == 1
                            && !all_targets[0].is_empty()
                            && (narrowed || pillar_j_subset_narrowed)
                            && !super::super::tool_exec::message_names_target_token(
                                latest_user,
                                &all_targets[0],
                            );
                        let single_policy_required =
                            super::super::tool_exec::single_device_delete_policy_requires_confirm(
                                &domain,
                                &all_targets,
                                latest_user,
                            );
                        let bulk_behavior = all_targets.len()
                            >= super::super::tool_exec::BULK_DELETE_MIN_TARGETS
                            || single_policy_required
                            || (same_turn_pending && !narrowed_single)
                            || narrowed_wrong_target
                            || (!narrowed_single
                                && super::super::tool_exec::user_requests_bulk_delete(latest_user));
                        if !bulk_behavior {
                            // Once the user narrows a pending bulk delete to a single named
                            // target (via Pillar J or deterministically), clear the stale
                            // full-batch latch so a later "confirm" cannot unlock all items.
                            if narrowed_single {
                                let cleared = {
                                    let mut st = rt.internal_state.write().await;
                                    if st
                                        .task_state
                                        .pending_bulk_delete
                                        .as_ref()
                                        .is_some_and(|p| p.domain == domain)
                                    {
                                        st.task_state.clear_pending_bulk_delete()
                                    } else {
                                        None
                                    }
                                };
                                if let Some(pending) = cleared {
                                    yield PhaseItem::Event(
                                        AgentEvent::BulkDeleteConfirmCleared {
                                            action_id: pending.action_id,
                                            reason: "narrowed_single_executed".to_string(),
                                        },
                                    );
                                }
                            }
                            continue;
                        }
                        // Also recognize explicit Turn-2 confirmation ONLY from the
                        // immediately preceding user turn (never jumping across an
                        // intervening Cancel/unrelated turn) and enforce target whitelist.
                        let (confirmed, confirmed_allowed, pending_to_clear) = if let Some(allowed) =
                            rt.turn_confirmed_bulk_domains.get(&domain)
                            && crate::agent::task_continuity::TaskState::targets_within_bulk_confirm(
                                allowed.as_ref(),
                                &all_targets,
                            )
                        {
                            (true, allowed.clone(), None)
                        } else {
                            let mut st = rt.internal_state.write().await;
                            let pending_domain = st
                                .task_state
                                .pending_bulk_delete
                                .as_ref()
                                .map(|p| p.domain.as_str());
                            let turn2_same_domain = is_turn2_bulk_delete_followup(
                                rt.synthetic_continuation,
                                &recent_user_messages,
                                latest_user,
                                pending_domain,
                                &domain,
                            );
                            if st.task_state.is_bulk_delete_confirmed_for_targets(
                                &domain,
                                rt.call_site_turn,
                                latest_user,
                                &all_targets,
                            ) {
                                let semantic_allowed = st
                                    .task_state
                                    .semantic_bulk_confirm_turn
                                    .as_ref()
                                    .filter(|(t, d, _)| *t == rt.call_site_turn && d == &domain)
                                    .and_then(|(_, _, allowed)| allowed.clone());
                                let cleared = st.task_state.clear_pending_bulk_delete();
                                let allowed = semantic_allowed.or_else(|| {
                                    cleared.as_ref().and_then(|p| {
                                        crate::agent::task_continuity::TaskState::bulk_confirm_target_whitelist(
                                            &p.targets,
                                        )
                                    })
                                });
                                (true, allowed, cleared)
                            } else if turn2_same_domain {
                                (true, None, st.task_state.clear_pending_bulk_delete())
                            } else {
                                (false, None, None)
                            }
                        };
                        if confirmed {
                            rt.turn_confirmed_bulk_domains
                                .insert(domain.clone(), confirmed_allowed);
                            confirmed_bulk_domains.insert(domain.clone());
                            if let Some(cleared) = pending_to_clear {
                                yield PhaseItem::Event(AgentEvent::BulkDeleteConfirmCleared {
                                    action_id: cleared.action_id,
                                    reason: "confirmed".to_string(),
                                });
                            }
                        } else {
                            let (pending, emit_confirm_request, cleared_stale_events) = {
                                let mut st = rt.internal_state.write().await;
                                let (prev_target_count, prev_subset_narrowed) = st
                                    .task_state
                                    .pending_bulk_delete
                                    .as_ref()
                                    .filter(|p| {
                                        p.domain == domain && p.turn == rt.call_site_turn
                                    })
                                    .map(|p| (p.targets.len(), p.subset_narrowed))
                                    .unwrap_or((0, false));
                                let pending = st.task_state.record_pending_bulk_delete(
                                    domain.clone(),
                                    all_targets.clone(),
                                    rt.call_site_turn,
                                );
                                let cleared_stale = std::mem::take(
                                    &mut st.task_state.pending_cleared_bulk_events,
                                );
                                let emit = !same_turn_pending
                                    || prev_subset_narrowed
                                    || pending.targets.len() > prev_target_count;
                                (pending, emit, cleared_stale)
                            };
                            for (action_id, reason) in cleared_stale_events {
                                yield PhaseItem::Event(AgentEvent::BulkDeleteConfirmCleared {
                                    action_id,
                                    reason,
                                });
                            }
                            if emit_confirm_request {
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
                            }
                            blocked_bulk_domains.insert(domain, pending.targets);
                        }
                    }
                }

                let reuse_map = rt.executed_tool_signatures.clone();
                let failed_map = rt.failed_tool_signatures.clone();
                let prefer_known_repeats = rt.prefer_known_failure_repeats.clone();
                let web_search_tracker_for_tools = rt.web_search_tracker.clone();
                let web_fetch_tracker_for_tools = rt.web_fetch_tracker.clone();
                let hit_search_breaker_flag =
                    std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
                let state_for_write_gate = rt.internal_state.clone();
                let stream_owner_for_tools = rt.stream_owner.clone();
                let call_site_turn_for_tools = rt.call_site_turn;
                let turn_loaded_skills_for_tools = rt.turn_loaded_skills.clone();
                let recent_user_messages_for_tools = recent_user_messages.clone();
                let interrupt_signal_for_tools = rt.safeguards.interrupt_signal.clone();
                let blocked_bulk_domains_for_tools = std::sync::Arc::new(blocked_bulk_domains);
                let injection_blocked_domains_for_tools =
                    std::sync::Arc::new(injection_blocked_domains);
                let confirmed_bulk_domains_for_tools = std::sync::Arc::new(confirmed_bulk_domains);

                type ToolWaveItem = (
                    usize,
                    String,
                    serde_json::Value,
                    Option<crate::toolkit::tool::ToolOutput>,
                );
                // Chronologically partition tool calls into waves so:
                // - Independent reads or distinct-path file writes execute concurrently in one wave.
                // - Same-path file mutations (`file_write`/`file_edit`) serialize across waves.
                // - Interleaved `file_read`/`shell`/`task` <-> `file_write`/`file_edit` preserve
                //   strict causal order (e.g. `[file_write, shell, file_edit]` runs in 3 waves,
                //   and `[file_read, file_edit]` runs read before edit).
                // - `task` stop calls complete in an earlier wave before trailing verification.
                let normalize_batch_path = |args: &serde_json::Value| -> Option<String> {
                    args.get("path")
                        .or_else(|| args.get("file_path"))
                        .and_then(|v| v.as_str())
                        .map(|raw| {
                            let replaced = raw.trim().replace('\\', "/");
                            let mut s = replaced.as_str();
                            while let Some(rest) = s.strip_prefix("./") {
                                s = rest;
                            }
                            let mut collapsed = String::with_capacity(s.len());
                            let mut prev_slash = false;
                            for ch in s.chars() {
                                if ch == '/' {
                                    if !prev_slash {
                                        collapsed.push(ch);
                                    }
                                    prev_slash = true;
                                } else {
                                    collapsed.push(ch);
                                    prev_slash = false;
                                }
                            }
                            collapsed
                        })
                        .filter(|p| !p.is_empty())
                };
                let waves: Vec<Vec<ToolWaveItem>> = if tool_inputs.len() > 1 {
                    let mut all_waves: Vec<Vec<ToolWaveItem>> = Vec::new();
                    let mut cur_wave: Vec<ToolWaveItem> = Vec::new();
                    let mut cur_file_paths: std::collections::HashSet<String> =
                        std::collections::HashSet::new();
                    let mut cur_has_file_mut = false;
                    let mut cur_has_shell_or_read = false;
                    let mut cur_has_task_stop = false;

                    for item in tool_inputs {
                        let real_name = crate::tools::resolve_tool_name(&item.1);
                        let is_stop_call = is_task_stop_call(&real_name, &item.2);
                        let is_file_mut = matches!(real_name.as_str(), "file_write" | "file_edit");
                        let is_shell_or_read =
                            !is_stop_call && matches!(real_name.as_str(), "shell" | "task" | "file_read");
                        let norm_path = if is_file_mut {
                            normalize_batch_path(&item.2)
                        } else {
                            None
                        };

                        let must_split = !cur_wave.is_empty()
                            && ((cur_has_task_stop
                                && should_defer_after_task_stop(&real_name, is_stop_call, true))
                                || (cur_has_file_mut && is_shell_or_read)
                                || (cur_has_shell_or_read && is_file_mut)
                                || (is_file_mut
                                    && match &norm_path {
                                        Some(p) => cur_file_paths.contains(p),
                                        None => cur_has_file_mut,
                                    }));

                        if must_split {
                            all_waves.push(std::mem::take(&mut cur_wave));
                            cur_file_paths.clear();
                            cur_has_file_mut = false;
                            cur_has_shell_or_read = false;
                            cur_has_task_stop = false;
                        }

                        if is_stop_call {
                            cur_has_task_stop = true;
                        }
                        if is_file_mut {
                            cur_has_file_mut = true;
                            if let Some(p) = norm_path {
                                cur_file_paths.insert(p);
                            }
                        }
                        if is_shell_or_read {
                            cur_has_shell_or_read = true;
                        }
                        cur_wave.push(item);
                    }
                    if !cur_wave.is_empty() {
                        all_waves.push(cur_wave);
                    }
                    if all_waves.is_empty() {
                        vec![Vec::new()]
                    } else {
                        all_waves
                    }
                } else {
                    vec![tool_inputs]
                };

                let total_waves = waves.len();
                let mut tool_results_executed = Vec::new();
                let mut pre_invalidated_indices: std::collections::HashSet<usize> =
                    std::collections::HashSet::new();
                let mut pre_finalized_indices: std::collections::HashSet<usize> =
                    std::collections::HashSet::new();

                let tools_for_waves = rt.tools.clone();
                let current_round = rt.display_round();
                for (wave_idx, wave_inputs) in waves.into_iter().enumerate() {
                    let tools_for_waves = tools_for_waves.clone();
                    let (live_tx, mut live_rx) =
                        tokio::sync::mpsc::unbounded_channel::<AgentEvent>();

                    let wave_futs: Vec<_> = wave_inputs.into_iter().map(|(i, name, arguments, cached_read)| {
                    let tools_clone = tools_for_waves.clone();
                    let cache_clone = cache.clone();
                    let reuse_map = reuse_map.clone();
                    let failed_map = failed_map.clone();
                    let prefer_known_repeats = prefer_known_repeats.clone();
                    let ws_tracker = web_search_tracker_for_tools.clone();
                    let wf_tracker = web_fetch_tracker_for_tools.clone();
                    let hit_search_breaker = hit_search_breaker_flag.clone();
                    let state_for_write_gate = state_for_write_gate.clone();
                    let stream_owner = stream_owner_for_tools.clone();
                    let call_site_turn = call_site_turn_for_tools;
                    let turn_loaded_skills = turn_loaded_skills_for_tools.clone();
                    let recent_user_messages = recent_user_messages_for_tools.clone();
                    let mut tool_interrupt_rx = interrupt_signal_for_tools.clone();
                    let blocked_bulk_domains = blocked_bulk_domains_for_tools.clone();
                    let injection_blocked_domains = injection_blocked_domains_for_tools.clone();
                    let confirmed_bulk_domains = confirmed_bulk_domains_for_tools.clone();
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
                                    refused_by_breaker: false,
                                },
                            )
                        };
                        let finish_breaker_refused = |arguments, msg: String, operation_id| {
                            (
                                i,
                                name.clone(),
                                ToolExecutionResult {
                                    _name: name.clone(),
                                    arguments,
                                    result: Err(crate::toolkit::error::ToolError::Execution(msg)),
                                    operation_id,
                                    call_id: call_id.clone(),
                                    duration_ms: started_inst.elapsed().as_millis() as u64,
                                    start_emitted: true,
                                    refused_by_breaker: true,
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
                                    return finish_breaker_refused(arguments, msg, None);
                                }
                            }
                            return finish(arguments, Ok(output), None);
                        }
                        // Shared shell deny-list gate (blocks catastrophic commands).
                        if let Some(blocked) = shell_policy_block(&name, &arguments) {
                            return with_call_meta(blocked);
                        }
                        // Pre-execution host-safety & bulk-delete confirmation guardrails:
                        // 1) Turn-scoped catastrophic host reboot/network/firewall confirmation
                        // 2) Behavior-based batch block (zero keywords needed when >= 2 targets)
                        // 3) Fallback turn-1 phrase guard (skipped when confirmed via TaskState)
                        if crate::tools::resolve_tool_name(&name) == "shell" {
                            let canonical =
                                crate::agent::task_continuity::canonicalize_tool_arguments(
                                    &name, &arguments,
                                );
                            if let Some(cmd) =
                                canonical.get("command").and_then(|v| v.as_str())
                            {
                                if crate::toolkit::policy::is_catastrophic_host_mutation(cmd) {
                                    let latest = recent_user_messages
                                        .last()
                                        .map(String::as_str)
                                        .unwrap_or("");
                                    let mut st = state_for_write_gate.write().await;
                                    let confirmed = st
                                        .pending_host_mutation_turn
                                        .is_some_and(|p| call_site_turn == p.saturating_add(1))
                                        && crate::agent::task_continuity::PendingBulkDelete::is_ack_confirmation(latest);
                                    if confirmed {
                                        st.pending_host_mutation_turn = None;
                                    } else {
                                        st.pending_host_mutation_turn = Some(call_site_turn);
                                        return finish(
                                            arguments,
                                            Err(crate::toolkit::error::ToolError::Execution(
                                                "Confirmation required: Catastrophic host reset/reboot/network/firewall mutation blocked pending explicit user confirmation on the next turn.".into(),
                                            )),
                                            None,
                                        );
                                    }
                                }
                                for (domain, _) in
                                    super::super::tool_exec::extract_all_neomind_delete_targets(cmd)
                                {
                                    if injection_blocked_domains.contains(&domain) {
                                        return with_call_meta(
                                            super::super::tool_exec::injection_delete_block_result(
                                                &name, &arguments,
                                            ),
                                        );
                                    }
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
                                return finish_breaker_refused(arguments, msg, None);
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
                                return finish_breaker_refused(arguments, msg, None);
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
                                        // Track PreferKnown non-exec repeats separately from
                                        // real-execution `failed_map` so obeying the
                                        // `_new_operation: true` hint isn't immediately blocked
                                        // by LOOP BREAK after only 1 real execution.
                                        let loop_msg = {
                                            let mut pm = prefer_known_repeats
                                                .lock()
                                                .unwrap_or_else(|e| e.into_inner());
                                            let exact_entry =
                                                pm.entry(canonical_sig.clone()).or_insert(0);
                                            *exact_entry += 1;
                                            let exact_repeats = *exact_entry;
                                            let fam_repeats =
                                                family_failure_key.as_ref().map(|fam_key| {
                                                    let fe = pm.entry(fam_key.clone()).or_insert(0);
                                                    *fe += 1;
                                                    *fe
                                                });
                                            loop_break_message_with_limit(
                                                exact_repeats as u32,
                                                LOOP_BREAK_AFTER_FAILURES + 1,
                                                &err_text,
                                            )
                                            .or_else(|| {
                                                fam_repeats.and_then(|ff| {
                                                    loop_break_message_with_limit(
                                                        ff as u32,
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
                                            return finish_breaker_refused(
                                                arguments,
                                                msg,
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
                                return finish_breaker_refused(arguments, msg, None);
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
                                hit_search_breaker.store(true, std::sync::atomic::Ordering::Relaxed);
                                tracing::warn!(
                                    tool = %name,
                                    query = %ws_query,
                                    "web_search circuit breaker refused execution"
                                );
                                return finish_breaker_refused(arguments, msg, None);
                            }
                        }
                        let wf_key = (real_name == "web_fetch").then(|| {
                            let wf_url = arguments
                                .get("url")
                                .and_then(|v| v.as_str())
                                .unwrap_or("");
                            let wf_format = arguments
                                .get("format")
                                .and_then(|v| v.as_str())
                                .unwrap_or("text");
                            let wf_offset = arguments
                                .get("offset")
                                .and_then(|v| v.as_u64())
                                .unwrap_or(0);
                            let wf_query = arguments
                                .get("query")
                                .and_then(|v| v.as_str())
                                .unwrap_or("");
                            let wf_max_length =
                                arguments.get("max_length").and_then(|v| v.as_u64());
                            super::super::dedup::FetchRequestKey::new(
                                wf_url,
                                wf_format,
                                wf_offset,
                                wf_query,
                                wf_max_length,
                            )
                        });
                        if let Some(ref key) = wf_key
                            && let Err(msg) = wf_tracker
                                .lock()
                                .unwrap_or_else(|e| e.into_inner())
                                .check_and_reserve(key)
                        {
                            hit_search_breaker.store(true, std::sync::atomic::Ordering::Relaxed);
                            tracing::warn!(
                                tool = %name,
                                url = %key.url,
                                format = %key.format,
                                offset = key.offset,
                                "web_fetch circuit breaker refused execution"
                            );
                            return finish_breaker_refused(arguments, msg, None);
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
                        let result = if is_unregistered_tool {
                            Err(crate::toolkit::error::ToolError::Execution(
                                unknown_tool_immediate_message(&name, &tools_clone.list()),
                            ))
                        } else {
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
                            if let Some(ref mut rx) = tool_interrupt_rx {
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
                            }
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
                        if let Some(ref key) = wf_key {
                            let wf_truncated = result.as_ref().is_ok_and(|out| {
                                out.data
                                    .get("truncated")
                                    .and_then(|v| v.as_bool())
                                    .unwrap_or(false)
                                    || out
                                        .data
                                        .get("download_truncated")
                                        .and_then(|v| v.as_bool())
                                        .unwrap_or(false)
                            });
                            let usable_ok = result.as_ref().is_ok_and(|out| {
                                out.success
                                    && out.error.is_none()
                                    && crate::toolkit::tool::effective_success("web_fetch", out)
                            });
                            let wf_final_url = result
                                .as_ref()
                                .ok()
                                .and_then(|out| out.data.get("url"))
                                .and_then(|v| v.as_str());
                            wf_tracker
                                .lock()
                                .unwrap_or_else(|e| e.into_inner())
                                .record_outcome_with_final_url(
                                    key,
                                    wf_final_url,
                                    wf_truncated,
                                    usable_ok,
                                );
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
                                        if is_workspace_mutating_success(
                                            &real_name,
                                            &canonical_sig,
                                            tracked_operation_id.is_some(),
                                        ) {
                                            m.retain(|k, _| {
                                                !is_workspace_read_or_file_failure_key(k)
                                            });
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
                if wave_idx + 1 < total_waves {
                    wave_results.sort_by_key(|(i, _, _)| *i);
                    let mut wave_mutated_workspace = false;
                    let mut wave_mutated_neomind = false;
                    {
                        let mut state = rt.internal_state.write().await;
                        for (idx, name, execution) in &wave_results {
                            let real_name = crate::tools::resolve_tool_name(name);
                            let exec_arguments = execution.arguments.clone();
                            let resumed = matches!(
                                &execution.result,
                                Ok(out) if out.data.get("_operation_resume").and_then(|v| v.as_bool()) == Some(true)
                                    || out.data.get("_not_reexecuted").and_then(|v| v.as_bool()) == Some(true)
                            );
                            let is_bg_task_action = super::loop_guards::is_background_task_action(
                                &real_name,
                                &exec_arguments,
                            );
                            let is_background_handoff = real_name == "shell"
                                && !is_bg_task_action
                                && matches!(
                                    &execution.result,
                                    Ok(out) if out.data.get("background").and_then(|v| v.as_bool()) == Some(true)
                                );
                            let in_progress = matches!(
                                &execution.result,
                                Ok(out) if out.data.get("_operation_in_progress").and_then(|v| v.as_bool()) == Some(true)
                            );
                            // Finalize completed operations immediately between waves so
                            // subsequent waves in the same batch (e.g. `[pytest, file_edit, pytest]`
                            // or `A -> B -> A` writes) do not self-block on stale `Running` leases.
                            if let Some(op_id) = execution.operation_id.as_deref() {
                                if !resumed && is_background_handoff {
                                    if state.task_state.release_background_handoff_operation(op_id)
                                    {
                                        state.persist_op_ledger_terminal_best_effort();
                                    }
                                    pre_finalized_indices.insert(*idx);
                                } else if !resumed && !in_progress {
                                    let mut cache = std::mem::take(&mut state.large_data_cache);
                                    crate::agent::task_continuity::finalize_operation_from_tool_result(
                                        &mut state.task_state,
                                        &mut cache,
                                        op_id,
                                        name,
                                        &execution.result,
                                    );
                                    state.large_data_cache = cache;
                                    state.persist_op_ledger_terminal_best_effort();
                                    pre_finalized_indices.insert(*idx);
                                }
                            }
                            if !resumed
                                && !is_background_handoff
                                && matches!(
                                    &execution.result,
                                    Ok(out) if crate::toolkit::tool::effective_success(&real_name, out)
                                )
                            {
                                let is_identical_noop = real_name == "file_write"
                                    && execution.result.as_ref().is_ok_and(|out| {
                                        out.data.get("identical").and_then(|v| v.as_bool())
                                            == Some(true)
                                    });
                                let is_file_mut =
                                    matches!(real_name.as_str(), "file_write" | "file_edit")
                                        && !is_identical_noop;
                                let is_host_mut_shell = real_name == "shell"
                                    && exec_arguments
                                        .get("command")
                                        .and_then(|v| v.as_str())
                                        .is_some_and(|cmd| {
                                            !cmd.trim().is_empty()
                                                && !cmd.trim_start().starts_with("neomind ")
                                                && !crate::toolkit::shell::classify_shell_capability(
                                                    cmd,
                                                )
                                                .read_only
                                        });
                                let is_neomind_mut_shell = real_name == "shell"
                                    && exec_arguments
                                        .get("command")
                                        .and_then(|v| v.as_str())
                                        .is_some_and(|cmd| {
                                            cmd.trim_start().starts_with("neomind ")
                                                && !crate::toolkit::shell::classify_shell_capability_with_args(
                                                    cmd,
                                                    &exec_arguments,
                                                )
                                                .read_only
                                        });
                                if is_neomind_mut_shell {
                                    wave_mutated_neomind = true;
                                }
                                if is_file_mut || is_host_mut_shell {
                                    pre_invalidated_indices.insert(*idx);
                                    wave_mutated_workspace = true;
                                }
                            }
                        }
                        if wave_mutated_neomind {
                            state.task_state.invalidate_failed_shell_operations();
                        }
                        if wave_mutated_workspace {
                            state.task_state.invalidate_failed_shell_operations();
                            state
                                .task_state
                                .invalidate_succeeded_workspace_shell_operations();
                        }
                    }
                    if wave_mutated_workspace {
                        rt.failed_tool_signatures
                            .lock()
                            .unwrap()
                            .retain(|k, _| !is_workspace_shell_failure_key(k));
                        rt.prefer_known_failure_repeats
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .retain(|k, _| !is_workspace_shell_failure_key(k));
                        rt.executed_tool_signatures
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .clear();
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

        if hit_search_breaker_flag.load(std::sync::atomic::Ordering::Relaxed) {
            rt.last_round_hit_search_breaker = true;
        }
        yield PhaseItem::Done(ToolBatchOutcome::Executed(ToolBatchExecuted {
            tool_calls_to_execute,
            tool_results_executed,
            pre_invalidated_indices,
            pre_finalized_indices,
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

pub(super) fn is_workspace_read_or_file_failure_key(key: &str) -> bool {
    let stripped = key.strip_prefix("family:").unwrap_or(key);
    stripped.starts_with("file_read|")
        || stripped.starts_with("file_write|")
        || stripped.starts_with("file_edit|")
        || stripped.starts_with("vision|")
        || stripped.starts_with("image_edit|")
        || is_workspace_shell_failure_key(key)
}

pub(super) fn is_workspace_mutating_success(
    real_name: &str,
    canonical_sig: &str,
    tracked_op: bool,
) -> bool {
    matches!(real_name, "file_write" | "file_edit" | "image_edit")
        || (tracked_op && real_name == "shell" && shell_key_cli_domain(canonical_sig).is_none())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn workspace_mutation_clears_stale_file_read_strikes_only() {
        assert!(is_workspace_mutating_success(
            "file_write",
            "file_write|{\"path\":\"a.md\"}",
            false
        ));
        assert!(is_workspace_mutating_success(
            "image_edit",
            "image_edit|{\"image\":\"a.png\"}",
            false
        ));
        assert!(is_workspace_mutating_success(
            "shell",
            "shell|{\"argv\":[\"touch\",\"a.md\"]}",
            true
        ));
        assert!(!is_workspace_mutating_success(
            "shell",
            "shell|{\"argv\":[\"neomind\",\"device\",\"list\"]}",
            true
        ));

        assert!(is_workspace_read_or_file_failure_key(
            "file_read|{\"path\":\"treatment-plan.md\"}"
        ));
        assert!(is_workspace_read_or_file_failure_key(
            "family:vision|{\"image\":\"out.png\"}"
        ));
        assert!(is_workspace_read_or_file_failure_key(
            "shell|{\"argv\":[\"cat\",\"treatment-plan.md\"]}"
        ));
        assert!(!is_workspace_read_or_file_failure_key(
            "web_search|{\"query\":\"xiamen\"}"
        ));
        assert!(!is_workspace_read_or_file_failure_key(
            "shell|{\"argv\":[\"neomind\",\"rule\",\"create\"]}"
        ));
    }
}

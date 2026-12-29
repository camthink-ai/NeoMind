/// Build a shell-shaped mutation fingerprint from structured `device_command`
/// args so turn-end delivery notes treat it like `neomind device control …`.
pub(super) fn synthesize_device_control_mutation(args: &serde_json::Value) -> Option<String> {
    let device = args
        .get("device")
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())?;
    let command = args
        .get("command")
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())?;
    Some(format!("neomind device control {device} {command}"))
}

pub(super) fn is_bulk_shell_list_command(cmd: &str) -> bool {
    let actions = crate::toolkit::shell::parse::parse_all_neomind_actions(cmd);
    !actions.is_empty()
        && actions.iter().all(|a| {
            matches!(
                (a.subcmd.as_str(), a.subcmd_l2.as_deref()),
                (
                    "list" | "virtual-metrics" | "data-sources" | "plan-preview",
                    _
                ) | ("types", None | Some("list"))
            )
        })
}

pub(super) fn scan_device_image_urls_in_text(text: &str, out: &mut Vec<String>) {
    let mut idx = 0usize;
    while let Some(rel) = text[idx..].find("/api/images/") {
        let start = idx + rel;
        let tail = &text[start..];
        let end = tail
            .find(|c: char| {
                c.is_whitespace() || matches!(c, '"' | '\'' | '\\' | ',' | ')' | ']' | '}' | '`')
            })
            .unwrap_or(tail.len());
        let cand = &tail[..end];
        if let Some(valid) = crate::agent::session_album::durable_image_path(cand)
            && valid
                .strip_prefix("/api/images/")
                .is_some_and(|rest| rest.split('/').count() == 3)
        {
            out.push(valid.to_string());
        }
        idx = start + end.max(1);
    }
}

pub(super) fn collect_device_image_urls_from_json(v: &serde_json::Value, out: &mut Vec<String>) {
    match v {
        serde_json::Value::String(s) => scan_device_image_urls_in_text(s, out),
        serde_json::Value::Array(arr) => {
            for item in arr {
                collect_device_image_urls_from_json(item, out);
            }
        }
        serde_json::Value::Object(map) => {
            if map.get("success").and_then(|v| v.as_bool()) == Some(false)
                || map
                    .get("exit_code")
                    .and_then(|v| v.as_i64())
                    .is_some_and(|c| c != 0)
            {
                return;
            }
            for (k, val) in map {
                if matches!(
                    k.as_str(),
                    "stderr"
                        | "error"
                        | "suggestion"
                        | "usage_hint"
                        | "_note"
                        | "command"
                        | "description"
                        | "note"
                        | "domain_index"
                        | "working_dir"
                ) {
                    continue;
                }
                if k == "stdout"
                    && let Some(s) = val.as_str()
                {
                    if let Ok(inner) = serde_json::from_str::<serde_json::Value>(s) {
                        collect_device_image_urls_from_json(&inner, out);
                        continue;
                    }
                    if s.contains("\n--- ; ---\n") || s.contains("\n--- && ---\n") {
                        for seg in s
                            .split("\n--- ; ---\n")
                            .flat_map(|p| p.split("\n--- && ---\n"))
                        {
                            let seg_t = seg.trim();
                            if let Ok(inner) = serde_json::from_str::<serde_json::Value>(seg_t) {
                                collect_device_image_urls_from_json(&inner, out);
                            } else if !crate::agent::session_album::looks_like_failed_json_fragment(
                                seg_t,
                            ) {
                                scan_device_image_urls_in_text(seg_t, out);
                            }
                        }
                        continue;
                    }
                    if crate::agent::session_album::looks_like_failed_json_fragment(s) {
                        continue;
                    }
                }
                collect_device_image_urls_from_json(val, out);
            }
        }
        _ => {}
    }
}

pub(super) fn extract_last_device_image_url(data: &serde_json::Value) -> Option<String> {
    let mut found = Vec::new();
    collect_device_image_urls_from_json(data, &mut found);
    found.pop()
}

/// Fingerprint of one round's tool results as an ORDER-INDEPENDENT SET:
/// pairs are sorted before hashing, and the loop breaker compares each
/// round's set against a small ring of recent rounds. Rationale
/// (production traces 2026-11-02, T4/1.2.5): a looping small model does
/// not replay one byte-identical sequence — it re-cycles COMBINATIONS of
/// the same read-only calls (R5 {list,info,types} → R6 {info,list} →
/// R7 {list,skill,info}…), so an ordered-sequence hash never repeats and
/// the old breaker never fired. A set hash matched against a ring catches
/// the cycle; identical calls with a CHANGED result still hash differently
/// and count as progress (verification/polling).
pub(super) fn tool_round_fingerprint(results: &[(String, String)]) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut sorted: Vec<&(String, String)> = results.iter().collect();
    sorted.sort();
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    for (name, result) in sorted {
        name.hash(&mut hasher);
        result.hash(&mut hasher);
    }
    hasher.finish()
}

/// How many recent round set-fingerprints the breaker remembers. Looping
/// models cycle through a handful of combinations (observed ~4), so a ring
/// of 6 covers the cycle without matching one-off re-verifications minutes
/// apart (the ring only holds the LAST 6 rounds).
pub(super) const LOOP_FINGERPRINT_RING: usize = 6;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum LoopDecision {
    Allow,
    HaltRepeated(usize),
    HaltThrash,
    InquireUnknown(String),
}

/// Detect clap CLI usage/flag-syntax errors (exit_code 2 or clap usage stderr)
/// so retrying corrected CLI flags does not increment `HaltNoProgress` (`P2-2`).
pub(super) fn is_clap_usage_error_result(body: &str) -> bool {
    let has_exit_2 = body.contains("\"exit_code\":2") || body.contains("\"exit_code\": 2");
    let has_usage_marker = body.contains("Usage:")
        || body.contains("unexpected argument")
        || body.contains("unrecognized subcommand")
        || body.contains("required arguments were not provided")
        || body.contains("For more information, try '--help'");
    has_exit_2 && has_usage_marker
}

/// Unified loop & thrash circuit breaker:
/// 1) Tracks an order-independent ring of recent round result fingerprints
///    (catching cycling read-only combinations as well as byte-identical repeats).
/// 2) Tracks consecutive and unverified failure streaks across script/tool retries
///    and resets on verified non-error progress.
pub(super) const THRASH_CONSECUTIVE_FAILED_LIMIT: usize = 5;
pub(super) const THRASH_UNVERIFIED_FAILURE_LIMIT: usize = 6;
/// Consecutive rounds where EVERY tool call was refused pre-execution by a
/// harness circuit breaker (zero real tool executions). Allowing 1 refusal-only
/// round gives hybrid tasks a full round to pivot to another tool; halting on
/// the 2nd consecutive breaker-only round stops wasted retry loops early.
pub(super) const THRASH_BREAKER_ONLY_ROUNDS_LIMIT: usize = 2;
/// Consecutive full-file `file_write` rounds targeting the exact same path
/// with zero intervening non-`file_write` tool execution (`shell`, `file_read`, etc.).
pub(super) const THRASH_CONSECUTIVE_UNEXECUTED_WRITES_LIMIT: usize = 3;
/// Total full-file `file_write` overwrites to the exact same path in one turn
/// (lowered to 4 when the turn already has unverified failures).
pub(super) const THRASH_SAME_PATH_TOTAL_WRITES_LIMIT: usize = 5;
pub(super) const THRASH_SAME_PATH_FAILED_WRITES_LIMIT: usize = 4;

fn normalize_guard_file_path(path: &str) -> Option<String> {
    let mut trimmed = path.trim();
    while let Some(rest) = trimmed.strip_prefix("./") {
        trimmed = rest;
    }
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_string())
    }
}

#[derive(Default, Debug)]
pub(super) struct LoopGuard {
    ring: std::collections::VecDeque<u64>,
    repeated_set_rounds: usize,
    pub(super) consecutive_failed_rounds: usize,
    pub(super) consecutive_breaker_only_rounds: usize,
    pub(super) unverified_failure_streak: usize,
    pub(super) total_unverified_failures: usize,
    pub(super) last_error_sig: Option<String>,
    pub(super) had_edit_since_last_error: bool,
    pub(super) last_unexecuted_write_path: Option<String>,
    pub(super) consecutive_same_path_writes: usize,
    per_path_file_writes: std::collections::HashMap<String, usize>,
}

impl LoopGuard {
    /// Returns the consecutive count of rounds whose result-set already appeared
    /// within the recent ring with zero new calls. Distinct clap exit-2 usage
    /// errors reset the streak so flag correction can recover.
    pub(super) fn observe_progress(
        &mut self,
        new_calls: usize,
        results: &[(String, String)],
    ) -> usize {
        let fingerprint = tool_round_fingerprint(results);
        let seen_before = new_calls == 0 && self.ring.contains(&fingerprint);
        let all_clap_usage = !results.is_empty()
            && results
                .iter()
                .all(|(_, result)| is_clap_usage_error_result(result));
        if all_clap_usage && !seen_before {
            self.repeated_set_rounds = 0;
            self.ring.push_back(fingerprint);
            if self.ring.len() > LOOP_FINGERPRINT_RING {
                self.ring.pop_front();
            }
            return 0;
        }
        self.repeated_set_rounds = if seen_before {
            self.repeated_set_rounds + 1
        } else {
            0
        };
        self.ring.push_back(fingerprint);
        if self.ring.len() > LOOP_FINGERPRINT_RING {
            self.ring.pop_front();
        }
        self.repeated_set_rounds
    }

    #[cfg(test)]
    pub(super) fn observe_round_failures(
        &mut self,
        round_has_errors: bool,
        round_had_verified_success: bool,
    ) -> bool {
        let round_had_file_edit = !round_has_errors && !round_had_verified_success;
        self.observe_failures(
            round_has_errors,
            round_had_verified_success,
            round_had_file_edit,
            None,
        )
    }

    pub(super) fn observe_failures(
        &mut self,
        round_has_errors: bool,
        round_had_verified_success: bool,
        round_had_file_edit: bool,
        error_sig: Option<&str>,
    ) -> bool {
        if round_had_verified_success && !round_has_errors {
            self.consecutive_failed_rounds = 0;
            self.unverified_failure_streak = 0;
            self.total_unverified_failures = 0;
            self.last_error_sig = None;
            self.had_edit_since_last_error = false;
            return false;
        }
        if round_has_errors && !round_had_verified_success {
            self.consecutive_failed_rounds += 1;
            self.total_unverified_failures += 1;
            let distinct_after_edit = self.had_edit_since_last_error
                && error_sig.is_some_and(|sig| self.last_error_sig.as_deref() != Some(sig));
            if !distinct_after_edit {
                self.unverified_failure_streak += 1;
            }
            if let Some(sig) = error_sig {
                self.last_error_sig = Some(sig.to_string());
            }
            self.had_edit_since_last_error = false;
        } else if !round_has_errors && round_had_file_edit {
            self.consecutive_failed_rounds = 0;
            self.had_edit_since_last_error = true;
        }
        self.consecutive_failed_rounds >= THRASH_CONSECUTIVE_FAILED_LIMIT
            || self.unverified_failure_streak >= THRASH_UNVERIFIED_FAILURE_LIMIT
            || self.total_unverified_failures >= THRASH_UNVERIFIED_FAILURE_LIMIT * 2
    }

    pub(super) fn observe_breaker_only_round(&mut self, all_refused_by_breaker: bool) -> bool {
        if all_refused_by_breaker {
            self.consecutive_breaker_only_rounds += 1;
        } else {
            self.consecutive_breaker_only_rounds = 0;
        }
        self.consecutive_breaker_only_rounds >= THRASH_BREAKER_ONLY_ROUNDS_LIMIT
    }

    pub(super) fn observe_file_writes(
        &mut self,
        round_write_paths: &[String],
        round_had_other_tool: bool,
        round_has_errors: bool,
    ) -> bool {
        let mut unique_paths: Vec<String> = Vec::new();
        for raw in round_write_paths {
            if let Some(norm) = normalize_guard_file_path(raw)
                && !unique_paths.contains(&norm)
            {
                unique_paths.push(norm);
            }
        }
        let mut max_path_writes = 0usize;
        for path in &unique_paths {
            let count = self.per_path_file_writes.entry(path.clone()).or_insert(0);
            *count += 1;
            max_path_writes = max_path_writes.max(*count);
        }
        if !round_has_errors && !round_had_other_tool && unique_paths.len() == 1 {
            let p = &unique_paths[0];
            if self.last_unexecuted_write_path.as_deref() == Some(p.as_str()) {
                self.consecutive_same_path_writes += 1;
            } else {
                self.last_unexecuted_write_path = Some(p.clone());
                self.consecutive_same_path_writes = 1;
            }
        } else if round_had_other_tool || unique_paths.is_empty() {
            self.consecutive_same_path_writes = 0;
            self.last_unexecuted_write_path = None;
        }
        let failed_cap_hit = self.total_unverified_failures > 0
            && max_path_writes >= THRASH_SAME_PATH_FAILED_WRITES_LIMIT;
        self.consecutive_same_path_writes >= THRASH_CONSECUTIVE_UNEXECUTED_WRITES_LIMIT
            || max_path_writes >= THRASH_SAME_PATH_TOTAL_WRITES_LIMIT
            || failed_cap_hit
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn observe_round(
        &mut self,
        new_calls: usize,
        results: &[(String, String)],
        identical_limit: usize,
        round_has_errors: bool,
        round_had_verified_success: bool,
        round_had_file_edit: bool,
        error_sig: Option<&str>,
        write_unknown_op: Option<String>,
        all_refused_by_breaker: bool,
    ) -> (usize, LoopDecision) {
        let identical_rounds = self.observe_progress(new_calls, results);
        let thrash = self.observe_failures(
            round_has_errors,
            round_had_verified_success,
            round_had_file_edit,
            error_sig,
        );
        let breaker_thrash = self.observe_breaker_only_round(all_refused_by_breaker);
        let decision = if let Some(op_id) = write_unknown_op {
            LoopDecision::InquireUnknown(op_id)
        } else if identical_rounds >= identical_limit {
            LoopDecision::HaltRepeated(identical_rounds)
        } else if thrash || breaker_thrash {
            LoopDecision::HaltThrash
        } else {
            LoopDecision::Allow
        };
        (identical_rounds, decision)
    }
}

pub(super) fn all_failed_round_grounding_note() -> &'static str {
    "\n\nGROUNDING: Every tool call in this round FAILED and returned NO results. Fix the arguments or switch to a different approach. If you stop here, report the failure honestly — NEVER fabricate or guess outputs for failed tool calls."
}

/// Loop-break decision (pure, tested): after `LOOP_BREAK_AFTER_FAILURES`
/// failures of the EXACT same tool+arguments within one turn, refuse the
/// next identical call with the last error and a redirect note. Returns the
/// message to refuse with, or None to proceed.
pub(crate) const LOOP_BREAK_AFTER_FAILURES: u32 = 2;

/// Shared circuit-breaker key when a model hallucinates non-existent tool
/// names (e.g. calling rule IDs `gh26-north-dry`, `gh26-south-dry` as tools).
pub(crate) const UNKNOWN_TOOL_FAILURE_KEY: &str = "__unknown_tool__";

/// Higher threshold for distinct payload-churn retries within a single wedge
/// family (e.g. `dashboard add-components` or `transform create|update`) so
/// iterative fixes have breathing room while genuine thrashing still halts.
pub(crate) const FAMILY_LOOP_BREAK_AFTER_FAILURES: u32 = 4;

fn format_registered_tools_list(registered_tools: &[String]) -> String {
    let mut names: Vec<&str> = registered_tools.iter().map(String::as_str).collect();
    names.sort_unstable();
    if names.is_empty() {
        "shell, file_read, file_write, file_edit, skill, memory, vision, image_edit, web_search, web_fetch, task".to_string()
    } else {
        names.join(", ")
    }
}

/// Immediate, unambiguous rejection returned on the first unregistered tool call
/// so small models stop hallucinating schema field names or entity IDs as tools.
pub(crate) fn unknown_tool_immediate_message(
    requested_tool: &str,
    registered_tools: &[String],
) -> String {
    let tools_list = format_registered_tools_list(registered_tools);
    format!(
        "Tool `{requested_tool}` does not exist (JSON field names, parameter names, and entity IDs are never tools). Use ONLY registered tools: [{tools_list}]. Pass NeoMind platform commands and structured parameters via `shell`."
    )
}

/// Unknown-tool hallucination circuit breaker (pure, tested): after `failures >= limit`
/// unregistered tool calls in one turn (even with changing hallucinated names),
/// refuse immediately with the list of real registered tools.
pub(crate) fn unknown_tool_loop_break_message(
    failures: u32,
    limit: u32,
    requested_tool: &str,
    registered_tools: &[String],
) -> Option<String> {
    if failures < limit {
        return None;
    }
    let tools_list = format_registered_tools_list(registered_tools);
    Some(format!(
        "LOOP BREAK: `{requested_tool}` is NOT a real tool — {failures} unregistered tool call(s) have already failed this turn. STOP inventing tool names from JSON field/parameter names or rule/device/entity IDs! Use ONLY registered tools: [{tools_list}]. For NeoMind platform actions (rules, devices, dashboards, channels, agents, settings), call `shell` with a `neomind ...` CLI command."
    ))
}

/// Loop guards use [`crate::toolkit::tool::effective_success`] — the shell
/// tool reports success=true with the exit code inside `data`, so guards
/// reading `ToolOutput.success` alone counted failing shell commands as
/// successes (see the helper's docs for the live incidents).
pub(crate) fn loop_break_message_with_limit(
    failures: u32,
    limit: u32,
    last_err: &str,
) -> Option<String> {
    if failures < limit {
        return None;
    }
    Some(format!(
        "LOOP BREAK: this exact call has already FAILED {failures}× this turn — running it unchanged again cannot succeed. Last error: {last_err}. Change the approach NOW: fix the arguments, or switch to the right tool. Tool map: CLI-backed platform domains (dashboards, widgets, devices, rules, agents) → `shell` tool with `neomind ...` (e.g. `neomind dashboard add-components <ID> --components '<json>'`); file work → file_read/file_write/file_edit; image work → vision/image_edit; agent memory → memory; background tasks → task. web_fetch is for EXTERNAL URLs only — the platform has no public HTTP API at external domains."
    ))
}

pub(crate) fn loop_break_message(failures: u32, last_err: &str) -> Option<String> {
    loop_break_message_with_limit(failures, LOOP_BREAK_AFTER_FAILURES, last_err)
}

fn has_substantial_latin(text: &str) -> bool {
    text.split_whitespace()
        .filter(|w| w.chars().any(|c| c.is_ascii_alphabetic()))
        .count()
        >= 2
}

/// Whether a tool invocation is an explicit background-task control call
/// (`task` tool, legacy `shell` with non-empty `task_id`/`id`, or task-command
/// shell misuse such as `"status t1"` / `"stop t1"`), which may legitimately
/// repeat across rounds (`wait` / `status`) without triggering `_duplicate`.
pub(super) fn is_background_task_action(real_name: &str, args: &serde_json::Value) -> bool {
    real_name == "task"
        || (real_name == "shell"
            && (args
                .get("task_id")
                .or_else(|| args.get("id"))
                .and_then(|v| v.as_str())
                .is_some_and(|s| !s.trim().is_empty())
                || args
                    .get("command")
                    .and_then(|v| v.as_str())
                    .is_some_and(crate::toolkit::shell::is_shell_task_command_misuse)))
}

/// Normalize an `already_running` shell result for loop-progress comparison by
/// stripping volatile wall-clock fields (`elapsed_ms`, `ttl_remaining_secs`,
/// `note`) so unchanged background repeats trip `HaltNoProgress`.
pub(super) fn already_running_progress_outcome(data: &serde_json::Value) -> String {
    serde_json::json!({
        "already_running": true,
        "task_id": data.get("task_id").cloned().unwrap_or(serde_json::Value::Null),
        "status": data.get("status").cloned().unwrap_or(serde_json::Value::Null),
        "stdout": data.get("stdout").cloned().unwrap_or(serde_json::Value::Null),
        "stderr": data.get("stderr").cloned().unwrap_or(serde_json::Value::Null),
    })
    .to_string()
}

/// Resolve whether this turn prefers Chinese responses from the current message
/// first, falling back on short ambiguous inputs (`"继续"`, `"Why?"`) to the most
/// recent history turn with an explicit language signal.
pub(crate) fn resolve_session_prefers_chinese(
    current: &str,
    recent_user_messages_rev: &[&str],
) -> bool {
    if crate::agent::text_prefers_chinese(current) {
        return true;
    }
    if has_substantial_latin(current) {
        return false;
    }
    for msg in recent_user_messages_rev.iter().take(5) {
        if crate::agent::text_prefers_chinese(msg) {
            return true;
        }
        if has_substantial_latin(msg) {
            return false;
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn unknown_tool_loop_break_blocks_third_attempt_across_distinct_bogus_names() {
        let registered = vec![
            "shell".to_string(),
            "file_read".to_string(),
            "skill".to_string(),
        ];
        assert!(
            unknown_tool_loop_break_message(
                1,
                LOOP_BREAK_AFTER_FAILURES,
                "gh26-north-dry",
                &registered
            )
            .is_none()
        );
        let msg = unknown_tool_loop_break_message(
            2,
            LOOP_BREAK_AFTER_FAILURES,
            "gh26-south-dry",
            &registered,
        )
        .expect("3rd attempt (failures == 2) must trigger LOOP BREAK across distinct hallucinated names");
        assert!(msg.contains("LOOP BREAK"), "{msg}");
        assert!(msg.contains("gh26-south-dry"), "{msg}");
        assert!(msg.contains("file_read, shell, skill"), "{msg}");
        assert!(msg.contains("JSON field/parameter names"), "{msg}");
    }

    #[test]
    fn unknown_tool_immediate_message_lists_registered_tools() {
        let registered = vec!["shell".to_string(), "skill".to_string()];
        let msg = unknown_tool_immediate_message("has_anomaly", &registered);
        assert!(msg.contains("Tool `has_anomaly` does not exist"), "{msg}");
        assert!(msg.contains("JSON field names, parameter names"), "{msg}");
        assert!(msg.contains("[shell, skill]"), "{msg}");
        assert!(msg.contains("`shell`"), "{msg}");
    }

    #[test]
    fn already_running_progress_outcome_ignores_volatile_clock_fields() {
        let sig = "shell|python3 timer.py".to_string();
        let mut progress = LoopGuard::default();
        let mut repeated = 0usize;
        for ms in [20_000_u64, 24_000, 28_000, 32_000] {
            let data = serde_json::json!({
                "status": "running",
                "completed": false,
                "background": true,
                "already_running": true,
                "task_id": "t1",
                "command": "python3 timer.py",
                "elapsed_ms": ms,
                "ttl_remaining_secs": 300 - (ms / 1000),
                "stdout": "",
                "stderr": "",
                "note": format!("Task t1 is ALREADY running ({:.1}s)", ms as f64 / 1000.0),
            });
            let fp = already_running_progress_outcome(&data);
            repeated = progress.observe_progress(0, &[(sig.clone(), fp)]);
        }
        assert!(repeated >= 3);
    }

    #[test]
    fn legacy_shell_task_action_classified_as_bg_action() {
        assert!(is_background_task_action(
            "shell",
            &serde_json::json!({"task_id": "t1", "action": "status"})
        ));
        assert!(is_background_task_action(
            "shell",
            &serde_json::json!({"command": "status t1"})
        ));
        assert!(!is_background_task_action(
            "shell",
            &serde_json::json!({"command": "python3 timer.py"})
        ));
    }

    #[test]
    fn breaker_only_streak_allows_hybrid_pivot_and_halts_on_second_consecutive_refusal_round() {
        let mut guard = LoopGuard::default();
        let r1 = vec![("web_search".to_string(), "limit reached".to_string())];
        let r2 = vec![("web_search".to_string(), "limit reached again".to_string())];
        let pivot = vec![("file_write".to_string(), "{\"ok\":true}".to_string())];

        // 1st breaker-refusal-only round allows a hybrid task to pivot on the next round.
        assert_eq!(
            guard
                .observe_round(1, &r1, 3, true, false, false, Some("ws"), None, true)
                .1,
            LoopDecision::Allow
        );
        // Pivoting to a real tool resets the breaker-only streak.
        assert_eq!(
            guard
                .observe_round(1, &pivot, 3, false, true, true, None, None, false)
                .1,
            LoopDecision::Allow
        );
        assert_eq!(guard.consecutive_breaker_only_rounds, 0);

        // Two consecutive breaker-refusal-only rounds halt immediately (even with new_calls > 0).
        assert_eq!(
            guard
                .observe_round(1, &r1, 3, true, false, false, Some("ws"), None, true)
                .1,
            LoopDecision::Allow
        );
        assert_eq!(
            guard
                .observe_round(1, &r2, 3, true, false, false, Some("ws"), None, true)
                .1,
            LoopDecision::HaltThrash
        );
    }

    #[test]
    fn passive_file_read_does_not_reset_unverified_failure_streak() {
        let mut guard = LoopGuard::default();
        let shell_fail = vec![("shell".to_string(), "Traceback: SyntaxError".to_string())];
        let file_read_ok = vec![("file_read".to_string(), "1: def crc(): pass".to_string())];
        let file_write_ok = vec![("file_write".to_string(), "{\"ok\":true}".to_string())];
        let shell_ok = vec![("shell".to_string(), "{\"exit_code\":0}".to_string())];

        // Normal file_read with zero prior failures is a no-op.
        assert_eq!(
            guard
                .observe_round(1, &file_read_ok, 3, false, false, false, None, None, false)
                .1,
            LoopDecision::Allow
        );
        assert_eq!(guard.total_unverified_failures, 0);

        // 1) Repeated identical error after file_read -> file_write halts at THRASH_UNVERIFIED_FAILURE_LIMIT (6).
        let mut halted_same_at = None;
        for cycle in 1..=THRASH_UNVERIFIED_FAILURE_LIMIT + 2 {
            if guard
                .observe_round(
                    1,
                    &shell_fail,
                    3,
                    true,
                    false,
                    false,
                    Some("py-err-same"),
                    None,
                    false,
                )
                .1
                == LoopDecision::HaltThrash
            {
                halted_same_at = Some(cycle);
                break;
            }
            assert_eq!(
                guard
                    .observe_round(1, &file_read_ok, 3, false, false, false, None, None, false)
                    .1,
                LoopDecision::Allow
            );
            assert!(
                guard.total_unverified_failures >= cycle,
                "file_read must not reset total_unverified_failures"
            );
            assert_eq!(
                guard
                    .observe_round(1, &file_write_ok, 3, false, false, true, None, None, false)
                    .1,
                LoopDecision::Allow
            );
        }
        assert_eq!(halted_same_at, Some(THRASH_UNVERIFIED_FAILURE_LIMIT));

        // 2) Distinct changing errors after file_read -> file_write halt at THRASH_UNVERIFIED_FAILURE_LIMIT * 2 (12).
        let mut distinct_guard = LoopGuard::default();
        let mut halted_distinct_at = None;
        for cycle in 1..=THRASH_UNVERIFIED_FAILURE_LIMIT * 2 + 2 {
            let sig = format!("py-err-{cycle}");
            if distinct_guard
                .observe_round(
                    1,
                    &shell_fail,
                    3,
                    true,
                    false,
                    false,
                    Some(sig.as_str()),
                    None,
                    false,
                )
                .1
                == LoopDecision::HaltThrash
            {
                halted_distinct_at = Some(cycle);
                break;
            }
            assert_eq!(
                distinct_guard
                    .observe_round(1, &file_read_ok, 3, false, false, false, None, None, false)
                    .1,
                LoopDecision::Allow
            );
            assert!(
                distinct_guard.total_unverified_failures >= cycle,
                "file_read must not reset total_unverified_failures"
            );
            assert_eq!(
                distinct_guard
                    .observe_round(1, &file_write_ok, 3, false, false, true, None, None, false)
                    .1,
                LoopDecision::Allow
            );
        }
        assert_eq!(
            halted_distinct_at,
            Some(THRASH_UNVERIFIED_FAILURE_LIMIT * 2)
        );

        // 3) A real verified execution success still resets all counters cleanly.
        assert_eq!(
            guard
                .observe_round(1, &shell_ok, 3, false, true, false, None, None, false)
                .1,
            LoopDecision::Allow
        );
        assert_eq!(guard.consecutive_failed_rounds, 0);
        assert_eq!(guard.unverified_failure_streak, 0);
        assert_eq!(guard.total_unverified_failures, 0);
    }

    #[test]
    fn loop_guard_halts_consecutive_unexecuted_and_excess_same_path_writes() {
        // 1) 3 consecutive unexecuted file_write rounds to same path (with ./ normalization) trip on #3.
        let mut g1 = LoopGuard::default();
        assert!(!g1.observe_file_writes(&["ingest_telemetry.py".to_string()], false, false));
        assert!(!g1.observe_file_writes(&["./ingest_telemetry.py".to_string()], false, false));
        assert!(g1.observe_file_writes(&["ingest_telemetry.py".to_string()], false, false));
        assert_eq!(
            g1.consecutive_same_path_writes,
            THRASH_CONSECUTIVE_UNEXECUTED_WRITES_LIMIT
        );

        // 2) Distinct paths never trip the consecutive unexecuted same-path guard.
        let mut g2 = LoopGuard::default();
        assert!(!g2.observe_file_writes(&["a.py".to_string()], false, false));
        assert!(!g2.observe_file_writes(&["b.py".to_string()], false, false));
        assert!(!g2.observe_file_writes(&["c.py".to_string()], false, false));
        assert_eq!(g2.consecutive_same_path_writes, 1);

        // 3) Interleaving another tool resets consecutive streak; 4 total ok writes pass, 5th trips.
        let mut g3 = LoopGuard::default();
        assert!(!g3.observe_file_writes(&["store_telemetry.py".to_string()], false, false));
        assert!(!g3.observe_file_writes(&["store_telemetry.py".to_string()], false, false));
        assert!(!g3.observe_file_writes(&[], true, false));
        assert_eq!(g3.consecutive_same_path_writes, 0);
        assert!(!g3.observe_file_writes(&["store_telemetry.py".to_string()], false, false));
        assert!(!g3.observe_file_writes(&["store_telemetry.py".to_string()], false, false));
        assert!(g3.observe_file_writes(&["store_telemetry.py".to_string()], false, false));

        // 4) With prior unverified failures, 4th write to the same path trips early.
        let mut g4 = LoopGuard {
            total_unverified_failures: 1,
            ..Default::default()
        };
        assert!(!g4.observe_file_writes(&["store_telemetry.py".to_string()], false, false));
        assert!(!g4.observe_file_writes(&["store_telemetry.py".to_string()], false, false));
        assert!(!g4.observe_file_writes(&[], true, false));
        assert!(!g4.observe_file_writes(&["store_telemetry.py".to_string()], false, false));
        assert!(g4.observe_file_writes(&["store_telemetry.py".to_string()], false, false));
    }
}

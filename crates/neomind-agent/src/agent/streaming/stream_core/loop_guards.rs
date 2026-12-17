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
    let actions = crate::tool_graph::catalog::parse_all_neomind_actions(cmd);
    !actions.is_empty()
        && actions.iter().all(|a| {
            matches!(
                a.subcmd.as_str(),
                "list" | "types" | "virtual-metrics" | "data-sources" | "plan-preview"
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

pub(super) fn canonical_vision_image_set(arguments: &serde_json::Value) -> Option<String> {
    use sha2::{Digest, Sha256};

    let mut hashed_refs: Vec<String> = Vec::new();
    let push_ref = |s: &str, out: &mut Vec<String>| {
        let trimmed = s.trim();
        if !trimmed.is_empty() {
            let digest = Sha256::digest(trimmed.as_bytes());
            let hex: String = digest.iter().map(|b| format!("{b:02x}")).collect();
            out.push(hex);
        }
    };
    if let Some(single) = arguments.get("image").and_then(|v| v.as_str()) {
        push_ref(single, &mut hashed_refs);
    }
    if let Some(arr) = arguments.get("images").and_then(|v| v.as_array()) {
        for item in arr {
            if let Some(s) = item.as_str() {
                push_ref(s, &mut hashed_refs);
            } else if let Some(obj) = item.as_object()
                && let Some(s) = obj
                    .get("image")
                    .or_else(|| obj.get("url"))
                    .or_else(|| obj.get("path"))
                    .and_then(|v| v.as_str())
            {
                push_ref(s, &mut hashed_refs);
            }
        }
    }
    if hashed_refs.is_empty() {
        return None;
    }
    hashed_refs.sort();
    hashed_refs.dedup();
    let mut key = hashed_refs.join("|");
    if let Some(locate) = arguments
        .get("locate")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        key.push_str("|locate:");
        key.push_str(&locate.to_ascii_lowercase());
    }
    Some(key)
}

pub(super) fn vision_same_image_repeat_block_message(
    prior_completed: usize,
    in_batch_seen: usize,
    excerpt: &str,
) -> Option<String> {
    let total = prior_completed + in_batch_seen;
    if total < 2 {
        return None;
    }
    let excerpt_hint = if excerpt.trim().is_empty() {
        String::new()
    } else {
        format!(" Prior vision analysis excerpt: {excerpt}")
    };
    if prior_completed >= 2 {
        Some(format!(
            "This exact image set was already analyzed by `vision` {prior_completed} time(s) in the current turn. \
             Do NOT repeat `vision` on the same images with reworded prompts — synthesize your answer directly \
             from the existing findings or use `image_edit` to crop a specific region before calling `vision`.{excerpt_hint}"
        ))
    } else {
        Some(format!(
            "Duplicate `vision` call #{} on the same image set in the same turn/batch (prior completed={prior_completed}). \
             Reuse the concurrent/prior `vision` findings instead of repeating with reworded prompts, or use `image_edit` to crop a specific region.{excerpt_hint}",
            total + 1
        ))
    }
}

/// A new filename is not progress when the image operation still fails.
/// Keep the detailed error in history; only the loop fingerprint is normalized.
pub(super) fn image_failure_progress(
    name: &str,
    arguments: &serde_json::Value,
    result: &crate::toolkit::error::Result<crate::toolkit::ToolOutput>,
) -> Option<(String, String)> {
    let real_name = crate::tools::resolve_tool_name(name);
    let image_call = matches!(real_name.as_str(), "vision" | "image_edit")
        || ["image", "image_base64", "base64_data", "image_data", "img"]
            .iter()
            .any(|key| arguments.get(key).is_some());
    if !image_call {
        return None;
    }
    let failure_kind = match result {
        Ok(output) if crate::toolkit::tool::effective_success(&real_name, output) => return None,
        Ok(_) => "tool_result_error".to_string(),
        Err(error) => format!("{:?}", std::mem::discriminant(error)),
    };
    Some((format!("image_failure:{real_name}"), failure_kind))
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

#[derive(Default)]
pub(super) struct ChatLoopProgress {
    ring: std::collections::VecDeque<u64>,
    repeated_set_rounds: usize,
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

/// Return the trailing shell subcommand streak (`>= 2` when the current round
/// had errors, otherwise `>= LOOP_STREAK_THRESHOLD`).
pub(super) fn failing_or_similar_shell_streak(
    commands: &std::collections::VecDeque<String>,
    round_has_errors: bool,
) -> Option<(String, usize)> {
    if !round_has_errors {
        return super::super::dedup::similar_command_streak(commands);
    }
    let last_key = super::super::dedup::command_similarity_key(commands.back()?);
    if last_key.is_empty() {
        return None;
    }
    let streak = commands
        .iter()
        .rev()
        .map(|c| super::super::dedup::command_similarity_key(c))
        .take_while(|k| k == &last_key)
        .count();
    (streak >= 2).then_some((last_key, streak))
}

/// Format an earlier, sharper recovery hint on failing shell streaks (`2, 4, …`)
/// and the standard exploration hint every `LOOP_STREAK_THRESHOLD` otherwise.
#[cfg_attr(not(test), allow(dead_code))]
pub(super) fn shell_loop_hint(key: &str, streak: usize, round_has_errors: bool) -> Option<String> {
    shell_loop_hint_for_command(key, streak, round_has_errors, true)
}

pub(super) fn shell_loop_hint_for_command(
    key: &str,
    streak: usize,
    round_has_errors: bool,
    is_neomind_cli: bool,
) -> Option<String> {
    if round_has_errors {
        if streak >= 2 && streak.is_multiple_of(2) {
            if is_neomind_cli {
                return Some(format!(
                    "\n\nLOOP HINT: {streak} consecutive failing \"{key}\" calls without succeeding. STOP guessing flags — run `neomind {key} --help` NOW to verify the required positional `<ID>` and exact options, pass JSON via shell `params` OR a single CLI flag (never both), or re-read the skill/original request."
                ));
            }
            return Some(format!(
                "\n\nLOOP HINT: {streak} consecutive failing host shell \"{key}\" calls without succeeding. STOP repeating the same command — read the stderr carefully, wrap any paths containing spaces in double quotes (or use \"$NEOMIND_DATA_DIR/...\"), check OS command availability (e.g. macOS vs Linux), or change your approach."
            ));
        }
        return None;
    }
    if streak >= super::super::dedup::LOOP_STREAK_THRESHOLD
        && streak.is_multiple_of(super::super::dedup::LOOP_STREAK_THRESHOLD)
    {
        if is_neomind_cli {
            return Some(format!(
                "\n\nLOOP HINT: you have now run {streak} similar \"{key}\" commands in a row without completing the goal. Change your approach: pick a different subcommand from the shell tool's Domain index, run `neomind <domain> --help` to see what exists, or re-read the original request and check each step's actual result before continuing."
            ));
        }
        return Some(format!(
            "\n\nLOOP HINT: you have now run {streak} similar host shell \"{key}\" commands in a row without finishing. STOP repeating or restarting the same command — check the latest result (if a background task is already running, report its status briefly and finish this reply so it resumes on exit) or change your approach."
        ));
    }
    None
}

impl ChatLoopProgress {
    /// Returns the consecutive count of "zero new calls AND this round's
    /// result-set already appeared within the recent ring" — i.e. pure
    /// re-exploration of already-seen state.
    ///
    /// Distinct clap exit-2 usage errors (`new_calls > 0` or a new error
    /// fingerprint) reset `repeated_set_rounds` (`P2-2`) so flag correction can
    /// recover, whereas repeating the IDENTICAL clap exit-2 command with
    /// `new_calls == 0` still counts toward `HaltNoProgress`.
    pub(super) fn observe(&mut self, new_calls: usize, results: &[(String, String)]) -> usize {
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
}

/// Generic consecutive-failure / script-thrashing circuit breaker.
///
/// Prevents a small model from grinding for 30 rounds rewriting broken scripts
/// (`file_write` ok → `shell` fail → `file_write` ok → `shell` fail ...) when
/// it lacks a needed capability or keeps hitting permission/environment errors.
/// Resets cleanly whenever ANY non-`file_write`/`file_edit` tool succeeds with
/// zero errors, so legitimate multi-step workflows are never interrupted.
pub(super) const THRASH_CONSECUTIVE_FAILED_LIMIT: usize = 5;
pub(super) const THRASH_UNVERIFIED_FAILURE_LIMIT: usize = 6;

#[derive(Default, Debug)]
pub(super) struct ThrashGuard {
    pub(super) consecutive_failed_rounds: usize,
    pub(super) unverified_failure_streak: usize,
}

impl ThrashGuard {
    pub(super) fn observe_round(
        &mut self,
        round_has_errors: bool,
        round_had_verified_success: bool,
    ) -> bool {
        if round_had_verified_success && !round_has_errors {
            self.consecutive_failed_rounds = 0;
            self.unverified_failure_streak = 0;
            return false;
        }
        if round_has_errors && !round_had_verified_success {
            self.consecutive_failed_rounds += 1;
            self.unverified_failure_streak += 1;
        } else if !round_has_errors {
            // Pure file_write/file_edit round without execution verification:
            // break the consecutive-error streak, but retain the cumulative
            // unverified failure streak until a real tool actually succeeds.
            self.consecutive_failed_rounds = 0;
        }
        self.consecutive_failed_rounds >= THRASH_CONSECUTIVE_FAILED_LIMIT
            || self.unverified_failure_streak >= THRASH_UNVERIFIED_FAILURE_LIMIT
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
    let mut names: Vec<&str> = registered_tools.iter().map(String::as_str).collect();
    names.sort_unstable();
    let tools_list = if names.is_empty() {
        "shell, file_read, file_write, file_edit, skill, memory, vision, image_edit, web_search, web_fetch, task".to_string()
    } else {
        names.join(", ")
    };
    Some(format!(
        "LOOP BREAK: `{requested_tool}` is NOT a real tool — {failures} unregistered tool call(s) have already failed this turn. STOP inventing tool names from rule/device/entity IDs! Use ONLY registered tools: [{tools_list}]. For NeoMind platform actions (rules, devices, dashboards, channels, agents, settings), call `shell` with a `neomind ...` CLI command."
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

pub(super) const MAX_CONSECUTIVE_UNVERIFIED_FILE_WRITES: usize = 2;
pub(super) const FILE_REWRITE_BLOCK_PREFIX: &str = "Blocked consecutive full-file rewrite";
pub(super) const MAX_TOTAL_FULL_FILE_WRITES_PER_PATH: usize = 4;
pub(super) const TOTAL_FILE_REWRITE_BLOCK_PREFIX: &str = "Blocked full-file rewrite";
pub(super) const MAX_UNEXECUTED_SHELL_FILE_WRITES: usize = 3;
pub(super) const SHELL_FILE_WRITE_BLOCK_PREFIX: &str = "Blocked unexecuted shell file write";

fn split_shell_tokens_quote_aware(line: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut cur = String::new();
    let mut in_single = false;
    let mut in_double = false;
    let mut escaped = false;
    for ch in line.chars() {
        if escaped {
            cur.push(ch);
            escaped = false;
            continue;
        }
        if in_single {
            if ch == '\'' {
                in_single = false;
            } else {
                cur.push(ch);
            }
            continue;
        }
        if in_double {
            if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                in_double = false;
            } else {
                cur.push(ch);
            }
            continue;
        }
        match ch {
            '\'' => in_single = true,
            '"' => in_double = true,
            '\\' => escaped = true,
            c if c.is_whitespace() => {
                if !cur.is_empty() {
                    tokens.push(std::mem::take(&mut cur));
                }
            }
            c => cur.push(c),
        }
    }
    if !cur.is_empty() {
        tokens.push(cur);
    }
    tokens
}

fn extract_heredoc_delim_word(rest: &str) -> String {
    let mut out = String::new();
    let mut in_single = false;
    let mut in_double = false;
    let mut escaped = false;
    for ch in rest.chars() {
        if escaped {
            out.push(ch);
            escaped = false;
            continue;
        }
        if in_single {
            if ch == '\'' {
                in_single = false;
            } else {
                out.push(ch);
            }
            continue;
        }
        if in_double {
            if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                in_double = false;
            } else {
                out.push(ch);
            }
            continue;
        }
        match ch {
            '\'' => in_single = true,
            '"' => in_double = true,
            '\\' => escaped = true,
            c if c.is_whitespace() || matches!(c, ';' | '&' | '|' | '>' | '<') => break,
            c => out.push(c),
        }
    }
    out
}

fn has_unquoted_pipe(s: &str) -> bool {
    let mut in_single = false;
    let mut in_double = false;
    let mut escaped = false;
    for ch in s.chars() {
        if escaped {
            escaped = false;
            continue;
        }
        if in_single {
            if ch == '\'' {
                in_single = false;
            }
            continue;
        }
        if in_double {
            if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                in_double = false;
            }
            continue;
        }
        match ch {
            '\'' => in_single = true,
            '"' => in_double = true,
            '\\' => escaped = true,
            '|' => return true,
            _ => {}
        }
    }
    false
}

fn find_heredoc_delimiter(line: &str) -> Option<String> {
    let bytes = line.as_bytes();
    let mut in_single = false;
    let mut in_double = false;
    let mut escaped = false;
    let mut i = 0usize;
    while i + 1 < bytes.len() {
        let b = bytes[i];
        if escaped {
            escaped = false;
            i += 1;
            continue;
        }
        if in_single {
            if b == b'\'' {
                in_single = false;
            }
            i += 1;
            continue;
        }
        if in_double {
            if b == b'\\' {
                escaped = true;
            } else if b == b'"' {
                in_double = false;
            }
            i += 1;
            continue;
        }
        match b {
            b'\'' => in_single = true,
            b'"' => in_double = true,
            b'\\' => escaped = true,
            b'<' if bytes[i + 1] == b'<' => {
                if i + 2 < bytes.len() && bytes[i + 2] == b'<' {
                    i += 3;
                    continue;
                }
                let mut j = i + 2;
                if j < bytes.len() && bytes[j] == b'-' {
                    j += 1;
                }
                while j < bytes.len() && bytes[j].is_ascii_whitespace() {
                    j += 1;
                }
                let rest = &line[j..];
                let delim = extract_heredoc_delim_word(rest);
                if !delim.is_empty() {
                    return Some(delim);
                }
                return None;
            }
            _ => {}
        }
        i += 1;
    }
    None
}

fn valid_shell_write_target(raw: &str) -> Option<String> {
    let trimmed = raw.trim().trim_matches(|c| c == '\'' || c == '"');
    if trimmed.is_empty()
        || trimmed.starts_with('-')
        || trimmed.starts_with('&')
        || trimmed == "/dev/null"
        || trimmed.starts_with("/dev/")
    {
        return None;
    }
    Some(trimmed.to_string())
}

fn split_shell_segments_quote_aware(line: &str) -> Vec<&str> {
    let bytes = line.as_bytes();
    let mut segments = Vec::new();
    let mut start = 0usize;
    let mut in_single = false;
    let mut in_double = false;
    let mut escaped = false;
    let mut i = 0usize;
    while i < bytes.len() {
        let b = bytes[i];
        if escaped {
            escaped = false;
            i += 1;
            continue;
        }
        if in_single {
            if b == b'\'' {
                in_single = false;
            }
            i += 1;
            continue;
        }
        if in_double {
            if b == b'\\' {
                escaped = true;
            } else if b == b'"' {
                in_double = false;
            }
            i += 1;
            continue;
        }
        match b {
            b'\'' => in_single = true,
            b'"' => in_double = true,
            b'\\' => escaped = true,
            b';' | b'|' | b'&' => {
                let seg = line[start..i].trim();
                if !seg.is_empty() {
                    segments.push(seg);
                }
                if (b == b'|' || b == b'&') && i + 1 < bytes.len() && bytes[i + 1] == b {
                    i += 1;
                }
                start = i + 1;
            }
            _ => {}
        }
        i += 1;
    }
    let tail = line[start..].trim();
    if !tail.is_empty() {
        segments.push(tail);
    }
    segments
}

pub(super) fn is_trivial_non_exec_shell_cmd(cmd: &str) -> bool {
    const TRIVIAL_BINS: &[&str] = &[
        "ls", "ll", "pwd", "echo", "printf", "true", "which", "env", "id", "whoami", "uname",
        "date",
    ];
    let stripped = super::super::dedup::strip_leading_echo_banners(cmd);
    let mut saw_segment = false;
    for line in stripped.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        for seg in split_shell_segments_quote_aware(trimmed) {
            let tokens = split_shell_tokens_quote_aware(seg);
            let mut idx = 0usize;
            while idx < tokens.len() && tokens[idx].contains('=') && !tokens[idx].starts_with('-') {
                idx += 1;
            }
            let Some(first_tok) = tokens.get(idx) else {
                continue;
            };
            saw_segment = true;
            let bin = first_tok.rsplit('/').next().unwrap_or(first_tok);
            if !TRIVIAL_BINS.iter().any(|t| bin.eq_ignore_ascii_case(t)) {
                return false;
            }
        }
    }
    saw_segment
}

fn token_is_runner_or_script(tokens: &[String]) -> bool {
    const RUNNERS: &[&str] = &[
        "neomind", "python", "python3", "node", "bash", "sh", "zsh", "curl", "cargo", "go", "ruby",
        "perl", "pytest", "make", "npm", "npx", "uv", "tsx", "bun", "deno",
    ];
    let mut idx = 0usize;
    while idx < tokens.len() {
        let tok = tokens[idx].as_str();
        let bin = tok.rsplit('/').next().unwrap_or(tok);
        if tok.contains('=') && !tok.starts_with('-') {
            idx += 1;
            continue;
        }
        if bin.eq_ignore_ascii_case("env") {
            idx += 1;
            while idx < tokens.len() && tokens[idx].starts_with('-') {
                idx += 1;
            }
            continue;
        }
        if RUNNERS.iter().any(|r| bin.eq_ignore_ascii_case(r)) {
            return true;
        }
        if (tok.starts_with("./") || tok.starts_with("/tmp/"))
            && !matches!(
                bin,
                "cat" | "tee" | "echo" | "chmod" | "mkdir" | "rm" | "mv" | "cp"
            )
        {
            return true;
        }
        if matches!(bin, "chmod") {
            return false;
        }
        break;
    }
    false
}

fn extract_cat_pure_write_target(tokens: &[String]) -> Option<String> {
    let mut target: Option<String> = None;
    let mut has_source_operand = false;
    let mut idx = 1usize;
    while idx < tokens.len() {
        let tok = tokens[idx].as_str();
        if tok == "<<" || tok == "<<-" || tok == "<" {
            idx += 2;
            continue;
        }
        if tok.starts_with("<<") || tok.starts_with('<') {
            idx += 1;
            continue;
        }
        if tok == ">" {
            if let Some(cand) = tokens
                .get(idx + 1)
                .and_then(|t| valid_shell_write_target(t))
            {
                target = Some(cand);
            }
            idx += 2;
            continue;
        }
        if tok == ">>" {
            idx += 2;
            continue;
        }
        if let Some(rest) = tok.strip_prefix('>') {
            if !rest.starts_with('>') && !rest.is_empty() {
                target = valid_shell_write_target(rest);
            }
            idx += 1;
            continue;
        }
        if let Some(pos) = tok.find('>') {
            let prefix = &tok[..pos];
            if prefix.chars().all(|c| c.is_ascii_digit()) && tok[pos..].starts_with('>') {
                if tok.len() == pos + 1 {
                    if prefix == "1" {
                        target = tokens
                            .get(idx + 1)
                            .and_then(|t| valid_shell_write_target(t));
                    }
                    idx += 2;
                    continue;
                }
                idx += 1;
                continue;
            }
        }
        if !tok.starts_with('-') {
            has_source_operand = true;
        }
        idx += 1;
    }
    if has_source_operand { None } else { target }
}

fn extract_tee_pure_write_target(tokens: &[String]) -> Option<String> {
    let mut idx = 1usize;
    while idx < tokens.len() {
        let tok = tokens[idx].as_str();
        if tok.starts_with('-') {
            if tok.contains('a') || tok == "--append" {
                return None;
            }
            idx += 1;
            continue;
        }
        if tok == "<<" || tok == "<<-" || tok == "<" || tok == ">" || tok == ">>" {
            idx += 2;
            continue;
        }
        if tok.starts_with("<<") || tok.starts_with('<') || tok.contains('>') {
            idx += 1;
            continue;
        }
        return valid_shell_write_target(tok);
    }
    None
}

/// Detect pure shell file-writing commands (`cat > <path> <<'EOF' ...` or
/// `tee <path> <<'EOF' ...`) that do not invoke a runner/interpreter/CLI on any
/// non-heredoc line. Keeps `cat > /tmp/sim.js <<'EOF'` subject to the same
/// full-file rewrite guards as `file_write`.
pub(super) fn extract_shell_file_write_target(cmd: &str) -> Option<String> {
    let stripped = super::super::dedup::strip_leading_echo_banners(cmd);
    let mut outside_lines: Vec<&str> = Vec::new();
    let mut heredoc_delim: Option<String> = None;
    for raw_line in stripped.lines() {
        if let Some(ref delim) = heredoc_delim {
            if raw_line.trim() == delim {
                heredoc_delim = None;
            }
            continue;
        }
        let trimmed = raw_line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        outside_lines.push(trimmed);
        heredoc_delim = find_heredoc_delimiter(raw_line);
    }

    let first_line = *outside_lines.first()?;
    for line in &outside_lines {
        for seg in split_shell_segments_quote_aware(line) {
            let tokens = split_shell_tokens_quote_aware(seg);
            if token_is_runner_or_script(&tokens) {
                return None;
            }
        }
    }

    let first_chain = split_shell_segments_quote_aware(first_line);
    let first_seg = first_chain.first().copied().unwrap_or(first_line);
    if has_unquoted_pipe(first_line) {
        let pipe_parts = split_shell_segments_quote_aware(first_line);
        if pipe_parts.len() == 2 {
            let lhs = split_shell_tokens_quote_aware(pipe_parts[0]);
            let rhs = split_shell_tokens_quote_aware(pipe_parts[1]);
            let lhs_bin = lhs
                .first()
                .map(|s| s.rsplit('/').next().unwrap_or(s.as_str()));
            let rhs_bin = rhs
                .first()
                .map(|s| s.rsplit('/').next().unwrap_or(s.as_str()));
            if lhs_bin == Some("cat")
                && find_heredoc_delimiter(pipe_parts[0]).is_some()
                && !lhs[1..]
                    .iter()
                    .any(|t| !t.starts_with('-') && !t.starts_with('<') && !t.starts_with('>'))
                && rhs_bin == Some("tee")
            {
                return extract_tee_pure_write_target(&rhs);
            }
        }
        return None;
    }
    let tokens = split_shell_tokens_quote_aware(first_seg);
    let cmd_bin = tokens
        .first()?
        .rsplit('/')
        .next()
        .unwrap_or(tokens.first()?);
    if cmd_bin == "cat" {
        return extract_cat_pure_write_target(&tokens);
    }
    if cmd_bin == "tee" {
        return extract_tee_pure_write_target(&tokens);
    }
    None
}

pub(super) fn unexecuted_shell_file_write_hint(path: &str, count: usize) -> Option<String> {
    if count < 2 {
        return None;
    }
    Some(format!(
        "\n\nLOOP HINT: You have written {count} script/temp files via shell redirection (latest: \"{path}\") without running or passing them to any command. STOP creating temp files — execute your existing script, use the right `neomind` CLI command directly, or summarize what was verified."
    ))
}

pub(super) fn unexecuted_shell_file_write_block_message(path: &str, prior_count: usize) -> String {
    format!(
        "{SHELL_FILE_WRITE_BLOCK_PREFIX} #{} (target: \"{path}\") after {prior_count} consecutive unexecuted shell file writes. Do NOT write another temp script via shell redirection — execute or inspect the existing file, switch to the right `neomind` CLI command (e.g. `neomind device write-metric`), or finish with verified findings.",
        prior_count + 1
    )
}

pub(super) fn windowed_churn_loop_hint(
    key: &str,
    count: usize,
    window: usize,
    is_neomind_cli: bool,
) -> Option<String> {
    if count < super::super::dedup::WINDOW_CHURN_THRESHOLD || count.is_multiple_of(2) {
        return None;
    }
    if is_neomind_cli {
        Some(format!(
            "\n\nLOOP HINT: \"{key}\" has now appeared {count} times in the last {window} shell commands (interleaved churn without converging). STOP creating or retrying variant \"{key}\" calls — check whether you chose the wrong domain/command (`neomind <domain> --help` or re-read skill boundaries) or summarize verified results and remaining blockers."
        ))
    } else {
        Some(format!(
            "\n\nLOOP HINT: \"{key}\" has now appeared {count} times in the last {window} shell commands without converging. STOP repeating variant host commands — inspect the real output or change your approach."
        ))
    }
}

pub(super) fn normalize_file_write_key(path: &str) -> String {
    let mut s = path.trim().replace('\\', "/");
    while s.contains("//") {
        s = s.replace("//", "/");
    }
    let data_dir = neomind_core::paths::data_dir();
    let mut prefixes = Vec::with_capacity(2);
    prefixes.push(data_dir.to_string_lossy().replace('\\', "/"));
    if let Ok(canon) = std::fs::canonicalize(&data_dir) {
        prefixes.push(canon.to_string_lossy().replace('\\', "/"));
    }
    for prefix in prefixes {
        let trimmed_prefix = prefix.trim_end_matches('/');
        if trimmed_prefix.is_empty() {
            continue;
        }
        let with_slash = format!("{trimmed_prefix}/");
        if let Some(rest) = s.strip_prefix(&with_slash) {
            s = rest.to_string();
            break;
        }
    }
    while let Some(rest) = s.strip_prefix("./") {
        s = rest.to_string();
    }
    s.to_ascii_lowercase()
}

pub(super) fn file_rewrite_block_message(path: &str, prior_streak: usize) -> String {
    format!(
        "{FILE_REWRITE_BLOCK_PREFIX} #{} of \"{path}\" without running or verifying the file in between. The file is already on disk — do NOT rewrite it blindly again. Run it now via `shell` to observe actual stdout/stderr, or inspect specific lines with `file_read` and make a targeted `file_edit`.",
        prior_streak + 1
    )
}

pub(super) fn total_file_rewrite_block_message(path: &str, prior_total: usize) -> String {
    format!(
        "{TOTAL_FILE_REWRITE_BLOCK_PREFIX} #{} of \"{path}\" in this turn (limit: {MAX_TOTAL_FULL_FILE_WRITES_PER_PATH} full rewrites per file). Do NOT rewrite the whole file again — make a small targeted fix with `file_edit`, run the existing file via `shell`, or summarize your verified results and remaining issues.",
        prior_total + 1
    )
}

/// Steering hint when the model rewrites the same file 2+ rounds in a row
/// without running or verifying it in between.
pub(super) fn file_rewrite_loop_hint(path: &str, streak: usize) -> Option<String> {
    if streak < 2 {
        return None;
    }
    Some(format!(
        "\n\nLOOP HINT: You have rewritten \"{path}\" {streak} times in a row without running or verifying it. STOP rewriting the entire file — run it via `shell` now to observe actual output/stderr, or use `file_edit` for a small targeted change."
    ))
}

/// Steering hint when the model accumulates 3+ full-file `file_write` calls
/// to the same file within a single turn (even when `shell` ran between writes).
pub(super) fn total_file_rewrite_loop_hint(path: &str, total: usize) -> Option<String> {
    if total < 3 {
        return None;
    }
    Some(format!(
        "\n\nLOOP HINT: You have already performed {total} full-file rewrites of \"{path}\" in this turn (cap: {MAX_TOTAL_FULL_FILE_WRITES_PER_PATH}). STOP rewriting the whole file — make targeted fixes with `file_edit` or summarize your findings now."
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_rewrite_loop_hint_triggers_on_second_consecutive_rewrite() {
        assert!(file_rewrite_loop_hint("port22_listener.py", 1).is_none());
        let hint = file_rewrite_loop_hint("port22_listener.py", 2)
            .expect("second consecutive rewrite must emit steering hint");
        assert!(hint.contains("LOOP HINT"), "{hint}");
        assert!(hint.contains("shell"), "{hint}");
        assert!(hint.contains("file_edit"), "{hint}");
    }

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
    }

    #[test]
    fn already_running_progress_outcome_ignores_volatile_clock_fields() {
        let sig = "shell|python3 timer.py".to_string();
        let mut progress = ChatLoopProgress::default();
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
            repeated = progress.observe(0, &[(sig.clone(), fp)]);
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
    fn file_rewrite_block_helpers_normalize_and_format_english_guidance() {
        let data_joined = neomind_core::paths::data_dir().join("Network_Scan.py");
        assert_eq!(
            normalize_file_write_key("  ./Network_Scan.py  "),
            "network_scan.py"
        );
        assert_eq!(
            normalize_file_write_key(&data_joined.to_string_lossy()),
            "network_scan.py"
        );
        // Distinct directories sharing a basename must NOT collide.
        assert_ne!(
            normalize_file_write_key("pkg_a/__init__.py"),
            normalize_file_write_key("pkg_b/__init__.py")
        );
        assert_eq!(
            normalize_file_write_key("src/pkg_a//mod.rs"),
            "src/pkg_a/mod.rs"
        );
        let msg = file_rewrite_block_message("/tmp/network_scan.py", 2);
        assert!(msg.starts_with(FILE_REWRITE_BLOCK_PREFIX), "{msg}");
        assert!(msg.contains("#3"), "{msg}");
        assert!(msg.contains("shell"), "{msg}");
        assert!(msg.contains("file_edit"), "{msg}");
    }

    #[test]
    fn total_file_rewrite_helpers_warn_and_block_at_turn_cap() {
        assert!(total_file_rewrite_loop_hint("lan-scanner.py", 2).is_none());
        let hint = total_file_rewrite_loop_hint("lan-scanner.py", 3)
            .expect("3rd full rewrite in turn must emit total rewrite hint");
        assert!(hint.contains("LOOP HINT"), "{hint}");
        assert!(hint.contains("file_edit"), "{hint}");

        let msg =
            total_file_rewrite_block_message("lan-scanner.py", MAX_TOTAL_FULL_FILE_WRITES_PER_PATH);
        assert!(msg.starts_with(TOTAL_FILE_REWRITE_BLOCK_PREFIX), "{msg}");
        assert!(msg.contains("file_edit"), "{msg}");
        assert!(msg.contains("shell"), "{msg}");
    }

    #[test]
    fn extract_shell_file_write_target_catches_heredoc_and_skips_write_then_run() {
        assert_eq!(
            extract_shell_file_write_target(
                "cat > /tmp/sim_24h.js <<'EOF'\nreturn { a: 1 };\nEOF\necho \"transform source written\""
            )
            .as_deref(),
            Some("/tmp/sim_24h.js")
        );
        assert_eq!(
            extract_shell_file_write_target(
                "cat <<'EOF' > \"/tmp/my script.js\"\npython3 fake\nEOF"
            )
            .as_deref(),
            Some("/tmp/my script.js")
        );
        assert_eq!(
            extract_shell_file_write_target("tee /tmp/out.js <<'EOF'\nconsole.log(1)\nEOF")
                .as_deref(),
            Some("/tmp/out.js")
        );
        // Appends and write-then-run scripts must NOT trigger pure-write tracking.
        assert!(extract_shell_file_write_target("tee -a /tmp/out.log").is_none());
        assert!(
            extract_shell_file_write_target(
                "cat > /tmp/run.py <<'EOF'\nprint(1)\nEOF\npython3 /tmp/run.py"
            )
            .is_none()
        );
        assert!(
            extract_shell_file_write_target(
                "neomind transform create --name x --code 'cat > /tmp/a'"
            )
            .is_none()
        );
        assert!(extract_shell_file_write_target("cat /tmp/foo > /dev/null").is_none());
        // Filter pipelines must NOT be misclassified as pure file writes.
        assert!(
            extract_shell_file_write_target("cat /etc/hosts | grep 127 > /tmp/local_hosts.txt")
                .is_none()
        );
        // Heredoc delimiter extraction stops at `;` so `; echo ok` doesn't corrupt the delimiter.
        assert!(extract_shell_file_write_target("cat <<'EOF'; echo ok\nreturn 1;\nEOF").is_none());
        assert_eq!(
            extract_shell_file_write_target("cat > /tmp/a.js <<'EOF'; echo ok\npython3 fake\nEOF")
                .as_deref(),
            Some("/tmp/a.js")
        );

        let hint = unexecuted_shell_file_write_hint("/tmp/sim_24h.js", 2).unwrap();
        assert!(hint.contains("LOOP HINT"));
        assert!(unexecuted_shell_file_write_hint("/tmp/sim_24h.js", 3).is_some());
        // False-positive vs bypass regressions for extract_shell_file_write_target:
        assert!(extract_shell_file_write_target("cat a.csv b.csv > merged.csv").is_none());
        assert!(
            extract_shell_file_write_target(
                "cat > /tmp/run.sh <<'EOF'\necho hi\nEOF\nchmod +x /tmp/run.sh && /tmp/run.sh"
            )
            .is_none()
        );
        assert!(
            extract_shell_file_write_target(
                "cat > /tmp/run.py <<'EOF'\nprint(1)\nEOF\nenv python3 /tmp/run.py"
            )
            .is_none()
        );
        assert_eq!(
            extract_shell_file_write_target("tee << 'EOF' /tmp/out.js\nconsole.log(1)\nEOF")
                .as_deref(),
            Some("/tmp/out.js")
        );
        assert_eq!(
            extract_shell_file_write_target("tee 2>/dev/null /tmp/out2.js <<'EOF'\nx\nEOF")
                .as_deref(),
            Some("/tmp/out2.js")
        );
        assert_eq!(
            extract_shell_file_write_target(
                "echo \"=== write ===\"; cat > /tmp/sim_banner.js <<'EOF'\nreturn 1;\nEOF"
            )
            .as_deref(),
            Some("/tmp/sim_banner.js")
        );
        assert_eq!(
            extract_shell_file_write_target(
                "cat > /tmp/q.txt <<'EOF'\nhi\nEOF\necho \"err; python3 needed\""
            )
            .as_deref(),
            Some("/tmp/q.txt")
        );
        assert_eq!(
            extract_shell_file_write_target("cat <<'EOF' | tee /tmp/piped.js\nreturn 1;\nEOF")
                .as_deref(),
            Some("/tmp/piped.js")
        );
        let block = unexecuted_shell_file_write_block_message("/tmp/sim_24h_full.js", 3);
        assert!(block.starts_with(SHELL_FILE_WRITE_BLOCK_PREFIX));
        let churn = windowed_churn_loop_hint("transform create", 3, 5, true).unwrap();
        assert!(churn.contains("LOOP HINT"));
        assert!(windowed_churn_loop_hint("transform create", 4, 6, true).is_none());

        let sig_a = canonical_vision_image_set(&serde_json::json!({
            "images": [{"image": "img-b"}, {"url": "img-a"}],
            "prompt": "Check leak"
        }));
        let sig_b = canonical_vision_image_set(&serde_json::json!({
            "images": ["img-a", "img-b"],
            "prompt": "Different prompt wording"
        }));
        assert!(sig_a.is_some());
        assert_eq!(sig_a, sig_b);
        assert!(
            !sig_a.as_deref().unwrap().contains("img-a"),
            "image refs must be SHA-256 hashed so raw base64/paths are never stored as map keys"
        );
        let sig_locate = canonical_vision_image_set(&serde_json::json!({
            "images": ["img-a", "img-b"],
            "locate": "Cat Eyes"
        }));
        assert_ne!(sig_a, sig_locate);
        assert!(sig_locate.as_deref().unwrap().ends_with("|locate:cat eyes"));
        assert!(vision_same_image_repeat_block_message(1, 0, "ok").is_none());
        let blk = vision_same_image_repeat_block_message(2, 0, "cam-11 shows leak").unwrap();
        assert!(blk.contains("2 time(s)") && blk.contains("cam-11 shows leak"));
        let parallel_blk = vision_same_image_repeat_block_message(0, 2, "").unwrap();
        assert!(
            parallel_blk.contains("prior completed=0") && parallel_blk.contains("#3"),
            "parallel batch call #3 must not falsely claim already analyzed 2 times: {parallel_blk}"
        );
    }
}

/// Deduplicate accumulated tool results across multiple rounds.
///
/// Keeps the **latest** result for each (tool_name, key_arguments) combination.
/// When the same tool is called with the same arguments across rounds (LLM retrying),
/// only the latest result is kept (including a later failure). Different arguments produce separate entries.
pub(crate) fn deduplicate_tool_results(results: &[(String, String)]) -> Vec<(String, String)> {
    // Build a key from tool name + distinguishing arguments parsed from the result JSON
    let mut seen: Vec<(String, String)> = Vec::new(); // (key, dedup_key)
    let mut deduped: Vec<(String, String)> = Vec::new();

    for (name, result) in results {
        // Create a dedup key from name + result fingerprint
        let dedup_key = make_result_dedup_key(name, result);

        if let Some(pos) = seen
            .iter()
            .position(|(k, dk)| k == name && dk == &dedup_key)
        {
            // Replace with latest result
            deduped[pos] = (name.clone(), result.clone());
        } else {
            seen.push((name.clone(), dedup_key));
            deduped.push((name.clone(), result.clone()));
        }
    }

    deduped
}

/// Create a dedup key for a tool result by extracting entity identifiers.
pub(crate) fn make_result_dedup_key(name: &str, result: &str) -> String {
    // Try to extract entity IDs from the result JSON
    if let Ok(json) = serde_json::from_str::<serde_json::Value>(result) {
        if name == "shell"
            && let Some(command) = json.get("command").and_then(|v| v.as_str())
        {
            // A shell is one tool for many independent operations. Entity
            // names alone cannot distinguish a get, a history, or a list.
            return format!(
                "shell|command|{}",
                serde_json::json!([command, json.get("working_dir")])
            );
        }
        let mut key_parts = vec![name.to_string()];

        // Extract common entity identifiers
        for field in &["device_id", "metric", "agent_id", "rule_id", "id", "name"] {
            if let Some(val) = json.get(*field).and_then(|v| v.as_str()) {
                key_parts.push(val.to_string());
            }
        }

        // For device query results, also check nested data
        if let Some(data) = json.get("data")
            && let Some(obj) = data.as_object()
        {
            for field in &["device_id", "device_name"] {
                if let Some(val) = obj.get(*field).and_then(|v| v.as_str()) {
                    key_parts.push(val.to_string());
                }
            }
        }

        if key_parts.len() > 1 {
            return key_parts.join("|");
        }
        // No invocation/entity identity: only identical content is redundant.
        // Do not collapse every unkeyed JSON result into the tool name.
    }

    // Hash the complete result: late differences are still distinct evidence.
    use std::hash::{Hash, Hasher};
    let mut hash = std::collections::hash_map::DefaultHasher::new();
    result.hash(&mut hash);
    format!("{}|{:016x}", name, hash.finish())
}

/// Strip leading decorative `echo ...;` / `echo ... &&` / `echo ...\n` banner
/// prefixes when followed by another non-empty command, so `echo "=== status ==="; neomind
/// transform executions <id>` normalizes to `"transform executions"`.
pub(crate) fn strip_leading_echo_banners(mut cmd: &str) -> &str {
    loop {
        let trimmed = cmd.trim_start();
        let after_echo = match trimmed.strip_prefix("echo") {
            Some(rest) if rest.starts_with(char::is_whitespace) => rest,
            _ => return trimmed,
        };
        let bytes = after_echo.as_bytes();
        let mut i = 0usize;
        let mut in_single = false;
        let mut in_double = false;
        let mut escaped = false;
        let mut has_redir_or_pipe = false;
        let mut sep_end: Option<usize> = None;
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
                b'>' | b'|' => has_redir_or_pipe = true,
                b';' | b'\n' => {
                    sep_end = Some(i + 1);
                    break;
                }
                b'&' if i + 1 < bytes.len() && bytes[i + 1] == b'&' => {
                    sep_end = Some(i + 2);
                    break;
                }
                _ => {}
            }
            i += 1;
        }
        let Some(end_idx) = sep_end else {
            return trimmed;
        };
        if has_redir_or_pipe {
            return trimmed;
        }
        let next = after_echo[end_idx..].trim();
        if next.is_empty() {
            return trimmed;
        }
        cmd = next;
    }
}

fn extract_shell_tokens_for_identity(command: &str) -> Vec<String> {
    let mut normalized = strip_leading_echo_banners(command).to_string();
    let tokens: Vec<String> = normalized.split_whitespace().map(str::to_string).collect();
    // Unwrap `sh -c '…'` / `/bin/bash -c "…"` so the key reflects the INNER
    // command — otherwise every wrapped host call collapses to the same key
    // and a legitimate diagnostic sequence (ping, curl, ps, df) would trip
    // the streak detector.
    if tokens.len() >= 3
        && (tokens[0].ends_with("sh") || tokens[0].ends_with("bash"))
        && tokens[1] == "-c"
    {
        let inner: String = tokens[2..].join(" ");
        let trimmed = inner.trim_matches(|c| c == '\'' || c == '"');
        normalized = strip_leading_echo_banners(trimmed).to_string();
    }
    let tokens: Vec<String> = normalized.split_whitespace().map(str::to_string).collect();
    let start = tokens.iter().position(|t| !t.contains('=')).unwrap_or(0);
    if start > 0 && start < tokens.len() {
        let rest_joined = tokens[start..].join(" ");
        let after_env = strip_leading_echo_banners(&rest_joined);
        return after_env.split_whitespace().map(str::to_string).collect();
    }
    tokens[start..].to_vec()
}

/// Whether `command` invokes the `neomind` CLI even when prefixed by decorative
/// `echo ...;` banners, `sh -c '...'`, or leading `KEY=VAL` env assignments.
pub(crate) fn is_neomind_cli_command(command: &str) -> bool {
    let tokens = extract_shell_tokens_for_identity(command);
    tokens
        .first()
        .is_some_and(|t| t == "neomind" || t.ends_with("/neomind"))
}

/// Normalize a shell command to a similarity key: for `neomind <domain>
/// <action> …` that is `<domain> <action>` (binary name skipped); for any
/// other command the first two whitespace tokens. Arguments are ignored —
/// the loops we want to catch retry the same operation with argument
/// variations (`agent create --name probe-two`, `--name probe-two --watch …`).
pub(crate) fn command_similarity_key(command: &str) -> String {
    let tokens = extract_shell_tokens_for_identity(command);
    // For `neomind` commands the identity is <domain> <action> — skip the
    // binary name; the action is the token right after the domain (if that
    // token is a flag there is no action: `message --recipient X` keys as
    // just "message"). For host commands flags ARE part of the operation
    // (`curl -s` vs `curl -X POST`), so take tokens verbatim.
    if tokens
        .first()
        .is_some_and(|t| t.ends_with("/neomind") || t == "neomind")
    {
        let rest = &tokens[1..];
        let domain = rest
            .first()
            .map(|t| t.to_ascii_lowercase())
            .unwrap_or_default();
        let action = rest
            .get(1)
            .filter(|t| !t.starts_with('-'))
            .map(|t| t.to_ascii_lowercase());
        match action {
            Some(a) if !domain.is_empty() => format!("{domain} {a}"),
            _ => domain,
        }
    } else {
        let parts: Vec<String> = tokens
            .iter()
            .take(2)
            .map(|t| {
                t.trim_matches(|c| c == '"' || c == '\'')
                    .to_ascii_lowercase()
            })
            .collect();
        parts.join(" ")
    }
}

/// Detect a trailing run of similar shell commands. Returns
/// `Some((key, streak))` when the last `LOOP_STREAK_THRESHOLD` executed
/// commands share the same similarity key — the signature of an agent
/// circling without converging (observed in the 2026-08-17 eval: 9–15
/// consecutive rounds of `agent create …` variants at low temperature).
pub(crate) const LOOP_STREAK_THRESHOLD: usize = 4;

pub(crate) fn similar_command_streak(
    commands: &std::collections::VecDeque<String>,
) -> Option<(String, usize)> {
    if commands.len() < LOOP_STREAK_THRESHOLD {
        return None;
    }
    let last_key = command_similarity_key(commands.back()?);
    if last_key.is_empty() || is_window_churn_exempt(&last_key) {
        return None;
    }
    let streak = commands
        .iter()
        .rev()
        .map(|c| command_similarity_key(c))
        .take_while(|k| k == &last_key)
        .count();
    if streak >= LOOP_STREAK_THRESHOLD {
        Some((last_key, streak))
    } else {
        None
    }
}

pub(crate) const WINDOW_CHURN_SIZE: usize = 10;
pub(crate) const WINDOW_CHURN_THRESHOLD: usize = 3;

/// Read-only inspection and multi-point telemetry ingestion commands that may
/// legitimately recur many times within a 10-command window.
pub(crate) fn is_window_churn_exempt(key: &str) -> bool {
    matches!(
        key,
        "device write-metric"
            | "device get"
            | "device latest"
            | "device history"
            | "widget get"
            | "dashboard get"
            | "rule get"
            | "agent get"
            | "extension get"
            | "transform get"
            | "push get"
            | "connector get"
            | "message get"
    )
}

pub(crate) fn is_multi_resource_create_key(key: &str) -> bool {
    matches!(
        key,
        "device create"
            | "rule create"
            | "widget create"
            | "dashboard create"
            | "agent create"
            | "push create"
            | "connector create"
    )
}

/// Detect interleaved command churn across a trailing window of up to
/// `WINDOW_CHURN_SIZE` shell commands (e.g. `transform create` →
/// `transform executions` → `cat > /tmp/...` → `transform create` ...).
/// Only triggers when the matching calls are NOT all strictly consecutive at
/// the tail so `similar_command_streak` and this detector never double-fire.
pub(crate) fn windowed_command_churn(
    commands: &std::collections::VecDeque<String>,
) -> Option<(String, usize, usize)> {
    if commands.len() < WINDOW_CHURN_THRESHOLD {
        return None;
    }
    let last_key = command_similarity_key(commands.back()?);
    if last_key.is_empty() || is_window_churn_exempt(&last_key) {
        return None;
    }
    let window_len = commands.len().min(WINDOW_CHURN_SIZE);
    let skip = commands.len() - window_len;
    let count = commands
        .iter()
        .skip(skip)
        .filter(|c| command_similarity_key(c) == last_key)
        .count();
    if count < WINDOW_CHURN_THRESHOLD {
        return None;
    }
    let trailing_streak = commands
        .iter()
        .skip(skip)
        .rev()
        .take_while(|c| command_similarity_key(c) == last_key)
        .count();
    if trailing_streak < count {
        Some((last_key, count, window_len))
    } else {
        None
    }
}

pub(crate) const MAX_WEB_SEARCH_CALLS_PER_TURN: usize = 4;
pub(crate) const MAX_CONSECUTIVE_WEB_SEARCH_FAILURES: usize = 2;
const WEB_SEARCH_SIMILAR_MIN_PRIOR: usize = 2;
const WEB_SEARCH_SIMILAR_JACCARD_THRESHOLD: f64 = 0.65;

fn query_similarity_tokens(query: &str) -> std::collections::HashSet<String> {
    let mut tokens = std::collections::HashSet::new();
    let lower = query.trim().to_lowercase();
    let mut ascii_buf = String::new();
    let mut cjk_chars: Vec<char> = Vec::new();

    for ch in lower.chars() {
        if ch.is_ascii_alphanumeric() {
            if !cjk_chars.is_empty() {
                flush_cjk_tokens(&mut cjk_chars, &mut tokens);
            }
            ascii_buf.push(ch);
        } else {
            if !ascii_buf.is_empty() {
                tokens.insert(std::mem::take(&mut ascii_buf));
            }
            if !ch.is_whitespace() && !ch.is_ascii_punctuation() && ch.is_alphanumeric() {
                cjk_chars.push(ch);
            } else if !cjk_chars.is_empty() {
                flush_cjk_tokens(&mut cjk_chars, &mut tokens);
            }
        }
    }
    if !ascii_buf.is_empty() {
        tokens.insert(ascii_buf);
    }
    if !cjk_chars.is_empty() {
        flush_cjk_tokens(&mut cjk_chars, &mut tokens);
    }
    tokens
}

fn flush_cjk_tokens(chars: &mut Vec<char>, tokens: &mut std::collections::HashSet<String>) {
    if chars.len() == 1 {
        tokens.insert(chars[0].to_string());
    } else {
        for win in chars.windows(2) {
            let mut s = String::with_capacity(8);
            s.push(win[0]);
            s.push(win[1]);
            tokens.insert(s);
        }
    }
    chars.clear();
}

fn jaccard_similarity(
    a: &std::collections::HashSet<String>,
    b: &std::collections::HashSet<String>,
) -> f64 {
    if a.is_empty() && b.is_empty() {
        return 1.0;
    }
    if a.is_empty() || b.is_empty() {
        return 0.0;
    }
    let inter = a.iter().filter(|t| b.contains(*t)).count();
    let union = a.len() + b.len() - inter;
    if union == 0 {
        0.0
    } else {
        inter as f64 / union as f64
    }
}

/// Reason the per-turn `web_search` circuit breaker tripped.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum WebSearchTripReason {
    ConsecutiveFailures(usize),
    TurnLimit,
    NearDuplicate,
}

/// Per-turn circuit breaker for `web_search` to prevent degraded search
/// engines from triggering endless query-reformulation loops.
#[derive(Debug, Default)]
pub(crate) struct WebSearchTurnTracker {
    pub total_calls: usize,
    pub consecutive_failures: usize,
    pub tripped: bool,
    pub trip_reason: Option<WebSearchTripReason>,
    prior_query_tokens: Vec<std::collections::HashSet<String>>,
}

impl WebSearchTurnTracker {
    pub fn new() -> Self {
        Self::default()
    }

    fn format_trip_message(&self) -> String {
        match self.trip_reason {
            Some(WebSearchTripReason::ConsecutiveFailures(n)) => {
                format!(
                    "web_search circuit breaker tripped after {n} consecutive failed/unusable searches this turn. Stop searching or rewriting queries and either answer from existing context or report honestly that search results are unavailable."
                )
            }
            Some(WebSearchTripReason::TurnLimit) => {
                format!(
                    "Per-turn web_search limit ({}) reached. Stop calling web_search and summarize what was already retrieved or state what could not be verified.",
                    MAX_WEB_SEARCH_CALLS_PER_TURN
                )
            }
            Some(WebSearchTripReason::NearDuplicate) => {
                "Blocked near-duplicate web_search reformulation after multiple attempts this turn. Answer using the context already gathered or explain that relevant results were not found.".to_string()
            }
            None => {
                "web_search circuit breaker tripped this turn. Stop searching and answer from existing context.".to_string()
            }
        }
    }

    /// Reserve one `web_search` execution slot for this turn or return a
    /// circuit-breaker message telling the model to stop retrying searches.
    pub fn check_and_reserve(&mut self, query: &str) -> Result<(), String> {
        if self.tripped {
            return Err(self.format_trip_message());
        }
        if self.consecutive_failures >= MAX_CONSECUTIVE_WEB_SEARCH_FAILURES {
            self.tripped = true;
            self.trip_reason
                .get_or_insert(WebSearchTripReason::ConsecutiveFailures(
                    self.consecutive_failures,
                ));
            return Err(self.format_trip_message());
        }
        if self.total_calls >= MAX_WEB_SEARCH_CALLS_PER_TURN {
            self.tripped = true;
            self.trip_reason
                .get_or_insert(WebSearchTripReason::TurnLimit);
            return Err(self.format_trip_message());
        }
        let tokens = query_similarity_tokens(query);
        if self.prior_query_tokens.len() >= WEB_SEARCH_SIMILAR_MIN_PRIOR
            && self.prior_query_tokens.iter().any(|prev| {
                jaccard_similarity(prev, &tokens) >= WEB_SEARCH_SIMILAR_JACCARD_THRESHOLD
            })
        {
            self.tripped = true;
            self.trip_reason
                .get_or_insert(WebSearchTripReason::NearDuplicate);
            return Err(self.format_trip_message());
        }
        self.total_calls += 1;
        self.prior_query_tokens.push(tokens);
        Ok(())
    }

    pub fn record_outcome(&mut self, usable_success: bool) {
        if self.tripped {
            return;
        }
        if usable_success {
            self.consecutive_failures = 0;
        } else {
            self.consecutive_failures += 1;
            if self.consecutive_failures >= MAX_CONSECUTIVE_WEB_SEARCH_FAILURES {
                self.tripped = true;
                self.trip_reason = Some(WebSearchTripReason::ConsecutiveFailures(
                    self.consecutive_failures,
                ));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_dedup_keeps_latest() {
        let results = vec![
            (
                "shell".to_string(),
                r#"{"device_id":"d1","status":"ok"}"#.to_string(),
            ),
            (
                "shell".to_string(),
                r#"{"device_id":"d1","status":"updated"}"#.to_string(),
            ),
        ];
        let deduped = deduplicate_tool_results(&results);
        assert_eq!(deduped.len(), 1);
        assert!(deduped[0].1.contains("updated"));
    }

    #[test]
    fn test_dedup_different_entities_kept() {
        let results = vec![
            (
                "shell".to_string(),
                r#"{"device_id":"d1","value":1}"#.to_string(),
            ),
            (
                "shell".to_string(),
                r#"{"device_id":"d2","value":2}"#.to_string(),
            ),
        ];
        let deduped = deduplicate_tool_results(&results);
        assert_eq!(deduped.len(), 2);
    }

    #[test]
    fn test_dedup_key_json_extraction() {
        let key = make_result_dedup_key("shell", r#"{"device_id":"sensor1","status":"ok"}"#);
        assert!(key.contains("shell"));
        assert!(key.contains("sensor1"));
    }

    #[test]
    fn test_dedup_key_fallback_for_non_json() {
        let key = make_result_dedup_key("shell", "not json at all");
        assert!(key.starts_with("shell|"));
    }

    #[test]
    fn test_similarity_key_neomind_domain_action() {
        assert_eq!(
            command_similarity_key("neomind agent create --name probe-two --watch sensor-001"),
            "agent create"
        );
        assert_eq!(
            command_similarity_key("neomind message --recipient demo-agent --content 'x'"),
            "message"
        );
        assert_eq!(
            command_similarity_key("/bin/sh -c 'curl -s localhost:9375/api/health'"),
            "curl -s"
        );
    }

    #[test]
    fn test_streak_detects_arg_variation_loop() {
        use std::collections::VecDeque;
        let mut cmds: VecDeque<String> = VecDeque::new();
        cmds.push_back("neomind device list".into());
        cmds.push_back("neomind agent create --name probe-two".into());
        cmds.push_back("neomind agent create --name probe-two --watch sensor-001".into());
        cmds.push_back("neomind agent create --name probe-two --prompt \"Watch\"".into());
        // 3 similar trailing commands < threshold 4 → no streak yet
        assert!(similar_command_streak(&cmds).is_none());
        cmds.push_back("neomind agent create --name x --schedule-type event".into());
        let (key, streak) = similar_command_streak(&cmds).expect("streak of 4");
        assert_eq!(key, "agent create");
        assert_eq!(streak, 4);
    }

    #[test]
    fn test_streak_broken_by_different_command() {
        use std::collections::VecDeque;
        let mut cmds: VecDeque<String> = VecDeque::new();
        for c in [
            "neomind agent create --name a",
            "neomind agent create --name b",
            "neomind rule list",
        ] {
            cmds.push_back(c.into());
        }
        cmds.push_back("neomind agent create --name c".into());
        cmds.push_back("neomind agent create --name d".into());
        // trailing streak is only 2 (broken in the middle) → None
        assert!(similar_command_streak(&cmds).is_none());
    }

    #[test]
    fn test_echo_banner_prefix_stripped_in_similarity_key() {
        assert_eq!(
            command_similarity_key(
                "echo \"=== transform executions ===\"; neomind transform executions 246fd54a-eb91 2>&1 | head -120"
            ),
            "transform executions"
        );
        assert_eq!(
            command_similarity_key("echo \"=== step 1 ===\" && echo 'sub'; neomind device list"),
            "device list"
        );
        // Standalone echo without following command must keep echo identity.
        assert!(command_similarity_key("echo \"hello; world\"").starts_with("echo"));
    }

    #[test]
    fn test_is_neomind_cli_command_handles_banners_and_env_prefixes() {
        assert!(is_neomind_cli_command(
            "echo \"=== check ===\"; neomind transform list"
        ));
        assert!(is_neomind_cli_command("FOO=1 neomind device list"));
        assert!(is_neomind_cli_command("/bin/sh -c 'neomind rule list'"));
        assert!(!is_neomind_cli_command("python3 script.py"));
        assert!(!is_neomind_cli_command("echo \"neomind device list\""));
    }

    #[test]
    fn test_windowed_command_churn_catches_interleaved_and_exempts_write_metric() {
        use std::collections::VecDeque;
        let mut cmds: VecDeque<String> = VecDeque::new();
        for c in [
            "neomind transform create --name a --scope global --code 'return 1'",
            "neomind transform executions id1",
            "neomind transform create --name b --scope global --code 'return 2'",
            "cat > /tmp/sim.js <<'EOF'\nreturn 1;\nEOF",
            "neomind transform create --name c --scope global --code 'return 3'",
        ] {
            cmds.push_back(c.into());
        }
        let (key, count, win) = windowed_command_churn(&cmds).expect("interleaved churn");
        assert_eq!(key, "transform create");
        assert_eq!(count, 3);
        assert_eq!(win, 5);

        // Strictly consecutive commands do NOT trigger windowed_command_churn (streak handles those).
        let mut consec: VecDeque<String> = VecDeque::new();
        for n in ["a", "b", "c", "d"] {
            consec.push_back(format!("neomind agent create --name {n}"));
        }
        assert!(windowed_command_churn(&consec).is_none());

        // Legitimate 24x write-metric simulation interleaved with device get is exempt.
        let mut sim: VecDeque<String> = VecDeque::new();
        for i in 0..8 {
            sim.push_back(format!(
                "neomind device write-metric vth_living --data '{{\"temperature\":24.{i}}}'"
            ));
            sim.push_back("neomind device get vth_living".into());
        }
        assert!(windowed_command_churn(&sim).is_none());

        // Consecutive write-metric backfill must NOT trip similar_command_streak.
        let mut backfill: VecDeque<String> = VecDeque::new();
        for i in 0..6 {
            backfill.push_back(format!(
                "neomind device write-metric vth_living --data '{{\"temperature\":24.{i}}}' --timestamp {}",
                1700000000000_i64 + i * 60_000
            ));
        }
        assert!(similar_command_streak(&backfill).is_none());

        // Multiline echo banner, wrapped echo banner, and env+echo must still normalize.
        assert_eq!(
            command_similarity_key("echo \"=== status ===\"\nneomind transform executions t1"),
            "transform executions"
        );
        assert!(is_neomind_cli_command(
            "sh -c 'echo hi; neomind device list'"
        ));
        assert!(is_neomind_cli_command("FOO=1 echo hi; neomind rule list"));
    }
}

#[cfg(test)]
mod invocation_evidence_tests {
    use super::*;

    fn result(command: &str, stdout: &str, code: i32) -> (String, String) {
        (
            "shell".into(),
            serde_json::json!({"command":command,"stdout":stdout,"exit_code":code}).to_string(),
        )
    }

    #[test]
    fn distinct_commands_survive_and_retry_keeps_the_latest_outcome() {
        let list = result("neomind device list", "one device", 0);
        let get = result("neomind device get d1", "device details", 0);
        let latest = result("neomind device list", "permission denied", 3);
        let deduped = deduplicate_tool_results(&[list, get.clone(), latest.clone()]);
        assert_eq!(deduped.len(), 2);
        assert!(deduped.contains(&get));
        assert!(deduped.contains(&latest));
    }

    #[test]
    fn identical_commands_in_different_directories_are_distinct() {
        let rows: Vec<_> = ["/tmp/one", "/tmp/two"]
            .iter()
            .map(|dir| {
                (
                    "shell".into(),
                    serde_json::json!({"command":"cat status.json","working_dir":dir,"stdout":dir})
                        .to_string(),
                )
            })
            .collect();
        assert_eq!(deduplicate_tool_results(&rows), rows);
    }

    #[test]
    fn unkeyed_json_and_late_text_differences_are_preserved() {
        let prefix = "same evidence ".repeat(30);
        for bodies in [
            vec!["{\"total\":1}".to_string(), "{\"total\":2}".to_string()],
            vec![format!("{} first", prefix), format!("{} second", prefix)],
        ] {
            let a = ("shell".into(), bodies[0].clone());
            let b = ("shell".into(), bodies[1].clone());
            assert_eq!(
                deduplicate_tool_results(&[a.clone(), b.clone(), a.clone()]),
                vec![a, b]
            );
        }
    }
}

#[cfg(test)]
mod web_search_tracker_tests {
    use super::*;

    #[test]
    fn tracker_trips_after_two_consecutive_failures() {
        let mut tracker = WebSearchTurnTracker::new();
        assert!(tracker.check_and_reserve("query one").is_ok());
        tracker.record_outcome(false);
        assert!(!tracker.tripped);

        assert!(
            tracker
                .check_and_reserve("completely different two")
                .is_ok()
        );
        tracker.record_outcome(false);
        assert!(tracker.tripped);

        let err = tracker.check_and_reserve("third query").unwrap_err();
        assert!(err.contains("circuit breaker tripped"));
        assert!(!err.chars().any(|c| matches!(c, '\u{4e00}'..='\u{9fff}')));
    }

    #[test]
    fn tracker_blocks_similar_reformulations_after_two_prior_calls() {
        let mut tracker = WebSearchTurnTracker::new();
        assert!(tracker.check_and_reserve("today top AI news 2026").is_ok());
        tracker.record_outcome(true);
        assert!(
            tracker
                .check_and_reserve("latest semiconductor earnings")
                .is_ok()
        );
        tracker.record_outcome(true);

        let err = tracker
            .check_and_reserve("today top AI news 2026 summary")
            .unwrap_err();
        assert!(err.contains("near-duplicate"));
        assert!(tracker.tripped);
    }

    #[test]
    fn tracker_enforces_hard_cap_for_distinct_queries() {
        let mut tracker = WebSearchTurnTracker::new();
        for q in [
            "beijing weather",
            "shanghai traffic",
            "shenzhen flights",
            "hangzhou hotels",
        ] {
            assert!(tracker.check_and_reserve(q).is_ok());
            tracker.record_outcome(true);
        }
        let err = tracker.check_and_reserve("guangzhou food").unwrap_err();
        assert!(err.contains("Per-turn web_search limit"));
        assert!(tracker.tripped);
        // Repeated check after cap must keep reporting TurnLimit, never "0 consecutive failed".
        let err_again = tracker.check_and_reserve("hangzhou food").unwrap_err();
        assert!(err_again.contains("Per-turn web_search limit"));
        assert!(
            !err_again
                .chars()
                .any(|c| matches!(c, '\u{4e00}'..='\u{9fff}'))
        );
        assert!(!err_again.contains("consecutive failed"));
    }

    #[test]
    fn tracker_preserves_failure_reason_if_late_parallel_call_succeeds() {
        let mut tracker = WebSearchTurnTracker::new();
        assert!(tracker.check_and_reserve("alpha topic").is_ok());
        assert!(tracker.check_and_reserve("beta topic").is_ok());
        assert!(tracker.check_and_reserve("gamma topic").is_ok());
        tracker.record_outcome(false);
        tracker.record_outcome(false);
        assert!(tracker.tripped);
        tracker.record_outcome(true);
        let msg = tracker.check_and_reserve("delta topic").unwrap_err();
        assert!(msg.contains("after 2 consecutive"));
    }

    #[test]
    fn device_latest_is_exempt_from_churn_and_cd_host_cmds_share_key() {
        assert!(is_window_churn_exempt("device latest"));
        let cmds: std::collections::VecDeque<String> = [
            "neomind device latest 200505",
            "neomind device latest 79A22D",
            "neomind device latest 200501",
            "neomind device latest 200503",
        ]
        .into_iter()
        .map(String::from)
        .collect();
        assert!(similar_command_streak(&cmds).is_none());
        assert!(windowed_command_churn(&cmds).is_none());

        assert_eq!(
            command_similarity_key(
                "cd \"/var/lib/neomind/data/images/200501/image_data\" && mkdir -p /tmp/200501"
            ),
            command_similarity_key(
                "cd /var/lib/neomind/data/images/200501/image_data && rm -rf /tmp/200501"
            )
        );
    }
}

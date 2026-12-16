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

/// Normalize a shell command to a similarity key: for `neomind <domain>
/// <action> …` that is `<domain> <action>` (binary name skipped); for any
/// other command the first two whitespace tokens. Arguments are ignored —
/// the loops we want to catch retry the same operation with argument
/// variations (`agent create --name probe-two`, `--name probe-two --watch …`).
pub(crate) fn command_similarity_key(command: &str) -> String {
    let mut tokens: Vec<String> = command.split_whitespace().map(str::to_string).collect();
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
        tokens = trimmed.split_whitespace().map(str::to_string).collect();
    }
    let start = tokens.iter().position(|t| !t.contains('=')).unwrap_or(0);
    let tokens = &tokens[start..];
    // For `neomind` commands the identity is <domain> <action> — skip the
    // binary name; the action is the token right after the domain (if that
    // token is a flag there is no action: `message --recipient X` keys as
    // just "message"). For host commands flags ARE part of the operation
    // (`curl -s` vs `curl -X POST`), so take tokens verbatim.
    if tokens
        .first()
        .is_some_and(|t| t.ends_with("neomind") || t == "neomind")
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
        tokens
            .iter()
            .take(2)
            .map(|t| t.to_ascii_lowercase())
            .collect::<Vec<_>>()
            .join(" ")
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
    if last_key.is_empty() {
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

    fn format_trip_message(&self, prefers_chinese: bool) -> String {
        match self.trip_reason {
            Some(WebSearchTripReason::ConsecutiveFailures(n)) => {
                if prefers_chinese {
                    format!(
                        "本轮 web_search 连续 {n} 次未获得有效结果，搜索熔断器已触发。请停止继续搜索或改写查询，直接基于已有结果回答，或如实向用户说明当前搜索结果不可用。"
                    )
                } else {
                    format!(
                        "web_search circuit breaker tripped after {n} consecutive failed/unusable searches this turn. Stop searching or rewriting queries and either answer from existing context or report honestly that search results are unavailable."
                    )
                }
            }
            Some(WebSearchTripReason::TurnLimit) => {
                if prefers_chinese {
                    format!(
                        "本轮 web_search 调用已达上限（{} 次）。请停止继续搜索，直接整合已获取的结果回答，或说明缺失的信息。",
                        MAX_WEB_SEARCH_CALLS_PER_TURN
                    )
                } else {
                    format!(
                        "Per-turn web_search limit ({}) reached. Stop calling web_search and summarize what was already retrieved or state what could not be verified.",
                        MAX_WEB_SEARCH_CALLS_PER_TURN
                    )
                }
            }
            Some(WebSearchTripReason::NearDuplicate) => {
                if prefers_chinese {
                    "检测到连续发起高度相似的 web_search 查询，已阻断重复搜索。请直接使用现有上下文作答，或如实说明搜索未返回相关结果。".to_string()
                } else {
                    "Blocked near-duplicate web_search reformulation after multiple attempts this turn. Answer using the context already gathered or explain that relevant results were not found.".to_string()
                }
            }
            None => {
                if prefers_chinese {
                    "本轮 web_search 熔断器已触发，请停止继续搜索并基于现有上下文作答。".to_string()
                } else {
                    "web_search circuit breaker tripped this turn. Stop searching and answer from existing context.".to_string()
                }
            }
        }
    }

    /// Reserve one `web_search` execution slot for this turn or return a
    /// circuit-breaker message telling the model to stop retrying searches.
    pub fn check_and_reserve(&mut self, query: &str, prefers_chinese: bool) -> Result<(), String> {
        if self.tripped {
            return Err(self.format_trip_message(prefers_chinese));
        }
        if self.consecutive_failures >= MAX_CONSECUTIVE_WEB_SEARCH_FAILURES {
            self.tripped = true;
            self.trip_reason
                .get_or_insert(WebSearchTripReason::ConsecutiveFailures(
                    self.consecutive_failures,
                ));
            return Err(self.format_trip_message(prefers_chinese));
        }
        if self.total_calls >= MAX_WEB_SEARCH_CALLS_PER_TURN {
            self.tripped = true;
            self.trip_reason
                .get_or_insert(WebSearchTripReason::TurnLimit);
            return Err(self.format_trip_message(prefers_chinese));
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
            return Err(self.format_trip_message(prefers_chinese));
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
        assert!(tracker.check_and_reserve("query one", false).is_ok());
        tracker.record_outcome(false);
        assert!(!tracker.tripped);

        assert!(
            tracker
                .check_and_reserve("completely different two", false)
                .is_ok()
        );
        tracker.record_outcome(false);
        assert!(tracker.tripped);

        let err = tracker.check_and_reserve("third query", true).unwrap_err();
        assert!(err.contains("熔断器已触发"));
    }

    #[test]
    fn tracker_blocks_similar_reformulations_after_two_prior_calls() {
        let mut tracker = WebSearchTurnTracker::new();
        assert!(
            tracker
                .check_and_reserve("today top AI news 2026", false)
                .is_ok()
        );
        tracker.record_outcome(true);
        assert!(
            tracker
                .check_and_reserve("latest semiconductor earnings", false)
                .is_ok()
        );
        tracker.record_outcome(true);

        let err = tracker
            .check_and_reserve("today top AI news 2026 summary", false)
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
            assert!(tracker.check_and_reserve(q, false).is_ok());
            tracker.record_outcome(true);
        }
        let err = tracker
            .check_and_reserve("guangzhou food", false)
            .unwrap_err();
        assert!(err.contains("Per-turn web_search limit"));
        assert!(tracker.tripped);
        // Repeated check after cap must keep reporting TurnLimit, never "0 consecutive failed".
        let err_again = tracker
            .check_and_reserve("hangzhou food", true)
            .unwrap_err();
        assert!(err_again.contains("已达上限"));
        assert!(!err_again.contains("连续 0 次"));
    }

    #[test]
    fn tracker_preserves_failure_reason_if_late_parallel_call_succeeds() {
        let mut tracker = WebSearchTurnTracker::new();
        assert!(tracker.check_and_reserve("alpha topic", false).is_ok());
        assert!(tracker.check_and_reserve("beta topic", false).is_ok());
        assert!(tracker.check_and_reserve("gamma topic", false).is_ok());
        tracker.record_outcome(false);
        tracker.record_outcome(false);
        assert!(tracker.tripped);
        tracker.record_outcome(true);
        let msg = tracker.check_and_reserve("delta topic", false).unwrap_err();
        assert!(msg.contains("after 2 consecutive"));
    }
}

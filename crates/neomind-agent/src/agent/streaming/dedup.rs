//! Tool-result deduplication and per-turn `web_search` circuit breaker.

use std::collections::HashSet;
use std::hash::{Hash, Hasher};

/// Deduplicate accumulated tool results across multiple rounds, keeping the
/// latest result for each `(tool_name, key_arguments)` combination.
pub(crate) fn deduplicate_tool_results(results: &[(String, String)]) -> Vec<(String, String)> {
    let mut seen: Vec<(String, String)> = Vec::new();
    let mut deduped: Vec<(String, String)> = Vec::new();

    for (name, result) in results {
        let dedup_key = make_result_dedup_key(name, result);
        if let Some(pos) = seen
            .iter()
            .position(|(k, dk)| k == name && dk == &dedup_key)
        {
            deduped[pos] = (name.clone(), result.clone());
        } else {
            seen.push((name.clone(), dedup_key));
            deduped.push((name.clone(), result.clone()));
        }
    }
    deduped
}

/// Create a dedup key for a tool result by extracting canonical command or entity ids.
pub(crate) fn make_result_dedup_key(name: &str, result: &str) -> String {
    if let Ok(json) = serde_json::from_str::<serde_json::Value>(result) {
        if name == "shell"
            && let Some(command) = json.get("command").and_then(|v| v.as_str())
        {
            return format!(
                "shell|command|{}",
                serde_json::json!([command, json.get("working_dir")])
            );
        }
        let mut key_parts = vec![name.to_string()];
        for field in &["device_id", "metric", "agent_id", "rule_id", "id", "name"] {
            if let Some(val) = json.get(*field).and_then(|v| v.as_str()) {
                key_parts.push(val.to_string());
            }
        }
        if let Some(data) = json.get("data").and_then(|v| v.as_object()) {
            for field in &["device_id", "device_name"] {
                if let Some(val) = data.get(*field).and_then(|v| v.as_str()) {
                    key_parts.push(val.to_string());
                }
            }
        }
        if key_parts.len() > 1 {
            return key_parts.join("|");
        }
    }

    let mut hash = std::collections::hash_map::DefaultHasher::new();
    result.hash(&mut hash);
    format!("{name}|{:016x}", hash.finish())
}

pub(crate) const MAX_WEB_SEARCH_CALLS_PER_TURN: usize = 4;
pub(crate) const MAX_CONSECUTIVE_WEB_SEARCH_FAILURES: usize = 2;
const WEB_SEARCH_SIMILAR_MIN_PRIOR: usize = 2;
const WEB_SEARCH_SIMILAR_JACCARD_THRESHOLD: f64 = 0.65;

fn query_similarity_tokens(query: &str) -> HashSet<String> {
    let mut tokens = HashSet::new();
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

fn flush_cjk_tokens(chars: &mut Vec<char>, tokens: &mut HashSet<String>) {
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

fn jaccard_similarity(a: &HashSet<String>, b: &HashSet<String>) -> f64 {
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

/// Per-turn circuit breaker for `web_search` to prevent endless query-reformulation loops.
#[derive(Debug, Default)]
pub(crate) struct WebSearchTurnTracker {
    pub total_calls: usize,
    pub consecutive_failures: usize,
    pub tripped: bool,
    pub trip_reason: Option<WebSearchTripReason>,
    prior_query_tokens: Vec<HashSet<String>>,
}

impl WebSearchTurnTracker {
    pub fn new() -> Self {
        Self::default()
    }

    fn format_trip_message(&self) -> String {
        match self.trip_reason {
            Some(WebSearchTripReason::ConsecutiveFailures(n)) => format!(
                "web_search circuit breaker tripped after {n} consecutive failed/unusable searches this turn. Stop searching or rewriting queries and either answer from existing context or report honestly that search results are unavailable."
            ),
            Some(WebSearchTripReason::TurnLimit) => format!(
                "Per-turn web_search limit ({MAX_WEB_SEARCH_CALLS_PER_TURN}) reached. Stop calling web_search and summarize what was already retrieved or state what could not be verified."
            ),
            Some(WebSearchTripReason::NearDuplicate) => {
                "Blocked near-duplicate web_search reformulation after multiple attempts this turn. Answer using the context already gathered or explain that relevant results were not found.".to_string()
            }
            None => "web_search circuit breaker tripped this turn. Stop searching and answer from existing context.".to_string(),
        }
    }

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
    fn dedup_keeps_latest_and_distinguishes_entities() {
        let same = vec![
            (
                "shell".to_string(),
                r#"{"device_id":"d1","status":"ok"}"#.to_string(),
            ),
            (
                "shell".to_string(),
                r#"{"device_id":"d1","status":"updated"}"#.to_string(),
            ),
        ];
        let out = deduplicate_tool_results(&same);
        assert_eq!(out.len(), 1);
        assert!(out[0].1.contains("updated"));

        let diff = vec![
            (
                "shell".to_string(),
                r#"{"device_id":"d1","value":1}"#.to_string(),
            ),
            (
                "shell".to_string(),
                r#"{"device_id":"d2","value":2}"#.to_string(),
            ),
        ];
        assert_eq!(deduplicate_tool_results(&diff).len(), 2);
    }

    #[test]
    fn web_search_tracker_caps_and_deduplicates_queries() {
        let mut tracker = WebSearchTurnTracker::new();
        assert!(tracker.check_and_reserve("xiamen hospital").is_ok());
        tracker.record_outcome(false);
        assert!(tracker.check_and_reserve("amoy hospital").is_ok());
        tracker.record_outcome(false);
        assert!(tracker.check_and_reserve("third try").is_err());
        assert!(tracker.tripped);
    }
}

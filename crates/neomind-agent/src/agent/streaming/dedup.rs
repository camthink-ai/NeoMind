//! Tool-result deduplication and per-turn `web_search`/`web_fetch` circuit breakers.

use std::collections::{HashMap, HashSet};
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

pub(crate) const MAX_WEB_FETCH_PER_URL: usize = 2;

/// Normalize a URL for per-turn duplicate `web_fetch` detection.
///
/// Trims whitespace, strips `#fragment`, lowercases scheme and host (before the
/// first `/` or `?` after `://`), keeps path + query intact, and drops a
/// trailing `/` only when there is no query string and the path is longer than `"/"`.
pub(crate) fn normalize_fetch_url(raw: &str) -> String {
    let trimmed = raw.trim();
    let without_frag = match trimmed.split_once('#') {
        Some((before, _)) => before,
        None => trimmed,
    };
    let normalized = if let Some((scheme, rest)) = without_frag.split_once("://") {
        let host_end = rest.find(['/', '?']).unwrap_or(rest.len());
        let (host, tail) = rest.split_at(host_end);
        format!(
            "{}://{}{}",
            scheme.to_ascii_lowercase(),
            host.to_ascii_lowercase(),
            tail
        )
    } else {
        without_frag.to_string()
    };
    let has_query = normalized.contains('?');
    if !has_query {
        let path_start = normalized
            .find("://")
            .map(|i| normalized[i + 3..].find('/').map(|j| i + 3 + j))
            .unwrap_or_else(|| normalized.find('/'));
        if let Some(ps) = path_start {
            let path = &normalized[ps..];
            if path.len() > 1 && path.ends_with('/') {
                return normalized[..normalized.len() - 1].to_string();
            }
        }
    }
    normalized
}

fn normalize_fetch_format(format: &str) -> String {
    let fmt = format.trim().to_ascii_lowercase();
    if fmt.is_empty() {
        "text".to_string()
    } else {
        fmt
    }
}

/// Per-turn circuit breaker for `web_fetch` to stop repeated fetches of the same URL.
#[derive(Debug, Default)]
pub(crate) struct WebFetchTurnTracker {
    url_counts: HashMap<String, usize>,
    succeeded_pairs: HashSet<(String, String)>,
    pub tripped: bool,
}

impl WebFetchTurnTracker {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn check_and_reserve(&mut self, url: &str, format: &str) -> Result<(), String> {
        if url.trim().is_empty() {
            return Ok(());
        }
        let norm_url = normalize_fetch_url(url);
        let norm_fmt = normalize_fetch_format(format);
        if self
            .succeeded_pairs
            .contains(&(norm_url.clone(), norm_fmt.clone()))
        {
            self.tripped = true;
            return Err(format!(
                "This exact URL ({norm_url}) with format '{norm_fmt}' was already fetched successfully in this turn. Answer using the content already retrieved instead of re-fetching it."
            ));
        }
        let count = self.url_counts.get(&norm_url).copied().unwrap_or(0);
        if count >= MAX_WEB_FETCH_PER_URL {
            self.tripped = true;
            return Err(format!(
                "Per-URL web_fetch limit ({MAX_WEB_FETCH_PER_URL}) reached for {norm_url} in this turn. Stop re-fetching this URL and answer from existing context or try a different URL."
            ));
        }
        *self.url_counts.entry(norm_url).or_insert(0) += 1;
        Ok(())
    }

    pub fn record_outcome(&mut self, url: &str, format: &str, usable_success: bool) {
        if usable_success && !url.trim().is_empty() {
            let norm_url = normalize_fetch_url(url);
            let norm_fmt = normalize_fetch_format(format);
            self.succeeded_pairs.insert((norm_url, norm_fmt));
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

    #[test]
    fn normalize_fetch_url_strips_fragment_lowercases_origin_and_keeps_query() {
        assert_eq!(
            normalize_fetch_url("  HTTPS://Tianqi.Moji.COM/weather/fujian/xm/#today "),
            "https://tianqi.moji.com/weather/fujian/xm"
        );
        assert_eq!(
            normalize_fetch_url("HTTPS://Example.COM/"),
            "https://example.com/"
        );
        assert_eq!(
            normalize_fetch_url("https://Example.COM/search/?q=FooBar#sec"),
            "https://example.com/search/?q=FooBar"
        );
    }

    #[test]
    fn web_fetch_tracker_blocks_duplicate_success_and_caps_per_url() {
        let mut tracker = WebFetchTurnTracker::new();
        let url = "https://tianqi.moji.com/weather/china/fujian/xm";
        let url_variant = "HTTPS://Tianqi.Moji.com/weather/china/fujian/xm/#top";

        // 1st fetch succeeds -> duplicate (url, text) blocked immediately.
        assert!(tracker.check_and_reserve(url, "text").is_ok());
        tracker.record_outcome(url, "text", true);
        assert!(tracker.check_and_reserve(url_variant, "").is_err());
        assert!(tracker.tripped);

        // Switching format (e.g. text -> raw) is allowed once (2nd total for URL).
        assert!(tracker.check_and_reserve(url, "raw").is_ok());
        tracker.record_outcome(url, "raw", false);
        // 3rd attempt on the same normalized URL is blocked even with a new format.
        assert!(tracker.check_and_reserve(url, "html").is_err());

        // Distinct URL remains unaffected.
        assert!(
            tracker
                .check_and_reserve("https://example.com/other", "text")
                .is_ok()
        );
    }

    #[test]
    fn web_fetch_tracker_allows_one_retry_after_failure_then_blocks_third() {
        let mut tracker = WebFetchTurnTracker::new();
        let url = "https://example.com/flaky";

        assert!(tracker.check_and_reserve(url, "text").is_ok());
        tracker.record_outcome(url, "text", false);
        assert!(!tracker.tripped);

        assert!(tracker.check_and_reserve(url, "text").is_ok());
        tracker.record_outcome(url, "text", false);
        assert!(tracker.check_and_reserve(url, "text").is_err());
        assert!(tracker.tripped);
    }
}

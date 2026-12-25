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

pub(crate) const MAX_WEB_FETCH_PER_URL: usize = 8;
pub(crate) const MAX_WEB_FETCH_PER_REQUEST_KEY: usize = 2;

/// Normalize a URL for per-turn duplicate `web_fetch` detection.
///
/// Trims whitespace, strips `#fragment`, lowercases scheme and host (before the
/// first `/` or `?` after `://`), canonicalizes an empty path (bare origin or
/// origin followed directly by `?query`) to `"/"`, keeps path + query intact,
/// and drops a trailing `/` only when there is no query string and the path is
/// longer than `"/"`.
pub(crate) fn normalize_fetch_url(raw: &str) -> String {
    let trimmed = raw.trim();
    let without_frag = match trimmed.split_once('#') {
        Some((before, _)) => before,
        None => trimmed,
    };
    let normalized = if let Some((scheme, rest)) = without_frag.split_once("://") {
        let host_end = rest.find(['/', '?']).unwrap_or(rest.len());
        let (host, tail) = rest.split_at(host_end);
        let scheme_lc = scheme.to_ascii_lowercase();
        let host_lc = host.to_ascii_lowercase();
        if tail.is_empty() {
            format!("{scheme_lc}://{host_lc}/")
        } else if tail.starts_with('?') {
            format!("{scheme_lc}://{host_lc}/{tail}")
        } else {
            format!("{scheme_lc}://{host_lc}{tail}")
        }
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

fn normalize_fetch_query(query: &str) -> String {
    query
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_ascii_lowercase()
}

/// Request-scoped key distinguishing pagination windows, extraction queries, and
/// max_length caps on the same URL.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) struct FetchRequestKey {
    pub(crate) url: String,
    pub(crate) format: String,
    pub(crate) offset: u64,
    pub(crate) query: String,
    pub(crate) max_length: Option<u64>,
}

impl FetchRequestKey {
    pub(crate) fn new(
        url: &str,
        format: &str,
        offset: u64,
        query: &str,
        max_length: Option<u64>,
    ) -> Self {
        Self {
            url: normalize_fetch_url(url),
            format: normalize_fetch_format(format),
            offset,
            query: normalize_fetch_query(query),
            max_length,
        }
    }
}

/// Per-turn circuit breaker for `web_fetch` to stop repeated fetches of the same URL.
#[derive(Debug, Default)]
pub(crate) struct WebFetchTurnTracker {
    url_counts: HashMap<String, usize>,
    key_counts: HashMap<FetchRequestKey, usize>,
    succeeded_requests: HashSet<FetchRequestKey>,
    full_page_succeeded: HashSet<(String, String)>,
    pub tripped: bool,
}

impl WebFetchTurnTracker {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn check_and_reserve(&mut self, key: &FetchRequestKey) -> Result<(), String> {
        if key.url.trim().is_empty() {
            return Ok(());
        }
        if self.succeeded_requests.contains(key) {
            self.tripped = true;
            return Err(format!(
                "This exact web_fetch request ({}, format='{}', offset={}) was already fetched successfully in this turn. Answer using the content already retrieved instead of re-fetching it.",
                key.url, key.format, key.offset
            ));
        }
        if key.offset == 0
            && key.query.is_empty()
            && self
                .full_page_succeeded
                .contains(&(key.url.clone(), key.format.clone()))
        {
            self.tripped = true;
            return Err(format!(
                "This full page ({}) with format '{}' was already fetched completely in this turn. Answer using the content already retrieved instead of re-fetching it.",
                key.url, key.format
            ));
        }
        let key_count = self.key_counts.get(key).copied().unwrap_or(0);
        if key_count >= MAX_WEB_FETCH_PER_REQUEST_KEY {
            self.tripped = true;
            return Err(format!(
                "Per-request web_fetch limit ({MAX_WEB_FETCH_PER_REQUEST_KEY}) reached for {} (format='{}', offset={}) in this turn. Stop retrying this exact request and answer from existing context or change parameters.",
                key.url, key.format, key.offset
            ));
        }
        let url_count = self.url_counts.get(&key.url).copied().unwrap_or(0);
        if url_count >= MAX_WEB_FETCH_PER_URL {
            self.tripped = true;
            return Err(format!(
                "Per-URL web_fetch limit ({MAX_WEB_FETCH_PER_URL}) reached for {} in this turn. Stop re-fetching this URL and answer from existing context or try a different URL.",
                key.url
            ));
        }
        *self.key_counts.entry(key.clone()).or_insert(0) += 1;
        *self.url_counts.entry(key.url.clone()).or_insert(0) += 1;
        Ok(())
    }

    #[cfg(test)]
    pub fn record_outcome(&mut self, key: &FetchRequestKey, truncated: bool, usable_success: bool) {
        self.record_outcome_with_final_url(key, None, truncated, usable_success);
    }

    pub fn record_outcome_with_final_url(
        &mut self,
        key: &FetchRequestKey,
        final_url: Option<&str>,
        truncated: bool,
        usable_success: bool,
    ) {
        if usable_success && !key.url.trim().is_empty() {
            self.succeeded_requests.insert(key.clone());
            if key.offset == 0 && key.query.is_empty() && !truncated {
                self.full_page_succeeded
                    .insert((key.url.clone(), key.format.clone()));
            }
            if let Some(raw_final) = final_url {
                let norm_final = normalize_fetch_url(raw_final);
                if !norm_final.is_empty() && norm_final != key.url {
                    let alias = FetchRequestKey {
                        url: norm_final.clone(),
                        format: key.format.clone(),
                        offset: key.offset,
                        query: key.query.clone(),
                        max_length: key.max_length,
                    };
                    self.succeeded_requests.insert(alias);
                    if key.offset == 0 && key.query.is_empty() && !truncated {
                        self.full_page_succeeded
                            .insert((norm_final, key.format.clone()));
                    }
                }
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
        assert_eq!(
            normalize_fetch_url("https://wttr.in?format=json"),
            "https://wttr.in/?format=json"
        );
        assert_eq!(
            normalize_fetch_url("https://wttr.in/?format=json"),
            "https://wttr.in/?format=json"
        );
        assert_eq!(
            normalize_fetch_url("HTTPS://Example.COM"),
            "https://example.com/"
        );
        assert_eq!(
            normalize_fetch_url("https://wttr.in?format=json#top"),
            "https://wttr.in/?format=json"
        );
    }

    #[test]
    fn web_fetch_tracker_blocks_root_slash_and_redirect_aliases() {
        let mut tracker = WebFetchTurnTracker::new();
        let no_slash = FetchRequestKey::new("https://wttr.in?format=json", "text", 0, "", None);
        let with_slash = FetchRequestKey::new("https://wttr.in/?format=json", "text", 0, "", None);

        assert!(tracker.check_and_reserve(&no_slash).is_ok());
        tracker.record_outcome(&no_slash, false, true);
        assert!(tracker.check_and_reserve(&with_slash).is_err());

        let short_url = FetchRequestKey::new("http://short.example/wx", "text", 0, "", None);
        let final_text = FetchRequestKey::new(
            "https://api.example.com/weather?city=hk",
            "text",
            0,
            "",
            None,
        );
        let final_raw = FetchRequestKey::new(
            "https://api.example.com/weather?city=hk",
            "raw",
            0,
            "",
            None,
        );

        assert!(tracker.check_and_reserve(&short_url).is_ok());
        tracker.record_outcome_with_final_url(
            &short_url,
            Some("https://api.example.com/weather?city=hk"),
            false,
            true,
        );
        assert!(tracker.check_and_reserve(&final_text).is_err());
        assert!(tracker.check_and_reserve(&final_raw).is_ok());
    }

    #[test]
    fn web_fetch_tracker_blocks_duplicate_success_and_caps_per_url() {
        let mut tracker = WebFetchTurnTracker::new();
        let url = "https://tianqi.moji.com/weather/china/fujian/xm";
        let url_variant = "HTTPS://Tianqi.Moji.com/weather/china/fujian/xm/#top";

        let text_key = FetchRequestKey::new(url, "text", 0, "", None);
        let variant_key = FetchRequestKey::new(url_variant, "", 0, "", None);
        let raw_key = FetchRequestKey::new(url, "raw", 0, "", None);
        let other_key = FetchRequestKey::new("https://example.com/other", "text", 0, "", None);

        // 1st fetch succeeds completely -> duplicate (url, text) blocked immediately.
        assert!(tracker.check_and_reserve(&text_key).is_ok());
        tracker.record_outcome(&text_key, false, true);
        assert!(tracker.check_and_reserve(&variant_key).is_err());
        assert!(tracker.tripped);

        // Switching format (e.g. text -> raw) is allowed.
        assert!(tracker.check_and_reserve(&raw_key).is_ok());
        tracker.record_outcome(&raw_key, false, false);
        assert!(tracker.check_and_reserve(&raw_key).is_ok());
        tracker.record_outcome(&raw_key, false, false);
        // 3rd attempt on the same request key is blocked.
        assert!(tracker.check_and_reserve(&raw_key).is_err());

        // Distinct URL remains unaffected.
        assert!(tracker.check_and_reserve(&other_key).is_ok());
    }

    #[test]
    fn web_fetch_tracker_allows_one_retry_after_failure_then_blocks_third() {
        let mut tracker = WebFetchTurnTracker::new();
        let key = FetchRequestKey::new("https://example.com/flaky", "text", 0, "", None);

        assert!(tracker.check_and_reserve(&key).is_ok());
        tracker.record_outcome(&key, false, false);
        assert!(!tracker.tripped);

        assert!(tracker.check_and_reserve(&key).is_ok());
        tracker.record_outcome(&key, false, false);
        assert!(tracker.check_and_reserve(&key).is_err());
        assert!(tracker.tripped);
    }

    #[test]
    fn web_fetch_tracker_distinguishes_pagination_query_and_max_length() {
        let mut tracker = WebFetchTurnTracker::new();
        let url = "https://example.com/long-doc";
        let page0_4k = FetchRequestKey::new(url, "text", 0, "", Some(4000));
        let page0_8k = FetchRequestKey::new(url, "text", 0, "", Some(8000));
        let page4k_4k = FetchRequestKey::new(url, "text", 4000, "", Some(4000));
        let q1 = FetchRequestKey::new(url, "text", 0, "  Rate  Limits ", None);
        let q1_norm = FetchRequestKey::new(url, "text", 0, "rate limits", None);
        let q2 = FetchRequestKey::new(url, "text", 0, "authentication", None);

        // Truncated page at offset 0 succeeds, so next page (offset 4000) is allowed.
        assert!(tracker.check_and_reserve(&page0_4k).is_ok());
        tracker.record_outcome(&page0_4k, true, true);
        // Exact same request is blocked.
        assert!(tracker.check_and_reserve(&page0_4k).is_err());
        // Larger max_length on offset 0 is allowed when prior fetch was truncated.
        assert!(tracker.check_and_reserve(&page0_8k).is_ok());
        tracker.record_outcome(&page0_8k, true, true);
        // Next offset is allowed.
        assert!(tracker.check_and_reserve(&page4k_4k).is_ok());
        tracker.record_outcome(&page4k_4k, false, true);
        // Query extraction on same URL is allowed and normalized by whitespace/case.
        assert!(tracker.check_and_reserve(&q1).is_ok());
        tracker.record_outcome(&q1, false, true);
        assert!(tracker.check_and_reserve(&q1_norm).is_err());
        // Different query is still allowed.
        assert!(tracker.check_and_reserve(&q2).is_ok());
    }
}

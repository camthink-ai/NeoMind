//! Web search tool — keyless structured search over Bing's RSS output.
//!
//! Channel choice (measured 2026-11-05 from both the Mac dev box and the T4
//! server): DuckDuckGo's no-script pages serve an anomaly challenge to both
//! networks, Baidu serves a captcha to scripted clients, and Bing's HTML mode
//! returns off-topic filler for pure-Chinese queries. Bing's `format=rss`
//! output is the one keyless channel that returns clean, stable
//! title/link/description/pubDate items — excellent for English queries,
//! unreliable for pure-Chinese ones (the tool description tells the model to
//! retry with English keywords, which measured as the effective workaround).
//! If this channel ever degrades, the fix is a new parse function in this
//! file — the model-facing schema never changes.

use async_trait::async_trait;
use serde_json::Value;
use std::sync::LazyLock;
use std::time::Instant;

use neomind_core::tools::ToolCategory;

use super::error::{Result, ToolError};
use super::timeouts;
use super::tool::{object_schema, Tool, ToolOutput};

/// Search endpoints for the keyless multi-engine free fallback chain.
const BING_GLOBAL_RSS: &str = "https://www.bing.com/search?format=rss";
const BING_CN_RSS: &str = "https://cn.bing.com/search?format=rss";
const DDG_HTML_SEARCH: &str = "https://html.duckduckgo.com/html/";
const SEARCH_CACHE_TTL: std::time::Duration = std::time::Duration::from_secs(300);
const MAX_SEARCH_CACHE_ENTRIES: usize = 64;
const DEFAULT_READ_TOP: usize = 0;
const MAX_READ_TOP: usize = 3;
const EXCERPT_MAX_CHARS: usize = 1200;
/// Overall wall-clock budget for the entire multi-engine fallback chain + excerpt fetch.
/// Kept comfortably below `WebSearchTool::execution_timeout` (30s) so the tool always
/// completes cleanly instead of hitting the outer 30s kill + retry loop.
const SEARCH_TOTAL_BUDGET: std::time::Duration = std::time::Duration::from_secs(24);
const PROVIDER_TIMEOUT_PRIMARY: std::time::Duration = std::time::Duration::from_secs(7);
const PROVIDER_TIMEOUT_SECONDARY: std::time::Duration = std::time::Duration::from_secs(5);
const CONFIGURED_PROVIDER_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(8);

/// Results per engine request.
const FETCH_RESULTS: usize = 10;

/// Default / maximum results returned to the model.
const DEFAULT_COUNT: usize = 5;
const MAX_COUNT: usize = 10;

/// Maximum response body size (1 MB), mirroring web_fetch.
const MAX_RESPONSE_BODY: usize = 1024 * 1024;

/// Minimum spacing between engine requests. Engines rate-limit scripted
/// clients aggressively; the tool is called rarely, so a flat 1s floor is
/// enough. The tokio Mutex is held across the wait, which also serializes
/// concurrent searches from parallel tool calls.
const MIN_REQUEST_INTERVAL: std::time::Duration = std::time::Duration::from_secs(1);

/// A browser-like User-Agent. The plain "NeoMind-Agent/1.0" UA gets served
/// degraded pages by some engines; this one was verified against the live
/// endpoint.
const USER_AGENT: &str = "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) \
                         AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36";

static RE_ITEM: LazyLock<regex::Regex> =
    LazyLock::new(|| regex::Regex::new(r"(?s)<item>(.*?)</item>").unwrap());
static RE_TITLE: LazyLock<regex::Regex> =
    LazyLock::new(|| regex::Regex::new(r"(?s)<title>(.*?)</title>").unwrap());
static RE_LINK: LazyLock<regex::Regex> =
    LazyLock::new(|| regex::Regex::new(r"(?s)<link>(.*?)</link>").unwrap());
static RE_DESCRIPTION: LazyLock<regex::Regex> =
    LazyLock::new(|| regex::Regex::new(r"(?s)<description>(.*?)</description>").unwrap());
static RE_PUB_DATE: LazyLock<regex::Regex> =
    LazyLock::new(|| regex::Regex::new(r"(?s)<pubDate>(.*?)</pubDate>").unwrap());
static RE_TAG: LazyLock<regex::Regex> = LazyLock::new(|| regex::Regex::new(r"<[^>]+>").unwrap());
static RE_WS: LazyLock<regex::Regex> = LazyLock::new(|| regex::Regex::new(r"\s+").unwrap());
static RE_NUM_ENTITY: LazyLock<regex::Regex> =
    LazyLock::new(|| regex::Regex::new(r"&#(\d+);").unwrap());
static THROTTLE: LazyLock<tokio::sync::Mutex<Option<Instant>>> =
    LazyLock::new(|| tokio::sync::Mutex::new(None));
static RE_DDG_LINK: LazyLock<regex::Regex> =
    LazyLock::new(|| regex::Regex::new(r#"(?is)<a\b([^>]*)>(.*?)</a>"#).unwrap());
static RE_ATTR_CLASS: LazyLock<regex::Regex> =
    LazyLock::new(|| regex::Regex::new(r#"(?is)\bclass\s*=\s*(?:"([^"]*)"|'([^']*)')"#).unwrap());
static RE_ATTR_HREF: LazyLock<regex::Regex> =
    LazyLock::new(|| regex::Regex::new(r#"(?is)\bhref\s*=\s*(?:"([^"]*)"|'([^']*)')"#).unwrap());
static RE_DDG_SNIPPET: LazyLock<regex::Regex> = LazyLock::new(|| {
    regex::Regex::new(r#"(?is)class\s*=\s*(?:"[^"]*result__snippet[^"]*"|'[^']*result__snippet[^']*')[^>]*>(.*?)</(?:a|div|span)>"#)
        .unwrap()
});

type CacheEntry = (String, Instant, String, Vec<SearchResult>);
static SEARCH_CACHE: LazyLock<tokio::sync::Mutex<Vec<CacheEntry>>> =
    LazyLock::new(|| tokio::sync::Mutex::new(Vec::new()));

/// One parsed search result.
#[derive(Debug, Clone)]
pub struct SearchResult {
    pub title: String,
    pub url: String,
    pub snippet: String,
    /// Publication date as reported by the engine (RFC 822 string, may be absent).
    pub published: Option<String>,
    /// Optional focused page excerpt attached by `read_top` (or rich search APIs).
    pub excerpt: Option<String>,
}

/// Web search tool — returns structured results without any API key or
/// configuration. The engine is fixed; the model only supplies a query, so
/// there is no URL-shaped input anywhere in this tool (nothing for the model
/// to probe the network with — keep it that way).
pub struct WebSearchTool {
    client: reqwest::Client,
    fetcher: super::web_fetch::WebFetchTool,
}

fn active_provider_fingerprint() -> String {
    let has_env = |name: &str| {
        std::env::var(name)
            .ok()
            .is_some_and(|v| !v.trim().is_empty())
    };
    format!(
        "sx={}|bc={}|tv={}|br={}",
        std::env::var("NEOMIND_SEARXNG_URL")
            .unwrap_or_default()
            .trim(),
        usize::from(has_env("BOCHA_API_KEY")),
        usize::from(has_env("TAVILY_API_KEY")),
        usize::from(has_env("BRAVE_API_KEY")),
    )
}

fn search_cache_key(query: &str, count: usize, read_top: usize) -> String {
    format!(
        "{}::c{count}::r{read_top}::{}",
        active_provider_fingerprint(),
        query.trim().to_lowercase()
    )
}

impl WebSearchTool {
    pub fn new() -> Self {
        // Same defense-in-depth redirect policy as web_fetch: follow, but
        // never into a private address. The endpoint is engine-controlled,
        // but a redirected engine response should never land on the LAN.
        let redirect_policy = reqwest::redirect::Policy::custom(|attempt| {
            let url = attempt.url().clone();
            if neomind_core::net::is_private_host(url.host_str().unwrap_or_default()) {
                return attempt.error(std::io::Error::new(
                    std::io::ErrorKind::PermissionDenied,
                    format!("Redirect to private address '{}' blocked", url),
                ));
            }
            if attempt.previous().len() >= 5 {
                return attempt.error(std::io::Error::new(
                    std::io::ErrorKind::InvalidInput,
                    "Too many redirects",
                ));
            }
            attempt.follow()
        });

        let client = reqwest::Client::builder()
            .timeout(timeouts::web_search())
            .redirect(redirect_policy)
            .build()
            .expect("Failed to build reqwest client");
        Self {
            client,
            fetcher: super::web_fetch::WebFetchTool::new(),
        }
    }

    fn remaining_budget(
        deadline: Instant,
        cap: std::time::Duration,
    ) -> Option<std::time::Duration> {
        let rem = deadline.saturating_duration_since(Instant::now());
        if rem < std::time::Duration::from_millis(500) {
            None
        } else {
            Some(rem.min(cap))
        }
    }

    /// Serialize engine requests with a flat spacing floor, aborting early if `deadline` is near.
    async fn throttle(&self, deadline: Instant) -> bool {
        let tokio_deadline = tokio::time::Instant::from_std(deadline);
        let Ok(mut last) = tokio::time::timeout_at(tokio_deadline, THROTTLE.lock()).await else {
            return false;
        };
        if let Some(prev) = *last {
            let elapsed = prev.elapsed();
            if elapsed < MIN_REQUEST_INTERVAL {
                let wait = MIN_REQUEST_INTERVAL - elapsed;
                let rem = deadline.saturating_duration_since(Instant::now());
                if rem <= wait + std::time::Duration::from_millis(500) {
                    return false;
                }
                tokio::time::sleep(wait).await;
            }
        }
        *last = Some(Instant::now());
        true
    }

    /// Run one Bing RSS query against an explicit base (`cn.bing.com` or `www.bing.com`).
    async fn search_bing_rss_endpoint(
        &self,
        base_url: &str,
        query: &str,
        req_timeout: std::time::Duration,
    ) -> Result<Vec<SearchResult>> {
        let is_zh = contains_cjk(query);
        let mut url = format!(
            "{}&q={}&count={}",
            base_url,
            urlencode(query),
            FETCH_RESULTS
        );
        if is_zh {
            url.push_str("&mkt=zh-CN");
        }

        let accept_language = if is_zh {
            "zh-CN,zh;q=0.9,en;q=0.5"
        } else {
            "en-US,en;q=0.9"
        };

        tokio::time::timeout(req_timeout, async {
            let response = self
                .client
                .get(&url)
                .header("User-Agent", USER_AGENT)
                .header("Accept-Language", accept_language)
                .send()
                .await
                .map_err(|e| {
                    if e.is_timeout() {
                        ToolError::Timeout
                    } else {
                        ToolError::Execution(format!("Search request failed: {}", e))
                    }
                })?;

            let status = response.status();
            if !status.is_success() {
                return Err(ToolError::Execution(format!(
                    "Search engine returned HTTP {} — the channel may be rate-limited; wait or try fewer searches",
                    status.as_u16()
                )));
            }

            let body = Self::read_text_capped(response).await?;
            Ok(parse_rss_items(&body))
        })
        .await
        .map_err(|_| ToolError::Timeout)?
    }

    async fn read_text_capped(response: reqwest::Response) -> Result<String> {
        let (bytes, _truncated) =
            super::web_fetch::read_body_capped(response, MAX_RESPONSE_BODY).await?;
        Ok(String::from_utf8_lossy(&bytes).into_owned())
    }

    /// Keyless free search over Wikipedia's official MediaWiki JSON API.
    async fn search_wikipedia(
        &self,
        query: &str,
        req_timeout: std::time::Duration,
    ) -> Result<Vec<SearchResult>> {
        let is_zh = contains_cjk(query);
        let host = if is_zh {
            "zh.wikipedia.org"
        } else {
            "en.wikipedia.org"
        };
        let url = format!(
            "https://{host}/w/api.php?action=query&list=search&srsearch={}&srlimit=5&format=json&utf8=1",
            urlencode(query)
        );
        tokio::time::timeout(req_timeout, async {
            let resp = self
                .client
                .get(&url)
                .header("User-Agent", USER_AGENT)
                .send()
                .await
                .map_err(|e| ToolError::Execution(format!("Wikipedia search failed: {e}")))?;
            if !resp.status().is_success() {
                return Ok(Vec::new());
            }
            let body = Self::read_text_capped(resp).await?;
            Ok(parse_wikipedia_json(&body, is_zh))
        })
        .await
        .map_err(|_| ToolError::Timeout)?
    }

    /// Last-resort keyless fallback via DuckDuckGo HTML lite endpoint.
    async fn search_ddg_html(
        &self,
        query: &str,
        req_timeout: std::time::Duration,
    ) -> Result<Vec<SearchResult>> {
        let url = format!("{}?q={}", DDG_HTML_SEARCH, urlencode(query));
        tokio::time::timeout(req_timeout, async {
            let resp = self
                .client
                .get(&url)
                .header("User-Agent", USER_AGENT)
                .header("Accept-Language", "en-US,en;q=0.9,zh-CN;q=0.7")
                .send()
                .await
                .map_err(|e| ToolError::Execution(format!("DDG search failed: {e}")))?;
            if !resp.status().is_success() {
                return Ok(Vec::new());
            }
            let body = Self::read_text_capped(resp).await?;
            Ok(parse_ddg_html(&body))
        })
        .await
        .map_err(|_| ToolError::Timeout)?
    }

    /// Optional self-hosted SearXNG JSON API (`NEOMIND_SEARXNG_URL`, supports LAN/localhost).
    async fn search_searxng(
        &self,
        base_url: &str,
        query: &str,
        req_timeout: std::time::Duration,
    ) -> Result<Vec<SearchResult>> {
        let parsed_base = reqwest::Url::parse(base_url.trim())
            .map_err(|e| ToolError::InvalidArguments(format!("Invalid SearXNG URL: {e}")))?;
        if !matches!(parsed_base.scheme(), "http" | "https") {
            return Err(ToolError::InvalidArguments(
                "NEOMIND_SEARXNG_URL must use http or https".into(),
            ));
        }
        let configured_host = parsed_base
            .host_str()
            .unwrap_or_default()
            .trim_end_matches('.')
            .to_ascii_lowercase();
        let searx_client = reqwest::Client::builder()
            .timeout(req_timeout)
            .redirect(reqwest::redirect::Policy::custom(move |attempt| {
                let url = attempt.url().clone();
                let target_host = url
                    .host_str()
                    .unwrap_or_default()
                    .trim_end_matches('.')
                    .to_ascii_lowercase();
                if neomind_core::net::is_private_host(&target_host)
                    && target_host != configured_host
                {
                    return attempt.error(std::io::Error::new(
                        std::io::ErrorKind::PermissionDenied,
                        format!("Redirect to private address '{}' blocked", url),
                    ));
                }
                if attempt.previous().len() >= 5 {
                    return attempt.error(std::io::Error::new(
                        std::io::ErrorKind::InvalidInput,
                        "Too many redirects",
                    ));
                }
                attempt.follow()
            }))
            .build()
            .map_err(|e| ToolError::Execution(format!("Failed to build SearXNG client: {e}")))?;

        let lang = if contains_cjk(query) {
            "zh-CN"
        } else {
            "en-US"
        };
        let mut base = base_url.trim().trim_end_matches('/');
        if let Some(stripped) = base.strip_suffix("/search") {
            base = stripped.trim_end_matches('/');
        }
        let url = format!(
            "{base}/search?q={}&format=json&language={lang}",
            urlencode(query)
        );
        tokio::time::timeout(req_timeout, async {
            let resp = searx_client
                .get(&url)
                .header("User-Agent", USER_AGENT)
                .send()
                .await
                .map_err(|e| ToolError::Execution(format!("SearXNG request failed: {e}")))?;
            if !resp.status().is_success() {
                return Ok(Vec::new());
            }
            let body = Self::read_text_capped(resp).await?;
            Ok(parse_searxng_json(&body))
        })
        .await
        .map_err(|_| ToolError::Timeout)?
    }

    /// Optional Bocha Web Search API (`BOCHA_API_KEY`, optimized for Chinese queries).
    async fn search_bocha(
        &self,
        api_key: &str,
        query: &str,
        count: usize,
        req_timeout: std::time::Duration,
    ) -> Result<Vec<SearchResult>> {
        let payload = serde_json::json!({
            "query": query,
            "summary": true,
            "count": count.clamp(1, MAX_COUNT),
        });
        tokio::time::timeout(req_timeout, async {
            let resp = self
                .client
                .post("https://api.bochaai.com/v1/web-search")
                .header("Authorization", format!("Bearer {}", api_key.trim()))
                .json(&payload)
                .send()
                .await
                .map_err(|e| ToolError::Execution(format!("Bocha request failed: {e}")))?;
            if !resp.status().is_success() {
                return Ok(Vec::new());
            }
            let body = Self::read_text_capped(resp).await?;
            Ok(parse_bocha_json(&body))
        })
        .await
        .map_err(|_| ToolError::Timeout)?
    }

    /// Optional Tavily Search API (`TAVILY_API_KEY`, free tier ~1000 credits/mo).
    async fn search_tavily(
        &self,
        api_key: &str,
        query: &str,
        count: usize,
        req_timeout: std::time::Duration,
    ) -> Result<Vec<SearchResult>> {
        let payload = serde_json::json!({
            "api_key": api_key.trim(),
            "query": query,
            "max_results": count.clamp(1, MAX_COUNT),
            "search_depth": "basic",
        });
        tokio::time::timeout(req_timeout, async {
            let resp = self
                .client
                .post("https://api.tavily.com/search")
                .json(&payload)
                .send()
                .await
                .map_err(|e| ToolError::Execution(format!("Tavily request failed: {e}")))?;
            if !resp.status().is_success() {
                return Ok(Vec::new());
            }
            let body = Self::read_text_capped(resp).await?;
            Ok(parse_tavily_json(&body))
        })
        .await
        .map_err(|_| ToolError::Timeout)?
    }

    /// Optional Brave Search API (`BRAVE_API_KEY`).
    async fn search_brave(
        &self,
        api_key: &str,
        query: &str,
        count: usize,
        req_timeout: std::time::Duration,
    ) -> Result<Vec<SearchResult>> {
        let url = format!(
            "https://api.search.brave.com/res/v1/web/search?q={}&count={}",
            urlencode(query),
            count.clamp(1, MAX_COUNT)
        );
        tokio::time::timeout(req_timeout, async {
            let resp = self
                .client
                .get(&url)
                .header("X-Subscription-Token", api_key.trim())
                .header("Accept", "application/json")
                .send()
                .await
                .map_err(|e| ToolError::Execution(format!("Brave request failed: {e}")))?;
            if !resp.status().is_success() {
                return Ok(Vec::new());
            }
            let body = Self::read_text_capped(resp).await?;
            Ok(parse_brave_json(&body))
        })
        .await
        .map_err(|_| ToolError::Timeout)?
    }

    /// Orchestrate configured provider or keyless multi-engine fallback chain within `deadline`.
    async fn run_provider_chain(
        &self,
        query: &str,
        count: usize,
        deadline: Instant,
    ) -> Result<(String, Vec<SearchResult>)> {
        if let Ok(searx_url) = std::env::var("NEOMIND_SEARXNG_URL") {
            if !searx_url.trim().is_empty() {
                if let Some(budget) = Self::remaining_budget(deadline, CONFIGURED_PROVIDER_TIMEOUT)
                {
                    match self.search_searxng(&searx_url, query, budget).await {
                        Ok(items) if !items.is_empty() => {
                            return Ok(("searxng".to_string(), items))
                        }
                        Ok(_) => {}
                        Err(e) => {
                            tracing::warn!(provider = "searxng", error = %e, "Configured search provider failed")
                        }
                    }
                }
            }
        }
        if let Ok(key) = std::env::var("BOCHA_API_KEY") {
            if !key.trim().is_empty() {
                if let Some(budget) = Self::remaining_budget(deadline, CONFIGURED_PROVIDER_TIMEOUT)
                {
                    match self.search_bocha(&key, query, count, budget).await {
                        Ok(items) if !items.is_empty() => return Ok(("bocha".to_string(), items)),
                        Ok(_) => {}
                        Err(e) => {
                            tracing::warn!(provider = "bocha", error = %e, "Configured search provider failed")
                        }
                    }
                }
            }
        }
        if let Ok(key) = std::env::var("TAVILY_API_KEY") {
            if !key.trim().is_empty() {
                if let Some(budget) = Self::remaining_budget(deadline, CONFIGURED_PROVIDER_TIMEOUT)
                {
                    match self.search_tavily(&key, query, count, budget).await {
                        Ok(items) if !items.is_empty() => return Ok(("tavily".to_string(), items)),
                        Ok(_) => {}
                        Err(e) => {
                            tracing::warn!(provider = "tavily", error = %e, "Configured search provider failed")
                        }
                    }
                }
            }
        }
        if let Ok(key) = std::env::var("BRAVE_API_KEY") {
            if !key.trim().is_empty() {
                if let Some(budget) = Self::remaining_budget(deadline, CONFIGURED_PROVIDER_TIMEOUT)
                {
                    match self.search_brave(&key, query, count, budget).await {
                        Ok(items) if !items.is_empty() => return Ok(("brave".to_string(), items)),
                        Ok(_) => {}
                        Err(e) => {
                            tracing::warn!(provider = "brave", error = %e, "Configured search provider failed")
                        }
                    }
                }
            }
        }

        // Default 100% free keyless chain: Bing dual endpoints -> compacted query retry -> Wikipedia -> DDG lite.
        let is_zh = contains_cjk(query);
        let endpoints = if is_zh {
            [BING_CN_RSS, BING_GLOBAL_RSS]
        } else {
            [BING_GLOBAL_RSS, BING_CN_RSS]
        };

        let mut merged: Vec<SearchResult> = Vec::new();
        let mut engine_tag = if is_zh { "bing-cn" } else { "bing" };
        let mut last_err: Option<ToolError> = None;

        for (idx, ep) in endpoints.iter().enumerate() {
            if !self.throttle(deadline).await {
                last_err.get_or_insert(ToolError::Timeout);
                break;
            }
            let cap = if idx == 0 {
                PROVIDER_TIMEOUT_PRIMARY
            } else {
                PROVIDER_TIMEOUT_SECONDARY
            };
            let Some(budget) = Self::remaining_budget(deadline, cap) else {
                last_err.get_or_insert(ToolError::Timeout);
                break;
            };
            match self.search_bing_rss_endpoint(ep, query, budget).await {
                Ok(items) if !items.is_empty() => {
                    merged.extend(items);
                    engine_tag = if *ep == BING_CN_RSS {
                        "bing-cn"
                    } else {
                        "bing"
                    };
                    break;
                }
                Ok(_) => {}
                Err(e) => last_err = Some(e),
            }
        }

        if merged.is_empty() {
            if let Some(compact_q) = compact_fallback_query(query) {
                if self.throttle(deadline).await {
                    if let Some(budget) =
                        Self::remaining_budget(deadline, PROVIDER_TIMEOUT_SECONDARY)
                    {
                        if let Ok(items) = self
                            .search_bing_rss_endpoint(endpoints[0], &compact_q, budget)
                            .await
                        {
                            if !items.is_empty() {
                                merged.extend(items);
                                engine_tag = "bing-compact";
                            }
                        }
                    }
                }
            }
        }

        if merged.len() < 2 {
            if let Some(budget) = Self::remaining_budget(deadline, PROVIDER_TIMEOUT_SECONDARY) {
                let wiki_q = compact_fallback_query(query).unwrap_or_else(|| query.to_string());
                if let Ok(wiki_items) = self.search_wikipedia(&wiki_q, budget).await {
                    if !wiki_items.is_empty() {
                        if merged.is_empty() {
                            engine_tag = "wikipedia";
                        }
                        merged.extend(wiki_items);
                    }
                }
            }
        }

        if merged.is_empty() {
            if let Some(budget) = Self::remaining_budget(deadline, PROVIDER_TIMEOUT_SECONDARY) {
                if let Ok(ddg_items) = self.search_ddg_html(query, budget).await {
                    if !ddg_items.is_empty() {
                        engine_tag = "duckduckgo";
                        merged.extend(ddg_items);
                    }
                }
            }
        }

        if merged.is_empty() {
            if let Some(err) = last_err {
                return Err(err);
            }
        }

        Ok((engine_tag.to_string(), dedup_and_clean_results(merged)))
    }
}

impl Default for WebSearchTool {
    fn default() -> Self {
        Self::new()
    }
}

/// Parse RSS `<item>` entries into results. Tolerates missing fields; skips
/// entries without both a title and an http(s) link.
pub(crate) fn parse_rss_items(xml: &str) -> Vec<SearchResult> {
    let mut out = Vec::new();
    for cap in RE_ITEM.captures_iter(xml) {
        let item = &cap[1];
        let title = RE_TITLE
            .captures(item)
            .map(|c| text_content(&c[1]))
            .unwrap_or_default();
        let url = RE_LINK
            .captures(item)
            .map(|c| text_content(&c[1]).trim().to_string())
            .unwrap_or_default();
        if title.is_empty() || !(url.starts_with("http://") || url.starts_with("https://")) {
            continue;
        }
        let snippet = RE_DESCRIPTION
            .captures(item)
            .map(|c| text_content(&c[1]))
            .unwrap_or_default();
        let published = RE_PUB_DATE
            .captures(item)
            .map(|c| text_content(&c[1]))
            .filter(|s| !s.is_empty());
        out.push(SearchResult {
            title,
            url,
            snippet,
            published,
            excerpt: None,
        });
    }
    out
}

/// Parse Wikipedia MediaWiki `action=query&list=search` JSON response.
pub(crate) fn parse_wikipedia_json(body: &str, is_zh: bool) -> Vec<SearchResult> {
    let Ok(val) = serde_json::from_str::<Value>(body) else {
        return Vec::new();
    };
    let Some(items) = val.pointer("/query/search").and_then(|v| v.as_array()) else {
        return Vec::new();
    };
    let host = if is_zh {
        "zh.wikipedia.org"
    } else {
        "en.wikipedia.org"
    };
    let mut out = Vec::new();
    for item in items {
        let Some(title) = item.get("title").and_then(|v| v.as_str()).map(str::trim) else {
            continue;
        };
        if title.is_empty() {
            continue;
        }
        let slug = urlencode(&title.replace(' ', "_"));
        let snippet = item
            .get("snippet")
            .and_then(|v| v.as_str())
            .map(text_content)
            .unwrap_or_default();
        let published = item
            .get("timestamp")
            .and_then(|v| v.as_str())
            .map(str::to_string);
        out.push(SearchResult {
            title: title.to_string(),
            url: format!("https://{host}/wiki/{slug}"),
            snippet,
            published,
            excerpt: None,
        });
    }
    out
}

/// Parse DuckDuckGo HTML lite results (`html.duckduckgo.com/html/`).
pub(crate) fn parse_ddg_html(html: &str) -> Vec<SearchResult> {
    if html.contains("anomaly-modal")
        || html.contains("anomaly.js")
        || html.contains("Unfortunately, bots use DuckDuckGo too")
        || html.contains("cc=botnet")
    {
        return Vec::new();
    }
    let caps: Vec<_> = RE_DDG_LINK
        .captures_iter(html)
        .filter(|cap| {
            RE_ATTR_CLASS
                .captures(&cap[1])
                .and_then(|c| c.get(1).or_else(|| c.get(2)))
                .is_some_and(|m| m.as_str().split_whitespace().any(|cls| cls == "result__a"))
        })
        .collect();
    let mut out = Vec::new();
    for (idx, cap) in caps.iter().enumerate() {
        let Some(m0) = cap.get(0) else {
            continue;
        };
        let block_start = m0.end();
        let block_end = caps
            .get(idx + 1)
            .and_then(|c| c.get(0))
            .map(|m| m.start())
            .unwrap_or(html.len());
        let raw_href = RE_ATTR_HREF
            .captures(&cap[1])
            .and_then(|c| c.get(1).or_else(|| c.get(2)))
            .map(|m| decode_href_entities(m.as_str().trim()))
            .unwrap_or_default();
        if raw_href.is_empty()
            || raw_href.contains("ad_domain=")
            || raw_href.contains("duckduckgo.com/y.js")
        {
            continue;
        }
        let url = unwrap_ddg_redirect(&raw_href);
        if !(url.starts_with("http://") || url.starts_with("https://"))
            || url.contains("duckduckgo.com/y.js")
        {
            continue;
        }
        let title = text_content(&cap[2]);
        if title.is_empty() {
            continue;
        }
        let snippet = RE_DDG_SNIPPET
            .captures(&html[block_start..block_end])
            .map(|sc| text_content(&sc[1]))
            .unwrap_or_default();
        out.push(SearchResult {
            title,
            url,
            snippet,
            published: None,
            excerpt: None,
        });
    }
    out
}

fn decode_href_entities(s: &str) -> String {
    s.replace("&amp;", "&")
}

fn is_duckduckgo_redirect_href(href: &str) -> bool {
    if href.starts_with("/l/") {
        return true;
    }
    let normalized = if href.starts_with("//") {
        format!("https:{href}")
    } else {
        href.to_string()
    };
    reqwest::Url::parse(&normalized)
        .ok()
        .and_then(|u| u.host_str().map(str::to_ascii_lowercase))
        .is_some_and(|h| h == "duckduckgo.com" || h.ends_with(".duckduckgo.com"))
}

fn unwrap_ddg_redirect(href: &str) -> String {
    if is_duckduckgo_redirect_href(href) {
        if let Some(pos) = href.find("uddg=") {
            let rest = &href[pos + 5..];
            let end = rest.find('&').unwrap_or(rest.len());
            return urldecode(&rest[..end]);
        }
    }
    if href.starts_with("//") {
        return format!("https:{href}");
    }
    href.to_string()
}

fn urldecode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let Ok(hex_str) = std::str::from_utf8(&bytes[i + 1..i + 3]) {
                if let Ok(b) = u8::from_str_radix(hex_str, 16) {
                    out.push(b);
                    i += 3;
                    continue;
                }
            }
        } else if bytes[i] == b'+' {
            out.push(b' ');
            i += 1;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Parse SearXNG JSON `/search?format=json` response.
pub(crate) fn parse_searxng_json(body: &str) -> Vec<SearchResult> {
    let Ok(val) = serde_json::from_str::<Value>(body) else {
        return Vec::new();
    };
    let Some(items) = val.get("results").and_then(|v| v.as_array()) else {
        return Vec::new();
    };
    items
        .iter()
        .filter_map(|it| {
            let title = it.get("title")?.as_str()?.trim().to_string();
            let url = it.get("url")?.as_str()?.trim().to_string();
            if title.is_empty() || !(url.starts_with("http://") || url.starts_with("https://")) {
                return None;
            }
            let snippet = it
                .get("content")
                .and_then(|v| v.as_str())
                .map(text_content)
                .unwrap_or_default();
            let published = it
                .get("publishedDate")
                .and_then(|v| v.as_str())
                .filter(|s| !s.is_empty())
                .map(str::to_string);
            Some(SearchResult {
                title,
                url,
                snippet,
                published,
                excerpt: None,
            })
        })
        .collect()
}

/// Parse Tavily JSON `/search` response.
pub(crate) fn parse_tavily_json(body: &str) -> Vec<SearchResult> {
    let Ok(val) = serde_json::from_str::<Value>(body) else {
        return Vec::new();
    };
    let Some(items) = val.get("results").and_then(|v| v.as_array()) else {
        return Vec::new();
    };
    items
        .iter()
        .filter_map(|it| {
            let title = it.get("title")?.as_str()?.trim().to_string();
            let url = it.get("url")?.as_str()?.trim().to_string();
            if title.is_empty() || !(url.starts_with("http://") || url.starts_with("https://")) {
                return None;
            }
            let content = it
                .get("content")
                .and_then(|v| v.as_str())
                .map(text_content)
                .unwrap_or_default();
            let (snippet, excerpt) = if content.chars().count() > 240 {
                let short: String = content.chars().take(240).collect();
                let capped: String = content.chars().take(EXCERPT_MAX_CHARS).collect();
                (format!("{}...", short.trim_end()), Some(capped))
            } else {
                (content, None)
            };
            Some(SearchResult {
                title,
                url,
                snippet,
                published: None,
                excerpt,
            })
        })
        .collect()
}

/// Parse Bocha AI Web Search `/v1/web-search` JSON response.
pub(crate) fn parse_bocha_json(body: &str) -> Vec<SearchResult> {
    let Ok(val) = serde_json::from_str::<Value>(body) else {
        return Vec::new();
    };
    let Some(items) = val
        .pointer("/data/webPages/value")
        .or_else(|| val.pointer("/webPages/value"))
        .and_then(|v| v.as_array())
    else {
        return Vec::new();
    };
    items
        .iter()
        .filter_map(|it| {
            let title = it
                .get("name")
                .or_else(|| it.get("title"))?
                .as_str()?
                .trim()
                .to_string();
            let url = it.get("url")?.as_str()?.trim().to_string();
            if title.is_empty() || !(url.starts_with("http://") || url.starts_with("https://")) {
                return None;
            }
            let snippet = it
                .get("snippet")
                .and_then(|v| v.as_str())
                .map(text_content)
                .unwrap_or_default();
            let summary = it
                .get("summary")
                .and_then(|v| v.as_str())
                .map(text_content)
                .filter(|s| !s.is_empty() && *s != snippet)
                .map(|s| s.chars().take(EXCERPT_MAX_CHARS).collect());
            let published = it
                .get("dateLastCrawled")
                .or_else(|| it.get("datePublished"))
                .and_then(|v| v.as_str())
                .filter(|s| !s.is_empty())
                .map(str::to_string);
            Some(SearchResult {
                title,
                url,
                snippet,
                published,
                excerpt: summary,
            })
        })
        .collect()
}

/// Parse Brave Search API `/res/v1/web/search` JSON response.
pub(crate) fn parse_brave_json(body: &str) -> Vec<SearchResult> {
    let Ok(val) = serde_json::from_str::<Value>(body) else {
        return Vec::new();
    };
    let Some(items) = val.pointer("/web/results").and_then(|v| v.as_array()) else {
        return Vec::new();
    };
    items
        .iter()
        .filter_map(|it| {
            let title = it.get("title")?.as_str()?.trim().to_string();
            let url = it.get("url")?.as_str()?.trim().to_string();
            if title.is_empty() || !(url.starts_with("http://") || url.starts_with("https://")) {
                return None;
            }
            let snippet = it
                .get("description")
                .and_then(|v| v.as_str())
                .map(text_content)
                .unwrap_or_default();
            let published = it
                .get("age")
                .and_then(|v| v.as_str())
                .filter(|s| !s.is_empty())
                .map(str::to_string);
            Some(SearchResult {
                title,
                url,
                snippet,
                published,
                excerpt: None,
            })
        })
        .collect()
}

/// Strip conversational filler phrases & punctuation from small-LLM raw queries.
pub(crate) fn sanitize_search_query(raw: &str) -> String {
    let mut q = raw.trim().to_string();
    const PREFIXES: &[&str] = &[
        "请帮我联网搜索一下",
        "请帮我联网搜索",
        "请帮我搜索一下",
        "请帮我上网查一下",
        "请帮我查一下",
        "帮我联网搜索一下",
        "帮我联网搜索",
        "帮我搜索一下",
        "帮我上网查一下",
        "帮我搜一下",
        "帮我查一下",
        "联网搜索一下",
        "联网搜索",
        "上网查一下",
        "上网查",
        "搜索一下",
        "搜一下",
        "查一下",
        "请帮我",
        "帮我",
        "请你",
        "告诉我",
        "can you search the web for",
        "please search the web for",
        "search the web for",
        "please search for",
        "please look up",
        "search for",
        "look up",
    ];
    loop {
        let low = q.to_lowercase();
        let mut changed = false;
        for p in PREFIXES {
            if let Some(after) = low.strip_prefix(p) {
                let is_ascii_prefix = p.is_ascii();
                let boundary_ok = !is_ascii_prefix
                    || after.is_empty()
                    || after.starts_with(|c: char| c.is_whitespace() || c == ':');
                if boundary_ok && q.is_char_boundary(p.len()) {
                    q = q[p.len()..]
                        .trim_start_matches(|c: char| c.is_whitespace() || c == ':' || c == '：')
                        .to_string();
                    changed = true;
                    break;
                }
            }
        }
        if !changed {
            break;
        }
    }
    let cleaned = q
        .trim_end_matches(['?', '？', '!', '！', '。', '.', ' '])
        .trim();
    let normalized = RE_WS.replace_all(cleaned, " ").trim().to_string();
    if normalized.is_empty() {
        raw.trim().to_string()
    } else {
        normalized
    }
}

/// Compact verbose multi-clause queries to 4-6 high-signal keywords for fallback retry.
pub(crate) fn compact_fallback_query(query: &str) -> Option<String> {
    let words: Vec<&str> = query.split_whitespace().collect();
    let stop: &[&str] = &[
        "the",
        "a",
        "an",
        "of",
        "for",
        "to",
        "in",
        "on",
        "with",
        "what",
        "how",
        "why",
        "is",
        "are",
        "and",
        "or",
        "latest",
        "about",
        "的",
        "了",
        "吗",
        "呢",
        "以及",
        "作用",
        "是什么",
    ];
    if words.len() > 6 {
        let kept: Vec<&str> = words
            .iter()
            .copied()
            .filter(|w| !stop.contains(&w.to_lowercase().as_str()))
            .take(6)
            .collect();
        let candidate = if kept.len() >= 2 {
            kept.join(" ")
        } else {
            words[..6].join(" ")
        };
        if candidate.len() < query.len() {
            return Some(candidate);
        }
    } else if contains_cjk(query) && query.chars().count() > 28 {
        let trimmed: String = query.chars().take(24).collect();
        return Some(trimmed.trim().to_string());
    }
    None
}

/// Normalize URL (strip utm_* & trailing slash), deduplicate, and demote login-wall domains.
pub(crate) fn dedup_and_clean_results(results: Vec<SearchResult>) -> Vec<SearchResult> {
    let mut seen = std::collections::HashSet::new();
    let mut organic = Vec::new();
    let mut demoted = Vec::new();
    for r in results {
        let canon = canonical_result_url(&r.url);
        if !seen.insert(canon) {
            continue;
        }
        let host = url_host(&r.url).unwrap_or_default().to_lowercase();
        let is_low_value =
            host.contains("pinterest.") || host == "www.quora.com" || host == "quora.com";
        if is_low_value {
            demoted.push(r);
        } else {
            organic.push(r);
        }
    }
    organic.extend(demoted);
    organic
}

fn canonical_result_url(url: &str) -> String {
    let no_frag = url.split('#').next().unwrap_or(url);
    if let Ok(mut parsed) = reqwest::Url::parse(no_frag) {
        let kept_pairs: Vec<(String, String)> = parsed
            .query_pairs()
            .filter(|(k, _)| !k.to_ascii_lowercase().starts_with("utm_"))
            .map(|(k, v)| (k.into_owned(), v.into_owned()))
            .collect();
        if kept_pairs.is_empty() {
            parsed.set_query(None);
        } else {
            let mut qp = parsed.query_pairs_mut();
            qp.clear();
            for (k, v) in kept_pairs {
                qp.append_pair(&k, &v);
            }
        }
        // `reqwest::Url::parse` already lowercases scheme and host; keep path/query case intact.
        parsed.to_string().trim_end_matches('/').to_string()
    } else {
        no_frag.trim_end_matches('/').to_string()
    }
}

/// Strip tags, decode the common named entities plus numeric `&#NNN;`
/// entities, and compress whitespace. CDATA markers are dropped.
pub(crate) fn text_content(raw: &str) -> String {
    let no_cdata = raw.trim_start_matches("<![CDATA[").trim_end_matches("]]>");
    let no_tags = RE_TAG.replace_all(no_cdata, "");
    let decoded_named = no_tags
        .replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
        .replace("&#39;", "'")
        .replace("&nbsp;", " ");
    let decoded_numeric = RE_NUM_ENTITY.replace_all(&decoded_named, |caps: &regex::Captures| {
        char::from_u32(caps[1].parse::<u32>().unwrap_or(0xFFFD))
            .map(|c| c.to_string())
            .unwrap_or_else(|| "\u{FFFD}".to_string())
    });
    RE_WS.replace_all(&decoded_numeric, " ").trim().to_string()
}

/// Percent-encode a query for a URL query string (space becomes `+`).
pub(crate) fn urlencode(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for byte in input.as_bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(*byte as char)
            }
            b' ' => out.push('+'),
            _ => out.push_str(&format!("%{:02X}", byte)),
        }
    }
    out
}

/// True when the query contains CJK characters (drives mkt/Accept-Language).
pub(crate) fn contains_cjk(query: &str) -> bool {
    query.chars().any(|c| {
        matches!(c,
            '\u{3400}'..='\u{4DBF}'   // CJK ext A
            | '\u{4E00}'..='\u{9FFF}' // CJK unified
            | '\u{F900}'..='\u{FAFF}' // CJK compat
            | '\u{3040}'..='\u{30FF}' // hiragana/katakana
            | '\u{AC00}'..='\u{D7AF}' // hangul
        )
    })
}

/// Host part of an http(s) URL, for the `source` field.
pub(crate) fn url_host(url: &str) -> Option<String> {
    let rest = url
        .strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"))?;
    let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let host = &rest[..end];
    if host.is_empty() {
        None
    } else {
        Some(host.to_string())
    }
}

#[async_trait]
impl Tool for WebSearchTool {
    fn name(&self) -> &str {
        "web_search"
    }

    /// Read-only search — re-running after an interruption cannot double-apply.
    fn replay_safety(&self) -> crate::toolkit::tool::ReplaySafety {
        crate::toolkit::tool::ReplaySafety::Safe
    }

    fn description(&self) -> &str {
        "Search public web (use shell for NeoMind data)."
    }

    fn parameters(&self) -> Value {
        object_schema(
            serde_json::json!({
                "query": {
                    "type": "string",
                    "description": "Search terms."
                },
                "count": {
                    "type": "number",
                    "description": "Limit (1-10)."
                },
                "read_top": {
                    "type": "number",
                    "description": "Excerpts (0-3)."
                }
            }),
            vec!["query".to_string()],
        )
    }

    fn category(&self) -> ToolCategory {
        ToolCategory::System
    }

    fn execution_timeout(&self, _args: &Value) -> Result<std::time::Duration> {
        Ok(timeouts::DEFAULT)
    }

    async fn execute(&self, args: Value) -> Result<ToolOutput> {
        let raw_query = args["query"]
            .as_str()
            .map(str::trim)
            .filter(|q| !q.is_empty())
            .ok_or_else(|| ToolError::InvalidArguments("query is required".into()))?;
        let query = sanitize_search_query(raw_query);

        let count = args["count"]
            .as_u64()
            .unwrap_or(DEFAULT_COUNT as u64)
            .clamp(1, MAX_COUNT as u64) as usize;
        let read_top = args["read_top"]
            .as_u64()
            .map(|n| (n as usize).min(MAX_READ_TOP))
            .unwrap_or(DEFAULT_READ_TOP);

        tracing::info!(query = %query, count = count, read_top = read_top, "Web search");

        let cache_key = search_cache_key(&query, count, read_top);
        let cached = {
            let mut cache = SEARCH_CACHE.lock().await;
            cache.retain(|(_, ts, _, _)| ts.elapsed() < SEARCH_CACHE_TTL);
            cache
                .iter()
                .find(|(k, _, _, _)| k == &cache_key)
                .map(|(_, _, eng, items)| (eng.clone(), items.clone()))
        };

        let deadline = Instant::now() + SEARCH_TOTAL_BUDGET;
        let (engine, mut results) = if let Some((eng, items)) = cached {
            (eng, items)
        } else {
            let (eng, mut items) = match self.run_provider_chain(&query, count, deadline).await {
                Ok(res) => res,
                Err(err) => {
                    return Ok(ToolOutput::error(format!(
                        "Search failed across fallback engines for {:?}: {err}. This is a channel/network failure, NOT proof the information is missing. Retry once with shorter English keywords if needed, then report the gap honestly.",
                        query
                    )));
                }
            };
            items.truncate(count);
            if read_top == 0 {
                for r in &mut items {
                    r.excerpt = None;
                }
            } else if !items.is_empty() {
                let need_fetch_indices: Vec<usize> = items
                    .iter()
                    .enumerate()
                    .take(read_top)
                    .filter_map(|(i, r)| r.excerpt.is_none().then_some(i))
                    .collect();
                if !need_fetch_indices.is_empty() {
                    if let Some(excerpt_budget) =
                        Self::remaining_budget(deadline, std::time::Duration::from_secs(5))
                    {
                        if excerpt_budget >= std::time::Duration::from_secs(1) {
                            let futs = need_fetch_indices.iter().map(|&idx| {
                                let u = items[idx].url.clone();
                                let q = query.clone();
                                let f = &self.fetcher;
                                async move {
                                    let res = tokio::time::timeout(
                                        excerpt_budget,
                                        f.fetch_excerpt(&u, &q, EXCERPT_MAX_CHARS),
                                    )
                                    .await
                                    .ok()
                                    .flatten();
                                    (idx, res)
                                }
                            });
                            for (idx, excerpt) in futures::future::join_all(futs).await {
                                if let Some(ex) = excerpt {
                                    items[idx].excerpt = Some(ex);
                                }
                            }
                        }
                    }
                }
            }
            let allow_cache = read_top == 0 || items.iter().any(|r| r.excerpt.is_some());
            if !items.is_empty() && allow_cache {
                let mut cache = SEARCH_CACHE.lock().await;
                if let Some(pos) = cache.iter().position(|(k, _, _, _)| k == &cache_key) {
                    cache.remove(pos);
                } else if cache.len() >= MAX_SEARCH_CACHE_ENTRIES {
                    cache.remove(0);
                }
                cache.push((cache_key, Instant::now(), eng.clone(), items.clone()));
            }
            (eng, items)
        };

        if results.is_empty() {
            // Loud failure: an empty list would read to the model as
            // "this information does not exist online".
            return Ok(ToolOutput::error(format!(
                "Search returned no usable results for {:?} across fallback engines. This is a channel/result failure, NOT proof the information is missing. Retry once with shorter English keywords, then report the gap honestly if it persists.",
                query
            )));
        }

        let has_excerpt = results.iter().take(count).any(|r| r.excerpt.is_some());
        results.truncate(count);
        let json_results: Vec<_> = results
            .into_iter()
            .map(|r| {
                let mut item = serde_json::json!({
                    "title": r.title,
                    "url": r.url,
                    "snippet": r.snippet,
                    "source": url_host(&r.url).unwrap_or_default(),
                });
                if let Some(p) = r.published {
                    item["published"] = serde_json::Value::String(p);
                }
                if let Some(ex) = r.excerpt {
                    item["excerpt"] = serde_json::Value::String(ex);
                }
                item
            })
            .collect();

        let next_step = if has_excerpt {
            "Verified `excerpt` text from top result(s) is already included; call `web_fetch(url, query=...)` only if you need another link or more details."
        } else {
            "Open the most relevant URL(s) with `web_fetch(url, query=...)` to read the source before drawing conclusions."
        };

        Ok(ToolOutput::success(serde_json::json!({
            "query": query,
            "engine": engine,
            "count": json_results.len(),
            "results": json_results,
            "next_step": next_step,
        })))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Real capture (2026-11-05) of Bing RSS output, trimmed to two items.
    const RSS_FIXTURE: &str = r#"<?xml version="1.0" encoding="utf-8" ?><rss version="2.0"><channel><title>Bing: rust programming language</title><link>http://www.bing.com:80/search?q=rust+programming+language</link><description>Search results</description><item><title>Rust Programming Language</title><link>https://rust-lang.org/</link><description>Rust is blazingly fast and memory-efficient: with no runtime or garbage collector.</description><pubDate>Wed, 04 Nov 2026 11:02:00 GMT</pubDate></item><item><title>Rust (programming language) - Wikipedia</title><link>https://en.wikipedia.org/wiki/Rust_(programming_language)</link><description>Rust is a general-purpose programming language that emphasizes performance &amp; type safety.</description><pubDate>Wed, 04 Nov 2026 02:12:00 GMT</pubDate></item></channel></rss>"#;

    #[test]
    fn test_parse_rss_fixture() {
        let items = parse_rss_items(RSS_FIXTURE);
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].title, "Rust Programming Language");
        assert_eq!(items[0].url, "https://rust-lang.org/");
        assert_eq!(
            items[0].published.as_deref(),
            Some("Wed, 04 Nov 2026 11:02:00 GMT")
        );
        // Named entity decoded inside snippet.
        assert!(items[1].snippet.contains("performance & type safety"));
    }

    #[test]
    fn test_parse_rss_skips_incomplete_items() {
        let xml = r#"<rss><channel>
            <item><title>Only title</title></item>
            <item><link>https://example.com/</link><description>no title</description></item>
            <item><title>Ok</title><link>javascript:alert(1)</link></item>
            <item><title>Good</title><link>https://example.com/x</link></item>
        </channel></rss>"#;
        let items = parse_rss_items(xml);
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].title, "Good");
    }

    #[test]
    fn test_parse_rss_non_rss_body() {
        assert!(parse_rss_items("<html><body>anomaly page</body></html>").is_empty());
        assert!(parse_rss_items("").is_empty());
    }

    #[test]
    fn test_parse_rss_cdata() {
        let xml = r#"<rss><channel><item><title><![CDATA[Some & title]]></title><link>https://example.com/</link></item></channel></rss>"#;
        let items = parse_rss_items(xml);
        assert_eq!(items[0].title, "Some & title");
    }

    #[test]
    fn test_text_content_entities_and_tags() {
        assert_eq!(text_content("<b>a &amp; b</b>"), "a & b");
        assert_eq!(text_content("&#20013;&#25991;"), "中文");
        assert_eq!(text_content("  multi\n line  text  "), "multi line text");
    }

    #[test]
    fn test_urlencode() {
        assert_eq!(urlencode("rust lang"), "rust+lang");
        assert_eq!(urlencode("a.b-c_d~e"), "a.b-c_d~e");
        // UTF-8 bytes, uppercase hex.
        assert_eq!(urlencode("中"), "%E4%B8%AD");
        assert_eq!(urlencode("q&a=b"), "q%26a%3Db");
    }

    #[test]
    fn test_contains_cjk() {
        assert!(contains_cjk("变频空调 故障"));
        assert!(contains_cjk("スマートホーム"));
        assert!(!contains_cjk("mqtt keepalive"));
        assert!(!contains_cjk("café"));
    }

    #[test]
    fn test_url_host() {
        assert_eq!(
            url_host("https://en.wikipedia.org/wiki/Rust"),
            Some("en.wikipedia.org".to_string())
        );
        assert_eq!(
            url_host("http://example.com"),
            Some("example.com".to_string())
        );
        assert_eq!(url_host("ftp://x"), None);
    }

    #[test]
    fn test_tool_name_and_schema() {
        let tool = WebSearchTool::new();
        assert_eq!(tool.name(), "web_search");
        let params = tool.parameters();
        assert_eq!(
            params["required"].as_array().unwrap().as_slice(),
            &[serde_json::json!("query")]
        );
        // Invariant: no URL-shaped parameter ever — the model must not be
        // able to point this tool at arbitrary hosts.
        let props = params["properties"].as_object().unwrap();
        assert!(props.contains_key("query"));
        assert!(!props.iter().any(|(k, _)| k.contains("url")));
    }

    #[test]
    fn test_sanitize_and_compact_query() {
        assert_eq!(
            sanitize_search_query("请帮我联网搜索一下：MQTT 5.0 协议特性？"),
            "MQTT 5.0 协议特性"
        );
        assert_eq!(
            sanitize_search_query("Please search the web for Mosquitto 2.0 release?"),
            "Mosquitto 2.0 release"
        );
        let compact = compact_fallback_query(
            "what is the latest stable version of eclipse mosquitto broker and security fixes",
        )
        .unwrap();
        assert!(compact.split_whitespace().count() <= 6);
        assert!(compact.contains("eclipse"));
    }

    #[test]
    fn test_parse_wikipedia_json() {
        let json = r#"{
          "query": {
            "search": [
              {"title": "MQTT", "snippet": "<span class=\"searchmatch\">MQTT</span> is an OASIS standard messaging protocol.", "timestamp": "2026-01-01T00:00:00Z"}
            ]
          }
        }"#;
        let items = parse_wikipedia_json(json, false);
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].url, "https://en.wikipedia.org/wiki/MQTT");
        assert!(items[0].snippet.contains("OASIS standard"));
    }

    #[test]
    fn test_parse_searxng_tavily_bocha_brave_json() {
        let searx =
            r#"{"results":[{"title":"SX","url":"https://docs.rs/sx","content":"fast search"}]}"#;
        assert_eq!(parse_searxng_json(searx).len(), 1);

        let long_body = "x".repeat(300);
        let tavily = serde_json::json!({"results":[{"title":"TV","url":"https://example.org/t","content":long_body}]}).to_string();
        let tv = parse_tavily_json(&tavily);
        assert_eq!(tv.len(), 1);
        assert!(tv[0].excerpt.is_some());

        let bocha = r#"{"data":{"webPages":{"value":[{"name":"博查测试","url":"https://bocha.example.cn/1","snippet":"短摘要","summary":"完整总结内容"}]}}}"#;
        let bc = parse_bocha_json(bocha);
        assert_eq!(bc.len(), 1);
        assert_eq!(bc[0].excerpt.as_deref(), Some("完整总结内容"));

        let brave = r#"{"web":{"results":[{"title":"BV","url":"https://brave.example.com","description":"brave desc","age":"2 days ago"}]}}"#;
        assert_eq!(parse_brave_json(brave).len(), 1);
    }

    #[test]
    fn test_dedup_and_clean_results() {
        let items = vec![
            SearchResult {
                title: "Pin".into(),
                url: "https://www.pinterest.com/pin/1".into(),
                snippet: "".into(),
                published: None,
                excerpt: None,
            },
            SearchResult {
                title: "Doc".into(),
                url: "https://docs.example.com/a?utm_source=bing".into(),
                snippet: "".into(),
                published: None,
                excerpt: None,
            },
            SearchResult {
                title: "DocDup".into(),
                url: "https://docs.example.com/a/".into(),
                snippet: "".into(),
                published: None,
                excerpt: None,
            },
        ];
        let cleaned = dedup_and_clean_results(items);
        assert_eq!(cleaned.len(), 2);
        assert_eq!(cleaned[0].title, "Doc");
        assert_eq!(cleaned[1].title, "Pin");
    }

    #[test]
    fn test_parse_ddg_html() {
        let html = r#"
          <div class="result">
            <a rel="nofollow" class="result__a" href="//duckduckgo.com/l/?uddg=https%3A%2F%2Fmosquitto.org%2F&amp;rut=abc">Eclipse Mosquitto</a>
            <a class="result__snippet">Open source MQTT broker</a>
          </div>"#;
        let items = parse_ddg_html(html);
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].url, "https://mosquitto.org/");
        assert_eq!(items[0].snippet, "Open source MQTT broker");
    }

    #[test]
    fn test_search_cache_key_includes_count_and_read_top() {
        assert_ne!(
            search_cache_key("mosquitto", 2, 0),
            search_cache_key("mosquitto", 10, 0)
        );
        assert_eq!(
            search_cache_key("Mosquitto ", 5, 1),
            search_cache_key("mosquitto", 5, 1)
        );
    }

    #[test]
    fn ddg_anomaly_keyword_in_query_and_sanitize_boundary_regressions() {
        assert_eq!(
            sanitize_search_query("search forward error correction"),
            "search forward error correction"
        );
        assert_eq!(
            sanitize_search_query("look upstream dns resolver"),
            "look upstream dns resolver"
        );
        let ddg = r#"
          <form><input name="q" value="mqtt anomaly detection challenge" /></form>
          <div class="result">
            <a class="result__a" href="https://example.com/one">Result One</a>
          </div>
          <div class="result">
            <a class="result__a" href="https://example.com/two">Result Two</a>
            <a class="result__snippet">Anomaly challenge snippet</a>
          </div>"#;
        let items = parse_ddg_html(ddg);
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].snippet, "");
        assert_eq!(items[1].snippet, "Anomaly challenge snippet");
    }

    #[test]
    fn ddg_attr_order_ads_filter_and_hyphenated_sanitize_regressions() {
        assert_eq!(
            sanitize_search_query("look up-to-date MQTT spec"),
            "look up-to-date MQTT spec"
        );
        assert_eq!(
            sanitize_search_query("search for-each loop"),
            "search for-each loop"
        );

        let ddg = r#"
          <div class="result">
            <a href="https://duckduckgo.com/y.js?ad_domain=spam.example" class="result__a">Sponsored Ad</a>
          </div>
          <div class="result">
            <a rel="nofollow" href='//duckduckgo.com/l/?uddg=https%3A%2F%2Fmosquitto.org%2F' class='result__a'>Eclipse Mosquitto</a>
            <span class='result__snippet'>Attr order swapped snippet</span>
          </div>"#;
        let items = parse_ddg_html(ddg);
        assert_eq!(
            items.len(),
            1,
            "ad link should be dropped and swapped attrs parsed"
        );
        assert_eq!(items[0].url, "https://mosquitto.org/");
        assert_eq!(items[0].snippet, "Attr order swapped snippet");
    }

    #[test]
    fn budget_timeout_ddg_domain_and_url_case_preservation() {
        let tool = WebSearchTool::new();
        let outer = tool
            .execution_timeout(&serde_json::json!({"query": "test"}))
            .unwrap();
        assert!(outer > SEARCH_TOTAL_BUDGET);

        let now = Instant::now();
        assert_eq!(
            WebSearchTool::remaining_budget(
                now + std::time::Duration::from_secs(2),
                std::time::Duration::from_secs(7)
            )
            .map(|d| d <= std::time::Duration::from_secs(2)),
            Some(true)
        );
        assert!(WebSearchTool::remaining_budget(now, std::time::Duration::from_secs(7)).is_none());

        assert_eq!(
            unwrap_ddg_redirect("https://other.example.com/?uddg=https%3A%2F%2Fevil.example%2F"),
            "https://other.example.com/?uddg=https%3A%2F%2Fevil.example%2F"
        );
        assert_eq!(
            unwrap_ddg_redirect("//duckduckgo.com/l/?uddg=https%3A%2F%2Fdocs.rs%2F"),
            "https://docs.rs/"
        );

        assert_ne!(
            canonical_result_url("https://Example.COM/Watch?v=AbCdEf"),
            canonical_result_url("https://example.com/Watch?v=abcdef")
        );
        assert_eq!(
            canonical_result_url("https://Example.COM/Docs/CasePage/"),
            canonical_result_url("https://example.com/Docs/CasePage?utm_source=bing")
        );
    }
}

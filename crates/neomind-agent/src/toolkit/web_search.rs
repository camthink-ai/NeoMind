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
use std::sync::{Arc, LazyLock, RwLock};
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

/// Wikimedia REST/Action APIs reject generic browser UAs with HTTP 429;
/// Wikimedia robot policy requires an identifying project/version UA.
const WIKI_USER_AGENT: &str = concat!(
    "NeoMind/",
    env!("CARGO_PKG_VERSION"),
    " (https://github.com/camthink-ai/NeoMind; edge-ai-platform)"
);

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

/// Result of an admin connectivity/health check via `/api/settings/web-search/test`.
#[derive(Debug, Clone, serde::Serialize)]
pub struct WebSearchTestReport {
    pub ok: bool,
    pub engine: String,
    pub count: usize,
    pub rejected_count: usize,
    pub latency_ms: u64,
    pub sample_titles: Vec<String>,
    pub error: Option<String>,
}

/// Web search tool — returns structured results without any API key or
/// configuration by default, or uses configured SearXNG/Bocha/Tavily/Brave
/// providers via runtime settings / environment variables.
pub struct WebSearchTool {
    client: reqwest::Client,
    fetcher: super::web_fetch::WebFetchTool,
    config: Option<Arc<RwLock<neomind_storage::WebSearchConfig>>>,
}

fn secret_hash_tag(val: Option<&str>) -> String {
    use sha2::{Digest, Sha256};
    match val.map(str::trim).filter(|v| !v.is_empty()) {
        Some(secret) => {
            let digest = Sha256::digest(secret.as_bytes());
            format!(
                "{:02x}{:02x}{:02x}{:02x}",
                digest[0], digest[1], digest[2], digest[3]
            )
        }
        None => "0".to_string(),
    }
}

fn active_provider_fingerprint_for(cfg: &neomind_storage::WebSearchConfig) -> String {
    format!(
        "p={}|sx={}|bc={}|tv={}|br={}",
        cfg.provider.trim().to_ascii_lowercase(),
        cfg.searxng_url.as_deref().unwrap_or_default().trim(),
        secret_hash_tag(cfg.bocha_api_key.as_deref()),
        secret_hash_tag(cfg.tavily_api_key.as_deref()),
        secret_hash_tag(cfg.brave_api_key.as_deref()),
    )
}

#[cfg(test)]
fn search_cache_key(query: &str, count: usize, read_top: usize) -> String {
    search_cache_key_for(
        &neomind_storage::WebSearchConfig::from_env_or_default(),
        query,
        count,
        read_top,
    )
}

fn search_cache_key_for(
    cfg: &neomind_storage::WebSearchConfig,
    query: &str,
    count: usize,
    read_top: usize,
) -> String {
    format!(
        "{}::c{count}::r{read_top}::{}",
        active_provider_fingerprint_for(cfg),
        query.trim().to_lowercase()
    )
}

/// Validate a SearXNG base URL against SSRF, credential injection, and query/fragment hijacking.
fn is_blocked_searxng_ip(ip: std::net::IpAddr) -> bool {
    match ip {
        std::net::IpAddr::V4(v4) => {
            v4.is_link_local()
                || v4.octets()[0] == 0
                || v4.is_broadcast()
                || v4.is_multicast()
                || v4.octets()[0] >= 240
                || v4 == std::net::Ipv4Addr::new(100, 100, 100, 200)
        }
        std::net::IpAddr::V6(v6) => {
            let is_link_local_v6 = (v6.segments()[0] & 0xffc0) == 0xfe80;
            let is_aws_ipv6_imds =
                v6 == std::net::Ipv6Addr::new(0xfd00, 0x0ec2, 0, 0, 0, 0, 0, 0x0254);
            let embedded_v4_blocked = v6
                .to_ipv4()
                .is_some_and(|v4| is_blocked_searxng_ip(std::net::IpAddr::V4(v4)));
            v6.is_unspecified()
                || v6.is_multicast()
                || is_link_local_v6
                || is_aws_ipv6_imds
                || embedded_v4_blocked
        }
    }
}

/// Loopback / LAN hosts remain allowed for self-hosted instances, while cloud metadata endpoints,
/// link-local, unspecified, broadcast, multicast, CGNAT IMDS, and 0.0.0.0/8 addresses are blocked.
pub fn validate_searxng_url(raw: &str) -> std::result::Result<reqwest::Url, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("SearXNG URL cannot be empty".to_string());
    }
    let parsed = reqwest::Url::parse(trimmed).map_err(|e| format!("Invalid searxng_url: {e}"))?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return Err("searxng_url must use http or https".to_string());
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err("searxng_url must not contain embedded credentials".to_string());
    }
    if parsed.query().is_some() || parsed.fragment().is_some() {
        return Err("searxng_url must not contain query parameters or fragments".to_string());
    }
    let host_str = parsed
        .host_str()
        .map(str::trim)
        .filter(|h| !h.is_empty())
        .ok_or_else(|| "searxng_url must include a host".to_string())?;
    let host_lower = host_str.trim_end_matches('.').to_ascii_lowercase();
    if matches!(
        host_lower.as_str(),
        "metadata.google.internal"
            | "metadata.goog"
            | "metadata.azure.com"
            | "metadata.tencentyun.com"
            | "instance-data"
            | "instance-data.ec2.internal"
            | "169.254.169.254"
    ) {
        return Err(format!(
            "searxng_url host '{host_lower}' is blocked (cloud metadata endpoint)"
        ));
    }
    let bare_host = host_lower.trim_start_matches('[').trim_end_matches(']');
    if let Ok(ip) = bare_host.parse::<std::net::IpAddr>() {
        if is_blocked_searxng_ip(ip) {
            return Err(format!(
                "searxng_url IP address '{ip}' is blocked (link-local/unspecified/multicast/metadata)"
            ));
        }
    }
    Ok(parsed)
}

fn searxng_client() -> Result<&'static reqwest::Client> {
    static SEARXNG_CLIENT: std::sync::OnceLock<std::result::Result<reqwest::Client, String>> =
        std::sync::OnceLock::new();
    let res = SEARXNG_CLIENT.get_or_init(|| {
        reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .map_err(|e| format!("Failed to build SearXNG client: {e}"))
    });
    res.as_ref().map_err(|e| ToolError::Execution(e.clone()))
}

impl WebSearchTool {
    pub fn new() -> Self {
        Self::build(None)
    }

    /// Construct a `WebSearchTool` backed by live shared settings (`ServerState.web_search_config`).
    pub fn with_shared_config(config: Arc<RwLock<neomind_storage::WebSearchConfig>>) -> Self {
        Self::build(Some(config))
    }

    fn build(config: Option<Arc<RwLock<neomind_storage::WebSearchConfig>>>) -> Self {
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
            config,
        }
    }

    fn resolved_config(&self) -> neomind_storage::WebSearchConfig {
        if let Some(shared) = &self.config {
            return shared.read().unwrap_or_else(|e| e.into_inner()).clone();
        }
        neomind_storage::WebSearchConfig::from_env_or_default()
    }

    /// Run a live uncached search probe using the current resolved config.
    pub async fn test_search(&self, query: &str) -> WebSearchTestReport {
        let cfg = self.resolved_config();
        self.test_search_with_config(query, &cfg).await
    }

    /// Run a live uncached search probe using an explicit (e.g. unsaved draft) configuration.
    pub async fn test_search_with_config(
        &self,
        query: &str,
        cfg: &neomind_storage::WebSearchConfig,
    ) -> WebSearchTestReport {
        let q = sanitize_search_query(query.trim());
        let effective_q = if q.is_empty() {
            "NeoMind".to_string()
        } else {
            q
        };
        let started_at = Instant::now();
        let deadline = started_at + SEARCH_TOTAL_BUDGET;
        match self
            .run_provider_chain(cfg, &effective_q, 5, deadline)
            .await
        {
            Ok((engine, results, rejected_count)) => {
                let sample_titles = results
                    .iter()
                    .take(3)
                    .map(|r| r.title.clone())
                    .collect::<Vec<_>>();
                let ok = !results.is_empty();
                WebSearchTestReport {
                    ok,
                    engine,
                    count: results.len(),
                    rejected_count,
                    latency_ms: started_at.elapsed().as_millis() as u64,
                    sample_titles,
                    error: if ok {
                        None
                    } else {
                        Some("Search returned no usable results".to_string())
                    },
                }
            }
            Err(err) => WebSearchTestReport {
                ok: false,
                engine: cfg.provider.clone(),
                count: 0,
                rejected_count: 0,
                latency_ms: started_at.elapsed().as_millis() as u64,
                sample_titles: Vec::new(),
                error: Some(err.to_string()),
            },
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
                .header("User-Agent", WIKI_USER_AGENT)
                .send()
                .await
                .map_err(|e| ToolError::Execution(format!("Wikipedia search failed: {e}")))?;
            if !resp.status().is_success() {
                tracing::warn!(
                    provider = "wikipedia",
                    status = resp.status().as_u16(),
                    "Wikipedia search returned non-2xx"
                );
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
                tracing::warn!(
                    provider = "duckduckgo",
                    status = resp.status().as_u16(),
                    "DuckDuckGo HTML search returned non-2xx"
                );
                return Ok(Vec::new());
            }
            let body = Self::read_text_capped(resp).await?;
            let items = parse_ddg_html(&body);
            if items.is_empty() {
                tracing::debug!(
                    provider = "duckduckgo",
                    body_len = body.len(),
                    "DuckDuckGo HTML returned 0 usable items (likely bot/anomaly page)"
                );
            }
            Ok(items)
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
        let mut url = validate_searxng_url(base_url).map_err(ToolError::InvalidArguments)?;
        let host_raw = url
            .host_str()
            .ok_or_else(|| ToolError::InvalidArguments("searxng_url missing host".to_string()))?
            .to_string();
        let host_bare = host_raw.trim_start_matches('[').trim_end_matches(']');
        let pinned_client = if host_bare.parse::<std::net::IpAddr>().is_ok() {
            None
        } else {
            let port = url.port_or_known_default().unwrap_or(80);
            let addrs: Vec<std::net::SocketAddr> =
                tokio::time::timeout(req_timeout, tokio::net::lookup_host((host_bare, port)))
                    .await
                    .map_err(|_| ToolError::Timeout)?
                    .map_err(|e| ToolError::Execution(format!("SearXNG DNS lookup failed: {e}")))?
                    .collect();
            if addrs.is_empty() {
                return Err(ToolError::Execution(format!(
                    "SearXNG host '{host_bare}' did not resolve to any address"
                )));
            }
            for addr in &addrs {
                if is_blocked_searxng_ip(addr.ip()) {
                    return Err(ToolError::InvalidArguments(format!(
                        "searxng_url host '{host_bare}' resolved to blocked IP '{}'",
                        addr.ip()
                    )));
                }
            }
            let client = reqwest::Client::builder()
                .redirect(reqwest::redirect::Policy::none())
                .resolve_to_addrs(host_bare, &addrs)
                .build()
                .map_err(|e| {
                    ToolError::Execution(format!("Failed to build SearXNG client: {e}"))
                })?;
            Some(client)
        };
        let searx_client = match pinned_client.as_ref() {
            Some(c) => c,
            None => searxng_client()?,
        };

        let lang = if contains_cjk(query) {
            "zh-CN"
        } else {
            "en-US"
        };
        {
            let path = url.path().trim_end_matches('/');
            let base_path = path.strip_suffix("/search").unwrap_or(path);
            let search_path = if base_path.is_empty() {
                "/search".to_string()
            } else {
                format!("{base_path}/search")
            };
            url.set_path(&search_path);
        }
        url.query_pairs_mut()
            .append_pair("q", query)
            .append_pair("format", "json")
            .append_pair("language", lang);

        tokio::time::timeout(req_timeout, async {
            let resp = searx_client
                .get(url)
                .timeout(req_timeout)
                .header("User-Agent", USER_AGENT)
                .send()
                .await
                .map_err(|e| ToolError::Execution(format!("SearXNG request failed: {e}")))?;
            if !resp.status().is_success() {
                return Err(ToolError::Execution(format!(
                    "SearXNG returned HTTP {}",
                    resp.status().as_u16()
                )));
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
                return Err(ToolError::Execution(format!(
                    "Bocha returned HTTP {}",
                    resp.status().as_u16()
                )));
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
                return Err(ToolError::Execution(format!(
                    "Tavily returned HTTP {}",
                    resp.status().as_u16()
                )));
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
                return Err(ToolError::Execution(format!(
                    "Brave returned HTTP {}",
                    resp.status().as_u16()
                )));
            }
            let body = Self::read_text_capped(resp).await?;
            Ok(parse_brave_json(&body))
        })
        .await
        .map_err(|_| ToolError::Timeout)?
    }

    async fn try_configured_provider(
        &self,
        provider: &str,
        credential: &str,
        query: &str,
        count: usize,
        deadline: Instant,
    ) -> Result<Vec<SearchResult>> {
        let Some(budget) = Self::remaining_budget(deadline, CONFIGURED_PROVIDER_TIMEOUT) else {
            return Err(ToolError::Timeout);
        };
        match provider {
            "searxng" => self.search_searxng(credential, query, budget).await,
            "bocha" => self.search_bocha(credential, query, count, budget).await,
            "tavily" => self.search_tavily(credential, query, count, budget).await,
            "brave" => self.search_brave(credential, query, count, budget).await,
            other => Err(ToolError::InvalidArguments(format!(
                "Unknown search provider: {other}"
            ))),
        }
    }

    /// Orchestrate configured provider or keyless multi-engine fallback chain within `deadline`.
    async fn run_provider_chain(
        &self,
        cfg: &neomind_storage::WebSearchConfig,
        query: &str,
        count: usize,
        deadline: Instant,
    ) -> Result<(String, Vec<SearchResult>, usize)> {
        let mode = cfg.provider.trim().to_ascii_lowercase();
        if mode == "disabled" {
            return Err(ToolError::Execution(
                "Web search is disabled by administrator settings".to_string(),
            ));
        }

        // Explicit pinned provider mode: try only the selected provider.
        match mode.as_str() {
            "searxng" => {
                let url = cfg
                    .searxng_url
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| {
                        ToolError::InvalidArguments("SearXNG URL is not configured".to_string())
                    })?;
                let items = self
                    .try_configured_provider("searxng", url, query, count, deadline)
                    .await?;
                return Ok(("searxng".to_string(), items, 0));
            }
            "bocha" => {
                let key = cfg
                    .bocha_api_key
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| {
                        ToolError::InvalidArguments("Bocha API key is not configured".to_string())
                    })?;
                let items = self
                    .try_configured_provider("bocha", key, query, count, deadline)
                    .await?;
                return Ok(("bocha".to_string(), items, 0));
            }
            "tavily" => {
                let key = cfg
                    .tavily_api_key
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| {
                        ToolError::InvalidArguments("Tavily API key is not configured".to_string())
                    })?;
                let items = self
                    .try_configured_provider("tavily", key, query, count, deadline)
                    .await?;
                return Ok(("tavily".to_string(), items, 0));
            }
            "brave" => {
                let key = cfg
                    .brave_api_key
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| {
                        ToolError::InvalidArguments("Brave API key is not configured".to_string())
                    })?;
                let items = self
                    .try_configured_provider("brave", key, query, count, deadline)
                    .await?;
                return Ok(("brave".to_string(), items, 0));
            }
            _ => {}
        }

        // Auto mode: try configured providers in order, then keyless fallback chain.
        let mut rejected_count = 0usize;

        for (provider, cred) in [
            ("searxng", cfg.searxng_url.as_deref()),
            ("bocha", cfg.bocha_api_key.as_deref()),
            ("tavily", cfg.tavily_api_key.as_deref()),
            ("brave", cfg.brave_api_key.as_deref()),
        ] {
            if let Some(val) = cred.map(str::trim).filter(|s| !s.is_empty()) {
                match self
                    .try_configured_provider(provider, val, query, count, deadline)
                    .await
                {
                    Ok(items) if !items.is_empty() => {
                        return Ok((provider.to_string(), items, 0));
                    }
                    Ok(_) => {}
                    Err(e) => {
                        tracing::warn!(provider = provider, error = %e, "Configured search provider failed");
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
            let ep_tag = if *ep == BING_CN_RSS {
                "bing-cn"
            } else {
                "bing"
            };
            match self.search_bing_rss_endpoint(ep, query, budget).await {
                Ok(items) if !items.is_empty() => {
                    let raw_count = items.len();
                    let (kept, dropped) = filter_relevant_results(query, items);
                    rejected_count += dropped;
                    if kept.is_empty() {
                        tracing::warn!(
                            provider = ep_tag,
                            query = %query,
                            raw_count,
                            kept_count = 0,
                            reason = "relevance_rejected",
                            "Search provider results rejected by relevance gate"
                        );
                        continue;
                    }
                    merged.extend(kept);
                    engine_tag = ep_tag;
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
                                let raw_count = items.len();
                                let (kept, dropped) = filter_relevant_results(&compact_q, items);
                                rejected_count += dropped;
                                if kept.is_empty() {
                                    tracing::warn!(
                                        provider = "bing-compact",
                                        query = %compact_q,
                                        raw_count,
                                        kept_count = 0,
                                        reason = "relevance_rejected",
                                        "Search provider results rejected by relevance gate"
                                    );
                                } else {
                                    merged.extend(kept);
                                    engine_tag = "bing-compact";
                                }
                            }
                        }
                    }
                }
            }
        }

        if merged.is_empty() {
            if let Some(budget) = Self::remaining_budget(deadline, PROVIDER_TIMEOUT_SECONDARY) {
                let wiki_q = wikipedia_search_query(query);
                if let Ok(wiki_items) = self.search_wikipedia(&wiki_q, budget).await {
                    if !wiki_items.is_empty() {
                        let raw_count = wiki_items.len();
                        let (kept, dropped) = filter_relevant_results(&wiki_q, wiki_items);
                        rejected_count += dropped;
                        if kept.is_empty() {
                            tracing::warn!(
                                provider = "wikipedia",
                                query = %wiki_q,
                                raw_count,
                                kept_count = 0,
                                reason = "relevance_rejected",
                                "Wikipedia fallback results rejected by relevance gate"
                            );
                        } else {
                            engine_tag = "wikipedia";
                            merged.extend(kept);
                        }
                    }
                }
            }
        }

        if merged.is_empty() {
            if let Some(budget) = Self::remaining_budget(deadline, PROVIDER_TIMEOUT_SECONDARY) {
                if let Ok(ddg_items) = self.search_ddg_html(query, budget).await {
                    if !ddg_items.is_empty() {
                        let raw_count = ddg_items.len();
                        let (kept, dropped) = filter_relevant_results(query, ddg_items);
                        rejected_count += dropped;
                        if kept.is_empty() {
                            tracing::warn!(
                                provider = "duckduckgo",
                                query = %query,
                                raw_count,
                                kept_count = 0,
                                reason = "relevance_rejected",
                                "Search provider results rejected by relevance gate"
                            );
                        } else {
                            engine_tag = "duckduckgo";
                            merged.extend(kept);
                        }
                    }
                }
            }
        }

        if merged.is_empty() {
            if let Some(err) = last_err {
                return Err(err);
            }
        }

        Ok((
            engine_tag.to_string(),
            dedup_and_clean_results(merged),
            rejected_count,
        ))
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

const CJK_BOILERPLATE: &[&str] = &[
    "官方网站",
    "官网",
    "有什么",
    "推荐",
    "地址",
    "附近",
    "名单",
    "列表",
    "怎么",
    "如何",
    "什么",
    "哪些",
    "哪里",
    "查询",
    "汇总",
    "大全",
    "排行榜",
    "排名",
    "文档",
    "教程",
    "下载",
    "参数",
    "简介",
    "介绍",
    "详情",
    "价格",
];

fn is_year_token(s: &str) -> bool {
    s.len() == 4
        && s.bytes().all(|b| b.is_ascii_digit())
        && matches!(s.parse::<u16>(), Ok(2020..=2035))
}

/// Normalize a search query for Wikipedia MediaWiki CirrusSearch fallback by stripping
/// CJK boilerplate phrases and (on CJK queries) bare year tokens / punctuation.
pub(crate) fn wikipedia_search_query(query: &str) -> String {
    let mut cleaned = query.to_string();
    for bp in CJK_BOILERPLATE {
        if cleaned.contains(bp) {
            cleaned = cleaned.replace(bp, " ");
        }
    }
    if contains_cjk(query) {
        for punct in ['?', '？', '。', '，', ','] {
            cleaned = cleaned.replace(punct, " ");
        }
        cleaned = cleaned
            .split_whitespace()
            .filter(|tok| !is_year_token(tok))
            .collect::<Vec<_>>()
            .join(" ");
    } else {
        cleaned = cleaned.split_whitespace().collect::<Vec<_>>().join(" ");
    }
    if cleaned.is_empty() {
        cleaned = query.to_string();
    }
    compact_fallback_query(&cleaned).unwrap_or(cleaned)
}

/// Extract grouped concept facets (distinct ASCII tokens and cleaned CJK segments -> bigrams)
/// from a search query so multi-concept SERP degradation can be detected per facet.
pub(crate) fn extract_relevance_facets(query: &str) -> Vec<Vec<String>> {
    const ASCII_STOPWORDS: &[&str] = &[
        "the",
        "a",
        "an",
        "of",
        "for",
        "to",
        "in",
        "on",
        "at",
        "by",
        "with",
        "from",
        "what",
        "how",
        "why",
        "when",
        "where",
        "who",
        "which",
        "is",
        "are",
        "was",
        "were",
        "be",
        "been",
        "and",
        "or",
        "not",
        "no",
        "latest",
        "about",
        "near",
        "list",
        "recommend",
        "recommended",
        "address",
        "best",
        "top",
        "review",
        "guide",
    ];
    const CJK_FILLER_CHARS: &[char] = &['的', '了', '吗', '呢', '与', '或'];

    fn is_cjk_char(c: char) -> bool {
        matches!(c,
            '\u{3400}'..='\u{4DBF}'
            | '\u{4E00}'..='\u{9FFF}'
            | '\u{F900}'..='\u{FAFF}'
            | '\u{3040}'..='\u{30FF}'
            | '\u{AC00}'..='\u{D7AF}'
        )
    }

    fn dotted_abbrev_at(chars: &[char], i: usize) -> Option<(&'static str, &'static str)> {
        if i + 4 > chars.len() || chars[i + 1] != '.' || chars[i + 3] != '.' {
            return None;
        }
        let left_ok = i == 0 || (!chars[i - 1].is_ascii_alphanumeric() && chars[i - 1] != '.');
        let right_ok = i + 4 == chars.len() || !chars[i + 4].is_ascii_alphanumeric();
        if !left_ok || !right_ok {
            return None;
        }
        match (chars[i], chars[i + 2]) {
            ('a', 'i') => Some(("ai", "a.i.")),
            ('u', 's') => Some(("us", "u.s.")),
            ('u', 'k') => Some(("uk", "u.k.")),
            _ => None,
        }
    }

    let mut facets: Vec<Vec<String>> = Vec::new();
    let mut ascii_seen = std::collections::HashSet::new();

    // 1. ASCII alphanumeric / tech tokens (e.g. a.i. / u.s. / u.k. with dotted aliases, c++ / c# preserved).
    let lower_chars: Vec<char> = query.chars().map(|c| c.to_ascii_lowercase()).collect();
    let mut i = 0usize;
    let mut ascii_buf = String::new();
    while i < lower_chars.len() {
        let ch = lower_chars[i];
        if ascii_buf.is_empty() {
            if let Some((short, dotted)) = dotted_abbrev_at(&lower_chars, i) {
                if ascii_seen.insert(short.to_string()) {
                    facets.push(vec![short.to_string(), dotted.to_string()]);
                }
                i += 4;
                continue;
            }
        }
        if ch.is_ascii_alphanumeric() {
            ascii_buf.push(ch);
            // Keep tech suffixes like `c++` / `c#` attached to `c`.
            if ascii_buf == "c" {
                if i + 2 < lower_chars.len()
                    && lower_chars[i + 1] == '+'
                    && lower_chars[i + 2] == '+'
                {
                    if ascii_seen.insert("c++".to_string()) {
                        facets.push(vec!["c++".to_string()]);
                    }
                    ascii_buf.clear();
                    i += 3;
                    continue;
                }
                if i + 1 < lower_chars.len() && lower_chars[i + 1] == '#' {
                    if ascii_seen.insert("c#".to_string()) {
                        facets.push(vec!["c#".to_string()]);
                    }
                    ascii_buf.clear();
                    i += 2;
                    continue;
                }
            }
        } else if !ascii_buf.is_empty() {
            if ascii_buf.len() >= 2
                && !ASCII_STOPWORDS.contains(&ascii_buf.as_str())
                && !is_year_token(&ascii_buf)
            {
                let tok = std::mem::take(&mut ascii_buf);
                if ascii_seen.insert(tok.clone()) {
                    facets.push(vec![tok]);
                }
            } else {
                ascii_buf.clear();
            }
        }
        i += 1;
    }
    if !ascii_buf.is_empty()
        && ascii_buf.len() >= 2
        && !ASCII_STOPWORDS.contains(&ascii_buf.as_str())
        && !is_year_token(&ascii_buf)
        && ascii_seen.insert(ascii_buf.clone())
    {
        facets.push(vec![ascii_buf]);
    }

    // 2. Contiguous CJK runs -> strip boilerplate -> 1 facet per cleaned segment (per-segment dedup).
    let mut cjk_runs: Vec<String> = Vec::new();
    let mut cur_run = String::new();
    for ch in query.chars() {
        if is_cjk_char(ch) && !CJK_FILLER_CHARS.contains(&ch) {
            cur_run.push(ch);
        } else if !cur_run.is_empty() {
            cjk_runs.push(std::mem::take(&mut cur_run));
        }
    }
    if !cur_run.is_empty() {
        cjk_runs.push(cur_run);
    }

    let mut cjk_facet_keys = std::collections::HashSet::new();
    for run in &cjk_runs {
        let run_char_count = run.chars().count();
        let mut cleaned = run.clone();
        for bp in CJK_BOILERPLATE {
            cleaned = cleaned.replace(bp, " ");
        }
        for seg in cleaned.split_whitespace() {
            let chars: Vec<char> = seg.chars().collect();
            if chars.len() == 1 && run_char_count >= 2 {
                // Orphaned 1-char remnant after stripping boilerplate inside a multi-char run.
                continue;
            }
            let mut seg_seen = std::collections::HashSet::new();
            let mut facet_terms: Vec<String> = Vec::new();
            if chars.len() == 1 {
                let t = chars[0].to_string();
                if seg_seen.insert(t.clone()) {
                    facet_terms.push(t);
                }
            } else {
                for w in chars.windows(2) {
                    let t: String = w.iter().collect();
                    if seg_seen.insert(t.clone()) {
                        facet_terms.push(t);
                    }
                }
            }
            if !facet_terms.is_empty() && cjk_facet_keys.insert(facet_terms.join("\0")) {
                facets.push(facet_terms);
            }
        }
    }

    // Fallback when query consisted solely of boilerplate words.
    if facets.is_empty() {
        let mut fallback_seen = std::collections::HashSet::new();
        for raw_tok in query.split_whitespace() {
            let low = raw_tok.to_lowercase();
            if (low.chars().count() >= 2 || raw_tok.chars().any(is_cjk_char))
                && fallback_seen.insert(low.clone())
            {
                facets.push(vec![low]);
            }
        }
    }

    facets
}

/// Extract distinctive ASCII tokens and CJK bigrams/terms from a search query,
/// stripping generic boilerplate words that cause false matches on poisoned SERPs.
#[allow(dead_code)]
pub(crate) fn extract_relevance_terms(query: &str) -> Vec<String> {
    extract_relevance_facets(query)
        .into_iter()
        .flatten()
        .collect()
}

/// Match `term` against `haystack`, enforcing ASCII word boundaries for short
/// (<= 3 char) ASCII terms like `"ai"` or `"go"` so they do not match inside
/// unrelated poisoned strings such as `"email"` or `"google"`.
fn haystack_matches_term(haystack: &str, term: &str) -> bool {
    let is_dotted_abbrev = matches!(term, "a.i." | "u.s." | "u.k.");
    let require_ascii_boundary = is_dotted_abbrev
        || (term.is_ascii() && term.len() <= 3 && term.chars().all(|c| c.is_ascii_alphanumeric()));
    if !require_ascii_boundary {
        return haystack.contains(term);
    }
    let bytes = haystack.as_bytes();
    let mut search_from = 0usize;
    while let Some(rel) = haystack[search_from..].find(term) {
        let start = search_from + rel;
        let end = start + term.len();
        let left_ok = start == 0
            || (!bytes[start - 1].is_ascii_alphanumeric()
                && (!is_dotted_abbrev || bytes[start - 1] != b'.'));
        let right_ok = end >= bytes.len() || !bytes[end].is_ascii_alphanumeric();
        if left_ok && right_ok {
            return true;
        }
        search_from = start + 1;
        while search_from < bytes.len() && !haystack.is_char_boundary(search_from) {
            search_from += 1;
        }
    }
    false
}

/// Filter scraped search results by lexical relevance to `query` and detect batch poisoning.
/// Returns `(kept_results, rejected_count)`. When an entire batch appears poisoned (0 relevant
/// results, or only 1 coincidental single-term match out of >= 5 raw results for a multi-term
/// query), returns an empty `Vec` so the provider chain continues to fallback engines.
pub(crate) fn filter_relevant_results(
    query: &str,
    items: Vec<SearchResult>,
) -> (Vec<SearchResult>, usize) {
    if items.is_empty() {
        return (items, 0);
    }
    let facets = extract_relevance_facets(query);
    if facets.is_empty() {
        return (items, 0);
    }
    let mut flat_seen = std::collections::HashSet::new();
    let flat_terms: Vec<&str> = facets
        .iter()
        .flatten()
        .map(String::as_str)
        .filter(|t| flat_seen.insert(*t))
        .collect();
    let has_ascii_facet = facets.iter().any(|f| f.iter().all(|t| t.is_ascii()));
    let has_cjk_facet = facets.iter().any(|f| f.iter().any(|t| !t.is_ascii()));
    let is_mixed_script = has_ascii_facet && has_cjk_facet;

    let raw_count = items.len();
    let mut scored: Vec<((usize, usize), SearchResult)> = Vec::new();
    let mut best_facet_hits = 0usize;
    let mut best_term_hits = 0usize;

    for item in items {
        let decoded_url = urldecode(&item.url);
        let haystack = format!(
            "{} {} {} {}",
            item.title, item.snippet, item.url, decoded_url
        )
        .to_lowercase();
        let facet_hits = facets
            .iter()
            .filter(|f| {
                f.iter()
                    .any(|t| haystack_matches_term(&haystack, t.as_str()))
            })
            .count();
        let term_hits = flat_terms
            .iter()
            .filter(|&&t| haystack_matches_term(&haystack, t))
            .count();
        if facet_hits >= 1 {
            best_facet_hits = best_facet_hits.max(facet_hits);
            best_term_hits = best_term_hits.max(term_hits);
            scored.push(((facet_hits, term_hits), item));
        }
    }

    if scored.is_empty() {
        return (Vec::new(), raw_count);
    }

    // Single coincidental 1-term hit inside a large (>= 5) otherwise completely unrelated batch
    // on a multi-term query indicates SERP poisoning.
    if raw_count >= 5 && scored.len() == 1 && flat_terms.len() >= 2 && best_term_hits == 1 {
        return (Vec::new(), raw_count);
    }

    // Multi-concept SERP degradation: every returned page matches only a single facet
    // (e.g. generic city pages when searching `"厦门 医院"` or `"厦门 三甲医院"`).
    // Mixed-script queries (e.g. `"ESP32 数据手册"`) stay exempt so legitimate English
    // official docs matching the ASCII entity facet are not dropped.
    if !is_mixed_script && raw_count >= 3 && facets.len() >= 2 && best_facet_hits == 1 {
        return (Vec::new(), raw_count);
    }

    // Unspaced compound CJK prefix-truncation: e.g. `"厦门三甲医院"` (5 bigrams) returning
    // 5+ pages that only match the prefix bigram `"厦门"`.
    if raw_count >= 5 && facets.len() == 1 && flat_terms.len() >= 4 && best_term_hits == 1 {
        return (Vec::new(), raw_count);
    }

    // Stable-sort so multi-facet hits (and tie-broken higher term_hits) rank ahead of
    // generic single-facet hits while preserving engine order on equal scores.
    scored.sort_by_key(|a| (std::cmp::Reverse(a.0 .0), std::cmp::Reverse(a.0 .1)));

    let kept: Vec<SearchResult> = scored.into_iter().map(|(_, item)| item).collect();
    let rejected = raw_count.saturating_sub(kept.len());
    (kept, rejected)
}

fn search_next_step(is_zh: bool, has_excerpt: bool) -> &'static str {
    match (is_zh, has_excerpt) {
        (true, true) => "已包含前排结果的网页摘录；如需查看其他链接或更多细节再调用 web_fetch(url, query=...)。",
        (true, false) => "如需核实细节，请用 web_fetch(url, query=...) 打开最相关链接；若结果不足请直接向用户说明，不要重复相近搜索。",
        (false, true) => "Verified `excerpt` text from top result(s) is already included; call `web_fetch(url, query=...)` only if you need another link or more details.",
        (false, false) => "Open the most relevant URL(s) with `web_fetch(url, query=...)` to read the source before drawing conclusions; if results are insufficient, inform the user instead of repeating similar searches.",
    }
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

        let started_at = Instant::now();
        let is_zh = contains_cjk(&query);
        tracing::info!(query = %query, count = count, read_top = read_top, "Web search");

        let cfg = self.resolved_config();
        let cache_key = search_cache_key_for(&cfg, &query, count, read_top);
        let cached = {
            let mut cache = SEARCH_CACHE.lock().await;
            cache.retain(|(_, ts, _, _)| ts.elapsed() < SEARCH_CACHE_TTL);
            cache
                .iter()
                .find(|(k, _, _, _)| k == &cache_key)
                .map(|(_, _, eng, items)| (eng.clone(), items.clone()))
        };
        let was_cached = cached.is_some();

        let deadline = Instant::now() + SEARCH_TOTAL_BUDGET;
        let (engine, mut results, rejected_count) = if let Some((eng, items)) = cached {
            (eng, items, 0usize)
        } else {
            let (eng, mut items, rejected) = match self
                .run_provider_chain(&cfg, &query, count, deadline)
                .await
            {
                Ok(res) => res,
                Err(err) => {
                    tracing::warn!(
                        query = %query,
                        elapsed_ms = started_at.elapsed().as_millis() as u64,
                        error = %err,
                        "Web search failed across fallback engines"
                    );
                    let msg = if is_zh {
                        format!(
                            "联网搜索 {:?} 失败（{err}）。这是搜索引擎渠道或网络故障，并非信息不存在。请勿反复用相近关键词重试，直接诚实告知用户当前搜索渠道受限。",
                            query
                        )
                    } else {
                        format!(
                            "Search failed across fallback engines for {:?}: {err}. This is a channel/network failure, NOT proof the information is missing. Do not repeat similar searches; report the search channel limitation honestly.",
                            query
                        )
                    };
                    return Ok(ToolOutput::error(msg));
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
            (eng, items, rejected)
        };

        if results.is_empty() {
            tracing::warn!(
                query = %query,
                engine = %engine,
                rejected_count,
                elapsed_ms = started_at.elapsed().as_millis() as u64,
                "Web search returned no usable results"
            );
            // Loud failure: an empty list would read to the model as
            // "this information does not exist online".
            let msg = if is_zh {
                format!(
                    "联网搜索未获取到与 {:?} 相关的有效结果（搜索引擎渠道异常或被限流，并非信息不存在）。请勿反复用相近关键词重试，直接诚实告知用户当前搜索渠道受限。",
                    query
                )
            } else {
                format!(
                    "Search returned no usable results for {:?} across fallback engines. This is a channel/result failure, NOT proof the information is missing. Do not repeat similar searches; report the search channel limitation honestly.",
                    query
                )
            };
            return Ok(ToolOutput::error(msg));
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

        tracing::info!(
            query = %query,
            engine = %engine,
            count = json_results.len(),
            rejected_count,
            cached = was_cached,
            elapsed_ms = started_at.elapsed().as_millis() as u64,
            "Web search completed"
        );

        let next_step = search_next_step(is_zh, has_excerpt);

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

    #[test]
    fn relevance_gate_rejects_poisoned_bing_serps_and_keeps_real_results() {
        let poisoned_items = vec![
            SearchResult {
                title: "Instagram".into(),
                url: "https://www.instagram.com/".into(),
                snippet: "Create an account or log in to Instagram.".into(),
                published: None,
                excerpt: None,
            },
            SearchResult {
                title: "钉钉官网下载页面 - 钉钉，AI时代的工作方式".into(),
                url: "https://www.dingtalk.com/download".into(),
                snippet: "下载钉钉软件和APP。".into(),
                published: None,
                excerpt: None,
            },
            SearchResult {
                title: "如何评价曾经的奥比岛和现在的奥比岛？ - 知乎".into(),
                url: "https://www.zhihu.com/question/62314556".into(),
                snippet: "奥比岛的小岛民感觉都很热情友好".into(),
                published: None,
                excerpt: None,
            },
            SearchResult {
                title: "如何查看自己电脑的 IP 地址？ - 知乎".into(),
                url: "https://www.zhihu.com/question/12345".into(),
                snippet: "ipconfig 查看本地计算机的 IP 地址".into(),
                published: None,
                excerpt: None,
            },
        ];

        let (kept, rejected) = filter_relevant_results(
            "厦门 医院 名单 地址 门诊 精神科 心理科 2026",
            poisoned_items,
        );
        assert!(
            kept.is_empty(),
            "poisoned batch must be rejected completely"
        );
        assert_eq!(rejected, 4);

        let legitimate_zh = vec![
            SearchResult {
                title: "厦门市仙岳医院（厦门市精神卫生中心）官网".into(),
                url: "https://www.xianyue.org/".into(),
                snippet: "厦门市精神科、心理科专科医院门诊预约".into(),
                published: None,
                excerpt: None,
            },
            SearchResult {
                title: "Instagram".into(),
                url: "https://www.instagram.com/".into(),
                snippet: "Social media".into(),
                published: None,
                excerpt: None,
            },
        ];
        let (kept_zh, rejected_zh) =
            filter_relevant_results("厦门 精神科医院 地址 推荐", legitimate_zh);
        assert_eq!(kept_zh.len(), 1);
        assert_eq!(kept_zh[0].title, "厦门市仙岳医院（厦门市精神卫生中心）官网");
        assert_eq!(rejected_zh, 1);

        let poisoned_en = vec![
            SearchResult {
                title: "Outlook".into(),
                url: "https://outlook.com/owa".into(),
                snippet: "Free personal email and calendar from Microsoft".into(),
                published: None,
                excerpt: None,
            },
            SearchResult {
                title: "DSLR vs Mirrorless: Which Camera Is Right for You?".into(),
                url: "https://digital-photography-school.com/dslr-vs-mirrorless".into(),
                snippet: "Compare camera bodies and lenses".into(),
                published: None,
                excerpt: None,
            },
        ];
        let (kept_en, _) = filter_relevant_results("rust programming language", poisoned_en);
        assert!(kept_en.is_empty());

        let legitimate_en = parse_rss_items(RSS_FIXTURE);
        let (kept_rust, rejected_rust) =
            filter_relevant_results("rust programming language", legitimate_en);
        assert_eq!(kept_rust.len(), 2);
        assert_eq!(rejected_rust, 0);
    }

    #[test]
    fn next_step_follows_query_language() {
        let zh = search_next_step(true, false);
        assert!(contains_cjk(zh));
        assert!(zh.contains("不要重复相近搜索"));

        let en = search_next_step(false, false);
        assert!(!contains_cjk(en));
        assert!(en.contains("web_fetch"));
    }

    #[tokio::test]
    async fn shared_config_fingerprint_hides_secrets_and_disabled_rejects() {
        let cfg = neomind_storage::WebSearchConfig {
            provider: "bocha".to_string(),
            searxng_url: Some("http://127.0.0.1:8080".to_string()),
            bocha_api_key: Some("sk-bocha-super-secret".to_string()),
            tavily_api_key: Some("tvly-super-secret".to_string()),
            brave_api_key: None,
        };
        let fp = active_provider_fingerprint_for(&cfg);
        assert!(fp.contains("p=bocha"));
        assert!(!fp.contains("sk-bocha-super-secret"));
        assert!(!fp.contains("tvly-super-secret"));

        let shared = Arc::new(RwLock::new(neomind_storage::WebSearchConfig {
            provider: "disabled".to_string(),
            ..Default::default()
        }));
        let tool = WebSearchTool::with_shared_config(shared);
        let out = tool
            .execute(serde_json::json!({ "query": "test" }))
            .await
            .unwrap();
        assert!(!out.success);
        assert!(out
            .error
            .as_deref()
            .unwrap_or_default()
            .contains("disabled"));
    }

    #[test]
    fn validate_searxng_url_blocks_imds_link_local_and_injection() {
        for bad in [
            "http://169.254.169.254/latest/meta-data/#",
            "http://169.254.169.254/",
            "http://[fe80::1]:8080/",
            "http://[fd00:ec2::254]/latest/meta-data",
            "http://100.100.100.200/latest/meta-data",
            "http://[::169.254.169.254]/",
            "http://0.0.0.0:8080",
            "http://0.1.2.3:8080",
            "http://metadata.google.internal/computeMetadata/v1/",
            "http://metadata.tencentyun.com/latest/meta-data/",
            "http://user:pass@127.0.0.1:8080",
            "http://127.0.0.1:8080/search#frag",
            "http://127.0.0.1:8080/search?q=override",
            "file:///etc/passwd",
        ] {
            assert!(
                validate_searxng_url(bad).is_err(),
                "expected validate_searxng_url to reject {bad}"
            );
        }

        for good in [
            "http://127.0.0.1:8080",
            "http://192.168.1.50:8888/searx",
            "https://search.internal.example/search",
        ] {
            assert!(
                validate_searxng_url(good).is_ok(),
                "expected validate_searxng_url to allow {good}"
            );
        }
    }

    #[test]
    fn short_ascii_relevance_terms_enforce_word_boundaries() {
        let items = vec![
            SearchResult {
                title: "Free personal email & calendar".into(),
                url: "https://outlook.live.com/mail".into(),
                snippet: "Main domain portal".into(),
                published: None,
                excerpt: None,
            },
            SearchResult {
                title: "OpenAI announces new AI model".into(),
                url: "https://example.org/ai-update".into(),
                snippet: "Latest artificial intelligence news".into(),
                published: None,
                excerpt: None,
            },
        ];
        let (kept, rejected) = filter_relevant_results("AI news", items);
        assert_eq!(rejected, 1);
        assert_eq!(kept.len(), 1);
        assert_eq!(kept[0].url, "https://example.org/ai-update");
    }

    #[test]
    fn multi_facet_and_compound_degradation_rejected_and_multi_facet_ranked_first() {
        let mk = |title: &str, url: &str, snippet: &str| SearchResult {
            title: title.into(),
            url: url.into(),
            snippet: snippet.into(),
            published: None,
            excerpt: None,
        };

        // 1. Bing-CN returning only generic city pages for spaced multi-facet queries.
        let generic_city_3 = vec![
            mk(
                "厦门市_百度百科",
                "https://baike.baidu.com/xiamen",
                "福建省副省级城市",
            ),
            mk(
                "厦门市人民政府门户网站",
                "https://www.xm.gov.cn/",
                "厦门政务服务",
            ),
            mk(
                "2025厦门旅游全攻略",
                "https://travel.example.com/xm",
                "鼓浪屿美食景点",
            ),
        ];
        let (kept_1, rej_1) = filter_relevant_results("厦门 医院", generic_city_3.clone());
        assert!(kept_1.is_empty());
        assert_eq!(rej_1, 3);

        let (kept_2, rej_2) = filter_relevant_results("厦门 三甲医院", generic_city_3);
        assert!(kept_2.is_empty());
        assert_eq!(rej_2, 3);

        // 2. Unspaced compound CJK prefix truncation (>= 5 pages matching only prefix bigram).
        let generic_city_5 = vec![
            mk("厦门市_百度百科", "https://baike.baidu.com/xiamen", "简介"),
            mk("厦门市人民政府", "https://www.xm.gov.cn/", "门户"),
            mk("厦门旅游攻略", "https://a.example.com", "景点"),
            mk("厦门天气预报", "https://b.example.com", "气温"),
            mk("厦门地铁线路", "https://c.example.com", "交通"),
        ];
        let (kept_cmp, rej_cmp) = filter_relevant_results("厦门三甲医院", generic_city_5);
        assert!(kept_cmp.is_empty());
        assert_eq!(rej_cmp, 5);

        // 3. Single-facet 3-char CJK query stays allowed when partially matching.
        let city_pages = vec![
            mk("厦门简介", "https://example.com/1", "福建厦门概况"),
            mk("鼓浪屿介绍", "https://example.com/2", "景区"),
            mk("厦门历史", "https://example.com/3", "历史沿革"),
        ];
        let (kept_3c, rej_3c) = filter_relevant_results("厦门市", city_pages);
        assert_eq!(kept_3c.len(), 2);
        assert_eq!(rej_3c, 1);

        // 4. Multi-facet results sort ahead of single-facet results.
        let mixed_wiki = vec![
            mk(
                "厦门市",
                "https://zh.wikipedia.org/wiki/厦门市",
                "中国副省级城市",
            ),
            mk(
                "厦门弘爱医院",
                "https://zh.wikipedia.org/wiki/厦门弘爱医院",
                "位于厦门的三级甲等综合医院",
            ),
            mk(
                "厦门长庚医院",
                "https://zh.wikipedia.org/wiki/厦门长庚医院",
                "厦门市海沧区三甲综合医院",
            ),
        ];
        let (ranked, rej_rank) = filter_relevant_results("厦门 三甲医院", mixed_wiki);
        assert_eq!(rej_rank, 0);
        assert_eq!(ranked.len(), 3);
        assert_eq!(ranked[0].title, "厦门长庚医院");
        assert_eq!(ranked[1].title, "厦门弘爱医院");
        assert_eq!(ranked[2].title, "厦门市");

        // 5. Wikipedia query normalization strips CJK boilerplate & CJK bare years, preserves ASCII years.
        assert_eq!(
            wikipedia_search_query("厦门 三甲医院 名单 2026"),
            "厦门 三甲医院"
        );
        assert_eq!(
            wikipedia_search_query("Rust 2024 edition"),
            "Rust 2024 edition"
        );
        assert_eq!(
            wikipedia_search_query("厦门 三甲医院 名单 2023"),
            "厦门 三甲医院"
        );
        assert_eq!(
            wikipedia_search_query("厦门 三甲医院 名单 2027"),
            "厦门 三甲医院"
        );
        assert!(extract_relevance_terms("厦门 三甲医院").contains(&"医院".to_string()));

        // Year 2023/2027 consistency in facets.
        let f23 = extract_relevance_facets("厦门 三甲医院 2023");
        let f27 = extract_relevance_facets("厦门 三甲医院 2027");
        assert_eq!(f23, f27);
        assert_eq!(f23.len(), 2);

        // Dotted abbreviations match both "u.s." and "us" without corrupting domains like www.u.s.gov.
        let us_items = vec![
            mk(
                "U.S. Economy Grows in Q4",
                "https://example.com/1",
                "Latest economic report",
            ),
            mk(
                "Federal Portal",
                "https://www.u.s.gov/home",
                "Unrelated government links",
            ),
            mk(
                "Eurozone Outlook",
                "https://example.com/3",
                "European market summary",
            ),
        ];
        let (kept_us, rej_us) = filter_relevant_results("U.S. economy", us_items);
        assert_eq!(kept_us.len(), 1);
        assert_eq!(kept_us[0].title, "U.S. Economy Grows in Q4");
        assert_eq!(rej_us, 2);
        assert!(extract_relevance_facets("www.u.s.gov")
            .iter()
            .flatten()
            .all(|t| t != "us" && t != "u.s."));

        // Mixed-script queries ("ESP32 数据手册", "Rust 官网") do not drop legitimate English official pages.
        let mixed_docs = vec![
            mk(
                "ESP32 Series Datasheet",
                "https://espressif.com/esp32.pdf",
                "Technical reference",
            ),
            mk(
                "ESP32 Technical Manual",
                "https://espressif.com/trm",
                "Hardware architecture",
            ),
            mk(
                "Espressif ESP32 Documentation",
                "https://docs.espressif.com",
                "Official SDK",
            ),
        ];
        let (kept_esp, _) = filter_relevant_results("ESP32 数据手册", mixed_docs);
        assert_eq!(kept_esp.len(), 3);

        // "在线 翻译" keeps "在线" intact; "上海 上海市" allows "上海" to hit both facets.
        assert_eq!(
            extract_relevance_facets("在线 翻译"),
            vec![vec!["在线".to_string()], vec!["翻译".to_string()]]
        );
        let sh_items = vec![
            mk("上海天气与交通", "https://example.com/sh1", "上海城市服务"),
            mk("上海简介", "https://example.com/sh2", "上海旅游指南"),
            mk(
                "上海市政府门户",
                "https://example.com/sh3",
                "上海市政务公开",
            ),
        ];
        let (kept_sh, rej_sh) = filter_relevant_results("上海 上海市", sh_items);
        assert_eq!(rej_sh, 0);
        assert_eq!(kept_sh[0].title, "上海市政府门户");
    }
}

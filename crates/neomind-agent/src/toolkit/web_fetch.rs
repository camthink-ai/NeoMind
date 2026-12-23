//! Web fetch tool for retrieving URL content.

use async_trait::async_trait;
use serde_json::Value;
use std::sync::LazyLock;

use neomind_core::tools::ToolCategory;

use super::error::{Result, ToolError};
use super::timeouts;
use super::tool::{Tool, ToolOutput, object_schema};

/// Browser-like User-Agent so documentation sites do not serve 403/stub pages.
const BROWSER_USER_AGENT: &str = "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) \
                                  AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36";

/// Pre-compiled regexes (compiled once, reused across calls).
static RE_COMMENT: LazyLock<regex::Regex> =
    LazyLock::new(|| regex::Regex::new(r"(?s)<!--.*?-->").unwrap());
static RE_SCRIPT: LazyLock<regex::Regex> =
    LazyLock::new(|| regex::Regex::new(r"(?is)<script[^>]*>.*?</script>").unwrap());
static RE_STYLE: LazyLock<regex::Regex> =
    LazyLock::new(|| regex::Regex::new(r"(?is)<style[^>]*>.*?</style>").unwrap());
static RE_NOSCRIPT: LazyLock<regex::Regex> =
    LazyLock::new(|| regex::Regex::new(r"(?is)<noscript[^>]*>.*?</noscript>").unwrap());
static RE_SVG: LazyLock<regex::Regex> =
    LazyLock::new(|| regex::Regex::new(r"(?is)<svg[^>]*>.*?</svg>").unwrap());
static RE_NAV: LazyLock<regex::Regex> =
    LazyLock::new(|| regex::Regex::new(r"(?is)<nav\b[^>]*>.*?</nav>").unwrap());
static RE_FOOTER: LazyLock<regex::Regex> =
    LazyLock::new(|| regex::Regex::new(r"(?is)<footer\b[^>]*>.*?</footer>").unwrap());
static RE_ASIDE: LazyLock<regex::Regex> =
    LazyLock::new(|| regex::Regex::new(r"(?is)<aside\b[^>]*>.*?</aside>").unwrap());
static RE_FORM: LazyLock<regex::Regex> =
    LazyLock::new(|| regex::Regex::new(r"(?is)<form\b[^>]*>.*?</form>").unwrap());
static RE_HEADER: LazyLock<regex::Regex> =
    LazyLock::new(|| regex::Regex::new(r"(?is)<header\b[^>]*>.*?</header>").unwrap());
static RE_ARTICLE: LazyLock<regex::Regex> =
    LazyLock::new(|| regex::Regex::new(r"(?is)<article\b[^>]*>(.*?)</article>").unwrap());
static RE_MAIN: LazyLock<regex::Regex> =
    LazyLock::new(|| regex::Regex::new(r"(?is)<main\b[^>]*>(.*?)</main>").unwrap());
static RE_DEC_ENTITY: LazyLock<regex::Regex> =
    LazyLock::new(|| regex::Regex::new(r"&#(\d+);").unwrap());
static RE_HEX_ENTITY: LazyLock<regex::Regex> =
    LazyLock::new(|| regex::Regex::new(r"(?i)&#x([0-9a-f]+);").unwrap());
static RE_TAG: LazyLock<regex::Regex> = LazyLock::new(|| regex::Regex::new(r"<[^>]+>").unwrap());
static RE_WS: LazyLock<regex::Regex> = LazyLock::new(|| regex::Regex::new(r"\s+").unwrap());
/// Block-level tags become paragraph breaks instead of vanishing into one
/// line of text — the model needs the structure to tell content from chrome.
static RE_BLOCK_TAG: LazyLock<regex::Regex> = LazyLock::new(|| {
    regex::Regex::new(
        r"(?i)</?(?:p|div|h[1-6]|li|ul|ol|table|thead|tbody|tr|blockquote|pre|section|article|header|footer|nav|aside|main|form|dl|dt|dd)\b[^>]*>",
    )
    .unwrap()
});
static RE_BR: LazyLock<regex::Regex> =
    LazyLock::new(|| regex::Regex::new(r"(?i)<br\s*/?>").unwrap());
/// Horizontal whitespace runs (not newlines) — collapse those, keep breaks.
static RE_HWS: LazyLock<regex::Regex> = LazyLock::new(|| regex::Regex::new(r"[^\S\n]+").unwrap());
static RE_MANY_NL: LazyLock<regex::Regex> = LazyLock::new(|| regex::Regex::new(r"\n{3,}").unwrap());
static RE_TITLE_TAG: LazyLock<regex::Regex> =
    LazyLock::new(|| regex::Regex::new(r"(?is)<title[^>]*>(.*?)</title>").unwrap());
/// Anchors with quoted or unquoted hrefs; URLs are resolved against the final page URL.
static RE_ANCHOR: LazyLock<regex::Regex> = LazyLock::new(|| {
    regex::Regex::new(
        r##"(?is)<a\b[^>]*\bhref\s*=\s*(?:"([^"]*)"|'([^']*)'|([^\s>]+))[^>]*>(.*?)</a>"##,
    )
    .unwrap()
});

/// Maximum number of page links returned alongside the text.
const MAX_LINKS: usize = 15;

/// Web fetch tool — retrieves URL content with SSRF protection.
pub struct WebFetchTool {
    client: reqwest::Client,
}

/// Default max returned characters.
const DEFAULT_MAX_LENGTH: usize = 5000;

/// Maximum allowed max_length value (50K characters).
const MAX_ALLOWED_LENGTH: usize = 50_000;

/// Maximum response body bytes kept for extraction (1 MB).
/// Larger pages are **truncated at download**, not rejected — HTML often
/// exceeds 1MB while the cleaned text window is far smaller (Wikipedia etc.).
const MAX_RESPONSE_BODY: usize = 1024 * 1024;

impl WebFetchTool {
    pub fn new() -> Self {
        // Redirects are disabled on the client and handled manually per hop in
        // `execute()` so every hop goes through DNS resolution + IP pinning.
        let client = reqwest::Client::builder()
            .timeout(timeouts::web_fetch())
            .redirect(reqwest::redirect::Policy::none())
            .no_proxy()
            .build()
            .expect("Failed to build reqwest client");
        Self { client }
    }

    /// Perform a GET with DNS-resolving SSRF protection and IP pinning across
    /// up to 5 redirect hops so DNS rebinding or 302-to-metadata cannot bypass
    /// SSRF rules, optionally bounded by an overall wall-clock `deadline`.
    async fn fetch_with_ssrf_guard(&self, initial_url: reqwest::Url) -> Result<reqwest::Response> {
        self.fetch_with_ssrf_guard_with_deadline(initial_url, None)
            .await
    }

    async fn fetch_with_ssrf_guard_with_deadline(
        &self,
        initial_url: reqwest::Url,
        deadline: Option<tokio::time::Instant>,
    ) -> Result<reqwest::Response> {
        const MAX_REDIRECTS: usize = 5;
        let mut current_url = initial_url;

        for hop in 0..=MAX_REDIRECTS {
            Self::validate_url(&current_url)?;

            let remaining = || -> Result<std::time::Duration> {
                if let Some(dl) = deadline {
                    let rem = dl.saturating_duration_since(tokio::time::Instant::now());
                    if rem < std::time::Duration::from_millis(200) {
                        return Err(ToolError::Timeout);
                    }
                    Ok(rem.min(timeouts::web_fetch()))
                } else {
                    Ok(timeouts::web_fetch())
                }
            };

            let dns_budget = remaining()?;
            let addrs = tokio::time::timeout(
                dns_budget,
                neomind_core::net::resolve_and_validate_public_url(current_url.as_str()),
            )
            .await
            .map_err(|_| ToolError::Timeout)?
            .map_err(|e| {
                if e.contains("not allowed") || e.contains("Only http://") {
                    tracing::warn!(url = %current_url, error = %e, "SSRF: blocked resolved target");
                    ToolError::PermissionDenied(e)
                } else {
                    ToolError::Execution(format!(
                        "Request failed: {}. NOTE: if this host was your guess for a NeoMind platform API, that is the wrong interface. Right tool per task: CLI-backed platform domains (dashboards, widgets, devices, rules, agents) → `shell` tool with `neomind ...` (e.g. `neomind dashboard add-components <ID> --components '<json>'`); file work → file_read/file_write/file_edit; image work → vision/image_edit; memory facts → memory. web_fetch is for EXTERNAL URLs only — the platform has no public HTTP API at external domains.",
                        e
                    ))
                }
            })?;

            let req_budget = remaining()?;
            let host = current_url.host_str().unwrap_or_default();
            let host_unbracketed = host.trim_start_matches('[').trim_end_matches(']');

            // Pin the validated public IP(s) on a per-hop client when connecting
            // by hostname so DNS rebinding between lookup and connect is impossible.
            let response = tokio::time::timeout(req_budget, async {
                if host_unbracketed.parse::<std::net::IpAddr>().is_ok() {
                    self.client
                        .get(current_url.as_str())
                        .header("User-Agent", BROWSER_USER_AGENT)
                        .header("Accept", "text/html,application/xhtml+xml,application/json;q=0.9,*/*;q=0.8")
                        .header("Accept-Language", "zh-CN,zh;q=0.9,en-US;q=0.8,en;q=0.7")
                        .send()
                        .await
                } else {
                    let hop_client = reqwest::Client::builder()
                        .timeout(req_budget)
                        .redirect(reqwest::redirect::Policy::none())
                        .no_proxy()
                        .resolve_to_addrs(host, &addrs)
                        .build()
                        .map_err(|e| ToolError::Execution(format!("Failed to build HTTP client: {e}")))?;
                    hop_client
                        .get(current_url.as_str())
                        .header("User-Agent", BROWSER_USER_AGENT)
                        .header("Accept", "text/html,application/xhtml+xml,application/json;q=0.9,*/*;q=0.8")
                        .header("Accept-Language", "zh-CN,zh;q=0.9,en-US;q=0.8,en;q=0.7")
                        .send()
                        .await
                }
                .map_err(|e| {
                    if e.is_timeout() {
                        ToolError::Timeout
                    } else {
                        ToolError::Execution(format!(
                            "Request failed: {}. NOTE: if this host was your guess for a NeoMind platform API, that is the wrong interface. Right tool per task: CLI-backed platform domains (dashboards, widgets, devices, rules, agents) → `shell` tool with `neomind ...` (e.g. `neomind dashboard add-components <ID> --components '<json>'`); file work → file_read/file_write/file_edit; image work → vision/image_edit; memory facts → memory. web_fetch is for EXTERNAL URLs only — the platform has no public HTTP API at external domains.",
                            e
                        ))
                    }
                })
            })
            .await
            .map_err(|_| ToolError::Timeout)??;

            if response.status().is_redirection() {
                if hop >= MAX_REDIRECTS {
                    return Err(ToolError::Execution("Too many redirects".into()));
                }
                let Some(location) = response
                    .headers()
                    .get(reqwest::header::LOCATION)
                    .and_then(|v| v.to_str().ok())
                else {
                    return Ok(response);
                };
                let next_url = current_url.join(location).map_err(|e| {
                    ToolError::InvalidArguments(format!("Invalid redirect URL: {e}"))
                })?;
                current_url = next_url;
                continue;
            }

            return Ok(response);
        }

        Err(ToolError::Execution("Too many redirects".into()))
    }

    /// Validate a reqwest::Url against SSRF rules.
    fn validate_url(url: &reqwest::Url) -> Result<()> {
        // Only allow http/https
        match url.scheme() {
            "http" | "https" => {}
            _ => {
                return Err(ToolError::PermissionDenied(
                    "Only http:// and https:// URLs are allowed".into(),
                ));
            }
        }

        let host = url
            .host_str()
            .ok_or_else(|| ToolError::InvalidArguments("URL has no host".into()))?;

        if Self::is_private_host(host) {
            tracing::warn!(url = %url, host = %host, "SSRF: blocked access to private address");
            return Err(ToolError::PermissionDenied(format!(
                "Access to '{}' is not allowed (private/local network address)",
                host
            )));
        }

        Ok(())
    }

    /// Check if a URL string is safe to fetch (SSRF protection).
    fn is_safe_url(url: &str) -> Result<reqwest::Url> {
        let parsed = reqwest::Url::parse(url)
            .map_err(|e| ToolError::InvalidArguments(format!("Invalid URL: {}", e)))?;
        Self::validate_url(&parsed)?;
        Ok(parsed)
    }

    /// Check if a hostname points to a private/local address.
    /// Delegates to the shared SSRF guard in neomind_core::net (extracted
    /// from here — the transform engine's URL fetch uses the same rules).
    fn is_private_host(host: &str) -> bool {
        neomind_core::net::is_private_host(host)
    }

    /// Case-insensitive search for a byte pattern in a string.
    /// Returns the byte offset of the first match, or None.
    fn find_tag_offset(html: &str, tag: &[u8]) -> Option<usize> {
        let html_bytes = html.as_bytes();
        let tag_lower: Vec<u8> = tag.iter().map(|b| b.to_ascii_lowercase()).collect();
        html_bytes.windows(tag_lower.len()).position(|window| {
            window
                .iter()
                .zip(tag_lower.iter())
                .all(|(a, b)| a.to_ascii_lowercase() == *b)
        })
    }

    /// Strip HTML boilerplate & tags and extract clean readable text preserving paragraph breaks.
    pub(crate) fn html_to_text(html: &str) -> String {
        let body_content = Self::isolate_body(html);

        let cleaned = RE_COMMENT.replace_all(body_content, "");
        let cleaned = RE_SCRIPT.replace_all(&cleaned, "");
        let cleaned = RE_STYLE.replace_all(&cleaned, "");
        let cleaned = RE_NOSCRIPT.replace_all(&cleaned, "");
        let cleaned = RE_SVG.replace_all(&cleaned, "");
        let cleaned = RE_NAV.replace_all(&cleaned, "");
        let cleaned = RE_FOOTER.replace_all(&cleaned, "");
        let cleaned = RE_ASIDE.replace_all(&cleaned, "");

        let without_form = RE_FORM.replace_all(&cleaned, "");
        let working = if Self::strip_html_region(&without_form).chars().count() >= 80 {
            without_form.into_owned()
        } else {
            cleaned.into_owned()
        };

        // Readability heuristic: prefer <article> blocks (all articles, not just the first) or <main>.
        let articles: Vec<String> = RE_ARTICLE
            .captures_iter(&working)
            .map(|cap| Self::strip_html_region(&cap[1]))
            .filter(|s| !s.is_empty())
            .collect();
        if !articles.is_empty() {
            let joined = articles.join("\n\n");
            if joined.chars().count() >= 120 {
                return joined;
            }
        }
        if let Some(cap) = RE_MAIN.captures(&working) {
            let main_txt = Self::strip_html_region(&cap[1]);
            if main_txt.chars().count() >= 120 {
                return main_txt;
            }
        }

        let without_header = {
            let h = RE_HEADER.replace_all(&working, "");
            Self::strip_html_region(&h)
        };
        if !without_header.is_empty() {
            return without_header;
        }
        Self::strip_html_region(&working)
    }

    fn strip_html_region(region: &str) -> String {
        // Block boundaries and <br> become newlines
        let with_breaks = RE_BLOCK_TAG.replace_all(region, "\n");
        let with_breaks = RE_BR.replace_all(&with_breaks, "\n");

        // Remove remaining HTML tags
        let text = RE_TAG.replace_all(&with_breaks, "");

        // Decode HTML entities (named, decimal, hex)
        let text = decode_entities(&text);

        // Collapse horizontal whitespace runs, then 3+ newlines to a blank line
        let collapsed = RE_HWS.replace_all(&text, " ");
        let collapsed = RE_MANY_NL.replace_all(&collapsed, "\n\n");

        collapsed.trim().to_string()
    }

    /// Best-effort single-page fetch & clean excerpt for `web_search` top-K enrichment.
    pub(crate) async fn fetch_excerpt(
        &self,
        url: &str,
        query: &str,
        max_chars: usize,
    ) -> Option<String> {
        let parsed = Self::is_safe_url(url).ok()?;
        let resp = tokio::time::timeout(
            std::time::Duration::from_secs(6),
            self.fetch_with_ssrf_guard(parsed),
        )
        .await
        .ok()?
        .ok()?;
        if !resp.status().is_success() {
            return None;
        }
        let ct = resp
            .headers()
            .get("content-type")
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .to_lowercase();
        let media = ct.split(';').next().unwrap_or("").trim();
        let ok_type = media.starts_with("text/")
            || media.contains("html")
            || media.contains("json")
            || media.is_empty();
        if !ok_type {
            return None;
        }
        let (body, _) = read_body_capped(resp, 256 * 1024).await.ok()?;
        let raw = String::from_utf8_lossy(&body);
        let head_low = slice_chars(raw.trim_start(), 512).to_ascii_lowercase();
        let looks_html = ct.contains("html")
            || (ct.is_empty()
                && (head_low.starts_with("<!doctype")
                    || head_low.starts_with("<html")
                    || head_low.starts_with("<body")));
        let text = if looks_html {
            Self::html_to_text(&raw)
        } else {
            raw.trim().to_string()
        };
        if text.is_empty() {
            return None;
        }
        if !query.trim().is_empty() {
            let (focused, matched) = extract_query_focused_chunks(&text, query, max_chars);
            if matched && !focused.is_empty() {
                return Some(focused);
            }
        }
        Some(slice_chars(&text, max_chars).trim().to_string())
    }

    /// Build the Jina Reader fallback URL, rejecting embedded credentials and
    /// query-string secrets/tokens so credentials are never forwarded to `r.jina.ai`.
    fn build_jina_reader_url(parsed_original: &reqwest::Url) -> Option<reqwest::Url> {
        if !parsed_original.username().is_empty() || parsed_original.password().is_some() {
            return None;
        }
        for (k, _) in parsed_original.query_pairs() {
            let kl = k.to_ascii_lowercase();
            if kl.contains("token")
                || kl.contains("secret")
                || kl.contains("password")
                || kl.contains("passwd")
                || kl.contains("signature")
                || kl.contains("credential")
                || kl.contains("api_key")
                || kl.contains("api-key")
                || kl.contains("apikey")
                || matches!(kl.as_str(), "key" | "sig" | "auth")
            {
                return None;
            }
        }
        let mut clean = parsed_original.clone();
        clean.set_fragment(None);
        let jina_url = format!("https://r.jina.ai/{}", clean.as_str());
        reqwest::Url::parse(&jina_url).ok()
    }

    /// Optional Jina Reader (`https://r.jina.ai/{url}`) fallback for 403 or empty SPA pages.
    /// Returns `(markdown_text, bytes_kept, download_truncated)`.
    async fn fetch_via_jina_reader(
        &self,
        parsed_original: &reqwest::Url,
        deadline: tokio::time::Instant,
    ) -> Option<(String, usize, bool)> {
        let rem = deadline.saturating_duration_since(tokio::time::Instant::now());
        let budget = rem.min(std::time::Duration::from_secs(10));
        if budget < std::time::Duration::from_millis(300) {
            return None;
        }
        let jina_deadline = tokio::time::Instant::now() + budget;
        let parsed = Self::build_jina_reader_url(parsed_original)?;
        let resp = tokio::time::timeout_at(
            jina_deadline,
            self.fetch_with_ssrf_guard_with_deadline(parsed, Some(jina_deadline)),
        )
        .await
        .ok()?
        .ok()?;
        if !resp.status().is_success() {
            return None;
        }
        let (body, download_truncated) =
            tokio::time::timeout_at(jina_deadline, read_body_capped(resp, 256 * 1024))
                .await
                .ok()?
                .ok()?;
        let bytes_kept = body.len();
        let text = String::from_utf8_lossy(&body).trim().to_string();
        (!text.is_empty()).then_some((text, bytes_kept, download_truncated))
    }

    /// Slice of the HTML inside `<body>…</body>` (whole input when absent).
    fn isolate_body(html: &str) -> &str {
        let body_start = Self::find_tag_offset(html, b"<body");
        let content_start = if let Some(start) = body_start {
            // Find the '>' after the <body tag
            html[start..]
                .find('>')
                .map(|i| start + i + 1)
                .unwrap_or(start)
        } else {
            0
        };
        let content_end = Self::find_tag_offset(html, b"</body")
            .map(|pos| if pos > content_start { pos } else { html.len() })
            .unwrap_or(html.len());
        &html[content_start..content_end]
    }

    /// Up to [`MAX_LINKS`] resolved HTTP(S) links found in the body, with their
    /// anchor text. Extracted before tag stripping so the model can open them.
    fn extract_links(html: &str, base: &reqwest::Url) -> Vec<(String, String)> {
        let body = Self::isolate_body(html);
        let no_script = RE_SCRIPT.replace_all(body, "");
        let no_style = RE_STYLE.replace_all(&no_script, "");

        let mut seen = std::collections::HashSet::new();
        let mut out = Vec::new();
        for cap in RE_ANCHOR.captures_iter(&no_style) {
            let href = decode_entities(
                cap.get(1)
                    .or_else(|| cap.get(2))
                    .or_else(|| cap.get(3))
                    .map(|m| m.as_str())
                    .unwrap_or(""),
            );
            if href.is_empty() || href.starts_with('#') {
                continue;
            }
            let Ok(mut parsed) = base.join(&href) else {
                continue;
            };
            if !matches!(parsed.scheme(), "http" | "https")
                || !parsed.username().is_empty()
                || parsed.password().is_some()
            {
                continue;
            }
            parsed.set_fragment(None);
            let url = parsed.to_string();
            if url.len() > 500 || !seen.insert(url.clone()) {
                continue;
            }
            let text = text_of(&cap[4]);
            if text.is_empty() {
                continue; // image/icon anchors carry no label
            }
            let label: String = text.chars().take(80).collect();
            out.push((label, url));
            if out.len() >= MAX_LINKS {
                break;
            }
        }
        out
    }

    /// `<title>` content, entity-decoded, for the output's `title` field.
    fn extract_title(html: &str) -> Option<String> {
        let raw = RE_TITLE_TAG.captures(html).map(|c| text_of(&c[1]))?;
        let title: String = raw.chars().take(200).collect();
        (!title.is_empty()).then_some(title)
    }
}

/// Decode named, decimal (`&#NNN;`), and hex (`&#xHHH;`) HTML entities.
fn decode_entities(text: &str) -> String {
    let named = text
        .replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
        .replace("&#39;", "'")
        .replace("&nbsp;", " ")
        .replace("&mdash;", "—")
        .replace("&ndash;", "–");
    let dec = RE_DEC_ENTITY.replace_all(&named, |caps: &regex::Captures| {
        caps[1]
            .parse::<u32>()
            .ok()
            .and_then(char::from_u32)
            .map(|c| c.to_string())
            .unwrap_or_else(|| caps[0].to_string())
    });
    RE_HEX_ENTITY
        .replace_all(&dec, |caps: &regex::Captures| {
            u32::from_str_radix(&caps[1], 16)
                .ok()
                .and_then(char::from_u32)
                .map(|c| c.to_string())
                .unwrap_or_else(|| caps[0].to_string())
        })
        .into_owned()
}

/// Third-party Jina Reader fallback is opt-in so private/on-prem URLs are never
/// forwarded externally unless explicitly enabled.
fn parse_jina_fallback_env(raw: Option<&str>) -> bool {
    raw.is_some_and(|v| {
        matches!(
            v.trim().to_ascii_lowercase().as_str(),
            "1" | "true" | "on" | "yes"
        )
    })
}

fn jina_fallback_enabled() -> bool {
    parse_jina_fallback_env(std::env::var("NEOMIND_WEB_JINA_FALLBACK").ok().as_deref())
}

/// Extract the highest-relevance paragraphs for `query` within `max_length` bytes/chars.
/// Returns `(chunk_text, true)` on match, or `("", false)` if no terms match.
pub(crate) fn extract_query_focused_chunks(
    content: &str,
    query: &str,
    max_length: usize,
) -> (String, bool) {
    let mut terms: Vec<String> = Vec::new();
    let stop: &[&str] = &[
        "the", "and", "for", "with", "from", "that", "this", "what", "how", "why", "are", "was",
    ];
    for tok in query
        .split(|c: char| !c.is_alphanumeric())
        .filter(|s| !s.is_empty())
    {
        let low = tok.to_lowercase();
        if low.is_ascii() {
            if low.len() >= 2 && !stop.contains(&low.as_str()) && !terms.contains(&low) {
                terms.push(low);
            }
        } else if !crate::toolkit::web_search::contains_cjk(&low) {
            if low.chars().count() >= 2 && !terms.contains(&low) {
                terms.push(low);
            }
        } else {
            let chars: Vec<char> = low.chars().collect();
            if chars.len() == 1 {
                if !terms.contains(&low) {
                    terms.push(low);
                }
            } else {
                for w in chars.windows(2) {
                    let bg: String = w.iter().collect();
                    if !terms.contains(&bg) {
                        terms.push(bg);
                    }
                }
            }
        }
    }
    if terms.is_empty() {
        return (String::new(), false);
    }

    // Split double-newline paragraphs; for single-newline blocks (logs, YAML, JSON, RFCs)
    // exceeding max_length chars, split lines into ~400-char sub-chunks so matches near the tail
    // are never clipped behind an unrelated prefix.
    let mut paras: Vec<String> = Vec::new();
    for block in content
        .split("\n\n")
        .map(str::trim)
        .filter(|p| !p.is_empty())
    {
        if block.chars().count() <= max_length {
            paras.push(block.to_string());
        } else {
            let mut cur = String::new();
            for line in block.lines() {
                let l_chars = line.chars().count();
                let cur_chars = cur.chars().count();
                if !cur.is_empty() && cur_chars + l_chars + 1 > 400.min(max_length) {
                    paras.push(std::mem::take(&mut cur));
                }
                if !cur.is_empty() {
                    cur.push('\n');
                }
                cur.push_str(line);
            }
            if !cur.trim().is_empty() {
                paras.push(cur);
            }
        }
    }
    if paras.is_empty() {
        return (String::new(), false);
    }

    let mut scored: Vec<(usize, usize)> = Vec::with_capacity(paras.len());
    for (idx, p) in paras.iter().enumerate() {
        let p_low = p.to_lowercase();
        let mut uniq = 0usize;
        let mut total = 0usize;
        for t in &terms {
            let hits = p_low.matches(t.as_str()).count();
            if hits > 0 {
                uniq += 1;
                total += hits;
            }
        }
        if uniq > 0 {
            let heading_bonus = usize::from(p.chars().count() <= 120);
            scored.push((idx, uniq * 3 + total + heading_bonus));
        }
    }
    if scored.is_empty() {
        return (String::new(), false);
    }

    scored.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));

    let mut chosen = std::collections::BTreeSet::new();
    let mut approx_chars = 0usize;
    let mut matched_indices: Vec<usize> = Vec::new();
    // Pass 1: pack highest-scoring matched chunks first so adjacent neighbors cannot starve them.
    for (idx, _) in &scored {
        let plen = paras[*idx].chars().count();
        if !chosen.is_empty() && approx_chars + plen + 2 > max_length {
            continue;
        }
        if chosen.insert(*idx) {
            approx_chars += plen + 2;
            matched_indices.push(*idx);
        }
        if approx_chars >= max_length {
            break;
        }
    }
    // Pass 2: fill remaining budget with immediately following context paragraphs.
    for idx in matched_indices {
        if approx_chars >= max_length {
            break;
        }
        if let Some(next_p) = paras.get(idx + 1) {
            let nlen = next_p.chars().count();
            if approx_chars + nlen + 2 <= max_length && chosen.insert(idx + 1) {
                approx_chars += nlen + 2;
            }
        }
    }

    let mut out = String::new();
    let mut out_chars = 0usize;
    for idx in chosen {
        let p = &paras[idx];
        let plen = p.chars().count();
        if !out.is_empty() {
            if out_chars + plen + 2 > max_length {
                break;
            }
            out.push_str("\n\n");
            out_chars += 2;
        }
        if out_chars + plen > max_length {
            let rem = max_length.saturating_sub(out_chars);
            out.push_str(&slice_chars_around_match(p, &terms, rem));
            break;
        }
        out.push_str(p);
        out_chars += plen;
    }
    if !out.is_empty() {
        (out, true)
    } else {
        (String::new(), false)
    }
}

fn slice_chars_around_match(p: &str, terms: &[String], max_chars: usize) -> String {
    if max_chars == 0 || p.chars().count() <= max_chars {
        return slice_chars(p, max_chars).to_string();
    }
    let p_low = p.to_lowercase();
    let hit_byte = terms.iter().filter_map(|t| p_low.find(t.as_str())).min();
    let Some(byte_pos) = hit_byte else {
        return slice_chars(p, max_chars).to_string();
    };
    let hit_char = p_low[..byte_pos].chars().count();
    let total_chars = p.chars().count();
    let start_char = hit_char
        .saturating_sub(max_chars / 3)
        .min(total_chars.saturating_sub(max_chars));
    let start_byte = p
        .char_indices()
        .nth(start_char)
        .map(|(i, _)| i)
        .unwrap_or(0);
    slice_chars(&p[start_byte..], max_chars).to_string()
}

fn slice_chars(s: &str, max_chars: usize) -> &str {
    match s.char_indices().nth(max_chars) {
        Some((idx, _)) => &s[..idx],
        None => s,
    }
}

/// Strip tags + decode entities + collapse whitespace, for short fragments.
fn text_of(fragment: &str) -> String {
    let no_tags = RE_TAG.replace_all(fragment, "");
    RE_WS
        .replace_all(&decode_entities(&no_tags), " ")
        .trim()
        .to_string()
}

/// Read char-indexed window over `content` starting at char `offset`.
/// Returns `(text, truncated, next_offset)`; `None` when `offset` is past the end
/// (except `offset == 0` on empty content, which returns empty non-truncated output).
fn window(
    content: &str,
    offset: usize,
    max_length: usize,
) -> Option<(String, bool, Option<usize>)> {
    let total_chars = content.chars().count();
    if total_chars == 0 && offset == 0 {
        return Some((String::new(), false, None));
    }
    if offset >= total_chars {
        return None;
    }
    let start_byte = content
        .char_indices()
        .nth(offset)
        .map(|(i, _)| i)
        .unwrap_or(content.len());
    let slice = &content[start_byte..];
    let remaining_total = total_chars - offset;
    if remaining_total > max_length {
        let end_byte = slice
            .char_indices()
            .nth(max_length)
            .map(|(i, _)| i)
            .unwrap_or(slice.len());
        let next = offset + max_length;
        let rem_chars = total_chars - next;
        Some((
            format!(
                "{}...\n[truncated, {} chars remaining — pass offset={} to continue]",
                &slice[..end_byte],
                rem_chars,
                next
            ),
            true,
            Some(next),
        ))
    } else {
        Some((slice.to_string(), false, None))
    }
}

impl Default for WebFetchTool {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl Tool for WebFetchTool {
    fn name(&self) -> &str {
        "web_fetch"
    }

    /// Read-only fetch — re-running after an interruption cannot double-apply.
    fn replay_safety(&self) -> crate::toolkit::tool::ReplaySafety {
        crate::toolkit::tool::ReplaySafety::Safe
    }

    fn description(&self) -> &str {
        "Fetch EXTERNAL public http(s) web pages (private/local IPs blocked; Readability strips nav/chrome). Pass optional `query` to extract relevant paragraphs instead of paginating from offset 0. Downloads are capped at 1MB (`download_truncated` flags prefix cut); paginate large text with `offset`/`next_offset`."
    }

    fn parameters(&self) -> Value {
        object_schema(
            serde_json::json!({
                "url": {
                    "type": "string",
                    "description": "Public http:// or https:// URL."
                },
                "query": {
                    "type": "string",
                    "description": "Optional keywords to return the highest-relevance paragraphs instead of raw top-down pagination."
                },
                "format": {
                    "type": "string",
                    "enum": ["text", "raw"],
                    "description": "'text' (default, Readability-cleaned text) or 'raw'."
                },
                "max_length": {
                    "type": "number",
                    "description": "Max chars (default 5000, max 50000)."
                },
                "offset": {
                    "type": "number",
                    "description": "Char offset (`next_offset` from prior call)."
                }
            }),
            vec!["url".to_string()],
        )
    }

    fn category(&self) -> ToolCategory {
        ToolCategory::System
    }

    async fn execute(&self, args: Value) -> Result<ToolOutput> {
        let url = args["url"]
            .as_str()
            .ok_or_else(|| ToolError::InvalidArguments("url is required".into()))?;

        // SSRF check on initial URL
        let parsed_url = Self::is_safe_url(url)?;

        let format = args["format"].as_str().unwrap_or("text");
        let max_length = args["max_length"]
            .as_u64()
            .unwrap_or(DEFAULT_MAX_LENGTH as u64) as usize;
        if max_length == 0 {
            return Err(ToolError::InvalidArguments(
                "max_length must be greater than zero".into(),
            ));
        }
        let max_length = max_length.clamp(4, MAX_ALLOWED_LENGTH);
        let offset = args["offset"].as_u64().unwrap_or(0) as usize;
        let query = args["query"]
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty());

        tracing::info!(url = %url, format = %format, "Fetching URL");

        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(24);
        let response = self
            .fetch_with_ssrf_guard_with_deadline(parsed_url.clone(), Some(deadline))
            .await?;
        let response_url = response.url().clone();

        let status = response.status();
        if !status.is_success() {
            if format == "text"
                && matches!(status.as_u16(), 403 | 429 | 503)
                && jina_fallback_enabled()
                && let Some((jina_md, jina_bytes, jina_dl_trunc)) =
                    self.fetch_via_jina_reader(&response_url, deadline).await
            {
                let mut jina_query_matched = false;
                let (final_content, truncated, next_offset) = if offset == 0 {
                    match query {
                        Some(q) => {
                            let (focused, matched) =
                                extract_query_focused_chunks(&jina_md, q, max_length);
                            if matched {
                                jina_query_matched = true;
                                (
                                    focused.clone(),
                                    focused.chars().count() < jina_md.chars().count(),
                                    None,
                                )
                            } else {
                                let Some(res) = window(&jina_md, offset, max_length) else {
                                    return Ok(ToolOutput::error(format!(
                                        "offset {} is beyond the end of the content ({} chars)",
                                        offset,
                                        jina_md.chars().count()
                                    )));
                                };
                                res
                            }
                        }
                        None => {
                            let Some(res) = window(&jina_md, offset, max_length) else {
                                return Ok(ToolOutput::error(format!(
                                    "offset {} is beyond the end of the content ({} chars)",
                                    offset,
                                    jina_md.chars().count()
                                )));
                            };
                            res
                        }
                    }
                } else {
                    let Some(res) = window(&jina_md, offset, max_length) else {
                        return Ok(ToolOutput::error(format!(
                            "offset {} is beyond the end of the content ({} chars)",
                            offset,
                            jina_md.chars().count()
                        )));
                    };
                    res
                };
                let mut out = serde_json::json!({
                    "url": response_url.as_str(),
                    "status": status.as_u16(),
                    "jina_status": 200,
                    "content_type": "text/markdown",
                    "extractor": "jina_reader",
                    "content": final_content,
                    "truncated": truncated,
                    "download_truncated": jina_dl_trunc,
                    "offset": offset,
                    "length": jina_md.chars().count(),
                    "bytes_kept": jina_bytes,
                });
                if jina_dl_trunc {
                    out["download_note"] = serde_json::Value::String(format!(
                        "Wire body exceeded {} bytes; kept the first {} bytes for extraction. Text `offset`/`next_offset` still apply within the extracted prefix.",
                        256 * 1024,
                        jina_bytes
                    ));
                }
                if jina_query_matched {
                    out["query_matched"] = serde_json::json!(true);
                }
                if let Some(next) = next_offset {
                    out["next_offset"] = serde_json::json!(next);
                }
                return Ok(ToolOutput::success(out));
            }
            let err_content_type = response
                .headers()
                .get("content-type")
                .and_then(|v| v.to_str().ok())
                .unwrap_or("")
                .to_string();
            let err_budget = deadline
                .saturating_duration_since(tokio::time::Instant::now())
                .min(std::time::Duration::from_secs(3));
            let err_bytes = if err_budget.is_zero() {
                Vec::new()
            } else {
                match tokio::time::timeout(
                    err_budget,
                    read_body_capped(response, ERROR_BODY_MAX_BYTES),
                )
                .await
                {
                    Ok(Ok((bytes, _))) => bytes,
                    _ => Vec::new(),
                }
            };
            return Ok(ToolOutput::error(format_http_error_message(
                status,
                &err_content_type,
                &err_bytes,
            )));
        }

        // Content-Length is advisory only — large pages are prefix-capped below.
        let declared_length = response
            .headers()
            .get("content-length")
            .and_then(|v| v.to_str().ok())
            .and_then(|s| s.parse::<u64>().ok());

        // Check content type — parse media type (type/subtype) before parameters
        let mut content_type = response
            .headers()
            .get("content-type")
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .to_lowercase();

        let media_type = content_type.split(';').next().unwrap_or("").trim();

        let is_allowed = media_type.starts_with("text/")
            || media_type.contains("html")
            || media_type.contains("json")
            || media_type.contains("xml")
            || media_type.contains("yaml")
            || media_type.contains("csv")
            || media_type.is_empty();

        if !is_allowed {
            return Ok(ToolOutput::error(format!(
                "Unsupported content type: {}. Only text/html/json/xml/yaml/csv is supported.",
                content_type
            )));
        }

        // Cap the download at MAX_RESPONSE_BODY — keep the prefix, do not fail.
        let final_url = response.url().to_string();
        let (body, mut download_truncated) =
            tokio::time::timeout_at(deadline, read_body_capped(response, MAX_RESPONSE_BODY))
                .await
                .map_err(|_| ToolError::Timeout)??;
        let mut bytes_kept = body.len();
        let body_text = String::from_utf8_lossy(&body);

        // Format output
        let is_html = content_type.contains("html");
        // Title/links borrow the raw body; compute before `into_owned` consumes it.
        let title = if is_html && format != "raw" {
            Self::extract_title(&body_text)
        } else {
            None
        };
        let links = if is_html && format != "raw" {
            if let Ok(parsed_url) = reqwest::Url::parse(&final_url) {
                Self::extract_links(&body_text, &parsed_url)
            } else {
                Vec::new()
            }
        } else {
            Vec::new()
        };
        let mut extractor: Option<&str> = None;
        let mut content = if format == "raw" {
            body_text.into_owned()
        } else if is_html {
            Self::html_to_text(&body_text)
        } else if content_type.contains("json") {
            // Pretty-print JSON
            match serde_json::from_str::<Value>(&body_text) {
                Ok(val) => serde_json::to_string_pretty(&val).unwrap_or(body_text.into_owned()),
                Err(_) => body_text.into_owned(),
            }
        } else {
            body_text.into_owned()
        };

        // SPA empty-shell fallback via free Jina Reader when raw HTML is > 1.5KB but text < 200 chars.
        if format == "text"
            && is_html
            && body.len() > 1500
            && content.chars().count() < 200
            && jina_fallback_enabled()
            && let Ok(parsed_final) = reqwest::Url::parse(&final_url)
            && let Some((jina_md, jina_bytes, jina_dl_trunc)) =
                self.fetch_via_jina_reader(&parsed_final, deadline).await
            && jina_md.chars().count() > content.chars().count() + 50
        {
            content = jina_md;
            extractor = Some("jina_reader");
            content_type = "text/markdown".to_string();
            bytes_kept = jina_bytes;
            download_truncated = jina_dl_trunc;
        }

        let mut query_matched = false;
        let (final_content, truncated, next_offset) = if offset == 0 {
            if let Some(q) = query {
                let (focused, matched) = extract_query_focused_chunks(&content, q, max_length);
                if matched {
                    query_matched = true;
                    (
                        focused.clone(),
                        focused.chars().count() < content.chars().count(),
                        None,
                    )
                } else {
                    let Some(res) = window(&content, offset, max_length) else {
                        return Ok(ToolOutput::error(format!(
                            "offset {} is beyond the end of the content ({} chars)",
                            offset,
                            content.chars().count()
                        )));
                    };
                    res
                }
            } else {
                let Some(res) = window(&content, offset, max_length) else {
                    return Ok(ToolOutput::error(format!(
                        "offset {} is beyond the end of the content ({} chars)",
                        offset,
                        content.chars().count()
                    )));
                };
                res
            }
        } else {
            let Some(res) = window(&content, offset, max_length) else {
                return Ok(ToolOutput::error(format!(
                    "offset {} is beyond the end of the content ({} chars)",
                    offset,
                    content.chars().count()
                )));
            };
            res
        };

        let mut out = serde_json::json!({
            "url": final_url,
            "status": status.as_u16(),
            "content_type": content_type,
            "content": final_content,
            "truncated": truncated,
            "download_truncated": download_truncated,
            "offset": offset,
            "length": content.chars().count(),
            "bytes_kept": bytes_kept,
        });
        if query_matched {
            out["query_matched"] = serde_json::json!(true);
        }
        if let Some(ext) = extractor {
            out["extractor"] = serde_json::json!(ext);
        }
        if final_url != url {
            out["requested_url"] = serde_json::Value::String(url.to_string());
        }
        if let Some(len) = declared_length {
            out["content_length"] = serde_json::json!(len);
        }
        if download_truncated {
            let cap_bytes = if extractor == Some("jina_reader") {
                256 * 1024
            } else {
                MAX_RESPONSE_BODY
            };
            out["download_note"] = serde_json::Value::String(format!(
                "Wire body exceeded {cap_bytes} bytes; kept the first {bytes_kept} bytes for extraction. Text `offset`/`next_offset` still apply within the extracted prefix."
            ));
        }
        if let Some(next) = next_offset {
            out["next_offset"] = serde_json::json!(next);
        }
        if let Some(title) = title {
            out["title"] = serde_json::Value::String(title);
        }
        let links: Vec<_> = links
            .into_iter()
            .map(|(text, url)| serde_json::json!({"text": text, "url": url}))
            .collect();
        if !links.is_empty() {
            out["links"] = serde_json::json!(links);
        }

        Ok(ToolOutput::success(out))
    }
}

const ERROR_BODY_MAX_BYTES: usize = 4096;
const ERROR_BODY_EXCERPT_CHARS: usize = 500;

/// Format a non-2xx HTTP response into a concise tool error message,
/// appending a bounded excerpt of text-like response bodies (JSON/HTML/plain)
/// so callers can diagnose 4xx/5xx validation errors without blind retries.
fn format_http_error_message(
    status: reqwest::StatusCode,
    content_type: &str,
    body_bytes: &[u8],
) -> String {
    let base = format!(
        "HTTP {}: {}",
        status.as_u16(),
        status.canonical_reason().unwrap_or("Unknown")
    );
    if body_bytes.is_empty() {
        return base;
    }
    let media_type = content_type
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    let is_text_like = media_type.is_empty()
        || media_type.starts_with("text/")
        || media_type.contains("json")
        || media_type.contains("xml")
        || media_type.contains("html")
        || media_type.contains("yaml")
        || media_type.contains("csv")
        || media_type.contains("javascript")
        || media_type.contains("x-www-form-urlencoded");
    if !is_text_like {
        return base;
    }
    let decoded = String::from_utf8_lossy(body_bytes);
    let prefix_lower: String = decoded
        .trim_start()
        .chars()
        .take(15)
        .collect::<String>()
        .to_ascii_lowercase();
    let is_html = media_type.contains("html")
        || prefix_lower.starts_with("<!doctype")
        || prefix_lower.starts_with("<html");
    let text = if is_html {
        WebFetchTool::html_to_text(&decoded)
    } else {
        decoded.into_owned()
    };
    let compact = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if compact.is_empty() {
        return base;
    }
    let excerpt = if compact.chars().count() > ERROR_BODY_EXCERPT_CHARS {
        let mut s: String = compact.chars().take(ERROR_BODY_EXCERPT_CHARS).collect();
        s.push_str("...");
        s
    } else {
        compact
    };
    format!("{base} — {excerpt}")
}

/// Read at most `max_bytes` from the response body. Returns `(bytes, truncated)`.
pub(crate) async fn read_body_capped(
    response: reqwest::Response,
    max_bytes: usize,
) -> Result<(Vec<u8>, bool)> {
    use futures::StreamExt;

    let mut stream = response.bytes_stream();
    let mut buf = Vec::with_capacity(max_bytes.min(64 * 1024));
    let mut truncated = false;

    while let Some(chunk) = stream.next().await {
        let chunk = chunk
            .map_err(|e| ToolError::Execution(format!("Failed to read response body: {e}")))?;
        if append_capped(&mut buf, &chunk, max_bytes) {
            truncated = true;
            break;
        }
    }

    // Drop only an incomplete UTF-8 character sequence split at `max_bytes` in O(1),
    // never scanning the whole buffer or destroying non-UTF-8 (e.g. GBK) pages.
    if truncated && !buf.is_empty() {
        let floor = buf.len().saturating_sub(4);
        if let Some(start) = (floor..buf.len()).rev().find(|&i| (buf[i] & 0xC0) != 0x80) {
            let b = buf[start];
            let expected_len = if b < 0x80 {
                1
            } else if (b & 0xE0) == 0xC0 {
                2
            } else if (b & 0xF0) == 0xE0 {
                3
            } else if (b & 0xF8) == 0xF0 {
                4
            } else {
                1
            };
            if buf.len() - start < expected_len {
                buf.truncate(start);
            }
        }
    }

    Ok((buf, truncated))
}

/// Append `chunk` into `buf` up to `max_bytes`. Returns whether the cap was hit.
fn append_capped(buf: &mut Vec<u8>, chunk: &[u8], max_bytes: usize) -> bool {
    if buf.len() >= max_bytes {
        return true;
    }
    let room = max_bytes - buf.len();
    if chunk.len() <= room {
        buf.extend_from_slice(chunk);
        false
    } else {
        buf.extend_from_slice(&chunk[..room]);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_is_private_host_localhost() {
        assert!(WebFetchTool::is_private_host("localhost"));
        assert!(WebFetchTool::is_private_host("127.0.0.1"));
        assert!(WebFetchTool::is_private_host("0.0.0.0"));
        assert!(WebFetchTool::is_private_host("::1"));
    }

    #[test]
    fn test_is_private_host_private_ranges() {
        assert!(WebFetchTool::is_private_host("10.0.0.1"));
        assert!(WebFetchTool::is_private_host("10.255.255.255"));
        assert!(WebFetchTool::is_private_host("172.16.0.1"));
        assert!(WebFetchTool::is_private_host("172.31.255.255"));
        assert!(WebFetchTool::is_private_host("192.168.0.1"));
        assert!(WebFetchTool::is_private_host("192.168.1.1"));
        assert!(WebFetchTool::is_private_host("169.254.1.1"));
    }

    #[test]
    fn test_is_private_host_public() {
        assert!(!WebFetchTool::is_private_host("8.8.8.8"));
        assert!(!WebFetchTool::is_private_host("1.1.1.1"));
        assert!(!WebFetchTool::is_private_host("example.com"));
        assert!(!WebFetchTool::is_private_host("172.15.0.1"));
        assert!(!WebFetchTool::is_private_host("172.32.0.1"));
    }

    #[test]
    fn test_is_private_ipv6() {
        // Loopback
        assert!(WebFetchTool::is_private_host("::1"));
        // IPv6 unique local
        assert!(WebFetchTool::is_private_host("fd00::1"));
        assert!(WebFetchTool::is_private_host("fc00::1"));
        // IPv6 link-local
        assert!(WebFetchTool::is_private_host("fe80::1"));
        // IPv4-mapped IPv6 pointing to private addresses
        assert!(WebFetchTool::is_private_host("::ffff:127.0.0.1"));
        assert!(WebFetchTool::is_private_host("::ffff:192.168.1.1"));
        assert!(WebFetchTool::is_private_host("::ffff:10.0.0.1"));
        // Public IPv6 should be allowed
        assert!(!WebFetchTool::is_private_host("2001:4860:4860::8888"));
        assert!(!WebFetchTool::is_private_host("2606:4700:4700::1111"));
    }

    #[test]
    fn test_is_safe_url_rejects_ftp() {
        let result = WebFetchTool::is_safe_url("ftp://example.com");
        assert!(result.is_err());
    }

    #[test]
    fn test_is_safe_url_rejects_localhost() {
        let result = WebFetchTool::is_safe_url("http://localhost:9375");
        assert!(result.is_err());
    }

    #[test]
    fn test_is_safe_url_rejects_ipv4_mapped_ipv6() {
        let result = WebFetchTool::is_safe_url("http://[::ffff:127.0.0.1]:9375");
        assert!(result.is_err());
        let result = WebFetchTool::is_safe_url("http://[::ffff:192.168.1.1]");
        assert!(result.is_err());
    }

    #[test]
    fn test_is_safe_url_accepts_public() {
        let result = WebFetchTool::is_safe_url("https://example.com");
        assert!(result.is_ok());
    }

    #[test]
    fn test_html_to_text() {
        let html =
            "<html><head><title>Test</title></head><body><h1>Hello</h1><p>World</p></body></html>";
        let text = WebFetchTool::html_to_text(html);
        assert!(text.contains("Hello"));
        assert!(text.contains("World"));
        assert!(!text.contains("<h1>"));
    }

    #[test]
    fn test_html_to_text_strips_script() {
        let html = "<body><script>alert('xss')</script><p>Content</p></body>";
        let text = WebFetchTool::html_to_text(html);
        assert!(!text.contains("alert"));
        assert!(text.contains("Content"));
    }

    #[test]
    fn test_html_to_text_case_insensitive_body() {
        let html = "<HTML><BODY><p>Test</p></BODY></HTML>";
        let text = WebFetchTool::html_to_text(html);
        assert!(text.contains("Test"));
    }

    #[test]
    fn test_tool_name() {
        let tool = WebFetchTool::new();
        assert_eq!(tool.name(), "web_fetch");
    }

    #[test]
    fn test_html_to_text_preserves_paragraphs() {
        let html = "<body><p>First paragraph.</p><p>Second paragraph.</p><ul><li>one</li><li>two</li></ul></body>";
        let text = WebFetchTool::html_to_text(html);
        // Block close + open each contribute a newline → blank line between blocks.
        assert!(text.contains("First paragraph.\n\nSecond paragraph."));
        assert!(text.contains("one\n\ntwo"));
        // Nav chrome and content must not collapse into a single line.
        assert!(text.lines().count() >= 3);
    }

    #[test]
    fn test_extract_links() {
        let html = r#"<body>
            <a href="https://example.com/a">First &amp; foremost</a>
            <a href="https://example.com/a">duplicate URL</a>
            <a href="https://example.com/b"><img src="x.png"></a>
            <a href="/relative">relative link</a>
            <a href="https://example.com/c">Third <b>link</b></a>
        </body>"#;
        let links = WebFetchTool::extract_links(
            html,
            &reqwest::Url::parse("https://example.com/docs/page").unwrap(),
        );
        // Duplicate URL and empty-text anchor dropped; relative link resolved.
        assert_eq!(links.len(), 3);
        assert_eq!(links[0].0, "First & foremost");
        assert_eq!(links[0].1, "https://example.com/a");
        assert_eq!(links[1].1, "https://example.com/relative");
        assert_eq!(links[2].1, "https://example.com/c");
    }

    #[test]
    fn relative_single_quoted_and_unquoted_links_use_final_url() {
        let base = reqwest::Url::parse("https://example.org/docs/v2/page").unwrap();
        let html = r#"<body><a href='../next#part'>Next</a><a href=/root>Root</a><a href='javascript:alert(1)'>bad</a><a href='#local'>local</a></body>"#;
        let links = WebFetchTool::extract_links(html, &base);
        assert_eq!(
            links,
            vec![
                ("Next".into(), "https://example.org/docs/next".into()),
                ("Root".into(), "https://example.org/root".into())
            ]
        );
    }

    #[test]
    fn tiny_unicode_window_advances() {
        let (content, truncated, next) = window("中文", 0, 1).unwrap();
        assert!(truncated);
        assert!(content.starts_with('中'));
        assert_eq!(next, Some(1));
    }

    #[test]
    fn test_extract_title() {
        let html = "<html><head><title>NeoMind &amp; Docs</title></head><body>x</body></html>";
        assert_eq!(
            WebFetchTool::extract_title(html).as_deref(),
            Some("NeoMind & Docs")
        );
        assert!(WebFetchTool::extract_title("<body>no title</body>").is_none());
    }

    #[test]
    fn test_window_truncation_and_continuation() {
        let content = "0123456789".repeat(10); // 100 chars
        let (first, truncated, next) = window(&content, 0, 40).unwrap();
        assert!(truncated);
        assert_eq!(next, Some(40));
        assert!(first.starts_with("0123456789"));
        assert!(first.contains("offset=40"));

        let (second, truncated, next) = window(&content, 40, 40).unwrap();
        assert!(truncated);
        assert_eq!(next, Some(80));
        assert!(second.starts_with("0123456789"));

        let (third, truncated, next) = window(&content, 80, 40).unwrap();
        assert!(!truncated);
        assert_eq!(next, None);
        assert_eq!(third.len(), 20);

        assert!(window(&content, 100, 40).is_none());
        assert!(window(&content, 500, 40).is_none());
    }

    #[test]
    fn test_window_char_boundary_safe() {
        let content = "中文内容".repeat(10); // 40 chars, 120 bytes
        let (first, truncated, next) = window(&content, 0, 11).unwrap();
        assert!(truncated);
        let next = next.unwrap();
        assert_eq!(next, 11);
        assert!(first.contains("pass offset=11 to continue"));
        assert!(first.contains("29 chars remaining"));
        let visible = &first[..first.find("...\n[truncated").unwrap()];
        assert_eq!(visible.chars().count(), 11);
        assert!(!visible.contains('\u{FFFD}'));
        // Pagination continuation stays consistent with char count.
        let (rest, trunc2, next2) = window(&content, next, 100).unwrap();
        assert!(!trunc2);
        assert_eq!(next2, None);
        assert_eq!(rest.chars().count(), 29);
    }

    #[test]
    fn append_capped_keeps_prefix_instead_of_rejecting() {
        let mut buf = Vec::new();
        assert!(!append_capped(&mut buf, b"hello ", 10));
        assert!(append_capped(&mut buf, b"world!!!", 10));
        assert_eq!(&buf, b"hello worl");
        assert_eq!(buf.len(), 10);
        // Already at cap — further chunks report truncated without growing.
        assert!(append_capped(&mut buf, b"MORE", 10));
        assert_eq!(buf.len(), 10);
    }

    #[test]
    fn description_promises_prefix_cap_not_hard_fail() {
        let tool = WebFetchTool::new();
        let d = tool.description();
        assert!(d.contains("download_truncated") || d.contains("capped"));
        assert!(!d.contains("Max response: 1MB."));
    }

    #[test]
    fn test_html_to_text_strips_nav_footer_and_prefers_article() {
        let html = r#"
        <html><body>
          <nav><a href="/home">Home</a><a href="/pricing">Pricing</a></nav>
          <aside>Sidebar ads buy now</aside>
          <article>
            <h1>MQTT 5.0 Shared Subscriptions</h1>
            <p>Shared subscriptions distribute messages across a group of MQTT clients to enable horizontal load balancing and scalable edge ingestion pipelines.</p>
          </article>
          <footer>Copyright 2026 Footer Noise</footer>
        </body></html>"#;
        let text = WebFetchTool::html_to_text(html);
        assert!(text.contains("MQTT 5.0 Shared Subscriptions"));
        assert!(text.contains("horizontal load balancing"));
        assert!(!text.contains("Pricing"));
        assert!(!text.contains("Sidebar ads"));
        assert!(!text.contains("Footer Noise"));
    }

    #[test]
    fn test_decode_numeric_and_hex_entities() {
        let decoded = decode_entities("&#20013;&#x6587; &mdash; It&apos;s &#x27;ok&#x27;");
        assert_eq!(decoded, "中文 — It's 'ok'");
    }

    #[test]
    fn test_extract_query_focused_chunks_ranks_relevant_paragraphs() {
        let doc = "Intro welcome paragraph without specifics.\n\n\
                   Navigation help and cookie banner info.\n\n\
                   Mosquitto 2.0.20 fixes heap overflow in MQTT packet parser.\n\n\
                   Upgrade details for Ubuntu apt repositories follow here.\n\n\
                   Unrelated closing appendix.";
        let (focused, matched) = extract_query_focused_chunks(doc, "Mosquitto 2.0.20 heap", 180);
        assert!(matched);
        assert!(focused.contains("Mosquitto 2.0.20"));
        assert!(!focused.contains("cookie banner"));
    }

    #[test]
    fn test_build_jina_reader_url_blocks_embedded_credentials() {
        let with_creds = reqwest::Url::parse("https://user:secret@example.com/private").unwrap();
        assert!(WebFetchTool::build_jina_reader_url(&with_creds).is_none());

        let clean = reqwest::Url::parse("https://example.com/docs?q=1").unwrap();
        assert_eq!(
            WebFetchTool::build_jina_reader_url(&clean).map(|u| u.to_string()),
            Some("https://r.jina.ai/https://example.com/docs?q=1".to_string())
        );

        let with_token = reqwest::Url::parse("https://example.com/docs?token=secret123").unwrap();
        assert!(WebFetchTool::build_jina_reader_url(&with_token).is_none());

        let with_fragment =
            reqwest::Url::parse("https://example.com/docs#access_token=abc").unwrap();
        assert_eq!(
            WebFetchTool::build_jina_reader_url(&with_fragment).map(|u| u.to_string()),
            Some("https://r.jina.ai/https://example.com/docs".to_string())
        );

        assert!(parse_jina_fallback_env(Some("True")));
        assert!(parse_jina_fallback_env(Some("yes")));
        assert!(parse_jina_fallback_env(Some(" YES ")));
        assert!(!parse_jina_fallback_env(Some("false")));
    }

    #[test]
    fn html_to_text_keeps_multiple_articles_and_single_newline_chunks() {
        let html = "<html><body>\
            <article><h2>Entry 1</h2><p>First advisory release note with enough text to pass threshold cleanly.</p></article>\
            <article><h2>Entry 2</h2><p>Second advisory release note containing Mosquitto 2.0.20 fix details.</p></article>\
        </body></html>";
        let text = WebFetchTool::html_to_text(html);
        assert!(text.contains("Entry 1") && text.contains("Entry 2"));

        let single_nl_lines: String = (0..30)
            .map(|i| {
                if i == 25 {
                    "line 25: critical MQTT 5.0 shared subscription keepalive fix"
                } else {
                    "line filler entry padding log text here"
                }
            })
            .collect::<Vec<_>>()
            .join("\n");
        let (focused, matched) =
            extract_query_focused_chunks(&single_nl_lines, "MQTT shared subscription", 250);
        assert!(matched);
        assert!(
            focused.contains("line 25"),
            "single-newline match lost: {focused}"
        );
    }

    #[test]
    fn cjk_pagination_empty_offset0_and_form_whitespace_regressions() {
        let cjk = "中文内容".repeat(500); // 2000 chars
        let total_chars = cjk.chars().count();
        let (_chunk, truncated, next_off) = window(&cjk, 0, 1200).unwrap();
        assert!(truncated);
        assert_eq!(next_off, Some(1200));
        assert!(next_off.unwrap() < total_chars);

        assert_eq!(window("", 0, 100), Some((String::new(), false, None)));
        assert!(window("", 1, 100).is_none());

        let form_html = format!(
            "<html><body><form id=\"f\"><h1>Real Content</h1><p>Main article inside ASP.NET form wrapper with lots of documentation text.</p></form><div><span>A</span>{}<span>B</span></div></body></html>",
            " ".repeat(120)
        );
        let extracted = WebFetchTool::html_to_text(&form_html);
        assert!(
            extracted.contains("Real Content"),
            "form guard stripped real page: {extracted}"
        );
    }

    #[test]
    fn format_http_error_message_includes_json_validation_reason() {
        let body = br#"{"error":true,"reason":"Cannot initialize ForecastVariable from invalid String value weatherCode for key current"}"#;
        let msg = format_http_error_message(
            reqwest::StatusCode::BAD_REQUEST,
            "application/json; charset=utf-8",
            body,
        );
        assert!(
            msg.starts_with("HTTP 400: Bad Request — "),
            "unexpected prefix: {msg}"
        );
        assert!(
            msg.contains("weatherCode"),
            "missing validation reason: {msg}"
        );
    }

    #[test]
    fn format_http_error_message_strips_html_and_skips_binary_or_empty() {
        let html = b"<!DOCTYPE html><html><head><style>body{color:red}</style><script>alert(1)</script></head><body><h1>404 Not Found</h1><p>API route does not exist</p></body></html>";
        let html_msg = format_http_error_message(
            reqwest::StatusCode::NOT_FOUND,
            "text/html; charset=utf-8",
            html,
        );
        assert!(html_msg.starts_with("HTTP 404: Not Found — "));
        assert!(html_msg.contains("API route does not exist"));
        assert!(!html_msg.contains("color:red"));
        assert!(!html_msg.contains("alert(1)"));

        let bin_msg = format_http_error_message(
            reqwest::StatusCode::NOT_FOUND,
            "image/png",
            b"\x89PNG\r\n\x1a\n\x00\x00",
        );
        assert_eq!(bin_msg, "HTTP 404: Not Found");

        let empty_msg = format_http_error_message(
            reqwest::StatusCode::INTERNAL_SERVER_ERROR,
            "application/json",
            b"",
        );
        assert_eq!(empty_msg, "HTTP 500: Internal Server Error");
    }

    #[test]
    fn format_http_error_message_truncates_long_and_cjk_bodies() {
        let long_cjk = "参数错误：".repeat(150); // 750 chars
        let msg = format_http_error_message(
            reqwest::StatusCode::BAD_REQUEST,
            "application/json",
            long_cjk.as_bytes(),
        );
        let base = "HTTP 400: Bad Request — ";
        assert!(msg.starts_with(base));
        assert!(msg.ends_with("..."));
        let excerpt = &msg[base.len()..];
        assert_eq!(excerpt.chars().count(), ERROR_BODY_EXCERPT_CHARS + 3);
    }
}

//! `marketplace` handlers — split from the former extensions.rs monolith.

use axum::{
    Json,
    extract::{Path, State},
};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::PathBuf;

use serde_json::json;

use crate::handlers::common::{HandlerResult, ok};
use crate::models::error::ErrorResponse;
use crate::server::ServerState;
use crate::server::types::MAX_EXTENSION_DOWNLOAD_SIZE;
use futures::StreamExt;
use neomind_storage::ExtensionRecord;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

use super::*;
// ============================================================================

/// Configuration for cloud extension marketplace
const MARKET_BRANCH: &str = "main";
pub(crate) const DEFAULT_EXTENSION_MARKET_BASE_URL: &str =
    "https://raw.githubusercontent.com/camthink-ai/NeoMind-Extensions";
pub(crate) const EXTENSION_MARKET_MIRROR_URL: &str =
    "https://ghfast.top/https://raw.githubusercontent.com/camthink-ai/NeoMind-Extensions";

/// Built-in marketplace source presets surfaced by `GET /api/settings/market`.
/// Keeping presets on the backend means switching the default official registry
/// later only requires updating constants here (no duplicated URLs in Web UI).
pub(crate) fn extension_market_presets() -> Vec<serde_json::Value> {
    vec![
        json!({
            "id": "default",
            "url": DEFAULT_EXTENSION_MARKET_BASE_URL,
            "is_default": true,
        }),
        json!({
            "id": "cn-mirror",
            "url": EXTENSION_MARKET_MIRROR_URL,
            "is_default": false,
        }),
    ]
}

/// Effective extension-marketplace base URL.
///
/// Precedence: saved value (Settings → Preferences, admin) >
/// `NEOMIND_EXTENSION_MARKET_URL` env > built-in default. The default host
/// (`raw.githubusercontent.com`) is often unreachable from CN networks —
/// before this existed the source was hardcoded with NO override at all,
/// while the component market and LLM catalog both had env overrides.
/// Mirrors follow the component-market shape:
/// `https://ghfast.top/https://raw.githubusercontent.com/camthink-ai/...`
pub(crate) fn extension_market_base_url() -> String {
    let saved = neomind_storage::SettingsStore::open_default()
        .ok()
        .and_then(|s| s.load("extension_market_url").ok().flatten());
    if let Some(url) = saved
        && let Some(clean) = normalize_market_url(&url)
    {
        return clean;
    }
    if let Ok(url) = std::env::var("NEOMIND_EXTENSION_MARKET_URL")
        && let Some(clean) = normalize_market_url(&url)
    {
        return clean;
    }
    DEFAULT_EXTENSION_MARKET_BASE_URL.to_string()
}

/// Return true if private/loopback marketplace hosts are explicitly allowed
/// via `NEOMIND_ALLOW_PRIVATE_MARKET=true` (or `1`).
pub(crate) fn allow_private_market() -> bool {
    std::env::var("NEOMIND_ALLOW_PRIVATE_MARKET")
        .map(|v| v == "1" || v.eq_ignore_ascii_case("true"))
        .unwrap_or(false)
}

/// Validate a remote marketplace URL against SSRF policy.
///
/// Rejects non-http(s) schemes and any host resolving to private/loopback/
/// link-local/CGNAT/reserved IP addresses unless `NEOMIND_ALLOW_PRIVATE_MARKET=true`.
/// Returns the parsed URL and (when public validation ran) the resolved
/// `SocketAddr`s so callers can pin them with `resolve_to_addrs`.
pub(crate) async fn validate_market_url(
    raw_url: &str,
) -> Result<(reqwest::Url, Option<Vec<std::net::SocketAddr>>), ErrorResponse> {
    validate_market_url_inner(raw_url, allow_private_market()).await
}

async fn validate_market_url_inner(
    raw_url: &str,
    allow_private: bool,
) -> Result<(reqwest::Url, Option<Vec<std::net::SocketAddr>>), ErrorResponse> {
    let parsed = reqwest::Url::parse(raw_url)
        .map_err(|e| ErrorResponse::bad_request(format!("Invalid marketplace URL: {}", e)))?;
    match parsed.scheme() {
        "http" | "https" => {}
        other => {
            return Err(ErrorResponse::bad_request(format!(
                "Only http:// and https:// URLs are allowed (got '{}')",
                other
            )));
        }
    }
    if parsed.host_str().is_none() {
        return Err(ErrorResponse::bad_request("Marketplace URL has no host"));
    }
    if allow_private {
        return Ok((parsed, None));
    }
    let addrs = neomind_core::net::resolve_and_validate_public_url(raw_url)
        .await
        .map_err(|e| {
            ErrorResponse::new(
                "MARKET_SSRF_BLOCKED",
                format!(
                    "Marketplace URL blocked by SSRF policy: {} (set NEOMIND_ALLOW_PRIVATE_MARKET=true to allow private hosts)",
                    e
                ),
                axum::http::StatusCode::BAD_REQUEST,
            )
        })?;
    Ok((parsed, Some(addrs)))
}

enum ValidatedGetError {
    Blocked(ErrorResponse),
    Transport(reqwest::Error),
}

impl ValidatedGetError {
    fn into_error_response(self, context: &str) -> ErrorResponse {
        match self {
            Self::Blocked(err) => err,
            Self::Transport(e) => ErrorResponse::service_unavailable(format!("{}: {}", context, e))
                .with_hint("Check network connectivity to the marketplace registry and retry."),
        }
    }
}

/// Perform an HTTP GET with SSRF validation on the initial URL and on EVERY
/// redirect hop (using `reqwest::redirect::Policy::none()` + pinned DNS
/// addresses via `resolve_to_addrs`).
async fn validated_get(
    url: &str,
    timeout: std::time::Duration,
    extra_headers: &[(&str, &str)],
) -> Result<reqwest::Response, ValidatedGetError> {
    validated_get_inner(url, timeout, extra_headers, allow_private_market()).await
}

async fn validated_get_inner(
    url: &str,
    timeout: std::time::Duration,
    extra_headers: &[(&str, &str)],
    allow_private: bool,
) -> Result<reqwest::Response, ValidatedGetError> {
    const MAX_REDIRECTS: usize = 5;
    let mut current_url = url.to_string();

    for _hop in 0..=MAX_REDIRECTS {
        let (parsed, pinned_addrs) = validate_market_url_inner(&current_url, allow_private)
            .await
            .map_err(ValidatedGetError::Blocked)?;

        let mut builder = reqwest::Client::builder()
            .timeout(timeout)
            .redirect(reqwest::redirect::Policy::none());
        if let (Some(addrs), Some(host)) = (pinned_addrs.as_ref(), parsed.host_str()) {
            builder = builder.resolve_to_addrs(host, addrs);
        }
        let client = builder.build().map_err(|e| {
            ValidatedGetError::Blocked(ErrorResponse::internal(format!(
                "Failed to build HTTP client: {}",
                e
            )))
        })?;

        let mut req = client
            .get(parsed.clone())
            .header("User-Agent", "NeoMind-Extension-Marketplace");
        for (k, v) in extra_headers {
            req = req.header(*k, *v);
        }

        let resp = req.send().await.map_err(ValidatedGetError::Transport)?;
        if resp.status().is_redirection()
            && let Some(loc) = resp
                .headers()
                .get(reqwest::header::LOCATION)
                .and_then(|v| v.to_str().ok())
        {
            let next = parsed.join(loc).map_err(|e| {
                ValidatedGetError::Blocked(ErrorResponse::bad_request(format!(
                    "Invalid redirect Location '{}': {}",
                    loc, e
                )))
            })?;
            current_url = next.to_string();
            continue;
        }
        return Ok(resp);
    }

    Err(ValidatedGetError::Blocked(ErrorResponse::bad_request(
        "Too many redirects while fetching marketplace resource",
    )))
}

/// Fall back to the release-level `checksums.txt` for a package sha256.
///
/// The marketplace index does not carry per-build sha256; the Extensions CI
/// uploads a `checksums.txt` (sha256sum format) to the SAME release as the
/// .nep assets, so integrity data is at least as fresh as the package
/// itself. Derives the checksum URL from the package URL and looks up the
/// matching filename.
async fn fetch_release_checksum(package_url: &str, nep_filename: &str) -> Option<String> {
    let base = package_url.rsplit_once('/')?.0;
    let url = format!("{base}/checksums.txt");
    let text = validated_get(&url, std::time::Duration::from_secs(10), &[])
        .await
        .ok()?
        .error_for_status()
        .ok()?
        .text()
        .await
        .ok()?;
    for line in text.lines() {
        let mut parts = line.split_whitespace();
        let (Some(sha), Some(name)) = (parts.next(), parts.next()) else {
            continue;
        };
        if name == nep_filename && sha.len() == 64 {
            return Some(sha.to_string());
        }
    }
    None
}

/// Resolve a client-provided package/library path, confining it to the
/// server's data directory.
///
/// `file_path` used to accept any host path, which made the register/upload/
/// validate endpoints a read-and-try-load primitive for arbitrary files on
/// the machine for anyone holding credentials. Relative paths resolve
/// against the data dir; absolute paths must land inside it (after
/// canonicalization, so `..` and symlinks can't escape).
pub(crate) fn resolve_confined_package_path(raw: &str) -> Result<PathBuf, ErrorResponse> {
    let data_dir = neomind_core::paths::data_dir()
        .to_string_lossy()
        .to_string();
    let data_root = std::path::PathBuf::from(&data_dir)
        .canonicalize()
        .unwrap_or_else(|_| std::path::PathBuf::from(&data_dir));

    let candidate = PathBuf::from(raw);
    let joined = if candidate.is_absolute() {
        candidate
    } else {
        data_root.join(candidate)
    };
    let canonical = joined
        .canonicalize()
        .map_err(|_| ErrorResponse::not_found(format!("Package file not found: {}", raw)))?;
    if !canonical.starts_with(&data_root) {
        return Err(ErrorResponse::bad_request(
            "file_path must point inside the server data directory",
        ));
    }
    Ok(canonical)
}

/// Accept an http(s) URL, trimmed of trailing slashes and any accidental
/// trailing `/main/extensions/index.json` or `/main` suffix (the client
/// appends `/main/extensions/...`). Rejects URLs with userinfo, query, or
/// fragment components. Empty or invalid URL values return `None`.
pub(crate) fn normalize_market_url(raw: &str) -> Option<String> {
    let mut trimmed = raw.trim().trim_end_matches('/');
    if let Some(without_index) = trimmed.strip_suffix("/main/extensions/index.json") {
        trimmed = without_index.trim_end_matches('/');
    }
    if let Some(without_branch) = trimmed.strip_suffix("/main") {
        trimmed = without_branch.trim_end_matches('/');
    }
    let parsed = reqwest::Url::parse(trimmed).ok()?;
    let after_scheme = trimmed.split_once("://")?.1;
    if after_scheme.is_empty() || after_scheme.starts_with('/') {
        return None;
    }
    if matches!(parsed.scheme(), "http" | "https")
        && parsed.host_str().is_some_and(|h| !h.is_empty())
        && parsed.username().is_empty()
        && parsed.password().is_none()
        && parsed.query().is_none()
        && parsed.fragment().is_none()
    {
        Some(trimmed.to_string())
    } else {
        None
    }
}

/// Redact credentials and path-keyed `/r/<key>` segments from a marketplace URL
/// before emitting it to logs or API error messages.
pub(crate) fn redact_market_url(raw: &str) -> String {
    let Ok(mut parsed) = reqwest::Url::parse(raw.trim()) else {
        return raw.trim().to_string();
    };
    if !parsed.username().is_empty() {
        let _ = parsed.set_username("");
    }
    if parsed.password().is_some() {
        let _ = parsed.set_password(None);
    }
    let segments: Option<Vec<String>> = parsed
        .path_segments()
        .map(|iter| iter.map(str::to_string).collect());
    if let Some(mut segs) = segments {
        let mut changed = false;
        let mut redact_next = false;
        for seg in &mut segs {
            if redact_next && !seg.is_empty() {
                *seg = "***".to_string();
                changed = true;
                redact_next = false;
            } else if seg.eq_ignore_ascii_case("r") {
                redact_next = true;
            }
        }
        if changed {
            parsed.set_path(&format!("/{}", segs.join("/")));
        }
    }
    parsed.to_string()
}

#[derive(Deserialize)]
struct MarketIndex {
    #[serde(default)]
    version: String,
    extensions: Vec<CloudExtension>,
}

/// Structured result of probing an extension marketplace root URL.
#[derive(Debug, Clone, Serialize)]
pub(crate) struct MarketProbeReport {
    pub ok: bool,
    pub market_url: String,
    pub index_url: String,
    pub latency_ms: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub status_code: Option<u16>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub extension_count: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub market_version: Option<String>,
    /// "invalid_url" | "ssrf_blocked" | "network_error" | "unauthorized" | "forbidden" | "not_found" | "http_error" | "invalid_index"
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error_code: Option<String>,
    pub message: String,
}

async fn read_bounded_body(
    mut resp: reqwest::Response,
    max_bytes: usize,
) -> Result<Vec<u8>, String> {
    if let Some(len) = resp.content_length()
        && len > max_bytes as u64
    {
        return Err(format!(
            "Marketplace response exceeded {} byte limit ({} bytes)",
            max_bytes, len
        ));
    }
    let mut buf = Vec::new();
    while let Some(chunk) = resp
        .chunk()
        .await
        .map_err(|e| format!("Failed to read marketplace response body: {}", e))?
    {
        if buf.len().saturating_add(chunk.len()) > max_bytes {
            return Err(format!(
                "Marketplace response exceeded {} byte limit",
                max_bytes
            ));
        }
        buf.extend_from_slice(&chunk);
    }
    Ok(buf)
}

fn extract_upstream_error_message(body: &[u8]) -> Option<String> {
    let val: serde_json::Value = serde_json::from_slice(body).ok()?;
    let obj = val.as_object()?;
    for key in ["message", "error"] {
        if let Some(s) = obj.get(key).and_then(|v| v.as_str()) {
            let trimmed = s.trim();
            if !trimmed.is_empty() {
                return Some(trimmed.to_string());
            }
        }
    }
    None
}

/// Probe a marketplace root URL by fetching `<url>/main/extensions/index.json`
/// and verifying HTTP 200 + valid NeoMind `MarketIndex` JSON contract.
pub(crate) async fn probe_market_source(raw_url: &str) -> MarketProbeReport {
    probe_market_source_inner(raw_url, allow_private_market()).await
}

async fn probe_market_source_inner(raw_url: &str, allow_private: bool) -> MarketProbeReport {
    let started = std::time::Instant::now();
    let Some(normalized) = normalize_market_url(raw_url) else {
        return MarketProbeReport {
            ok: false,
            market_url: raw_url.trim().to_string(),
            index_url: String::new(),
            latency_ms: started.elapsed().as_millis() as u64,
            status_code: None,
            extension_count: None,
            market_version: None,
            error_code: Some("invalid_url".to_string()),
            message: "market_url must be a valid http:// or https:// URL".to_string(),
        };
    };

    let index_url = format!("{}/{}/extensions/index.json", normalized, MARKET_BRANCH);
    let cache_buster = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let fetch_url = format!("{}?t={}", index_url, cache_buster);

    let resp = match validated_get_inner(
        &fetch_url,
        std::time::Duration::from_secs(8),
        &[
            ("Cache-Control", "no-cache"),
            ("Accept", "application/json"),
        ],
        allow_private,
    )
    .await
    {
        Ok(r) => r,
        Err(ValidatedGetError::Blocked(err)) => {
            let code = if err.code == "MARKET_SSRF_BLOCKED" {
                "ssrf_blocked"
            } else {
                "invalid_url"
            };
            return MarketProbeReport {
                ok: false,
                market_url: normalized,
                index_url,
                latency_ms: started.elapsed().as_millis() as u64,
                status_code: None,
                extension_count: None,
                market_version: None,
                error_code: Some(code.to_string()),
                message: err.message,
            };
        }
        Err(ValidatedGetError::Transport(e)) => {
            let safe_index_url = redact_market_url(&index_url);
            let message = if e.is_timeout() {
                format!(
                    "Connection timed out after 8s while fetching {}",
                    safe_index_url
                )
            } else {
                format!("Unable to reach {}: {}", safe_index_url, e.without_url())
            };
            return MarketProbeReport {
                ok: false,
                market_url: normalized,
                index_url,
                latency_ms: started.elapsed().as_millis() as u64,
                status_code: None,
                extension_count: None,
                market_version: None,
                error_code: Some("network_error".to_string()),
                message,
            };
        }
    };

    let status = resp.status();
    let code = status.as_u16();
    if !status.is_success() {
        let upstream_msg = read_bounded_body(resp, 4096)
            .await
            .ok()
            .and_then(|bytes| extract_upstream_error_message(&bytes));
        let (error_code, message) = match code {
            401 => (
                "unauthorized",
                upstream_msg
                    .map(|m| format!("Unauthorized (HTTP 401): {}", m))
                    .unwrap_or_else(|| {
                        "Unauthorized (HTTP 401): invalid marketplace access key".to_string()
                    }),
            ),
            403 => (
                "forbidden",
                upstream_msg
                    .map(|m| format!("Forbidden (HTTP 403): {}", m))
                    .unwrap_or_else(|| {
                        "Forbidden (HTTP 403): access key expired or denied".to_string()
                    }),
            ),
            404 => (
                "not_found",
                "Marketplace index not found (HTTP 404): verify the root URL (e.g. include /public or /r/<key>)"
                    .to_string(),
            ),
            _ => (
                "http_error",
                upstream_msg
                    .map(|m| format!("Marketplace returned HTTP {}: {}", code, m))
                    .unwrap_or_else(|| format!("Marketplace returned HTTP {}", code)),
            ),
        };
        return MarketProbeReport {
            ok: false,
            market_url: normalized,
            index_url,
            latency_ms: started.elapsed().as_millis() as u64,
            status_code: Some(code),
            extension_count: None,
            market_version: None,
            error_code: Some(error_code.to_string()),
            message,
        };
    }

    let bytes = match read_bounded_body(resp, 4 * 1024 * 1024).await {
        Ok(b) => b,
        Err(message) => {
            return MarketProbeReport {
                ok: false,
                market_url: normalized,
                index_url,
                latency_ms: started.elapsed().as_millis() as u64,
                status_code: Some(code),
                extension_count: None,
                market_version: None,
                error_code: Some("invalid_index".to_string()),
                message,
            };
        }
    };

    match serde_json::from_slice::<MarketIndex>(&bytes) {
        Ok(index) => {
            let count = index.extensions.len();
            let message = if count == 0 {
                "Connected, but marketplace returned 0 extensions".to_string()
            } else {
                format!("Connected ({} extensions available)", count)
            };
            MarketProbeReport {
                ok: true,
                market_url: normalized,
                index_url,
                latency_ms: started.elapsed().as_millis() as u64,
                status_code: Some(code),
                extension_count: Some(count),
                market_version: Some(index.version),
                error_code: None,
                message,
            }
        }
        Err(_) => {
            let prefix = std::str::from_utf8(&bytes)
                .ok()
                .map(|s| s.trim_start().to_ascii_lowercase())
                .unwrap_or_default();
            let message = if prefix.starts_with("<!doctype")
                || prefix.starts_with("<html")
                || prefix.starts_with("<head")
            {
                "URL returned HTML instead of marketplace index JSON — check the path (e.g. append /public or /r/<key>)"
            } else {
                "Response from /main/extensions/index.json is not a valid NeoMind marketplace index JSON"
            };
            MarketProbeReport {
                ok: false,
                market_url: normalized,
                index_url,
                latency_ms: started.elapsed().as_millis() as u64,
                status_code: Some(code),
                extension_count: None,
                market_version: None,
                error_code: Some("invalid_index".to_string()),
                message: message.to_string(),
            }
        }
    }
}

/// Cloud extension metadata from index
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CloudExtension {
    pub id: String,
    pub name: String,
    pub description: String,
    #[serde(default)]
    pub version: String,
    #[serde(default)]
    pub author: String,
    #[serde(default)]
    pub license: String,
    #[serde(default)]
    pub categories: Vec<String>,
    #[serde(default)]
    pub homepage: Option<String>,
    /// URL to full metadata (can also be specified as metadata_path)
    #[serde(default, alias = "metadata_path")]
    pub metadata_url: Option<String>,
    /// Frontend component info from index
    #[serde(default)]
    pub frontend: Option<FrontendInfo>,
    /// Available builds by platform
    #[serde(default)]
    pub builds: HashMap<String, ExtensionBuild>,
}

/// Frontend info from marketplace index
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FrontendInfo {
    #[serde(default)]
    pub components: Vec<String>,
    #[serde(default)]
    pub entrypoint: Option<String>,
}

/// Full extension metadata from marketplace
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MarketplaceExtensionMetadata {
    pub id: String,
    pub name: String,
    pub description: String,
    pub version: String,
    #[serde(default)]
    pub author: String,
    #[serde(default)]
    pub license: String,
    #[serde(default)]
    pub categories: Vec<String>,
    #[serde(default)]
    pub homepage: Option<String>,
    #[serde(default)]
    pub repository: Option<String>,
    #[serde(default)]
    pub readme_url: Option<String>,

    /// Extension type: native, frontend-only
    #[serde(default = "default_extension_type")]
    #[serde(rename = "type")]
    pub extension_type: String,

    /// ABI version for native extensions
    #[serde(default)]
    pub abi_version: u32,

    /// SDK version used to build the extension
    #[serde(default)]
    pub sdk_version: String,

    /// Keywords for search
    #[serde(default)]
    pub keywords: Vec<String>,

    /// .nep package URL (if available as a package instead of individual binaries)
    #[serde(default)]
    pub package_url: Option<String>,

    /// Package SHA256 checksum (for .nep packages)
    #[serde(default)]
    pub package_sha256: Option<String>,

    #[serde(default)]
    pub capabilities: ExtensionCapabilities,

    /// Commands at top level (for backward compatibility, merged into capabilities)
    #[serde(default)]
    pub commands: Vec<CommandInfo>,

    /// Metrics at top level (for backward compatibility, merged into capabilities)
    #[serde(default)]
    pub metrics: Vec<MetricInfo>,

    #[serde(default)]
    pub builds: HashMap<String, ExtensionBuild>,

    #[serde(default)]
    pub requirements: ExtensionRequirements,

    /// Safety/isolation settings (can also be specified as isolation)
    #[serde(default, alias = "isolation")]
    pub safety: ExtensionSafety,

    /// Configuration parameters for the extension
    #[serde(default)]
    pub config_parameters: Vec<ConfigParameterInfo>,

    /// Dashboard components provided by this extension
    #[serde(default)]
    pub dashboard_components: Vec<DashboardComponentInfo>,

    /// Frontend components (for backward compatibility)
    #[serde(default)]
    pub frontend: Option<FrontendInfo>,

    /// Permissions required by the extension
    #[serde(default)]
    pub permissions: Vec<String>,
}

fn default_extension_type() -> String {
    "native".to_string()
}

/// Extension capabilities from metadata
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct ExtensionCapabilities {
    #[serde(default)]
    pub tools: Vec<ToolDescriptor>,
    #[serde(default)]
    pub metrics: Vec<MetricInfo>,
    #[serde(default)]
    pub commands: Vec<CommandInfo>,
    /// Streaming capability (for video/image processing extensions)
    #[serde(default)]
    pub streaming: Option<StreamingCapability>,
}

/// Tool descriptor from marketplace
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToolDescriptor {
    pub name: String,
    #[serde(default)]
    pub display_name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub parameters: serde_json::Value,
    #[serde(default)]
    pub returns: Option<String>,
}

/// Metric info from marketplace
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MetricInfo {
    pub name: String,
    #[serde(default)]
    pub display_name: String,
    /// Data type (can also be specified as "type")
    #[serde(default, alias = "type")]
    pub data_type: String,
    #[serde(default)]
    pub unit: String,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub min: Option<f64>,
    #[serde(default)]
    pub max: Option<f64>,
}

/// Command info from marketplace
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CommandInfo {
    pub name: String,
    #[serde(default)]
    pub display_name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub parameters: serde_json::Value,
}

/// Streaming capability definition
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StreamingCapability {
    pub mode: String,
    pub direction: String,
    #[serde(default)]
    pub supported_data_types: Vec<String>,
    #[serde(default)]
    pub max_chunk_size: usize,
    #[serde(default)]
    pub preferred_chunk_size: usize,
    #[serde(default)]
    pub max_concurrent_sessions: usize,
}

/// Configuration parameter info from marketplace
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ConfigParameterInfo {
    pub name: String,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub display_name: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(rename = "type", default)]
    pub param_type: String,
    #[serde(default)]
    pub required: bool,
    #[serde(default)]
    pub default: Option<serde_json::Value>,
    #[serde(default)]
    pub minimum: Option<f64>,
    #[serde(default)]
    pub maximum: Option<f64>,
    #[serde(default)]
    pub min: Option<f64>,
    #[serde(default)]
    pub max: Option<f64>,
    #[serde(default)]
    pub options: Vec<String>,
    #[serde(default)]
    #[serde(rename = "enum")]
    pub enum_values: Vec<String>,
}

/// Dashboard component info from marketplace
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DashboardComponentInfo {
    #[serde(rename = "type")]
    pub component_type: String,
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub category: String,
    #[serde(default)]
    pub icon: Option<String>,
    #[serde(default)]
    pub bundle_path: Option<String>,
    #[serde(default)]
    pub export_name: Option<String>,
}

/// Extension build info for different platforms
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExtensionBuild {
    pub url: String,
    #[serde(default)]
    pub sha256: String,
    #[serde(default)]
    pub size: usize,
}

/// Extension requirements
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct ExtensionRequirements {
    #[serde(default)]
    pub min_neomind_version: String,
    #[serde(default)]
    pub network: bool,
    #[serde(default)]
    pub api_keys: Vec<String>,
}

/// Extension safety limits
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct ExtensionSafety {
    #[serde(default)]
    pub timeout_seconds: u64,
    #[serde(default)]
    pub max_memory_mb: usize,
}

/// Response for listing marketplace extensions
#[derive(Debug, Serialize)]
pub struct MarketplaceListResponse {
    pub extensions: Vec<CloudExtension>,
    pub total: usize,
}

/// Request to install an extension from marketplace
#[derive(utoipa::ToSchema, Debug, Deserialize)]
pub struct MarketplaceInstallRequest {
    pub id: String,
    #[serde(default)]
    pub version: Option<String>,
}

/// Response for a successful marketplace install operation.
#[derive(Debug, Serialize)]
pub struct MarketplaceInstallResponse {
    pub extension_id: String,
    pub downloaded: bool,
    pub installed: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
}

/// GET /api/extensions/market/list
///
/// List available extensions from the marketplace
#[utoipa::path(
    get,
    path = "/api/extensions/market/list",
    tag = "extensions",
    responses(
        (status = 200, description = "Marketplace catalog"),
    )
)]
pub async fn list_marketplace_extensions_handler(
    State(_state): State<ServerState>,
) -> HandlerResult<serde_json::Value> {
    // Use timestamp-only cache-busting to avoid CDN caching issues
    // without requiring version sync between repos
    let cache_buster = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let index_url = format!(
        "{}/{}/extensions/index.json?t={}",
        extension_market_base_url().as_str(),
        MARKET_BRANCH,
        cache_buster
    );

    let response = match validated_get(
        &index_url,
        std::time::Duration::from_secs(10),
        &[("Cache-Control", "no-cache")],
    )
    .await
    {
        Ok(r) => r,
        Err(ValidatedGetError::Blocked(err)) => return Err(err),
        Err(ValidatedGetError::Transport(e)) => {
            tracing::error!("Failed to connect to marketplace: {}", e);
            return ok(json!({
                "extensions": [],
                "total": 0,
                "error": "network_error",
                "message": "Unable to connect to extension marketplace. Please check your internet connection."
            }));
        }
    };

    if !response.status().is_success() {
        let status = response.status();
        let code = status.as_u16();
        let upstream_msg = read_bounded_body(response, 4096)
            .await
            .ok()
            .and_then(|bytes| extract_upstream_error_message(&bytes));
        tracing::error!("Marketplace returned status {}", status);
        let message = match code {
            401 => upstream_msg
                .map(|m| format!("Unauthorized (HTTP 401): {}", m))
                .unwrap_or_else(|| {
                    "Unauthorized (HTTP 401): invalid marketplace access key".to_string()
                }),
            403 => upstream_msg
                .map(|m| format!("Forbidden (HTTP 403): {}", m))
                .unwrap_or_else(|| {
                    "Forbidden (HTTP 403): access key expired or denied".to_string()
                }),
            404 => "Marketplace index not found (HTTP 404)".to_string(),
            _ => upstream_msg
                .map(|m| format!("Marketplace returned HTTP {}: {}", code, m))
                .unwrap_or_else(|| format!("Marketplace returned HTTP {}", code)),
        };
        return ok(json!({
            "extensions": [],
            "total": 0,
            "error": format!("http_error_{}", code),
            "message": message,
        }));
    }

    let bytes = match read_bounded_body(response, 4 * 1024 * 1024).await {
        Ok(b) => b,
        Err(e) => {
            tracing::error!("Failed to read marketplace index: {}", e);
            return ok(json!({
                "extensions": [],
                "total": 0,
                "error": "parse_error",
                "message": e,
            }));
        }
    };

    let index: MarketIndex = match serde_json::from_slice(&bytes) {
        Ok(i) => i,
        Err(e) => {
            tracing::error!("Failed to parse marketplace index: {}", e);
            return ok(json!({
                "extensions": [],
                "total": 0,
                "error": "parse_error",
            }));
        }
    };

    ok(json!({
        "extensions": index.extensions,
        "total": index.extensions.len(),
        "market_version": index.version,
    }))
}

/// GET /api/extensions/market/:id
///
/// Get detailed metadata for a specific extension from marketplace
#[utoipa::path(
    get,
    path = "/api/extensions/market/{id}",
    tag = "extensions",
    params(
        ("id" = String, Path, description = "Extension id"),
    ),
    responses(
        (status = 200, description = "Marketplace listing detail"),
        (status = 404, description = "Not found"),
    )
)]
pub async fn get_marketplace_extension_handler(
    State(_state): State<ServerState>,
    Path(id): Path<String>,
) -> HandlerResult<MarketplaceExtensionMetadata> {
    validate_extension_id(&id)?;
    let metadata_url = format!(
        "{}/{}/extensions/{}/metadata.json",
        extension_market_base_url().as_str(),
        MARKET_BRANCH,
        id
    );

    let response = validated_get(&metadata_url, std::time::Duration::from_secs(10), &[])
        .await
        .map_err(|e| e.into_error_response("Failed to fetch metadata"))?;

    if !response.status().is_success() {
        return Err(ErrorResponse::not_found(format!(
            "Extension {} not found in marketplace",
            id
        )));
    }

    let metadata: MarketplaceExtensionMetadata = response
        .json()
        .await
        .map_err(|e| ErrorResponse::internal(format!("Failed to parse metadata: {}", e)))?;

    ok(metadata)
}

/// Response for the README fetch — `content` is `null` when the README
/// doesn't exist (README is optional, so a missing one is not an error).
#[derive(Debug, serde::Serialize)]
pub struct ExtensionReadmeResponse {
    pub content: Option<String>,
    /// Public base URL for resolving relative links/images inside the README.
    /// Omitted for path-keyed customer registries (`/r/<key>/...`) or URLs with userinfo.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub base_url: Option<String>,
}

/// Derive a safe public base URL for resolving relative README links/images.
/// Returns `None` if `market_base` contains URL userinfo or a `/r/` segment
/// so customer access keys are never exposed on the unauthenticated README endpoint.
fn public_readme_base_url(market_base: &str, extension_id: &str) -> Option<String> {
    let mut parsed = reqwest::Url::parse(market_base.trim()).ok()?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return None;
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return None;
    }
    if let Some(segments) = parsed.path_segments()
        && segments.clone().any(|seg| seg.eq_ignore_ascii_case("r"))
    {
        return None;
    }
    parsed.set_query(None);
    parsed.set_fragment(None);
    let clean = parsed.as_str().trim_end_matches('/');
    Some(format!(
        "{}/{}/extensions/{}/",
        clean, MARKET_BRANCH, extension_id
    ))
}

/// GET /api/extensions/market/:id/readme
///
/// Fetch the README.md content for a specific extension from the marketplace.
/// Returns `{ content: null }` when the README does not exist or the fetch
/// fails — README is optional, so this best-effort endpoint never reports a
/// hard error (the frontend just hides the README section).
#[utoipa::path(
    get,
    path = "/api/extensions/market/{id}/readme",
    tag = "extensions",
    params(
        ("id" = String, Path, description = "Extension id"),
    ),
    responses(
        (status = 200, description = "Marketplace listing README (markdown)"),
        (status = 404, description = "Not found"),
    )
)]
pub async fn get_marketplace_extension_readme_handler(
    State(_state): State<ServerState>,
    Path(id): Path<String>,
) -> HandlerResult<ExtensionReadmeResponse> {
    validate_extension_id(&id)?;
    let market_base = extension_market_base_url();
    let readme_url = format!(
        "{}/{}/extensions/{}/README.md",
        market_base, MARKET_BRANCH, id
    );

    let response = validated_get(&readme_url, std::time::Duration::from_secs(10), &[]).await;

    // README missing (or transient fetch failure) is normal → content: null.
    let content = match response {
        Ok(r) if r.status().is_success() => r.text().await.ok(),
        Err(ValidatedGetError::Blocked(err)) => return Err(err),
        _ => None,
    };

    let base_url = public_readme_base_url(&market_base, &id);
    ok(ExtensionReadmeResponse { content, base_url })
}

/// Detect current platform for extension download in canonical hyphen form
/// (`<os>-<arch>`), delegating to `neomind_core::extension::package` so new
/// architectures (e.g. `linux-riscv64`) match automatically without hardcoded
/// `#[cfg]` lists.
pub(crate) fn detect_platform() -> &'static str {
    static PLATFORM: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    PLATFORM
        .get_or_init(|| {
            neomind_core::extension::package::detect_platform_with_format(
                neomind_core::extension::package::PlatformFormat::Hyphen,
            )
        })
        .as_str()
}

/// Select the best marketplace `builds` key for the current platform + variant.
///
/// Candidate order: variant-specific key(s) → base platform.
/// Returns the first key present in `available_keys`, or `None` if nothing matches.
///
/// Pure function (no I/O) so it can be unit-tested without network/state.
/// Caller (marketplace install) is responsible for the "unknown platform" guard
/// and for producing a user-facing error when this returns `None`.
fn select_build_key(
    available_keys: &std::collections::HashSet<&str>,
    base_platform: &str,
    variant: &neomind_core::extension::accel::Variant,
) -> Option<String> {
    let candidates = neomind_core::extension::accel::fallback_keys(base_platform, variant);
    candidates
        .into_iter()
        .find(|k| available_keys.contains(k.as_str()))
}

/// Compute SHA256 checksum of file content
/// RAII guard that removes a path when dropped (best-effort). Used to make
/// sure a downloaded temp file is cleaned up on every exit path (success,
/// error, panic) without a manual `remove_file` at each return.
struct AutoRemove(std::path::PathBuf);
impl Drop for AutoRemove {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

/// Stream a reqwest response body to a temp file, enforcing a max size.
/// Returns the temp file path. Size is enforced via Content-Length (when
/// reported) AND a running byte counter during streaming (defends against
/// wrong/missing Content-Length headers). Never buffers the whole body in
/// memory — each chunk is written and dropped. Caller owns the returned
/// path and is responsible for removing it (typically via [`AutoRemove`]).
async fn download_to_temp_file(
    response: reqwest::Response,
    max_size: u64,
    label: &str,
) -> Result<std::path::PathBuf, String> {
    if let Some(len) = response.content_length()
        && len > max_size
    {
        return Err(format!(
            "Package too large: {} bytes reported (max {} bytes)",
            len, max_size
        ));
    }
    let tmp_path = std::env::temp_dir().join(format!(
        "neomind-{}-{}-{}.tmp",
        label,
        std::process::id(),
        tmp_counter()
    ));
    let mut file = tokio::fs::File::create(&tmp_path)
        .await
        .map_err(|e| format!("Failed to create temp file: {}", e))?;
    let mut stream = response.bytes_stream();
    let mut total: u64 = 0;
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.map_err(|e| {
            // Clean up the partial temp file on stream error.
            let _ = std::fs::remove_file(&tmp_path);
            format!("Download stream error: {}", e)
        })?;
        total += chunk.len() as u64;
        if total > max_size {
            drop(file);
            let _ = tokio::fs::remove_file(&tmp_path).await;
            return Err(format!(
                "Package exceeded max size of {} bytes during download (got {})",
                max_size, total
            ));
        }
        file.write_all(&chunk).await.map_err(|e| {
            // Clean up the partial temp file on write failure (disk full,
            // quota, perms) — the chunk-error and oversize paths already
            // do this; without it a failed install leaks up to max_size bytes.
            let _ = std::fs::remove_file(&tmp_path);
            format!("Failed to write temp file: {}", e)
        })?;
    }
    file.flush().await.map_err(|e| {
        let _ = std::fs::remove_file(&tmp_path);
        format!("Failed to flush temp file: {}", e)
    })?;
    tracing::info!("Downloaded {} bytes to {}", total, tmp_path.display());
    Ok(tmp_path)
}

/// Monotonic counter for unique temp file names across concurrent installs.
fn tmp_counter() -> u64 {
    use std::sync::atomic::{AtomicU64, Ordering};
    static C: AtomicU64 = AtomicU64::new(0);
    C.fetch_add(1, Ordering::SeqCst)
}

/// Stream-hash a file's contents for SHA256 verification without buffering
/// the whole file in memory. Used by the download path to verify large
/// binaries (ORT libs, model blobs) that were streamed to a temp file.
fn compute_sha256_of_file(path: &std::path::Path) -> std::io::Result<String> {
    use sha2::{Digest, Sha256};
    use std::io::Read;
    let mut hasher = Sha256::new();
    let mut f = std::fs::File::open(path)?;
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(format!("{:x}", hasher.finalize()))
}

/// POST /api/extensions/market/install
///
/// Download and install an extension from the marketplace
#[utoipa::path(
    post,
    path = "/api/extensions/market/install",
    tag = "extensions",
    request_body = MarketplaceInstallRequest,
    responses(
        (status = 200, description = "Marketplace extension downloaded and installed"),
    )
)]
pub async fn install_marketplace_extension_handler(
    State(state): State<ServerState>,
    Json(req): Json<MarketplaceInstallRequest>,
) -> HandlerResult<MarketplaceInstallResponse> {
    let install_start = std::time::Instant::now();
    let runtime = &state.extensions.runtime;

    // Same id grammar as the local endpoints: req.id is interpolated into
    // a URL path — `../..` would turn the marketplace client into a
    // limited arbitrary-GET gadget against whatever host the (admin-set)
    // market base points at.
    validate_extension_id(&req.id)?;
    tracing::info!(extension_id = %req.id, "Starting marketplace extension install");

    // First fetch metadata to get download URL
    // Add cache-busting to avoid GitHub CDN serving stale content
    let cache_buster = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let metadata_url = format!(
        "{}/{}/extensions/{}/metadata.json?t={}",
        extension_market_base_url().as_str(),
        MARKET_BRANCH,
        req.id,
        cache_buster
    );

    // Fetch metadata (with SSRF validation + validated redirect loop)
    let metadata: MarketplaceExtensionMetadata =
        match validated_get(&metadata_url, std::time::Duration::from_secs(60), &[]).await {
            Ok(r) if r.status().is_success() => r.json().await.map_err(|e| {
                ErrorResponse::internal(format!(
                    "Failed to parse marketplace metadata for '{}': {}",
                    req.id, e
                ))
                .with_hint("Retry later or verify the marketplace registry metadata.")
            })?,
            Ok(r) if r.status() == reqwest::StatusCode::NOT_FOUND => {
                return Err(ErrorResponse::not_found(format!(
                    "Marketplace extension '{}'",
                    req.id
                ))
                .with_hint("Run `neomind extension market-list` to see available extensions."));
            }
            Ok(r) => {
                return Err(ErrorResponse::service_unavailable(format!(
                    "Marketplace metadata fetch failed for '{}': HTTP {}",
                    req.id,
                    r.status()
                ))
                .with_hint("Check network access to the marketplace registry and retry."));
            }
            Err(e) => {
                return Err(e.into_error_response(&format!(
                    "Network error fetching marketplace metadata for '{}'",
                    req.id
                )));
            }
        };

    // Detect platform + hardware variant (jetson/cuda/cpu) so jetson/cuda
    // installs download the accelerated .nep build, not the plain CPU one.
    // Mirrors the legacy binary branch below (which already uses select_build_key);
    // the .nep branch previously skipped variant selection entirely.
    let platform = detect_platform();
    let variant = neomind_core::extension::accel::detect_variant();

    // Build platform-specific .nep package URL from builds metadata
    // The package_url field in metadata is hardcoded to darwin_aarch64, so we ignore it
    // and use the correct URL from builds for the current platform
    let (package_url, expected_sha256): (Option<String>, Option<String>) = if platform != "unknown"
    {
        let available_keys: std::collections::HashSet<&str> =
            metadata.builds.keys().map(|s| s.as_str()).collect();
        select_build_key(&available_keys, platform, &variant)
            .and_then(|key| {
                metadata.builds.get(key.as_str()).map(|b| {
                    (
                        Some(b.url.clone()),
                        if b.sha256.is_empty() {
                            None
                        } else {
                            Some(b.sha256.clone())
                        },
                    )
                })
            })
            .unwrap_or((None, None))
    } else {
        (
            metadata.package_url.clone(),
            metadata.package_sha256.clone(),
        )
    };

    // Check if .nep package is available (preferred method)
    if let Some(ref package_url) = package_url {
        tracing::info!(
            "Downloading .nep package for extension {} from {}",
            req.id,
            package_url
        );

        // Download the .nep package (with SSRF validation on initial URL + redirects)
        let package_response = validated_get(package_url, std::time::Duration::from_secs(60), &[])
            .await
            .map_err(|e| {
                e.into_error_response(&format!("Failed to download package for '{}'", req.id))
            })?;

        if !package_response.status().is_success() {
            return Err(ErrorResponse::service_unavailable(format!(
                "Package download failed for '{}': HTTP {}",
                req.id,
                package_response.status()
            ))
            .with_hint("Verify the release artifact is available in the marketplace registry."));
        }

        // Stream the package body to a temp file (never buffer the whole
        // .nep in memory — large ML model bundles would OOM). The temp file
        // is cleaned up via _guard on every exit path.
        let tmp_path =
            download_to_temp_file(package_response, MAX_EXTENSION_DOWNLOAD_SIZE, &req.id)
                .await
                .map_err(ErrorResponse::internal)?;
        let _guard = std::sync::Arc::new(AutoRemove(tmp_path.clone()));

        // Verify it's a valid ZIP file by reading only the magic bytes from
        // the temp file (don't load the whole package to check 4 bytes).
        let mut magic_buf = [0u8; 4];
        if let Ok(mut magic_file) = tokio::fs::File::open(&tmp_path).await {
            // read_exact errors (file < 4 bytes) → magic_buf stays partial/zero → not a zip.
            let _ = magic_file.read_exact(&mut magic_buf).await;
        }
        let is_zip = magic_buf == [0x50, 0x4B, 0x03, 0x04]
            || magic_buf == [0x50, 0x4B, 0x05, 0x06]
            || magic_buf == [0x50, 0x4B, 0x07, 0x08];

        if !is_zip {
            return Err(ErrorResponse::bad_request(format!(
                "Downloaded file for '{}' is not a valid .nep package (ZIP format)",
                req.id
            ))
            .with_hint("Verify the marketplace build URL points to a valid .nep archive."));
        }

        // The marketplace index does not carry sha256 yet (the release
        // pipeline computes checksums but never publishes them), so the
        // verify branch below is effectively dead for today's metadata.
        // Surface that loudly instead of installing silently unverified, and
        // give strict deployments a fail-closed switch.
        let mut expected_sha256 = expected_sha256;
        if expected_sha256.is_none() {
            let filename = package_url.rsplit('/').next().unwrap_or("");
            if let Some(sha) = fetch_release_checksum(package_url, filename).await {
                tracing::info!(
                    extension_id = %req.id,
                    "Package SHA256 sourced from the release checksums.txt"
                );
                expected_sha256 = Some(sha);
            }
        }
        if expected_sha256.is_none() {
            let strict = std::env::var("NEOMIND_STRICT_PACKAGE_SHA256")
                .map(|v| v == "1" || v.eq_ignore_ascii_case("true"))
                .unwrap_or(false);
            if strict {
                let _ = std::fs::remove_file(&tmp_path);
                return Err(ErrorResponse::bad_request(
                    "Marketplace metadata carries no sha256 and NEOMIND_STRICT_PACKAGE_SHA256 is enabled — refusing to install an unverified package",
                )
                .with_hint("Unset NEOMIND_STRICT_PACKAGE_SHA256 or publish a release checksum."));
            }
            tracing::warn!(
                extension_id = %req.id,
                url = %package_url,
                "Marketplace metadata carries no sha256 — integrity check skipped (set NEOMIND_STRICT_PACKAGE_SHA256=1 to refuse unverified packages)"
            );
        }

        // Verify SHA256 when the marketplace metadata provides one. Defends
        // against CDN/transport corruption or a swapped package being loaded
        // into the process via dlopen. The legacy binary branch already does
        // this; the .nep branch previously only checked the 4-byte ZIP magic.
        if let Some(ref expected) = expected_sha256 {
            match compute_sha256_of_file(&tmp_path) {
                Ok(actual) if actual == *expected => {
                    tracing::debug!(extension_id = %req.id, "Package SHA256 verified");
                }
                Ok(actual) => {
                    return Err(ErrorResponse::bad_request(format!(
                        "Package SHA256 mismatch for '{}': expected {}, got {} — refusing to install",
                        req.id, expected, actual
                    ))
                    .with_hint("Retry the download; if mismatch persists, report a corrupted marketplace artifact."));
                }
                Err(e) => {
                    // Fail CLOSED: the whole point of the pinned sha is that
                    // an unverifiable artifact never reaches dlopen. A read
                    // error means we cannot prove integrity — refuse.
                    tracing::error!(
                        extension_id = %req.id,
                        error = %e,
                        "Failed to compute package SHA256 — refusing to install"
                    );
                    let _ = std::fs::remove_file(&tmp_path);
                    return Err(ErrorResponse::internal(format!(
                        "Failed to verify package integrity (sha256 read error: {e}) — install aborted"
                    )));
                }
            }
        }

        // Pre-parse and validate manifest BEFORE touching disk or unloading
        // any running extension. Reject packages whose manifest.id does not
        // match the requested extension id (prevents a compromised mirror or
        // mislabeled artifact from overwriting an unrelated extension).
        let precheck_pkg = neomind_core::extension::package::ExtensionPackage::load(&tmp_path)
            .await
            .map_err(|e| {
                ErrorResponse::bad_request(format!("Invalid .nep package for '{}': {}", req.id, e))
            })?;
        if precheck_pkg.manifest.id != req.id {
            return Err(ErrorResponse::bad_request(format!(
                "Package manifest id '{}' does not match requested extension id '{}' — refusing to install",
                precheck_pkg.manifest.id, req.id
            )));
        }

        if precheck_pkg.get_binary_path().is_none() {
            return Err(ErrorResponse::bad_request(format!(
                "Package '{}' does not contain a compatible binary for this platform",
                req.id
            )));
        }
        let precomputed_checksum = precheck_pkg.checksum.clone();
        let prev_path = runtime.get_info(&req.id).await.and_then(|i| i.path);

        // Unload any currently running instance of `req.id` BEFORE overwriting
        // its binaries on disk (prevents ETXTBSY / Windows file lock / SIGBUS).
        if runtime.contains(&req.id).await {
            tracing::info!(
                "Extension {} already registered, unloading before package extraction",
                req.id
            );
            runtime.unregister(&req.id).await.map_err(|e| {
                ErrorResponse::internal(format!(
                    "Failed to unregister existing extension '{}': {}",
                    req.id, e
                ))
            })?;
        }

        // Prepare target directory
        let data_dir = neomind_core::paths::data_dir()
            .to_string_lossy()
            .to_string();
        let target_dir = PathBuf::from(data_dir).join("extensions");

        // Install from the temp file — streams the ZIP from disk, not memory.
        // Move `guard_for_install` into `spawn_blocking` so client disconnect cannot delete `tmp_path` mid-install.
        let tmp_path_clone = tmp_path.clone();
        let target_dir_clone = target_dir.clone();
        let guard_for_install = _guard.clone();
        let install_result = tokio::task::spawn_blocking(move || {
            let _keep_alive = guard_for_install;
            use neomind_core::extension::package::ExtensionPackage;
            ExtensionPackage::install_from_file_with_checksum(
                &tmp_path_clone,
                &target_dir_clone,
                Some(precomputed_checksum),
            )
        })
        .await;
        // _guard drops here on early return / end of scope → removes tmp_path.

        match install_result {
            Ok(Ok(result)) => {
                let ext_id = result.extension_id.clone();
                let version = result.version.clone();

                tracing::info!(
                    extension_id = %ext_id,
                    version = %version,
                    binary_path = %result.binary_path.display(),
                    elapsed_ms = install_start.elapsed().as_millis() as u64,
                    "Package downloaded and extracted, starting extension load"
                );

                // Load and register the extension binary (unified handles isolated/in-process)
                match runtime
                    .load_with_expected_id(&result.binary_path, Some(&ext_id))
                    .await
                {
                    Ok(ext_metadata) if ext_metadata.id != ext_id => {
                        let _ = runtime.unload(&ext_metadata.id).await;
                        let msg = format!(
                            "Loaded extension binary id '{}' does not match manifest id '{}'",
                            ext_metadata.id, ext_id
                        );
                        tracing::error!(
                            extension_id = %ext_id,
                            binary_id = %ext_metadata.id,
                            "{}",
                            msg
                        );
                        let _ = state.extensions.store.update_error_status(&ext_id, &msg);
                        state.refresh_extension_tools().await;
                        Err(ErrorResponse::bad_request(msg))
                    }
                    Ok(ext_metadata) => {
                        // Determine extension type from binary path
                        let extension_type = "native".to_string();

                        // Save to storage preserving user config, enabled, ai_enabled, and disabled_commands,
                        // and hot-apply the preserved config to the freshly-started runtime.
                        let record = ExtensionRecord::new(
                            ext_id.clone(),
                            ext_metadata.name.clone(),
                            result.binary_path.to_string_lossy().to_string(),
                            extension_type,
                            version.clone(),
                        )
                        .with_description(ext_metadata.description.clone())
                        .with_author(ext_metadata.author.clone())
                        .with_checksum(Some(result.checksum.clone()))
                        .with_auto_start(true)
                        .with_frontend_path(
                            result
                                .frontend_dir
                                .as_ref()
                                .map(|p| p.to_string_lossy().to_string()),
                        );
                        super::packages::upsert_installed_extension_record(&state, record).await;

                        // Rebuild tool registry so the new extension's tools are visible to the LLM
                        state.refresh_extension_tools().await;

                        ok(MarketplaceInstallResponse {
                            extension_id: ext_id,
                            downloaded: true,
                            installed: true,
                            path: Some(result.binary_path.to_string_lossy().to_string()),
                        })
                    }
                    Err(e) => {
                        let msg =
                            format!("Failed to load extension binary for '{}': {}", req.id, e);
                        let _ = state.extensions.store.update_error_status(&req.id, &msg);
                        state.refresh_extension_tools().await;
                        Err(ErrorResponse::internal(msg))
                    }
                }
            }
            Ok(Err(e)) => {
                if let Some(old_path) = prev_path
                    && old_path.exists()
                    && runtime.load(&old_path).await.is_ok()
                    && let Ok(Some(record)) = state.extensions.store.load(&req.id)
                    && let Some(cfg) = record.user_config()
                {
                    let _ = runtime.send_config_update(&req.id, &cfg).await;
                }
                state.refresh_extension_tools().await;
                Err(ErrorResponse::internal(format!(
                    "Package installation failed for '{}': {}",
                    req.id, e
                )))
            }
            Err(e) => {
                if let Some(old_path) = prev_path
                    && old_path.exists()
                    && runtime.load(&old_path).await.is_ok()
                    && let Ok(Some(record)) = state.extensions.store.load(&req.id)
                    && let Some(cfg) = record.user_config()
                {
                    let _ = runtime.send_config_update(&req.id, &cfg).await;
                }
                state.refresh_extension_tools().await;
                Err(ErrorResponse::internal(format!(
                    "Task join error installing '{}': {}",
                    req.id, e
                )))
            }
        }
    } else {
        // Fall back to platform-specific binary download with variant fallback.
        // Variant chain (via accel): e.g. Jetson → linux-aarch64-jetson → linux-aarch64.
        let variant = neomind_core::extension::accel::detect_variant();

        if platform == "unknown" {
            return Err(ErrorResponse::bad_request(
                "Unsupported platform for marketplace extension installation",
            ));
        }

        let available_keys: std::collections::HashSet<&str> =
            metadata.builds.keys().map(|s| s.as_str()).collect();
        let build_key = select_build_key(&available_keys, platform, &variant).ok_or_else(|| {
            ErrorResponse::bad_request(format!(
                "No compatible build for {} (variant={:?}); available builds: {:?}",
                platform,
                variant,
                metadata.builds.keys().collect::<Vec<_>>()
            ))
        })?;

        // Get build info for the selected platform/variant.
        // SAFE: select_build_key only returns a key present in `available_keys`,
        // which we built from metadata.builds.keys() — so .get() is guaranteed Some.
        // (If select_build_key is ever refactored to emit keys NOT derived from
        // available_keys, this invariant breaks — keep it subset-bound.)
        let build = metadata
            .builds
            .get(build_key.as_str())
            .expect("select_build_key invariant: returned key must exist in metadata.builds");

        // Download the extension binary (with SSRF validation + validated redirects)
        tracing::info!("Downloading extension {} from {}", req.id, build.url);

        let download_response = validated_get(&build.url, std::time::Duration::from_secs(60), &[])
            .await
            .map_err(|e| e.into_error_response("Download failed"))?;

        if !download_response.status().is_success() {
            return Err(ErrorResponse::service_unavailable(format!(
                "Download failed for '{}': HTTP {}",
                req.id,
                download_response.status()
            ))
            .with_hint("Verify the release artifact is available in the marketplace registry."));
        }

        // Stream the binary to a temp file (don't buffer large ORT/model
        // blobs in memory). _guard removes the temp file on every exit path.
        let tmp_path =
            download_to_temp_file(download_response, MAX_EXTENSION_DOWNLOAD_SIZE, &req.id)
                .await
                .map_err(ErrorResponse::internal)?;
        let _guard = std::sync::Arc::new(AutoRemove(tmp_path.clone()));

        // Enforce NEOMIND_STRICT_PACKAGE_SHA256 on legacy binary downloads too.
        let mut expected_sha256 = if build.sha256.is_empty() {
            None
        } else {
            Some(build.sha256.clone())
        };
        if expected_sha256.is_none() {
            let filename = build.url.rsplit('/').next().unwrap_or("");
            if let Some(sha) = fetch_release_checksum(&build.url, filename).await {
                tracing::info!(
                    extension_id = %req.id,
                    "Legacy binary SHA256 sourced from release checksums.txt"
                );
                expected_sha256 = Some(sha);
            }
        }
        if expected_sha256.is_none() {
            let strict = std::env::var("NEOMIND_STRICT_PACKAGE_SHA256")
                .map(|v| v == "1" || v.eq_ignore_ascii_case("true"))
                .unwrap_or(false);
            if strict {
                return Err(ErrorResponse::bad_request(
                    "Marketplace build metadata carries no sha256 and NEOMIND_STRICT_PACKAGE_SHA256 is enabled — refusing to install an unverified binary",
                )
                .with_hint("Unset NEOMIND_STRICT_PACKAGE_SHA256 or publish a release checksum."));
            }
            tracing::warn!(
                extension_id = %req.id,
                url = %build.url,
                "Marketplace build metadata carries no sha256 — integrity check skipped (set NEOMIND_STRICT_PACKAGE_SHA256=1 to refuse unverified binaries)"
            );
        }

        // Verify SHA256 when provided — hash the temp file in a streaming fashion.
        if let Some(ref expected) = expected_sha256 {
            let checksum = compute_sha256_of_file(&tmp_path).map_err(|e| {
                ErrorResponse::internal(format!("Failed to hash downloaded file: {}", e))
            })?;
            if checksum != *expected {
                return Err(ErrorResponse::bad_request(format!(
                    "Checksum verification failed for '{}': expected {}, got {}",
                    req.id, expected, checksum
                ))
                .with_hint("Retry the download; if mismatch persists, report a corrupted marketplace artifact."));
            }
        }

        // Capture previous binary path (may be a `.nep` install at a different path)
        // before unloading so any copy/load/ID failure can roll back cleanly.
        let prev_path = runtime.get_info(&req.id).await.and_then(|i| i.path);

        // Unload any currently running instance BEFORE overwriting binary on disk.
        if runtime.contains(&req.id).await {
            tracing::info!(
                "Extension {} already registered, unloading before legacy binary install",
                req.id
            );
            runtime.unregister(&req.id).await.map_err(|e| {
                ErrorResponse::internal(format!(
                    "Failed to unregister existing extension '{}': {}",
                    req.id, e
                ))
            })?;
        }

        // Determine file extension based on platform
        let ext = if platform.starts_with("darwin") {
            ".dylib"
        } else if platform.starts_with("linux") {
            ".so"
        } else if platform.starts_with("windows") {
            ".dll"
        } else {
            ""
        };

        // Create extensions directory using NEOMIND_DATA_DIR for consistency
        let data_dir = neomind_core::paths::data_dir()
            .to_string_lossy()
            .to_string();
        let extensions_dir = PathBuf::from(data_dir).join("extensions");

        std::fs::create_dir_all(&extensions_dir).map_err(|e| {
            ErrorResponse::internal(format!("Failed to create extensions directory: {}", e))
        })?;

        tracing::info!(
            extensions_dir = %extensions_dir.display(),
            "Installing extension from legacy binary format"
        );

        // Write the extension binary with backup so load/ID failure never destroys v1 on disk.
        let filename = format!("libneomind_extension_{}{}", req.id, ext);
        let file_path = extensions_dir.join(&filename);
        let backup_path = file_path
            .exists()
            .then(|| {
                let bak =
                    extensions_dir.join(format!(".{}.bak.{}", filename, uuid::Uuid::new_v4()));
                std::fs::rename(&file_path, &bak).ok().map(|()| bak)
            })
            .flatten();

        if let Err(e) = std::fs::copy(&tmp_path, &file_path) {
            let restore_path = if let Some(bak) = backup_path {
                std::fs::rename(&bak, &file_path)
                    .ok()
                    .map(|()| file_path.clone())
            } else {
                prev_path.clone().filter(|p| p.exists())
            };
            if let Some(ref p) = restore_path
                && runtime.load(p).await.is_ok()
                && let Ok(Some(record)) = state.extensions.store.load(&req.id)
                && let Some(cfg) = record.user_config()
            {
                let _ = runtime.send_config_update(&req.id, &cfg).await;
            }
            state.refresh_extension_tools().await;
            return Err(ErrorResponse::internal(format!(
                "Failed to copy extension file: {}",
                e
            )));
        }

        tracing::info!("Extension downloaded to: {:?}", file_path);

        match runtime
            .load_with_expected_id(&file_path, Some(&req.id))
            .await
        {
            Ok(loaded_meta) if loaded_meta.id != req.id => {
                let _ = runtime.unload(&loaded_meta.id).await;
                let _ = std::fs::remove_file(&file_path);
                let restore_path = if let Some(bak) = backup_path {
                    std::fs::rename(&bak, &file_path)
                        .ok()
                        .map(|()| file_path.clone())
                } else {
                    prev_path.clone().filter(|p| p.exists())
                };
                if let Some(ref p) = restore_path
                    && runtime.load(p).await.is_ok()
                    && let Ok(Some(record)) = state.extensions.store.load(&req.id)
                    && let Some(cfg) = record.user_config()
                {
                    let _ = runtime.send_config_update(&req.id, &cfg).await;
                }
                state.refresh_extension_tools().await;
                Err(ErrorResponse::bad_request(format!(
                    "Downloaded binary id '{}' does not match requested extension id '{}'",
                    loaded_meta.id, req.id
                )))
            }
            Ok(_) => {
                if let Some(bak) = backup_path {
                    let _ = std::fs::remove_file(&bak);
                }
                let record = ExtensionRecord::new(
                    metadata.id.clone(),
                    metadata.name.clone(),
                    file_path.to_string_lossy().to_string(),
                    "native".to_string(),
                    metadata.version.clone(),
                )
                .with_description(Some(metadata.description.clone()))
                .with_author(Some(metadata.author.clone()))
                .with_auto_start(true);
                super::packages::upsert_installed_extension_record(&state, record).await;

                tracing::info!("Extension {} installed successfully", req.id);

                // Rebuild tool registry so the new extension's tools are visible to the LLM
                state.refresh_extension_tools().await;

                ok(MarketplaceInstallResponse {
                    extension_id: req.id,
                    downloaded: true,
                    installed: true,
                    path: Some(file_path.to_string_lossy().to_string()),
                })
            }
            Err(e) => {
                let _ = std::fs::remove_file(&file_path);
                let restore_path = if let Some(bak) = backup_path {
                    std::fs::rename(&bak, &file_path)
                        .ok()
                        .map(|()| file_path.clone())
                } else {
                    prev_path.clone().filter(|p| p.exists())
                };
                let mut restored = false;
                if let Some(ref p) = restore_path
                    && runtime.load(p).await.is_ok()
                {
                    restored = true;
                    if let Ok(Some(record)) = state.extensions.store.load(&req.id)
                        && let Some(cfg) = record.user_config()
                    {
                        let _ = runtime.send_config_update(&req.id, &cfg).await;
                    }
                }
                let msg = format!("Failed to load extension '{}': {}", req.id, e);
                // Never poison a healthy restored v1 extension with health_status="error".
                if !restored {
                    let _ = state.extensions.store.update_error_status(&req.id, &msg);
                }
                state.refresh_extension_tools().await;
                Err(ErrorResponse::internal(msg))
            }
        }
    }
}

/// GET /api/extensions/market/updates
///
/// Check for updates for installed extensions
#[utoipa::path(
    get,
    path = "/api/extensions/market/updates",
    tag = "extensions",
    responses(
        (status = 200, description = "Available updates for installed extensions"),
    )
)]
pub async fn check_marketplace_updates_handler(
    State(state): State<ServerState>,
) -> HandlerResult<serde_json::Value> {
    let installed = state.extensions.runtime.list().await;

    let mut updates = Vec::new();

    // For each installed extension, check if there's a newer version in marketplace
    for ext_info in installed {
        let ext_id = ext_info.metadata.id.clone();

        // Fetch metadata from marketplace
        let metadata_url = format!(
            "{}/{}/extensions/{}/metadata.json",
            extension_market_base_url().as_str(),
            MARKET_BRANCH,
            ext_id
        );

        if let Ok(response) =
            validated_get(&metadata_url, std::time::Duration::from_secs(5), &[]).await
            && response.status().is_success()
            && let Ok(metadata) = response.json::<MarketplaceExtensionMetadata>().await
        {
            // Semver comparison, and only upgrades count. The old
            // string `!=` flagged downgrades and build-suffix
            // mismatches as "updates" — combined with extensions
            // that hardcoded their version, some entries showed a
            // permanent false "update available".
            let newer = matches!(
                (
                    metadata.version.parse::<semver::Version>(),
                    ext_info.metadata.version.parse::<semver::Version>(),
                ),
                (Ok(new), Ok(cur)) if new > cur
            );
            if newer {
                updates.push(serde_json::json!({
                    "id": ext_id,
                    "name": ext_info.metadata.name,
                    "current_version": ext_info.metadata.version.to_string(),
                    "latest_version": metadata.version,
                    "categories": metadata.categories,
                }));
            }
        }
    }

    ok(json!({
        "updates_available": updates,
        "count": updates.len(),
    }))
}

// ============================================================================
// Extension Configuration API (V2)
// ============================================================================

#[cfg(test)]
mod select_build_key_tests {
    use super::{normalize_market_url, public_readme_base_url, select_build_key};
    use neomind_core::extension::accel::Variant;
    use std::collections::HashSet;

    fn keys(v: &[&'static str]) -> HashSet<&'static str> {
        v.iter().copied().collect()
    }

    #[test]
    fn jetson_picks_jetson_build_when_present() {
        let avail = keys(&["linux-aarch64-jetson", "linux-aarch64"]);
        assert_eq!(
            select_build_key(&avail, "linux-aarch64", &Variant::Jetson),
            Some("linux-aarch64-jetson".to_string())
        );
    }

    #[test]
    fn jetson_falls_back_to_plain_when_no_jetson_build() {
        let avail = keys(&["linux-aarch64"]);
        assert_eq!(
            select_build_key(&avail, "linux-aarch64", &Variant::Jetson),
            Some("linux-aarch64".to_string())
        );
    }

    #[test]
    fn cpu_picks_plain_build() {
        let avail = keys(&["linux-aarch64"]);
        assert_eq!(
            select_build_key(&avail, "linux-aarch64", &Variant::Cpu),
            Some("linux-aarch64".to_string())
        );
    }

    #[test]
    fn native_preferred_over_wasm_when_both_present() {
        let avail = keys(&["linux-aarch64", "wasm"]);
        assert_eq!(
            select_build_key(&avail, "linux-aarch64", &Variant::Jetson),
            Some("linux-aarch64".to_string())
        );
    }

    #[test]
    fn pure_wasm_extension_has_no_compatible_build() {
        // WASM support was removed (2026-10): a marketplace entry that only
        // ships wasm builds must refuse to install rather than fall through.
        let avail = keys(&["wasm"]);
        assert_eq!(
            select_build_key(&avail, "linux-aarch64", &Variant::Cpu),
            None
        );
    }

    #[test]
    fn no_match_returns_none() {
        let avail = keys(&["windows-x86_64"]);
        assert_eq!(
            select_build_key(&avail, "linux-aarch64", &Variant::Jetson),
            None
        );
    }

    #[test]
    fn rknn3_picks_rknn3_build_and_falls_back_to_cpu_not_rknn() {
        let both = keys(&["linux-aarch64-rknn3", "linux-aarch64-rknn", "linux-aarch64"]);
        assert_eq!(
            select_build_key(&both, "linux-aarch64", &Variant::Rknn3),
            Some("linux-aarch64-rknn3".to_string())
        );
        let no_rknn3 = keys(&["linux-aarch64-rknn", "linux-aarch64"]);
        assert_eq!(
            select_build_key(&no_rknn3, "linux-aarch64", &Variant::Rknn3),
            Some("linux-aarch64".to_string())
        );
    }

    #[test]
    fn rknn_picks_rknn_build_when_present() {
        let avail = keys(&["linux-aarch64-rknn", "linux-aarch64"]);
        assert_eq!(
            select_build_key(&avail, "linux-aarch64", &Variant::Rknn),
            Some("linux-aarch64-rknn".to_string())
        );
    }

    #[test]
    fn custom_variant_picks_custom_build_and_falls_back_to_cpu() {
        let variant = Variant::Custom("ascend".to_string());
        let both = keys(&["linux-aarch64-ascend", "linux-aarch64"]);
        assert_eq!(
            select_build_key(&both, "linux-aarch64", &variant),
            Some("linux-aarch64-ascend".to_string())
        );
        let cpu_only = keys(&["linux-aarch64"]);
        assert_eq!(
            select_build_key(&cpu_only, "linux-aarch64", &variant),
            Some("linux-aarch64".to_string())
        );
    }

    #[test]
    fn public_readme_base_url_allows_public_and_redacts_keyed_routes() {
        assert_eq!(
            public_readme_base_url("https://extensions.example.com/public/", "vision-hub")
                .as_deref(),
            Some("https://extensions.example.com/public/main/extensions/vision-hub/")
        );
        assert_eq!(
            public_readme_base_url("https://registry.example.com/r/secret-key", "vision-hub"),
            None
        );
        assert_eq!(
            public_readme_base_url(
                "https://user:pass@registry.example.com/public",
                "vision-hub"
            ),
            None
        );
    }

    #[test]
    fn normalize_market_url_strips_trailing_slash_and_main_branch() {
        assert_eq!(
            normalize_market_url("https://registry.example.com/r/key-123/main/").as_deref(),
            Some("https://registry.example.com/r/key-123")
        );
        assert_eq!(
            normalize_market_url("http://203.0.113.10:8300/public/").as_deref(),
            Some("http://203.0.113.10:8300/public")
        );
        assert_eq!(
            normalize_market_url("https://registry.example.com/public/main").as_deref(),
            Some("https://registry.example.com/public")
        );
        assert_eq!(
            normalize_market_url("https://registry.example.com/public/main/extensions/index.json")
                .as_deref(),
            Some("https://registry.example.com/public")
        );
        assert_eq!(
            normalize_market_url(
                "https://ghfast.top/https://raw.githubusercontent.com/camthink-ai/NeoMind-Extensions"
            )
            .as_deref(),
            Some(
                "https://ghfast.top/https://raw.githubusercontent.com/camthink-ai/NeoMind-Extensions"
            )
        );
        assert_eq!(normalize_market_url("ftp://example.com/public"), None);
        assert_eq!(normalize_market_url("https://not a url"), None);
        assert_eq!(normalize_market_url("https:///only-path"), None);
        assert_eq!(
            normalize_market_url("https://registry.example.com/public?foo=bar"),
            None
        );
        assert_eq!(
            normalize_market_url("https://registry.example.com/public#section"),
            None
        );
        assert_eq!(
            normalize_market_url("https://user:pass@registry.example.com/public"),
            None
        );
    }

    #[test]
    fn redact_market_url_masks_keyed_routes_and_userinfo() {
        assert_eq!(
            super::redact_market_url(
                "https://registry.example.com/r/secret-key/main/extensions/index.json"
            ),
            "https://registry.example.com/r/***/main/extensions/index.json"
        );
        assert_eq!(
            super::redact_market_url("https://user:pass@registry.example.com/public"),
            "https://registry.example.com/public"
        );
        assert_eq!(
            super::redact_market_url("https://registry.example.com/public"),
            "https://registry.example.com/public"
        );
        assert_eq!(
            super::redact_market_url(
                "https://ghfast.top/https://raw.githubusercontent.com/camthink-ai/NeoMind-Extensions"
            ),
            "https://ghfast.top/https://raw.githubusercontent.com/camthink-ai/NeoMind-Extensions"
        );
    }

    #[test]
    fn detect_platform_returns_canonical_hyphen_string() {
        let plat = super::detect_platform();
        assert!(!plat.is_empty());
        assert_ne!(plat, "unknown");
        assert!(plat.contains('-'), "expected <os>-<arch>, got {plat}");
    }
}

#[cfg(test)]
mod market_probe_tests {
    use super::probe_market_source_inner;
    use axum::{Router, http::StatusCode, response::IntoResponse, routing::get};
    use serde_json::json;

    async fn start_mock_registry() -> String {
        let app = Router::new()
            .route(
                "/valid/main/extensions/index.json",
                get(|| async {
                    (
                        StatusCode::OK,
                        axum::Json(json!({
                            "version": "1",
                            "extensions": [{
                                "id": "demo-ext",
                                "name": "Demo Extension",
                                "description": "Demo",
                                "version": "1.0.0"
                            }]
                        })),
                    )
                }),
            )
            .route(
                "/empty/main/extensions/index.json",
                get(|| async {
                    (
                        StatusCode::OK,
                        axum::Json(json!({
                            "version": "1",
                            "extensions": []
                        })),
                    )
                }),
            )
            .route(
                "/html/main/extensions/index.json",
                get(|| async {
                    (
                        StatusCode::OK,
                        [("content-type", "text/html")],
                        "<!DOCTYPE html><html><body>Admin Console</body></html>",
                    )
                }),
            )
            .route(
                "/badjson/main/extensions/index.json",
                get(|| async { (StatusCode::OK, axum::Json(json!({ "hello": "world" }))) }),
            )
            .route(
                "/unauth/main/extensions/index.json",
                get(|| async {
                    (
                        StatusCode::UNAUTHORIZED,
                        axum::Json(json!({
                            "error": "invalid_key",
                            "message": "Invalid access key"
                        })),
                    )
                }),
            )
            .route(
                "/expired/main/extensions/index.json",
                get(|| async {
                    (
                        StatusCode::FORBIDDEN,
                        axum::Json(json!({
                            "error": "key_expired",
                            "message": "Access key has expired"
                        })),
                    )
                }),
            )
            .route(
                "/missing/main/extensions/index.json",
                get(|| async { (StatusCode::NOT_FOUND, "not found").into_response() }),
            );

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind mock registry");
        let addr = listener.local_addr().expect("local addr");
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        format!("http://{}", addr)
    }

    #[tokio::test]
    async fn probe_validates_index_contract_and_error_states() {
        let base = start_mock_registry().await;

        let ok_res = probe_market_source_inner(&format!("{base}/valid"), true).await;
        assert!(ok_res.ok, "expected valid ok: {ok_res:?}");
        assert_eq!(ok_res.extension_count, Some(1));
        assert_eq!(ok_res.status_code, Some(200));

        let empty_res = probe_market_source_inner(&format!("{base}/empty"), true).await;
        assert!(empty_res.ok, "expected empty ok: {empty_res:?}");
        assert_eq!(empty_res.extension_count, Some(0));

        let html_res = probe_market_source_inner(&format!("{base}/html"), true).await;
        assert!(!html_res.ok);
        assert_eq!(html_res.error_code.as_deref(), Some("invalid_index"));
        assert!(
            html_res.message.to_ascii_lowercase().contains("html"),
            "expected HTML hint, got: {}",
            html_res.message
        );

        let bad_json_res = probe_market_source_inner(&format!("{base}/badjson"), true).await;
        assert!(!bad_json_res.ok);
        assert_eq!(bad_json_res.error_code.as_deref(), Some("invalid_index"));

        let unauth_res = probe_market_source_inner(&format!("{base}/unauth"), true).await;
        assert!(!unauth_res.ok);
        assert_eq!(unauth_res.error_code.as_deref(), Some("unauthorized"));
        assert!(unauth_res.message.contains("Invalid access key"));

        let expired_res = probe_market_source_inner(&format!("{base}/expired"), true).await;
        assert!(!expired_res.ok);
        assert_eq!(expired_res.error_code.as_deref(), Some("forbidden"));
        assert!(expired_res.message.contains("Access key has expired"));

        let missing_res = probe_market_source_inner(&format!("{base}/missing"), true).await;
        assert!(!missing_res.ok);
        assert_eq!(missing_res.error_code.as_deref(), Some("not_found"));
    }

    #[tokio::test]
    async fn probe_blocks_ssrf_and_invalid_schemes() {
        let ssrf_res = probe_market_source_inner("http://127.0.0.1:1/public", false).await;
        assert!(!ssrf_res.ok);
        assert_eq!(ssrf_res.error_code.as_deref(), Some("ssrf_blocked"));

        let bad_scheme_res = probe_market_source_inner("ftp://example.com", false).await;
        assert!(!bad_scheme_res.ok);
        assert_eq!(bad_scheme_res.error_code.as_deref(), Some("invalid_url"));
    }
}

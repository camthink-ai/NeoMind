//! Host Chrome/Edge headless Dashboard Snapshot renderer.
//!
//! Captures the real Web dashboard (`/share/:token?snapshot=1...`) via the Chrome DevTools
//! Protocol (CDP) using a browser already installed on the host (Google Chrome, Microsoft Edge,
//! Chromium, or Brave — configured automatically or via `NEOMIND_CHROME_PATH`).
//!
//! Zero browser binaries are bundled (0 binary bloat) and no fallback SVG/fake renderer is used:
//! if no compatible host browser is installed, the endpoint returns `503 Service Unavailable`.

use axum::{
    body::Body,
    extract::{Path, Query, State},
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Response},
};
use base64::Engine;
use futures::{SinkExt, StreamExt};
use image::{
    DynamicImage, ImageEncoder, RgbImage, RgbaImage,
    codecs::{
        jpeg::JpegEncoder,
        png::{CompressionType, FilterType as PngFilterType, PngEncoder},
    },
    imageops::{self, FilterType},
};
use neomind_storage::dashboards::{Dashboard, SharePermissions, ShareToken};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::{
    collections::HashMap,
    net::{Ipv4Addr, Ipv6Addr},
    path::{Path as FsPath, PathBuf},
    process::Stdio,
    sync::{
        Arc, LazyLock, Mutex, OnceLock,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};
use tokio::sync::Semaphore;
use tokio_tungstenite::tungstenite::{Message as WsMessage, protocol::WebSocketConfig};

use crate::{
    handlers::{
        ServerState,
        dashboards::{resolve_dashboard, validate_share_token},
    },
    models::error::ErrorResponse,
    rate_limit::{RateLimitConfig, RateLimitExceeded, RateLimiter},
};

const SNAPSHOT_CACHE_TTL: Duration = Duration::from_secs(15);
const SNAPSHOT_CACHE_MAX_ENTRIES: usize = 64;
const SNAPSHOT_MAX_CONCURRENT_RENDERS: usize = 4;
/// The render token is minted in-process, never returned to a caller, and only has to
/// outlive one render — which can now include waiting for a render slot.
const EPHEMERAL_TOKEN_TTL: Duration = Duration::from_secs(90);
const CDP_CAPTURE_TIMEOUT: Duration = Duration::from_secs(25);
/// Cold headless Chrome under a busy `cargo test` runner can take longer than a
/// quiet desktop; keep this above the worst observed GitHub Actions start.
const DEVTOOLS_PORT_TIMEOUT: Duration = Duration::from_secs(15);
const SPA_READY_TIMEOUT: Duration = Duration::from_secs(15);
const DATA_READY_TIMEOUT: Duration = Duration::from_secs(5);
/// How long a request may wait for one of the `SNAPSHOT_MAX_CONCURRENT_RENDERS` slots
/// before it is told to retry. Bounded so a burst cannot queue requests without limit.
const SNAPSHOT_QUEUE_WAIT: Duration = Duration::from_secs(20);

const EK410_W: usize = 1600;
const EK410_H: usize = 1200;
const EK410_NATIVE_W: usize = 1200;
const EK410_NATIVE_H: usize = 1600;
const EK410_CS_PX: usize = 600;
const EK410_LINE_BYTES: usize = 300;
const EK410_FRAME_BYTES: usize = 960_000;

fn deserialize_flexible_opt_bool<'de, D>(deserializer: D) -> Result<Option<bool>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let raw = Option::<String>::deserialize(deserializer)?;
    match raw
        .as_deref()
        .map(|s| s.trim().to_ascii_lowercase())
        .as_deref()
    {
        None | Some("") => Ok(None),
        Some("true") | Some("1") | Some("yes") | Some("on") => Ok(Some(true)),
        Some("false") | Some("0") | Some("no") | Some("off") => Ok(Some(false)),
        Some(other) => Err(serde::de::Error::custom(format!(
            "invalid boolean query value '{}': expected true/false or 1/0",
            other
        ))),
    }
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct SnapshotQuery {
    /// Target width in pixels (default 1920, clamped 200..=3840)
    pub w: Option<u32>,
    /// Target height in pixels (240..=3840; omit for 16:9 landscape height in clip mode or full height in full mode)
    pub h: Option<u32>,
    /// Layout fit mode: "clip" (default, landscape top viewport), "fit" (scale whole board), "full" (tall image), "auto" (alias for clip)
    pub fit: Option<String>,
    /// Output format: "png" (default), "jpg" / "jpeg", or "ek410-frame" (aliases: "ek410", "ek410-raw"; 960,000-byte native 1600x1200 Spectra 6 4bpp frame)
    pub format: Option<String>,
    /// JPEG quality 30..=100 (default 85)
    pub quality: Option<u8>,
    /// Optional max output size in KB (50..=4096, e.g. 700 for embedded/E-ink screens)
    pub max_kb: Option<u32>,
    /// Theme: "light" (default) or "dark"
    pub theme: Option<String>,
    /// Output rotation degrees: 0 (default), 90, 180, 270
    pub rotate: Option<u16>,
    /// Show top dashboard title bar (default false)
    #[serde(default, deserialize_with = "deserialize_flexible_opt_bool")]
    pub header: Option<bool>,
    /// UI language override: "en" or "zh" (falls back to Accept-Language when omitted)
    pub lang: Option<String>,
    /// Bypass 15s server cache (default false)
    #[serde(default, deserialize_with = "deserialize_flexible_opt_bool")]
    pub nocache: Option<bool>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SnapshotFormat {
    Png,
    Jpeg,
    Ek410,
}

impl SnapshotFormat {
    fn from_param(s: Option<&str>) -> Self {
        match s.map(|v| v.trim().to_ascii_lowercase()).as_deref() {
            Some("jpg") | Some("jpeg") => Self::Jpeg,
            Some("ek410-frame") | Some("ek410_frame") | Some("ek410") | Some("ek410-raw")
            | Some("ek410_raw") | Some("raw4bpp") => Self::Ek410,
            _ => Self::Png,
        }
    }

    fn content_type(self) -> &'static str {
        match self {
            Self::Png => "image/png",
            Self::Jpeg => "image/jpeg",
            // Uses `image/*` prefix so tower-http's default compression predicate leaves
            // the exact 960,000-byte Content-Length intact for EK410 hardware fetches.
            Self::Ek410 => "image/x-ek410-raw",
        }
    }

    fn as_str(self) -> &'static str {
        match self {
            Self::Png => "png",
            Self::Jpeg => "jpg",
            Self::Ek410 => "ek410-frame",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SnapshotTheme {
    Light,
    Dark,
}

impl SnapshotTheme {
    fn from_param(s: Option<&str>) -> Self {
        match s.map(|v| v.trim().to_ascii_lowercase()).as_deref() {
            Some("dark") => Self::Dark,
            _ => Self::Light,
        }
    }

    fn as_str(self) -> &'static str {
        match self {
            Self::Light => "light",
            Self::Dark => "dark",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SnapshotFit {
    Full,
    Fit,
    Clip,
}

impl SnapshotFit {
    fn from_param(s: Option<&str>) -> Self {
        match s.map(|v| v.trim().to_ascii_lowercase()).as_deref() {
            Some("full") => Self::Full,
            Some("fit") | Some("contain") => Self::Fit,
            Some("clip") | Some("crop") | Some("auto") | None | Some("") => Self::Clip,
            _ => Self::Clip,
        }
    }

    fn as_str(self) -> &'static str {
        match self {
            Self::Full => "full",
            Self::Fit => "fit",
            Self::Clip => "clip",
        }
    }
}

#[derive(Debug, Clone)]
pub struct ResolvedSnapshotOptions {
    pub width: u32,
    pub target_height: Option<u32>,
    pub fit: SnapshotFit,
    pub format: SnapshotFormat,
    pub quality: u8,
    pub max_kb: Option<u32>,
    pub theme: SnapshotTheme,
    pub rotate: u16,
    pub show_header: bool,
    pub lang: Option<&'static str>,
}

fn normalize_snapshot_lang(raw: Option<&str>) -> Option<&'static str> {
    let lower = raw?.trim().to_ascii_lowercase();
    if lower.starts_with("zh") {
        Some("zh")
    } else if lower.starts_with("en") {
        Some("en")
    } else {
        None
    }
}

fn lang_from_accept_language(headers: &HeaderMap) -> Option<&'static str> {
    let raw = headers.get(header::ACCEPT_LANGUAGE)?.to_str().ok()?;
    for part in raw.split(',') {
        let mut segments = part.split(';');
        let tag = segments.next().unwrap_or("");
        let zero_quality = segments.any(|param| {
            let trimmed = param.trim();
            trimmed
                .strip_prefix("q=")
                .or_else(|| trimmed.strip_prefix("Q="))
                .and_then(|q| q.trim().parse::<f32>().ok())
                .is_some_and(|q| q <= 0.0)
        });
        if zero_quality {
            continue;
        }
        if let Some(lang) = normalize_snapshot_lang(Some(tag)) {
            return Some(lang);
        }
    }
    None
}

#[derive(Clone)]
struct CachedSnapshot {
    bytes: Arc<Vec<u8>>,
    content_type: &'static str,
    width: u32,
    height: u32,
    etag: String,
    expires_at: Instant,
}

fn snapshot_cache() -> &'static Mutex<HashMap<String, CachedSnapshot>> {
    static CACHE: OnceLock<Mutex<HashMap<String, CachedSnapshot>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn render_semaphore() -> &'static Semaphore {
    static SEM: OnceLock<Semaphore> = OnceLock::new();
    SEM.get_or_init(|| Semaphore::new(SNAPSHOT_MAX_CONCURRENT_RENDERS))
}

fn snapshot_render_limiter(max_per_minute: u32) -> RateLimiter {
    RateLimiter::with_config(RateLimitConfig {
        max_requests: max_per_minute,
        per_duration: Duration::from_secs(60),
        warn_interval: Duration::from_secs(5),
    })
}

/// Per-key budget for renders that actually launch a browser (cache hits are free).
/// Deliberately separate from the API-wide limiter: that one is sized for cheap JSON
/// requests (thousands per minute), while every render here spawns headless Chrome.
/// Public share links are keyed by token, the authenticated route by dashboard id.
static SNAPSHOT_RENDER_LIMITER_PUBLIC: LazyLock<RateLimiter> =
    LazyLock::new(|| snapshot_render_limiter(30));
static SNAPSHOT_RENDER_LIMITER_AUTHENTICATED: LazyLock<RateLimiter> =
    LazyLock::new(|| snapshot_render_limiter(60));
static SNAPSHOT_RENDER_COUNTER: AtomicU64 = AtomicU64::new(0);

fn snapshot_render_limit_exceeded(
    limiter: &RateLimiter,
    key: &str,
) -> Result<(), RateLimitExceeded> {
    // Periodic cleanup every 1024 checks to bound memory under key churn.
    if SNAPSHOT_RENDER_COUNTER
        .fetch_add(1, Ordering::Relaxed)
        .is_multiple_of(1024)
    {
        limiter.cleanup_old_entries();
    }
    limiter.check_rate_limit(key)
}

/// Serve a cached snapshot (honouring `If-None-Match`) when one is still fresh.
fn cached_snapshot_response(cache_key: &str, req_headers: &HeaderMap) -> Option<Response> {
    let now = Instant::now();
    let hit = {
        let mut guard = snapshot_cache().lock().unwrap_or_else(|e| e.into_inner());
        guard.retain(|_, v| v.expires_at > now);
        guard.get(cache_key).cloned()
    };
    let cached = hit?;
    if etag_matches(req_headers, &cached.etag) {
        return Some(build_not_modified_response(&cached.etag));
    }
    Some(build_image_response(
        cached.bytes.as_ref().clone(),
        cached.content_type,
        cached.width,
        cached.height,
        &cached.etag,
    ))
}

/// All render slots were taken for the whole `SNAPSHOT_QUEUE_WAIT`.
fn build_busy_response() -> Response {
    Response::builder()
        .status(StatusCode::SERVICE_UNAVAILABLE)
        .header(header::CONTENT_TYPE, "application/json")
        .header(header::RETRY_AFTER, "2")
        .header(header::CACHE_CONTROL, "no-store")
        .body(Body::from(
            r#"{"success":false,"error":{"code":"SNAPSHOT_BUSY","message":"All snapshot renderers are busy — retry shortly","request_id":null}}"#,
        ))
        .unwrap_or_else(|_| StatusCode::SERVICE_UNAVAILABLE.into_response())
}

fn ephemeral_tokens() -> &'static Mutex<HashMap<String, (ShareToken, Instant)>> {
    static TOKENS: OnceLock<Mutex<HashMap<String, (ShareToken, Instant)>>> = OnceLock::new();
    TOKENS.get_or_init(|| Mutex::new(HashMap::new()))
}

struct EphemeralTokenGuard {
    token: String,
}

impl Drop for EphemeralTokenGuard {
    fn drop(&mut self) {
        let mut guard = ephemeral_tokens().lock().unwrap_or_else(|e| e.into_inner());
        guard.remove(&self.token);
    }
}

fn mint_ephemeral_snapshot_token(dashboard_id: &str) -> EphemeralTokenGuard {
    let token = format!("_snap_{}", uuid::Uuid::new_v4().simple());
    let now_ts = chrono::Utc::now().timestamp();
    let share = ShareToken {
        token: token.clone(),
        dashboard_id: dashboard_id.to_string(),
        permissions: SharePermissions {
            allow_interactive: false,
        },
        created_at: now_ts,
        expires_at: Some(now_ts + EPHEMERAL_TOKEN_TTL.as_secs() as i64),
        created_by: Some("_snapshot".to_string()),
    };
    let now = Instant::now();
    {
        let mut guard = ephemeral_tokens().lock().unwrap_or_else(|e| e.into_inner());
        guard.retain(|_, (_, exp)| *exp > now);
        guard.insert(token.clone(), (share, now + EPHEMERAL_TOKEN_TTL));
    }
    EphemeralTokenGuard { token }
}

/// Look up a short-lived internal render token minted by `GET /api/dashboards/{id}/snapshot`.
pub(crate) fn lookup_ephemeral_snapshot_token(token: &str) -> Option<ShareToken> {
    let now = Instant::now();
    let mut guard = ephemeral_tokens().lock().unwrap_or_else(|e| e.into_inner());
    guard.retain(|_, (_, exp)| *exp > now);
    guard.get(token).map(|(share, _)| share.clone())
}

/// Capture a public shared dashboard snapshot via host-installed Chrome/Edge/Chromium.
#[utoipa::path(
    get,
    path = "/api/share/{token}/snapshot",
    tag = "shares",
    params(
        ("token" = String, Path, description = "Share token"),
        ("w" = Option<u32>, Query, description = "Width in pixels (200..=3840, default 1920)"),
        ("h" = Option<u32>, Query, description = "Height in pixels (240..=3840; omit for 16:9 landscape height in clip mode or full height in full mode)"),
        ("fit" = Option<String>, Query, description = "Layout fit: clip (default, landscape top viewport), fit (scale whole board), full (tall image), auto (alias for clip)"),
        ("format" = Option<String>, Query, description = "Image format: png (default), jpg, or ek410-frame (aliases: ek410, ek410-raw; 960,000-byte native 1600x1200 Spectra 6 4bpp frame for EK410 display_url/wakeUrl)"),
        ("quality" = Option<u8>, Query, description = "JPEG quality 30..=100 (default 85)"),
        ("max_kb" = Option<u32>, Query, description = "Optional maximum output file size in KB (50..=4096, e.g. 700 for embedded displays)"),
        ("theme" = Option<String>, Query, description = "Theme: light (default) or dark"),
        ("rotate" = Option<u16>, Query, description = "Clockwise rotation degrees: 0, 90, 180, 270"),
        ("header" = Option<bool>, Query, description = "Show top title bar (default false)"),
        ("lang" = Option<String>, Query, description = "UI language override: en or zh (falls back to Accept-Language)"),
        ("nocache" = Option<bool>, Query, description = "Bypass 15s cache")
    ),
    responses(
        (status = 200, description = "Captured dashboard PNG/JPEG image"),
        (status = 304, description = "Not Modified (matching ETag)"),
        (status = 404, description = "Share link or dashboard not found"),
        (status = 410, description = "Share link expired"),
        (status = 429, description = "Render rate limit for this share link exceeded (cache hits are not counted)"),
        (status = 503, description = "Headless Chrome/Edge/Chromium not installed on host, or all renderers busy"),
    )
)]
pub async fn get_shared_dashboard_snapshot_handler(
    State(state): State<ServerState>,
    Path(token): Path<String>,
    Query(query): Query<SnapshotQuery>,
    req_headers: HeaderMap,
) -> Response {
    if token.starts_with("_snap_") {
        return ErrorResponse::not_found("Share link not found").into_response();
    }

    let share = match validate_share_token(&state, &token) {
        Ok(s) => s,
        Err(e) => return e.into_response(),
    };

    if let Some(exp) = share.expires_at
        && chrono::Utc::now().timestamp() > exp
    {
        return ErrorResponse::new("GONE", "This share link has expired", StatusCode::GONE)
            .into_response();
    }

    let dashboard = match state.dashboard_store.load(&share.dashboard_id) {
        Ok(Some(d)) => d,
        Ok(None) => {
            return ErrorResponse::not_found("Dashboard no longer exists").into_response();
        }
        Err(e) => {
            return ErrorResponse::internal(format!("Failed to load dashboard: {}", e))
                .into_response();
        }
    };

    render_and_serve_dashboard_snapshot(
        &dashboard,
        &share.token,
        &query,
        &req_headers,
        &SNAPSHOT_RENDER_LIMITER_PUBLIC,
        &format!("share:{}", share.token),
    )
    .await
}

/// Capture a live dashboard snapshot via host-installed Chrome/Edge/Chromium (authenticated — JWT or API key).
#[utoipa::path(
    get,
    path = "/api/dashboards/{id}/snapshot",
    tag = "dashboards",
    params(
        ("id" = String, Path, description = "Dashboard ID or name"),
        ("w" = Option<u32>, Query, description = "Width in pixels (200..=3840, default 1920)"),
        ("h" = Option<u32>, Query, description = "Height in pixels (240..=3840; omit for 16:9 landscape height in clip mode or full height in full mode)"),
        ("fit" = Option<String>, Query, description = "Layout fit: clip (default, landscape top viewport), fit (scale whole board), full (tall image), auto (alias for clip)"),
        ("format" = Option<String>, Query, description = "Image format: png (default), jpg, or ek410-frame (aliases: ek410, ek410-raw; 960,000-byte native 1600x1200 Spectra 6 4bpp frame for EK410 display_url/wakeUrl)"),
        ("quality" = Option<u8>, Query, description = "JPEG quality 30..=100 (default 85)"),
        ("max_kb" = Option<u32>, Query, description = "Optional maximum output file size in KB (50..=4096, e.g. 700 for embedded displays)"),
        ("theme" = Option<String>, Query, description = "Theme: light (default) or dark"),
        ("rotate" = Option<u16>, Query, description = "Clockwise rotation degrees: 0, 90, 180, 270"),
        ("header" = Option<bool>, Query, description = "Show top title bar (default false)"),
        ("lang" = Option<String>, Query, description = "UI language override: en or zh (falls back to Accept-Language)"),
        ("nocache" = Option<bool>, Query, description = "Bypass 15s cache")
    ),
    responses(
        (status = 200, description = "Captured dashboard PNG/JPEG image"),
        (status = 304, description = "Not Modified (matching ETag)"),
        (status = 404, description = "Dashboard not found"),
        (status = 429, description = "Render rate limit for this dashboard exceeded (cache hits are not counted)"),
        (status = 503, description = "Headless Chrome/Edge/Chromium not installed on host, or all renderers busy"),
    )
)]
pub async fn get_dashboard_snapshot_handler(
    State(state): State<ServerState>,
    Path(id): Path<String>,
    Query(query): Query<SnapshotQuery>,
    req_headers: HeaderMap,
) -> Response {
    let dashboard = match resolve_dashboard(&state, &id) {
        Ok(d) => d,
        Err(e) => return e.into_response(),
    };

    let guard = mint_ephemeral_snapshot_token(&dashboard.id);
    render_and_serve_dashboard_snapshot(
        &dashboard,
        &guard.token,
        &query,
        &req_headers,
        &SNAPSHOT_RENDER_LIMITER_AUTHENTICATED,
        &format!("dash:{}", dashboard.id),
    )
    .await
}

/// `limiter`/`limit_key` bound how many *actual* renders this caller may start per
/// minute; cache hits and requests answered from the cache never count.
async fn render_and_serve_dashboard_snapshot(
    dashboard: &Dashboard,
    render_token: &str,
    query: &SnapshotQuery,
    req_headers: &HeaderMap,
    limiter: &RateLimiter,
    limit_key: &str,
) -> Response {
    let mut opts = resolve_snapshot_options(query);
    let effective_lang = opts.lang.or_else(|| lang_from_accept_language(req_headers));
    opts.lang = effective_lang;
    let cache_key = format!(
        "{}:{}:{}:{:?}:{}:{}:{}:{:?}:{}:{}:{}:{}",
        dashboard.id,
        dashboard.updated_at,
        opts.width,
        opts.target_height,
        opts.fit.as_str(),
        opts.format.as_str(),
        opts.quality,
        opts.max_kb,
        opts.theme.as_str(),
        opts.rotate,
        opts.show_header,
        effective_lang.unwrap_or("auto"),
    );

    let bypass_cache = query.nocache.unwrap_or(false);
    if !bypass_cache && let Some(cached) = cached_snapshot_response(&cache_key, req_headers) {
        return cached;
    }

    let Some(browser_path) = find_headless_browser() else {
        return ErrorResponse::new(
            "HEADLESS_BROWSER_UNAVAILABLE",
            "Dashboard snapshot requires Google Chrome, Microsoft Edge, or Chromium installed on the host (or set NEOMIND_CHROME_PATH). No compatible browser was found. Report this host requirement to the user; do not attempt to install browser packages or hand-draw a substitute image.",
            StatusCode::SERVICE_UNAVAILABLE,
        )
        .into_response();
    };

    // Bounded wait for a render slot: an unbounded queue let a burst of uncached
    // requests pile up behind the four concurrent browsers without limit.
    let _permit =
        match tokio::time::timeout(SNAPSHOT_QUEUE_WAIT, render_semaphore().acquire()).await {
            Ok(Ok(p)) => p,
            Ok(Err(_)) => {
                return ErrorResponse::internal("Snapshot renderer unavailable").into_response();
            }
            Err(_elapsed) => return build_busy_response(),
        };

    // A request that waited for a slot may have been overtaken by an identical render
    // (same cache key, e.g. every viewer of a popular image at cache expiry): serve
    // that result instead of launching another browser for it.
    if !bypass_cache && let Some(cached) = cached_snapshot_response(&cache_key, req_headers) {
        return cached;
    }

    if let Err(e) = snapshot_render_limit_exceeded(limiter, limit_key) {
        if e.should_log() {
            tracing::warn!(
                category = "rate_limit",
                key = %limit_key,
                wait_seconds = e.wait_seconds,
                "Dashboard snapshot render rate limit exceeded"
            );
        }
        return e.into_response();
    }

    let base_url = resolve_snapshot_base_url(req_headers).await;
    let mut target_url = format!(
        "{}/share/{}?snapshot=1&theme={}&header={}",
        base_url,
        render_token,
        opts.theme.as_str(),
        if opts.show_header { "1" } else { "0" },
    );
    if let Some(lang) = effective_lang {
        target_url.push_str("&lang=");
        target_url.push_str(lang);
    }

    let raw_png = match capture_page_png_via_cdp(&browser_path, &target_url, &opts, true).await {
        Ok(png) => png,
        Err(e) => {
            tracing::warn!(error = %e, "Dashboard CDP snapshot capture failed");
            if is_browser_launch_unavailable(&e) {
                return ErrorResponse::new(
                    "HEADLESS_BROWSER_UNAVAILABLE",
                    format!(
                        "Headless browser ({}) could not start for dashboard snapshot ({}). Report to the user that Chrome/Chromium must be installed on the host (or configured via NEOMIND_CHROME_PATH); do not attempt to install browser packages or hand-draw a substitute image.",
                        browser_path.display(),
                        e
                    ),
                    StatusCode::SERVICE_UNAVAILABLE,
                )
                .into_response();
            }
            return ErrorResponse::internal(format!("Snapshot capture failed: {}", e))
                .into_response();
        }
    };

    let post_opts = opts.clone();
    let processed =
        tokio::task::spawn_blocking(move || post_process_snapshot_image(&raw_png, &post_opts))
            .await;

    let (bytes, out_w, out_h, etag) = match processed {
        Ok(Ok(tuple)) => tuple,
        Ok(Err(e)) => {
            return ErrorResponse::internal(format!("Snapshot post-process failed: {}", e))
                .into_response();
        }
        Err(e) => {
            return ErrorResponse::internal(format!("Snapshot task failed: {}", e)).into_response();
        }
    };

    let content_type = opts.format.content_type();
    if !bypass_cache {
        let now = Instant::now();
        let mut guard = snapshot_cache().lock().unwrap_or_else(|e| e.into_inner());
        guard.retain(|_, v| v.expires_at > now);
        if guard.len() >= SNAPSHOT_CACHE_MAX_ENTRIES
            && let Some(oldest_key) = guard
                .iter()
                .min_by_key(|(_, v)| v.expires_at)
                .map(|(k, _)| k.clone())
        {
            guard.remove(&oldest_key);
        }
        guard.insert(
            cache_key,
            CachedSnapshot {
                bytes: Arc::new(bytes.clone()),
                content_type,
                width: out_w,
                height: out_h,
                etag: etag.clone(),
                expires_at: now + SNAPSHOT_CACHE_TTL,
            },
        );
    }

    if etag_matches(req_headers, &etag) {
        return build_not_modified_response(&etag);
    }

    build_image_response(bytes, content_type, out_w, out_h, &etag)
}

fn etag_matches(headers: &HeaderMap, etag: &str) -> bool {
    headers
        .get(header::IF_NONE_MATCH)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|raw| {
            raw.split(',')
                .map(|part| part.trim())
                .any(|part| part == "*" || part == etag)
        })
}

fn build_not_modified_response(etag: &str) -> Response {
    Response::builder()
        .status(StatusCode::NOT_MODIFIED)
        .header(header::ETAG, etag)
        .header(header::VARY, "Accept-Language")
        .header(header::CACHE_CONTROL, "public, max-age=15")
        .body(Body::empty())
        .unwrap_or_else(|_| StatusCode::NOT_MODIFIED.into_response())
}

fn build_image_response(
    bytes: Vec<u8>,
    content_type: &'static str,
    width: u32,
    height: u32,
    etag: &str,
) -> Response {
    let mut builder = Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, content_type)
        .header(header::CONTENT_LENGTH, bytes.len().to_string())
        .header("X-Snapshot-Width", width.to_string())
        .header("X-Snapshot-Height", height.to_string())
        .header(header::ETAG, etag)
        .header(header::VARY, "Accept-Language")
        .header(header::CACHE_CONTROL, "public, max-age=15");
    if content_type == SnapshotFormat::Ek410.content_type() {
        builder = builder.header("X-EK410-Frame", "native-4bpp-960000");
    }
    builder
        .body(Body::from(bytes))
        .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response())
}

pub fn resolve_snapshot_options(query: &SnapshotQuery) -> ResolvedSnapshotOptions {
    let format = SnapshotFormat::from_param(query.format.as_deref());
    let show_header = query.header.unwrap_or(false);
    let rotate = match query.rotate.unwrap_or(0) {
        90 | 180 | 270 => query.rotate.unwrap_or(0),
        _ => 0,
    };

    let (width, target_height, fit, max_kb) = if format == SnapshotFormat::Ek410 {
        let (w, h) = if rotate == 90 || rotate == 270 {
            (EK410_H as u32, EK410_W as u32)
        } else {
            (EK410_W as u32, EK410_H as u32)
        };
        let requested_fit = SnapshotFit::from_param(query.fit.as_deref());
        let coerced_fit = match requested_fit {
            SnapshotFit::Full => SnapshotFit::Fit,
            other => other,
        };
        (w, Some(h), coerced_fit, None)
    } else {
        (
            query.w.unwrap_or(1920).clamp(200, 3840),
            query.h.map(|h| h.clamp(240, 3840)),
            SnapshotFit::from_param(query.fit.as_deref()),
            query.max_kb.map(|kb| kb.clamp(50, 4096)),
        )
    };

    ResolvedSnapshotOptions {
        width,
        target_height,
        fit,
        format,
        quality: query.quality.unwrap_or(85).clamp(30, 100),
        max_kb,
        theme: SnapshotTheme::from_param(query.theme.as_deref()),
        rotate,
        show_header,
        lang: normalize_snapshot_lang(query.lang.as_deref()),
    }
}

/// Extract strictly loopback HTTP origin (`http://127.0.0.1[:port]`, `http://localhost[:port]`,
/// or `http://[::1][:port]`) from an Origin or Referer header to prevent SSRF.
fn extract_loopback_origin(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    let rest = trimmed.strip_prefix("http://")?;
    let authority = rest.split(['/', '?', '#']).next()?;
    if authority.is_empty() || authority.contains('@') {
        return None;
    }

    let is_loopback = if let Some(after_bracket) = authority.strip_prefix("[::1]") {
        after_bracket.is_empty()
            || after_bracket
                .strip_prefix(':')
                .is_some_and(|p| !p.is_empty() && p.chars().all(|c| c.is_ascii_digit()))
    } else if let Some((host, port)) = authority.split_once(':') {
        matches!(host, "127.0.0.1" | "localhost")
            && !port.is_empty()
            && port.chars().all(|c| c.is_ascii_digit())
    } else {
        matches!(authority, "127.0.0.1" | "localhost")
    };

    is_loopback.then(|| format!("http://{}", authority))
}

async fn resolve_snapshot_base_url(req_headers: &HeaderMap) -> String {
    if let Ok(raw) = std::env::var("NEOMIND_SNAPSHOT_BASE_URL") {
        let trimmed = raw.trim().trim_end_matches('/');
        if !trimmed.is_empty() {
            return trimmed.to_string();
        }
    }

    let port = crate::server::http_bind_port();
    let api_base = if port > 0 {
        format!("http://127.0.0.1:{}", port)
    } else {
        "http://127.0.0.1:9375".to_string()
    };

    if crate::server::assets::has_frontend_assets() {
        return api_base;
    }

    for hdr in [header::ORIGIN, header::REFERER] {
        if let Some(val) = req_headers.get(&hdr).and_then(|v| v.to_str().ok())
            && let Some(origin) = extract_loopback_origin(val)
        {
            return origin;
        }
    }

    if tokio::time::timeout(
        Duration::from_millis(100),
        tokio::net::TcpStream::connect("127.0.0.1:5173"),
    )
    .await
    .is_ok_and(|res| res.is_ok())
    {
        return "http://127.0.0.1:5173".to_string();
    }

    api_base
}

fn is_browser_launch_unavailable(err: &str) -> bool {
    const MARKERS: [&str; 5] = [
        "requires the chromium snap",
        "Failed to spawn",
        "Chrome exited before DevTools became ready",
        "No such file or directory",
        "Permission denied",
    ];
    MARKERS.iter().any(|m| err.contains(m))
}

/// Locate an installed Chrome, Microsoft Edge, Chromium, or Brave executable on the host.
pub fn find_headless_browser() -> Option<PathBuf> {
    for env_key in ["NEOMIND_CHROME_PATH", "CHROME_PATH"] {
        if let Ok(raw) = std::env::var(env_key) {
            let trimmed = raw.trim();
            if !trimmed.is_empty() {
                let p = PathBuf::from(trimmed);
                if p.is_file() {
                    return Some(p);
                }
            }
        }
    }

    #[cfg(target_os = "macos")]
    {
        let mut candidates = vec![
            PathBuf::from("/Applications/Google Chrome.app/Contents/MacOS/Google Chrome"),
            PathBuf::from("/Applications/Microsoft Edge.app/Contents/MacOS/Microsoft Edge"),
            PathBuf::from("/Applications/Chromium.app/Contents/MacOS/Chromium"),
            PathBuf::from("/Applications/Brave Browser.app/Contents/MacOS/Brave Browser"),
        ];
        if let Ok(home) = std::env::var("HOME") {
            let home_apps = PathBuf::from(home).join("Applications");
            candidates.push(home_apps.join("Google Chrome.app/Contents/MacOS/Google Chrome"));
            candidates.push(home_apps.join("Microsoft Edge.app/Contents/MacOS/Microsoft Edge"));
            candidates.push(home_apps.join("Chromium.app/Contents/MacOS/Chromium"));
            candidates.push(home_apps.join("Brave Browser.app/Contents/MacOS/Brave Browser"));
        }
        for c in candidates {
            if c.is_file() {
                return Some(c);
            }
        }
    }

    #[cfg(target_os = "linux")]
    {
        let names = [
            "google-chrome",
            "google-chrome-stable",
            "chromium",
            "chromium-browser",
            "microsoft-edge",
            "microsoft-edge-stable",
            "brave-browser",
        ];
        let mut dirs: Vec<PathBuf> = vec![
            PathBuf::from("/usr/bin"),
            PathBuf::from("/usr/local/bin"),
            PathBuf::from("/snap/bin"),
        ];
        if let Some(path_var) = std::env::var_os("PATH") {
            dirs.extend(std::env::split_paths(&path_var));
        }
        for name in names {
            for dir in &dirs {
                let cand = dir.join(name);
                if cand.is_file() {
                    return Some(cand);
                }
            }
        }
    }

    #[cfg(target_os = "windows")]
    {
        let suffixes = [
            r"Google\Chrome\Application\chrome.exe",
            r"Microsoft\Edge\Application\msedge.exe",
            r"Chromium\Application\chrome.exe",
            r"BraveSoftware\Brave-Browser\Application\brave.exe",
        ];
        for env_key in ["ProgramFiles", "ProgramFiles(x86)", "LocalAppData"] {
            if let Ok(base) = std::env::var(env_key) {
                let base_path = PathBuf::from(base);
                for suffix in suffixes {
                    let cand = base_path.join(suffix);
                    if cand.is_file() {
                        return Some(cand);
                    }
                }
            }
        }
    }

    None
}

#[cfg_attr(not(any(test, target_os = "linux")), allow(dead_code))]
fn env_flag_truthy(name: &str) -> bool {
    std::env::var(name).is_ok_and(|v| matches!(v.trim(), "1" | "true" | "TRUE" | "yes" | "YES"))
}

/// Headless Chrome on GitHub Actions / small-/dev/shm hosts often never writes
/// `DevToolsActivePort` unless the sandbox is relaxed (same flags Playwright uses).
#[cfg(target_os = "linux")]
fn should_disable_chrome_sandbox() -> bool {
    if env_flag_truthy("NEOMIND_CHROME_NO_SANDBOX") {
        return true;
    }
    // Generic CI markers — GITHUB_ACTIONS is set on every Actions job; CI is the
    // broader convention. Prefer an explicit opt-out via NEOMIND_CHROME_SANDBOX=1.
    if env_flag_truthy("NEOMIND_CHROME_SANDBOX") {
        return false;
    }
    if std::env::var_os("GITHUB_ACTIONS").is_some() || env_flag_truthy("CI") {
        return true;
    }
    if let Ok(status) = std::fs::read_to_string("/proc/self/status") {
        for line in status.lines() {
            if let Some(rest) = line.strip_prefix("Uid:")
                && rest.split_whitespace().next() == Some("0")
            {
                return true;
            }
        }
    }
    false
}

struct BrowserProcessGuard {
    child: tokio::process::Child,
    user_data_dir: PathBuf,
}

impl BrowserProcessGuard {
    async fn shutdown(mut self) {
        let _ = self.child.kill().await;
        let _ = self.child.wait().await;
        let _ = std::fs::remove_dir_all(&self.user_data_dir);
    }
}

impl Drop for BrowserProcessGuard {
    fn drop(&mut self) {
        let _ = self.child.start_kill();
        let _ = std::fs::remove_dir_all(&self.user_data_dir);
    }
}

type CdpWs =
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

/// `scheme://host[:port]`, as far as this module needs to read it.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Origin {
    https: bool,
    /// Lowercase, IPv6 brackets stripped.
    host: String,
    /// With the scheme default applied.
    port: u16,
}

/// WHATWG "IPv4 number" spellings a browser accepts where `Ipv4Addr::from_str` does not:
/// `127.1`, `0177.0.0.1`, `0x7f.1` and `2130706433` all reach 127.0.0.1.
fn parse_ipv4_number(host: &str) -> Option<Ipv4Addr> {
    let mut parts: Vec<&str> = host.split('.').collect();
    if parts.last() == Some(&"") {
        parts.pop();
    }
    if !(1..=4).contains(&parts.len()) {
        return None;
    }
    let parse_number = |s: &str| -> Option<u64> {
        if s.is_empty() {
            return None;
        }
        let (radix, digits) =
            if let Some(hex) = s.strip_prefix("0x").or_else(|| s.strip_prefix("0X")) {
                (16, hex)
            } else if s.len() > 1 && s.starts_with('0') {
                (8, &s[1..])
            } else {
                (10, s)
            };
        if digits.is_empty() {
            return Some(0);
        }
        u64::from_str_radix(digits, radix).ok()
    };
    let numbers: Vec<u64> = parts
        .iter()
        .map(|p| parse_number(p))
        .collect::<Option<_>>()?;
    // Every part but the last must fit in 8 bits; the last covers the remaining bytes.
    for n in &numbers[..numbers.len() - 1] {
        if *n > 0xff {
            return None;
        }
    }
    let last_bits = 8 * (5 - numbers.len() as u32);
    let last = *numbers.last()?;
    if last >= (1u64 << last_bits) {
        return None;
    }
    let mut value = last;
    for (i, n) in numbers[..numbers.len() - 1].iter().enumerate() {
        value += n << (8 * (3 - i) as u32);
    }
    Some(Ipv4Addr::from((value & 0xffff_ffff) as u32))
}

/// Minimal URL origin reader. Returns `None` for anything that is not a plain
/// `http:` / `https:` URL (`data:`, `blob:`, `about:`, malformed input).
fn parse_url_origin(url: &str) -> Option<Origin> {
    let (scheme, rest) = url.split_once("://")?;
    let https = match scheme.to_ascii_lowercase().as_str() {
        "http" => false,
        "https" => true,
        _ => return None,
    };
    let authority = rest.split(['/', '?', '#']).next()?;
    let authority = authority.rsplit('@').next()?;
    let (host, port) = if let Some(bracketed) = authority.strip_prefix('[') {
        let (host, after) = bracketed.split_once(']')?;
        let port = match after.strip_prefix(':') {
            Some(p) => Some(p.parse::<u16>().ok()?),
            None => None,
        };
        (host, port)
    } else {
        match authority.rsplit_once(':') {
            Some((host, port)) => (host, Some(port.parse::<u16>().ok()?)),
            None => (authority, None),
        }
    };
    if host.is_empty() {
        return None;
    }
    Some(Origin {
        https,
        host: host.to_ascii_lowercase(),
        port: port.unwrap_or(if https { 443 } else { 80 }),
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum HostClass {
    Loopback,
    /// Link-local (incl. cloud metadata 169.254.169.254) and metadata host names.
    LinkLocalOrMetadata,
    Other,
}

fn classify_ipv4(v4: Ipv4Addr) -> HostClass {
    if v4.is_loopback() {
        HostClass::Loopback
    } else if v4.is_link_local() || v4 == Ipv4Addr::new(100, 100, 100, 200) {
        HostClass::LinkLocalOrMetadata
    } else {
        HostClass::Other
    }
}

fn classify_host(host: &str) -> HostClass {
    // `localhost.` is `localhost`; an IPv6 zone id (`fe80::1%25eth0`) does not change the address.
    let host = host.trim_end_matches('.');
    let host = host.split('%').next().unwrap_or(host);
    if host == "localhost" || host.ends_with(".localhost") || host == "0.0.0.0" {
        return HostClass::Loopback;
    }
    if let Some(v4) = host
        .parse::<Ipv4Addr>()
        .ok()
        .or_else(|| parse_ipv4_number(host))
    {
        return classify_ipv4(v4);
    }
    if let Ok(v6) = host.parse::<Ipv6Addr>() {
        if let Some(v4) = v6.to_ipv4_mapped() {
            return classify_ipv4(v4);
        }
        if v6.is_loopback() {
            return HostClass::Loopback;
        }
        let octets = v6.octets();
        if octets[0] == 0xfe && (0x80..=0xbf).contains(&octets[1]) {
            return HostClass::LinkLocalOrMetadata; // fe80::/10
        }
        return HostClass::Other;
    }
    if matches!(
        host,
        "metadata.google.internal" | "metadata" | "instance-data"
    ) {
        return HostClass::LinkLocalOrMetadata;
    }
    HostClass::Other
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SnapshotRequestVerdict {
    Allow,
    Block,
}

/// What the headless browser may fetch while a snapshot renders.
///
/// The browser runs on the HOST, so a widget URL (`webDisplay` iframe, `imageDisplay`
/// src, map tiles) is requested from the server's own network position: a dashboard
/// editor could point one at `http://169.254.169.254/` (cloud credentials) or at a
/// localhost admin port and read the result off the returned image. Those are blocked.
/// The page's own origin, the API's own loopback port and every public / LAN host stay
/// allowed — LAN cameras and CDN tiles are ordinary dashboard content. Host literals
/// only: a name that resolves to loopback is not resolved here.
#[derive(Clone, Debug, PartialEq, Eq)]
struct SnapshotEgress {
    page_origin: Origin,
    api_port: u16,
}

impl SnapshotEgress {
    fn verdict(&self, url: &str) -> SnapshotRequestVerdict {
        // Browsers ignore tab / CR / LF anywhere in a URL; read it the same way.
        let cleaned: String = url
            .trim()
            .chars()
            .filter(|c| !matches!(c, '\t' | '\n' | '\r'))
            .collect();
        let Some(origin) = parse_url_origin(&cleaned) else {
            return SnapshotRequestVerdict::Allow;
        };
        if origin == self.page_origin {
            return SnapshotRequestVerdict::Allow;
        }
        match classify_host(&origin.host) {
            HostClass::Other => SnapshotRequestVerdict::Allow,
            HostClass::Loopback => {
                if origin.port == self.api_port || origin.port == self.page_origin.port {
                    SnapshotRequestVerdict::Allow
                } else {
                    SnapshotRequestVerdict::Block
                }
            }
            HostClass::LinkLocalOrMetadata => SnapshotRequestVerdict::Block,
        }
    }
}

async fn cdp_call(
    ws: &mut CdpWs,
    next_id: &mut u64,
    egress: &SnapshotEgress,
    method: &str,
    params: serde_json::Value,
) -> Result<serde_json::Value, String> {
    let call_id = *next_id;
    *next_id += 1;
    let payload = serde_json::json!({
        "id": call_id,
        "method": method,
        "params": params,
    });
    ws.send(WsMessage::Text(payload.to_string()))
        .await
        .map_err(|e| format!("CDP send `{}` failed: {}", method, e))?;

    loop {
        match ws.next().await {
            Some(Ok(WsMessage::Text(txt))) => {
                let Ok(v) = serde_json::from_str::<serde_json::Value>(&txt) else {
                    continue;
                };
                // `Fetch.enable` holds every outgoing request for a verdict. Answer it
                // here, then keep waiting for this call's own response — every wait in
                // the capture goes through this loop, so nothing stays paused.
                if v.get("method").and_then(|m| m.as_str()) == Some("Fetch.requestPaused") {
                    let paused = v.get("params").cloned().unwrap_or_default();
                    let (command, mut cmd) = match egress.verdict(
                        paused
                            .pointer("/request/url")
                            .and_then(|u| u.as_str())
                            .unwrap_or(""),
                    ) {
                        SnapshotRequestVerdict::Allow => {
                            ("Fetch.continueRequest", serde_json::json!({}))
                        }
                        SnapshotRequestVerdict::Block => (
                            "Fetch.failRequest",
                            serde_json::json!({ "errorReason": "BlockedByClient" }),
                        ),
                    };
                    cmd["requestId"] = paused
                        .get("requestId")
                        .cloned()
                        .unwrap_or(serde_json::Value::Null);
                    let reply = serde_json::json!({
                        "id": *next_id,
                        "method": command,
                        "params": cmd,
                    });
                    *next_id += 1;
                    let _ = ws.send(WsMessage::Text(reply.to_string())).await;
                    continue;
                }
                if v.get("id").and_then(|id| id.as_u64()) != Some(call_id) {
                    continue;
                }
                if let Some(err) = v.get("error") {
                    let msg = err
                        .get("message")
                        .and_then(|m| m.as_str())
                        .unwrap_or("unknown CDP error");
                    return Err(format!("CDP `{}` error: {}", method, msg));
                }
                return Ok(v.get("result").cloned().unwrap_or(serde_json::Value::Null));
            }
            Some(Ok(WsMessage::Ping(data))) => {
                let _ = ws.send(WsMessage::Pong(data)).await;
            }
            Some(Ok(WsMessage::Close(frame))) => {
                return Err(format!(
                    "CDP socket closed during `{}`: {:?}",
                    method, frame
                ));
            }
            Some(Ok(_)) => continue,
            Some(Err(e)) => {
                return Err(format!("CDP read `{}` failed: {}", method, e));
            }
            None => {
                return Err(format!("CDP stream ended during `{}`", method));
            }
        }
    }
}

fn chrome_stderr_tail(user_data_dir: &FsPath) -> String {
    let path = user_data_dir.join("chrome.stderr");
    match std::fs::read_to_string(&path) {
        Ok(raw) => {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                String::new()
            } else {
                let tail: String = trimmed
                    .chars()
                    .rev()
                    .take(800)
                    .collect::<String>()
                    .chars()
                    .rev()
                    .collect();
                format!("; chrome stderr: {tail}")
            }
        }
        Err(_) => String::new(),
    }
}

async fn wait_for_devtools_port(
    user_data_dir: &FsPath,
    child: &mut tokio::process::Child,
) -> Result<u16, String> {
    let port_file = user_data_dir.join("DevToolsActivePort");
    let deadline = Instant::now() + DEVTOOLS_PORT_TIMEOUT;
    while Instant::now() < deadline {
        // Fail fast if Chrome crashed instead of waiting out the full timeout.
        if let Ok(Some(status)) = child.try_wait() {
            return Err(format!(
                "Chrome exited before DevTools became ready (status: {status}){}",
                chrome_stderr_tail(user_data_dir)
            ));
        }
        if let Ok(raw) = tokio::fs::read_to_string(&port_file).await
            && let Some(first_line) = raw.lines().next()
            && let Ok(port) = first_line.trim().parse::<u16>()
            && port > 0
        {
            return Ok(port);
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    Err(format!(
        "Timed out waiting for Chrome DevToolsActivePort{}",
        chrome_stderr_tail(user_data_dir)
    ))
}

async fn find_page_ws_url(port: u16) -> Result<String, String> {
    let client = reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(3))
        .build()
        .map_err(|e| format!("Failed to build CDP HTTP client: {}", e))?;

    let endpoint = format!("http://127.0.0.1:{}/json/list", port);
    let resp = client
        .get(&endpoint)
        .send()
        .await
        .map_err(|e| format!("Failed to query CDP target list: {}", e))?;
    let targets: Vec<serde_json::Value> = resp
        .json()
        .await
        .map_err(|e| format!("Invalid CDP /json/list JSON: {}", e))?;

    targets
        .into_iter()
        .find(|t| t.get("type").and_then(|v| v.as_str()) == Some("page"))
        .and_then(|t| {
            t.get("webSocketDebuggerUrl")
                .and_then(|v| v.as_str())
                .map(str::to_string)
        })
        .ok_or_else(|| "No Chrome page target exposed on DevTools endpoint".to_string())
}

fn effective_clip_height(opts: &ResolvedSnapshotOptions) -> u32 {
    opts.target_height
        .unwrap_or_else(|| ((opts.width as f32 * 9.0 / 16.0).round() as u32).clamp(240, 3840))
}

/// Launch a short-lived headless Chrome/Edge process, open `url`, wait for rendering, and capture PNG.
pub async fn capture_page_png_via_cdp(
    browser_path: &FsPath,
    url: &str,
    opts: &ResolvedSnapshotOptions,
    wait_for_snapshot_ready: bool,
) -> Result<Vec<u8>, String> {
    let user_data_dir =
        std::env::temp_dir().join(format!("neomind-snap-{}", uuid::Uuid::new_v4().simple()));
    std::fs::create_dir_all(&user_data_dir)
        .map_err(|e| format!("Failed to create browser temp dir: {}", e))?;

    let initial_h = match opts.fit {
        SnapshotFit::Clip => effective_clip_height(opts),
        _ => opts.target_height.unwrap_or(900),
    };
    let mut cmd = tokio::process::Command::new(browser_path);
    // Classic `--headless` (not `=new`): `headless=new` intermittently never writes
    // DevToolsActivePort under GitHub Actions load even with sandbox relaxed.
    cmd.arg("--headless")
        .arg("--remote-debugging-port=0")
        .arg("--remote-debugging-address=127.0.0.1")
        .arg(format!("--user-data-dir={}", user_data_dir.display()))
        .arg("--disable-gpu")
        .arg("--no-first-run")
        .arg("--no-default-browser-check")
        .arg("--disable-background-networking")
        .arg("--disable-extensions")
        .arg("--disable-sync")
        .arg("--disable-translate")
        .arg("--hide-scrollbars")
        .arg("--mute-audio")
        .arg("--metrics-recording-only")
        .arg("--force-device-scale-factor=1")
        .arg(format!("--window-size={},{}", opts.width, initial_h));

    if let Some(lang) = opts.lang {
        let chrome_lang = if lang == "zh" { "zh-CN" } else { "en-US" };
        let posix_locale = if lang == "zh" {
            "zh_CN.UTF-8"
        } else {
            "en_US.UTF-8"
        };
        cmd.arg(format!("--lang={}", chrome_lang))
            .env("LANG", posix_locale)
            .env("LC_ALL", posix_locale);
    }

    // Always disable /dev/shm on Linux — CI runners (and many containers) ship a
    // tiny tmpfs there and Chrome then hangs before writing DevToolsActivePort.
    #[cfg(target_os = "linux")]
    {
        cmd.arg("--disable-dev-shm-usage");
        if should_disable_chrome_sandbox() {
            cmd.arg("--no-sandbox").arg("--disable-setuid-sandbox");
        }
    }

    // Keep a short stderr tail so a hung launch surfaces Chrome's own reason.
    let stderr_log = user_data_dir.join("chrome.stderr");
    let stderr_file = std::fs::File::create(&stderr_log)
        .map_err(|e| format!("Failed to create Chrome stderr log: {e}"))?;

    cmd.arg("about:blank")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::from(stderr_file));

    let child = cmd
        .spawn()
        .map_err(|e| format!("Failed to spawn browser {}: {}", browser_path.display(), e))?;
    let mut guard = BrowserProcessGuard {
        child,
        user_data_dir: user_data_dir.clone(),
    };

    let capture_res = tokio::time::timeout(CDP_CAPTURE_TIMEOUT, async {
        let port = wait_for_devtools_port(&user_data_dir, &mut guard.child).await?;
        let ws_url = find_page_ws_url(port).await?;

        let ws_cfg = WebSocketConfig {
            max_message_size: Some(64 * 1024 * 1024),
            max_frame_size: Some(32 * 1024 * 1024),
            ..Default::default()
        };
        let (mut ws, _) = tokio_tungstenite::connect_async_with_config(&ws_url, Some(ws_cfg), false)
            .await
            .map_err(|e| format!("Failed to connect CDP WebSocket: {}", e))?;

        // The page's own origin (and the API's loopback port) is what the browser may
        // reach locally; everything else follows `SnapshotEgress`.
        let egress = SnapshotEgress {
            page_origin: parse_url_origin(url).unwrap_or(Origin {
                https: false,
                host: String::new(),
                port: 0,
            }),
            api_port: crate::server::http_bind_port(),
        };

        let mut next_id = 1u64;
        cdp_call(&mut ws, &mut next_id, &egress, "Page.enable", serde_json::json!({})).await?;
        // Hold every outgoing request for `egress.verdict`. This is a security control:
        // if the domain cannot be enabled the capture fails rather than running unfiltered.
        cdp_call(
            &mut ws,
            &mut next_id,
            &egress,
            "Fetch.enable",
            serde_json::json!({ "patterns": [{ "urlPattern": "*" }] }),
        )
        .await
        .map_err(|e| format!("Snapshot egress filter unavailable: {e}"))?;
        cdp_call(
            &mut ws,
            &mut next_id,
            &egress,
            "Emulation.setDeviceMetricsOverride",
            serde_json::json!({
                "width": opts.width,
                "height": initial_h,
                "deviceScaleFactor": 1,
                "mobile": opts.width < 768,
            }),
        )
        .await?;

        if let Some(lang) = opts.lang {
            let locale = if lang == "zh" { "zh-CN" } else { "en-US" };
            let _ = cdp_call(
                &mut ws,
                &mut next_id,
                &egress,
                "Emulation.setLocaleOverride",
                serde_json::json!({ "locale": locale }),
            )
            .await;
        }

        cdp_call(
            &mut ws,
            &mut next_id,
            &egress,
            "Page.navigate",
            serde_json::json!({ "url": url }),
        )
        .await?;

        let started = Instant::now();
        if wait_for_snapshot_ready {
            loop {
                if started.elapsed() > SPA_READY_TIMEOUT {
                    let diag = cdp_call(
                        &mut ws,
                        &mut next_id,
                        &egress,
                        "Runtime.evaluate",
                        serde_json::json!({
                            "expression": r#"JSON.stringify({url:location.href,readyState:document.readyState,hasRoot:Boolean(document.getElementById('root')),hasSnapshotRoot:Boolean(document.querySelector('[data-snapshot-root]')),text:(document.body&&document.body.innerText||'').trim().slice(0,160)})"#,
                            "returnByValue": true,
                        }),
                    )
                    .await
                    .ok()
                    .and_then(|v| v.pointer("/result/value").and_then(|s| s.as_str()).map(str::to_string))
                    .unwrap_or_else(|| "no DOM info".to_string());
                    return Err(format!(
                        "Timed out waiting for dashboard snapshot page to become ready ({})",
                        diag
                    ));
                }
                let eval_res = cdp_call(
                    &mut ws,
                    &mut next_id,
                    &egress,
                    "Runtime.evaluate",
                    serde_json::json!({
                        "expression": r#"(() => {
                            if (document.querySelector('[data-snapshot-error="true"]')) {
                                return 'error:' + ((document.body && document.body.innerText) || 'dashboard error').slice(0, 200);
                            }
                            if (document.querySelector('[data-snapshot-ready="true"]')) {
                                return 'ready';
                            }
                            if (document.readyState === 'complete' && !document.getElementById('root')) {
                                return 'no-spa';
                            }
                            return 'pending';
                        })()"#,
                        "returnByValue": true,
                    }),
                )
                .await?;

                let status = eval_res
                    .pointer("/result/value")
                    .and_then(|v| v.as_str())
                    .unwrap_or("pending");

                if status == "ready" {
                    break;
                }
                if let Some(msg) = status.strip_prefix("error:") {
                    return Err(format!("Dashboard share page reported error: {}", msg.trim()));
                }
                if status == "no-spa" && started.elapsed() > Duration::from_secs(3) {
                    return Err(format!(
                        "Frontend UI is not served at {} (ensure web/dist is built or set NEOMIND_SNAPSHOT_BASE_URL)",
                        url.split("/share/").next().unwrap_or(url)
                    ));
                }

                tokio::time::sleep(Duration::from_millis(150)).await;
            }
            tokio::time::sleep(Duration::from_millis(250)).await;
        } else {
            loop {
                if started.elapsed() > DATA_READY_TIMEOUT {
                    return Err("Timed out waiting for document readyState".to_string());
                }
                let eval_res = cdp_call(
                    &mut ws,
                    &mut next_id,
                    &egress,
                    "Runtime.evaluate",
                    serde_json::json!({
                        "expression": "document.readyState",
                        "returnByValue": true,
                    }),
                )
                .await?;
                if eval_res.pointer("/result/value").and_then(|v| v.as_str()) == Some("complete") {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        }

        let max_allowed_h = (16_000_000 / opts.width.max(1)).clamp(240, 6000);
        let height_eval = cdp_call(
            &mut ws,
            &mut next_id,
            &egress,
            "Runtime.evaluate",
            serde_json::json!({
                "expression": "Math.ceil(Math.max(document.documentElement ? document.documentElement.scrollHeight : 0, document.body ? document.body.scrollHeight : 0, (document.querySelector('[data-snapshot-root]') && document.querySelector('[data-snapshot-root]').scrollHeight) || 0))",
                "returnByValue": true,
            }),
        )
        .await?;
        let measured_h = height_eval
            .pointer("/result/value")
            .and_then(|v| v.as_f64())
            .map(|h| h.ceil() as u32)
            .unwrap_or(initial_h)
            .clamp(240, max_allowed_h);

        let capture_h = match (opts.fit, opts.target_height) {
            (SnapshotFit::Clip, _) => effective_clip_height(opts),
            (SnapshotFit::Full, _) | (_, None) => measured_h,
            (SnapshotFit::Fit, Some(target_h)) => measured_h.max(target_h),
        };

        // Expand viewport before screenshot when capturing full tall boards so Chrome
        // lays out and loads below-the-fold lazy images & chart containers cleanly.
        if capture_h > initial_h {
            cdp_call(
                &mut ws,
                &mut next_id,
                &egress,
                "Emulation.setDeviceMetricsOverride",
                serde_json::json!({
                    "width": opts.width,
                    "height": capture_h,
                    "deviceScaleFactor": 1,
                    "mobile": opts.width < 768,
                }),
            )
            .await?;
            let _ = cdp_call(
                &mut ws,
                &mut next_id,
                &egress,
                "Runtime.evaluate",
                serde_json::json!({
                    "expression": "new Promise(r => requestAnimationFrame(() => requestAnimationFrame(r)))",
                    "awaitPromise": true,
                }),
            )
            .await;
            tokio::time::sleep(Duration::from_millis(100)).await;
        }

        let shot = cdp_call(
            &mut ws,
            &mut next_id,
            &egress,
            "Page.captureScreenshot",
            serde_json::json!({
                "format": "png",
                "captureBeyondViewport": true,
                "clip": {
                    "x": 0,
                    "y": 0,
                    "width": opts.width as f64,
                    "height": capture_h as f64,
                    "scale": 1
                }
            }),
        )
        .await?;

        let b64 = shot
            .get("data")
            .and_then(|v| v.as_str())
            .ok_or_else(|| "CDP Page.captureScreenshot returned no image data".to_string())?;
        base64::engine::general_purpose::STANDARD
            .decode(b64)
            .map_err(|e| format!("Failed to decode CDP PNG base64: {}", e))
    })
    .await;

    guard.shutdown().await;

    settle_capture_result(capture_res)
}

/// Only a lapsed `CDP_CAPTURE_TIMEOUT` reads as "timed out". A failed spawn, a page
/// that never became ready and CDP errors used to be collapsed into that same text,
/// hiding the actionable message from both the client and the log.
fn settle_capture_result(
    capture_res: Result<Result<Vec<u8>, String>, tokio::time::error::Elapsed>,
) -> Result<Vec<u8>, String> {
    match capture_res {
        Ok(inner) => inner,
        Err(_elapsed) => Err("Timed out capturing dashboard snapshot via Chrome/Edge".to_string()),
    }
}

fn normalize_ek410_rgb(rgb: RgbImage) -> RgbImage {
    let target_w = EK410_W as u32;
    let target_h = EK410_H as u32;
    if rgb.width() == target_w && rgb.height() == target_h {
        return rgb;
    }
    let bg_px = *rgb.get_pixel(0, 0);
    let (scaled_w, scaled_h, resized) = if rgb.width() <= target_w && rgb.height() <= target_h {
        (rgb.width(), rgb.height(), rgb)
    } else {
        let scale = (target_h as f32 / rgb.height().max(1) as f32)
            .min(target_w as f32 / rgb.width().max(1) as f32);
        let sw = ((rgb.width() as f32 * scale).round() as u32).clamp(1, target_w);
        let sh = ((rgb.height() as f32 * scale).round() as u32).clamp(1, target_h);
        (sw, sh, imageops::resize(&rgb, sw, sh, FilterType::Lanczos3))
    };
    let mut canvas = image::RgbImage::from_pixel(target_w, target_h, bg_px);
    let offset_x = ((target_w.saturating_sub(scaled_w)) / 2) as i64;
    let offset_y = ((target_h.saturating_sub(scaled_h)) / 2) as i64;
    imageops::overlay(&mut canvas, &resized, offset_x, offset_y);
    canvas
}

struct Ek410DitherTables {
    prep: [u8; 256],
    lut: Box<[u8; 32 * 32 * 32]>,
}

static EK410_TABLES: OnceLock<Ek410DitherTables> = OnceLock::new();

const EK410_QUANT_RGB: [[u8; 3]; 6] = [
    [15, 15, 15],    // 0x0 black
    [255, 255, 255], // 0x1 white
    [251, 213, 3],   // 0x2 yellow
    [224, 28, 26],   // 0x3 red
    [31, 74, 189],   // 0x5 blue
    [26, 137, 63],   // 0x6 green
];
const EK410_INK_CODE: [u8; 6] = [0x0, 0x1, 0x2, 0x3, 0x5, 0x6];
const EK410_OKLAB_CHROMA_W: f32 = 12.0;

#[inline]
fn srgb_to_lin_unit(x: f32) -> f32 {
    if x <= 0.04045 {
        x / 12.92
    } else {
        ((x + 0.055) / 1.055).powf(2.4)
    }
}

#[inline]
fn lin_to_oklab(rl: f32, gl: f32, bl: f32) -> [f32; 3] {
    let (rl, gl, bl) = (rl as f64, gl as f64, bl as f64);
    let l = (0.4122214708 * rl + 0.5363325363 * gl + 0.0514459929 * bl)
        .max(0.0)
        .cbrt();
    let m = (0.2119034982 * rl + 0.6806995451 * gl + 0.1073969566 * bl)
        .max(0.0)
        .cbrt();
    let s = (0.0883024619 * rl + 0.2817188376 * gl + 0.6299787005 * bl)
        .max(0.0)
        .cbrt();
    [
        (0.2104542553 * l + 0.7936177850 * m - 0.0040720468 * s) as f32,
        (1.9779984951 * l - 2.4285922050 * m + 0.4505937099 * s) as f32,
        (0.0259040371 * l + 0.7827717662 * m - 0.8086757660 * s) as f32,
    ]
}

#[inline]
fn srgb_to_oklab(r: u8, g: u8, b: u8) -> [f32; 3] {
    lin_to_oklab(
        srgb_to_lin_unit(r as f32 / 255.0),
        srgb_to_lin_unit(g as f32 / 255.0),
        srgb_to_lin_unit(b as f32 / 255.0),
    )
}

fn ek410_dither_tables() -> &'static Ek410DitherTables {
    EK410_TABLES.get_or_init(|| {
        let mut prep = [0u8; 256];
        for (c, slot) in prep.iter_mut().enumerate() {
            let mut x = (c as f32 / 255.0).powf(0.92);
            x = (x - 0.5) * 1.12 + 0.5;
            *slot = (x.clamp(0.0, 1.0) * 255.0 + 0.5).floor().min(255.0) as u8;
        }

        let ink_lab: [[f32; 3]; 6] = EK410_QUANT_RGB.map(|[r, g, b]| srgb_to_oklab(r, g, b));
        let mut lin32 = [0.0f32; 32];
        for (i, slot) in lin32.iter_mut().enumerate() {
            let v = ((i << 3) + 4) as f32 / 255.0;
            *slot = srgb_to_lin_unit(v);
        }

        let mut lut = vec![1u8; 32 * 32 * 32];
        for (ri, &rl) in lin32.iter().enumerate() {
            for (gi, &gl) in lin32.iter().enumerate() {
                let row_base = (ri << 10) | (gi << 5);
                for (bi, &bl) in lin32.iter().enumerate() {
                    let [l, a, b_lab] = lin_to_oklab(rl, gl, bl);
                    let mut best = 1u8;
                    let mut best_d = f32::MAX;
                    for (i, ilab) in ink_lab.iter().enumerate() {
                        let dl = l - ilab[0];
                        let da = a - ilab[1];
                        let db = b_lab - ilab[2];
                        let d = dl * dl + EK410_OKLAB_CHROMA_W * (da * da + db * db);
                        if d < best_d {
                            best_d = d;
                            best = i as u8;
                        }
                    }
                    lut[row_base | bi] = best;
                }
            }
        }
        let lut: Box<[u8; 32 * 32 * 32]> = lut
            .into_boxed_slice()
            .try_into()
            .expect("32^3 OKLab LUT length");

        Ek410DitherTables { prep, lut }
    })
}

#[inline]
fn prep_rgb_sat(prep: &[u8; 256], r: u8, g: u8, b: u8) -> (i32, i32, i32) {
    let mut pr = prep[r as usize] as i32;
    let mut pg = prep[g as usize] as i32;
    let mut pb = prep[b as usize] as i32;
    let sp = pr.max(pg).max(pb) - pr.min(pg).min(pb);
    if sp >= 24 {
        let boost = if sp >= 56 { 56 } else { ((sp - 24) * 56) >> 5 };
        let y = (pr * 77 + pg * 150 + pb * 29) >> 8;
        pr = (pr + (((pr - y) * boost) >> 8)).clamp(0, 255);
        pg = (pg + (((pg - y) * boost) >> 8)).clamp(0, 255);
        pb = (pb + (((pb - y) * boost) >> 8)).clamp(0, 255);
    }
    (pr, pg, pb)
}

/// Encode a `1600x1200` RGB8 image into EK410's native 960,000-byte dual-IC 4bpp Spectra 6 frame
/// matching EK410 v1.3.13 (`EK410/main/img_dither.c` + `EK410/tools/frame_convert.py`): prep curve
/// with grey-protected chroma boost, `OnceLock`-cached chroma-weighted (`wC=12`) 5-bit OKLab LUT,
/// calibrated `EK410_QUANT_RGB` ink targets, neutral-grey/light-paper guards, chroma-damped
/// serpentine Floyd-Steinberg diffusion, and CS0+CS1 native packing.
pub fn encode_ek410_native_frame(rgb: &RgbImage) -> Vec<u8> {
    // Matches EK410 firmware `img_dither.c`: cream / light grey-blue fills (channels up to 31 apart)
    // are greys (black/white only), and a grey at least this light is plain paper with no error.
    const NEUTRAL_SPREAD: i32 = 32;
    const GREY_WHITE_FROM: i32 = 205;
    const SOFT_CAP: i32 = 180;
    const BW_THRESH: i32 =
        ((15 * 299 + 15 * 587 + 15 * 114) + (255 * 299 + 255 * 587 + 255 * 114)) / 2;

    let tables = ek410_dither_tables();
    let normalized;
    let src = if rgb.width() as usize == EK410_W && rgb.height() as usize == EK410_H {
        rgb
    } else {
        normalized = normalize_ek410_rgb(rgb.clone());
        &normalized
    };

    let mut err_cur = vec![[0i16; 3]; EK410_W];
    let mut err_nxt = vec![[0i16; 3]; EK410_W];
    let mut codes = vec![0x1u8; EK410_W * EK410_H];

    for y in 0..EK410_H {
        let ltr = (y & 1) == 0;
        let dir: isize = if ltr { 1 } else { -1 };
        err_nxt.fill([0; 3]);

        for step in 0..EK410_W {
            let x = if ltr { step } else { EK410_W - 1 - step };
            let px = src.get_pixel(x as u32, y as u32);
            let (sr, sg, sb) = prep_rgb_sat(&tables.prep, px[0], px[1], px[2]);

            let e = err_cur[x];
            let r = (sr + e[0] as i32).clamp(0, 255);
            let g = (sg + e[1] as i32).clamp(0, 255);
            let b = (sb + e[2] as i32).clamp(0, 255);

            let s_hi = sr.max(sg).max(sb);
            let s_lo = sr.min(sg).min(sb);
            let (code, er, eg, eb) = if s_hi - s_lo < NEUTRAL_SPREAD
                && (sr + sg + sb) / 3 >= GREY_WHITE_FROM
            {
                (0x1u8, 0, 0, 0)
            } else if s_hi - s_lo < NEUTRAL_SPREAD {
                let idx = if r * 299 + g * 587 + b * 114 >= BW_THRESH {
                    1usize
                } else {
                    0usize
                };
                let prgb = EK410_QUANT_RGB[idx];
                (
                    EK410_INK_CODE[idx],
                    r - prgb[0] as i32,
                    g - prgb[1] as i32,
                    b - prgb[2] as i32,
                )
            } else {
                let lut_idx =
                    (((r as usize) >> 3) << 10) | (((g as usize) >> 3) << 5) | ((b as usize) >> 3);
                let idx = tables.lut[lut_idx] as usize;
                let prgb = EK410_QUANT_RGB[idx];
                let dr = ((r - prgb[0] as i32) * 235) >> 8;
                let dg = ((g - prgb[1] as i32) * 235) >> 8;
                let db = ((b - prgb[2] as i32) * 235) >> 8;
                let ey = (dr * 77 + dg * 150 + db * 29) >> 8;
                (
                    EK410_INK_CODE[idx],
                    ey + (((dr - ey) * 3) >> 2),
                    ey + (((dg - ey) * 3) >> 2),
                    ey + (((db - ey) * 3) >> 2),
                )
            };

            codes[y * EK410_W + x] = code;

            let er = er.clamp(-SOFT_CAP, SOFT_CAP);
            let eg = eg.clamp(-SOFT_CAP, SOFT_CAP);
            let eb = eb.clamp(-SOFT_CAP, SOFT_CAP);

            let nx = x as isize + dir;
            if nx >= 0 && (nx as usize) < EK410_W {
                let q = &mut err_cur[nx as usize];
                q[0] = q[0].saturating_add(((er * 7) >> 4) as i16);
                q[1] = q[1].saturating_add(((eg * 7) >> 4) as i16);
                q[2] = q[2].saturating_add(((eb * 7) >> 4) as i16);
            }
            if y + 1 < EK410_H {
                let bx = x as isize - dir;
                if bx >= 0 && (bx as usize) < EK410_W {
                    let q = &mut err_nxt[bx as usize];
                    q[0] = q[0].saturating_add(((er * 3) >> 4) as i16);
                    q[1] = q[1].saturating_add(((eg * 3) >> 4) as i16);
                    q[2] = q[2].saturating_add(((eb * 3) >> 4) as i16);
                }
                {
                    let q = &mut err_nxt[x];
                    q[0] = q[0].saturating_add(((er * 5) >> 4) as i16);
                    q[1] = q[1].saturating_add(((eg * 5) >> 4) as i16);
                    q[2] = q[2].saturating_add(((eb * 5) >> 4) as i16);
                }
                if nx >= 0 && (nx as usize) < EK410_W {
                    let q = &mut err_nxt[nx as usize];
                    q[0] = q[0].saturating_add((er >> 4) as i16);
                    q[1] = q[1].saturating_add((eg >> 4) as i16);
                    q[2] = q[2].saturating_add((eb >> 4) as i16);
                }
            }
        }

        std::mem::swap(&mut err_cur, &mut err_nxt);
    }

    let mut out = Vec::with_capacity(EK410_FRAME_BYTES);
    for cs in 0..2usize {
        for ny in 0..EK410_NATIVE_H {
            for b in 0..EK410_LINE_BYTES {
                let nx = cs * EK410_CS_PX + b * 2;
                let hi = codes[(EK410_NATIVE_W - 1 - nx) * EK410_W + ny];
                let lo = codes[(EK410_NATIVE_W - 1 - (nx + 1)) * EK410_W + ny];
                out.push(((hi & 0x0F) << 4) | (lo & 0x0F));
            }
        }
    }
    out
}

fn encode_snapshot_rgb(
    rgb: &RgbImage,
    format: SnapshotFormat,
    quality: u8,
) -> Result<Vec<u8>, String> {
    if format == SnapshotFormat::Ek410 {
        return Ok(encode_ek410_native_frame(rgb));
    }
    let mut encoded = Vec::new();
    match format {
        SnapshotFormat::Png => {
            let encoder = PngEncoder::new_with_quality(
                &mut encoded,
                CompressionType::Best,
                PngFilterType::Adaptive,
            );
            encoder
                .write_image(
                    rgb.as_raw(),
                    rgb.width(),
                    rgb.height(),
                    image::ExtendedColorType::Rgb8,
                )
                .map_err(|e| format!("PNG encode failed: {}", e))?;
        }
        SnapshotFormat::Jpeg => {
            let mut encoder = JpegEncoder::new_with_quality(&mut encoded, quality);
            encoder
                .encode(
                    rgb.as_raw(),
                    rgb.width(),
                    rgb.height(),
                    image::ExtendedColorType::Rgb8,
                )
                .map_err(|e| format!("JPEG encode failed: {}", e))?;
        }
        SnapshotFormat::Ek410 => unreachable!(),
    }
    Ok(encoded)
}

/// Apply `fit`/`clip`, rotation, compact 24-bit RGB PNG / JPEG or EK410 native frame encoding, and optional `max_kb` cap.
pub fn post_process_snapshot_image(
    raw_png_bytes: &[u8],
    opts: &ResolvedSnapshotOptions,
) -> Result<(Vec<u8>, u32, u32, String), String> {
    let mut img = image::load_from_memory(raw_png_bytes)
        .map_err(|e| format!("Failed to decode captured PNG: {}", e))?
        .to_rgba8();

    if img.width() == 0 || img.height() == 0 {
        return Err("Captured snapshot image is empty".to_string());
    }

    match (opts.fit, opts.target_height) {
        (SnapshotFit::Fit, Some(target_h)) if img.height() > target_h => {
            let scale = (target_h as f32 / img.height().max(1) as f32)
                .min(opts.width as f32 / img.width().max(1) as f32);
            let scaled_w = ((img.width() as f32 * scale).round() as u32).clamp(1, opts.width);
            let scaled_h = ((img.height() as f32 * scale).round() as u32).clamp(1, target_h);
            let scaled = imageops::resize(&img, scaled_w, scaled_h, FilterType::Lanczos3);
            let bg_px = *img.get_pixel(0, 0);
            let mut canvas = RgbaImage::from_pixel(opts.width, target_h, bg_px);
            let offset_x = ((opts.width.saturating_sub(scaled_w)) / 2) as i64;
            let offset_y = ((target_h.saturating_sub(scaled_h)) / 2) as i64;
            imageops::overlay(&mut canvas, &scaled, offset_x, offset_y);
            img = canvas;
        }
        (SnapshotFit::Clip, _) => {
            let clip_h = effective_clip_height(opts);
            if img.height() > clip_h || img.width() > opts.width {
                let crop_w = opts.width.min(img.width());
                let crop_h = clip_h.min(img.height());
                img = imageops::crop_imm(&img, 0, 0, crop_w, crop_h).to_image();
            }
        }
        _ => {}
    }

    img = match opts.rotate {
        90 => imageops::rotate90(&img),
        180 => imageops::rotate180(&img),
        270 => imageops::rotate270(&img),
        _ => img,
    };

    let mut rgb = DynamicImage::ImageRgba8(img).to_rgb8();
    if opts.format == SnapshotFormat::Ek410 {
        rgb = normalize_ek410_rgb(rgb);
    }
    let mut active_quality = opts.quality;
    let mut encoded = encode_snapshot_rgb(&rgb, opts.format, active_quality)?;

    if let Some(max_kb) = opts.max_kb {
        let max_bytes = (max_kb as usize) * 1024;
        if encoded.len() > max_bytes && opts.format == SnapshotFormat::Jpeg {
            for q in [75u8, 65, 55, 45, 35] {
                if q < active_quality {
                    active_quality = q;
                    encoded = encode_snapshot_rgb(&rgb, opts.format, active_quality)?;
                    if encoded.len() <= max_bytes {
                        break;
                    }
                }
            }
        }
        if encoded.len() > max_bytes {
            let base_rgb = rgb.clone();
            let base_w = base_rgb.width() as f32;
            let base_h = base_rgb.height() as f32;
            for step in 1..=10 {
                let factor = 0.85_f32.powi(step);
                let new_w = ((base_w * factor).round() as u32).max(160);
                let new_h = ((base_h * factor).round() as u32).max(120);
                if new_w >= rgb.width() && new_h >= rgb.height() {
                    break;
                }
                rgb = imageops::resize(&base_rgb, new_w, new_h, FilterType::Lanczos3);
                encoded = encode_snapshot_rgb(&rgb, opts.format, active_quality)?;
                if encoded.len() <= max_bytes {
                    break;
                }
            }
        }
    }

    let out_w = rgb.width();
    let out_h = rgb.height();
    let hash = Sha256::digest(&encoded);
    let etag = format!("\"{}\"", hex::encode(&hash[..8]));
    Ok((encoded, out_w, out_h, etag))
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::Rgba;

    fn encode_synthetic_png(w: u32, h: u32) -> Vec<u8> {
        let img = RgbaImage::from_pixel(w, h, Rgba([24, 96, 180, 255]));
        let mut bytes = Vec::new();
        PngEncoder::new(&mut bytes)
            .write_image(img.as_raw(), w, h, image::ExtendedColorType::Rgba8)
            .unwrap();
        bytes
    }

    #[test]
    fn resolve_snapshot_options_defaults_and_clamping() {
        let opts = resolve_snapshot_options(&SnapshotQuery {
            w: Some(50),
            h: Some(9999),
            fit: None,
            format: Some("jpeg".to_string()),
            quality: Some(10),
            max_kb: Some(10),
            theme: Some("dark".to_string()),
            rotate: Some(45),
            header: None,
            lang: None,
            nocache: None,
        });
        assert_eq!(opts.width, 200);
        assert_eq!(opts.target_height, Some(3840));
        assert_eq!(opts.fit, SnapshotFit::Clip);
        assert_eq!(opts.format, SnapshotFormat::Jpeg);
        assert_eq!(opts.quality, 30);
        assert_eq!(opts.max_kb, Some(50));
        assert_eq!(opts.theme, SnapshotTheme::Dark);
        assert_eq!(opts.rotate, 0);
        assert!(!opts.show_header);

        let default_opts = resolve_snapshot_options(&SnapshotQuery {
            w: None,
            h: None,
            fit: None,
            format: None,
            quality: None,
            max_kb: None,
            theme: None,
            rotate: None,
            header: None,
            lang: None,
            nocache: None,
        });
        assert_eq!(default_opts.width, 1920);
        assert_eq!(default_opts.target_height, None);
        assert_eq!(default_opts.fit, SnapshotFit::Clip);
        assert_eq!(default_opts.format, SnapshotFormat::Png);
        assert_eq!(default_opts.quality, 85);
        assert_eq!(default_opts.max_kb, None);
        assert_eq!(default_opts.theme, SnapshotTheme::Light);
        assert_eq!(default_opts.rotate, 0);
        assert!(!default_opts.show_header);
        assert_eq!(effective_clip_height(&default_opts), 1080);

        let qhd_opts = resolve_snapshot_options(&SnapshotQuery {
            w: Some(2560),
            h: None,
            fit: None,
            format: None,
            quality: None,
            max_kb: None,
            theme: None,
            rotate: None,
            header: None,
            lang: None,
            nocache: None,
        });
        assert_eq!(effective_clip_height(&qhd_opts), 1440);

        let uhd_opts = resolve_snapshot_options(&SnapshotQuery {
            w: Some(3840),
            h: None,
            fit: None,
            format: None,
            quality: None,
            max_kb: None,
            theme: None,
            rotate: None,
            header: None,
            lang: None,
            nocache: None,
        });
        assert_eq!(effective_clip_height(&uhd_opts), 2160);
    }

    #[test]
    fn ephemeral_snapshot_token_lifecycle_and_drop_cleanup() {
        let tok_val;
        {
            let guard = mint_ephemeral_snapshot_token("dash-xyz");
            tok_val = guard.token.clone();
            assert!(tok_val.starts_with("_snap_"));
            let looked = lookup_ephemeral_snapshot_token(&tok_val).expect("token should exist");
            assert_eq!(looked.dashboard_id, "dash-xyz");
            assert!(!looked.permissions.allow_interactive);
        }
        assert!(
            lookup_ephemeral_snapshot_token(&tok_val).is_none(),
            "token must be removed on Drop"
        );
    }

    #[test]
    fn post_process_full_fit_clip_and_rotate() {
        let raw_tall = encode_synthetic_png(800, 1200);

        let full_opts = resolve_snapshot_options(&SnapshotQuery {
            w: Some(800),
            h: None,
            fit: Some("full".to_string()),
            format: Some("png".to_string()),
            quality: None,
            max_kb: None,
            theme: None,
            rotate: None,
            header: None,
            lang: None,
            nocache: None,
        });
        let (full_bytes, fw, fh, _) =
            post_process_snapshot_image(&raw_tall, &full_opts).expect("full post-process");
        assert_eq!((fw, fh), (800, 1200));
        assert!(full_bytes.starts_with(&[0x89, b'P', b'N', b'G']));
        assert_eq!(
            image::load_from_memory(&full_bytes).unwrap().color(),
            image::ColorType::Rgb8
        );

        let fit_opts = resolve_snapshot_options(&SnapshotQuery {
            w: Some(800),
            h: Some(480),
            fit: Some("fit".to_string()),
            format: Some("jpg".to_string()),
            quality: Some(85),
            max_kb: None,
            theme: None,
            rotate: Some(90),
            header: None,
            lang: None,
            nocache: None,
        });
        let (fit_bytes, rw, rh, _) =
            post_process_snapshot_image(&raw_tall, &fit_opts).expect("fit+rotate post-process");
        // 800x480 rotated 90 degrees => 480x800 JPEG
        assert_eq!((rw, rh), (480, 800));
        assert_eq!(&fit_bytes[0..2], &[0xFF, 0xD8]);

        let clip_opts = resolve_snapshot_options(&SnapshotQuery {
            w: Some(800),
            h: Some(480),
            fit: Some("clip".to_string()),
            format: Some("png".to_string()),
            quality: None,
            max_kb: None,
            theme: None,
            rotate: None,
            header: None,
            lang: None,
            nocache: None,
        });
        let (_, cw, ch, _) =
            post_process_snapshot_image(&raw_tall, &clip_opts).expect("clip post-process");
        assert_eq!((cw, ch), (800, 480));

        // Explicit fit=clip with h omitted must crop using 16:9 widescreen ratio
        let raw_1200 = encode_synthetic_png(1200, 1800);
        let auto_clip_opts = resolve_snapshot_options(&SnapshotQuery {
            w: Some(1200),
            h: None,
            fit: Some("clip".to_string()),
            format: Some("png".to_string()),
            quality: None,
            max_kb: None,
            theme: None,
            rotate: None,
            header: None,
            lang: None,
            nocache: None,
        });
        let (_, acw, ach, _) =
            post_process_snapshot_image(&raw_1200, &auto_clip_opts).expect("auto clip");
        assert_eq!((acw, ach), (1200, 675));

        // Bare defaults (w/h/fit all omitted) crop to 1920x1080 Full HD landscape viewport
        let raw_1920 = encode_synthetic_png(1920, 2400);
        let default_clip_opts = resolve_snapshot_options(&SnapshotQuery {
            w: None,
            h: None,
            fit: None,
            format: None,
            quality: None,
            max_kb: None,
            theme: None,
            rotate: None,
            header: None,
            lang: None,
            nocache: None,
        });
        let (_, dcw, dch, _) =
            post_process_snapshot_image(&raw_1920, &default_clip_opts).expect("default clip");
        assert_eq!((dcw, dch), (1920, 1080));
    }

    #[test]
    fn post_process_max_kb_enforces_size_cap() {
        // High-entropy deterministic 1200x800 image (> 50 KB initially in both JPEG and PNG)
        let img = RgbaImage::from_fn(1200, 800, |x, y| {
            let h = x
                .wrapping_mul(374761393)
                .wrapping_add(y.wrapping_mul(668265263));
            let m = (h ^ (h >> 13)).wrapping_mul(1274126177);
            Rgba([
                ((m >> 16) ^ x) as u8,
                ((m >> 8) ^ y) as u8,
                (m ^ (x.wrapping_add(y))) as u8,
                255,
            ])
        });
        let mut raw_png = Vec::new();
        PngEncoder::new(&mut raw_png)
            .write_image(img.as_raw(), 1200, 800, image::ExtendedColorType::Rgba8)
            .unwrap();

        let jpg_opts = resolve_snapshot_options(&SnapshotQuery {
            w: Some(1200),
            h: Some(800),
            fit: Some("clip".to_string()),
            format: Some("jpg".to_string()),
            quality: Some(95),
            max_kb: Some(50),
            theme: None,
            rotate: None,
            header: None,
            lang: None,
            nocache: None,
        });
        let (jpg_bytes, jw, jh, _) =
            post_process_snapshot_image(&raw_png, &jpg_opts).expect("capped jpeg");
        assert!(
            jpg_bytes.len() <= 50 * 1024,
            "JPEG len {} exceeded 50 KB",
            jpg_bytes.len()
        );
        let decoded_jpg = image::load_from_memory(&jpg_bytes).unwrap();
        assert_eq!((jw, jh), (decoded_jpg.width(), decoded_jpg.height()));

        let png_opts = resolve_snapshot_options(&SnapshotQuery {
            w: Some(1200),
            h: Some(800),
            fit: Some("clip".to_string()),
            format: Some("png".to_string()),
            quality: None,
            max_kb: Some(700),
            theme: None,
            rotate: None,
            header: None,
            lang: None,
            nocache: None,
        });
        let (png_bytes, pw, ph, _) =
            post_process_snapshot_image(&raw_png, &png_opts).expect("capped png");
        assert!(
            png_bytes.len() <= 700 * 1024,
            "PNG len {} exceeded 700 KB",
            png_bytes.len()
        );
        let decoded_png = image::load_from_memory(&png_bytes).unwrap();
        assert_eq!(decoded_png.color(), image::ColorType::Rgb8);
        assert_eq!((pw, ph), (decoded_png.width(), decoded_png.height()));
    }

    #[test]
    fn snapshot_egress_blocks_loopback_and_metadata_but_keeps_dashboard_content() {
        let egress = SnapshotEgress {
            page_origin: parse_url_origin("http://127.0.0.1:9375/share/tok?snapshot=1").unwrap(),
            api_port: 9375,
        };
        use SnapshotRequestVerdict::{Allow, Block};

        // The page's own assets and proxy calls, plus the same origin spelled with
        // another loopback name.
        for url in [
            "http://127.0.0.1:9375/assets/index-BXk.js",
            "http://127.0.0.1:9375/api/share/tok/proxy/devices/current-batch",
            "http://localhost:9375/api/images/cam-01/image/latest.jpg",
            "http://[::1]:9375/api/health",
        ] {
            assert_eq!(egress.verdict(url), Allow, "must allow {url}");
        }
        // Ordinary dashboard content: LAN camera, CDN tiles, fonts, non-network schemes.
        for url in [
            "http://192.168.31.50/snapshot.jpg",
            "https://tile.openstreetmap.org/12/3400/1633.png",
            "https://fonts.googleapis.com/css2?family=Noto+Sans+SC",
            "http://neomind.local:9375/api/health",
            "data:image/png;base64,iVBORw0KGgo=",
            "blob:http://127.0.0.1:9375/8c5f",
            "about:blank",
        ] {
            assert_eq!(egress.verdict(url), Allow, "must allow {url}");
        }
        // Loopback on any OTHER port (LLM server, MQTT, local admin UIs) and metadata.
        for url in [
            "http://127.0.0.1:29375/props",
            "http://localhost:1883/",
            "http://[::1]:8080/admin",
            "http://0.0.0.0:8080/",
            "http://169.254.169.254/latest/meta-data/",
            "http://[fe80::1]/",
            "http://100.100.100.200/latest/meta-data/",
            "http://metadata.google.internal/computeMetadata/v1/",
        ] {
            assert_eq!(egress.verdict(url), Block, "must block {url}");
        }
    }

    #[test]
    fn snapshot_egress_is_not_fooled_by_alternate_loopback_spellings() {
        let egress = SnapshotEgress {
            page_origin: parse_url_origin("http://127.0.0.1:9375/share/tok").unwrap(),
            api_port: 9375,
        };
        for url in [
            "http://2130706433:8080/",         // decimal 127.0.0.1
            "http://127.1:8080/",              // short form
            "http://0177.0.0.1:8080/",         // octal
            "http://0x7f.1:8080/",             // hex
            "http://LOCALHOST.:8080/",         // case + FQDN dot
            "http://user@127.0.0.1:8080/",     // userinfo
            "http://127.0.0.1\t:8080/",        // tab, which a browser strips
            "http://[::ffff:127.0.0.1]:8080/", // IPv4-mapped IPv6
            "http://[fe80::1%25eth0]:8080/",   // zoned link-local
            "http://2852039166/",              // decimal 169.254.169.254
        ] {
            assert_eq!(
                egress.verdict(url),
                SnapshotRequestVerdict::Block,
                "must block {url}"
            );
        }
    }

    #[test]
    fn snapshot_render_limit_counts_only_actual_renders_per_key() {
        let limiter = snapshot_render_limiter(2);
        let refused = |key: &str| snapshot_render_limit_exceeded(&limiter, key).is_err();
        assert!(!refused("share:a") && !refused("share:a"));
        assert!(
            refused("share:a"),
            "third render in the window must be refused"
        );
        assert!(!refused("share:b"), "the budget is per key");
    }

    #[tokio::test]
    async fn capture_errors_keep_their_message_only_timeout_reads_as_timeout() {
        assert_eq!(
            settle_capture_result(Ok(Ok(vec![1, 2, 3]))).unwrap(),
            vec![1, 2, 3]
        );
        assert_eq!(
            settle_capture_result(Ok(Err("Frontend UI is not served".into()))).unwrap_err(),
            "Frontend UI is not served"
        );
        // `Elapsed` has no public constructor — get a real one from a future that
        // never completes.
        let elapsed = tokio::time::timeout(
            Duration::from_millis(5),
            std::future::pending::<Result<Vec<u8>, String>>(),
        )
        .await
        .expect_err("a pending future must time out");
        assert_eq!(
            settle_capture_result(Err(elapsed)).unwrap_err(),
            "Timed out capturing dashboard snapshot via Chrome/Edge"
        );
    }

    #[test]
    fn busy_response_is_503_with_retry_after() {
        let resp = build_busy_response();
        assert_eq!(resp.status(), StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(
            resp.headers()
                .get(header::RETRY_AFTER)
                .and_then(|v| v.to_str().ok()),
            Some("2")
        );
    }

    #[test]
    fn extract_loopback_origin_accepts_only_loopback_http() {
        assert_eq!(
            extract_loopback_origin("http://localhost:5173/share/abc?x=1").as_deref(),
            Some("http://localhost:5173")
        );
        assert_eq!(
            extract_loopback_origin("http://127.0.0.1:5173/").as_deref(),
            Some("http://127.0.0.1:5173")
        );
        assert_eq!(
            extract_loopback_origin("http://[::1]:5173/dash").as_deref(),
            Some("http://[::1]:5173")
        );
        assert_eq!(
            extract_loopback_origin("http://localhost").as_deref(),
            Some("http://localhost")
        );
        assert!(extract_loopback_origin("https://evil.com/x").is_none());
        assert!(extract_loopback_origin("http://192.168.1.5:5173").is_none());
        assert!(extract_loopback_origin("http://localhost@evil.com:5173").is_none());
        assert!(extract_loopback_origin("javascript:alert(1)").is_none());
    }

    #[test]
    fn snapshot_query_accepts_numeric_and_text_booleans() {
        let uri1: axum::http::Uri = "/snapshot?w=800&h=480&max_kb=700&header=0&nocache=1"
            .parse()
            .unwrap();
        let q1 = Query::<SnapshotQuery>::try_from_uri(&uri1).unwrap().0;
        assert_eq!(q1.max_kb, Some(700));
        assert_eq!(q1.header, Some(false));
        assert_eq!(q1.nocache, Some(true));

        let uri2: axum::http::Uri = "/snapshot?header=true&nocache=0".parse().unwrap();
        let q2 = Query::<SnapshotQuery>::try_from_uri(&uri2).unwrap().0;
        assert_eq!(q2.header, Some(true));
        assert_eq!(q2.nocache, Some(false));

        let uri3: axum::http::Uri = "/snapshot?w=1200".parse().unwrap();
        let q3 = Query::<SnapshotQuery>::try_from_uri(&uri3).unwrap().0;
        assert_eq!(q3.max_kb, None);
        assert_eq!(q3.header, None);
        assert_eq!(q3.nocache, None);

        let uri_bad: axum::http::Uri = "/snapshot?header=invalid".parse().unwrap();
        assert!(Query::<SnapshotQuery>::try_from_uri(&uri_bad).is_err());
    }

    fn is_chrome_launch_environment_error(err: &str) -> bool {
        err.contains("Timed out waiting for Chrome DevToolsActivePort")
            || err.contains("Chrome exited before DevTools became ready")
            || err.contains("Failed to spawn browser")
    }

    #[tokio::test]
    async fn cdp_captures_real_html_when_host_browser_installed() {
        let Some(browser) = find_headless_browser() else {
            eprintln!("No host Chrome/Edge/Chromium installed; skipping live CDP test");
            return;
        };

        // Opt-out of the live browser probe on CI unless explicitly requested —
        // Actions runners ship Chrome but cold start is flaky under load, and the
        // egress / post-process unit tests already cover the deterministic surface.
        if std::env::var_os("CI").is_some() && !env_flag_truthy("NEOMIND_CDP_LIVE") {
            eprintln!(
                "CI without NEOMIND_CDP_LIVE=1; skipping live CDP probe (browser={})",
                browser.display()
            );
            return;
        }

        let opts = resolve_snapshot_options(&SnapshotQuery {
            w: Some(800),
            h: Some(480),
            fit: Some("fit".to_string()),
            format: Some("png".to_string()),
            quality: None,
            max_kb: None,
            theme: None,
            rotate: None,
            header: Some(true),
            lang: None,
            nocache: None,
        });

        let html = "data:text/html,<html><body style='margin:0;background:%230f172a;color:%23f8fafc;display:flex;align-items:center;justify-content:center;height:480px;font-family:sans-serif'><h1>NeoMind CDP Snapshot</h1></body></html>";
        let raw_png = match capture_page_png_via_cdp(&browser, html, &opts, false).await {
            Ok(png) => png,
            Err(err) if is_chrome_launch_environment_error(&err) => {
                eprintln!(
                    "Host browser could not expose DevTools in time; skipping live CDP test: {err}"
                );
                return;
            }
            Err(err) => panic!("host Chrome CDP capture must succeed: {err}"),
        };
        let (final_bytes, w, h, etag) =
            post_process_snapshot_image(&raw_png, &opts).expect("post-process must succeed");
        assert!(final_bytes.starts_with(&[0x89, b'P', b'N', b'G']));
        assert_eq!((w, h), (800, 480));
        assert!(etag.starts_with('"') && etag.ends_with('"'));
        let decoded = image::load_from_memory(&final_bytes).unwrap().to_rgba8();
        // Verify top-left pixel rendered the requested CSS dark slate background (#0f172a)
        let px = decoded.get_pixel(4, 4);
        assert!(
            px[0] < 30 && px[1] < 40 && px[2] < 60,
            "expected CSS dark slate pixel, got {:?}",
            px
        );
    }

    #[test]
    fn ek410_native_frame_exact_960000_bytes_and_layout() {
        let base_opts = resolve_snapshot_options(&SnapshotQuery {
            w: Some(800),
            h: Some(480),
            fit: Some("full".to_string()),
            format: Some("ek410-frame".to_string()),
            quality: None,
            max_kb: Some(300),
            theme: None,
            rotate: None,
            header: None,
            lang: None,
            nocache: None,
        });
        assert_eq!(base_opts.format, SnapshotFormat::Ek410);
        assert_eq!(base_opts.format.as_str(), "ek410-frame");
        assert_eq!(base_opts.width, 1600);
        assert_eq!(base_opts.target_height, Some(1200));
        assert_eq!(base_opts.fit, SnapshotFit::Fit);
        assert_eq!(base_opts.max_kb, None);

        for alias in ["ek410", "ek410-raw", "ek410_raw"] {
            assert_eq!(
                SnapshotFormat::from_param(Some(alias)),
                SnapshotFormat::Ek410
            );
        }

        let rot_opts = resolve_snapshot_options(&SnapshotQuery {
            w: None,
            h: None,
            fit: None,
            format: Some("ek410_raw".to_string()),
            quality: None,
            max_kb: None,
            theme: None,
            rotate: Some(90),
            header: None,
            lang: None,
            nocache: None,
        });
        assert_eq!(rot_opts.width, 1200);
        assert_eq!(rot_opts.target_height, Some(1600));

        // 1. Solid ink colors produce exact packed nibbles and 960,000-byte frames.
        for (rgb_px, expected_byte) in [
            ([0, 0, 0], 0x00u8),
            ([255, 255, 255], 0x11),
            ([240, 210, 30], 0x22),
            ([200, 30, 30], 0x33),
            ([30, 60, 170], 0x55),
            ([30, 130, 60], 0x66),
        ] {
            let frame = encode_ek410_native_frame(&image::RgbImage::from_pixel(
                1600,
                1200,
                image::Rgb(rgb_px),
            ));
            assert_eq!(frame.len(), EK410_FRAME_BYTES);
            assert!(
                frame.iter().all(|&b| b == expected_byte),
                "solid {:?} did not fill cleanly with 0x{:02X}",
                rgb_px,
                expected_byte
            );
        }

        // 1b. Cream / light grey-blue fills (channel spread 10..31, light) are clean paper.
        for px in [[245, 235, 215], [225, 232, 245], [235, 235, 235]] {
            let f =
                encode_ek410_native_frame(&image::RgbImage::from_pixel(1600, 1200, image::Rgb(px)));
            assert!(
                f.iter().all(|&b| b == 0x11),
                "light fill {:?} must be plain white",
                px
            );
        }

        // 2. Neutral mid-grey must emit ONLY black (0x0) and white (0x1) nibbles (no color speckle).
        let grey_frame = encode_ek410_native_frame(&image::RgbImage::from_pixel(
            1600,
            1200,
            image::Rgb([128, 128, 128]),
        ));
        assert_eq!(grey_frame.len(), EK410_FRAME_BYTES);
        assert!(
            grey_frame
                .iter()
                .all(|&b| matches!(b >> 4, 0x0 | 0x1) && matches!(b & 0x0F, 0x0 | 0x1))
        );

        // 2b. Sky-blue gradient stay blue+white with OKLab wC=12 (no green-ink cast).
        let sky_frame = encode_ek410_native_frame(&image::RgbImage::from_pixel(
            1600,
            1200,
            image::Rgb([120, 180, 235]),
        ));
        assert_eq!(sky_frame.len(), EK410_FRAME_BYTES);
        let mut has_blue = false;
        let mut has_green = false;
        for &b in &sky_frame {
            for nib in [b >> 4, b & 0x0F] {
                if nib == 0x5 {
                    has_blue = true;
                } else if nib == 0x6 {
                    has_green = true;
                }
            }
        }
        assert!(has_blue, "sky blue should use blue ink");
        assert!(!has_green, "sky blue must not cast green ink");

        // 3. Exact dual-IC coordinate mapping (matching EK410/tools/frame_convert.py):
        // White background with 3 colored corner markers.
        let mut marker_img = image::RgbImage::from_pixel(1600, 1200, image::Rgb([255, 255, 255]));
        marker_img.put_pixel(0, 1199, image::Rgb([200, 30, 30])); // red (0x3) -> byte 0 high nibble
        marker_img.put_pixel(0, 599, image::Rgb([30, 60, 170])); // blue (0x5) -> byte 480_000 high nibble
        marker_img.put_pixel(1599, 0, image::Rgb([30, 130, 60])); // green (0x6) -> byte 959_999 low nibble
        let mut raw_png = Vec::new();
        PngEncoder::new(&mut raw_png)
            .write_image(
                marker_img.as_raw(),
                1600,
                1200,
                image::ExtendedColorType::Rgb8,
            )
            .unwrap();
        let clip_opts = resolve_snapshot_options(&SnapshotQuery {
            w: None,
            h: None,
            fit: Some("clip".to_string()),
            format: Some("ek410".to_string()),
            quality: None,
            max_kb: None,
            theme: None,
            rotate: None,
            header: None,
            lang: None,
            nocache: None,
        });
        let (frame, out_w, out_h, _) =
            post_process_snapshot_image(&raw_png, &clip_opts).expect("ek410 clip");
        assert_eq!((out_w, out_h), (1600, 1200));
        assert_eq!(frame.len(), 960_000);
        assert_ne!(&frame[..4], &[0x89, b'P', b'N', b'G']);
        assert_eq!(frame[0] >> 4, 0x3);
        assert_eq!(frame[480_000] >> 4, 0x5);
        assert_eq!(frame[959_999] & 0x0F, 0x6);
        assert!(frame.iter().all(|&b| {
            matches!(b >> 4, 0x0 | 0x1 | 0x2 | 0x3 | 0x5 | 0x6)
                && matches!(b & 0x0F, 0x0 | 0x1 | 0x2 | 0x3 | 0x5 | 0x6)
        }));
    }

    #[tokio::test]
    async fn ek410_response_keeps_exact_content_length_through_compression_layer() {
        use axum::{Router, body::Body, http::Request, routing::get};
        use tower::ServiceExt;

        let app = Router::new()
            .route(
                "/snap",
                get(|| async {
                    build_image_response(
                        vec![0x11; EK410_FRAME_BYTES],
                        SnapshotFormat::Ek410.content_type(),
                        1600,
                        1200,
                        "\"ek410-test\"",
                    )
                }),
            )
            .layer(tower_http::compression::CompressionLayer::new().br(true));

        let req = Request::builder()
            .uri("/snap")
            .header(header::ACCEPT_ENCODING, "gzip, br")
            .body(Body::empty())
            .unwrap();
        let resp = app.oneshot(req).await.unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        assert_eq!(
            resp.headers()
                .get(header::CONTENT_LENGTH)
                .and_then(|v| v.to_str().ok()),
            Some("960000")
        );
        assert!(resp.headers().get(header::CONTENT_ENCODING).is_none());
        assert_eq!(
            resp.headers()
                .get("X-EK410-Frame")
                .and_then(|v| v.to_str().ok()),
            Some("native-4bpp-960000")
        );
        assert_eq!(
            resp.headers()
                .get(header::VARY)
                .and_then(|v| v.to_str().ok()),
            Some("Accept-Language")
        );
    }

    #[test]
    fn snapshot_lang_normalization_and_accept_language_respects_zero_q() {
        assert_eq!(normalize_snapshot_lang(Some("zh-CN")), Some("zh"));
        assert_eq!(normalize_snapshot_lang(Some(" EN-us ")), Some("en"));
        assert_eq!(normalize_snapshot_lang(Some("fr-FR")), None);

        let mut headers = HeaderMap::new();
        headers.insert(
            header::ACCEPT_LANGUAGE,
            "zh-CN,zh;q=0.9,en;q=0.8".parse().unwrap(),
        );
        assert_eq!(lang_from_accept_language(&headers), Some("zh"));

        let mut zero_q = HeaderMap::new();
        zero_q.insert(
            header::ACCEPT_LANGUAGE,
            "zh-CN;q=0, en;q=1".parse().unwrap(),
        );
        assert_eq!(lang_from_accept_language(&zero_q), Some("en"));

        let not_mod = build_not_modified_response("\"etag-1\"");
        assert_eq!(
            not_mod
                .headers()
                .get(header::VARY)
                .and_then(|v| v.to_str().ok()),
            Some("Accept-Language")
        );
    }

    #[test]
    fn browser_launch_unavailable_detects_snap_shim_not_page_timeout() {
        assert!(is_browser_launch_unavailable(
            "Chrome exited before DevTools became ready (status: exit status: 1); chrome stderr: Command '/usr/bin/chromium-browser' requires the chromium snap to be installed."
        ));
        assert!(!is_browser_launch_unavailable(
            "Timed out waiting for page load"
        ));
    }
}

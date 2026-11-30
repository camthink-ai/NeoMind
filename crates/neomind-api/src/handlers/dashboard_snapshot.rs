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
    http::{header, HeaderMap, StatusCode},
    response::{IntoResponse, Response},
};
use base64::Engine;
use futures::{SinkExt, StreamExt};
use image::{
    codecs::{jpeg::JpegEncoder, png::PngEncoder},
    imageops::{self, FilterType},
    DynamicImage, ImageEncoder, Rgba, RgbaImage,
};
use neomind_storage::dashboards::{Dashboard, SharePermissions, ShareToken};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::{
    collections::HashMap,
    path::{Path as FsPath, PathBuf},
    process::Stdio,
    sync::{Arc, Mutex, OnceLock},
    time::{Duration, Instant},
};
use tokio::sync::Semaphore;
use tokio_tungstenite::tungstenite::{protocol::WebSocketConfig, Message as WsMessage};

use crate::{
    handlers::{
        dashboards::{resolve_dashboard, validate_share_token},
        ServerState,
    },
    models::error::ErrorResponse,
};

const SNAPSHOT_CACHE_TTL: Duration = Duration::from_secs(15);
const SNAPSHOT_CACHE_MAX_ENTRIES: usize = 64;
const SNAPSHOT_MAX_CONCURRENT_RENDERS: usize = 4;
const EPHEMERAL_TOKEN_TTL: Duration = Duration::from_secs(30);
const CDP_CAPTURE_TIMEOUT: Duration = Duration::from_secs(25);
const DEVTOOLS_PORT_TIMEOUT: Duration = Duration::from_secs(6);
const SPA_READY_TIMEOUT: Duration = Duration::from_secs(15);
const DATA_READY_TIMEOUT: Duration = Duration::from_secs(5);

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

#[derive(Debug, Clone, Deserialize)]
pub struct SnapshotQuery {
    /// Target width in pixels (default 1200, clamped 200..=2400)
    pub w: Option<u32>,
    /// Target height in pixels (240..=2400; omit for full-length tall image)
    pub h: Option<u32>,
    /// Layout fit mode: "auto" (default: full if h omitted else fit), "full" (tall image), "fit" (scale whole board), "clip" (top viewport)
    pub fit: Option<String>,
    /// Output format: "png" (default) or "jpg" / "jpeg"
    pub format: Option<String>,
    /// JPEG quality 30..=100 (default 88)
    pub quality: Option<u8>,
    /// Theme: "light" (default) or "dark"
    pub theme: Option<String>,
    /// High-contrast E-ink layout mode (default false)
    #[serde(default, deserialize_with = "deserialize_flexible_opt_bool")]
    pub eink: Option<bool>,
    /// Dithering palette: "full" (default), "bw", "gray4", "bwr", "bwry", "6c"
    pub palette: Option<String>,
    /// E-ink dithering algorithm: "atkinson" (default), "floyd", "none"
    pub dither: Option<String>,
    /// Output rotation degrees: 0 (default), 90, 180, 270
    pub rotate: Option<u16>,
    /// Show top dashboard title bar (default true)
    #[serde(default, deserialize_with = "deserialize_flexible_opt_bool")]
    pub header: Option<bool>,
    /// Bypass 15s server cache (default false)
    #[serde(default, deserialize_with = "deserialize_flexible_opt_bool")]
    pub nocache: Option<bool>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SnapshotFormat {
    Png,
    Jpeg,
}

impl SnapshotFormat {
    fn from_param(s: Option<&str>) -> Self {
        match s.map(|v| v.trim().to_ascii_lowercase()).as_deref() {
            Some("jpg") | Some("jpeg") => Self::Jpeg,
            _ => Self::Png,
        }
    }

    fn content_type(self) -> &'static str {
        match self {
            Self::Png => "image/png",
            Self::Jpeg => "image/jpeg",
        }
    }

    fn as_str(self) -> &'static str {
        match self {
            Self::Png => "png",
            Self::Jpeg => "jpg",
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
pub enum EinkPalette {
    Full,
    Bw,
    Gray4,
    Bwr,
    Bwry,
    SixColor,
}

impl EinkPalette {
    pub fn from_param(s: Option<&str>) -> Self {
        match s.map(|v| v.trim().to_ascii_lowercase()).as_deref() {
            Some("bw") | Some("1bit") | Some("mono") => Self::Bw,
            Some("gray4") | Some("grey4") | Some("4gray") => Self::Gray4,
            Some("bwr") | Some("3c") => Self::Bwr,
            Some("bwry") | Some("4c") => Self::Bwry,
            Some("6c") | Some("spectra6") | Some("6color") => Self::SixColor,
            _ => Self::Full,
        }
    }

    fn as_str(self) -> &'static str {
        match self {
            Self::Full => "full",
            Self::Bw => "bw",
            Self::Gray4 => "gray4",
            Self::Bwr => "bwr",
            Self::Bwry => "bwry",
            Self::SixColor => "6c",
        }
    }

    fn colors(self) -> &'static [[u8; 3]] {
        match self {
            Self::Full => &[],
            Self::Bw => &[[0, 0, 0], [255, 255, 255]],
            Self::Gray4 => &[[0, 0, 0], [85, 85, 85], [170, 170, 170], [255, 255, 255]],
            Self::Bwr => &[[0, 0, 0], [255, 255, 255], [220, 38, 38]],
            Self::Bwry => &[[0, 0, 0], [255, 255, 255], [220, 38, 38], [234, 179, 8]],
            Self::SixColor => &[
                [0, 0, 0],
                [255, 255, 255],
                [220, 38, 38],
                [234, 179, 8],
                [22, 163, 74],
                [37, 99, 235],
            ],
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EinkDither {
    Atkinson,
    FloydSteinberg,
    None,
}

impl EinkDither {
    pub fn from_param(s: Option<&str>) -> Self {
        match s.map(|v| v.trim().to_ascii_lowercase()).as_deref() {
            Some("floyd") | Some("floyd-steinberg") | Some("fs") => Self::FloydSteinberg,
            Some("none") | Some("threshold") | Some("nearest") => Self::None,
            _ => Self::Atkinson,
        }
    }

    fn as_str(self) -> &'static str {
        match self {
            Self::Atkinson => "atkinson",
            Self::FloydSteinberg => "floyd",
            Self::None => "none",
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
    fn from_param(s: Option<&str>, has_explicit_height: bool) -> Self {
        match s.map(|v| v.trim().to_ascii_lowercase()).as_deref() {
            Some("full") => Self::Full,
            Some("fit") | Some("contain") => Self::Fit,
            Some("clip") | Some("crop") => Self::Clip,
            _ => {
                if has_explicit_height {
                    Self::Fit
                } else {
                    Self::Full
                }
            }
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
    pub theme: SnapshotTheme,
    pub eink: bool,
    pub palette: EinkPalette,
    pub dither: EinkDither,
    pub rotate: u16,
    pub show_header: bool,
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
        ("w" = Option<u32>, Query, description = "Width in pixels (200..=2400, default 1200)"),
        ("h" = Option<u32>, Query, description = "Height in pixels (240..=2400; omit for full-length tall image)"),
        ("fit" = Option<String>, Query, description = "Layout fit: auto, full (tall image), fit (scale whole board), clip (top viewport)"),
        ("format" = Option<String>, Query, description = "Image format: png (default) or jpg"),
        ("quality" = Option<u8>, Query, description = "JPEG quality 30..=100 (default 88)"),
        ("theme" = Option<String>, Query, description = "Theme: light (default) or dark"),
        ("eink" = Option<bool>, Query, description = "High-contrast E-ink layout mode"),
        ("palette" = Option<String>, Query, description = "E-ink palette: full, bw, gray4, bwr, bwry, 6c"),
        ("dither" = Option<String>, Query, description = "E-ink dithering algorithm: atkinson (default, crisp UI), floyd (serpentine Floyd-Steinberg, best for photos), none (sharp threshold)"),
        ("rotate" = Option<u16>, Query, description = "Clockwise rotation degrees: 0, 90, 180, 270"),
        ("header" = Option<bool>, Query, description = "Show top title bar"),
        ("nocache" = Option<bool>, Query, description = "Bypass 15s cache")
    ),
    responses(
        (status = 200, description = "Captured dashboard PNG/JPEG image"),
        (status = 304, description = "Not Modified (matching ETag)"),
        (status = 404, description = "Share link or dashboard not found"),
        (status = 410, description = "Share link expired"),
        (status = 503, description = "Headless Chrome/Edge/Chromium not installed on host"),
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

    if let Some(exp) = share.expires_at {
        if chrono::Utc::now().timestamp() > exp {
            return ErrorResponse::new("GONE", "This share link has expired", StatusCode::GONE)
                .into_response();
        }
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

    render_and_serve_dashboard_snapshot(&dashboard, &share.token, &query, &req_headers).await
}

/// Capture a live dashboard snapshot via host-installed Chrome/Edge/Chromium (authenticated — JWT or API key).
#[utoipa::path(
    get,
    path = "/api/dashboards/{id}/snapshot",
    tag = "dashboards",
    params(
        ("id" = String, Path, description = "Dashboard ID or name"),
        ("w" = Option<u32>, Query, description = "Width in pixels (200..=2400, default 1200)"),
        ("h" = Option<u32>, Query, description = "Height in pixels (240..=2400; omit for full-length tall image)"),
        ("fit" = Option<String>, Query, description = "Layout fit: auto, full (tall image), fit (scale whole board), clip (top viewport)"),
        ("format" = Option<String>, Query, description = "Image format: png (default) or jpg"),
        ("quality" = Option<u8>, Query, description = "JPEG quality 30..=100 (default 88)"),
        ("theme" = Option<String>, Query, description = "Theme: light (default) or dark"),
        ("eink" = Option<bool>, Query, description = "High-contrast E-ink layout mode"),
        ("palette" = Option<String>, Query, description = "E-ink palette: full, bw, gray4, bwr, bwry, 6c"),
        ("dither" = Option<String>, Query, description = "E-ink dithering algorithm: atkinson (default, crisp UI), floyd (serpentine Floyd-Steinberg, best for photos), none (sharp threshold)"),
        ("rotate" = Option<u16>, Query, description = "Clockwise rotation degrees: 0, 90, 180, 270"),
        ("header" = Option<bool>, Query, description = "Show top title bar"),
        ("nocache" = Option<bool>, Query, description = "Bypass 15s cache")
    ),
    responses(
        (status = 200, description = "Captured dashboard PNG/JPEG image"),
        (status = 304, description = "Not Modified (matching ETag)"),
        (status = 404, description = "Dashboard not found"),
        (status = 503, description = "Headless Chrome/Edge/Chromium not installed on host"),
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
    render_and_serve_dashboard_snapshot(&dashboard, &guard.token, &query, &req_headers).await
}

async fn render_and_serve_dashboard_snapshot(
    dashboard: &Dashboard,
    render_token: &str,
    query: &SnapshotQuery,
    req_headers: &HeaderMap,
) -> Response {
    let opts = resolve_snapshot_options(query);
    let cache_key = format!(
        "{}:{}:{}:{:?}:{}:{}:{}:{}:{}:{}:{}:{}:{}",
        dashboard.id,
        dashboard.updated_at,
        opts.width,
        opts.target_height,
        opts.fit.as_str(),
        opts.format.as_str(),
        opts.quality,
        opts.theme.as_str(),
        opts.eink,
        opts.palette.as_str(),
        opts.dither.as_str(),
        opts.rotate,
        opts.show_header
    );

    let bypass_cache = query.nocache.unwrap_or(false);
    if !bypass_cache {
        let now = Instant::now();
        let hit = {
            let mut guard = snapshot_cache().lock().unwrap_or_else(|e| e.into_inner());
            guard.retain(|_, v| v.expires_at > now);
            guard.get(&cache_key).cloned()
        };
        if let Some(cached) = hit {
            if etag_matches(req_headers, &cached.etag) {
                return build_not_modified_response(&cached.etag);
            }
            return build_image_response(
                cached.bytes.as_ref().clone(),
                cached.content_type,
                cached.width,
                cached.height,
                &cached.etag,
            );
        }
    }

    let Some(browser_path) = find_headless_browser() else {
        return ErrorResponse::new(
            "HEADLESS_BROWSER_UNAVAILABLE",
            "Dashboard snapshot requires Google Chrome, Microsoft Edge, or Chromium installed on the host (or set NEOMIND_CHROME_PATH). No compatible browser was found.",
            StatusCode::SERVICE_UNAVAILABLE,
        )
        .into_response();
    };

    let _permit = match render_semaphore().acquire().await {
        Ok(p) => p,
        Err(_) => {
            return ErrorResponse::internal("Snapshot renderer unavailable").into_response();
        }
    };

    let base_url = resolve_snapshot_base_url(req_headers).await;
    let target_url = format!(
        "{}/share/{}?snapshot=1&theme={}&header={}&eink={}",
        base_url,
        render_token,
        opts.theme.as_str(),
        if opts.show_header { "1" } else { "0" },
        if opts.eink { "1" } else { "0" }
    );

    let raw_png = match capture_page_png_via_cdp(&browser_path, &target_url, &opts, true).await {
        Ok(png) => png,
        Err(e) => {
            tracing::warn!(error = %e, url = %target_url, "Dashboard CDP snapshot capture failed");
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
        if guard.len() >= SNAPSHOT_CACHE_MAX_ENTRIES {
            if let Some(oldest_key) = guard
                .iter()
                .min_by_key(|(_, v)| v.expires_at)
                .map(|(k, _)| k.clone())
            {
                guard.remove(&oldest_key);
            }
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
    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, content_type)
        .header("X-Snapshot-Width", width.to_string())
        .header("X-Snapshot-Height", height.to_string())
        .header(header::ETAG, etag)
        .header(header::CACHE_CONTROL, "public, max-age=15")
        .body(Body::from(bytes))
        .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response())
}

pub fn resolve_snapshot_options(query: &SnapshotQuery) -> ResolvedSnapshotOptions {
    let width = query.w.unwrap_or(1200).clamp(200, 2400);
    let target_height = query.h.map(|h| h.clamp(240, 2400));
    let fit = SnapshotFit::from_param(query.fit.as_deref(), target_height.is_some());
    let eink = query.eink.unwrap_or(false);
    let show_header = query.header.unwrap_or(true);
    let palette = match query.palette.as_deref() {
        Some(p) => EinkPalette::from_param(Some(p)),
        None if eink => EinkPalette::Bw,
        None => EinkPalette::Full,
    };
    let rotate = match query.rotate.unwrap_or(0) {
        90 | 180 | 270 => query.rotate.unwrap_or(0),
        _ => 0,
    };

    ResolvedSnapshotOptions {
        width,
        target_height,
        fit,
        format: SnapshotFormat::from_param(query.format.as_deref()),
        quality: query.quality.unwrap_or(88).clamp(30, 100),
        theme: if eink {
            SnapshotTheme::Light
        } else {
            SnapshotTheme::from_param(query.theme.as_deref())
        },
        eink,
        palette,
        dither: EinkDither::from_param(query.dither.as_deref()),
        rotate,
        show_header,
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
        if let Some(val) = req_headers.get(&hdr).and_then(|v| v.to_str().ok()) {
            if let Some(origin) = extract_loopback_origin(val) {
                return origin;
            }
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

#[cfg(target_os = "linux")]
fn should_disable_chrome_sandbox() -> bool {
    if std::env::var("NEOMIND_CHROME_NO_SANDBOX")
        .is_ok_and(|v| matches!(v.trim(), "1" | "true" | "TRUE"))
    {
        return true;
    }
    if let Ok(status) = std::fs::read_to_string("/proc/self/status") {
        for line in status.lines() {
            if let Some(rest) = line.strip_prefix("Uid:") {
                if rest.split_whitespace().next() == Some("0") {
                    return true;
                }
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

async fn cdp_call(
    ws: &mut CdpWs,
    next_id: &mut u64,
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

async fn wait_for_devtools_port(user_data_dir: &FsPath) -> Result<u16, String> {
    let port_file = user_data_dir.join("DevToolsActivePort");
    let deadline = Instant::now() + DEVTOOLS_PORT_TIMEOUT;
    while Instant::now() < deadline {
        if let Ok(raw) = tokio::fs::read_to_string(&port_file).await {
            if let Some(first_line) = raw.lines().next() {
                if let Ok(port) = first_line.trim().parse::<u16>() {
                    if port > 0 {
                        return Ok(port);
                    }
                }
            }
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    Err("Timed out waiting for Chrome DevToolsActivePort".to_string())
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
        .unwrap_or_else(|| ((opts.width as f32 * 2.0 / 3.0).round() as u32).clamp(240, 2400))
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
    cmd.arg("--headless=new")
        .arg("--remote-debugging-port=0")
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

    #[cfg(target_os = "linux")]
    if should_disable_chrome_sandbox() {
        cmd.arg("--no-sandbox").arg("--disable-dev-shm-usage");
    }

    cmd.arg("about:blank")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());

    let child = cmd
        .spawn()
        .map_err(|e| format!("Failed to spawn browser {}: {}", browser_path.display(), e))?;
    let guard = BrowserProcessGuard {
        child,
        user_data_dir: user_data_dir.clone(),
    };

    let capture_res = tokio::time::timeout(CDP_CAPTURE_TIMEOUT, async {
        let port = wait_for_devtools_port(&user_data_dir).await?;
        let ws_url = find_page_ws_url(port).await?;

        let ws_cfg = WebSocketConfig {
            max_message_size: Some(64 * 1024 * 1024),
            max_frame_size: Some(32 * 1024 * 1024),
            ..Default::default()
        };
        let (mut ws, _) = tokio_tungstenite::connect_async_with_config(&ws_url, Some(ws_cfg), false)
            .await
            .map_err(|e| format!("Failed to connect CDP WebSocket: {}", e))?;

        let mut next_id = 1u64;
        cdp_call(&mut ws, &mut next_id, "Page.enable", serde_json::json!({})).await?;
        cdp_call(
            &mut ws,
            &mut next_id,
            "Emulation.setDeviceMetricsOverride",
            serde_json::json!({
                "width": opts.width,
                "height": initial_h,
                "deviceScaleFactor": 1,
                "mobile": opts.width < 768,
            }),
        )
        .await?;

        cdp_call(
            &mut ws,
            &mut next_id,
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

        let max_allowed_h = (6_400_000 / opts.width.max(1)).clamp(240, 4800);
        let height_eval = cdp_call(
            &mut ws,
            &mut next_id,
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
                "Emulation.setDeviceMetricsOverride",
                serde_json::json!({
                    "width": opts.width,
                    "height": capture_h,
                    "deviceScaleFactor": 1,
                    "mobile": opts.width < 768,
                }),
            )
            .await?;
            tokio::time::sleep(Duration::from_millis(250)).await;
        }

        let shot = cdp_call(
            &mut ws,
            &mut next_id,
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

    capture_res.map_err(|_| "Timed out capturing dashboard snapshot via Chrome/Edge".to_string())?
}

/// Apply `fit`/`clip`, rotation, optional Floyd-Steinberg E-ink dithering, and PNG/JPEG encoding.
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

    if opts.palette != EinkPalette::Full {
        apply_palette_dither(&mut img, opts.palette, opts.dither);
    }

    let out_w = img.width();
    let out_h = img.height();

    let mut encoded = Vec::new();
    match opts.format {
        SnapshotFormat::Png => {
            let encoder = PngEncoder::new(&mut encoded);
            encoder
                .write_image(img.as_raw(), out_w, out_h, image::ExtendedColorType::Rgba8)
                .map_err(|e| format!("PNG encode failed: {}", e))?;
        }
        SnapshotFormat::Jpeg => {
            let rgb = DynamicImage::ImageRgba8(img).to_rgb8();
            let mut encoder = JpegEncoder::new_with_quality(&mut encoded, opts.quality);
            encoder
                .encode(
                    rgb.as_raw(),
                    rgb.width(),
                    rgb.height(),
                    image::ExtendedColorType::Rgb8,
                )
                .map_err(|e| format!("JPEG encode failed: {}", e))?;
        }
    }

    let hash = Sha256::digest(&encoded);
    let etag = format!("\"{}\"", hex::encode(&hash[..8]));
    Ok((encoded, out_w, out_h, etag))
}

/// Dither an RGBA image into the chosen E-ink palette using serpentine Atkinson (default),
/// serpentine damped Floyd-Steinberg, or direct threshold (`none`).
pub fn apply_palette_dither(img: &mut RgbaImage, palette: EinkPalette, dither: EinkDither) {
    let colors = palette.colors();
    if colors.is_empty() || img.width() == 0 || img.height() == 0 {
        return;
    }

    match palette {
        EinkPalette::Full => {}
        EinkPalette::Bw | EinkPalette::Gray4 => dither_monochrome(img, palette, dither),
        EinkPalette::Bwr | EinkPalette::Bwry | EinkPalette::SixColor => {
            dither_multicolor(img, colors, dither)
        }
    }
}

fn dither_monochrome(img: &mut RgbaImage, palette: EinkPalette, dither: EinkDither) {
    let w = img.width() as usize;
    let h = img.height() as usize;
    let mut lum: Vec<f32> = img
        .pixels()
        .map(|p| 0.2126 * p[0] as f32 + 0.7152 * p[1] as f32 + 0.0722 * p[2] as f32)
        .collect();

    let gray_levels: &[u8] = if palette == EinkPalette::Gray4 {
        &[0, 85, 170, 255]
    } else {
        &[0, 255]
    };

    for y in 0..h {
        let left_to_right = y % 2 == 0;
        let dir: isize = if left_to_right { 1 } else { -1 };
        for step in 0..w {
            let x = if left_to_right { step } else { w - 1 - step };
            let idx = y * w + x;
            let old = lum[idx];

            // Snap clean highlights & shadows directly without error diffusion
            // so card backgrounds stay spotless white and crisp text stays solid black.
            let (new_v, err) = if old >= 242.0 {
                (255u8, 0.0f32)
            } else if old <= 18.0 {
                (0u8, 0.0f32)
            } else {
                let mut best = gray_levels[0];
                let mut best_d = f32::MAX;
                for &lvl in gray_levels {
                    let d = (old - lvl as f32).abs();
                    if d < best_d {
                        best_d = d;
                        best = lvl;
                    }
                }
                (best, old - best as f32)
            };

            lum[idx] = new_v as f32;
            img.put_pixel(x as u32, y as u32, Rgba([new_v, new_v, new_v, 255]));

            if err == 0.0 || dither == EinkDither::None {
                continue;
            }

            let xi = x as isize;
            let yi = y as isize;
            let mut distribute = |dx: isize, dy: isize, weight: f32, err_val: f32| {
                let nx = xi + dx * dir;
                let ny = yi + dy;
                if nx >= 0 && (nx as usize) < w && ny >= 0 && (ny as usize) < h {
                    let ni = (ny as usize) * w + (nx as usize);
                    lum[ni] = (lum[ni] + err_val * weight).clamp(0.0, 255.0);
                }
            };

            match dither {
                EinkDither::Atkinson => {
                    let step_err = err.clamp(-128.0, 128.0) / 8.0;
                    distribute(1, 0, 1.0, step_err);
                    distribute(2, 0, 1.0, step_err);
                    distribute(-1, 1, 1.0, step_err);
                    distribute(0, 1, 1.0, step_err);
                    distribute(1, 1, 1.0, step_err);
                    distribute(0, 2, 1.0, step_err);
                }
                EinkDither::FloydSteinberg => {
                    let clamped = err.clamp(-112.0, 112.0);
                    distribute(1, 0, 7.0 / 16.0, clamped);
                    distribute(-1, 1, 3.0 / 16.0, clamped);
                    distribute(0, 1, 5.0 / 16.0, clamped);
                    distribute(1, 1, 1.0 / 16.0, clamped);
                }
                EinkDither::None => {}
            }
        }
    }
}

fn dither_multicolor(img: &mut RgbaImage, colors: &[[u8; 3]], dither: EinkDither) {
    let w = img.width() as usize;
    let h = img.height() as usize;
    let mut buf: Vec<[f32; 3]> = img
        .pixels()
        .map(|p| [p[0] as f32, p[1] as f32, p[2] as f32])
        .collect();

    for y in 0..h {
        let left_to_right = y % 2 == 0;
        let dir: isize = if left_to_right { 1 } else { -1 };
        for step in 0..w {
            let x = if left_to_right { step } else { w - 1 - step };
            let idx = y * w + x;
            let old = buf[idx];
            let max_ch = old[0].max(old[1]).max(old[2]);
            let min_ch = old[0].min(old[1]).min(old[2]);

            // Snap low-chroma highlights/shadows with zero error spill so UI backgrounds
            // remain snow-white and blue/green UI accents don't seed red/yellow noise halos.
            let (new, err) = if min_ch >= 235.0 && (max_ch - min_ch) <= 20.0 {
                ([255, 255, 255], [0.0f32; 3])
            } else if max_ch <= 24.0 {
                ([0, 0, 0], [0.0f32; 3])
            } else {
                let picked = nearest_palette_color(old, colors);
                let e = [
                    (old[0] - picked[0] as f32).clamp(-96.0, 96.0),
                    (old[1] - picked[1] as f32).clamp(-96.0, 96.0),
                    (old[2] - picked[2] as f32).clamp(-96.0, 96.0),
                ];
                (picked, e)
            };

            buf[idx] = [new[0] as f32, new[1] as f32, new[2] as f32];
            img.put_pixel(x as u32, y as u32, Rgba([new[0], new[1], new[2], 255]));

            if dither == EinkDither::None || (err[0] == 0.0 && err[1] == 0.0 && err[2] == 0.0) {
                continue;
            }

            let xi = x as isize;
            let yi = y as isize;
            let mut distribute = |dx: isize, dy: isize, factor: f32| {
                let nx = xi + dx * dir;
                let ny = yi + dy;
                if nx >= 0 && (nx as usize) < w && ny >= 0 && (ny as usize) < h {
                    let ni = (ny as usize) * w + (nx as usize);
                    buf[ni][0] = (buf[ni][0] + err[0] * factor).clamp(0.0, 255.0);
                    buf[ni][1] = (buf[ni][1] + err[1] * factor).clamp(0.0, 255.0);
                    buf[ni][2] = (buf[ni][2] + err[2] * factor).clamp(0.0, 255.0);
                }
            };

            match dither {
                EinkDither::Atkinson => {
                    let factor = 1.0 / 8.0;
                    distribute(1, 0, factor);
                    distribute(2, 0, factor);
                    distribute(-1, 1, factor);
                    distribute(0, 1, factor);
                    distribute(1, 1, factor);
                    distribute(0, 2, factor);
                }
                EinkDither::FloydSteinberg => {
                    // Mild 0.85 damping curbs sparse-palette chromatic overshoot
                    distribute(1, 0, 0.85 * 7.0 / 16.0);
                    distribute(-1, 1, 0.85 * 3.0 / 16.0);
                    distribute(0, 1, 0.85 * 5.0 / 16.0);
                    distribute(1, 1, 0.85 * 1.0 / 16.0);
                }
                EinkDither::None => {}
            }
        }
    }
}

/// Redmean perceptual color distance (significantly more accurate for BWR/BWRY/6-color E-ink).
fn nearest_palette_color(px: [f32; 3], palette: &[[u8; 3]]) -> [u8; 3] {
    let mut best = palette[0];
    let mut best_dist = f32::MAX;
    for &c in palette {
        let r_mean = (px[0] + c[0] as f32) * 0.5;
        let dr = px[0] - c[0] as f32;
        let dg = px[1] - c[1] as f32;
        let db = px[2] - c[2] as f32;
        let dist = (2.0 + r_mean / 256.0) * dr * dr
            + 4.0 * dg * dg
            + (2.0 + (255.0 - r_mean) / 256.0) * db * db;
        if dist < best_dist {
            best_dist = dist;
            best = c;
        }
    }
    best
}

#[cfg(test)]
mod tests {
    use super::*;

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
            theme: Some("dark".to_string()),
            eink: Some(true),
            palette: None,
            dither: None,
            rotate: Some(45),
            header: None,
            nocache: None,
        });
        assert_eq!(opts.width, 200);
        assert_eq!(opts.target_height, Some(2400));
        assert_eq!(opts.fit, SnapshotFit::Fit);
        assert_eq!(opts.format, SnapshotFormat::Jpeg);
        assert_eq!(opts.quality, 30);
        // E-ink forces light theme and defaults to bw palette + atkinson dither
        assert_eq!(opts.theme, SnapshotTheme::Light);
        assert_eq!(opts.palette, EinkPalette::Bw);
        assert_eq!(opts.dither, EinkDither::Atkinson);
        assert_eq!(opts.rotate, 0);
        assert!(opts.show_header);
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
            theme: None,
            eink: None,
            palette: None,
            dither: None,
            rotate: None,
            header: None,
            nocache: None,
        });
        let (full_bytes, fw, fh, _) =
            post_process_snapshot_image(&raw_tall, &full_opts).expect("full post-process");
        assert_eq!((fw, fh), (800, 1200));
        assert!(full_bytes.starts_with(&[0x89, b'P', b'N', b'G']));

        let fit_opts = resolve_snapshot_options(&SnapshotQuery {
            w: Some(800),
            h: Some(480),
            fit: Some("fit".to_string()),
            format: Some("jpg".to_string()),
            quality: Some(85),
            theme: None,
            eink: None,
            palette: None,
            dither: None,
            rotate: Some(90),
            header: None,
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
            theme: None,
            eink: None,
            palette: None,
            dither: None,
            rotate: None,
            header: None,
            nocache: None,
        });
        let (_, cw, ch, _) =
            post_process_snapshot_image(&raw_tall, &clip_opts).expect("clip post-process");
        assert_eq!((cw, ch), (800, 480));

        // Explicit fit=clip with h omitted (Auto preset) must still crop using 3:2 viewport
        let raw_1200 = encode_synthetic_png(1200, 1800);
        let auto_clip_opts = resolve_snapshot_options(&SnapshotQuery {
            w: Some(1200),
            h: None,
            fit: Some("clip".to_string()),
            format: Some("png".to_string()),
            quality: None,
            theme: None,
            eink: None,
            palette: None,
            dither: None,
            rotate: None,
            header: None,
            nocache: None,
        });
        let (_, acw, ach, _) =
            post_process_snapshot_image(&raw_1200, &auto_clip_opts).expect("auto clip");
        assert_eq!((acw, ach), (1200, 800));
    }

    #[test]
    fn dithering_quantizes_strictly_and_keeps_highlights_clean() {
        for dither in [
            EinkDither::Atkinson,
            EinkDither::FloydSteinberg,
            EinkDither::None,
        ] {
            for palette in [EinkPalette::Bw, EinkPalette::Gray4, EinkPalette::Bwr] {
                let mut img = RgbaImage::from_fn(24, 16, |x, y| {
                    Rgba([((x * 11) % 255) as u8, ((y * 16) % 255) as u8, 120, 255])
                });
                apply_palette_dither(&mut img, palette, dither);
                let allowed = palette.colors();
                for p in img.pixels() {
                    let rgb = [p[0], p[1], p[2]];
                    assert!(
                        allowed.contains(&rgb),
                        "unexpected quantized color {:?} for {:?}/{:?}",
                        rgb,
                        palette,
                        dither
                    );
                }
            }
        }

        // Near-white UI background (#f8fafc) must stay 100% pure white with zero stray black dots
        let mut bg = RgbaImage::from_pixel(32, 32, Rgba([248, 250, 252, 255]));
        apply_palette_dither(&mut bg, EinkPalette::Bw, EinkDither::Atkinson);
        for p in bg.pixels() {
            assert_eq!([p[0], p[1], p[2]], [255, 255, 255]);
        }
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
        let uri1: axum::http::Uri = "/snapshot?w=800&h=480&eink=1&header=0&nocache=1"
            .parse()
            .unwrap();
        let q1 = Query::<SnapshotQuery>::try_from_uri(&uri1).unwrap().0;
        assert_eq!(q1.eink, Some(true));
        assert_eq!(q1.header, Some(false));
        assert_eq!(q1.nocache, Some(true));

        let uri2: axum::http::Uri = "/snapshot?eink=false&header=true&nocache=0"
            .parse()
            .unwrap();
        let q2 = Query::<SnapshotQuery>::try_from_uri(&uri2).unwrap().0;
        assert_eq!(q2.eink, Some(false));
        assert_eq!(q2.header, Some(true));
        assert_eq!(q2.nocache, Some(false));

        let uri3: axum::http::Uri = "/snapshot?w=1200".parse().unwrap();
        let q3 = Query::<SnapshotQuery>::try_from_uri(&uri3).unwrap().0;
        assert_eq!(q3.eink, None);
        assert_eq!(q3.header, None);
        assert_eq!(q3.nocache, None);

        let uri_bad: axum::http::Uri = "/snapshot?eink=invalid".parse().unwrap();
        assert!(Query::<SnapshotQuery>::try_from_uri(&uri_bad).is_err());
    }

    #[tokio::test]
    async fn cdp_captures_real_html_when_host_browser_installed() {
        let Some(browser) = find_headless_browser() else {
            eprintln!("No host Chrome/Edge/Chromium installed; skipping live CDP test");
            return;
        };

        let opts = resolve_snapshot_options(&SnapshotQuery {
            w: Some(800),
            h: Some(480),
            fit: Some("fit".to_string()),
            format: Some("png".to_string()),
            quality: None,
            theme: None,
            eink: None,
            palette: None,
            dither: None,
            rotate: None,
            header: Some(true),
            nocache: None,
        });

        let html = "data:text/html,<html><body style='margin:0;background:%230f172a;color:%23f8fafc;display:flex;align-items:center;justify-content:center;height:480px;font-family:sans-serif'><h1>NeoMind CDP Snapshot</h1></body></html>";
        let raw_png = capture_page_png_via_cdp(&browser, html, &opts, false)
            .await
            .expect("host Chrome CDP capture must succeed");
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
}

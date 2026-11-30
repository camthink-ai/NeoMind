//! Pure-Rust headless Dashboard Snapshot renderer (`GET /api/share/:token/snapshot`).
//!
//! Renders a shared dashboard directly from persisted layout + live telemetry/agent/image
//! data into an SVG, rasterizes it in-memory via `resvg` (`tiny_skia` + `usvg`), overlays
//! decoded camera/image widgets, and applies optional rotation, Floyd-Steinberg E-ink
//! dithering/quantization, PNG/JPEG encoding, `ETag`/304, and short TTL caching.
//! Zero external browser engine or sidecar process required.

use axum::{
    body::Body,
    extract::{Path, Query, State},
    http::{header, HeaderMap, StatusCode},
    response::{IntoResponse, Response},
};
use base64::Engine;
use image::{
    codecs::{jpeg::JpegEncoder, png::PngEncoder},
    imageops::{self, FilterType},
    DynamicImage, ImageEncoder, Rgba, RgbaImage,
};
use neomind_devices::mdl::MetricValue;
use neomind_storage::{
    agent_store::{AgentExecutionStatus, AgentRecordStore},
    dashboards::{Dashboard, DashboardComponent},
};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::{
    collections::HashMap,
    path::Path as FsPath,
    sync::{Arc, Mutex, OnceLock},
    time::{Duration, Instant},
};
use tokio::sync::Semaphore;

use crate::{
    handlers::{dashboards::validate_share_token, ServerState},
    models::error::ErrorResponse,
};

const SNAPSHOT_CACHE_TTL: Duration = Duration::from_secs(15);
const SNAPSHOT_CACHE_MAX_ENTRIES: usize = 64;
const SNAPSHOT_MAX_CONCURRENT_RENDERS: usize = 4;
const SNAPSHOT_MAX_IMAGE_BYTES: usize = 16 * 1024 * 1024;

#[derive(Debug, Clone, Deserialize)]
pub struct SnapshotQuery {
    /// Target width in pixels (default 1200, clamped 200..=2400)
    pub w: Option<u32>,
    /// Target height in pixels (auto-computed from dashboard rows if omitted, clamped 240..=2400)
    pub h: Option<u32>,
    /// Output format: "png" (default) or "jpg" / "jpeg"
    pub format: Option<String>,
    /// JPEG quality 30..=100 (default 88)
    pub quality: Option<u8>,
    /// Theme: "light" (default) or "dark"
    pub theme: Option<String>,
    /// High-contrast E-ink layout mode (default false)
    pub eink: Option<bool>,
    /// Dithering palette: "full" (default), "bw", "gray4", "bwr", "bwry", "6c"
    pub palette: Option<String>,
    /// Output rotation degrees: 0 (default), 90, 180, 270
    pub rotate: Option<u16>,
    /// Show top dashboard title & timestamp bar (default true)
    pub header: Option<bool>,
    /// Bypass 15s server cache (default false)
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

#[derive(Debug, Clone)]
pub struct ResolvedSnapshotOptions {
    pub width: u32,
    pub height: u32,
    pub format: SnapshotFormat,
    pub quality: u8,
    pub theme: SnapshotTheme,
    pub eink: bool,
    pub palette: EinkPalette,
    pub rotate: u16,
    pub show_header: bool,
}

#[derive(Clone)]
struct CachedSnapshot {
    bytes: Arc<Vec<u8>>,
    content_type: &'static str,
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

fn font_database() -> &'static Arc<resvg::usvg::fontdb::Database> {
    static DB: OnceLock<Arc<resvg::usvg::fontdb::Database>> = OnceLock::new();
    DB.get_or_init(|| {
        let mut db = resvg::usvg::fontdb::Database::new();
        db.load_system_fonts();
        Arc::new(db)
    })
}

/// Live data resolved for a single component on the dashboard.
#[derive(Debug, Clone, Default)]
pub struct ResolvedWidgetData {
    pub component_id: String,
    pub latest_text: Option<String>,
    pub latest_num: Option<f64>,
    pub latest_bool: Option<bool>,
    pub unit: Option<String>,
    pub timestamp: Option<i64>,
    pub series: Vec<f64>,
    pub image: Option<RgbaImage>,
    pub agent_name: Option<String>,
    pub agent_status: Option<String>,
    pub agent_conclusion: Option<String>,
    pub agent_structured: Vec<(String, String)>,
    pub agent_timestamp: Option<i64>,
    pub alerts: Vec<String>,
}

/// Render a public shared dashboard snapshot as PNG or JPEG.
#[utoipa::path(
    get,
    path = "/api/share/{token}/snapshot",
    tag = "shares",
    params(
        ("token" = String, Path, description = "Share token"),
        ("w" = Option<u32>, Query, description = "Width in pixels (200..=2400, default 1200)"),
        ("h" = Option<u32>, Query, description = "Height in pixels (240..=2400, auto if omitted)"),
        ("format" = Option<String>, Query, description = "Image format: png (default) or jpg"),
        ("quality" = Option<u8>, Query, description = "JPEG quality 30..=100 (default 88)"),
        ("theme" = Option<String>, Query, description = "Theme: light (default) or dark"),
        ("eink" = Option<bool>, Query, description = "High-contrast E-ink layout mode"),
        ("palette" = Option<String>, Query, description = "E-ink palette: full, bw, gray4, bwr, bwry, 6c"),
        ("rotate" = Option<u16>, Query, description = "Clockwise rotation degrees: 0, 90, 180, 270"),
        ("header" = Option<bool>, Query, description = "Show top title/timestamp header bar"),
        ("nocache" = Option<bool>, Query, description = "Bypass 15s cache")
    ),
    responses(
        (status = 200, description = "Rendered dashboard PNG/JPEG image"),
        (status = 304, description = "Not Modified (matching ETag)"),
        (status = 404, description = "Share link or dashboard not found"),
        (status = 410, description = "Share link expired"),
    )
)]
pub async fn get_shared_dashboard_snapshot_handler(
    State(state): State<ServerState>,
    Path(token): Path<String>,
    Query(query): Query<SnapshotQuery>,
    req_headers: HeaderMap,
) -> Response {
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

    let opts = resolve_snapshot_options(&dashboard, &query);
    let cache_key = format!(
        "{}:{}:{}:{}:{}:{}:{}:{}:{}:{}",
        dashboard.id,
        opts.width,
        opts.height,
        opts.format.as_str(),
        opts.quality,
        opts.theme.as_str(),
        opts.eink,
        opts.palette.as_str(),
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
            if etag_matches(&req_headers, &cached.etag) {
                return build_not_modified_response(&cached.etag);
            }
            return build_image_response(
                cached.bytes.as_ref().clone(),
                cached.content_type,
                &cached.etag,
            );
        }
    }

    let _permit = match render_semaphore().acquire().await {
        Ok(p) => p,
        Err(_) => {
            return ErrorResponse::internal("Snapshot renderer unavailable").into_response();
        }
    };

    let widgets = resolve_dashboard_widgets(&state, &dashboard).await;
    let now_label = chrono::Utc::now().format("%Y-%m-%d %H:%M UTC").to_string();
    let render_dash = dashboard.clone();
    let render_opts = opts.clone();

    let rendered = tokio::task::spawn_blocking(move || {
        render_dashboard_snapshot_bytes(&render_dash, &widgets, &render_opts, &now_label)
    })
    .await;

    let (bytes, etag) = match rendered {
        Ok(Ok(pair)) => pair,
        Ok(Err(e)) => {
            return ErrorResponse::internal(format!("Snapshot render failed: {}", e))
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
                etag: etag.clone(),
                expires_at: now + SNAPSHOT_CACHE_TTL,
            },
        );
    }

    if etag_matches(&req_headers, &etag) {
        return build_not_modified_response(&etag);
    }

    build_image_response(bytes, content_type, &etag)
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

fn build_image_response(bytes: Vec<u8>, content_type: &'static str, etag: &str) -> Response {
    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, content_type)
        .header(header::ETAG, etag)
        .header(header::CACHE_CONTROL, "public, max-age=15")
        .body(Body::from(bytes))
        .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response())
}

pub fn resolve_snapshot_options(
    dashboard: &Dashboard,
    query: &SnapshotQuery,
) -> ResolvedSnapshotOptions {
    let width = query.w.unwrap_or(1200).clamp(200, 2400);
    let eink = query.eink.unwrap_or(false);
    let show_header = query.header.unwrap_or(true);

    let max_row = dashboard
        .components
        .iter()
        .map(|c| c.position.y.saturating_add(c.position.h))
        .max()
        .unwrap_or(4)
        .clamp(1, 100);

    let auto_height = {
        let cols = dashboard.layout.columns.clamp(1, 24);
        let pad = 16u32;
        let inner_w = width.saturating_sub(pad * 2);
        let row_unit = (inner_w / cols).clamp(64, 140);
        let header_h = if show_header { 48 } else { 0 };
        (header_h + pad * 2 + max_row.saturating_mul(row_unit)).clamp(240, 2400)
    };

    let height = query.h.unwrap_or(auto_height).clamp(240, 2400);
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
        height,
        format: SnapshotFormat::from_param(query.format.as_deref()),
        quality: query.quality.unwrap_or(88).clamp(30, 100),
        theme: if eink {
            SnapshotTheme::Light
        } else {
            SnapshotTheme::from_param(query.theme.as_deref())
        },
        eink,
        palette,
        rotate,
        show_header,
    }
}

/// Extract `(source_id, metric)` from component `data_source` / `config`.
fn extract_telemetry_target(comp: &DashboardComponent) -> Option<(String, String)> {
    let sources: Vec<&serde_json::Value> = [comp.data_source.as_ref(), comp.config.as_ref()]
        .into_iter()
        .flatten()
        .collect();

    for root in sources {
        // Support array data sources by reading the first item
        let candidate = if let Some(arr) = root.as_array() {
            arr.first()
        } else {
            Some(root)
        };
        let Some(obj) = candidate.and_then(|v| v.as_object()) else {
            continue;
        };

        let metric = ["metricId", "metric_id", "metric", "property", "field"]
            .iter()
            .find_map(|k| obj.get(*k).and_then(|v| v.as_str()))
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());

        if let Some(src_id) = obj
            .get("sourceId")
            .or_else(|| obj.get("source_id"))
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            if let Some(m) = metric {
                return Some((src_id.to_string(), m));
            }
        }

        if let Some(dev_id) = obj
            .get("deviceId")
            .or_else(|| obj.get("device_id"))
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            let m = metric.unwrap_or_else(|| "value".to_string());
            return Some((dev_id.to_string(), m));
        }

        if let Some(tr_id) = obj
            .get("transformId")
            .or_else(|| obj.get("transform_id"))
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            let src = if tr_id.starts_with("transform:") {
                tr_id.to_string()
            } else {
                format!("transform:{}", tr_id)
            };
            let m = metric.unwrap_or_else(|| "value".to_string());
            return Some((src, m));
        }

        if let Some(ext_id) = obj
            .get("extensionId")
            .or_else(|| obj.get("extension_id"))
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            let src = if ext_id.starts_with("extension:") {
                ext_id.to_string()
            } else {
                format!("extension:{}", ext_id)
            };
            let m = metric.unwrap_or_else(|| "value".to_string());
            return Some((src, m));
        }

        if let Some(id_val) = obj
            .get("id")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            if let Some(rest) = id_val.strip_prefix("ai:") {
                if let Some((agent_id, field)) = rest.split_once(':') {
                    return Some((format!("ai:{}", agent_id), field.to_string()));
                }
            }
            let src_type = obj
                .get("type")
                .or_else(|| obj.get("sourceType"))
                .or_else(|| obj.get("source_type"))
                .and_then(|v| v.as_str())
                .unwrap_or("");
            if src_type == "transform" {
                let m = metric.unwrap_or_else(|| "value".to_string());
                return Some((format!("transform:{}", id_val), m));
            }
            if src_type == "extension" {
                let m = metric.unwrap_or_else(|| "value".to_string());
                return Some((format!("extension:{}", id_val), m));
            }
            if let Some(m) = metric {
                return Some((id_val.to_string(), m));
            }
        }
    }
    None
}

fn extract_agent_id(comp: &DashboardComponent) -> Option<String> {
    for root in [comp.config.as_ref(), comp.data_source.as_ref()]
        .into_iter()
        .flatten()
    {
        if let Some(obj) = root.as_object() {
            for key in ["agentId", "agent_id"] {
                if let Some(s) = obj
                    .get(key)
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    return Some(s.to_string());
                }
            }
        }
    }
    None
}

fn metric_value_to_text_and_num(v: &MetricValue) -> (String, Option<f64>, Option<bool>) {
    match v {
        MetricValue::Float(f) => {
            let text = if (*f - f.round()).abs() < 1e-6 && f.abs() < 1e9 {
                format!("{:.0}", f)
            } else {
                format!("{:.2}", f)
            };
            (text, Some(*f), None)
        }
        MetricValue::Integer(i) => (i.to_string(), Some(*i as f64), None),
        MetricValue::Boolean(b) => (if *b { "ON" } else { "OFF" }.to_string(), None, Some(*b)),
        MetricValue::String(s) => {
            let trimmed = s.trim();
            let parsed_num = trimmed.parse::<f64>().ok();
            let parsed_bool = match trimmed.to_ascii_lowercase().as_str() {
                "true" | "on" | "1" => Some(true),
                "false" | "off" | "0" => Some(false),
                _ => None,
            };
            (trimmed.to_string(), parsed_num, parsed_bool)
        }
        MetricValue::Array(arr) => (format!("[{} items]", arr.len()), None, None),
        MetricValue::Binary(b) => (format!("<{} bytes>", b.len()), None, None),
        MetricValue::Null => ("--".to_string(), None, None),
    }
}

fn decode_data_url_image(raw: &str) -> Option<RgbaImage> {
    let rest = raw.trim().strip_prefix("data:image/")?;
    let (_, b64_part) = rest.split_once(";base64,")?;
    let decoded = base64::engine::general_purpose::STANDARD
        .decode(b64_part.trim())
        .ok()?;
    if decoded.len() > SNAPSHOT_MAX_IMAGE_BYTES {
        return None;
    }
    image::load_from_memory(&decoded)
        .ok()
        .map(|im| im.to_rgba8())
}

/// Strictly confined local `/api/images/<rel>` reader (never follows symlinks or `..`).
fn load_local_api_image(data_dir: &FsPath, url_path: &str) -> Option<RgbaImage> {
    let rel = url_path.trim().strip_prefix("/api/images/")?;
    if rel.is_empty()
        || rel.starts_with('/')
        || rel.contains('\\')
        || rel.contains('\0')
        || rel.contains("..")
    {
        return None;
    }
    let images_root = data_dir.join("images");
    let canonical_root = images_root.canonicalize().ok()?;
    let target = images_root.join(rel);
    let canonical_target = target.canonicalize().ok()?;
    if !canonical_target.starts_with(&canonical_root) {
        return None;
    }
    let meta = std::fs::metadata(&canonical_target).ok()?;
    if !meta.is_file() || meta.len() > SNAPSHOT_MAX_IMAGE_BYTES as u64 {
        return None;
    }
    let bytes = std::fs::read(&canonical_target).ok()?;
    image::load_from_memory(&bytes).ok().map(|im| im.to_rgba8())
}

fn resolve_component_image(
    data_dir: &FsPath,
    comp: &DashboardComponent,
    latest_text: Option<&str>,
) -> Option<RgbaImage> {
    if let Some(txt) = latest_text {
        if let Some(img) = decode_data_url_image(txt) {
            return Some(img);
        }
        if let Some(img) = load_local_api_image(data_dir, txt) {
            return Some(img);
        }
    }
    if let Some(cfg) = comp.config.as_ref().and_then(|c| c.as_object()) {
        for key in ["imageUrl", "image_url", "src", "url", "image"] {
            if let Some(s) = cfg.get(key).and_then(|v| v.as_str()) {
                if let Some(img) = decode_data_url_image(s) {
                    return Some(img);
                }
                if let Some(img) = load_local_api_image(data_dir, s) {
                    return Some(img);
                }
            }
        }
    }
    None
}

async fn resolve_dashboard_widgets(
    state: &ServerState,
    dashboard: &Dashboard,
) -> HashMap<String, ResolvedWidgetData> {
    let mut map = HashMap::new();
    let now = chrono::Utc::now().timestamp();
    let start_24h = now.saturating_sub(86_400);

    let active_alerts: Vec<String> = state
        .core
        .message_manager
        .list_active_messages()
        .await
        .into_iter()
        .take(4)
        .map(|m| m.title)
        .collect();

    let agent_store = AgentRecordStore::from_arc(state.agents.agent_store.db()).ok();

    for comp in &dashboard.components {
        let mut data = ResolvedWidgetData {
            component_id: comp.id.clone(),
            ..Default::default()
        };

        if let Some(cfg) = comp.config.as_ref().and_then(|c| c.as_object()) {
            data.unit = cfg
                .get("unit")
                .and_then(|v| v.as_str())
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty());
        }

        if let Some((source_id, metric)) = extract_telemetry_target(comp) {
            if let Ok(Some(dp)) = state.devices.telemetry.latest(&source_id, &metric).await {
                let (txt, num, b) = metric_value_to_text_and_num(&dp.value);
                data.latest_text = Some(txt);
                data.latest_num = num;
                data.latest_bool = b;
                data.timestamp = Some(dp.timestamp);
            }

            if matches!(
                comp.component_type.as_str(),
                "line-chart" | "area-chart" | "bar-chart" | "sparkline"
            ) {
                if let Ok((points, _)) = state
                    .devices
                    .telemetry
                    .query_with_limit(&source_id, &metric, start_24h, now, Some(48), 0)
                    .await
                {
                    data.series = points
                        .into_iter()
                        .filter_map(|p| metric_value_to_text_and_num(&p.value).1)
                        .collect();
                }
            }
        }

        if matches!(
            comp.component_type.as_str(),
            "image-display" | "image-history"
        ) {
            data.image =
                resolve_component_image(&state.data_dir, comp, data.latest_text.as_deref());
        }

        if matches!(
            comp.component_type.as_str(),
            "agent-monitor-widget" | "ai-analyst"
        ) {
            if let (Some(aid), Some(store)) = (extract_agent_id(comp), agent_store.as_ref()) {
                if let Ok(Some(spec)) = store.get_spec(&aid) {
                    data.agent_name = Some(spec.name);
                }
                if let Ok(rows) = store.list_formal_executions(&aid) {
                    if let Some(latest) = rows.into_iter().next() {
                        data.agent_status = Some(match latest.status {
                            AgentExecutionStatus::Completed => "Completed".to_string(),
                            AgentExecutionStatus::Partial => "Partial".to_string(),
                            AgentExecutionStatus::Skipped => "Skipped".to_string(),
                            AgentExecutionStatus::Failed => "Failed".to_string(),
                        });
                        data.agent_timestamp = Some(latest.started_at);
                        data.agent_conclusion =
                            latest.conclusion.or(latest.brief_text).or(latest.error);
                        if let Some(sr) = latest
                            .structured_result
                            .and_then(|v| v.as_object().cloned())
                        {
                            data.agent_structured = sr
                                .into_iter()
                                .take(4)
                                .map(|(k, v)| {
                                    let val_str = match v {
                                        serde_json::Value::String(s) => s,
                                        serde_json::Value::Number(n) => n.to_string(),
                                        serde_json::Value::Bool(b) => b.to_string(),
                                        other => other.to_string(),
                                    };
                                    (k, val_str)
                                })
                                .collect();
                        }
                    }
                }
            }
        }

        if comp.component_type == "alert-banner" {
            data.alerts = active_alerts.clone();
        }

        map.insert(comp.id.clone(), data);
    }

    map
}

fn escape_xml(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            _ => out.push(ch),
        }
    }
    out
}

fn truncate_chars(s: &str, max_chars: usize) -> String {
    let trimmed = s.trim();
    if trimmed.chars().count() <= max_chars {
        return trimmed.to_string();
    }
    let mut out: String = trimmed.chars().take(max_chars.saturating_sub(1)).collect();
    out.push('…');
    out
}

fn wrap_text_lines(text: &str, max_chars_per_line: usize, max_lines: usize) -> Vec<String> {
    if max_chars_per_line == 0 || max_lines == 0 {
        return Vec::new();
    }
    let mut lines = Vec::new();
    for para in text.lines() {
        let trimmed = para.trim();
        if trimmed.is_empty() {
            continue;
        }
        let mut current = String::new();
        let mut count = 0usize;
        for ch in trimmed.chars() {
            let ch_width = if ch.is_ascii() { 1 } else { 2 };
            if count + ch_width > max_chars_per_line && !current.is_empty() {
                lines.push(current);
                if lines.len() >= max_lines {
                    return lines;
                }
                current = String::new();
                count = 0;
            }
            current.push(ch);
            count += ch_width;
        }
        if !current.is_empty() {
            lines.push(current);
            if lines.len() >= max_lines {
                return lines;
            }
        }
    }
    lines
}

struct PaletteColors {
    bg: &'static str,
    card_bg: &'static str,
    card_border: &'static str,
    title: &'static str,
    text: &'static str,
    muted: &'static str,
    accent: &'static str,
    accent_fill: &'static str,
    success: &'static str,
    error: &'static str,
    warning: &'static str,
    border_w: &'static str,
}

fn palette_for(opts: &ResolvedSnapshotOptions) -> PaletteColors {
    if opts.eink {
        PaletteColors {
            bg: "#FFFFFF",
            card_bg: "#FFFFFF",
            card_border: "#000000",
            title: "#000000",
            text: "#000000",
            muted: "#333333",
            accent: "#000000",
            accent_fill: "#E5E5E5",
            success: "#000000",
            error: "#DC2626",
            warning: "#000000",
            border_w: "1.5",
        }
    } else if opts.theme == SnapshotTheme::Dark {
        PaletteColors {
            bg: "#09090B",
            card_bg: "#18181B",
            card_border: "#27272A",
            title: "#A1A1AA",
            text: "#FAFAFA",
            muted: "#71717A",
            accent: "#3B82F6",
            accent_fill: "#1D4ED8",
            success: "#22C55E",
            error: "#EF4444",
            warning: "#EAB308",
            border_w: "1",
        }
    } else {
        PaletteColors {
            bg: "#F8FAFC",
            card_bg: "#FFFFFF",
            card_border: "#E2E8F0",
            title: "#64748B",
            text: "#0F172A",
            muted: "#94A3B8",
            accent: "#2563EB",
            accent_fill: "#DBEAFE",
            success: "#16A34A",
            error: "#DC2626",
            warning: "#CA8A04",
            border_w: "1",
        }
    }
}

#[derive(Debug, Clone, Copy)]
struct RectF {
    x: f32,
    y: f32,
    w: f32,
    h: f32,
}

fn component_rect(
    comp: &DashboardComponent,
    cols: u32,
    width: u32,
    height: u32,
    show_header: bool,
    max_row: u32,
) -> RectF {
    let pad = 16.0f32;
    let gap = 12.0f32;
    let header_h = if show_header { 48.0f32 } else { 0.0f32 };
    let usable_w = (width as f32 - pad * 2.0).max(100.0);
    let usable_h = (height as f32 - header_h - pad * 2.0).max(100.0);

    let cols_f = cols.max(1) as f32;
    let rows_f = max_row.max(1) as f32;
    let cell_w = usable_w / cols_f;
    let cell_h = usable_h / rows_f;

    let x = pad + (comp.position.x as f32) * cell_w + gap * 0.5;
    let y = header_h + pad + (comp.position.y as f32) * cell_h + gap * 0.5;
    let w = ((comp.position.w.max(1) as f32) * cell_w - gap).max(24.0);
    let h = ((comp.position.h.max(1) as f32) * cell_h - gap).max(24.0);

    RectF { x, y, w, h }
}

pub fn render_dashboard_snapshot_bytes(
    dashboard: &Dashboard,
    widgets: &HashMap<String, ResolvedWidgetData>,
    opts: &ResolvedSnapshotOptions,
    timestamp_label: &str,
) -> Result<(Vec<u8>, String), String> {
    let cols = dashboard.layout.columns.clamp(1, 24);
    let max_row = dashboard
        .components
        .iter()
        .map(|c| c.position.y.saturating_add(c.position.h))
        .max()
        .unwrap_or(4)
        .clamp(1, 100);

    let (svg, image_overlays) =
        render_dashboard_svg(dashboard, widgets, opts, cols, max_row, timestamp_label);

    let usvg_opt = resvg::usvg::Options {
        fontdb: Arc::clone(font_database()),
        font_family: "sans-serif".to_string(),
        ..Default::default()
    };

    let tree = resvg::usvg::Tree::from_str(&svg, &usvg_opt)
        .map_err(|e| format!("Failed to parse snapshot SVG: {}", e))?;

    let mut pixmap = resvg::tiny_skia::Pixmap::new(opts.width, opts.height)
        .ok_or_else(|| "Failed to allocate snapshot pixmap".to_string())?;
    resvg::render(
        &tree,
        resvg::tiny_skia::Transform::identity(),
        &mut pixmap.as_mut(),
    );

    // Convert premultiplied tiny_skia Pixmap pixels to unpremultiplied RgbaImage
    let mut rgba_bytes = Vec::with_capacity((opts.width * opts.height * 4) as usize);
    for px in pixmap.pixels() {
        if px.alpha() == 0 {
            rgba_bytes.extend_from_slice(&[255, 255, 255, 255]);
        } else {
            let c = px.demultiply();
            rgba_bytes.extend_from_slice(&[c.red(), c.green(), c.blue(), c.alpha()]);
        }
    }

    let mut img = RgbaImage::from_raw(opts.width, opts.height, rgba_bytes)
        .ok_or_else(|| "Failed to build RgbaImage".to_string())?;

    // Composite any decoded camera / image widgets inside their card inner rects
    for (rect, overlay_img) in image_overlays {
        composite_fit_image(&mut img, &overlay_img, rect);
    }

    img = match opts.rotate {
        90 => imageops::rotate90(&img),
        180 => imageops::rotate180(&img),
        270 => imageops::rotate270(&img),
        _ => img,
    };

    if opts.palette != EinkPalette::Full {
        apply_palette_dither(&mut img, opts.palette);
    }

    let mut encoded = Vec::new();
    match opts.format {
        SnapshotFormat::Png => {
            let encoder = PngEncoder::new(&mut encoded);
            encoder
                .write_image(
                    img.as_raw(),
                    img.width(),
                    img.height(),
                    image::ExtendedColorType::Rgba8,
                )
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
    Ok((encoded, etag))
}

fn composite_fit_image(canvas: &mut RgbaImage, src: &RgbaImage, rect: RectF) {
    let target_w = (rect.w as u32).max(1);
    let target_h = (rect.h as u32).max(1);
    if src.width() == 0 || src.height() == 0 || target_w < 8 || target_h < 8 {
        return;
    }
    let scale_x = target_w as f32 / src.width() as f32;
    let scale_y = target_h as f32 / src.height() as f32;
    let scale = scale_x.min(scale_y);
    let new_w = ((src.width() as f32 * scale).round() as u32).max(1);
    let new_h = ((src.height() as f32 * scale).round() as u32).max(1);
    let resized = imageops::resize(src, new_w, new_h, FilterType::Triangle);
    let offset_x = rect.x.round() as i64 + ((target_w.saturating_sub(new_w)) / 2) as i64;
    let offset_y = rect.y.round() as i64 + ((target_h.saturating_sub(new_h)) / 2) as i64;
    imageops::overlay(canvas, &resized, offset_x, offset_y);
}

fn render_dashboard_svg(
    dashboard: &Dashboard,
    widgets: &HashMap<String, ResolvedWidgetData>,
    opts: &ResolvedSnapshotOptions,
    cols: u32,
    max_row: u32,
    timestamp_label: &str,
) -> (String, Vec<(RectF, RgbaImage)>) {
    let pal = palette_for(opts);
    let mut svg = String::with_capacity(8192);
    let mut overlays = Vec::new();

    svg.push_str(&format!(
        r#"<svg xmlns="http://www.w3.org/2000/svg" width="{w}" height="{h}" viewBox="0 0 {w} {h}">"#,
        w = opts.width,
        h = opts.height
    ));
    svg.push_str(&format!(
        r#"<rect x="0" y="0" width="{w}" height="{h}" fill="{bg}" />"#,
        w = opts.width,
        h = opts.height,
        bg = pal.bg
    ));

    if opts.show_header {
        let title_str = escape_xml(&truncate_chars(&dashboard.name, 48));
        let ts_str = escape_xml(timestamp_label);
        svg.push_str(&format!(
            r#"<text x="20" y="32" font-size="18" font-weight="700" fill="{text}">{title}</text>"#,
            text = pal.text,
            title = title_str
        ));
        svg.push_str(&format!(
            r#"<text x="{rx}" y="31" font-size="12" text-anchor="end" fill="{muted}">{ts}</text>"#,
            rx = opts.width.saturating_sub(20),
            muted = pal.muted,
            ts = ts_str
        ));
        svg.push_str(&format!(
            r#"<line x1="20" y1="46" x2="{rx}" y2="46" stroke="{border}" stroke-width="1" />"#,
            rx = opts.width.saturating_sub(20),
            border = pal.card_border
        ));
    }

    if dashboard.components.is_empty() {
        svg.push_str(&format!(
            r#"<text x="{cx}" y="{cy}" font-size="16" text-anchor="middle" fill="{muted}">No components on dashboard</text>"#,
            cx = opts.width / 2,
            cy = opts.height / 2,
            muted = pal.muted
        ));
    }

    for comp in &dashboard.components {
        let rect = component_rect(
            comp,
            cols,
            opts.width,
            opts.height,
            opts.show_header,
            max_row,
        );
        let data = widgets.get(&comp.id);
        let radius = if opts.eink { "4" } else { "10" };

        svg.push_str(&format!(
            r#"<rect x="{x:.1}" y="{y:.1}" width="{w:.1}" height="{h:.1}" rx="{r}" fill="{bg}" stroke="{border}" stroke-width="{bw}" />"#,
            x = rect.x,
            y = rect.y,
            w = rect.w,
            h = rect.h,
            r = radius,
            bg = pal.card_bg,
            border = pal.card_border,
            bw = pal.border_w
        ));

        let raw_title = comp
            .title
            .as_deref()
            .filter(|t| !t.trim().is_empty())
            .or_else(|| {
                comp.config
                    .as_ref()
                    .and_then(|c| c.get("title"))
                    .and_then(|v| v.as_str())
                    .filter(|t| !t.trim().is_empty())
            })
            .unwrap_or(&comp.component_type);
        let title = escape_xml(&truncate_chars(
            raw_title,
            ((rect.w / 10.0) as usize).clamp(12, 40),
        ));

        let pad_x = rect.x + 14.0;
        let title_y = rect.y + 24.0;
        svg.push_str(&format!(
            r#"<text x="{px:.1}" y="{ty:.1}" font-size="13" font-weight="600" fill="{col}">{title}</text>"#,
            px = pad_x,
            ty = title_y,
            col = pal.title,
            title = title
        ));

        let inner = RectF {
            x: rect.x + 14.0,
            y: rect.y + 34.0,
            w: (rect.w - 28.0).max(20.0),
            h: (rect.h - 46.0).max(16.0),
        };

        match comp.component_type.as_str() {
            "value-card" => render_value_card(&mut svg, inner, data, &pal, opts.eink),
            "line-chart" | "area-chart" | "sparkline" => render_line_chart(
                &mut svg,
                inner,
                data,
                &pal,
                comp.component_type != "line-chart",
            ),
            "bar-chart" => render_bar_chart(&mut svg, inner, data, &pal),
            "pie-chart" => render_pie_chart(&mut svg, inner, data, &pal),
            "progress-bar" => render_progress_bar(&mut svg, inner, comp, data, &pal),
            "led-indicator" | "toggle-switch" => render_led_widget(&mut svg, inner, data, &pal),
            "markdown-display" | "heading" => render_text_widget(&mut svg, inner, comp, &pal),
            "alert-banner" => render_alert_widget(&mut svg, inner, data, &pal),
            "agent-monitor-widget" | "ai-analyst" => {
                render_agent_widget(&mut svg, inner, data, &pal)
            }
            "image-display" | "image-history" => {
                if let Some(img) = data.and_then(|d| d.image.as_ref()) {
                    overlays.push((inner, img.clone()));
                } else {
                    svg.push_str(&format!(
                        r#"<text x="{cx:.1}" y="{cy:.1}" font-size="12" text-anchor="middle" fill="{muted}">No image</text>"#,
                        cx = inner.x + inner.w * 0.5,
                        cy = inner.y + inner.h * 0.55,
                        muted = pal.muted
                    ));
                }
            }
            other => {
                let fallback_text = data
                    .and_then(|d| d.latest_text.as_deref())
                    .map(|t| format!("{} ({})", t, other))
                    .unwrap_or_else(|| other.to_string());
                svg.push_str(&format!(
                    r#"<text x="{cx:.1}" y="{cy:.1}" font-size="12" text-anchor="middle" fill="{muted}">{txt}</text>"#,
                    cx = inner.x + inner.w * 0.5,
                    cy = inner.y + inner.h * 0.55,
                    muted = pal.muted,
                    txt = escape_xml(&truncate_chars(&fallback_text, 32))
                ));
            }
        }
    }

    svg.push_str("</svg>");
    (svg, overlays)
}

fn render_value_card(
    svg: &mut String,
    r: RectF,
    data: Option<&ResolvedWidgetData>,
    pal: &PaletteColors,
    eink: bool,
) {
    let val_str = data.and_then(|d| d.latest_text.as_deref()).unwrap_or("--");
    let unit = data.and_then(|d| d.unit.as_deref()).unwrap_or("");
    let font_size = ((r.h * 0.42).clamp(20.0, 44.0) + if eink { 4.0 } else { 0.0 }) as u32;
    let cy = r.y + r.h * 0.56;
    let display = if unit.is_empty() {
        truncate_chars(val_str, 18)
    } else {
        format!("{} {}", truncate_chars(val_str, 14), unit)
    };
    svg.push_str(&format!(
        r#"<text x="{x:.1}" y="{y:.1}" font-size="{fs}" font-weight="700" fill="{col}">{txt}</text>"#,
        x = r.x,
        y = cy,
        fs = font_size,
        col = pal.text,
        txt = escape_xml(&display)
    ));
}

fn render_line_chart(
    svg: &mut String,
    r: RectF,
    data: Option<&ResolvedWidgetData>,
    pal: &PaletteColors,
    fill_area: bool,
) {
    let series = data.map(|d| d.series.as_slice()).unwrap_or(&[]);
    if let Some(latest) = data.and_then(|d| d.latest_text.as_deref()) {
        let unit = data.and_then(|d| d.unit.as_deref()).unwrap_or("");
        let badge = if unit.is_empty() {
            latest.to_string()
        } else {
            format!("{} {}", latest, unit)
        };
        svg.push_str(&format!(
            r#"<text x="{rx:.1}" y="{ty:.1}" font-size="13" font-weight="700" text-anchor="end" fill="{col}">{txt}</text>"#,
            rx = r.x + r.w,
            ty = r.y - 10.0,
            col = pal.text,
            txt = escape_xml(&truncate_chars(&badge, 16))
        ));
    }

    if series.len() < 2 {
        svg.push_str(&format!(
            r#"<text x="{cx:.1}" y="{cy:.1}" font-size="12" text-anchor="middle" fill="{muted}">No trend data</text>"#,
            cx = r.x + r.w * 0.5,
            cy = r.y + r.h * 0.55,
            muted = pal.muted
        ));
        return;
    }

    let min_v = series.iter().copied().fold(f64::INFINITY, f64::min);
    let max_v = series.iter().copied().fold(f64::NEG_INFINITY, f64::max);
    let span = (max_v - min_v).abs().max(1e-6);

    let pad_top = 8.0;
    let pad_bot = 14.0;
    let plot_h = (r.h - pad_top - pad_bot).max(16.0);
    let n = series.len();

    // Subtle baseline grid
    svg.push_str(&format!(
        r#"<line x1="{x1:.1}" y1="{y:.1}" x2="{x2:.1}" y2="{y:.1}" stroke="{c}" stroke-width="0.7" />"#,
        x1 = r.x,
        x2 = r.x + r.w,
        y = r.y + pad_top + plot_h,
        c = pal.card_border
    ));

    let mut pts = Vec::with_capacity(n);
    for (idx, val) in series.iter().enumerate() {
        let px = r.x + (idx as f32 / (n - 1) as f32) * r.w;
        let norm = ((*val - min_v) / span) as f32;
        let py = r.y + pad_top + plot_h * (1.0 - norm);
        pts.push((px, py));
    }

    let pts_attr: String = pts
        .iter()
        .map(|(x, y)| format!("{x:.1},{y:.1}"))
        .collect::<Vec<_>>()
        .join(" ");

    if fill_area {
        let base_y = r.y + pad_top + plot_h;
        let area_pts = format!(
            "{:.1},{:.1} {} {:.1},{:.1}",
            pts[0].0,
            base_y,
            pts_attr,
            pts[n - 1].0,
            base_y
        );
        svg.push_str(&format!(
            r#"<polygon points="{pts}" fill="{fill}" fill-opacity="0.28" />"#,
            pts = area_pts,
            fill = pal.accent_fill
        ));
    }

    svg.push_str(&format!(
        r#"<polyline fill="none" stroke="{stroke}" stroke-width="2.2" stroke-linecap="round" stroke-linejoin="round" points="{pts}" />"#,
        stroke = pal.accent,
        pts = pts_attr
    ));

    svg.push_str(&format!(
        r#"<text x="{x:.1}" y="{y:.1}" font-size="10" fill="{muted}">min {min:.1} · max {max:.1}</text>"#,
        x = r.x,
        y = r.y + r.h,
        muted = pal.muted,
        min = min_v,
        max = max_v
    ));
}

fn render_bar_chart(
    svg: &mut String,
    r: RectF,
    data: Option<&ResolvedWidgetData>,
    pal: &PaletteColors,
) {
    let series = data.map(|d| d.series.as_slice()).unwrap_or(&[]);
    if series.is_empty() {
        svg.push_str(&format!(
            r#"<text x="{cx:.1}" y="{cy:.1}" font-size="12" text-anchor="middle" fill="{muted}">No bar data</text>"#,
            cx = r.x + r.w * 0.5,
            cy = r.y + r.h * 0.55,
            muted = pal.muted
        ));
        return;
    }

    let slice = if series.len() > 16 {
        &series[series.len() - 16..]
    } else {
        series
    };
    let max_v = slice.iter().copied().fold(0.0f64, f64::max).max(1e-6);
    let min_v = slice.iter().copied().fold(0.0f64, f64::min).min(0.0);
    let span = (max_v - min_v).max(1e-6);
    let n = slice.len() as f32;
    let slot_w = r.w / n;
    let bar_w = (slot_w * 0.65).max(3.0);
    let plot_h = (r.h - 14.0).max(16.0);

    for (i, val) in slice.iter().enumerate() {
        let norm = ((*val - min_v) / span) as f32;
        let bh = (norm * plot_h).max(2.0);
        let bx = r.x + (i as f32) * slot_w + (slot_w - bar_w) * 0.5;
        let by = r.y + plot_h - bh;
        svg.push_str(&format!(
            r#"<rect x="{bx:.1}" y="{by:.1}" width="{bw:.1}" height="{bh:.1}" rx="2" fill="{col}" />"#,
            bx = bx,
            by = by,
            bw = bar_w,
            bh = bh,
            col = pal.accent
        ));
    }
}

fn render_pie_chart(
    svg: &mut String,
    r: RectF,
    data: Option<&ResolvedWidgetData>,
    pal: &PaletteColors,
) {
    let val = data
        .and_then(|d| d.latest_num)
        .unwrap_or(0.0)
        .clamp(0.0, 100.0);
    let cx = r.x + r.w * 0.5;
    let cy = r.y + r.h * 0.5;
    let rad = (r.w.min(r.h) * 0.34).max(16.0);
    let circ = 2.0 * std::f32::consts::PI * rad;
    let dash = circ * (val as f32 / 100.0);
    svg.push_str(&format!(
        r#"<circle cx="{cx:.1}" cy="{cy:.1}" r="{rad:.1}" fill="none" stroke="{bg}" stroke-width="10" />"#,
        cx = cx,
        cy = cy,
        rad = rad,
        bg = pal.card_border
    ));
    svg.push_str(&format!(
        r#"<circle cx="{cx:.1}" cy="{cy:.1}" r="{rad:.1}" fill="none" stroke="{fg}" stroke-width="10" stroke-dasharray="{dash:.1} {circ:.1}" transform="rotate(-90 {cx:.1} {cy:.1})" />"#,
        cx = cx,
        cy = cy,
        rad = rad,
        fg = pal.accent,
        dash = dash,
        circ = circ
    ));
    svg.push_str(&format!(
        r#"<text x="{cx:.1}" y="{ty:.1}" font-size="14" font-weight="700" text-anchor="middle" fill="{col}">{pct:.0}%</text>"#,
        cx = cx,
        ty = cy + 5.0,
        col = pal.text,
        pct = val
    ));
}

fn render_progress_bar(
    svg: &mut String,
    r: RectF,
    comp: &DashboardComponent,
    data: Option<&ResolvedWidgetData>,
    pal: &PaletteColors,
) {
    let max_val = comp
        .config
        .as_ref()
        .and_then(|c| c.get("maxValue").or_else(|| c.get("max")))
        .and_then(|v| v.as_f64())
        .filter(|m| *m > 0.0)
        .unwrap_or(100.0);
    let raw = data.and_then(|d| d.latest_num).unwrap_or(0.0);
    let pct = ((raw / max_val) * 100.0).clamp(0.0, 100.0);

    let bar_h = 14.0f32;
    let by = r.y + (r.h - bar_h) * 0.55;
    let fill_w = (r.w * (pct as f32 / 100.0)).max(2.0);

    svg.push_str(&format!(
        r#"<text x="{x:.1}" y="{ty:.1}" font-size="18" font-weight="700" fill="{col}">{pct:.0}%</text>"#,
        x = r.x,
        ty = by - 8.0,
        col = pal.text,
        pct = pct
    ));
    svg.push_str(&format!(
        r#"<rect x="{x:.1}" y="{y:.1}" width="{w:.1}" height="{h:.1}" rx="6" fill="{bg}" />"#,
        x = r.x,
        y = by,
        w = r.w,
        h = bar_h,
        bg = pal.card_border
    ));
    svg.push_str(&format!(
        r#"<rect x="{x:.1}" y="{y:.1}" width="{w:.1}" height="{h:.1}" rx="6" fill="{fg}" />"#,
        x = r.x,
        y = by,
        w = fill_w,
        h = bar_h,
        fg = pal.accent
    ));
}

fn render_led_widget(
    svg: &mut String,
    r: RectF,
    data: Option<&ResolvedWidgetData>,
    pal: &PaletteColors,
) {
    let on = data.and_then(|d| d.latest_bool).unwrap_or(false);
    let cy = r.y + r.h * 0.52;
    let cx = r.x + 18.0;
    let dot_col = if on { pal.success } else { pal.muted };
    let label = data
        .and_then(|d| d.latest_text.as_deref())
        .unwrap_or(if on { "ON" } else { "OFF" });

    svg.push_str(&format!(
        r#"<circle cx="{cx:.1}" cy="{cy:.1}" r="11" fill="{col}" />"#,
        cx = cx,
        cy = cy,
        col = dot_col
    ));
    svg.push_str(&format!(
        r#"<text x="{x:.1}" y="{y:.1}" font-size="20" font-weight="700" fill="{col}">{txt}</text>"#,
        x = cx + 22.0,
        y = cy + 7.0,
        col = pal.text,
        txt = escape_xml(&truncate_chars(label, 14))
    ));
}

fn render_text_widget(svg: &mut String, r: RectF, comp: &DashboardComponent, pal: &PaletteColors) {
    let content = comp
        .config
        .as_ref()
        .and_then(|c| {
            c.get("content")
                .or_else(|| c.get("text"))
                .or_else(|| c.get("markdown"))
                .and_then(|v| v.as_str())
        })
        .unwrap_or("");
    let max_chars = ((r.w / 7.5) as usize).clamp(16, 72);
    let max_lines = ((r.h / 18.0) as usize).clamp(1, 10);
    let lines = wrap_text_lines(content, max_chars, max_lines);
    for (idx, line) in lines.iter().enumerate() {
        let ly = r.y + 14.0 + (idx as f32) * 18.0;
        svg.push_str(&format!(
            r#"<text x="{x:.1}" y="{y:.1}" font-size="13" fill="{col}">{txt}</text>"#,
            x = r.x,
            y = ly,
            col = pal.text,
            txt = escape_xml(line)
        ));
    }
}

fn render_alert_widget(
    svg: &mut String,
    r: RectF,
    data: Option<&ResolvedWidgetData>,
    pal: &PaletteColors,
) {
    let alerts = data.map(|d| d.alerts.as_slice()).unwrap_or(&[]);
    if alerts.is_empty() {
        svg.push_str(&format!(
            r#"<text x="{x:.1}" y="{y:.1}" font-size="14" font-weight="600" fill="{col}">All systems normal</text>"#,
            x = r.x,
            y = r.y + r.h * 0.55,
            col = pal.success
        ));
        return;
    }
    let max_lines = ((r.h / 18.0) as usize).clamp(1, 4);
    for (idx, alert) in alerts.iter().take(max_lines).enumerate() {
        let ly = r.y + 14.0 + (idx as f32) * 18.0;
        svg.push_str(&format!(
            r#"<text x="{x:.1}" y="{y:.1}" font-size="13" font-weight="600" fill="{col}">! {txt}</text>"#,
            x = r.x,
            y = ly,
            col = pal.error,
            txt = escape_xml(&truncate_chars(alert, ((r.w / 8.0) as usize).clamp(16, 48)))
        ));
    }
}

fn render_agent_widget(
    svg: &mut String,
    r: RectF,
    data: Option<&ResolvedWidgetData>,
    pal: &PaletteColors,
) {
    let Some(d) = data else {
        svg.push_str(&format!(
            r#"<text x="{x:.1}" y="{y:.1}" font-size="12" fill="{col}">No agent configured</text>"#,
            x = r.x,
            y = r.y + 20.0,
            col = pal.muted
        ));
        return;
    };

    let name = d.agent_name.as_deref().unwrap_or("AI Agent");
    let status = d.agent_status.as_deref().unwrap_or("Idle");
    let status_col = match status {
        "Completed" => pal.success,
        "Failed" => pal.error,
        "Partial" => pal.warning,
        _ => pal.muted,
    };

    svg.push_str(&format!(
        r#"<text x="{x:.1}" y="{y:.1}" font-size="14" font-weight="700" fill="{col}">{name}</text>"#,
        x = r.x,
        y = r.y + 14.0,
        col = pal.text,
        name = escape_xml(&truncate_chars(name, 26))
    ));
    svg.push_str(&format!(
        r#"<text x="{rx:.1}" y="{y:.1}" font-size="12" font-weight="600" text-anchor="end" fill="{col}">{st}</text>"#,
        rx = r.x + r.w,
        y = r.y + 14.0,
        col = status_col,
        st = escape_xml(status)
    ));

    let mut cur_y = r.y + 34.0;
    if !d.agent_structured.is_empty() {
        let kv_line = d
            .agent_structured
            .iter()
            .map(|(k, v)| format!("{k}: {v}"))
            .collect::<Vec<_>>()
            .join("  |  ");
        svg.push_str(&format!(
            r#"<text x="{x:.1}" y="{y:.1}" font-size="12" font-weight="600" fill="{col}">{txt}</text>"#,
            x = r.x,
            y = cur_y,
            col = pal.accent,
            txt = escape_xml(&truncate_chars(&kv_line, ((r.w / 7.5) as usize).clamp(20, 64)))
        ));
        cur_y += 20.0;
    }

    if let Some(conclusion) = d.agent_conclusion.as_deref() {
        let rem_h = (r.y + r.h - cur_y).max(16.0);
        let max_lines = ((rem_h / 17.0) as usize).clamp(1, 6);
        let max_chars = ((r.w / 7.5) as usize).clamp(18, 68);
        for line in wrap_text_lines(conclusion, max_chars, max_lines) {
            svg.push_str(&format!(
                r#"<text x="{x:.1}" y="{y:.1}" font-size="12" fill="{col}">{txt}</text>"#,
                x = r.x,
                y = cur_y,
                col = pal.text,
                txt = escape_xml(&line)
            ));
            cur_y += 17.0;
        }
    }
}

/// Floyd-Steinberg error-diffusion dithering into the chosen E-ink palette.
pub fn apply_palette_dither(img: &mut RgbaImage, palette: EinkPalette) {
    let colors = palette.colors();
    if colors.is_empty() {
        return;
    }
    let w = img.width() as usize;
    let h = img.height() as usize;
    if w == 0 || h == 0 {
        return;
    }

    let mut buf: Vec<[f32; 3]> = img
        .pixels()
        .map(|p| [p[0] as f32, p[1] as f32, p[2] as f32])
        .collect();

    for y in 0..h {
        for x in 0..w {
            let idx = y * w + x;
            let old = buf[idx];
            let new = nearest_palette_color(old, colors);
            buf[idx] = [new[0] as f32, new[1] as f32, new[2] as f32];
            img.put_pixel(x as u32, y as u32, Rgba([new[0], new[1], new[2], 255]));

            let err = [
                old[0] - new[0] as f32,
                old[1] - new[1] as f32,
                old[2] - new[2] as f32,
            ];

            let distribute = |nx: isize, ny: isize, weight: f32, b: &mut Vec<[f32; 3]>| {
                if nx >= 0 && (nx as usize) < w && ny >= 0 && (ny as usize) < h {
                    let ni = (ny as usize) * w + (nx as usize);
                    b[ni][0] = (b[ni][0] + err[0] * weight).clamp(0.0, 255.0);
                    b[ni][1] = (b[ni][1] + err[1] * weight).clamp(0.0, 255.0);
                    b[ni][2] = (b[ni][2] + err[2] * weight).clamp(0.0, 255.0);
                }
            };

            let xi = x as isize;
            let yi = y as isize;
            distribute(xi + 1, yi, 7.0 / 16.0, &mut buf);
            distribute(xi - 1, yi + 1, 3.0 / 16.0, &mut buf);
            distribute(xi, yi + 1, 5.0 / 16.0, &mut buf);
            distribute(xi + 1, yi + 1, 1.0 / 16.0, &mut buf);
        }
    }
}

fn nearest_palette_color(px: [f32; 3], palette: &[[u8; 3]]) -> [u8; 3] {
    let mut best = palette[0];
    let mut best_dist = f32::MAX;
    for &c in palette {
        let dr = px[0] - c[0] as f32;
        let dg = px[1] - c[1] as f32;
        let db = px[2] - c[2] as f32;
        // Perceptual luminance-weighted RGB squared distance
        let dist = dr * dr * 0.299 + dg * dg * 0.587 + db * db * 0.114;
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
    use neomind_storage::dashboards::{
        ComponentPosition, DashboardLayout, LayoutBreakpoints, RowsValue,
    };

    fn sample_dashboard() -> Dashboard {
        Dashboard {
            id: "dash-test".to_string(),
            name: "Cold Room Ops".to_string(),
            description: None,
            layout: DashboardLayout {
                columns: 12,
                rows: RowsValue::String("auto".to_string()),
                breakpoints: LayoutBreakpoints {
                    lg: 1200,
                    md: 996,
                    sm: 768,
                    xs: 480,
                },
            },
            components: vec![
                DashboardComponent {
                    id: "c1".to_string(),
                    component_type: "value-card".to_string(),
                    position: ComponentPosition {
                        x: 0,
                        y: 0,
                        w: 4,
                        h: 2,
                        min_w: None,
                        min_h: None,
                        max_w: None,
                        max_h: None,
                    },
                    title: Some("Cold Room Temp".to_string()),
                    data_source: None,
                    display: None,
                    config: Some(serde_json::json!({"unit": "°C"})),
                    actions: None,
                },
                DashboardComponent {
                    id: "c2".to_string(),
                    component_type: "line-chart".to_string(),
                    position: ComponentPosition {
                        x: 4,
                        y: 0,
                        w: 8,
                        h: 2,
                        min_w: None,
                        min_h: None,
                        max_w: None,
                        max_h: None,
                    },
                    title: Some("24h Trend".to_string()),
                    data_source: None,
                    display: None,
                    config: None,
                    actions: None,
                },
            ],
            created_at: 0,
            updated_at: 0,
            is_default: None,
            sort_order: Some(0),
        }
    }

    #[test]
    fn renders_valid_png_and_jpeg_snapshot() {
        let dash = sample_dashboard();
        let mut widgets = HashMap::new();
        widgets.insert(
            "c1".to_string(),
            ResolvedWidgetData {
                component_id: "c1".to_string(),
                latest_text: Some("-18.4".to_string()),
                latest_num: Some(-18.4),
                unit: Some("°C".to_string()),
                ..Default::default()
            },
        );
        widgets.insert(
            "c2".to_string(),
            ResolvedWidgetData {
                component_id: "c2".to_string(),
                latest_text: Some("-18.4".to_string()),
                series: vec![-19.1, -18.8, -18.5, -18.4],
                ..Default::default()
            },
        );

        let png_opts = resolve_snapshot_options(
            &dash,
            &SnapshotQuery {
                w: Some(800),
                h: Some(480),
                format: Some("png".to_string()),
                quality: None,
                theme: None,
                eink: Some(true),
                palette: Some("bw".to_string()),
                rotate: Some(90),
                header: Some(true),
                nocache: None,
            },
        );
        let (png_bytes, etag) =
            render_dashboard_snapshot_bytes(&dash, &widgets, &png_opts, "2026-11-30 08:30 UTC")
                .expect("PNG render must succeed");
        assert!(png_bytes.starts_with(b"\x89PNG\r\n\x1a\n"));
        assert!(etag.starts_with('"') && etag.ends_with('"'));
        let decoded = image::load_from_memory(&png_bytes).unwrap();
        // Rotated 90 deg from 800x480 -> 480x800
        assert_eq!(decoded.width(), 480);
        assert_eq!(decoded.height(), 800);

        let jpg_opts = resolve_snapshot_options(
            &dash,
            &SnapshotQuery {
                w: Some(800),
                h: Some(480),
                format: Some("jpg".to_string()),
                quality: Some(85),
                theme: Some("dark".to_string()),
                eink: Some(false),
                palette: Some("full".to_string()),
                rotate: Some(0),
                header: Some(true),
                nocache: None,
            },
        );
        let (jpg_bytes, _) =
            render_dashboard_snapshot_bytes(&dash, &widgets, &jpg_opts, "2026-11-30 08:30 UTC")
                .expect("JPEG render must succeed");
        assert!(jpg_bytes.starts_with(&[0xFF, 0xD8, 0xFF]));
    }

    #[test]
    fn floyd_steinberg_quantizes_strictly_to_bwr_palette() {
        let mut img = RgbaImage::from_fn(24, 16, |x, y| {
            Rgba([((x * 11) % 255) as u8, ((y * 16) % 255) as u8, 120, 255])
        });
        apply_palette_dither(&mut img, EinkPalette::Bwr);
        let allowed = EinkPalette::Bwr.colors();
        for p in img.pixels() {
            let rgb = [p[0], p[1], p[2]];
            assert!(
                allowed.contains(&rgb),
                "unexpected quantized color: {:?}",
                rgb
            );
        }
    }

    #[test]
    fn utf8_cjk_truncation_never_panics() {
        let chinese = "冷库一号实时监控面板——温湿度超限告警与智能巡检结论🎉🔥✅";
        let truncated = truncate_chars(chinese, 10);
        assert_eq!(truncated.chars().count(), 10);
        let lines = wrap_text_lines(chinese, 12, 4);
        assert!(!lines.is_empty());
        assert_eq!(escape_xml("A&B<C>\"D'"), "A&amp;B&lt;C&gt;&quot;D&#39;");
    }
}

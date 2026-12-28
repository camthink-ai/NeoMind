//! Dashboard handlers
//!
//! Provides API endpoints for managing visual dashboards with components.

use axum::{
    Json,
    body::Body,
    extract::{Path, Query, State},
    http::{Method, Request, StatusCode},
    response::{IntoResponse, Response},
};
use serde::{Deserialize, Serialize};

use super::{
    ServerState,
    common::{HandlerResult, ok},
};
use crate::automation::types::{AutomationMetadata, TransformAutomation};
use crate::models::ErrorResponse;
use crate::rate_limit::{RateLimitConfig, RateLimitExceeded, RateLimiter};
use neomind_core::event::NeoMindEvent;
use neomind_storage::dashboards::{
    Dashboard as StoredDashboard, DashboardComponent as StoredComponent,
    DashboardLayout as StoredLayout, DashboardSettings as StoredSettings,
    DashboardTemplate as StoredTemplate, SharePermissions as StoredSharePermissions,
    ShareToken as StoredShareToken, default_templates,
};

/// Reject ephemeral or wrong-level component keys that serde would silently drop.
/// value-card / charts bind live metrics with `data_source`; static prose uses markdown-display `config.content`.
fn reject_ephemeral_static_fields(c: &serde_json::Value, index: usize) -> Result<(), String> {
    let Some(obj) = c.as_object() else {
        return Ok(());
    };
    let mut bad = Vec::new();
    if obj.contains_key("data") {
        bad.push("data");
    }
    if obj.contains_key("label") {
        bad.push("label");
    }
    if obj.contains_key("source") {
        bad.push("source");
    }
    if bad.is_empty() {
        return Ok(());
    }
    Err(format!(
        "component[{index}] has unknown field(s) {} — they are NOT persisted. \
         Bind live values with `data_source` (e.g. `{{\"type\":\"telemetry\",\"deviceId\":\"<device-id>\",\"metricId\":\"<metric>\"}}`), NOT top-level `source`/`data`/`label`. \
         Static text belongs on `markdown-display` via `config.content`.",
        bad.iter()
            .map(|k| format!("`{k}`"))
            .collect::<Vec<_>>()
            .join(", ")
    ))
}

/// Reject any unknown top-level component keys after normalization so serde
/// never silently drops wrong-level fields (for example `content`, `url`,
/// `min`, or orphan `metric`) while returning HTTP 200.
fn reject_unknown_component_fields(val: &serde_json::Value, index: usize) -> Result<(), String> {
    const ALLOWED: &[&str] = &[
        "id",
        "type",
        "position",
        "title",
        "data_source",
        "display",
        "config",
        "actions",
    ];
    let Some(obj) = val.as_object() else {
        return Ok(());
    };
    let mut unknown: Vec<&str> = obj
        .keys()
        .map(String::as_str)
        .filter(|k| !ALLOWED.contains(k))
        .collect();
    if unknown.is_empty() {
        return Ok(());
    }
    unknown.sort_unstable();
    let formatted = unknown
        .iter()
        .map(|k| format!("`{k}`"))
        .collect::<Vec<_>>()
        .join(", ");
    let widget_type = obj
        .get("type")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("<type>");
    Err(format!(
        "component[{index}] has unknown top-level field(s) {formatted} — serde would silently drop them. \
         Only `id`, `type`, `position`, `title`, `data_source`, `display`, `config`, `actions` are accepted at the top level; \
         put widget-specific options inside `\"config\": {{ ... }}` (or bind live telemetry via `\"data_source\"`). \
         Run `neomind widget get {widget_type}` to inspect its config_schema and usage_example."
    ))
}

/// Sorted, pipe-joined known types for error hints. The hardcoded hint list
/// drifted from the registry and recommended `gauge` — a type the dynamic
/// validation itself rejects. Hints must come from the same source of truth
/// as the check (builtin ∪ community ∪ extension-bundled).
fn known_widget_types_hint(state: &ServerState) -> String {
    let mut types: Vec<String> = collect_known_widget_types(state).into_iter().collect();
    types.sort();
    types.join("|")
}

/// All widget type ids the frontend can render: builtin ∪ community ∪
/// extension-bundled. Shared by the add-components and update (full-replace)
/// paths so both reject unknown types at the door.
fn collect_known_widget_types(state: &ServerState) -> std::collections::HashSet<String> {
    let mut known: std::collections::HashSet<String> =
        neomind_core::dashboard::BUILTIN_WIDGET_TYPES
            .iter()
            .map(|t| t.type_id.to_string())
            .collect();
    if let Ok(installed) = state.frontend_component_store.list_all() {
        for m in installed {
            known.insert(m.id.clone());
        }
    }
    // Extension-bundled components (from installed extensions). The
    // async runtime list is not awaitable here (sync validation block),
    // so read the store's file paths and scan frontend/ manifests.
    for rec in state.extensions.store.load_all().unwrap_or_default() {
        let dir = std::path::Path::new(&rec.file_path)
            .parent()
            .map(|p| p.to_path_buf());
        if let Some(dir) = dir {
            for c in super::extensions::load_extension_components(&rec.id, Some(&dir))
                .unwrap_or_default()
            {
                known.insert(c.component_type.clone());
            }
        }
    }
    known
}

/// Resolve a dashboard by id first, then by exact NAME. Every handler that
/// takes :id must resolve identically — LLM callers naturally address boards
/// by name (or reuse the name after a `dashboard get` that itself accepts
/// names); a get-by-name that succeeds followed by a mutation-by-name that
/// 404s traps small models into hallucinating success (observed 2026-08-23).
pub(crate) fn resolve_dashboard(
    state: &ServerState,
    id_or_name: &str,
) -> Result<StoredDashboard, ErrorResponse> {
    match state.dashboard_store.load(id_or_name) {
        Ok(Some(d)) => Ok(d),
        Ok(None) => {
            let all = state.dashboard_store.list_all().map_err(|e| {
                ErrorResponse::internal(format!("Failed to list dashboards: {}", e))
            })?;
            all.into_iter().find(|d| d.name == id_or_name).ok_or_else(|| {
                ErrorResponse::not_found(format!(
                    "Dashboard '{}' not found (by id or name) — run `neomind dashboard list` for valid ids",
                    id_or_name
                ))
            })
        }
        Err(e) => Err(ErrorResponse::internal(format!(
            "Failed to load dashboard: {}",
            e
        ))),
    }
}

/// Emit a DashboardUpdated event to notify frontend of changes.
fn emit_dashboard_event(state: &ServerState, dashboard_id: &str, action: &str) {
    if let Some(event_bus) = state.core.event_bus.clone() {
        let event = NeoMindEvent::DashboardUpdated {
            dashboard_id: dashboard_id.to_string(),
            action: action.to_string(),
            timestamp: chrono::Utc::now().timestamp(),
        };
        tokio::spawn(async move {
            event_bus.publish(event).await;
        });
    }
}

// ============================================================================
// API Types (match frontend expectations)
// ============================================================================

/// Dashboard layout configuration
#[derive(utoipa::ToSchema, Debug, Clone, Serialize, Deserialize)]
pub struct DashboardLayout {
    pub columns: u32,
    #[serde(alias = "rows", rename = "rows")]
    pub rows: RowsValue,
    pub breakpoints: LayoutBreakpoints,
}

impl Default for DashboardLayout {
    fn default() -> Self {
        Self {
            columns: 12,
            rows: RowsValue::String("auto".to_string()),
            breakpoints: LayoutBreakpoints::default(),
        }
    }
}

/// Rows value - can be "auto" string or a number
#[derive(utoipa::ToSchema, Debug, Clone, Serialize, Deserialize)]
#[serde(untagged)]
pub enum RowsValue {
    String(String),
    Number(u32),
}

#[derive(utoipa::ToSchema, Debug, Clone, Serialize, Deserialize)]
pub struct LayoutBreakpoints {
    pub lg: u32,
    pub md: u32,
    pub sm: u32,
    pub xs: u32,
}

impl Default for LayoutBreakpoints {
    fn default() -> Self {
        Self {
            lg: 1200,
            md: 996,
            sm: 768,
            xs: 480,
        }
    }
}

/// Fallback grid tile for components submitted without an explicit position.
fn default_component_position() -> ComponentPosition {
    ComponentPosition {
        x: 0,
        y: 0,
        w: 6,
        h: 4,
        min_w: None,
        min_h: None,
        max_w: None,
        max_h: None,
    }
}

/// Component position on the grid
#[derive(utoipa::ToSchema, Debug, Clone, Serialize, Deserialize)]
pub struct ComponentPosition {
    pub x: u32,
    pub y: u32,
    pub w: u32,
    pub h: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub min_w: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub min_h: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_w: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_h: Option<u32>,
}

/// Dashboard component
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DashboardComponent {
    pub id: String,
    /// Widget type: `value-card` | `line-chart` | `bar-chart` | `gauge` | `markdown-display`
    #[serde(alias = "type", rename = "type")]
    pub component_type: String,
    /// Omitted in hand-written JSON (models, API-first users) -> a sane
    /// default tile instead of a 400. The old hard requirement made the
    /// CLI help's own example fail against the API.
    #[serde(default = "default_component_position")]
    pub position: ComponentPosition,
    #[serde(
        skip_serializing_if = "Option::is_none",
        alias = "title",
        rename = "title"
    )]
    pub title: Option<String>,
    #[serde(
        skip_serializing_if = "Option::is_none",
        alias = "data_source",
        alias = "dataSource",
        alias = "datasource",
        rename = "data_source"
    )]
    pub data_source: Option<serde_json::Value>,
    #[serde(
        skip_serializing_if = "Option::is_none",
        alias = "display",
        rename = "display"
    )]
    pub display: Option<serde_json::Value>,
    #[serde(
        skip_serializing_if = "Option::is_none",
        alias = "config",
        rename = "config"
    )]
    pub config: Option<serde_json::Value>,
    #[serde(
        skip_serializing_if = "Option::is_none",
        alias = "actions",
        rename = "actions"
    )]
    pub actions: Option<serde_json::Value>,
}

/// Persistent dashboard-level preferences.
#[derive(utoipa::ToSchema, Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DashboardSettingsDTO {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_time_window: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub density: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub refresh_interval: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub theme_override: Option<String>,
}

impl From<StoredSettings> for DashboardSettingsDTO {
    fn from(s: StoredSettings) -> Self {
        Self {
            default_time_window: s.default_time_window,
            density: s.density,
            refresh_interval: s.refresh_interval,
            theme_override: s.theme_override,
        }
    }
}

impl From<DashboardSettingsDTO> for StoredSettings {
    fn from(s: DashboardSettingsDTO) -> Self {
        Self {
            default_time_window: s.default_time_window,
            density: s.density,
            refresh_interval: s.refresh_interval,
            theme_override: s.theme_override,
        }
    }
}

/// Dashboard
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Dashboard {
    pub id: String,
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    pub layout: DashboardLayout,
    pub components: Vec<DashboardComponent>,
    #[serde(alias = "created_at", rename = "created_at")]
    pub created_at: i64,
    #[serde(alias = "updated_at", rename = "updated_at")]
    pub updated_at: i64,
    #[serde(
        skip_serializing_if = "Option::is_none",
        alias = "is_default",
        rename = "is_default"
    )]
    pub is_default: Option<bool>,
    /// Manual sort order (lower = higher in the sidebar list).
    #[serde(
        skip_serializing_if = "Option::is_none",
        alias = "sort_order",
        rename = "sort_order"
    )]
    pub sort_order: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub settings: Option<DashboardSettingsDTO>,
}

/// Request to create a dashboard
#[derive(utoipa::ToSchema, Debug, Deserialize)]
pub struct CreateDashboardRequest {
    pub name: String,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub layout: DashboardLayout,
    #[serde(default)]
    pub components: Vec<serde_json::Value>,
    #[serde(default)]
    pub settings: Option<DashboardSettingsDTO>,
    #[serde(default)]
    pub template: Option<String>,
    /// Allow creating a dashboard with the same normalized name as an existing one.
    #[serde(default)]
    pub allow_duplicate: bool,
}

#[derive(utoipa::ToSchema, Debug, Clone, Serialize, Deserialize)]
pub struct CreateDashboardComponent {
    /// Optional client-provided ID; if absent, server generates one
    #[serde(skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    /// Widget type: `value-card` | `line-chart` | `bar-chart` | `gauge` | `markdown-display`
    #[serde(alias = "type", rename = "type")]
    pub component_type: String,
    /// Omitted in hand-written JSON (models, API-first users) -> auto-placed on
    /// the 12-column grid using widget-appropriate proportions without overlaps.
    #[serde(default)]
    pub position: Option<ComponentPosition>,
    #[serde(
        skip_serializing_if = "Option::is_none",
        alias = "title",
        rename = "title"
    )]
    pub title: Option<String>,
    #[serde(
        skip_serializing_if = "Option::is_none",
        alias = "data_source",
        alias = "dataSource",
        alias = "datasource",
        rename = "data_source"
    )]
    pub data_source: Option<serde_json::Value>,
    #[serde(
        skip_serializing_if = "Option::is_none",
        alias = "display",
        rename = "display"
    )]
    pub display: Option<serde_json::Value>,
    #[serde(
        skip_serializing_if = "Option::is_none",
        alias = "config",
        rename = "config"
    )]
    pub config: Option<serde_json::Value>,
    #[serde(
        skip_serializing_if = "Option::is_none",
        alias = "actions",
        rename = "actions"
    )]
    pub actions: Option<serde_json::Value>,
}

/// Request to update a dashboard - use serde_json::Value to accept flexible formats
#[derive(utoipa::ToSchema, Debug, Deserialize)]
pub struct UpdateDashboardRequest {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub layout: Option<DashboardLayout>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub components: Option<Vec<serde_json::Value>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub settings: Option<DashboardSettingsDTO>,
}

/// Dashboard template
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DashboardTemplate {
    pub id: String,
    pub name: String,
    pub description: String,
    pub category: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
    pub layout: DashboardLayout,
    pub components: Vec<serde_json::Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub required_resources: Option<RequiredResources>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RequiredResources {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub devices: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub agents: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rules: Option<u32>,
}

/// Response with dashboards list
#[derive(Serialize)]
pub struct DashboardsResponse {
    pub dashboards: Vec<Dashboard>,
    pub count: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub total: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub limit: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub offset: Option<usize>,
}

/// Pagination query parameters
#[derive(Debug, Deserialize)]
pub struct PaginationParams {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub limit: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub offset: Option<usize>,
}

// ============================================================================
// Conversion Helpers
// ============================================================================

/// Convert stored dashboard to API dashboard
fn stored_to_api(dashboard: &StoredDashboard) -> Dashboard {
    Dashboard {
        id: dashboard.id.clone(),
        name: dashboard.name.clone(),
        description: dashboard.description.clone(),
        layout: convert_layout(&dashboard.layout),
        components: dashboard.components.iter().map(convert_component).collect(),
        created_at: dashboard.created_at,
        updated_at: dashboard.updated_at,
        is_default: dashboard.is_default,
        sort_order: dashboard.sort_order,
        settings: dashboard.settings.clone().map(Into::into),
    }
}

/// Convert API layout to stored layout
fn api_to_stored_layout(layout: &DashboardLayout) -> StoredLayout {
    StoredLayout {
        columns: layout.columns,
        rows: match &layout.rows {
            RowsValue::String(s) => neomind_storage::dashboards::RowsValue::String(s.clone()),
            RowsValue::Number(n) => neomind_storage::dashboards::RowsValue::Number(*n),
        },
        breakpoints: neomind_storage::dashboards::LayoutBreakpoints {
            lg: layout.breakpoints.lg,
            md: layout.breakpoints.md,
            sm: layout.breakpoints.sm,
            xs: layout.breakpoints.xs,
        },
    }
}

/// Convert stored layout to API layout
fn convert_layout(layout: &StoredLayout) -> DashboardLayout {
    DashboardLayout {
        columns: layout.columns,
        rows: match &layout.rows {
            neomind_storage::dashboards::RowsValue::String(s) => RowsValue::String(s.clone()),
            neomind_storage::dashboards::RowsValue::Number(n) => RowsValue::Number(*n),
        },
        breakpoints: LayoutBreakpoints {
            lg: layout.breakpoints.lg,
            md: layout.breakpoints.md,
            sm: layout.breakpoints.sm,
            xs: layout.breakpoints.xs,
        },
    }
}

/// Semantic default & minimum grid sizes `(default_w, default_h, min_w, min_h)`
/// on the 12-column dashboard grid so auto-placed widgets look balanced instead
/// of giant overlapping 6×4 blocks.
fn widget_grid_defaults(component_type: &str) -> (u32, u32, u32, u32) {
    match component_type {
        "clock-banner" | "section-header" => (12, 1, 2, 1),
        "value-card" | "metric-card" | "counter" => (2, 1, 2, 1),
        "led-indicator" | "toggle-switch" => (2, 1, 1, 1),
        "progress-bar" => (4, 1, 2, 1),
        "sparkline" => (4, 2, 2, 1),
        "gauge" => (4, 3, 2, 2),
        "kpi-group" => (6, 2, 2, 2),
        "device-card" => (4, 3, 3, 2),
        "status-table" => (6, 4, 3, 2),
        "alert-feed" => (6, 4, 3, 3),
        "line-chart" | "area-chart" | "bar-chart" => (6, 4, 4, 3),
        "pie-chart" => (4, 3, 2, 3),
        "image-display" | "markdown-display" | "custom-layer" => (4, 3, 2, 2),
        "video-display" => (6, 4, 3, 2),
        "web-display" => (6, 4, 3, 3),
        "image-history" => (6, 5, 4, 3),
        "map-display" => (6, 4, 4, 3),
        _ => (6, 4, 3, 2),
    }
}

/// Visual layout tier when auto-arranging a fresh dashboard without explicit
/// coordinates: KPI indicators & controls sit cleanly across the top rows,
/// charts/tables/feeds sit in the middle, full-width spatial/custom widgets below.
fn widget_layout_tier(component_type: &str) -> u8 {
    match component_type {
        "clock-banner" | "section-header" | "value-card" | "metric-card" | "counter"
        | "led-indicator" | "progress-bar" | "sparkline" | "toggle-switch" | "gauge"
        | "kpi-group" => 0,
        "line-chart" | "area-chart" | "bar-chart" | "pie-chart" | "image-display"
        | "video-display" | "image-history" | "markdown-display" | "web-display"
        | "status-table" | "device-card" | "alert-feed" => 1,
        _ => 2,
    }
}

fn is_timeseries_widget(component_type: &str) -> bool {
    matches!(
        component_type,
        "line-chart" | "area-chart" | "bar-chart" | "pie-chart" | "sparkline" | "image-history"
    )
}

/// Normalize a single DataSource JSON object so common LLM key spellings
/// (`deviceId`/`device_id`/`metric`/`metric_id`/`field`) always resolve cleanly
/// to the canonical frontend `DataSource` contract (`sourceId`, `property`, `metricId`).
fn normalize_single_data_source(
    obj: &mut serde_json::Map<String, serde_json::Value>,
    component_type: &str,
) {
    // 1. Normalize sourceId aliases: deviceId / device_id / source_id
    if !obj.contains_key("sourceId") {
        let alias = obj
            .get("deviceId")
            .or_else(|| obj.get("device_id"))
            .or_else(|| obj.get("source_id"))
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        if let Some(sid) = alias {
            obj.insert("sourceId".to_string(), serde_json::Value::String(sid));
        }
    }

    // 2. Normalize extension / agent / transform / system / device-info snake_case aliases
    for (snake, camel) in [
        ("extension_id", "extensionId"),
        ("extension_metric", "extensionMetric"),
        ("extension_command", "extensionCommand"),
        ("agent_id", "agentId"),
        ("transform_id", "transformId"),
        ("system_metric", "systemMetric"),
        ("info_property", "infoProperty"),
        ("time_window", "timeWindow"),
        ("time_range", "timeRange"),
        ("command_params", "commandParams"),
        ("value_mapping", "valueMapping"),
    ] {
        if !obj.contains_key(camel)
            && let Some(val) = obj.get(snake).cloned()
        {
            obj.insert(camel.to_string(), val);
        }
    }

    // 2b. System source normalization (both legacy `{ systemMetric: "used_memory" }`
    //     and unified `{ source: "system", id: "host"|"neomind", property: "..." }`).
    let is_system_source = obj.get("source").and_then(|v| v.as_str()) == Some("system")
        || obj.get("type").and_then(|v| v.as_str()) == Some("system")
        || obj.contains_key("systemMetric");
    if is_system_source {
        let raw_metric = obj
            .get("metricId")
            .or_else(|| obj.get("property"))
            .or_else(|| obj.get("systemMetric"))
            .or_else(|| obj.get("metric"))
            .or_else(|| obj.get("metric_id"))
            .or_else(|| obj.get("metricName"))
            .or_else(|| obj.get("metric_name"))
            .or_else(|| obj.get("field"))
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("cpu_usage");

        let mapped_metric = match raw_metric {
            "used_memory" => "used_memory_gb",
            "free_memory" => "free_memory_gb",
            "available_memory" => "available_memory_gb",
            "total_memory" => "total_memory_gb",
            "uptime" => "uptime_secs",
            "device_count" => "devices_total",
            "online_devices" => "devices_online",
            "offline_devices" => "devices_offline",
            other => other,
        }
        .to_string();

        let existing_scope = obj
            .get("id")
            .and_then(|v| v.as_str())
            .filter(|s| matches!(*s, "host" | "neomind"))
            .map(str::to_string);
        let scope = existing_scope.unwrap_or_else(|| {
            if matches!(
                mapped_metric.as_str(),
                "process_cpu_percent"
                    | "process_memory_mb"
                    | "process_threads"
                    | "data_dir_mb"
                    | "uptime_secs"
                    | "uptime"
                    | "devices_total"
                    | "device_count"
                    | "devices_online"
                    | "online_devices"
                    | "devices_offline"
                    | "offline_devices"
                    | "active_alerts"
                    | "alerts_today"
                    | "rules_total"
                    | "rules_enabled"
                    | "rules_triggered_today"
                    | "agents_total"
                    | "agents_active"
                    | "transforms_total"
                    | "transforms_enabled"
                    | "messages_total"
                    | "llm_backends_total"
                    | "llm_active_backend"
                    | "llm_status"
                    | "mqtt_status"
                    | "database_status"
                    | "extensions_total"
                    | "host_summary_md"
                    | "services_summary_md"
                    | "version"
            ) {
                "neomind".to_string()
            } else {
                "host".to_string()
            }
        });

        obj.insert(
            "source".to_string(),
            serde_json::Value::String("system".to_string()),
        );
        obj.insert("id".to_string(), serde_json::Value::String(scope));
        obj.insert(
            "type".to_string(),
            serde_json::Value::String("system".to_string()),
        );
        obj.insert(
            "metricId".to_string(),
            serde_json::Value::String(mapped_metric.clone()),
        );
        obj.insert(
            "property".to_string(),
            serde_json::Value::String(mapped_metric.clone()),
        );
        obj.insert(
            "field".to_string(),
            serde_json::Value::String(mapped_metric),
        );
        if !obj.contains_key("mode") {
            let mode = if is_timeseries_widget(component_type) {
                "timeseries"
            } else {
                "latest"
            };
            obj.insert(
                "mode".to_string(),
                serde_json::Value::String(mode.to_string()),
            );
        }
        return;
    }

    // 3. Infer `type` if omitted when a source identifier is present
    if !obj.contains_key("type") {
        let inferred = if obj.contains_key("extensionId") {
            if obj.contains_key("extensionCommand") {
                Some("extension-command")
            } else {
                Some("extension-metric")
            }
        } else if obj.contains_key("agentId") {
            Some("agent")
        } else if obj.contains_key("transformId") {
            Some("transform")
        } else if obj.contains_key("systemMetric") {
            Some("system")
        } else if obj.contains_key("command") {
            Some("command")
        } else if obj.contains_key("infoProperty") {
            Some("device-info")
        } else if obj.contains_key("sourceId") {
            // Device metrics (value-card, image-display, charts, etc.) use
            // `type: "telemetry"`. `type: "device"` is only for map markers.
            Some(if component_type == "map-display" {
                "device"
            } else {
                "telemetry"
            })
        } else {
            None
        };
        if let Some(t) = inferred {
            obj.insert("type".to_string(), serde_json::Value::String(t.to_string()));
        }
    }

    // 4. Normalize metric/property aliases and auto-upgrade mistaken
    //    `type: "device"` with a metric field on non-map widgets to
    //    `type: "telemetry"` (matching UnifiedDataSourceConfig & ImageDisplay).
    let metric_val = obj
        .get("property")
        .or_else(|| obj.get("metricId"))
        .or_else(|| obj.get("metric"))
        .or_else(|| obj.get("metric_id"))
        .or_else(|| obj.get("metricName"))
        .or_else(|| obj.get("metric_name"))
        .or_else(|| obj.get("field"))
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);

    if let Some(m) = metric_val {
        if !matches!(component_type, "map-display" | "device-card")
            && obj.get("type").and_then(|v| v.as_str()) == Some("device")
        {
            obj.insert(
                "type".to_string(),
                serde_json::Value::String("telemetry".to_string()),
            );
        }
        let ds_type = obj
            .get("type")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        match ds_type.as_str() {
            "telemetry" | "metric" | "transform" | "device" => {
                if !obj.contains_key("metricId") {
                    obj.insert("metricId".to_string(), serde_json::Value::String(m.clone()));
                }
                if !obj.contains_key("property") {
                    obj.insert("property".to_string(), serde_json::Value::String(m.clone()));
                }
                if !obj.contains_key("field") {
                    obj.insert("field".to_string(), serde_json::Value::String(m));
                }
                if ds_type == "telemetry" {
                    if !obj.contains_key("source") {
                        obj.insert(
                            "source".to_string(),
                            serde_json::Value::String("device".to_string()),
                        );
                    }
                    if !obj.contains_key("id")
                        && let Some(sid) = obj.get("sourceId").cloned()
                    {
                        obj.insert("id".to_string(), sid);
                    }
                    if !obj.contains_key("mode") {
                        let mode = if is_timeseries_widget(component_type) {
                            "timeseries"
                        } else {
                            "latest"
                        };
                        obj.insert(
                            "mode".to_string(),
                            serde_json::Value::String(mode.to_string()),
                        );
                    }
                }
            }
            _ => {}
        }
    }
}

/// Normalize a `data_source` JSON value (single object or array of objects).
fn normalize_data_source_value(val: &mut serde_json::Value, component_type: &str) {
    match val {
        serde_json::Value::Object(obj) => normalize_single_data_source(obj, component_type),
        serde_json::Value::Array(arr) => {
            for item in arr.iter_mut() {
                if let serde_json::Value::Object(obj) = item {
                    normalize_single_data_source(obj, component_type);
                }
            }
        }
        _ => {}
    }
}

/// Normalize a raw component JSON object before deserializing into `StoredComponent`:
/// - hoists camelCase `dataSource` / `config.dataSource` / `config.data_source` into `data_source`;
/// - synthesizes `data_source` from shorthand top-level `device_id`/`deviceId` + `metric`/`property`;
/// - normalizes field aliases inside `data_source`.
fn normalize_component_json(val: &mut serde_json::Value) {
    let Some(obj) = val.as_object_mut() else {
        return;
    };
    let component_type = obj
        .get("type")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();

    // Hoist camelCase/lowercase dataSource keys at top level and clear alias keys cleanly.
    let camel_ds = obj.remove("dataSource").filter(|v| !v.is_null());
    let lower_ds = obj.remove("datasource").filter(|v| !v.is_null());
    if !obj.contains_key("data_source")
        && let Some(ds) = camel_ds.or(lower_ds)
    {
        obj.insert("data_source".to_string(), ds);
    }
    // Hoist nested config.dataSource / config.data_source when top-level data_source is missing
    if !obj.contains_key("data_source") {
        let nested = obj
            .get_mut("config")
            .and_then(|c| c.as_object_mut())
            .and_then(|cfg| {
                cfg.remove("dataSource")
                    .or_else(|| cfg.remove("data_source"))
                    .filter(|v| !v.is_null())
            });
        if let Some(ds) = nested {
            obj.insert("data_source".to_string(), ds);
        }
    }
    // Synthesize data_source from shorthand top-level device_id/deviceId + metric/property
    if !obj.contains_key("data_source") {
        let dev = obj
            .get("device_id")
            .or_else(|| obj.get("deviceId"))
            .or_else(|| obj.get("sourceId"))
            .or_else(|| obj.get("source_id"))
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        if let Some(source_id) = dev {
            let metric = obj
                .get("metric")
                .or_else(|| obj.get("property"))
                .or_else(|| obj.get("metricId"))
                .or_else(|| obj.get("metric_id"))
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string);
            for key in ["device_id", "deviceId", "sourceId", "source_id"] {
                if obj.get(key).is_some_and(|v| v.is_string() || v.is_null()) {
                    obj.remove(key);
                }
            }
            for key in ["metric", "property", "metricId", "metric_id"] {
                if obj.get(key).is_some_and(|v| v.is_string() || v.is_null()) {
                    obj.remove(key);
                }
            }
            let mut ds = serde_json::Map::new();
            ds.insert("sourceId".to_string(), serde_json::Value::String(source_id));
            if let Some(m) = metric {
                ds.insert("property".to_string(), serde_json::Value::String(m));
            }
            obj.insert("data_source".to_string(), serde_json::Value::Object(ds));
        }
    }

    if let Some(ds) = obj.get_mut("data_source") {
        normalize_data_source_value(ds, &component_type);
    }
}

/// 2D occupancy grid over 12 columns to pack widgets without overlaps.
struct GridPacker {
    cols: u32,
    cells: Vec<[bool; 12]>,
}

impl GridPacker {
    fn new(existing: &[StoredComponent], cols: u32) -> Self {
        let mut packer = Self {
            cols: cols.clamp(1, 12),
            cells: Vec::new(),
        };
        for c in existing {
            packer.mark(c.position.x, c.position.y, c.position.w, c.position.h);
        }
        packer
    }

    fn ensure_rows(&mut self, rows: usize) {
        // Hard cap prevents authenticated OOM DoS from absurd `position.y` values.
        const MAX_GRID_ROWS: usize = 10_000;
        let clamped = rows.min(MAX_GRID_ROWS);
        if self.cells.len() < clamped {
            self.cells.resize(clamped, [false; 12]);
        }
    }

    fn fits(&self, x: u32, y: u32, w: u32, h: u32) -> bool {
        if w == 0 || h == 0 || x.saturating_add(w) > self.cols {
            return false;
        }
        for row in y..y.saturating_add(h) {
            if let Some(r) = self.cells.get(row as usize) {
                for col in x..x.saturating_add(w) {
                    if r[col as usize] {
                        return false;
                    }
                }
            }
        }
        true
    }

    fn mark(&mut self, x: u32, y: u32, w: u32, h: u32) {
        const MAX_GRID_ROWS: usize = 10_000;
        if w == 0 || h == 0 {
            return;
        }
        let y_start = (y as usize).min(MAX_GRID_ROWS);
        let y_end = (y.saturating_add(h) as usize).min(MAX_GRID_ROWS);
        self.ensure_rows(y_end);
        let x_start = (x as usize).min(self.cols as usize);
        let x_end = (x.saturating_add(w).min(self.cols)) as usize;
        for row in y_start..y_end {
            for col in x_start..x_end {
                self.cells[row][col] = true;
            }
        }
    }

    fn next_free_y(&self) -> u32 {
        self.cells.len() as u32
    }

    fn find_slot(&self, w: u32, h: u32, min_y: u32) -> (u32, u32) {
        let w = w.clamp(1, self.cols);
        let h = h.max(1);
        let mut y = min_y;
        loop {
            for x in 0..=(self.cols - w) {
                if self.fits(x, y, w, h) {
                    return (x, y);
                }
            }
            y += 1;
        }
    }
}

/// Auto-place components whose position was omitted, invalid, out-of-bounds, or
/// colliding with existing/earlier widgets. When auto-arranging a fresh batch of
/// components without explicit coordinates, balances row widths (e.g. 2 KPI cards
/// -> 6+6, 3 KPI cards -> 4+4+4, 1 chart -> 12) and puts KPI indicators above
/// charts for clean visual hierarchy.
fn auto_layout_components(
    existing: &[StoredComponent],
    new_items: &mut [(StoredComponent, bool)], // (component, has_explicit_position)
    cols: u32,
) {
    let cols = cols.clamp(1, 12);
    let all_auto_on_empty = existing.is_empty() && new_items.iter().all(|(_, explicit)| !*explicit);

    if all_auto_on_empty && !new_items.is_empty() {
        // Stable sort by visual tier: KPIs/controls on top, charts/displays below, maps/full-width last.
        new_items.sort_by_key(|(c, _)| widget_layout_tier(&c.component_type));

        // Shelf-pack into balanced full-width rows by tier so rows never look lopsided.
        let mut y = 0u32;
        let mut i = 0usize;
        while i < new_items.len() {
            let tier = widget_layout_tier(&new_items[i].0.component_type);
            let mut row_indices = Vec::new();
            let mut row_w = 0u32;
            let mut row_h = 1u32;

            while i < new_items.len() && widget_layout_tier(&new_items[i].0.component_type) == tier
            {
                let (dw, dh, _, _) = widget_grid_defaults(&new_items[i].0.component_type);
                let w = dw.min(cols);
                if !row_indices.is_empty() && row_w + w > cols {
                    break;
                }
                row_indices.push((i, w, dh));
                row_w += w;
                row_h = row_h.max(dh);
                i += 1;
            }

            // Expand items evenly across the 12 columns when a row has leftover space:
            // - 1 KPI card: keep clean width 6 (or 4) instead of stretching 12 cols wide
            // - 2+ KPI cards or any chart/media/map row: fill all 12 cols evenly!
            let count = row_indices.len() as u32;
            let fill_full = tier > 0 || count >= 2;
            let mut x = 0u32;
            for (pos_in_row, (idx, orig_w, _dh)) in row_indices.iter().enumerate() {
                let target_w = if fill_full && row_w < cols && count > 0 {
                    let base = cols / count;
                    let rem = cols % count;
                    base + u32::from((pos_in_row as u32) < rem)
                } else {
                    *orig_w
                };
                let (_, _, min_w, min_h) = widget_grid_defaults(&new_items[*idx].0.component_type);
                new_items[*idx].0.position = neomind_storage::dashboards::ComponentPosition {
                    x,
                    y,
                    w: target_w.clamp(min_w.min(cols), cols),
                    h: row_h.max(min_h),
                    min_w: Some(min_w),
                    min_h: Some(min_h),
                    max_w: None,
                    max_h: None,
                };
                x += target_w;
            }
            y += row_h;
        }
        return;
    }

    // Incremental / mixed mode: preserve valid non-overlapping explicit positions,
    // and auto-pack omitted / out-of-bounds / colliding components cleanly below or in gaps.
    let mut packer = GridPacker::new(existing, cols);
    let append_start_y = packer.next_free_y();

    for (comp, has_explicit) in new_items.iter_mut() {
        let (dw, dh, min_w, min_h) = widget_grid_defaults(&comp.component_type);
        if *has_explicit {
            let w = comp.position.w.clamp(min_w.min(cols), cols);
            let h = comp.position.h.max(min_h);
            comp.position.w = w;
            comp.position.h = h;
            if comp.position.min_w.is_none() {
                comp.position.min_w = Some(min_w);
            }
            if comp.position.min_h.is_none() {
                comp.position.min_h = Some(min_h);
            }
            if comp.position.x.saturating_add(w) <= cols
                && packer.fits(comp.position.x, comp.position.y, w, h)
            {
                packer.mark(comp.position.x, comp.position.y, w, h);
                continue;
            }
            // Collides or overflows right edge -> relocate cleanly without overlap.
            let (nx, ny) = packer.find_slot(w, h, comp.position.y);
            comp.position.x = nx;
            comp.position.y = ny;
            packer.mark(nx, ny, w, h);
        } else {
            let w = dw.min(cols);
            let h = dh;
            let (nx, ny) = packer.find_slot(w, h, append_start_y);
            comp.position = neomind_storage::dashboards::ComponentPosition {
                x: nx,
                y: ny,
                w,
                h,
                min_w: Some(min_w),
                min_h: Some(min_h),
                max_w: None,
                max_h: None,
            };
            packer.mark(nx, ny, w, h);
        }
    }
}

/// Convert API component to stored component.
/// Preserves client-provided ID when available, otherwise caller must assign one.
/// Also hoists nested `config.dataSource` and normalizes common LLM field aliases.
fn api_to_stored_component(component: &CreateDashboardComponent) -> (StoredComponent, bool) {
    let has_explicit = component.position.is_some();
    let pos = component
        .position
        .clone()
        .unwrap_or_else(default_component_position);
    let mut config = component.config.clone();
    let mut data_source = component.data_source.clone();

    if data_source.is_none()
        && let Some(cfg_obj) = config.as_mut().and_then(|c| c.as_object_mut())
    {
        data_source = cfg_obj
            .remove("dataSource")
            .or_else(|| cfg_obj.remove("data_source"))
            .filter(|v| !v.is_null());
    }
    if let Some(ref mut ds) = data_source {
        normalize_data_source_value(ds, &component.component_type);
    }

    (
        StoredComponent {
            id: component.id.clone().unwrap_or_default(),
            component_type: component.component_type.clone(),
            position: neomind_storage::dashboards::ComponentPosition {
                x: pos.x,
                y: pos.y,
                w: pos.w,
                h: pos.h,
                min_w: pos.min_w,
                min_h: pos.min_h,
                max_w: pos.max_w,
                max_h: pos.max_h,
            },
            title: component.title.clone(),
            data_source,
            display: component.display.clone(),
            config,
            actions: component.actions.clone(),
        },
        has_explicit,
    )
}

/// Convert stored component to API component
fn convert_component(component: &StoredComponent) -> DashboardComponent {
    DashboardComponent {
        id: component.id.clone(),
        component_type: component.component_type.clone(),
        position: ComponentPosition {
            x: component.position.x,
            y: component.position.y,
            w: component.position.w,
            h: component.position.h,
            min_w: component.position.min_w,
            min_h: component.position.min_h,
            max_w: component.position.max_w,
            max_h: component.position.max_h,
        },
        title: component.title.clone(),
        data_source: component.data_source.clone(),
        display: component.display.clone(),
        config: component.config.clone(),
        actions: component.actions.clone(),
    }
}

/// Convert stored template to API template
fn stored_template_to_api(template: &StoredTemplate) -> DashboardTemplate {
    DashboardTemplate {
        id: template.id.clone(),
        name: template.name.clone(),
        description: template.description.clone(),
        category: template.category.clone(),
        icon: template.icon.clone(),
        layout: convert_layout(&template.layout),
        components: template.components.clone(),
        required_resources: template
            .required_resources
            .as_ref()
            .map(|r| RequiredResources {
                devices: r.devices,
                agents: r.agents,
                rules: r.rules,
            }),
    }
}

// ============================================================================
// Handlers
// ============================================================================

/// List all dashboards
///
/// Performance optimization: Supports pagination via limit/offset query parameters.
/// Example: GET /api/dashboards?limit=10&offset=20
#[utoipa::path(
    get,
    path = "/api/dashboards",
    tag = "dashboards",
    params(
        ("limit" = Option<usize>, Query, description = "Max items"),
        ("offset" = Option<usize>, Query, description = "Skip items"),
    ),
    responses(
        (status = 200, description = "Dashboards in display order"),
    )
)]
pub async fn list_dashboards_handler(
    State(state): State<ServerState>,
    Query(params): Query<PaginationParams>,
) -> HandlerResult<DashboardsResponse> {
    // Enforce reasonable limits to prevent performance issues
    let limit = params.limit.unwrap_or(100).min(1000); // Default 100, max 1000
    let offset = params.offset.unwrap_or(0);

    // Get total count for pagination metadata (only when paginating)
    let total = if limit < usize::MAX || offset > 0 {
        state.dashboard_store.count().ok()
    } else {
        None
    };

    let dashboards = state
        .dashboard_store
        .list_paginated(Some(limit), Some(offset))
        .map_err(|e| ErrorResponse::internal(format!("Failed to list dashboards: {}", e)))?;

    // Sort by `sort_order` so the sidebar reflects manual reordering. Legacy
    // rows without `sort_order` fall to the bottom (i32::MAX); stable sort
    // keeps their relative order intact.
    let mut dashboards = dashboards;
    dashboards.sort_by_key(|d| d.sort_order.unwrap_or(i32::MAX));

    let api_dashboards: Vec<Dashboard> = dashboards.iter().map(stored_to_api).collect();
    let count = api_dashboards.len();

    ok(DashboardsResponse {
        dashboards: api_dashboards,
        count,
        total,
        limit: if total.is_some() { Some(limit) } else { None },
        offset: if total.is_some() { Some(offset) } else { None },
    })
}

fn resolve_builtin_template(id: &str) -> Option<&'static StoredTemplate> {
    let target = if id == "overview" {
        "system-health"
    } else {
        id
    };
    default_templates().iter().find(|t| t.id == target)
}

fn template_components_to_create(
    template: &StoredTemplate,
) -> Result<Vec<CreateDashboardComponent>, ErrorResponse> {
    template
        .components
        .iter()
        .cloned()
        .map(|val| {
            serde_json::from_value::<CreateDashboardComponent>(val).map_err(|e| {
                ErrorResponse::internal(format!("Invalid built-in template component: {}", e))
            })
        })
        .collect()
}

/// Get a dashboard by ID
#[utoipa::path(
    get,
    path = "/api/dashboards/{id}",
    tag = "dashboards",
    params(
        ("id" = String, Path, description = "Dashboard id"),
    ),
    responses(
        (status = 200, description = "One dashboard with components"),
        (status = 404, description = "Not found"),
    )
)]
pub async fn get_dashboard_handler(
    State(state): State<ServerState>,
    Path(id): Path<String>,
) -> HandlerResult<Dashboard> {
    let dashboard = resolve_dashboard(&state, &id)?;

    ok(stored_to_api(&dashboard))
}

/// Normalize a dashboard name for duplicate-creation detection (case-insensitive,
/// treating runs of whitespace / `-` / `_` equivalently so e.g.
/// `"Greenhouse-Canopy-Board"` collides with `"Greenhouse Canopy Board"`).
fn normalize_dashboard_name(name: &str) -> String {
    let mut out = String::with_capacity(name.len());
    let mut last_space = true;
    for ch in name.chars() {
        if ch.is_whitespace() || ch == '-' || ch == '_' {
            if !last_space {
                out.push(' ');
                last_space = true;
            }
        } else {
            for lc in ch.to_lowercase() {
                out.push(lc);
            }
            last_space = false;
        }
    }
    if last_space && out.ends_with(' ') {
        out.pop();
    }
    out
}

/// Create a new dashboard
#[utoipa::path(
    post,
    path = "/api/dashboards",
    tag = "dashboards",
    request_body = CreateDashboardRequest,
    responses(
        (status = 200, description = "Dashboard created"),
    )
)]
pub async fn create_dashboard_handler(
    State(state): State<ServerState>,
    Json(req): Json<CreateDashboardRequest>,
) -> HandlerResult<Dashboard> {
    let norm_name = normalize_dashboard_name(&req.name);
    if !req.allow_duplicate && !norm_name.is_empty() {
        let existing_all = state
            .dashboard_store
            .list_all()
            .map_err(|e| ErrorResponse::internal(format!("Failed to list dashboards: {}", e)))?;
        if let Some(dup) = existing_all
            .iter()
            .find(|d| normalize_dashboard_name(&d.name) == norm_name)
        {
            return Err(ErrorResponse::conflict(format!(
                "Dashboard '{}' already exists (id: {}). Use `neomind dashboard add-components {}` or `neomind dashboard update-component {} --component-id <CID>` to modify it instead of creating a duplicate (pass allow_duplicate=true only if a separate copy is truly intended).",
                dup.name, dup.id, dup.id, dup.id
            )));
        }
    }

    let id = format!("dashboard_{}", uuid::Uuid::new_v4());
    let now = chrono::Utc::now().timestamp();

    let next_order = state
        .dashboard_store
        .max_sort_order()
        .map_err(|e| ErrorResponse::internal(format!("Failed to compute sort order: {}", e)))?
        + 1;

    let mut description = req.description;
    let parsed_components: Vec<CreateDashboardComponent> = if let Some(template_id) =
        req.template.as_deref()
    {
        if !req.components.is_empty() {
            return Err(ErrorResponse::bad_request(
                "Cannot specify both 'template' and non-empty 'components'; create from a template first and then call add-components, or omit 'template' when passing custom components.",
            ));
        }
        let template = resolve_builtin_template(template_id).ok_or_else(|| {
            ErrorResponse::bad_request(format!("Unknown dashboard template '{}'", template_id))
        })?;
        if description.is_none() {
            description = Some(template.description.clone());
        }
        template_components_to_create(template)?
    } else {
        req.components
            .iter()
            .enumerate()
            .map(|(i, c)| {
                if c.is_string() {
                    return Err(format!(
                        "component[{i}] must be a component JSON object, not a string"
                    ));
                }
                reject_ephemeral_static_fields(c, i)?;
                let mut value = c.clone();
                normalize_component_json(&mut value);
                reject_unknown_component_fields(&value, i)?;
                serde_json::from_value::<CreateDashboardComponent>(value)
                    .map_err(|e| format!("component[{i}]: {e}"))
            })
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| {
                ErrorResponse::bad_request(format!("Invalid component data: {e}")).with_hint(
                    format!(
                        "Each component needs: id (optional), type ({}), title (string), \
                         position (optional — auto-placed cleanly on the 12-col grid).\n\
                         Bind live values with `data_source` — do NOT use ephemeral `source`/`data`/`label` keys.\n\
                         Example: {{\"id\":\"temp\",\"type\":\"value-card\",\"title\":\"Temp\",\
                         \"data_source\":{{\"type\":\"telemetry\",\"deviceId\":\"<device-id>\",\"metricId\":\"<metric>\"}}}}",
                        known_widget_types_hint(&state)
                    ),
                )
            })?
    };

    let stored_layout = api_to_stored_layout(&req.layout);
    let mut staged: Vec<(StoredComponent, bool)> = parsed_components
        .iter()
        .enumerate()
        .map(|(i, c)| {
            let (mut comp, has_explicit) = api_to_stored_component(c);
            if comp.id.is_empty() {
                comp.id = format!("component_{}", i);
            }
            (comp, has_explicit)
        })
        .collect();
    auto_layout_components(&[], &mut staged, stored_layout.columns);
    let components: Vec<StoredComponent> = staged.into_iter().map(|(c, _)| c).collect();

    let stored_dashboard = StoredDashboard {
        id: id.clone(),
        name: req.name.clone(),
        description,
        layout: stored_layout,
        components,
        created_at: now,
        updated_at: now,
        is_default: None,
        sort_order: Some(next_order),
        settings: req.settings.map(Into::into),
    };

    state
        .dashboard_store
        .save(&stored_dashboard)
        .map_err(|e| ErrorResponse::internal(format!("Failed to save dashboard: {}", e)))?;

    emit_dashboard_event(&state, &stored_dashboard.id, "create");

    ok(stored_to_api(&stored_dashboard))
}

/// Update a dashboard
#[utoipa::path(
    put,
    path = "/api/dashboards/{id}",
    tag = "dashboards",
    params(
        ("id" = String, Path, description = "Dashboard id"),
    ),
    request_body = UpdateDashboardRequest,
    responses(
        (status = 200, description = "Dashboard updated"),
        (status = 404, description = "Not found"),
    )
)]
pub async fn update_dashboard_handler(
    State(state): State<ServerState>,
    Path(id): Path<String>,
    Json(req): Json<UpdateDashboardRequest>,
) -> HandlerResult<Dashboard> {
    let resolved = resolve_dashboard(&state, &id)?;
    let dash_id = resolved.id.clone();

    // Parse optional full-replace components outside the write txn.
    let parsed_components: Option<Vec<StoredComponent>> = if let Some(components) = req.components {
        let parsed: Result<Vec<StoredComponent>, String> = components
            .iter()
            .enumerate()
            .map(|(i, c)| {
                reject_ephemeral_static_fields(c, i)?;
                let mut value = c.clone();
                normalize_component_json(&mut value);
                reject_unknown_component_fields(&value, i)?;
                serde_json::from_value::<StoredComponent>(value)
                    .map_err(|e| format!("component[{}]: {}", i, e))
            })
            .collect();
        match parsed {
            Ok(parsed_components) => {
                let known = collect_known_widget_types(&state);
                for c in &parsed_components {
                    if !known.contains(&c.component_type) {
                        tracing::warn!(
                            dashboard_id = %dash_id,
                            component_type = %c.component_type,
                            "update-dashboard: persisting a component with an unknown type (orphaned/legacy)"
                        );
                    }
                }
                Some(parsed_components)
            }
            Err(e) => {
                return Err(
                    ErrorResponse::bad_request(format!("Invalid component data: {}", e)).with_hint(
                        "Each component needs: id, type, title, position {x,y,w,h}.\n\
                             Use 'neomind dashboard add-components' instead of full replacement.\n\
                             Do not use ephemeral `data`/`label` — bind with `data_source`.",
                    ),
                );
            }
        }
    } else {
        None
    };

    let dashboard = state
        .dashboard_store
        .mutate_dashboard(&dash_id, |dashboard| {
            if let Some(name) = req.name {
                dashboard.name = name;
            }
            if let Some(description) = req.description {
                dashboard.description = Some(description);
            }
            if let Some(layout) = req.layout {
                dashboard.layout = api_to_stored_layout(&layout);
            }
            if let Some(parsed_components) = parsed_components {
                dashboard.components = parsed_components;
            }
            if let Some(settings) = req.settings {
                dashboard.settings = Some(settings.into());
            }
            dashboard.updated_at = chrono::Utc::now().timestamp();
            Ok(dashboard.clone())
        })
        .map_err(|e| match e {
            neomind_storage::Error::NotFound(msg) => ErrorResponse::not_found(msg),
            other => ErrorResponse::internal(format!("Failed to save dashboard: {}", other)),
        })?;

    emit_dashboard_event(&state, &dash_id, "update");

    ok(stored_to_api(&dashboard))
}

/// Add components to a dashboard (append mode)
#[utoipa::path(
    post,
    path = "/api/dashboards/{id}/components",
    tag = "dashboards",
    params(
        ("id" = String, Path, description = "Dashboard id"),
    ),
    request_body = AddComponentsRequest,
    responses(
        (status = 200, description = "Components appended"),
        (status = 404, description = "Not found"),
    )
)]
pub async fn add_components_handler(
    State(state): State<ServerState>,
    Path(id): Path<String>,
    Json(req): Json<AddComponentsRequest>,
) -> HandlerResult<Dashboard> {
    // Resolve name→id before the write txn (id-or-name contract).
    let resolved = resolve_dashboard(&state, &id)?;
    let dash_id = resolved.id.clone();

    // Parse and validate new components (fail closed before mutating).
    let new_components_staged: Vec<(StoredComponent, bool)> = req
        .components
        .iter()
        .enumerate()
        .map(|(i, c)| {
            // The exact live misuse: a widget NAME/ID passed as a bare
            // string (["drawing-chart"]). serde's generic "invalid type:
            // string" left the model concluding its WIDGET TYPE was wrong
            // and rebuilding widget files for 10 minutes instead of fixing
            // the command. Name the actual mistake AND the install
            // prerequisite here.
            if let Some(name) = c.as_str() {
                return Err(format!(
                    "component[{i}] is the plain string \"{name}\" — --components takes an ARRAY OF COMPONENT OBJECTS, \
                     not widget names or ids. If \"{name}\" is a custom widget that exists only as files under \
                     frontend-components/, register it FIRST with `neomind widget install <dir>` (add-components \
                     rejects unregistered types), then add an object like: \
                     [{{\"id\":\"my-card\",\"type\":\"{name}\",\"position\":{{\"x\":0,\"y\":0,\"w\":4,\"h\":3}}}}]"
                ));
            }
            reject_ephemeral_static_fields(c, i)?;
            let mut value = c.clone();
            normalize_component_json(&mut value);
            reject_unknown_component_fields(&value, i)?;
            let mut has_explicit_position = false;
            if let Some(obj) = value.as_object_mut() {
                // Auto-generate an id if omitted so small models don't fail on missing `id`.
                let missing_id = obj
                    .get("id")
                    .and_then(|v| v.as_str())
                    .map(|s| s.trim().is_empty())
                    .unwrap_or(true);
                if missing_id {
                    let prefix = obj
                        .get("type")
                        .and_then(|v| v.as_str())
                        .unwrap_or("widget");
                    let short: String = uuid::Uuid::new_v4().to_string().chars().take(6).collect();
                    obj.insert("id".to_string(), serde_json::json!(format!("{prefix}-{short}")));
                }
                if let Some(pos) = obj.get("position").and_then(|p| p.as_object()) {
                    has_explicit_position = pos.contains_key("x") && pos.contains_key("y");
                }
                if !obj.contains_key("position") {
                    obj.insert(
                        "position".to_string(),
                        serde_json::json!({"x": 0, "y": 0, "w": 6, "h": 4}),
                    );
                }
            }
            let comp = serde_json::from_value::<StoredComponent>(value)
                .map_err(|e| format!("component[{}]: {}", i, e))?;
            Ok((comp, has_explicit_position))
        })
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| {
            ErrorResponse::bad_request(format!("Invalid component data: {}", e)).with_hint(
                format!(
                    "Each component needs: id (optional), type ({}), title (string), \
                     position (optional — auto-placed cleanly on the 12-col grid).\n\
                     Bind live values with data_source — do NOT use ephemeral `data`/`label` keys.\n\
                     Example: {{\"id\":\"temp\",\"type\":\"value-card\",\"title\":\"Temp\",\
                     \"data_source\":{{\"type\":\"device\",\"sourceId\":\"<device-id>\",\"property\":\"<metric>\"}}}}",
                    known_widget_types_hint(&state)
                )
            )
        })?;

    // Reject unknown component TYPES up front: a typo'd type ("value_card")
    // used to persist silently and render as an UnknownComponent placeholder
    // while the agent claimed success. Known = builtin ∪ community ∪
    // extension-bundled.
    let known = collect_known_widget_types(&state);
    if let Some((bad, _)) = new_components_staged
        .iter()
        .find(|(c, _)| !known.contains(&c.component_type))
    {
        return Err(ErrorResponse::bad_request(format!(
            "Unknown component type '{}' — run `neomind widget list` for valid types. \
             If this is a CUSTOM widget whose files you just wrote under frontend-components/, it is NOT registered yet: \
             run `neomind widget install <frontend-components/<id>>` first. After install, the component type IS the \
             widget's ID (e.g. `drawing-component`) — NOT the manifest's `category` field.",
            bad.component_type
        ))
        .with_hint(format!(
            "Valid types: {}",
            known_widget_types_hint(&state)
        )));
    }

    // Also reject duplicates WITHIN the same batch.
    {
        let mut seen = std::collections::HashSet::new();
        if let Some((dup, _)) = new_components_staged
            .iter()
            .find(|(c, _)| !seen.insert(&c.id))
        {
            return Err(ErrorResponse::bad_request(format!(
                "Duplicate component id '{}' within the same --components batch",
                dup.id
            )));
        }
    }

    // Append inside one write transaction so parallel Chat adds never
    // silently overwrite each other (lock-free RMW → lost-update).
    let dashboard = state
        .dashboard_store
        .mutate_dashboard(&dash_id, |dashboard| {
            if let Some((dup, _)) = new_components_staged.iter().find(|(c, _)| {
                dashboard
                    .components
                    .iter()
                    .any(|existing| existing.id == c.id)
            }) {
                return Err(neomind_storage::Error::Validation(format!(
                    "Component id '{}' already exists on dashboard '{}' — component ids must be unique. \
                     Use `dashboard get {}` to list existing ids, or `update-component` to modify one.",
                    dup.id, dash_id, dash_id
                )));
            }
            let mut staged = new_components_staged.clone();
            auto_layout_components(&dashboard.components, &mut staged, dashboard.layout.columns);
            dashboard
                .components
                .extend(staged.into_iter().map(|(c, _)| c));
            dashboard.updated_at = chrono::Utc::now().timestamp();
            Ok(dashboard.clone())
        })
        .map_err(|e| match e {
            neomind_storage::Error::NotFound(msg) => ErrorResponse::not_found(msg),
            neomind_storage::Error::Validation(msg) => ErrorResponse::bad_request(msg),
            other => ErrorResponse::internal(format!("Failed to save dashboard: {}", other)),
        })?;

    emit_dashboard_event(&state, &dash_id, "add_components");

    ok(stored_to_api(&dashboard))
}

/// Remove components from a dashboard by ID
#[utoipa::path(
    delete,
    path = "/api/dashboards/{id}/components",
    tag = "dashboards",
    params(
        ("id" = String, Path, description = "Dashboard id"),
    ),
    request_body = RemoveComponentsRequest,
    responses(
        (status = 200, description = "Components removed"),
        (status = 404, description = "Not found"),
    )
)]
pub async fn remove_components_handler(
    State(state): State<ServerState>,
    Path(id): Path<String>,
    Json(req): Json<RemoveComponentsRequest>,
) -> HandlerResult<serde_json::Value> {
    let resolved = resolve_dashboard(&state, &id)?;
    let dash_id = resolved.id.clone();
    let ids = req.ids.clone();

    let (removed, remaining) = state
        .dashboard_store
        .mutate_dashboard(&dash_id, |dashboard| {
            let before = dashboard.components.len();
            dashboard.components.retain(|c| !ids.contains(&c.id));
            let removed = before - dashboard.components.len();
            dashboard.updated_at = chrono::Utc::now().timestamp();
            Ok((removed, dashboard.components.len()))
        })
        .map_err(|e| match e {
            neomind_storage::Error::NotFound(msg) => ErrorResponse::not_found(msg),
            other => ErrorResponse::internal(format!("Failed to save dashboard: {}", other)),
        })?;

    emit_dashboard_event(&state, &dash_id, "remove_components");

    ok(serde_json::json!({
        "ok": true,
        "removed": removed,
        "remaining": remaining,
    }))
}

/// Request to add components
#[derive(utoipa::ToSchema, Debug, Deserialize)]
pub struct AddComponentsRequest {
    pub components: Vec<serde_json::Value>,
}

/// Request to remove components by ID
#[derive(utoipa::ToSchema, Debug, Deserialize)]
pub struct RemoveComponentsRequest {
    pub ids: Vec<String>,
}

/// Request to patch a single component (deep merge)
#[derive(utoipa::ToSchema, Debug, Deserialize)]
pub struct UpdateComponentRequest {
    /// Partial component JSON, DEEP-MERGED into the stored component:
    /// objects merge recursively, everything else (scalars, arrays) replaces.
    /// `id` and `type` are immutable and ignored.
    pub set: Option<serde_json::Value>,
}

/// Recursive JSON merge: objects merge key-by-key, everything else replaces.
fn deep_merge_json(target: &mut serde_json::Value, patch: &serde_json::Value) {
    if let (serde_json::Value::Object(t), serde_json::Value::Object(p)) = (target, patch) {
        for (k, v) in p {
            match t.get_mut(k) {
                Some(serde_json::Value::Object(_)) if v.is_object() => {
                    if let Some(child) = t.get_mut(k) {
                        deep_merge_json(child, v);
                    }
                }
                _ => {
                    t.insert(k.clone(), v.clone());
                }
            }
        }
    }
}

/// Fold flat widget configuration keys (e.g. `warningThreshold`, `dangerThreshold`,
/// `unit`, `variant`) into `config` so flattened `update-component` patches persist
/// instead of being dropped at serde deserialization; explicit `config.<key>` wins.
fn fold_flat_component_config_keys(sanitized: &mut serde_json::Map<String, serde_json::Value>) {
    const TOP_LEVEL_KEYS: &[&str] = &[
        "position",
        "title",
        "data_source",
        "display",
        "config",
        "actions",
    ];
    let flat_keys: Vec<String> = sanitized
        .keys()
        .filter(|k| !TOP_LEVEL_KEYS.contains(&k.as_str()))
        .cloned()
        .collect();
    if flat_keys.is_empty() {
        return;
    }
    let mut cfg_obj = match sanitized.remove("config") {
        Some(serde_json::Value::Object(m)) => m,
        _ => serde_json::Map::new(),
    };
    for key in flat_keys {
        if let Some(val) = sanitized.remove(&key) {
            cfg_obj.entry(key).or_insert(val);
        }
    }
    if !cfg_obj.is_empty() {
        sanitized.insert("config".to_string(), serde_json::Value::Object(cfg_obj));
    }
}

/// Validate `config` / `display` keys and enum values in an `update-component` patch
/// against the built-in widget's `config_schema` (from `builtin_component_list()`).
/// Returns human-readable warnings for unknown keys or invalid enum strings so callers
/// (and AI agents) catch silent no-ops immediately instead of assuming a typo worked.
fn validate_builtin_component_patch(
    component_type: &str,
    patch: &serde_json::Map<String, serde_json::Value>,
) -> Vec<String> {
    let Some(manifest) = super::frontend_components::builtin_component_list()
        .into_iter()
        .find(|m| m.id == component_type)
    else {
        return Vec::new();
    };
    let Some(schema) = manifest.config_schema.as_ref() else {
        return Vec::new();
    };

    let mut allowed_props: std::collections::BTreeMap<String, &serde_json::Value> =
        std::collections::BTreeMap::new();
    for section in ["config", "display"] {
        if let Some(props) = schema
            .get(section)
            .and_then(|s| s.get("properties"))
            .and_then(|p| p.as_object())
        {
            for (k, v) in props {
                allowed_props.entry(k.clone()).or_insert(v);
            }
        }
    }

    const PASSTHROUGH_KEYS: &[&str] = &[
        "title",
        "dataSource",
        "data_source",
        "sourceId",
        "metricId",
        "property",
        "systemMetric",
        "extensionId",
        "extensionMetric",
        "dataMapping",
        "deviceBinding",
    ];
    let valid_keys_csv = allowed_props
        .keys()
        .map(String::as_str)
        .collect::<Vec<_>>()
        .join(", ");

    let mut warnings = Vec::new();
    for container in ["config", "display"] {
        let Some(obj) = patch.get(container).and_then(|v| v.as_object()) else {
            continue;
        };
        for (k, v) in obj {
            if PASSTHROUGH_KEYS.contains(&k.as_str()) {
                continue;
            }
            if let Some(prop_schema) = allowed_props.get(k) {
                if let Some(enum_vals) = prop_schema.get("enum").and_then(|e| e.as_array())
                    && let Some(s) = v.as_str()
                {
                    let matches = enum_vals.iter().any(|ev| ev.as_str() == Some(s));
                    if !matches {
                        let allowed_csv = enum_vals
                            .iter()
                            .filter_map(|ev| ev.as_str())
                            .collect::<Vec<_>>()
                            .join(", ");
                        warnings.push(format!(
                            "Invalid value {:?} for '{}' {}.{}; allowed values: [{}]",
                            v, component_type, container, k, allowed_csv
                        ));
                    }
                }
            } else {
                let is_color_attempt = (k == "fill" && v.get("color").is_some())
                    || matches!(
                        k.as_str(),
                        "lineColor"
                            | "seriesColor"
                            | "strokeColor"
                            | "chartColor"
                            | "barColor"
                            | "line_color"
                            | "fillColor"
                            | "fill_color"
                    );
                let color_hint = if is_color_attempt {
                    if allowed_props.contains_key("color") {
                        " Use 'config.color' (e.g. \"#22c55e\")."
                    } else if allowed_props.contains_key("colors") {
                        " Use 'config.colors' (array of hex/CSS colors)."
                    } else if allowed_props.contains_key("valueColor") {
                        " Use 'config.valueColor' or 'config.iconColor'."
                    } else if component_type == "led-indicator" {
                        " Set color per rule inside 'config.rules[].color'."
                    } else {
                        ""
                    }
                } else {
                    ""
                };
                if valid_keys_csv.is_empty() {
                    warnings.push(format!(
                        "Unknown key '{}.{}' for '{}' (no configurable properties).{}",
                        container, k, component_type, color_hint
                    ));
                } else {
                    warnings.push(format!(
                        "Unknown key '{}.{}' for '{}'.{} Valid keys: [{}]",
                        container, k, component_type, color_hint, valid_keys_csv
                    ));
                }
            }
        }
    }
    warnings
}

/// Patch ONE component of a dashboard (deep merge) — the cheap way to tweak a
/// single field (e.g. a data_source timeWindow) without round-tripping the
/// whole component array through `dashboard update --components`.
#[utoipa::path(
    patch,
    path = "/api/dashboards/{id}/components/{component_id}",
    tag = "dashboards",
    params(
        ("id" = String, Path, description = "Dashboard id"),
        ("component_id" = String, Path, description = "Component id"),
    ),
    request_body = UpdateComponentRequest,
    responses(
        (status = 200, description = "Component updated"),
        (status = 404, description = "Not found"),
    )
)]
pub async fn update_component_handler(
    State(state): State<ServerState>,
    Path((id, component_id)): Path<(String, String)>,
    Json(req): Json<UpdateComponentRequest>,
) -> HandlerResult<serde_json::Value> {
    let set = req.set.unwrap_or(serde_json::Value::Null);
    if !set.is_object() {
        return Err(ErrorResponse::bad_request(
            "`set` must be a JSON object of partial component fields",
        ));
    }
    if let Err(msg) = reject_ephemeral_static_fields(&set, 0) {
        return Err(ErrorResponse::bad_request(msg).with_hint(
            "Patch with `data_source` / `display` / `title` / `config` — not ephemeral `data`/`label`.",
        ));
    }

    let resolved = resolve_dashboard(&state, &id)?;
    let dash_id = resolved.id.clone();
    let component_id_owned = component_id.clone();

    let (patched_id, ignored_keys, warnings, component_json) = state
        .dashboard_store
        .mutate_dashboard(&dash_id, |dashboard| {
            let component = dashboard
                .components
                .iter_mut()
                .find(|c| c.id == component_id_owned)
                .ok_or_else(|| {
                    neomind_storage::Error::NotFound(format!(
                        "Component '{}' not found on dashboard '{}' (use `dashboard get {}` to list component ids)",
                        component_id_owned, dash_id, dash_id
                    ))
                })?;

            let mut value = serde_json::to_value(&*component).map_err(|e| {
                neomind_storage::Error::Serialization(format!(
                    "Failed to serialize component: {e}"
                ))
            })?;
            let mut ignored_keys: Vec<String> = Vec::new();
            let mut warnings: Vec<String> = Vec::new();
            if let serde_json::Value::Object(patch) = &set {
                let mut sanitized = patch.clone();
                for key in ["id", "type", "component_type"] {
                    if sanitized.remove(key).is_some() {
                        ignored_keys.push(key.to_string());
                    }
                }
                // Normalize camelCase `dataSource` and inner field aliases on component patches,
                // dropping redundant alias keys even when canonical `data_source` is already set.
                let alias_ds = sanitized
                    .remove("dataSource")
                    .or_else(|| sanitized.remove("datasource"));
                if !sanitized.contains_key("data_source")
                    && let Some(ds) = alias_ds {
                        sanitized.insert("data_source".to_string(), ds);
                    }
                if let Some(ds) = sanitized.get_mut("data_source") {
                    normalize_data_source_value(ds, &component.component_type);
                }
                fold_flat_component_config_keys(&mut sanitized);
                warnings = validate_builtin_component_patch(&component.component_type, &sanitized);
                // Clear shadowed legacy `display.<key>` entries when `config.<key>` is patched
                // (unless the patch also explicitly targets `display.<key>`).
                if let Some(cfg_patch) = sanitized.get("config").and_then(|v| v.as_object())
                    && let Some(existing_display) =
                        value.get_mut("display").and_then(|v| v.as_object_mut())
                {
                    let explicit_display = sanitized.get("display").and_then(|v| v.as_object());
                    for key in cfg_patch.keys() {
                        let explicitly_patched_in_display =
                            explicit_display.is_some_and(|d| d.contains_key(key));
                        if !explicitly_patched_in_display {
                            existing_display.remove(key);
                        }
                    }
                }
                deep_merge_json(&mut value, &serde_json::Value::Object(sanitized));
            }
            let patched: StoredComponent = serde_json::from_value(value).map_err(|e| {
                neomind_storage::Error::Validation(format!("Patched component is invalid: {e}"))
            })?;
            let patched_id = patched.id.clone();
            *component = patched;
            dashboard.updated_at = chrono::Utc::now().timestamp();
            let component_json = serde_json::to_value(
                dashboard
                    .components
                    .iter()
                    .find(|c| c.id == patched_id),
            )
            .unwrap_or(serde_json::Value::Null);
            Ok((patched_id, ignored_keys, warnings, component_json))
        })
        .map_err(|e| match e {
            neomind_storage::Error::NotFound(msg) => ErrorResponse::not_found(msg),
            neomind_storage::Error::Validation(msg) => ErrorResponse::bad_request(msg),
            other => ErrorResponse::internal(format!("Failed to save dashboard: {}", other)),
        })?;

    emit_dashboard_event(&state, &dash_id, "update_component");

    ok(serde_json::json!({
        "ok": true,
        "dashboard_id": dash_id,
        "component_id": patched_id,
        // Non-empty when the patch tried to change identity fields: they
        // were IGNORED (id/type are immutable). To REPLACE a component use
        // remove-components + add-components with a NEW type.
        "ignored_keys": ignored_keys,
        "warnings": warnings,
        "component": component_json,
    }))
}

/// Delete a dashboard
#[utoipa::path(
    delete,
    path = "/api/dashboards/{id}",
    tag = "dashboards",
    params(
        ("id" = String, Path, description = "Dashboard id"),
    ),
    responses(
        (status = 200, description = "Dashboard deleted"),
        (status = 404, description = "Not found"),
    )
)]
pub async fn delete_dashboard_handler(
    State(state): State<ServerState>,
    Path(id): Path<String>,
) -> HandlerResult<serde_json::Value> {
    // Resolve by id OR name — every :id handler must accept names, or a
    // get-by-name that succeeds followed by delete-by-name that 404s traps
    // LLM callers into hallucinated success (the resolve_dashboard contract).
    let resolved = resolve_dashboard(&state, &id)?;
    let id = resolved.id;

    state
        .dashboard_store
        .delete(&id)
        .map_err(|e| ErrorResponse::internal(format!("Failed to delete dashboard: {}", e)))?;

    emit_dashboard_event(&state, &id, "delete");

    ok(serde_json::json!({
        "ok": true,
        "id": id,
    }))
}

/// Set default dashboard
#[utoipa::path(
    post,
    path = "/api/dashboards/{id}/default",
    tag = "dashboards",
    params(
        ("id" = String, Path, description = "Dashboard id"),
    ),
    responses(
        (status = 200, description = "Dashboard set as default"),
        (status = 404, description = "Not found"),
    )
)]
pub async fn set_default_dashboard_handler(
    State(state): State<ServerState>,
    Path(id): Path<String>,
) -> HandlerResult<serde_json::Value> {
    // Same id-or-name contract as every other :id handler.
    let resolved = resolve_dashboard(&state, &id)?;
    let id = resolved.id;

    state
        .dashboard_store
        .set_default(&id)
        .map_err(|e| ErrorResponse::internal(format!("Failed to set default dashboard: {}", e)))?;

    ok(serde_json::json!({
        "id": id,
        "is_default": true,
    }))
}

/// Request body for `PUT /api/dashboards/reorder`.
/// `dashboard_ids` is the desired full ordering (index 0 = top).
#[derive(utoipa::ToSchema, Debug, Deserialize)]
pub struct ReorderDashboardsRequest {
    pub dashboard_ids: Vec<String>,
}

/// Response body for the reorder endpoint.
#[derive(Debug, Serialize)]
pub struct ReorderDashboardsResponse {
    pub ok: bool,
    pub count: usize,
}

/// Batch-update `sort_order` for a list of dashboards (PUT /api/dashboards/reorder)
///
/// Frontend sends the complete desired order as a list of dashboard IDs. We
/// assign each its index as the new `sort_order` and persist them in a single
/// transaction. Emits a single `DashboardUpdated` event with action `"reorder"`
/// so other clients refetch.
#[utoipa::path(
    put,
    path = "/api/dashboards/reorder",
    tag = "dashboards",
    request_body = ReorderDashboardsRequest,
    responses(
        (status = 200, description = "Display order saved"),
    )
)]
pub async fn reorder_dashboards_handler(
    State(state): State<ServerState>,
    Json(req): Json<ReorderDashboardsRequest>,
) -> HandlerResult<ReorderDashboardsResponse> {
    if req.dashboard_ids.is_empty() {
        return Err(ErrorResponse::bad_request(
            "dashboard_ids must not be empty",
        ));
    }

    let items: Vec<(String, i32)> = req
        .dashboard_ids
        .iter()
        .enumerate()
        .map(|(i, id)| (id.clone(), i as i32))
        .collect();

    let count = items.len();
    state
        .dashboard_store
        .set_sort_orders(&items)
        .map_err(|e| match e {
            neomind_storage::Error::NotFound(msg) => {
                ErrorResponse::not_found(format!("Failed to reorder dashboards: {msg}"))
            }
            other => ErrorResponse::internal(format!("Failed to reorder dashboards: {other}")),
        })?;

    // Notify other clients. Use the first id as the event target — the SSE
    // consumer refetches the full list on receipt regardless of which id.
    if let Some(first_id) = req.dashboard_ids.first() {
        emit_dashboard_event(&state, first_id, "reorder");
    }

    ok(ReorderDashboardsResponse { ok: true, count })
}

/// List dashboard templates
#[utoipa::path(
    get,
    path = "/api/dashboards/templates",
    tag = "dashboards",
    responses(
        (status = 200, description = "Built-in dashboard templates"),
    )
)]
pub async fn list_templates_handler(
    State(_state): State<ServerState>,
) -> HandlerResult<Vec<DashboardTemplate>> {
    let templates = default_templates();
    ok(templates.iter().map(stored_template_to_api).collect())
}

/// Get a template by ID
#[utoipa::path(
    get,
    path = "/api/dashboards/templates/{id}",
    tag = "dashboards",
    params(
        ("id" = String, Path, description = "Template id"),
    ),
    responses(
        (status = 200, description = "One dashboard template"),
        (status = 404, description = "Not found"),
    )
)]
pub async fn get_template_handler(
    State(_state): State<ServerState>,
    Path(id): Path<String>,
) -> HandlerResult<DashboardTemplate> {
    let template = resolve_builtin_template(&id)
        .ok_or_else(|| ErrorResponse::not_found(format!("Template '{}' not found", id)))?;

    ok(stored_template_to_api(template))
}

// ============================================================================
// Share API Types
// ============================================================================

/// Share permissions
#[derive(utoipa::ToSchema, Debug, Clone, Serialize, Deserialize)]
pub struct SharePermissions {
    pub allow_interactive: bool,
}

/// Request to create a share link
#[derive(utoipa::ToSchema, Debug, Deserialize)]
pub struct CreateShareRequest {
    pub permissions: SharePermissions,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expires_in_hours: Option<i64>,
}

/// Share token response
#[derive(Debug, Serialize)]
pub struct ShareTokenResponse {
    pub token: String,
    pub dashboard_id: String,
    pub permissions: SharePermissions,
    pub created_at: i64,
    pub expires_at: Option<i64>,
    pub share_url: String,
    pub snapshot_url: String,
}

/// Shared dashboard response (public)
#[derive(Debug, Serialize)]
pub struct SharedDashboardResponse {
    pub dashboard: Dashboard,
    pub permissions: SharePermissions,
    pub expires_at: Option<i64>,
}

// ============================================================================
// Share Handlers
// ============================================================================

/// Create a share link for a dashboard
#[utoipa::path(
    post,
    path = "/api/dashboards/{id}/share",
    tag = "shares",
    params(
        ("id" = String, Path, description = "Dashboard id"),
    ),
    request_body = CreateShareRequest,
    responses(
        (status = 200, description = "Share link created"),
        (status = 404, description = "Not found"),
    )
)]
pub async fn create_share_handler(
    State(state): State<ServerState>,
    Path(id): Path<String>,
    Json(req): Json<CreateShareRequest>,
) -> HandlerResult<ShareTokenResponse> {
    // Same id-or-name contract as every other :id handler.
    let resolved = resolve_dashboard(&state, &id)?;
    let id = resolved.id;

    // Generate token: ds_ prefix + 22 random hex chars
    let random_bytes: [u8; 16] = rand::random();
    let token_str = format!("ds_{}", hex::encode(random_bytes));

    let now = chrono::Utc::now().timestamp();
    let expires_at = req.expires_in_hours.and_then(|h| {
        h.checked_mul(3600)
            .and_then(|seconds| now.checked_add(seconds))
    });

    let share = StoredShareToken {
        token: token_str.clone(),
        dashboard_id: id.clone(),
        permissions: StoredSharePermissions {
            allow_interactive: req.permissions.allow_interactive,
        },
        created_at: now,
        expires_at,
        created_by: None,
    };

    state
        .dashboard_store
        .save_share_token(&share)
        .map_err(|e| ErrorResponse::internal(format!("Failed to save share token: {}", e)))?;

    ok(ShareTokenResponse {
        token: token_str.clone(),
        dashboard_id: id.clone(),
        permissions: SharePermissions {
            allow_interactive: share.permissions.allow_interactive,
        },
        created_at: now,
        expires_at,
        share_url: format!("/share/{}", token_str),
        snapshot_url: format!("/api/share/{}/snapshot", token_str),
    })
}

/// List all share links for a dashboard
#[utoipa::path(
    get,
    path = "/api/dashboards/{id}/share",
    tag = "shares",
    params(
        ("id" = String, Path, description = "Dashboard id"),
    ),
    responses(
        (status = 200, description = "Active share links of a dashboard"),
        (status = 404, description = "Not found"),
    )
)]
pub async fn list_shares_handler(
    State(state): State<ServerState>,
    Path(id): Path<String>,
) -> HandlerResult<Vec<ShareTokenResponse>> {
    let resolved = resolve_dashboard(&state, &id)?;
    let tokens = state
        .dashboard_store
        .list_share_tokens(&resolved.id)
        .map_err(|e| ErrorResponse::internal(format!("Failed to list share tokens: {}", e)))?;

    let now = chrono::Utc::now().timestamp();
    let responses: Vec<ShareTokenResponse> = tokens
        .into_iter()
        .map(|t| ShareTokenResponse {
            share_url: format!("/share/{}", t.token),
            snapshot_url: format!("/api/share/{}/snapshot", t.token),
            token: t.token,
            dashboard_id: t.dashboard_id,
            permissions: SharePermissions {
                allow_interactive: t.permissions.allow_interactive,
            },
            created_at: t.created_at,
            expires_at: t.expires_at,
        })
        .filter(|r| r.expires_at.is_none_or(|exp| exp > now))
        .collect();

    ok(responses)
}

/// Revoke a share link
#[utoipa::path(
    delete,
    path = "/api/dashboards/{id}/share/{token}",
    tag = "shares",
    params(
        ("id" = String, Path, description = "Dashboard id"),
        ("token" = String, Path, description = "Share token"),
    ),
    responses(
        (status = 200, description = "Share link revoked"),
        (status = 404, description = "Not found"),
    )
)]
pub async fn revoke_share_handler(
    State(state): State<ServerState>,
    Path((id, token)): Path<(String, String)>,
) -> HandlerResult<serde_json::Value> {
    // Verify the token belongs to this dashboard
    let share = state
        .dashboard_store
        .load_share_token(&token)
        .map_err(|e| ErrorResponse::internal(format!("Failed to load share token: {}", e)))?
        .ok_or_else(|| ErrorResponse::not_found("Share link not found"))?;

    if share.dashboard_id != id {
        return Err(ErrorResponse::not_found("Share link not found"));
    }

    state
        .dashboard_store
        .delete_share_token(&token)
        .map_err(|e| ErrorResponse::internal(format!("Failed to delete share token: {}", e)))?;

    ok(serde_json::json!({
        "ok": true,
        "token": token,
    }))
}

/// Validate a share token: load it, check it exists
pub(crate) fn validate_share_token(
    state: &ServerState,
    token: &str,
) -> Result<StoredShareToken, ErrorResponse> {
    if token.starts_with("_snap_") {
        return crate::handlers::dashboard_snapshot::lookup_ephemeral_snapshot_token(token)
            .ok_or_else(|| ErrorResponse::not_found("Share link not found"));
    }
    state
        .dashboard_store
        .load_share_token(token)
        .map_err(|e| ErrorResponse::internal(format!("Failed to load share token: {}", e)))?
        .ok_or_else(|| ErrorResponse::not_found("Share link not found"))
}

/// Get shared dashboard data (public, no auth)
#[utoipa::path(
    get,
    path = "/api/share/{token}",
    tag = "shares",
    params(
        ("token" = String, Path, description = "Share token"),
    ),
    responses(
        (status = 200, description = "Shared dashboard snapshot (no auth; token grant)"),
        (status = 404, description = "Not found"),
    )
)]
pub async fn get_shared_dashboard_handler(
    State(state): State<ServerState>,
    Path(token): Path<String>,
) -> HandlerResult<SharedDashboardResponse> {
    let share = validate_share_token(&state, &token)?;

    let dashboard = state
        .dashboard_store
        .load(&share.dashboard_id)
        .map_err(|e| ErrorResponse::internal(format!("Failed to load dashboard: {}", e)))?
        .ok_or_else(|| ErrorResponse::not_found("Dashboard not found"))?;

    // Check expiration
    if let Some(exp) = share.expires_at
        && chrono::Utc::now().timestamp() > exp
    {
        return Err(ErrorResponse::new(
            "GONE",
            "This share link has expired",
            StatusCode::GONE,
        ));
    }

    ok(SharedDashboardResponse {
        dashboard: stored_to_api(&dashboard),
        permissions: SharePermissions {
            allow_interactive: share.permissions.allow_interactive,
        },
        expires_at: share.expires_at,
    })
}

/// Proxy data requests through share token (public, no auth)
///
/// Forwards requests via localhost loopback to the same Axum server.
/// This avoids manually matching every API path — any GET/POST that
/// the existing router handles will work. We only enforce:
/// - Token validation + expiration check
/// - Read-only mode blocks write methods
/// - Sensitive admin/config paths are blocked
pub async fn share_proxy_handler(
    State(state): State<ServerState>,
    Path((token, path)): Path<(String, String)>,
    req: Request<Body>,
) -> Response {
    let method = req.method().clone();
    let headers = req.headers().clone();
    let query = req.uri().query().unwrap_or("").to_string();
    let body = axum::body::to_bytes(req.into_body(), 10 * 1024 * 1024)
        .await
        .unwrap_or_default();

    // 1. Validate share token
    let share = match validate_share_token(&state, &token) {
        Ok(s) => s,
        Err(e) => return e.into_response(),
    };

    // 2. Check expiration
    if let Some(exp) = share.expires_at
        && chrono::Utc::now().timestamp() > exp
    {
        return ErrorResponse::new("GONE", "This share link has expired", StatusCode::GONE)
            .into_response();
    }

    let allow_interactive = share.permissions.allow_interactive;
    let path_str: &str = path.as_ref();

    // 3. Enforce an ALLOWLIST of paths reachable through the share proxy.
    //    Previously this was a blocklist, which silently allowed anonymous
    //    share-token holders to read any device / telemetry / agent /
    //    extension data — far beyond what the shared dashboard needs. The
    //    semantics of a share link are "read the data this dashboard needs",
    //    not "read the entire platform".
    // 3a. Reject unsafe paths (traversal, backslashes, query/fragment/percent
    //     injection, control chars, leading/empty slash confusion) and any path
    //     outside the strict segment-bounded allowlist or on denied sensitive
    //     extension subpaths (`config`, `logs`).
    if !is_share_proxy_path_allowed(path_str) {
        return ErrorResponse::new(
            "FORBIDDEN",
            "This path is not accessible via share proxy",
            StatusCode::FORBIDDEN,
        )
        .into_response();
    }

    // 4. Method gate. Interactive links get the same POST whitelist as
    //    read-only ones, PLUS device control commands — previously an
    //    interactive link skipped the gate entirely, letting an anonymous
    //    share-token holder run ANY write method on any allowlisted path
    //    (install extensions, delete agents, rewrite channels): "allow this
    //    viewer to press the dashboard's buttons" must not mean "full admin
    //    write inside the allowlist prefixes". PUT/DELETE stay blocked for
    //    both modes — interactive means actuating devices, never editing
    //    configuration.
    // 4a. Method gate.
    //     Read-only shares normally forbid POST extensions/:id/{command,invoke},
    //     EXCEPT when the extension explicitly declared the requested command as
    //     `CommandEffect::ReadOnly` (e.g. `vision-hub`'s `list_records`/`get_record`
    //     used by `VisionEvidenceCard` rich dashboard widgets).
    let is_ext_cmd_post = method == Method::POST
        && (path_matches_pattern(path_str, "extensions/:id/command")
            || path_matches_pattern(path_str, "extensions/:id/invoke"));
    let mut cached_ext_info: Option<neomind_core::extension::ExtensionRuntimeInfo> = None;
    if !is_allowed_share_method(path_str, &method, allow_interactive) {
        let mut allowed_readonly_ext_cmd = false;
        if is_ext_cmd_post
            && !allow_interactive
            && let Some(cmd_name) = extract_extension_command_name(&body)
        {
            let segs: Vec<&str> = path_str.split('/').filter(|s| !s.is_empty()).collect();
            let target_extension_id = segs[1];
            if let Some(info) = state.extensions.runtime.get_info(target_extension_id).await {
                allowed_readonly_ext_cmd = is_extension_command_read_only(&info, &cmd_name);
                cached_ext_info = Some(info);
            }
        }
        if !allowed_readonly_ext_cmd {
            let reason = if allow_interactive {
                "This action is not available through a shared link"
            } else {
                "This share link is read-only"
            };
            return ErrorResponse::new("FORBIDDEN", reason, StatusCode::FORBIDDEN).into_response();
        }
    }

    // 4b. Agent share-proxy scope isolation:
    //     - Block listing all agents (`agents`), tools/resource inventories, and private
    //       subpaths (`memory`, `conversation`, `available-resources`, `explain-last`).
    //     - Only permit reading/invoking an `:id` explicitly referenced by a component on
    //       the shared dashboard, and redact private prompts from `GET agents/:id`.
    //     - `agents/:id/messages` (GET/POST) is permitted only on interactive share links
    //       for bound agents so AgentMonitorWidget hint input works when interactive is enabled.
    let mut redact_shared_agent_detail = false;
    let mut redact_shared_agent_execution = false;
    let redact_shared_system_stats = path_str == "stats/system";
    if path_str == "agents" || path_str.starts_with("agents/") {
        let segs: Vec<&str> = path_str.split('/').filter(|s| !s.is_empty()).collect();
        let allowed_agent_subpath = match segs.as_slice() {
            ["agents", id]
                if !matches!(
                    *id,
                    "tools" | "schema" | "plan-preview" | "test-preview" | "presets"
                ) =>
            {
                redact_shared_agent_detail = method == Method::GET;
                Some(*id)
            }
            ["agents", id, "executions"] => Some(*id),
            ["agents", id, "executions", "details"]
            | ["agents", id, "executions", _]
            | ["agents", id, "latest-execution"]
            | ["agents", id, "invoke"] => {
                redact_shared_agent_execution = true;
                Some(*id)
            }
            ["agents", id, "messages"] if allow_interactive => Some(*id),
            _ => None,
        };
        let Some(target_agent_id) = allowed_agent_subpath else {
            return ErrorResponse::new(
                "FORBIDDEN",
                "This agent endpoint is not accessible via share proxy",
                StatusCode::FORBIDDEN,
            )
            .into_response();
        };
        let bound_to_dashboard = state
            .dashboard_store
            .load(&share.dashboard_id)
            .ok()
            .flatten()
            .and_then(|dash| serde_json::to_value(&dash.components).ok())
            .is_some_and(|comps| {
                let mut ids = std::collections::HashSet::new();
                collect_bound_agent_ids(&comps, &mut ids);
                ids.contains(target_agent_id)
            });
        if !bound_to_dashboard {
            return ErrorResponse::new(
                "FORBIDDEN",
                "Agent is not bound to this shared dashboard",
                StatusCode::FORBIDDEN,
            )
            .into_response();
        }
        // Operator notes are replayed into every later run of this agent; an anonymous
        // holder of an interactive link must not be able to flood them.
        if method == Method::POST
            && path_matches_pattern(path_str, "agents/:id/messages")
            && let Err(e) = share_message_limit_exceeded(&share.token)
        {
            if e.should_log() {
                tracing::warn!(
                    category = "rate_limit",
                    wait_seconds = e.wait_seconds,
                    "Share-link agent note rate limit exceeded"
                );
            }
            return e.into_response();
        }
    } else if method == Method::POST
        && path_matches_pattern(path_str, "devices/:id/command/:command")
    {
        let segs: Vec<&str> = path_str.split('/').filter(|s| !s.is_empty()).collect();
        let target_device_id = segs[1];
        let bound_to_dashboard = state
            .dashboard_store
            .load(&share.dashboard_id)
            .ok()
            .flatten()
            .and_then(|dash| serde_json::to_value(&dash.components).ok())
            .is_some_and(|comps| {
                let mut ids = std::collections::HashSet::new();
                collect_bound_device_ids(&comps, &mut ids);
                ids.contains(target_device_id)
            });
        if !bound_to_dashboard {
            return ErrorResponse::new(
                "FORBIDDEN",
                "Device is not bound to this shared dashboard",
                StatusCode::FORBIDDEN,
            )
            .into_response();
        }
    } else if is_ext_cmd_post {
        let segs: Vec<&str> = path_str.split('/').filter(|s| !s.is_empty()).collect();
        let target_extension_id = segs[1];
        let comps_opt = state
            .dashboard_store
            .load(&share.dashboard_id)
            .ok()
            .flatten()
            .and_then(|dash| serde_json::to_value(&dash.components).ok());
        let mut bound_to_dashboard = comps_opt.as_ref().is_some_and(|comps| {
            let mut ids = std::collections::HashSet::new();
            collect_bound_extension_ids(comps, &mut ids);
            ids.contains(target_extension_id)
        });
        // Extension-contributed native widgets (`hasDataSource: false`, e.g.
        // `VisionEvidenceCard`) only store their component `type` on the dashboard
        // JSON without an explicit `extensionId` field — resolve the widget manifest
        // for `target_extension_id` so dashboards displaying its widget count as bound.
        if !bound_to_dashboard && let Some(ref comps) = comps_opt {
            let runtime_info = match cached_ext_info {
                Some(info) => Some(info),
                None => state.extensions.runtime.get_info(target_extension_id).await,
            };
            let ext_dir = runtime_info
                .as_ref()
                .and_then(|info| info.path.as_ref())
                .and_then(|p| {
                    if p.is_file() {
                        p.parent().map(std::path::Path::to_path_buf)
                    } else {
                        Some(p.clone())
                    }
                })
                .or_else(|| {
                    state
                        .extensions
                        .store
                        .load(target_extension_id)
                        .ok()
                        .flatten()
                        .and_then(|rec| {
                            std::path::Path::new(&rec.file_path)
                                .parent()
                                .map(std::path::Path::to_path_buf)
                        })
                });
            if let Some(ext_components) =
                super::extensions::load_extension_components(target_extension_id, ext_dir.as_ref())
            {
                bound_to_dashboard = dashboard_uses_extension_component(comps, &ext_components);
            }
        }
        if !bound_to_dashboard {
            return ErrorResponse::new(
                "FORBIDDEN",
                "Extension is not bound to this shared dashboard",
                StatusCode::FORBIDDEN,
            )
            .into_response();
        }
    }

    // 5. Build and verify the parsed loopback URL before attaching internal auth.
    //    Verifies that URL parsing/normalization did NOT alter the path
    //    (e.g. via backslashes, dot-segments, percent-encoding, or query/fragment
    //    smuggling) and that the target stays pinned to 127.0.0.1:<port>/api/<path_str>.
    let target_url =
        match build_verified_share_proxy_url(crate::server::http_bind_port(), path_str, &query) {
            Ok(url) => url,
            Err(()) => {
                return ErrorResponse::new(
                    "FORBIDDEN",
                    "This path is not accessible via share proxy",
                    StatusCode::FORBIDDEN,
                )
                .into_response();
            }
        };

    // 6. Forward via reqwest (internal loopback, skips auth middleware).
    // One shared client — shared boards poll through here continuously and a
    // per-request Client pays pool/TLS setup every call.
    static PROXY_CLIENT: std::sync::OnceLock<reqwest::Client> = std::sync::OnceLock::new();
    let client = PROXY_CLIENT.get_or_init(reqwest::Client::new);
    let mut req_builder = match method {
        Method::GET => client.get(target_url),
        Method::POST => client.post(target_url),
        _ => {
            return ErrorResponse::new(
                "METHOD_NOT_ALLOWED",
                "Method not supported",
                StatusCode::METHOD_NOT_ALLOWED,
            )
            .into_response();
        }
    };

    // Forward content-type header
    if let Some(ct) = headers.get("content-type") {
        req_builder = req_builder.header("content-type", ct);
    }

    // Mark as internal proxy so auth middleware bypasses JWT check.
    // MUST include the per-process secret — the auth middleware rejects
    // bypass attempts that lack it (blocks spoofed external requests).
    req_builder = req_builder.header("x-internal-proxy", "share").header(
        "x-internal-proxy-secret",
        state.internal_proxy_secret.as_str(),
    );

    if !body.is_empty() {
        req_builder = req_builder.body(body.to_vec());
    }

    match req_builder.send().await {
        Ok(resp) => {
            let status = StatusCode::from_u16(resp.status().as_u16())
                .unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
            let ct = resp
                .headers()
                .get("content-type")
                .and_then(|v| v.to_str().ok())
                .unwrap_or("application/json")
                .to_string();
            let mut body_bytes = resp.bytes().await.unwrap_or_default();
            if (redact_shared_agent_detail
                || redact_shared_agent_execution
                || redact_shared_system_stats)
                && let Ok(mut json_val) = serde_json::from_slice::<serde_json::Value>(&body_bytes)
            {
                redact_share_proxy_payload(
                    &mut json_val,
                    redact_shared_agent_detail,
                    redact_shared_agent_execution,
                    redact_shared_system_stats,
                );
                if let Ok(redacted) = serde_json::to_vec(&json_val) {
                    body_bytes = redacted.into();
                }
            }

            Response::builder()
                .status(status)
                .header("content-type", ct)
                .body(Body::from(body_bytes))
                .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response())
        }
        Err(e) => ErrorResponse::internal(format!("Proxy request failed: {}", e)).into_response(),
    }
}

/// Paths reachable through the share proxy. This is an ALLOWLIST — anything
/// not explicitly listed is rejected by default.
///
/// A share link grants "read the data this dashboard needs" semantics. It
/// is NOT a general-purpose read-only account. Previously this used a
/// blocklist that silently allowed anonymous token holders to read every
/// device, telemetry series, agent execution, and extension output on the
/// platform.
///
/// Allowed categories:
/// - Telemetry queries (history + aggregates)
/// - Device list / detail / metrics (dashboard device widgets)
/// - Extension metric outputs (live data widgets)
/// - Agent execution history (status widgets)
/// - Data source values
/// - Messages (alerts shown on dashboard)
///
/// Structurally extract all agent IDs explicitly bound to dashboard components.
fn collect_bound_agent_ids(val: &serde_json::Value, out: &mut std::collections::HashSet<String>) {
    match val {
        serde_json::Value::Array(arr) => {
            for item in arr {
                collect_bound_agent_ids(item, out);
            }
        }
        serde_json::Value::Object(map) => {
            for key in ["agentId", "agent_id"] {
                if let Some(s) = map.get(key).and_then(|v| v.as_str()) {
                    let t = s.trim();
                    if !t.is_empty() {
                        out.insert(t.to_string());
                    }
                }
            }
            let is_ai_source = map
                .get("type")
                .or_else(|| map.get("source"))
                .or_else(|| map.get("sourceType"))
                .or_else(|| map.get("source_type"))
                .and_then(|v| v.as_str())
                .is_some_and(|t| matches!(t, "ai" | "agent" | "ai_metric" | "ai_agent"));
            if is_ai_source {
                for key in ["id", "sourceId", "source_id", "deviceId", "device_id"] {
                    if let Some(s) = map.get(key).and_then(|v| v.as_str()) {
                        let t = s.trim();
                        if !t.is_empty() {
                            out.insert(t.to_string());
                        }
                    }
                }
            }
            for v in map.values() {
                if let Some(s) = v.as_str() {
                    if let Some(rest) = s.strip_prefix("ai:")
                        && let Some(agent_id) = rest.split(':').next()
                        && !agent_id.is_empty()
                    {
                        out.insert(agent_id.to_string());
                    }
                } else {
                    collect_bound_agent_ids(v, out);
                }
            }
        }
        _ => {}
    }
}

fn collect_bound_device_ids(val: &serde_json::Value, out: &mut std::collections::HashSet<String>) {
    match val {
        serde_json::Value::Array(arr) => {
            for item in arr {
                collect_bound_device_ids(item, out);
            }
        }
        serde_json::Value::Object(map) => {
            for key in ["deviceId", "device_id"] {
                if let Some(s) = map.get(key).and_then(|v| v.as_str()) {
                    let t = s.trim();
                    if !t.is_empty() {
                        out.insert(t.to_string());
                    }
                }
            }
            let kind = map
                .get("type")
                .or_else(|| map.get("source"))
                .or_else(|| map.get("sourceType"))
                .or_else(|| map.get("source_type"))
                .and_then(|v| v.as_str());
            let is_non_device_source = kind.is_some_and(|t| {
                matches!(
                    t,
                    "ai" | "agent"
                        | "ai_metric"
                        | "ai_agent"
                        | "extension"
                        | "extension_metric"
                        | "extension_command"
                        | "transform"
                )
            });
            if kind.is_some_and(|t| matches!(t, "device" | "device_metric" | "telemetry")) {
                for key in ["id", "sourceId", "source_id"] {
                    if let Some(s) = map.get(key).and_then(|v| v.as_str()) {
                        let t = s.trim();
                        if !t.is_empty() {
                            out.insert(t.to_string());
                        }
                    }
                }
            } else if !is_non_device_source {
                for key in ["sourceId", "source_id"] {
                    if let Some(s) = map.get(key).and_then(|v| v.as_str()) {
                        let t = s.trim();
                        if !t.is_empty() {
                            out.insert(t.to_string());
                        }
                    }
                }
            }
            for v in map.values() {
                if let Some(s) = v.as_str() {
                    if let Some(rest) = s.strip_prefix("device:")
                        && let Some(device_id) = rest.split(':').next()
                        && !device_id.is_empty()
                    {
                        out.insert(device_id.to_string());
                    }
                } else {
                    collect_bound_device_ids(v, out);
                }
            }
        }
        _ => {}
    }
}

fn extract_extension_command_name(body: &[u8]) -> Option<String> {
    let parsed: serde_json::Value = serde_json::from_slice(body).ok()?;
    let cmd = parsed.get("command")?.as_str()?.trim();
    if cmd.is_empty() {
        None
    } else {
        Some(cmd.to_string())
    }
}

fn is_extension_command_read_only(
    info: &neomind_core::extension::ExtensionRuntimeInfo,
    command_name: &str,
) -> bool {
    info.commands.iter().any(|c| {
        c.name == command_name
            && c.effect == Some(neomind_core::extension::system::CommandEffect::ReadOnly)
    })
}

fn dashboard_uses_extension_component(
    comps: &serde_json::Value,
    ext_components: &[super::extensions::DashboardComponentDto],
) -> bool {
    let Some(arr) = comps.as_array() else {
        return false;
    };
    arr.iter().any(|item| {
        let Some(comp_type) = item.get("type").and_then(|v| v.as_str()).map(str::trim) else {
            return false;
        };
        if comp_type.is_empty() {
            return false;
        }
        ext_components
            .iter()
            .any(|ec| ec.component_type == comp_type || ec.export_name == comp_type)
    })
}

fn collect_bound_extension_ids(
    val: &serde_json::Value,
    out: &mut std::collections::HashSet<String>,
) {
    match val {
        serde_json::Value::Array(arr) => {
            for item in arr {
                collect_bound_extension_ids(item, out);
            }
        }
        serde_json::Value::Object(map) => {
            for key in ["extensionId", "extension_id"] {
                if let Some(s) = map.get(key).and_then(|v| v.as_str()) {
                    let t = s.trim();
                    if !t.is_empty() {
                        out.insert(t.to_string());
                    }
                }
            }
            let is_ext_source = map
                .get("type")
                .or_else(|| map.get("source"))
                .or_else(|| map.get("sourceType"))
                .or_else(|| map.get("source_type"))
                .and_then(|v| v.as_str())
                .is_some_and(|t| {
                    matches!(t, "extension" | "extension_metric" | "extension_command")
                });
            if is_ext_source {
                for key in ["id", "sourceId", "source_id"] {
                    if let Some(s) = map.get(key).and_then(|v| v.as_str()) {
                        let t = s.trim();
                        if !t.is_empty() {
                            out.insert(t.to_string());
                        }
                    }
                }
            }
            for v in map.values() {
                if let Some(s) = v.as_str() {
                    if let Some(rest) = s
                        .strip_prefix("extension:")
                        .or_else(|| s.strip_prefix("extensionMetric:"))
                        && let Some(ext_id) = rest.split([':', '.']).next()
                        && !ext_id.is_empty()
                    {
                        out.insert(ext_id.to_string());
                    }
                } else {
                    collect_bound_extension_ids(v, out);
                }
            }
        }
        _ => {}
    }
}

fn strip_sensitive_execution_fields(obj: &mut serde_json::Map<String, serde_json::Value>) {
    obj.remove("tool_calls");
    obj.remove("evidence");
    if let Some(dp) = obj
        .get_mut("decision_process")
        .and_then(|d| d.as_object_mut())
    {
        dp.insert(
            "reasoning_steps".to_string(),
            serde_json::Value::Array(Vec::new()),
        );
    }
}

/// Strict structural validation for share-proxy subpaths before allowlist or URL
/// construction. Rejects empty paths, leading/double slashes, backslashes,
/// query/fragment/percent-encoding characters, NUL/control bytes, and `.` / `..`
/// dot segments that could normalize to a different `/api/...` route.
fn is_safe_share_proxy_path(path: &str) -> bool {
    if path.is_empty() || path.starts_with('/') || path.contains("//") {
        return false;
    }
    if path
        .chars()
        .any(|c| matches!(c, '\\' | '?' | '#' | '%' | '\0') || c.is_control())
    {
        return false;
    }
    !path.split('/').any(|seg| seg == "." || seg == "..")
}

/// Build the loopback URL for the share proxy and verify that URL parsing /
/// normalization preserved the exact `/api/<path_str>` path on `127.0.0.1:<port>`
/// with no traversal, query/fragment smuggling, or host override.
fn build_verified_share_proxy_url(
    port: u16,
    path_str: &str,
    query: &str,
) -> Result<reqwest::Url, ()> {
    if !is_safe_share_proxy_path(path_str) {
        return Err(());
    }
    let raw = format!("http://127.0.0.1:{}/api/{}", port, path_str);
    let mut parsed = reqwest::Url::parse(&raw).map_err(|_| ())?;
    if parsed.scheme() != "http"
        || parsed.host_str() != Some("127.0.0.1")
        || parsed.port() != Some(port)
        || parsed.query().is_some()
        || parsed.fragment().is_some()
    {
        return Err(());
    }
    let suffix = parsed.path().strip_prefix("/api/").ok_or(())?;
    if suffix != path_str || suffix.split('/').any(|seg| seg == "." || seg == "..") {
        return Err(());
    }
    if !query.is_empty() {
        parsed.set_query(Some(query));
    }
    Ok(parsed)
}

fn redact_share_proxy_payload(
    json_val: &mut serde_json::Value,
    redact_shared_agent_detail: bool,
    redact_shared_agent_execution: bool,
    redact_shared_system_stats: bool,
) {
    if let Some(data_obj) = json_val.get_mut("data").and_then(|d| d.as_object_mut()) {
        if redact_shared_agent_detail {
            data_obj.remove("user_prompt");
            data_obj.remove("system_prompt");
        }
        if redact_shared_agent_execution {
            strip_sensitive_execution_fields(data_obj);
            if let Some(exec_obj) = data_obj
                .get_mut("execution")
                .and_then(|e| e.as_object_mut())
            {
                strip_sensitive_execution_fields(exec_obj);
            }
            if let Some(details_map) = data_obj.get_mut("details").and_then(|d| d.as_object_mut()) {
                for entry in details_map.values_mut() {
                    if let Some(eo) = entry.as_object_mut() {
                        strip_sensitive_execution_fields(eo);
                    }
                }
            }
        }
        if redact_shared_system_stats {
            let strip_system_fields = |sys: &mut serde_json::Map<String, serde_json::Value>| {
                if let Some(dd) = sys.get_mut("data_dir").and_then(|d| d.as_object_mut()) {
                    dd.remove("path");
                }
                if let Some(proc_obj) = sys.get_mut("process").and_then(|p| p.as_object_mut()) {
                    proc_obj.remove("pid");
                }
                if let Some(nets) = sys.get_mut("networks").and_then(|n| n.as_array_mut()) {
                    for net in nets {
                        if let Some(no) = net.as_object_mut() {
                            no.remove("ip");
                            no.remove("mac");
                        }
                    }
                }
                if let Some(disks) = sys.get_mut("disks").and_then(|d| d.as_array_mut()) {
                    for disk in disks {
                        if let Some(d_obj) = disk.as_object_mut() {
                            d_obj.remove("name");
                            d_obj.remove("mount");
                            d_obj.remove("mount_point");
                        }
                    }
                }
            };
            strip_system_fields(data_obj);
            if let Some(sys_obj) = data_obj
                .get_mut("stats")
                .and_then(|s| s.get_mut("system"))
                .and_then(|sys| sys.as_object_mut())
            {
                strip_system_fields(sys_obj);
            }
        }
    }
}

fn is_share_proxy_path_allowed(path: &str) -> bool {
    if !is_safe_share_proxy_path(path) {
        return false;
    }

    const ALLOWED_PREFIXES: &[&str] = &[
        "telemetry",
        "telemetry-stats",
        "devices",
        "device-types", // device type metadata for rendering device widgets; GET only, mutations blocked by method check
        "extensions", // list + metric/outputs subpaths; install/uninstall/write blocked by method check
        "agents", // list + execution history + detail; full CRUD blocked by method check in step 4
        "llm-backends", // model list for AI analyst widget; DTO exposes only api_key_configured, never the key
        "data-sources",
        "messages", // alerts shown on dashboard (list + detail); channel mutation blocked by method
        "frontend-components", // community widget manifests + bundles (GET only; install/uninstall blocked by method check)
        "stats/system", // system KPI widgets in shared dashboards (GET only; host data_dir.path redacted)
        "system/network-info", // host connectivity status (Wi-Fi/LAN/BT/Cellular) already public
        "health/ready", // service dependency status (MQTT/Database) already public
    ];

    // Exact segment boundary match: prevents `devices-admin` or `extensions_evil`
    // from passing via a loose `starts_with` check. System endpoints only permit exact paths.
    let prefix_allowed = ALLOWED_PREFIXES.iter().any(|p| {
        if matches!(*p, "stats/system" | "system/network-info" | "health/ready") {
            path == *p
        } else {
            path == *p || path.starts_with(&format!("{p}/"))
        }
    });
    if !prefix_allowed {
        return false;
    }

    // Explicitly deny sensitive device/extension subpaths (webhook ingest URL,
    // secrets in config, internal logs) and outbound LLM endpoint discovery
    // probes (SSRF surface).
    let segs: Vec<&str> = path.split('/').collect();
    if segs.first() == Some(&"devices") && segs.len() >= 3 && segs[2] == "webhook-url" {
        return false;
    }
    if segs.first() == Some(&"extensions")
        && segs.len() >= 3
        && matches!(segs[2], "config" | "logs")
    {
        return false;
    }
    if segs.first() == Some(&"llm-backends")
        && segs.len() >= 2
        && matches!(segs[1], "ollama" | "llamacpp")
    {
        return false;
    }

    true
}

/// Generate a unique output_prefix by appending the first 8 chars of a fresh UUID.
/// Two transforms with the same output_prefix would collide in the
/// extensionMetric: "<prefix>.<field>" namespace, so this MUST be unique.
fn new_output_prefix(source_prefix: &str) -> String {
    // Sanitize: replace any non-alphanumeric_underscore with underscore
    let clean: String = source_prefix
        .chars()
        .map(|c| {
            if c.is_alphanumeric() || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect();
    let suffix: String = uuid::Uuid::new_v4().to_string().chars().take(8).collect();
    format!("{}_{}", clean, suffix)
}

/// Rewrite all transform-ID and output-prefix references inside a single cloned
/// component. Only fires when `config._transformId` matches `old_id` — this is the
/// marker that the component "owns" the transform (vs. just referencing a user-picked
/// one). Updates:
///   - config._transformId             → new_id
///   - dataSource.transformId          → new_id
///   - dataSource.sourceId             → "transform:{new_id}"
///   - dataSource.id                   → new_id
///   - dataSource.metricId / .field    → replace old_prefix with new_prefix if the
///     string starts with "{old_prefix}."
fn rewrite_component_transform_refs(
    component: &mut StoredComponent,
    old_id: &str,
    new_id: &str,
    old_prefix: &str,
    new_prefix: &str,
) {
    // Gate: only rewrite if config._transformId == old_id (ownership marker)
    let is_owner = component
        .config
        .as_ref()
        .and_then(|c| c.get("_transformId"))
        .and_then(|v| v.as_str())
        .map(|s| s == old_id)
        .unwrap_or(false);
    if !is_owner {
        return;
    }

    // config._transformId
    if let Some(cfg) = component.config.as_mut().and_then(|c| c.as_object_mut()) {
        cfg.insert(
            "_transformId".to_string(),
            serde_json::Value::String(new_id.to_string()),
        );
    }

    // dataSource fields
    if let Some(ds) = component
        .data_source
        .as_mut()
        .and_then(|d| d.as_object_mut())
    {
        ds.insert(
            "transformId".to_string(),
            serde_json::Value::String(new_id.to_string()),
        );
        ds.insert(
            "sourceId".to_string(),
            serde_json::Value::String(format!("transform:{}", new_id)),
        );
        ds.insert(
            "id".to_string(),
            serde_json::Value::String(new_id.to_string()),
        );

        let prefix_replacements = ["metricId", "field"];
        let old_prefix_dot = format!("{}.", old_prefix);
        for key in prefix_replacements {
            if let Some(serde_json::Value::String(s)) = ds.get(key).cloned()
                && s.starts_with(&old_prefix_dot)
            {
                let suffix = &s[old_prefix_dot.len()..];
                ds.insert(
                    key.to_string(),
                    serde_json::Value::String(format!("{}.{}", new_prefix, suffix)),
                );
            }
        }
    }
}

/// Result of cloning a dashboard's contents in memory.
/// The handler persists `dashboard` and each entry of `new_transforms`.
struct DuplicateBuild {
    dashboard: StoredDashboard,
    new_transforms: Vec<TransformAutomation>,
}

/// Pure clone logic — no I/O. Produces a new dashboard + new transforms
/// that the caller then persists. Tested in isolation.
fn build_duplicate_dashboard(
    source: &StoredDashboard,
    available_transforms: Vec<TransformAutomation>,
    max_sort_order: i32,
) -> DuplicateBuild {
    let now = chrono::Utc::now().timestamp();
    let new_dashboard_id = format!("dashboard_{}", uuid::Uuid::new_v4());

    // Deep clone components via JSON round-trip (StoredComponent fields are serde_json::Value)
    let mut new_components: Vec<StoredComponent> = source
        .components
        .iter()
        .map(|c| {
            serde_json::from_value(serde_json::to_value(c).unwrap_or(serde_json::Value::Null))
                .unwrap_or_else(|_| c.clone())
        })
        .collect();

    let mut new_transforms: Vec<TransformAutomation> = Vec::new();

    for component in &mut new_components {
        // Detect ownership marker
        let old_t_id = match component
            .config
            .as_ref()
            .and_then(|c| c.get("_transformId"))
            .and_then(|v| v.as_str())
        {
            Some(id) => id.to_string(),
            None => continue,
        };

        // Find the source transform
        let src_t = match available_transforms
            .iter()
            .find(|t| t.metadata.id == old_t_id)
        {
            Some(t) => t.clone(),
            None => continue, // Spec edge case: missing transform → leave refs as-is
        };

        // Clone transform with fresh IDs
        let new_t_id = format!("transform_{}", uuid::Uuid::new_v4());
        let new_prefix = new_output_prefix(&src_t.output_prefix);
        let new_transform = TransformAutomation {
            metadata: AutomationMetadata {
                id: new_t_id.clone(),
                name: format!("{} (copy)", src_t.metadata.name),
                description: src_t.metadata.description.clone(),
                enabled: src_t.metadata.enabled,
                execution_count: 0,
                last_executed: None,
                created_at: now,
                updated_at: now,
                origin: src_t.metadata.origin.clone(),
            },
            scope: src_t.scope.clone(),
            intent: src_t.intent.clone(),
            js_code: src_t.js_code.clone(),
            output_prefix: new_prefix.clone(),
            complexity: src_t.complexity,
            operations: src_t.operations.clone(),
        };

        rewrite_component_transform_refs(
            component,
            &old_t_id,
            &new_t_id,
            &src_t.output_prefix,
            &new_prefix,
        );

        new_transforms.push(new_transform);
    }

    let new_dashboard = StoredDashboard {
        id: new_dashboard_id,
        name: format!("{} (copy)", source.name),
        description: source.description.clone(),
        layout: source.layout.clone(),
        components: new_components,
        created_at: now,
        updated_at: now,
        is_default: None,
        sort_order: Some(max_sort_order + 1),
        settings: source.settings.clone(),
    };

    DuplicateBuild {
        dashboard: new_dashboard,
        new_transforms,
    }
}

/// Duplicate a dashboard. Clones the source dashboard with a new ID and
/// "(copy)" name. Component-owned transforms (marked via config._transformId)
/// are deep-cloned with fresh IDs and output_prefix; their references in the
/// cloned components are rewritten. Device/agent/extension references stay
/// shared (they are global resources).
#[utoipa::path(
    post,
    path = "/api/dashboards/{id}/duplicate",
    tag = "dashboards",
    params(
        ("id" = String, Path, description = "Dashboard id"),
    ),
    responses(
        (status = 200, description = "Dashboard copied"),
        (status = 404, description = "Not found"),
    )
)]
pub async fn duplicate_dashboard_handler(
    State(state): State<ServerState>,
    Path(id): Path<String>,
) -> HandlerResult<Dashboard> {
    // Load source
    let source = state
        .dashboard_store
        .load(&id)
        .map_err(|e| ErrorResponse::internal(format!("Failed to load source dashboard: {}", e)))?
        .ok_or_else(|| ErrorResponse::not_found(format!("Dashboard '{}' not found", id)))?;

    // Read max sort order
    let max_order = state
        .dashboard_store
        .max_sort_order()
        .map_err(|e| ErrorResponse::internal(format!("Failed to compute sort order: {}", e)))?;

    // Load all automations. `Automation` is a TYPE ALIAS for `TransformAutomation`
    // (NOT an enum), so list_automations() returns Vec<TransformAutomation> directly.
    let available_transforms: Vec<TransformAutomation> = match &state.automation.automation_store {
        Some(store) => store
            .list_automations()
            .await
            .map_err(|e| ErrorResponse::internal(format!("Failed to list automations: {}", e)))?,
        None => Vec::new(),
    };

    // Pure clone logic
    let build = build_duplicate_dashboard(&source, available_transforms, max_order);

    // Persist new transforms first (orphan transforms are harmless if dashboard save fails)
    if let Some(store) = &state.automation.automation_store {
        for t in &build.new_transforms {
            if let Err(e) = store.save_automation(t).await {
                tracing::warn!(error = %e, transform_id = %t.metadata.id, "failed to save cloned transform");
            }
        }
    }

    // Persist new dashboard
    state.dashboard_store.save(&build.dashboard).map_err(|e| {
        ErrorResponse::internal(format!("Failed to save duplicated dashboard: {}", e))
    })?;

    emit_dashboard_event(&state, &build.dashboard.id, "create");

    ok(stored_to_api(&build.dashboard))
}

#[cfg(test)]
mod share_proxy_tests {
    use super::{build_verified_share_proxy_url, is_share_proxy_path_allowed};

    #[test]
    fn allows_bare_list_endpoints() {
        // Regression: `extensions/` and `agents/` (trailing slash) blocked
        // the bare list GETs that shared-dashboard widgets call.
        for p in [
            "devices",
            "device-types",
            "extensions",
            "agents",
            "llm-backends",
            "messages",
            "frontend-components",
            "data-sources",
            "telemetry",
        ] {
            assert!(
                is_share_proxy_path_allowed(p),
                "bare `{p}` should be allowed"
            );
        }
    }

    #[test]
    fn allows_subpaths() {
        for p in [
            "devices/abc/current",
            "device-types/foo",
            "extensions/weather/command",
            "extensions/weather/metrics/temp/data",
            "agents/xyz/executions",
            "telemetry/foo/values",
        ] {
            assert!(is_share_proxy_path_allowed(p), "`{p}` should be allowed");
        }
    }

    #[test]
    fn rejects_unlisted_paths() {
        for p in [
            "users",
            "api-keys",
            "settings",
            "instances",
            "rules",
            "dashboards",
            "devices/dev-1/webhook-url",
        ] {
            assert!(!is_share_proxy_path_allowed(p), "`{p}` should be blocked");
        }
    }

    #[test]
    fn collect_bound_device_and_extension_ids_scopes_interactive_targets() {
        let comps = serde_json::json!([
            {
                "id": "btn-1",
                "type": "command-button",
                "data_source": { "type": "device", "sourceId": "dev-a", "metricId": "device:dev-b:temp" }
            },
            {
                "id": "ext-1",
                "type": "custom",
                "config": { "extensionId": "weather-ext", "ref": "extensionMetric:air-ext.pm25" }
            },
            {
                "id": "ai-1",
                "type": "ai-analyst",
                "data_source": { "type": "agent", "sourceId": "agent-9" }
            }
        ]);
        let mut dev_ids = std::collections::HashSet::new();
        super::collect_bound_device_ids(&comps, &mut dev_ids);
        assert!(dev_ids.contains("dev-a"));
        assert!(dev_ids.contains("dev-b"));
        assert!(!dev_ids.contains("agent-9"));
        assert!(!dev_ids.contains("dev-unbound"));

        let mut ext_ids = std::collections::HashSet::new();
        super::collect_bound_extension_ids(&comps, &mut ext_ids);
        assert!(ext_ids.contains("weather-ext"));
        assert!(ext_ids.contains("air-ext"));
        assert!(!ext_ids.contains("ext-unbound"));
    }

    #[test]
    fn extract_command_name_and_readonly_gate() {
        assert_eq!(
            super::extract_extension_command_name(br#"{"command":"list_records","args":{}}"#),
            Some("list_records".to_string())
        );
        assert_eq!(
            super::extract_extension_command_name(br#"{"command":"  get_record  ","params":{}}"#),
            Some("get_record".to_string())
        );
        assert_eq!(
            super::extract_extension_command_name(br#"{"command":"   "}"#),
            None
        );
        assert_eq!(
            super::extract_extension_command_name(br#"{"other":1}"#),
            None
        );
        assert_eq!(super::extract_extension_command_name(b"not-json"), None);

        use neomind_core::extension::ExtensionRuntimeInfo;
        use neomind_core::extension::system::{CommandEffect, ExtensionCommand, ExtensionMetadata};
        let mk_cmd = |name: &str, effect: Option<CommandEffect>| ExtensionCommand {
            name: name.to_string(),
            display_name: name.to_string(),
            description: String::new(),
            payload_template: String::new(),
            parameters: Vec::new(),
            fixed_values: std::collections::HashMap::new(),
            samples: Vec::new(),
            parameter_groups: Vec::new(),
            ai_exposed: true,
            effect,
            replay_safety: None,
            execution: None,
        };
        let info = ExtensionRuntimeInfo {
            metadata: ExtensionMetadata::new("vision-hub", "Vision Hub", "2.13.0"),
            is_isolated: true,
            is_running: true,
            path: None,
            metrics: Vec::new(),
            commands: vec![
                mk_cmd("list_records", Some(CommandEffect::ReadOnly)),
                mk_cmd("infer", Some(CommandEffect::Mutating)),
                mk_cmd("legacy_unknown", None),
            ],
            capability_generation: neomind_core::extension::begin_instance_generation(
                "vision-hub-share-test",
            ),
            consecutive_crashes: 0,
            last_crash_reason: None,
            pid: None,
            memory_mb: None,
            active_requests: None,
            dropped_events: None,
        };
        assert!(super::is_extension_command_read_only(&info, "list_records"));
        assert!(!super::is_extension_command_read_only(&info, "infer"));
        assert!(!super::is_extension_command_read_only(
            &info,
            "legacy_unknown"
        ));
        assert!(!super::is_extension_command_read_only(&info, "nonexistent"));
    }

    #[test]
    fn dashboard_uses_extension_component_matches_type_and_export() {
        use crate::handlers::extensions::{
            DashboardComponentDto, DataBindingDto, SizeConstraintsDto,
        };
        let ext_comps = vec![DashboardComponentDto {
            component_type: "vision-hub:VisionEvidenceCard".to_string(),
            name: "Vision Hub Monitor".to_string(),
            description: String::new(),
            category: "card".to_string(),
            icon: None,
            bundle_url: "/api/extensions/vision-hub/assets/vision-hub-frontend.umd.cjs".to_string(),
            export_name: "VisionEvidenceCard".to_string(),
            global_name: Some("VisionHubFrontend".to_string()),
            size_constraints: SizeConstraintsDto {
                min_w: 3,
                min_h: 3,
                default_w: 5,
                default_h: 5,
                max_w: 12,
                max_h: 10,
                preserve_aspect: None,
            },
            has_data_source: false,
            has_display_config: false,
            has_actions: false,
            max_data_sources: 0,
            config_schema: None,
            data_source_schema: None,
            default_config: None,
            variants: Vec::new(),
            data_binding: DataBindingDto {
                extension_metric: None,
                extension_command: None,
                required_fields: Vec::new(),
            },
            data_source_allowed_types: None,
            has_device_binding: false,
            extension_id: "vision-hub".to_string(),
        }];
        let by_type = serde_json::json!([{ "id": "c1", "type": "vision-hub:VisionEvidenceCard" }]);
        let by_export = serde_json::json!([{ "id": "c2", "type": "VisionEvidenceCard" }]);
        let unrelated = serde_json::json!([{ "id": "c3", "type": "value-card" }]);
        assert!(super::dashboard_uses_extension_component(
            &by_type, &ext_comps
        ));
        assert!(super::dashboard_uses_extension_component(
            &by_export, &ext_comps
        ));
        assert!(!super::dashboard_uses_extension_component(
            &unrelated, &ext_comps
        ));
    }

    #[test]
    fn rejects_traversal_and_url_injection() {
        for p in [
            r"devices\..\data-push",
            r"devices\..\auth\keys",
            r"extensions\..\users",
            "devices/../users",
            "devices/./current",
            "devices?override=1",
            "devices#fragment",
            "devices/%2e%2e/users",
            "devices/foo%2f..%2fusers",
            "devices/foo\0bar",
            "devices/foo\nbar",
            "devices/foo\rbar",
            "/devices",
            "devices//current",
            "",
        ] {
            assert!(
                !is_share_proxy_path_allowed(p),
                "unsafe path `{p:?}` must be rejected"
            );
            assert!(
                build_verified_share_proxy_url(9375, p, "").is_err(),
                "verified URL builder must reject `{p:?}`"
            );
        }
    }

    #[test]
    fn rejects_sensitive_extension_subpaths() {
        for p in [
            "extensions/foo/config",
            "extensions/foo/config/secrets",
            "extensions/foo/logs",
            "extensions/foo/logs/tail",
        ] {
            assert!(
                !is_share_proxy_path_allowed(p),
                "sensitive extension subpath `{p}` must be blocked"
            );
        }
    }

    #[test]
    fn enforces_segment_boundary_matching() {
        for p in [
            "devices-admin",
            "devices_secret/list",
            "extensions2/foo",
            "agents-internal/1",
            "messages-admin",
            "telemetry_raw/all",
            "data-sources-private",
        ] {
            assert!(
                !is_share_proxy_path_allowed(p),
                "prefix-collision path `{p}` must be rejected"
            );
        }
    }

    #[test]
    fn verified_url_builder_preserves_exact_loopback_path() {
        let u = build_verified_share_proxy_url(9375, "devices/abc/current", "limit=10").unwrap();
        assert_eq!(
            u.as_str(),
            "http://127.0.0.1:9375/api/devices/abc/current?limit=10"
        );
        assert_eq!(u.path(), "/api/devices/abc/current");
    }
}

/// Check if a path matches a pattern where `:id` matches any single segment.
/// e.g., `extensions/abc123/command` matches `extensions/:id/command`
fn path_matches_pattern(path: &str, pattern: &str) -> bool {
    if !is_safe_share_proxy_path(path) {
        return false;
    }
    let path_segs: Vec<&str> = path.split('/').collect();
    let pat_segs: Vec<&str> = pattern.split('/').collect();
    if path_segs.len() != pat_segs.len() {
        return false;
    }
    path_segs
        .iter()
        .zip(pat_segs.iter())
        .all(|(p, pat)| (!p.is_empty() && pat.starts_with(':')) || *p == *pat)
}

/// Method gate for the share proxy — both share modes. Uses exact endpoint
/// matching to prevent unauthorized access to side-effect operations that
/// share a prefix with read-like endpoints.
///
/// "Interactive" means the viewer may actuate what the dashboard shows
/// (send a device control command / extension command / invoke bound agent) —
/// it does NOT open configuration writes.
///
/// Share mode permission matrix:
/// ┌──────────────────────────────────────────┬────────┬─────────┬──────────────┐
/// │ Path pattern                             │ Method │ Allowed │ Mode         │
/// ├──────────────────────────────────────────┼────────┼─────────┼──────────────┤
/// │ * (unless path-blocked)                  │ GET    │ YES     │ both         │
/// │ devices/current-batch                    │ POST   │ YES     │ both         │
/// │ agents/:id/executions/details            │ POST   │ YES     │ both         │
/// │ devices/:id/command/:command             │ POST   │ YES     │ interactive  │
/// │ agents/:id/invoke (AI-analyst ask)       │ POST   │ YES     │ interactive  │
/// │ agents/:id/messages (Monitor hint)       │ POST   │ YES     │ interactive  │
/// │ extensions/:id/command                   │ POST   │ YES     │ interactive  │
/// │ extensions/:id/invoke                    │ POST   │ YES     │ interactive  │
/// │ * (all other)                            │ POST   │ NO      │ both         │
/// │ *                                        │ PUT    │ NO      │ both         │
/// │ *                                        │ DELETE │ NO      │ both         │
/// └──────────────────────────────────────────┴────────┴─────────┴──────────────┘
fn is_allowed_share_method(path: &str, method: &Method, allow_interactive: bool) -> bool {
    if !is_safe_share_proxy_path(path) {
        return false;
    }
    if method == Method::GET {
        return true;
    }
    if method != Method::POST {
        return false;
    }
    // Strictly read-only batch query POSTs allowed in both modes…
    let read_like = [
        "devices/current-batch",         // Batch device current values
        "agents/:id/executions/details", // Batch get execution details
    ];
    if read_like.iter().any(|p| path_matches_pattern(path, p)) {
        return true;
    }
    // …plus interactive-mode actuations: device control buttons, extension
    // commands/invocations, sending user hints to a bound agent, and running a
    // bound agent via the AI-analyst ask box. Read-only extension widgets load
    // data via GET /metrics or GET /data-sources, so arbitrary command execution
    // is disabled on read-only share links.
    if !allow_interactive {
        return false;
    }
    path_matches_pattern(path, "devices/:id/command/:command")
        || path_matches_pattern(path, "agents/:id/invoke")
        || path_matches_pattern(path, "agents/:id/messages")
        || path_matches_pattern(path, "extensions/:id/command")
        || path_matches_pattern(path, "extensions/:id/invoke")
}

/// Operator notes posted through an INTERACTIVE share link — anonymous and
/// unauthenticated — are limited to 10 per minute per link: they are replayed into
/// every later run of the bound agent, so a flood is a prompt-flood.
static SHARE_MESSAGE_LIMITER: std::sync::LazyLock<RateLimiter> = std::sync::LazyLock::new(|| {
    RateLimiter::with_config(RateLimitConfig {
        max_requests: 10,
        per_duration: std::time::Duration::from_secs(60),
        warn_interval: std::time::Duration::from_secs(5),
    })
});
static SHARE_MESSAGE_COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

fn share_message_limit_exceeded(token: &str) -> Result<(), RateLimitExceeded> {
    // Periodic cleanup every 1024 checks to bound memory under token churn.
    if SHARE_MESSAGE_COUNTER
        .fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        .is_multiple_of(1024)
    {
        SHARE_MESSAGE_LIMITER.cleanup_old_entries();
    }
    SHARE_MESSAGE_LIMITER.check_rate_limit(&format!("share-msg:{token}"))
}

#[cfg(test)]
mod tests {
    use super::{
        build_duplicate_dashboard, deep_merge_json, fold_flat_component_config_keys,
        is_allowed_share_method, new_output_prefix, rewrite_component_transform_refs,
    };
    use axum::http::Method;
    use neomind_storage::dashboards::{
        Dashboard as StoredDashboard, DashboardComponent as StoredComponent,
        DashboardLayout as StoredLayout,
    };

    /// Interactive links must NOT be "full admin write inside the allowlist
    /// prefixes" — the method gate whitelists read-only batch POSTs for both
    /// modes, with interactive adding only explicit actuation endpoints.
    #[test]
    fn share_method_gate_interactive_is_not_blanket_write() {
        // Read-like POSTs: both modes.
        for path in ["devices/current-batch", "agents/a1/executions/details"] {
            assert!(
                is_allowed_share_method(path, &Method::POST, false),
                "read-like POST `{path}` must pass in read-only mode"
            );
            assert!(
                is_allowed_share_method(path, &Method::POST, true),
                "read-like POST `{path}` must pass in interactive mode"
            );
        }

        // Extension command execution: interactive only (blocked on read-only share links).
        for path in ["extensions/weather/command", "extensions/weather/invoke"] {
            assert!(
                !is_allowed_share_method(path, &Method::POST, false),
                "POST `{path}` must be blocked in read-only mode"
            );
            assert!(
                is_allowed_share_method(path, &Method::POST, true),
                "POST `{path}` must pass in interactive mode"
            );
        }

        // Device control: interactive only.
        assert!(!is_allowed_share_method(
            "devices/ne101-01/command/reboot",
            &Method::POST,
            false
        ));
        assert!(is_allowed_share_method(
            "devices/ne101-01/command/reboot",
            &Method::POST,
            true
        ));

        // AI-analyst ask box & AgentMonitorWidget hint input on shared boards: interactive only.
        assert!(!is_allowed_share_method(
            "agents/a1/invoke",
            &Method::POST,
            false
        ));
        assert!(is_allowed_share_method(
            "agents/a1/invoke",
            &Method::POST,
            true
        ));
        assert!(!is_allowed_share_method(
            "agents/a1/messages",
            &Method::POST,
            false
        ));
        assert!(is_allowed_share_method(
            "agents/a1/messages",
            &Method::POST,
            true
        ));

        // Configuration writes: NEVER — this is the fix. An interactive
        // share-token holder previously reached any write method on any
        // allowlisted path (install extensions, delete agents, rewrite
        // channels).
        for (path, method) in [
            ("extensions/install", Method::POST),
            ("agents/a1", Method::DELETE),
            ("agents/a1", Method::PUT),
            ("agents/a1/messages/m1", Method::DELETE),
            ("messages/ch-1", Method::PUT),
            ("messages/ch-1", Method::DELETE),
            ("devices/ne101-01", Method::DELETE),
            ("extensions/weather/config", Method::PUT),
        ] {
            assert!(
                !is_allowed_share_method(path, &method, true),
                "interactive share must not allow {method} `{path}`"
            );
            assert!(
                !is_allowed_share_method(path, &method, false),
                "read-only share must not allow {method} `{path}`"
            );
        }

        // GET stays open for both modes (path allowlist handles scope).
        assert!(is_allowed_share_method(
            "telemetry/latest",
            &Method::GET,
            false
        ));
        assert!(is_allowed_share_method(
            "telemetry/latest",
            &Method::GET,
            true
        ));
    }

    #[test]
    fn strip_sensitive_execution_fields_preserves_empty_reasoning_steps_array() {
        let mut val = serde_json::json!({
            "id": "exec-1",
            "tool_calls": [{"name": "shell"}],
            "evidence": {"raw": true},
            "decision_process": {
                "situation_analysis": "ok",
                "reasoning_steps": [{"step_number": 1, "description": "secret"}],
                "conclusion": "Done"
            }
        });
        let obj = val.as_object_mut().unwrap();
        super::strip_sensitive_execution_fields(obj);
        assert!(obj.get("tool_calls").is_none());
        assert!(obj.get("evidence").is_none());
        assert_eq!(
            obj["decision_process"]["reasoning_steps"],
            serde_json::json!([])
        );
        assert_eq!(obj["decision_process"]["conclusion"], "Done");
    }

    #[test]
    fn rewrite_component_transform_refs_updates_all_three_fields() {
        let mut component = StoredComponent {
            id: "comp_1".to_string(),
            component_type: "chart".to_string(),
            position: neomind_storage::dashboards::ComponentPosition {
                x: 0,
                y: 0,
                w: 6,
                h: 4,
                min_w: None,
                min_h: None,
                max_w: None,
                max_h: None,
            },
            title: None,
            data_source: Some(serde_json::json!({
                "type": "transform",
                "transformId": "t1",
                "sourceId": "transform:t1",
                "id": "t1",
                "metricId": "detection_count.value",
                "field": "detection_count.value",
            })),
            display: None,
            config: Some(serde_json::json!({ "_transformId": "t1" })),
            actions: None,
        };

        rewrite_component_transform_refs(
            &mut component,
            "t1",
            "t2",
            "detection_count",
            "detection_count_a1b2c3d4",
        );

        let ds = component.data_source.as_ref().unwrap();
        assert_eq!(ds["transformId"], "t2");
        assert_eq!(ds["sourceId"], "transform:t2");
        assert_eq!(ds["id"], "t2");
        assert_eq!(ds["metricId"], "detection_count_a1b2c3d4.value");
        assert_eq!(ds["field"], "detection_count_a1b2c3d4.value");
        assert_eq!(component.config.as_ref().unwrap()["_transformId"], "t2");
    }

    #[test]
    fn rewrite_component_transform_refs_skips_when_no_marker() {
        let mut component = StoredComponent {
            id: "comp_2".to_string(),
            component_type: "chart".to_string(),
            position: neomind_storage::dashboards::ComponentPosition {
                x: 0,
                y: 0,
                w: 6,
                h: 4,
                min_w: None,
                min_h: None,
                max_w: None,
                max_h: None,
            },
            title: None,
            data_source: Some(serde_json::json!({
                "type": "transform",
                "transformId": "t1",
            })),
            display: None,
            config: None,
            actions: None,
        };

        rewrite_component_transform_refs(
            &mut component,
            "t1",
            "t2",
            "detection_count",
            "detection_count_new",
        );

        // No _transformId marker → helper should NOT touch this component
        assert_eq!(component.data_source.as_ref().unwrap()["transformId"], "t1");
    }

    #[test]
    fn rewrite_component_transform_refs_handles_missing_metric_prefix() {
        let mut component = StoredComponent {
            id: "comp_3".to_string(),
            component_type: "chart".to_string(),
            position: neomind_storage::dashboards::ComponentPosition {
                x: 0,
                y: 0,
                w: 6,
                h: 4,
                min_w: None,
                min_h: None,
                max_w: None,
                max_h: None,
            },
            title: None,
            data_source: Some(serde_json::json!({
                "transformId": "t1",
                "sourceId": "transform:t1",
                "metricId": "custom_field",
            })),
            display: None,
            config: Some(serde_json::json!({ "_transformId": "t1" })),
            actions: None,
        };

        rewrite_component_transform_refs(
            &mut component,
            "t1",
            "t2",
            "detection_count",
            "detection_count_new",
        );

        let ds = component.data_source.as_ref().unwrap();
        assert_eq!(ds["transformId"], "t2");
        assert_eq!(ds["sourceId"], "transform:t2");
        // metricId not prefixed by old output_prefix → unchanged
        assert_eq!(ds["metricId"], "custom_field");
    }

    #[test]
    fn new_output_prefix_appends_short_uuid_suffix() {
        let p1 = new_output_prefix("detection_count");
        let p2 = new_output_prefix("detection_count");
        assert!(p1.starts_with("detection_count_"));
        assert!(p2.starts_with("detection_count_"));
        assert_ne!(p1, p2, "two calls must produce different prefixes");
    }

    #[tokio::test]
    async fn duplicate_dashboard_handler_clones_owned_transform_and_rewrites_refs() {
        use crate::automation::types::{AutomationMetadata, TransformAutomation, TransformScope};

        let src_component = StoredComponent {
            id: "comp_1".to_string(),
            component_type: "chart".to_string(),
            position: neomind_storage::dashboards::ComponentPosition {
                x: 0,
                y: 0,
                w: 6,
                h: 4,
                min_w: None,
                min_h: None,
                max_w: None,
                max_h: None,
            },
            title: None,
            data_source: Some(serde_json::json!({
                "type": "transform",
                "transformId": "t_old",
                "sourceId": "transform:t_old",
                "id": "t_old",
                "metricId": "detection_count.fish",
            })),
            display: None,
            config: Some(serde_json::json!({ "_transformId": "t_old" })),
            actions: None,
        };

        let src_transform = TransformAutomation {
            metadata: AutomationMetadata {
                id: "t_old".to_string(),
                name: "Fish Counter".to_string(),
                description: String::new(),
                enabled: true,
                execution_count: 5,
                last_executed: Some(1000),
                created_at: 900,
                updated_at: 950,
                origin: None,
            },
            scope: TransformScope::Global,
            intent: None,
            js_code: Some("return {}".to_string()),
            output_prefix: "detection_count".to_string(),
            complexity: 2,
            operations: None,
        };

        let src_dashboard = StoredDashboard {
            id: "dashboard_src".to_string(),
            name: "My Dashboard".to_string(),
            description: None,
            layout: StoredLayout::default_layout(),
            components: vec![src_component],
            created_at: 100,
            updated_at: 200,
            is_default: Some(true),
            sort_order: Some(3),
            settings: None,
        };

        let result = build_duplicate_dashboard(&src_dashboard, vec![src_transform], 10);

        // Dashboard-level assertions
        assert_ne!(result.dashboard.id, "dashboard_src");
        assert!(result.dashboard.id.starts_with("dashboard_"));
        assert_eq!(result.dashboard.name, "My Dashboard (copy)");
        assert_eq!(
            result.dashboard.is_default, None,
            "is_default must NOT be inherited"
        );
        assert_eq!(result.dashboard.sort_order, Some(11), "appended to end");
        assert!(result.dashboard.created_at > 100, "fresh created_at");

        // Transform clones
        assert_eq!(
            result.new_transforms.len(),
            1,
            "exactly one transform cloned"
        );
        let new_t = &result.new_transforms[0];
        assert_ne!(new_t.metadata.id, "t_old");
        assert_eq!(new_t.metadata.name, "Fish Counter (copy)");
        assert_ne!(
            new_t.output_prefix, "detection_count",
            "output_prefix must change"
        );
        assert!(new_t.output_prefix.starts_with("detection_count_"));
        assert_eq!(new_t.metadata.execution_count, 0, "execution_count reset");
        assert_eq!(new_t.metadata.last_executed, None, "last_executed cleared");

        // Component refs rewritten to new transform ID and new output_prefix
        let new_comp = &result.dashboard.components[0];
        let ds = new_comp.data_source.as_ref().unwrap();
        assert_eq!(ds["transformId"], new_t.metadata.id);
        assert_eq!(ds["sourceId"], format!("transform:{}", new_t.metadata.id));
        assert_eq!(ds["id"], new_t.metadata.id);
        assert_eq!(ds["metricId"], format!("{}.fish", new_t.output_prefix));
        assert_eq!(
            new_comp.config.as_ref().unwrap()["_transformId"],
            new_t.metadata.id
        );
    }

    #[test]
    fn duplicate_dashboard_name_appends_copy_even_if_already_suffixed() {
        let src = StoredDashboard {
            id: "x".to_string(),
            name: "X (copy)".to_string(),
            description: None,
            layout: StoredLayout::default_layout(),
            components: vec![],
            created_at: 0,
            updated_at: 0,
            is_default: None,
            sort_order: None,
            settings: None,
        };
        let result = build_duplicate_dashboard(&src, vec![], 0);
        assert_eq!(result.dashboard.name, "X (copy) (copy)");
    }

    #[test]
    fn deep_merge_json_merges_objects_and_replaces_scalars() {
        let mut target = serde_json::json!({
            "title": "Old",
            "position": {"x": 0, "y": 0, "w": 4, "h": 2},
            "data_source": {"id": "demo-001", "field": "temperature", "timeWindow": {"type": "last_24hours"}},
            "tags": ["a", "b"]
        });
        let patch = serde_json::json!({
            "title": "New",
            "position": {"w": 6},                       // partial — x/y/h kept
            "data_source": {"timeWindow": {"type": "last_6hours"}}, // nested merge
            "tags": ["z"]                                // arrays REPLACE
        });
        deep_merge_json(&mut target, &patch);
        assert_eq!(target["title"], "New");
        assert_eq!(
            target["position"],
            serde_json::json!({"x": 0, "y": 0, "w": 6, "h": 2})
        );
        assert_eq!(target["data_source"]["id"], "demo-001");
        assert_eq!(target["data_source"]["field"], "temperature");
        assert_eq!(target["data_source"]["timeWindow"]["type"], "last_6hours");
        assert_eq!(target["tags"], serde_json::json!(["z"]));
    }

    #[test]
    fn flat_component_config_keys_fold_into_config_with_nested_precedence() {
        let mut sanitized = serde_json::from_value::<serde_json::Map<String, serde_json::Value>>(
            serde_json::json!({
                "title": "温室实时温度",
                "warningThreshold": 25,
                "dangerThreshold": 35,
                "unit": "°C",
                "config": { "warningThreshold": 30, "variant": "compact" }
            }),
        )
        .unwrap();
        fold_flat_component_config_keys(&mut sanitized);
        assert_eq!(
            sanitized.get("title"),
            Some(&serde_json::json!("温室实时温度"))
        );
        assert!(sanitized.get("warningThreshold").is_none());
        assert!(sanitized.get("dangerThreshold").is_none());
        assert!(sanitized.get("unit").is_none());
        assert_eq!(
            sanitized.get("config"),
            Some(&serde_json::json!({
                "warningThreshold": 30,
                "variant": "compact",
                "dangerThreshold": 35,
                "unit": "°C"
            }))
        );
    }
}

/// Wire-contract tests: the exact JSON the API emits must match what the
/// frontend `fromDashboardDTO` (web/src/store/persistence/types.ts) parses,
/// and the JSON the frontend `toDashboardDTO` sends must parse back. Field
/// drift here breaks the dashboard UI SILENTLY (the TS converter drops
/// unknown/renamed keys without error), which is why every key is pinned.
#[cfg(test)]
mod dto_contract_tests {
    use super::*;

    fn sample_component() -> DashboardComponent {
        DashboardComponent {
            id: "comp-1".into(),
            component_type: "metric-card".into(),
            position: ComponentPosition {
                x: 0,
                y: 0,
                w: 4,
                h: 3,
                min_w: Some(2),
                min_h: None,
                max_w: None,
                max_h: Some(8),
            },
            title: Some("Temperature".into()),
            data_source: Some(serde_json::json!({"deviceId": "d1"})),
            display: None,
            config: Some(serde_json::json!({"unit": "°C"})),
            actions: None,
        }
    }

    fn sample_dashboard() -> Dashboard {
        Dashboard {
            id: "dash-1".into(),
            name: "Home".into(),
            description: None,
            layout: DashboardLayout::default(),
            components: vec![sample_component()],
            created_at: 1_700_000_000,
            updated_at: 1_700_000_001,
            is_default: Some(true),
            sort_order: Some(2),
            settings: Some(DashboardSettingsDTO {
                default_time_window: Some("last_24hours".into()),
                density: Some("normal".into()),
                refresh_interval: Some(30),
                theme_override: Some("auto".into()),
            }),
        }
    }

    /// The component emits `type` (NOT `component_type`) and snake_case
    /// position min/max keys — exactly what `positionFromDTO` reads.
    #[test]
    fn component_wire_keys_match_frontend_contract() {
        let json = serde_json::to_value(sample_component()).unwrap();
        let obj = json.as_object().unwrap();

        assert_eq!(
            obj.keys()
                .cloned()
                .collect::<std::collections::BTreeSet<_>>(),
            ["id", "type", "position", "title", "data_source", "config"]
                .into_iter()
                .map(str::to_string)
                .collect::<std::collections::BTreeSet<_>>(),
            "exact component key set drifted — frontend silently drops unknown/renamed keys"
        );
        assert_eq!(
            obj["type"], "metric-card",
            "must emit `type`, not `component_type`"
        );

        let pos = obj["position"].as_object().unwrap();
        assert_eq!(
            pos.keys()
                .cloned()
                .collect::<std::collections::BTreeSet<_>>(),
            ["x", "y", "w", "h", "min_w", "max_h"]
                .into_iter()
                .map(str::to_string)
                .collect::<std::collections::BTreeSet<_>>()
        );
        assert_eq!(pos["min_w"], 2);
        assert_eq!(pos["max_h"], 8);
    }

    /// Dashboard level is snake_case (`created_at`, `is_default`,
    /// `sort_order`), `rows` carries the "auto"-or-number duality.
    #[test]
    fn dashboard_wire_keys_match_frontend_contract() {
        let json = serde_json::to_value(sample_dashboard()).unwrap();
        let obj = json.as_object().unwrap();

        assert_eq!(
            obj.keys()
                .cloned()
                .collect::<std::collections::BTreeSet<_>>(),
            [
                "id",
                "name",
                "layout",
                "components",
                "created_at",
                "updated_at",
                "is_default",
                "sort_order",
                "settings"
            ]
            .into_iter()
            .map(str::to_string)
            .collect::<std::collections::BTreeSet<_>>()
        );
        assert_eq!(obj["created_at"], 1_700_000_000);
        assert_eq!(obj["is_default"], true);
        assert_eq!(obj["sort_order"], 2);

        // Layout contract: columns + rows ("auto" string OR number) +
        // all four breakpoints present — the TS interface requires all.
        let layout = obj["layout"].as_object().unwrap();
        assert_eq!(layout["rows"], "auto");
        let bps = layout["breakpoints"].as_object().unwrap();
        assert_eq!(
            bps.keys()
                .cloned()
                .collect::<std::collections::BTreeSet<_>>(),
            ["lg", "md", "sm", "xs"]
                .into_iter()
                .map(str::to_string)
                .collect::<std::collections::BTreeSet<_>>()
        );
    }

    /// The frontend's `toDashboardDTO` payload must round-trip into the
    /// create request — including `type` for component_type and a numeric
    /// `rows` variant.
    #[test]
    fn create_request_parses_frontend_payload() {
        let payload = serde_json::json!({
            "name": "From UI",
            "layout": {
                "columns": 12,
                "rows": 8,
                "breakpoints": {"lg": 1200, "md": 996, "sm": 768, "xs": 480}
            },
            "components": [{
                "id": "c-ui",
                "type": "chart",
                "position": {"x": 1, "y": 2, "w": 3, "h": 4},
                "title": "Chart",
                "data_source": {"deviceId": "d2", "metric": "temp"}
            }]
        });
        let req: CreateDashboardRequest = serde_json::from_value(payload).unwrap();
        assert_eq!(req.name, "From UI");
        assert!(matches!(req.layout.rows, RowsValue::Number(8)));
        assert_eq!(req.components.len(), 1);
        assert_eq!(req.components[0]["type"], "chart");
        assert!(req.components[0].get("data_source").is_some());
    }

    /// Wire input contract: `type` is THE accepted spelling. Note that the
    /// Rust field name `component_type` is NOT accepted — `rename = "type"`
    /// fully replaces the original name (an alias of the same value adds
    /// nothing). Persisted rows never hit this path (storage converts via
    /// the stored_to_api mappers, not serde), and the frontend/CLI only
    /// emit `type`, so the single spelling is correct — this test pins it
    /// so nobody "fixes" the rename without updating the frontend.
    #[test]
    fn deserialization_accepts_type_and_rejects_rust_field_name() {
        let rust_spelling = serde_json::json!({
            "id": "dash-old",
            "name": "Legacy",
            "layout": {
                "columns": 12, "rows": "auto",
                "breakpoints": {"lg": 1200, "md": 996, "sm": 768, "xs": 480}
            },
            "components": [{
                "id": "c1",
                "component_type": "metric-card",
                "position": {"x": 0, "y": 0, "w": 4, "h": 3}
            }],
            "created_at": 1,
            "updated_at": 2
        });
        let err = serde_json::from_value::<Dashboard>(rust_spelling).unwrap_err();
        assert!(
            err.to_string().contains("type"),
            "rejecting the Rust spelling must point at `type`, got: {err}"
        );

        let modern = serde_json::json!({
            "id": "dash-new",
            "name": "Modern",
            "layout": {
                "columns": 12, "rows": "auto",
                "breakpoints": {"lg": 1200, "md": 996, "sm": 768, "xs": 480}
            },
            "components": [{
                "id": "c1",
                "type": "metric-card",
                "position": {"x": 0, "y": 0, "w": 4, "h": 3}
            }],
            "created_at": 1,
            "updated_at": 2
        });
        let dash: Dashboard = serde_json::from_value(modern).unwrap();
        assert_eq!(dash.components[0].component_type, "metric-card");
    }

    /// The list response envelope: `dashboards` + `count`, with pagination
    /// keys only when present — the frontend reads `dashboards` by name.
    #[test]
    fn list_response_envelope_shape() {
        let resp = DashboardsResponse {
            dashboards: vec![sample_dashboard()],
            count: 1,
            total: None,
            limit: None,
            offset: None,
        };
        let json = serde_json::to_value(resp).unwrap();
        assert_eq!(
            json.as_object()
                .unwrap()
                .keys()
                .cloned()
                .collect::<std::collections::BTreeSet<_>>(),
            ["dashboards", "count"]
                .into_iter()
                .map(str::to_string)
                .collect::<std::collections::BTreeSet<_>>()
        );
        assert!(json["dashboards"].is_array());
    }

    #[test]
    fn normalize_component_json_hoists_camel_datasource_and_aliases() {
        let mut comp = serde_json::json!({
            "id": "c1",
            "type": "line-chart",
            "title": "Temp Trend",
            "dataSource": {
                "device_id": "sensor-01",
                "metric": "temperature"
            }
        });
        normalize_component_json(&mut comp);
        let ds = comp.get("data_source").expect("data_source hoisted");
        assert_eq!(ds["type"], "telemetry");
        assert_eq!(ds["sourceId"], "sensor-01");
        assert_eq!(ds["metricId"], "temperature");
        assert_eq!(ds["property"], "temperature");

        // Shorthand top-level deviceId + metric also constructs telemetry data_source
        let mut shorthand = serde_json::json!({
            "id": "c2",
            "type": "value-card",
            "deviceId": "sensor-02",
            "metric": "humidity"
        });
        normalize_component_json(&mut shorthand);
        let ds2 = shorthand.get("data_source").expect("shorthand data_source");
        assert_eq!(ds2["type"], "telemetry");
        assert_eq!(ds2["source"], "device");
        assert_eq!(ds2["sourceId"], "sensor-02");
        assert_eq!(ds2["id"], "sensor-02");
        assert_eq!(ds2["property"], "humidity");
        assert_eq!(ds2["metricId"], "humidity");
        assert_eq!(ds2["field"], "humidity");
        assert_eq!(ds2["mode"], "latest");

        // Mistaken type="device" with metric on image-display upgrades to telemetry
        let mut img_comp = serde_json::json!({
            "id": "c3",
            "type": "image-display",
            "data_source": {
                "type": "device",
                "sourceId": "9999",
                "property": "values.image"
            }
        });
        normalize_component_json(&mut img_comp);
        let ds3 = img_comp.get("data_source").expect("image data_source");
        assert_eq!(ds3["type"], "telemetry");
        assert_eq!(ds3["source"], "device");
        assert_eq!(ds3["metricId"], "values.image");
        assert_eq!(ds3["field"], "values.image");
        assert!(comp.get("dataSource").is_none());
        assert!(shorthand.get("deviceId").is_none());
        assert!(shorthand.get("metric").is_none());
    }

    #[test]
    fn reject_unknown_component_fields_fails_loud_and_accepts_canonical_shapes() {
        for (bad, expected_type) in [
            (
                serde_json::json!({
                    "id": "plan",
                    "type": "markdown-display",
                    "title": "Plan",
                    "content": "## hello"
                }),
                "markdown-display",
            ),
            (
                serde_json::json!({
                    "id": "frame",
                    "type": "web-display",
                    "url": "https://example.com"
                }),
                "web-display",
            ),
            (
                serde_json::json!({
                    "id": "card",
                    "type": "value-card",
                    "min": 0,
                    "unit": "C"
                }),
                "value-card",
            ),
            (
                serde_json::json!({
                    "id": "orphan",
                    "type": "value-card",
                    "metric": "temperature"
                }),
                "value-card",
            ),
            (
                serde_json::json!({
                    "id": "missing-type",
                    "content": "## hello"
                }),
                "<type>",
            ),
        ] {
            let mut v = bad.clone();
            normalize_component_json(&mut v);
            let err = reject_unknown_component_fields(&v, 0)
                .expect_err(&format!("expected unknown field error for {bad}"));
            assert!(
                err.contains("config"),
                "error should direct caller to config: {err}"
            );
            let expected_cmd = format!("neomind widget get {expected_type}");
            assert!(
                err.contains(&expected_cmd),
                "error should suggest `{expected_cmd}`: {err}"
            );
        }

        // All 8 allowed keys pass
        let full = serde_json::json!({
            "id": "ok-1",
            "type": "value-card",
            "position": {"x": 0, "y": 0, "w": 4, "h": 2},
            "title": "Temp",
            "data_source": {"type": "telemetry", "sourceId": "d1", "property": "temp"},
            "display": {"unit": "°C"},
            "config": {"showTrend": true},
            "actions": [{"type": "navigate", "path": "/devices/d1"}]
        });
        reject_unknown_component_fields(&full, 0).expect("canonical 8 keys pass");

        // Shorthand deviceId + metric and camelCase dataSource pass after normalization
        for ok_case in [
            serde_json::json!({
                "id": "ok-ds",
                "type": "line-chart",
                "dataSource": {"device_id": "d1", "metric": "temp"}
            }),
            serde_json::json!({
                "id": "ok-short",
                "type": "value-card",
                "deviceId": "d1",
                "metric": "humidity"
            }),
        ] {
            let mut v = ok_case;
            normalize_component_json(&mut v);
            reject_unknown_component_fields(&v, 0).expect("normalized shape passes");
        }

        // Every built-in dashboard template component passes normalization + field check
        for tpl in neomind_storage::dashboards::default_templates() {
            for (idx, comp) in tpl.components.iter().enumerate() {
                let mut v = comp.clone();
                normalize_component_json(&mut v);
                reject_unknown_component_fields(&v, idx).unwrap_or_else(|e| {
                    panic!("template '{}' component[{idx}] failed: {e}", tpl.id)
                });
            }
        }
    }

    #[test]
    fn auto_layout_balances_fresh_dashboard_rows_and_prevents_overlaps() {
        let mk = |id: &str, ct: &str| -> (StoredComponent, bool) {
            (
                StoredComponent {
                    id: id.into(),
                    component_type: ct.into(),
                    position: neomind_storage::dashboards::ComponentPosition {
                        x: 0,
                        y: 0,
                        w: 6,
                        h: 4,
                        min_w: None,
                        min_h: None,
                        max_w: None,
                        max_h: None,
                    },
                    title: Some(id.into()),
                    data_source: None,
                    display: None,
                    config: None,
                    actions: None,
                },
                false,
            )
        };
        // Mix charts before KPIs — auto-layout should put 3 compact KPIs balanced (4+4+4, h=1) on row 0,
        // then 1 full-width chart (w=12, h=4) on row 1.
        let mut batch = vec![
            mk("chart1", "line-chart"),
            mk("kpi1", "value-card"),
            mk("kpi2", "value-card"),
            mk("kpi3", "led-indicator"),
        ];
        auto_layout_components(&[], &mut batch, 12);
        // First 3 items are KPIs at y=0, widths 4+4+4 = 12, compact height h=1
        assert_eq!(batch[0].0.position.y, 0);
        assert_eq!(batch[0].0.position.x, 0);
        assert_eq!(batch[0].0.position.w, 4);
        assert_eq!(batch[0].0.position.h, 1);
        assert_eq!(batch[1].0.position.x, 4);
        assert_eq!(batch[1].0.position.w, 4);
        assert_eq!(batch[2].0.position.x, 8);
        assert_eq!(batch[2].0.position.w, 4);
        // Chart sits cleanly below at y=1, full width 12
        assert_eq!(batch[3].0.id, "chart1");
        assert_eq!(batch[3].0.position.y, 1);
        assert_eq!(batch[3].0.position.x, 0);
        assert_eq!(batch[3].0.position.w, 12);
        assert_eq!(batch[3].0.position.h, 4);

        // Appending an overlapping explicit component relocates it without collision
        let existing: Vec<StoredComponent> = batch.into_iter().map(|(c, _)| c).collect();
        let mut colliding = vec![(
            StoredComponent {
                id: "extra".into(),
                component_type: "value-card".into(),
                position: neomind_storage::dashboards::ComponentPosition {
                    x: 0,
                    y: 0,
                    w: 4,
                    h: 2,
                    min_w: None,
                    min_h: None,
                    max_w: None,
                    max_h: None,
                },
                title: None,
                data_source: None,
                display: None,
                config: None,
                actions: None,
            },
            true,
        )];
        auto_layout_components(&existing, &mut colliding, 12);
        assert_eq!(colliding[0].0.position.y, 5);
    }

    #[test]
    fn normalize_single_data_source_handles_system_and_legacy_aliases() {
        let mut legacy = serde_json::json!({ "systemMetric": "used_memory" });
        normalize_single_data_source(legacy.as_object_mut().unwrap(), "value-card");
        assert_eq!(legacy["source"], "system");
        assert_eq!(legacy["id"], "host");
        assert_eq!(legacy["type"], "system");
        assert_eq!(legacy["metricId"], "used_memory_gb");
        assert_eq!(legacy["property"], "used_memory_gb");
        assert_eq!(legacy["mode"], "latest");

        let mut neomind_chart = serde_json::json!({
            "source": "system",
            "property": "uptime"
        });
        normalize_single_data_source(neomind_chart.as_object_mut().unwrap(), "line-chart");
        assert_eq!(neomind_chart["id"], "neomind");
        assert_eq!(neomind_chart["metricId"], "uptime_secs");
        assert_eq!(neomind_chart["mode"], "timeseries");

        let mut dev_card = serde_json::json!({
            "type": "device",
            "sourceId": "sensor-1",
            "metric": "temp"
        });
        normalize_single_data_source(dev_card.as_object_mut().unwrap(), "device-card");
        assert_eq!(dev_card["type"], "device");

        let mut gauge_sys = serde_json::json!({
            "source": "system",
            "property": "cpu_usage"
        });
        normalize_single_data_source(gauge_sys.as_object_mut().unwrap(), "gauge");
        assert_eq!(gauge_sys["source"], "system");
        assert_eq!(gauge_sys["id"], "host");
        assert_eq!(gauge_sys["metricId"], "cpu_usage");
        assert_eq!(gauge_sys["mode"], "latest");

        let mut kpi_dev = serde_json::json!({
            "deviceId": "dev-1",
            "metric": "humidity"
        });
        normalize_single_data_source(kpi_dev.as_object_mut().unwrap(), "kpi-group");
        assert_eq!(kpi_dev["source"], "device");
        assert_eq!(kpi_dev["id"], "dev-1");
        assert_eq!(kpi_dev["metricId"], "humidity");
        assert_eq!(kpi_dev["mode"], "latest");
    }

    #[test]
    fn share_proxy_allows_stats_system_and_redacts_data_dir_path() {
        assert!(is_share_proxy_path_allowed("stats/system"));
        assert!(is_share_proxy_path_allowed("system/network-info"));
        assert!(is_share_proxy_path_allowed("health/ready"));
        assert!(!is_share_proxy_path_allowed("stats/devices"));
        assert!(!is_share_proxy_path_allowed("stats/system/extra"));
        assert!(!is_share_proxy_path_allowed("system/network-info/extra"));
        assert!(!is_share_proxy_path_allowed("health/ready/extra"));

        let mut payload = serde_json::json!({
            "success": true,
            "data": {
                "cpu_usage": 25.0,
                "data_dir": { "path": "/Users/alice/.neomind/data", "bytes": 1024 },
                "process": { "pid": 4242, "cpu_percent": 1.5 },
                "networks": [{ "name": "eth0", "ip": "10.0.0.5", "mac": "aa:bb:cc:dd:ee:ff", "rx_bytes": 100 }],
                "disks": [{ "name": "/dev/sda1", "mount": "/var/lib/neomind", "mount_point": "/var/lib/neomind", "total": 1000, "used": 420, "available": 580 }],
                "stats": {
                    "system": {
                        "data_dir": { "path": "/Users/alice/.neomind/data", "bytes": 1024 },
                        "process": { "pid": 4242, "cpu_percent": 1.5 },
                        "networks": [{ "name": "eth0", "ip": "10.0.0.5", "mac": "aa:bb:cc:dd:ee:ff", "rx_bytes": 100 }],
                        "disks": [{ "name": "/dev/sda1", "mount": "/", "mount_point": "/var/lib/neomind", "total": 1000, "used": 420, "available": 580 }]
                    }
                }
            }
        });
        super::redact_share_proxy_payload(&mut payload, false, false, true);
        assert!(payload["data"]["data_dir"].get("path").is_none());
        assert_eq!(payload["data"]["data_dir"]["bytes"], 1024);
        assert!(payload["data"]["process"].get("pid").is_none());
        assert_eq!(payload["data"]["process"]["cpu_percent"], 1.5);
        assert!(payload["data"]["networks"][0].get("ip").is_none());
        assert!(payload["data"]["networks"][0].get("mac").is_none());
        assert_eq!(payload["data"]["networks"][0]["rx_bytes"], 100);
        assert!(payload["data"]["disks"][0].get("name").is_none());
        assert!(payload["data"]["disks"][0].get("mount").is_none());
        assert!(payload["data"]["disks"][0].get("mount_point").is_none());
        assert_eq!(payload["data"]["disks"][0]["total"], 1000);
        assert_eq!(payload["data"]["disks"][0]["used"], 420);
        assert_eq!(payload["data"]["disks"][0]["available"], 580);
        assert!(
            payload["data"]["stats"]["system"]["data_dir"]
                .get("path")
                .is_none()
        );
        assert!(
            payload["data"]["stats"]["system"]["process"]
                .get("pid")
                .is_none()
        );
        assert!(
            payload["data"]["stats"]["system"]["networks"][0]
                .get("ip")
                .is_none()
        );
        assert!(
            payload["data"]["stats"]["system"]["networks"][0]
                .get("mac")
                .is_none()
        );
        assert!(
            payload["data"]["stats"]["system"]["disks"][0]
                .get("name")
                .is_none()
        );
        assert!(
            payload["data"]["stats"]["system"]["disks"][0]
                .get("mount")
                .is_none()
        );
        assert!(
            payload["data"]["stats"]["system"]["disks"][0]
                .get("mount_point")
                .is_none()
        );
    }

    #[test]
    fn resolve_builtin_template_supports_system_health_and_overview_alias() {
        let sys = super::resolve_builtin_template("system-health").expect("system-health template");
        assert_eq!(sys.components.len(), 25);
        let overview = super::resolve_builtin_template("overview").expect("overview alias");
        assert_eq!(overview.id, "system-health");
        assert!(super::resolve_builtin_template("iot-overview").is_none());
        assert!(super::resolve_builtin_template("blank").is_some());

        // Regression check: auto_layout_components preserves the exact 25-component 12x17 mosaic
        // including compact h=1 rows (row 0, row 1, row 5), w=2 GPU/Memory donut, and w=3 KPI/Table column.
        let req_components = super::template_components_to_create(sys).expect("convert template");
        let mut staged: Vec<_> = req_components
            .iter()
            .map(super::api_to_stored_component)
            .collect();
        super::auto_layout_components(&[], &mut staged, 12);

        assert_eq!(staged[0].0.id, "sys-clock");
        assert_eq!(
            (
                staged[0].0.position.x,
                staged[0].0.position.y,
                staged[0].0.position.w,
                staged[0].0.position.h
            ),
            (0, 0, 12, 1)
        );
        // Row 1 compact h=1 tiles preserved
        assert_eq!(staged[1].0.id, "sys-llm-status");
        assert_eq!((staged[1].0.position.y, staged[1].0.position.h), (1, 1));
        assert_eq!(staged[6].0.id, "sys-disk-bar");
        assert_eq!(
            (
                staged[6].0.position.x,
                staged[6].0.position.y,
                staged[6].0.position.w,
                staged[6].0.position.h
            ),
            (10, 1, 2, 1)
        );
        // Row 2 gauges + donut (w=2)
        assert_eq!(staged[7].0.id, "sys-cpu-gauge");
        assert_eq!(staged[7].0.position.y, 2);
        assert_eq!(staged[11].0.id, "sys-mem-donut");
        assert_eq!(
            (
                staged[11].0.position.x,
                staged[11].0.position.y,
                staged[11].0.position.w,
                staged[11].0.position.h
            ),
            (10, 2, 2, 3)
        );
        // Row 5 connectivity strip (h=1)
        assert_eq!(staged[12].0.id, "sys-lan-status");
        assert_eq!((staged[12].0.position.y, staged[12].0.position.h), (5, 1));
        // Row 6..16 mosaic
        assert_eq!(staged[16].0.id, "sys-runtime-kpis");
        assert_eq!(
            (
                staged[16].0.position.x,
                staged[16].0.position.y,
                staged[16].0.position.w
            ),
            (0, 6, 3)
        );
        assert_eq!(staged[24].0.id, "sys-net-trend");
        assert_eq!(
            (
                staged[24].0.position.x,
                staged[24].0.position.y,
                staged[24].0.position.w,
                staged[24].0.position.h
            ),
            (0, 13, 8, 4)
        );
    }

    #[test]
    fn widget_grid_defaults_and_neomind_scope_match_frontend_parity() {
        assert_eq!(super::widget_grid_defaults("value-card"), (2, 1, 2, 1));
        assert_eq!(super::widget_grid_defaults("led-indicator"), (2, 1, 1, 1));
        assert_eq!(super::widget_grid_defaults("progress-bar"), (4, 1, 2, 1));
        assert_eq!(super::widget_grid_defaults("kpi-group"), (6, 2, 2, 2));
        assert_eq!(super::widget_grid_defaults("image-display"), (4, 3, 2, 2));
        assert_eq!(
            super::widget_grid_defaults("markdown-display"),
            (4, 3, 2, 2)
        );
        assert_eq!(super::widget_grid_defaults("map-display"), (6, 4, 4, 3));

        for metric in [
            "llm_status",
            "llm_active_backend",
            "mqtt_status",
            "database_status",
            "agents_total",
            "services_summary_md",
            "host_summary_md",
            "process_threads",
        ] {
            let mut ds = serde_json::json!({ "source": "system", "field": metric });
            super::normalize_single_data_source(ds.as_object_mut().unwrap(), "value-card");
            assert_eq!(
                ds["id"], "neomind",
                "metric {} should default to neomind scope",
                metric
            );
        }
    }

    #[test]
    fn normalize_dashboard_name_matches_hyphens_underscores_and_case() {
        assert_eq!(
            super::normalize_dashboard_name("Greenhouse-Canopy-Board"),
            super::normalize_dashboard_name("Greenhouse Canopy Board")
        );
        assert_eq!(
            super::normalize_dashboard_name("  factory_100__overview "),
            "factory 100 overview"
        );
    }

    #[test]
    fn validate_builtin_component_patch_warns_on_unknown_and_bad_enum() {
        // 1. Nested fill.color on line-chart should warn and point at config.color.
        let bad_color = serde_json::json!({
            "config": { "fill": { "color": "green" } }
        });
        let warnings =
            super::validate_builtin_component_patch("line-chart", bad_color.as_object().unwrap());
        assert_eq!(warnings.len(), 1, "expected 1 warning: {warnings:?}");
        assert!(warnings[0].contains("config.fill"), "{}", warnings[0]);
        assert!(warnings[0].contains("config.color"), "{}", warnings[0]);

        // 2. Valid line-chart color patch produces zero warnings.
        let ok_color = serde_json::json!({
            "config": { "color": "#22c55e", "smooth": true }
        });
        assert!(
            super::validate_builtin_component_patch("line-chart", ok_color.as_object().unwrap())
                .is_empty()
        );

        // 3. Invalid enum value on clock-banner.variant warns with allowed values.
        let bad_enum = serde_json::json!({
            "config": { "variant": "hero" }
        });
        let enum_warnings =
            super::validate_builtin_component_patch("clock-banner", bad_enum.as_object().unwrap());
        assert_eq!(enum_warnings.len(), 1, "{enum_warnings:?}");
        assert!(
            enum_warnings[0].contains("centered"),
            "{}",
            enum_warnings[0]
        );

        // 4. Unknown third-party widget types are skipped (no false positives).
        let custom_patch = serde_json::json!({
            "config": { "arbitraryCustomField": 42 }
        });
        assert!(
            super::validate_builtin_component_patch(
                "my-community-widget",
                custom_patch.as_object().unwrap()
            )
            .is_empty()
        );

        // 5. Legacy/static props supported by frontend produce zero warnings.
        assert!(
            super::validate_builtin_component_patch(
                "map-display",
                serde_json::json!({ "config": { "markers": [] } })
                    .as_object()
                    .unwrap()
            )
            .is_empty()
        );
        assert!(
            super::validate_builtin_component_patch(
                "custom-layer",
                serde_json::json!({ "config": { "items": [] } })
                    .as_object()
                    .unwrap()
            )
            .is_empty()
        );
        assert!(
            super::validate_builtin_component_patch(
                "kpi-group",
                serde_json::json!({ "config": { "columns": "1" } })
                    .as_object()
                    .unwrap()
            )
            .is_empty()
        );
    }

    #[tokio::test]
    async fn update_component_handler_clears_shadowed_display_and_returns_warnings() {
        use axum::Json;
        use axum::extract::{Path, State};

        let state = ServerState::new_for_testing().await;
        let dash = neomind_storage::dashboards::Dashboard {
            id: "dash-shadow-test".into(),
            name: "Shadow Test".into(),
            description: None,
            layout: neomind_storage::dashboards::DashboardLayout::default_layout(),
            components: vec![neomind_storage::dashboards::DashboardComponent {
                id: "trend-1".into(),
                component_type: "line-chart".into(),
                position: neomind_storage::dashboards::ComponentPosition {
                    x: 0,
                    y: 0,
                    w: 6,
                    h: 4,
                    min_w: None,
                    min_h: None,
                    max_w: None,
                    max_h: None,
                },
                title: Some("Trend".into()),
                data_source: None,
                display: Some(serde_json::json!({ "color": "#a170eb", "showGrid": true })),
                config: Some(serde_json::json!({ "smooth": true })),
                actions: None,
            }],
            created_at: 1,
            updated_at: 1,
            is_default: Some(false),
            sort_order: Some(0),
            settings: None,
        };
        state.dashboard_store.save(&dash).unwrap();

        let Json(resp) = super::update_component_handler(
            State(state),
            Path(("dash-shadow-test".into(), "trend-1".into())),
            Json(super::UpdateComponentRequest {
                set: Some(serde_json::json!({
                    "config": { "color": "#22c55e", "fill": { "color": "green" } }
                })),
            }),
        )
        .await
        .expect("update_component_handler should succeed");

        let data = &resp.data.unwrap();
        let comp = &data["component"];
        assert_eq!(comp["config"]["color"], "#22c55e");
        // Legacy display.color was shadowed by config.color and must be cleared,
        // while untouched display.showGrid stays intact.
        assert!(
            comp["display"].get("color").is_none(),
            "{}",
            comp["display"]
        );
        assert_eq!(comp["display"]["showGrid"], true);

        let warnings = data["warnings"].as_array().unwrap();
        assert_eq!(warnings.len(), 1, "{warnings:?}");
        assert!(warnings[0].as_str().unwrap().contains("config.fill"));
    }
}

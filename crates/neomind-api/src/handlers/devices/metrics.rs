//! Device metric queries and commands.

use axum::{
    Json,
    extract::{Path, State},
};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use serde::Deserialize;
use serde_json::json;

use neomind_devices::{DataPoint, MetricValue};

use super::models::SendCommandRequest;
use crate::automation::metric_publish;
use crate::handlers::{
    ServerState,
    common::{HandlerResult, ok},
};
use crate::models::ErrorResponse;

/// Send a command to a device.
/// Uses new DeviceService for command sending
#[utoipa::path(
    post,
    path = "/api/devices/{id}/command/{command}",
    tag = "telemetry",
    params(
        ("id" = String, Path, description = "Device id"),
        ("command" = String, Path, description = "Command name (see device detail commands)"),
    ),
    request_body = serde_json::Value,
    responses(
        (status = 200, description = "Command dispatched"),
        (status = 404, description = "Unknown device or command"),
    )
)]
pub async fn send_command_handler(
    State(state): State<ServerState>,
    Path((device_id, command)): Path<(String, String)>,
    Json(req): Json<SendCommandRequest>,
) -> HandlerResult<serde_json::Value> {
    // Shared preflight with schema feedback: a wrong command name lists the
    // template's commands, wrong params return the offending command's
    // schema (types/required/allowed_values/min/max/default/unit) in `hint`,
    // which the CLI appends to error output — every caller (HTTP, CLI, chat
    // via shell) gets the same corrective loop. DeviceService validation
    // remains the authority below.
    if let Some(config) = state.devices.service.get_device(&device_id)
        && let Some(template) = state.devices.service.get_template(&config.device_type)
    {
        let catalog = neomind_devices::command_validation::catalog_from_template(&template);
        if let Err(pf) =
            neomind_devices::command_validation::preflight(&catalog, &command, &req.params)
        {
            let mut err =
                ErrorResponse::bad_request(format!("Failed to send command: {}", pf.message));
            err.hint = pf.hint;
            return Err(err);
        }
    }

    // Use DeviceService.send_command which accepts HashMap<String, serde_json::Value>
    let (_value, delivery) = state
        .devices
        .service
        .send_command_reported(&device_id, &command, req.params)
        .await
        .map_err(|e| ErrorResponse::bad_request(format!("Failed to send command: {:?}", e)))?;

    ok(json!({
        "device_id": device_id,
        "command": command,
        "sent": true,
        "delivery": serde_json::to_value(&delivery).unwrap_or(serde_json::Value::Null),
        "delivery_note": delivery.describe(),
    }))
}

/// Convert MetricValue to JSON value.
pub fn value_to_json(value: &MetricValue) -> serde_json::Value {
    match value {
        MetricValue::Integer(v) => json!(v),
        MetricValue::Float(v) => json!(v),
        MetricValue::String(v) => json!(v),
        MetricValue::Boolean(v) => json!(v),
        // Encode binary data as base64 string for frontend image detection
        MetricValue::Binary(v) => json!(STANDARD.encode(v)),
        MetricValue::Array(arr) => {
            let json_arr: Vec<serde_json::Value> = arr
                .iter()
                .map(|v| match v {
                    MetricValue::Integer(i) => json!(*i),
                    MetricValue::Float(f) => json!(*f),
                    MetricValue::String(s) => json!(s),
                    MetricValue::Boolean(b) => json!(*b),
                    MetricValue::Null => json!(null),
                    MetricValue::Array(_) | MetricValue::Binary(_) => json!(null),
                })
                .collect();
            json!(json_arr)
        }
        MetricValue::Null => json!(null),
    }
}

/// Provenance metadata extracted from a telemetry `DataPoint`.
#[derive(Debug, Default, Clone)]
pub(crate) struct PointProvenance {
    pub source: Option<String>,
    pub source_agent_id: Option<String>,
    pub source_agent_name: Option<String>,
    pub unit: Option<String>,
}

impl PointProvenance {
    pub(crate) fn is_ai(&self) -> bool {
        self.source.as_deref() == Some("ai") || self.source_agent_id.is_some()
    }

    pub(crate) fn is_virtual(&self) -> bool {
        self.is_ai() || self.source.as_deref() == Some("virtual")
    }
}

pub(crate) fn extract_point_provenance(metadata: Option<&serde_json::Value>) -> PointProvenance {
    let Some(meta) = metadata.and_then(|v| v.as_object()) else {
        return PointProvenance::default();
    };
    let source = meta
        .get("source")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let is_explicit_virtual = source.as_deref() == Some("virtual");
    let source_agent_id = meta
        .get("agent_id")
        .or_else(|| {
            if is_explicit_virtual {
                None
            } else {
                meta.get("source_id")
            }
        })
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let source_agent_name = meta
        .get("agent_name")
        .or_else(|| {
            if is_explicit_virtual {
                None
            } else {
                meta.get("source_name")
            }
        })
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let unit = meta
        .get("unit")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    PointProvenance {
        source: if source.is_none() && source_agent_id.is_some() {
            Some("ai".to_string())
        } else {
            source
        },
        source_agent_id,
        source_agent_name,
        unit,
    }
}

pub(crate) fn infer_metric_data_type(value: &MetricValue) -> &'static str {
    match value {
        MetricValue::Integer(_) => "integer",
        MetricValue::Float(_) => "float",
        MetricValue::Boolean(_) => "boolean",
        MetricValue::Binary(_) => "binary",
        MetricValue::Array(_) => "array",
        MetricValue::String(_) | MetricValue::Null => "string",
    }
}

/// Single timestamped batch entry inside [`WriteMetricRequest::points`].
#[derive(utoipa::ToSchema, Debug, Clone, Deserialize)]
pub struct WriteMetricPoint {
    /// Timestamp in milliseconds (or 10-digit Unix seconds; defaults to parent `timestamp` or now).
    #[serde(default)]
    pub timestamp: Option<i64>,
    /// Batch metric map `{metric: value}` (or webhook envelope `{"data": {...}}`).
    pub data: serde_json::Value,
}

/// Request body for writing one or a batch of metric data points.
#[derive(utoipa::ToSchema, Debug, Deserialize)]
pub struct WriteMetricRequest {
    /// Metric name (required for single-metric writes; mutually exclusive with `data` / `points`).
    #[serde(default)]
    pub metric: Option<String>,
    /// Value (number, string, boolean, or null) for single-metric writes.
    #[serde(default)]
    pub value: serde_json::Value,
    /// Batch metric map `{metric: value}` (or webhook envelope `{"data": {...}}`); mutually exclusive with `metric` / `points`.
    #[serde(default)]
    pub data: Option<serde_json::Value>,
    /// Multi-timestamp batch points for backfilling historical curves in one call; mutually exclusive with `metric` / `data`.
    #[serde(default)]
    pub points: Option<Vec<WriteMetricPoint>>,
    /// Timestamp in milliseconds (or 10-digit Unix seconds; defaults to now).
    pub timestamp: Option<i64>,
    /// Mark as virtual/derived metric (does not refresh device liveness or re-trigger event agents).
    #[serde(default)]
    pub is_virtual: Option<bool>,
    /// Optional origin tag (`"ai"` | `"virtual"`).
    #[serde(default)]
    pub source: Option<String>,
    /// Optional producer ID (e.g. AI agent ID).
    #[serde(default)]
    pub source_id: Option<String>,
    /// Optional producer display name (e.g. AI agent name).
    #[serde(default)]
    pub source_name: Option<String>,
    /// Optional display unit for newly defined metrics.
    #[serde(default)]
    pub unit: Option<String>,
}

const MAX_WRITE_METRIC_POINTS: usize = 500;

/// Normalize plausible 10-digit Unix second timestamps (`>= 1_000_000_000` and
/// `< 10_000_000_000`, years 2001–2286) into milliseconds so callers that pass
/// Unix seconds do not accidentally write timestamps in the year 1970.
fn normalize_timestamp_ms(ts: i64) -> i64 {
    if (1_000_000_000..10_000_000_000).contains(&ts) {
        ts.saturating_mul(1000)
    } else {
        ts
    }
}

fn validate_metric_value(
    metric_name: &str,
    val: &serde_json::Value,
    template_type: Option<&neomind_devices::MetricDataType>,
) -> Result<(), ErrorResponse> {
    if let Some(dtype) = template_type
        && matches!(
            dtype,
            neomind_devices::MetricDataType::Float
                | neomind_devices::MetricDataType::Integer
                | neomind_devices::MetricDataType::Boolean
        )
        && matches!(
            val,
            serde_json::Value::Array(_) | serde_json::Value::Object(_)
        )
    {
        return Err(ErrorResponse::bad_request(format!(
            "Metric '{metric_name}' expects a scalar value ({dtype:?}), got non-scalar JSON; pass one scalar value per timestamp point (for multi-point series, pass a 'points' array or a JSON array of timestamped objects to --data)."
        )));
    }
    Ok(())
}

fn validate_metric_name(raw: &str) -> Result<String, ErrorResponse> {
    let metric_name = raw.trim();
    if metric_name.is_empty()
        || metric_name == "_raw"
        || metric_name.chars().count() > 128
        || metric_name.chars().any(|c| c.is_control())
    {
        return Err(ErrorResponse::bad_request(
            "Invalid metric name: must be 1..=128 non-control characters and cannot be '_raw'",
        ));
    }
    Ok(metric_name.to_string())
}

fn extract_batch_entries(
    raw: &serde_json::Value,
) -> Result<Vec<(String, serde_json::Value)>, ErrorResponse> {
    let top = raw.as_object().ok_or_else(|| {
        ErrorResponse::bad_request(
            "Invalid 'data' payload: expected a JSON object of {metric: value}",
        )
    })?;
    let source_map = if let Some(inner) = top.get("data").and_then(|v| v.as_object()) {
        let is_webhook_envelope = top
            .keys()
            .all(|k| matches!(k.as_str(), "data" | "timestamp" | "quality"));
        if is_webhook_envelope { inner } else { top }
    } else {
        top
    };
    let mut entries = Vec::with_capacity(source_map.len());
    for (k, v) in source_map {
        let trimmed = k.trim();
        if trimmed == "_raw" {
            continue;
        }
        let metric_name = validate_metric_name(trimmed)?;
        entries.push((metric_name, v.clone()));
    }
    if entries.is_empty() {
        return Err(ErrorResponse::bad_request(
            "Invalid 'data' payload: object must contain at least one metric",
        ));
    }
    entries.sort_by(|a, b| a.0.cmp(&b.0));
    Ok(entries)
}

enum ResolvedMetricWrites {
    Single {
        metric: String,
        value: serde_json::Value,
        timestamp_ms: i64,
    },
    Batch {
        entries: Vec<(String, serde_json::Value)>,
        timestamp_ms: i64,
    },
    Points {
        writes: Vec<(i64, String, serde_json::Value)>,
        point_count: usize,
        metrics: Vec<String>,
        timestamps: Vec<i64>,
    },
}

fn resolve_metric_writes(
    req: &WriteMetricRequest,
    default_now_ms: i64,
) -> Result<ResolvedMetricWrites, ErrorResponse> {
    let has_metric = req.metric.as_deref().is_some_and(|s| !s.trim().is_empty());
    let has_data = req.data.is_some();
    let has_points = req.points.is_some();
    let mode_count = usize::from(has_metric) + usize::from(has_data) + usize::from(has_points);
    if mode_count > 1 {
        return Err(ErrorResponse::bad_request(
            "Specify only one of 'metric'+'value', 'data', or 'points'",
        ));
    }

    if let Some(ref points) = req.points {
        if points.is_empty() {
            return Err(ErrorResponse::bad_request(
                "Invalid 'points' payload: array must contain at least one point",
            ));
        }
        if points.len() > MAX_WRITE_METRIC_POINTS {
            return Err(ErrorResponse::bad_request(format!(
                "Too many points ({} > max {})",
                points.len(),
                MAX_WRITE_METRIC_POINTS
            )));
        }
        let mut writes = Vec::new();
        let mut metric_set = std::collections::BTreeSet::new();
        let mut ts_set = std::collections::BTreeSet::new();
        for pt in points {
            let ts_ms =
                normalize_timestamp_ms(pt.timestamp.or(req.timestamp).unwrap_or(default_now_ms));
            ts_set.insert(ts_ms);
            for (m, v) in extract_batch_entries(&pt.data)? {
                metric_set.insert(m.clone());
                writes.push((ts_ms, m, v));
            }
        }
        writes.sort_by_key(|(ts_ms, _, _)| *ts_ms);
        return Ok(ResolvedMetricWrites::Points {
            writes,
            point_count: points.len(),
            metrics: metric_set.into_iter().collect(),
            timestamps: ts_set.into_iter().collect(),
        });
    }

    let timestamp_ms = normalize_timestamp_ms(req.timestamp.unwrap_or(default_now_ms));
    if let Some(ref batch) = req.data {
        return Ok(ResolvedMetricWrites::Batch {
            entries: extract_batch_entries(batch)?,
            timestamp_ms,
        });
    }
    let metric = req.metric.as_deref().ok_or_else(|| {
        ErrorResponse::bad_request("Provide either 'metric'+'value', 'data', or 'points'")
    })?;
    let metric_name = validate_metric_name(metric)?;
    Ok(ResolvedMetricWrites::Single {
        metric: metric_name,
        value: req.value.clone(),
        timestamp_ms,
    })
}

/// Externalize base64 image payloads to `<data_dir>/images/...` on a blocking thread
/// so neither normal nor virtual telemetry writes bloat `telemetry.redb` or block Tokio workers.
async fn maybe_materialize_image_value(
    data_dir: std::path::PathBuf,
    device_id: String,
    metric_name: String,
    timestamp_secs: i64,
    metric_value: neomind_devices::mdl::MetricValue,
) -> neomind_devices::mdl::MetricValue {
    let is_b64 = match &metric_value {
        neomind_devices::mdl::MetricValue::String(s) => {
            neomind_devices::image_storage::looks_like_base64_image(s)
        }
        _ => false,
    };
    if !is_b64 {
        return metric_value;
    }
    let neomind_devices::mdl::MetricValue::String(raw) = &metric_value else {
        return metric_value;
    };
    let raw = raw.clone();
    let dev_for_log = device_id.clone();
    let met_for_log = metric_name.clone();
    match tokio::task::spawn_blocking(move || {
        let bytes = neomind_devices::image_storage::try_decode_base64_image(&raw)?;
        Some(neomind_devices::image_storage::save_image_binary(
            &device_id,
            &metric_name,
            timestamp_secs,
            &bytes,
            &data_dir,
        ))
    })
    .await
    {
        Ok(Some(Ok(url))) => neomind_devices::mdl::MetricValue::String(url),
        Ok(Some(Err(e))) => {
            tracing::warn!(
                device_id = %dev_for_log,
                metric = %met_for_log,
                error = %e,
                "Failed to externalize base64 image metric; keeping inline value"
            );
            metric_value
        }
        Ok(None) => metric_value,
        Err(e) => {
            tracing::warn!(
                device_id = %dev_for_log,
                metric = %met_for_log,
                error = %e,
                "Image externalization blocking task failed; keeping inline value"
            );
            metric_value
        }
    }
}

fn next_monotonic_epoch_millis() -> i64 {
    use std::sync::atomic::{AtomicI64, Ordering};
    static LAST_MS: AtomicI64 = AtomicI64::new(0);
    let now_ms = chrono::Utc::now().timestamp_millis();
    loop {
        let prev = LAST_MS.load(Ordering::Relaxed);
        let next = now_ms.max(prev.saturating_add(1));
        if LAST_MS
            .compare_exchange_weak(prev, next, Ordering::AcqRel, Ordering::Relaxed)
            .is_ok()
        {
            return next;
        }
    }
}

/// Write one or a batch of metric data points for a device.
///
/// POST /api/devices/:id/metrics
#[utoipa::path(
    post,
    path = "/api/devices/{id}/metrics",
    tag = "telemetry",
    params(("id" = String, Path, description = "Device id")),
    request_body = WriteMetricRequest,
    responses(
        (status = 200, description = "Single ({metric, value}), batch ({data: {...}}), or multi-timestamp ({points: [...]}) point(s) written, flushed, and non-virtual writes sync device online status"),
        (status = 400, description = "Invalid metric/value or conflicting metric/data/points fields"),
    )
)]
pub async fn write_metric_handler(
    Path(device_id): Path<String>,
    State(state): State<ServerState>,
    Json(req): Json<WriteMetricRequest>,
) -> HandlerResult<serde_json::Value> {
    let default_now_ms = next_monotonic_epoch_millis();
    let resolved = resolve_metric_writes(&req, default_now_ms)?;

    let template = state
        .devices
        .service
        .get_device(&device_id)
        .and_then(|cfg| state.devices.service.get_template(&cfg.device_type));

    struct NormalizedMetricPlan {
        is_batch: bool,
        is_points_batch: bool,
        point_count: usize,
        response_metrics: Vec<String>,
        response_timestamps: Vec<i64>,
        writes: Vec<(i64, String, serde_json::Value)>,
    }

    let NormalizedMetricPlan {
        is_batch,
        is_points_batch,
        point_count,
        response_metrics,
        response_timestamps,
        writes,
    } = match resolved {
        ResolvedMetricWrites::Single {
            metric,
            value,
            timestamp_ms,
        } => NormalizedMetricPlan {
            is_batch: false,
            is_points_batch: false,
            point_count: 1,
            response_metrics: vec![metric.clone()],
            response_timestamps: vec![timestamp_ms],
            writes: vec![(timestamp_ms, metric, value)],
        },
        ResolvedMetricWrites::Batch {
            entries,
            timestamp_ms,
        } => {
            let metrics: Vec<String> = entries.iter().map(|(m, _)| m.clone()).collect();
            let writes = entries
                .into_iter()
                .map(|(m, v)| (timestamp_ms, m, v))
                .collect();
            NormalizedMetricPlan {
                is_batch: true,
                is_points_batch: false,
                point_count: 1,
                response_metrics: metrics,
                response_timestamps: vec![timestamp_ms],
                writes,
            }
        }
        ResolvedMetricWrites::Points {
            writes,
            point_count,
            metrics,
            timestamps,
        } => NormalizedMetricPlan {
            is_batch: true,
            is_points_batch: true,
            point_count,
            response_metrics: metrics,
            response_timestamps: timestamps,
            writes,
        },
    };

    for (_, metric_name, val) in &writes {
        let dtype = template
            .as_ref()
            .and_then(|tpl| tpl.metrics.iter().find(|m| m.name == *metric_name))
            .map(|m| &m.data_type);
        validate_metric_value(metric_name, val, dtype)?;
    }

    let source_id = format!("device:{}", device_id);
    let source_tag = match req
        .source
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(s) => {
            let lower = s.to_ascii_lowercase();
            if lower != "ai" && lower != "virtual" {
                return Err(ErrorResponse::bad_request(
                    "Invalid source: must be 'ai' or 'virtual'",
                ));
            }
            Some(lower)
        }
        None => None,
    };
    let is_virtual_write = req.is_virtual == Some(true)
        || source_tag
            .as_deref()
            .is_some_and(|s| matches!(s, "ai" | "virtual"));

    if is_virtual_write {
        let mut meta = serde_json::Map::new();
        if let Some(ref src) = source_tag {
            meta.insert("source".into(), json!(src));
            if src == "ai" {
                if let Some(ref sid) = req.source_id {
                    meta.insert("agent_id".into(), json!(sid));
                }
                if let Some(ref sname) = req.source_name {
                    meta.insert("agent_name".into(), json!(sname));
                }
            }
        } else {
            meta.insert("source".into(), json!("virtual"));
        }
        if let Some(ref sid) = req.source_id {
            meta.insert("source_id".into(), json!(sid));
        }
        if let Some(ref sname) = req.source_name {
            meta.insert("source_name".into(), json!(sname));
        }
        if let Some(unit) = req.unit.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            meta.insert("unit".into(), json!(unit));
        }
        let meta_val = serde_json::Value::Object(meta);

        let total_written = writes.len();
        for (ts_ms, metric_name, val) in writes {
            // Image filenames and EventBus timestamps stay in seconds;
            // dual-band time-series storage keeps full millisecond precision.
            let timestamp_secs = neomind_storage::timestamp_to_secs(ts_ms);
            let metric_value = maybe_materialize_image_value(
                state.data_dir.clone(),
                device_id.clone(),
                metric_name.clone(),
                timestamp_secs,
                json_to_metric_value(&val),
            )
            .await;
            let core_value = metric_publish::devices_to_core(&metric_value);
            if let Some(bus) = &state.core.event_bus {
                let publisher = metric_publish::VirtualMetricPublisher {
                    event_bus: bus.clone(),
                    time_series: state.devices.telemetry.clone(),
                    value_provider: state.automation.value_provider.clone(),
                    rule_engine: state.automation.rule_engine.clone(),
                };
                publisher
                    .publish_virtual_metric_with_metadata(
                        &source_id,
                        None,
                        &metric_name,
                        &core_value,
                        ts_ms,
                        Some(1.0),
                        Some(("device", device_id.as_str())),
                        Some(meta_val.clone()),
                    )
                    .await;
            } else {
                let mut point = DataPoint::new(ts_ms, metric_value);
                point.quality = Some(1.0);
                point.metadata = Some(meta_val.clone());
                state
                    .devices
                    .telemetry
                    .write(&source_id, &metric_name, point)
                    .await
                    .map_err(|e| {
                        ErrorResponse::internal(format!("Failed to write metric: {:?}", e))
                    })?;
            }
        }

        // Flush buffered writes immediately so follow-up range queries and current-metrics
        // reads after AI/virtual metric writes see the new metric right away.
        let telemetry = state.devices.telemetry.clone();
        let _ = tokio::task::spawn_blocking(move || telemetry.flush()).await;

        let effective_source = source_tag.unwrap_or_else(|| "virtual".to_string());
        if is_points_batch {
            return ok(json!({
                "device_id": device_id,
                "written": true,
                "point_count": point_count,
                "written_count": total_written,
                "metrics": response_metrics,
                "timestamps": response_timestamps,
                "is_virtual": true,
                "source": effective_source,
                "unit": req.unit,
            }));
        }
        let timestamp_ms = response_timestamps[0];
        if is_batch {
            return ok(json!({
                "device_id": device_id,
                "written": true,
                "written_count": total_written,
                "metrics": response_metrics,
                "timestamp": timestamp_ms,
                "is_virtual": true,
                "source": effective_source,
                "unit": req.unit,
            }));
        }
        return ok(json!({
            "device_id": device_id,
            "metric": response_metrics.into_iter().next().unwrap_or_default(),
            "timestamp": timestamp_ms,
            "written": true,
            "is_virtual": true,
            "source": effective_source,
            "unit": req.unit,
        }));
    }

    let mut written_events = Vec::with_capacity(writes.len());
    for (ts_ms, metric_name, val) in writes {
        let timestamp_secs = neomind_storage::timestamp_to_secs(ts_ms);
        let metric_value = maybe_materialize_image_value(
            state.data_dir.clone(),
            device_id.clone(),
            metric_name.clone(),
            timestamp_secs,
            json_to_metric_value(&val),
        )
        .await;
        let point = DataPoint::new(ts_ms, metric_value.clone());
        state
            .devices
            .telemetry
            .write(&source_id, &metric_name, point)
            .await
            .map_err(|e| ErrorResponse::internal(format!("Failed to write metric: {:?}", e)))?;
        written_events.push((timestamp_secs, metric_name, metric_value));
    }

    // Flush buffered writes and synchronously mark the device online with fresh
    // last_seen so immediate `device get` / `device list` / UI reads see both the
    // new metric and online status with zero async event-loop lag.
    let telemetry = state.devices.telemetry.clone();
    let _ = tokio::task::spawn_blocking(move || telemetry.flush()).await;

    let now_secs = chrono::Utc::now().timestamp();
    state
        .devices
        .service
        .update_device_status(&device_id, neomind_devices::ConnectionStatus::Connected)
        .await;
    state
        .devices
        .service
        .update_last_seen(&device_id, now_secs)
        .await;

    // Publish DeviceMetric so REST-ingested data behaves like every other
    // ingestion path. The MQTT and webhook adapters both publish this event;
    // this endpoint used to write storage ONLY — data arriving via the REST
    // API silently bypassed the whole event spine: rules bound to the metric
    // never fired, dashboards didn't live-update, event-driven data-push
    // targets never delivered, event-triggered agents never ran, and the
    // device's last_seen never advanced (a REST-fed device showed offline
    // despite fresh data).
    if let Some(bus) = &state.core.event_bus {
        for (timestamp_secs, metric_name, metric_value) in &written_events {
            let core_value = metric_publish::devices_to_core(metric_value);
            let _ = bus
                .publish_with_source(
                    neomind_core::NeoMindEvent::DeviceMetric {
                        device_id: device_id.clone(),
                        metric: metric_name.clone(),
                        value: core_value,
                        timestamp: *timestamp_secs,
                        quality: None,
                        is_virtual: Some(false),
                    },
                    format!("{}api", neomind_devices::TELEMETRY_PERSISTED_SOURCE_PREFIX),
                )
                .await;
        }
    }

    if is_points_batch {
        return ok(json!({
            "device_id": device_id,
            "written": true,
            "point_count": point_count,
            "written_count": written_events.len(),
            "metrics": response_metrics,
            "timestamps": response_timestamps,
        }));
    }

    let timestamp_ms = response_timestamps[0];
    if is_batch {
        return ok(json!({
            "device_id": device_id,
            "written": true,
            "written_count": response_metrics.len(),
            "metrics": response_metrics,
            "timestamp": timestamp_ms,
        }));
    }

    ok(json!({
        "device_id": device_id,
        "metric": response_metrics.into_iter().next().unwrap_or_default(),
        "timestamp": timestamp_ms,
        "written": true,
    }))
}

/// Convert a JSON value to MetricValue.
fn json_to_metric_value(value: &serde_json::Value) -> MetricValue {
    match value {
        serde_json::Value::Null => MetricValue::Null,
        serde_json::Value::Bool(b) => MetricValue::Boolean(*b),
        serde_json::Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                MetricValue::Integer(i)
            } else if let Some(f) = n.as_f64() {
                MetricValue::Float(f)
            } else {
                MetricValue::Null
            }
        }
        serde_json::Value::String(s) => MetricValue::String(s.clone()),
        _ => MetricValue::String(value.to_string()),
    }
}

#[cfg(test)]
mod event_publish_tests {
    use super::*;
    use crate::handlers::ServerState;
    use axum::Json;
    use axum::extract::{Path, State};

    /// REST metric writes must publish DeviceMetric to the EventBus, matching
    /// the MQTT and webhook ingestion paths. Without this, data arriving via
    /// the REST API silently bypassed the event spine: rules never fired,
    /// dashboards didn't live-update, event-driven push targets never
    /// delivered, and last_seen never advanced.
    #[tokio::test]
    async fn rest_metric_write_publishes_device_metric_event() {
        let state = ServerState::new_for_testing().await;
        let bus = state
            .core
            .event_bus
            .clone()
            .expect("test state has an event bus");
        let mut rx = bus.subscribe();

        // Register a device-type template + the device (test state may not
        // have seeded builtins).
        use neomind_devices::DeviceTypeTemplate;
        let _ = state
            .devices
            .registry
            .register_template(DeviceTypeTemplate::new(
                "rest-write-type",
                "REST Write Type",
            ))
            .await;

        // Register the device so the write path has a real target.
        let added = super::super::crud::add_device_handler(
            State(state.clone()),
            Json(super::super::models::AddDeviceRequest {
                device_id: Some("rest-write-dev".to_string()),
                name: "REST Write Dev".to_string(),
                device_type: "rest-write-type".to_string(),
                adapter_type: "webhook".to_string(),
                connection_config: serde_json::json!({}),
                adapter_id: None,
                offline_timeout_secs: None,
            }),
        )
        .await;
        assert!(added.is_ok(), "device create failed: {:?}", added.err());

        let resp = write_metric_handler(
            Path("rest-write-dev".to_string()),
            State(state.clone()),
            Json(WriteMetricRequest {
                metric: Some("temperature".to_string()),
                value: serde_json::json!(42.5),
                data: None,
                points: None,
                timestamp: Some(1786890000000i64), // millis per the API contract
                is_virtual: None,
                source: None,
                source_id: None,
                source_name: None,
                unit: None,
            }),
        )
        .await;
        assert!(resp.is_ok(), "write failed: {:?}", resp.err());

        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        let mut saw = false;
        while std::time::Instant::now() < deadline {
            match tokio::time::timeout(std::time::Duration::from_secs(2), rx.recv()).await {
                Ok(Some((event, _meta))) => {
                    if let neomind_core::NeoMindEvent::DeviceMetric {
                        device_id, metric, ..
                    } = &event
                        && device_id == "rest-write-dev"
                        && metric == "temperature"
                    {
                        saw = true;
                        break;
                    }
                }
                _ => break,
            }
        }
        assert!(
            saw,
            "REST metric write did NOT publish DeviceMetric — rules/dashboards/push would silently miss REST-ingested data"
        );
    }

    #[tokio::test]
    async fn virtual_ai_metric_write_attaches_provenance_and_marks_is_virtual() {
        let state = ServerState::new_for_testing().await;
        let bus = state
            .core
            .event_bus
            .clone()
            .expect("test state has an event bus");
        let mut rx = bus.subscribe();

        let resp = write_metric_handler(
            Path("cam-zone-a".to_string()),
            State(state.clone()),
            Json(WriteMetricRequest {
                metric: Some("person_count".to_string()),
                value: serde_json::json!(4),
                data: None,
                points: None,
                timestamp: Some(1786890100000i64),
                is_virtual: None,
                source: Some("ai".to_string()),
                source_id: Some("agent_1".to_string()),
                source_name: Some("Lobby Counter".to_string()),
                unit: Some("人".to_string()),
            }),
        )
        .await;
        assert!(resp.is_ok(), "ai write failed: {:?}", resp.err());

        let pt = state
            .devices
            .telemetry
            .latest("device:cam-zone-a", "person_count")
            .await
            .unwrap()
            .expect("stored AI device point");
        assert_eq!(pt.value, neomind_devices::MetricValue::Integer(4));
        let prov = super::extract_point_provenance(pt.metadata.as_ref());
        assert_eq!(prov.source.as_deref(), Some("ai"));
        assert_eq!(prov.source_agent_id.as_deref(), Some("agent_1"));
        assert_eq!(prov.source_agent_name.as_deref(), Some("Lobby Counter"));
        assert_eq!(prov.unit.as_deref(), Some("人"));

        let mut saw_virtual = false;
        while let Ok(Some((event, _))) =
            tokio::time::timeout(std::time::Duration::from_millis(300), rx.recv()).await
        {
            if let neomind_core::NeoMindEvent::DeviceMetric {
                device_id,
                metric,
                is_virtual,
                ..
            } = event
                && device_id == "device:cam-zone-a"
                && metric == "person_count"
            {
                assert_eq!(is_virtual, Some(true));
                saw_virtual = true;
                break;
            }
        }
        assert!(saw_virtual, "expected is_virtual DeviceMetric event");
    }

    #[tokio::test]
    async fn virtual_source_metric_write_reports_is_virtual_without_mislabeling_ai() {
        let state = ServerState::new_for_testing().await;
        let resp = write_metric_handler(
            Path("dev-virt-1".to_string()),
            State(state.clone()),
            Json(WriteMetricRequest {
                metric: Some("health_score".to_string()),
                value: serde_json::json!(98.5),
                data: None,
                points: None,
                timestamp: Some(1786890200000i64),
                is_virtual: Some(true),
                source: Some("virtual".to_string()),
                source_id: Some("rule_1".to_string()),
                source_name: Some("Health Rule".to_string()),
                unit: Some("%".to_string()),
            }),
        )
        .await;
        assert!(resp.is_ok(), "virtual write failed: {:?}", resp.err());

        let pt = state
            .devices
            .telemetry
            .latest("device:dev-virt-1", "health_score")
            .await
            .unwrap()
            .expect("stored virtual device point");
        let prov = super::extract_point_provenance(pt.metadata.as_ref());
        assert_eq!(prov.source.as_deref(), Some("virtual"));
        assert!(prov.is_virtual());
        assert!(!prov.is_ai());
        assert!(prov.source_agent_id.is_none());
        assert_eq!(super::infer_metric_data_type(&pt.value), "float");
    }

    #[tokio::test]
    async fn write_metric_syncs_current_metrics_online_status_and_events() {
        let state = ServerState::new_for_testing().await;
        let bus = state
            .core
            .event_bus
            .clone()
            .expect("test state has an event bus");

        use neomind_devices::{
            DeviceTypeTemplate, MdlMetricDefinition as MetricDefinition, MetricDataType,
        };
        let template = DeviceTypeTemplate::new("xiamenweather", "Xiamen Weather")
            .with_metric(MetricDefinition {
                name: "temperature".to_string(),
                display_name: "Temperature".to_string(),
                data_type: MetricDataType::Float,
                unit: "°C".to_string(),
                min: None,
                max: None,
                required: false,
            })
            .with_metric(MetricDefinition {
                name: "humidity".to_string(),
                display_name: "Humidity".to_string(),
                data_type: MetricDataType::Integer,
                unit: "%".to_string(),
                min: None,
                max: None,
                required: false,
            });
        let _ = state.devices.registry.register_template(template).await;

        let added = super::super::crud::add_device_handler(
            State(state.clone()),
            Json(super::super::models::AddDeviceRequest {
                device_id: Some("xiamen-weather-01".to_string()),
                name: "XiamenWeatherSensor".to_string(),
                device_type: "xiamenweather".to_string(),
                adapter_type: "webhook".to_string(),
                connection_config: serde_json::json!({}),
                adapter_id: None,
                offline_timeout_secs: None,
            }),
        )
        .await;
        assert!(added.is_ok(), "device create failed: {:?}", added.err());

        // Initially never connected -> disconnected.
        let initial = super::super::crud::get_device_current_handler(
            State(state.clone()),
            Path("xiamen-weather-01".to_string()),
        )
        .await
        .expect("initial current handler");
        let initial_data = initial.0.data.as_ref().expect("initial current data");
        assert_eq!(initial_data["device"]["status"], "disconnected");

        let mut rx = bus.subscribe();

        for (metric, value) in [
            ("temperature", serde_json::json!(30.0)),
            ("humidity", serde_json::json!(60)),
        ] {
            let resp = write_metric_handler(
                Path("xiamen-weather-01".to_string()),
                State(state.clone()),
                Json(WriteMetricRequest {
                    metric: Some(metric.to_string()),
                    value,
                    data: None,
                    points: None,
                    timestamp: None,
                    is_virtual: None,
                    source: None,
                    source_id: None,
                    source_name: None,
                    unit: None,
                }),
            )
            .await;
            assert!(resp.is_ok(), "write {metric} failed: {:?}", resp.err());
        }

        // Immediately verify /current without sleeping.
        let current = super::super::crud::get_device_current_handler(
            State(state.clone()),
            Path("xiamen-weather-01".to_string()),
        )
        .await
        .expect("post-write current handler");
        let current_data = current.0.data.as_ref().expect("post-write current data");
        assert_eq!(current_data["device"]["status"], "online");
        assert!(current_data["device"]["last_seen"].is_string());
        assert_eq!(
            current_data["metrics"]["temperature"]["value"],
            serde_json::json!(30.0)
        );
        assert_eq!(
            current_data["metrics"]["humidity"]["value"],
            serde_json::json!(60)
        );

        let stored = state
            .devices
            .service
            .get_device("xiamen-weather-01")
            .expect("device exists in service");
        assert!(stored.last_seen > 0);

        let mut online_events = Vec::new();
        let mut metric_events = Vec::new();
        let deadline = std::time::Instant::now() + std::time::Duration::from_millis(800);
        while std::time::Instant::now() < deadline {
            match tokio::time::timeout(std::time::Duration::from_millis(150), rx.recv()).await {
                Ok(Some((event, _))) => match event {
                    neomind_core::NeoMindEvent::DeviceOnline {
                        device_id,
                        device_type,
                        ..
                    } if device_id == "xiamen-weather-01" => {
                        online_events.push(device_type);
                    }
                    neomind_core::NeoMindEvent::DeviceMetric {
                        device_id, metric, ..
                    } if device_id == "xiamen-weather-01" => {
                        metric_events.push(metric);
                    }
                    _ => {}
                },
                _ => break,
            }
        }
        assert_eq!(online_events, vec!["xiamenweather".to_string()]);
        assert!(metric_events.contains(&"temperature".to_string()));
        assert!(metric_events.contains(&"humidity".to_string()));
    }

    #[tokio::test]
    async fn write_metric_batch_data_syncs_metrics_online_status_and_events() {
        let state = ServerState::new_for_testing().await;
        let bus = state
            .core
            .event_bus
            .clone()
            .expect("test state has an event bus");

        use neomind_devices::{
            DeviceTypeTemplate, MdlMetricDefinition as MetricDefinition, MetricDataType,
        };
        let template = DeviceTypeTemplate::new("xiamenweather", "Xiamen Weather")
            .with_metric(MetricDefinition {
                name: "temperature".to_string(),
                display_name: "Temperature".to_string(),
                data_type: MetricDataType::Float,
                unit: "°C".to_string(),
                min: None,
                max: None,
                required: false,
            })
            .with_metric(MetricDefinition {
                name: "humidity".to_string(),
                display_name: "Humidity".to_string(),
                data_type: MetricDataType::Integer,
                unit: "%".to_string(),
                min: None,
                max: None,
                required: false,
            });
        let _ = state.devices.registry.register_template(template).await;

        let added = super::super::crud::add_device_handler(
            State(state.clone()),
            Json(super::super::models::AddDeviceRequest {
                device_id: Some("xiamen-weather-batch".to_string()),
                name: "XiamenWeatherBatch".to_string(),
                device_type: "xiamenweather".to_string(),
                adapter_type: "webhook".to_string(),
                connection_config: serde_json::json!({}),
                adapter_id: None,
                offline_timeout_secs: None,
            }),
        )
        .await;
        assert!(added.is_ok(), "device create failed: {:?}", added.err());

        // Reject conflicting metric + data and empty data.
        let conflict = write_metric_handler(
            Path("xiamen-weather-batch".to_string()),
            State(state.clone()),
            Json(WriteMetricRequest {
                metric: Some("temperature".to_string()),
                value: serde_json::json!(30.0),
                data: Some(serde_json::json!({"temperature": 30.0})),
                points: None,
                timestamp: None,
                is_virtual: None,
                source: None,
                source_id: None,
                source_name: None,
                unit: None,
            }),
        )
        .await;
        assert!(conflict.is_err(), "metric + data must be rejected");

        let empty = write_metric_handler(
            Path("xiamen-weather-batch".to_string()),
            State(state.clone()),
            Json(WriteMetricRequest {
                metric: None,
                value: serde_json::Value::Null,
                data: Some(serde_json::json!({})),
                points: None,
                timestamp: None,
                is_virtual: None,
                source: None,
                source_id: None,
                source_name: None,
                unit: None,
            }),
        )
        .await;
        assert!(empty.is_err(), "empty data must be rejected");

        let mut rx = bus.subscribe();
        let resp = write_metric_handler(
            Path("xiamen-weather-batch".to_string()),
            State(state.clone()),
            Json(WriteMetricRequest {
                metric: None,
                value: serde_json::Value::Null,
                data: Some(serde_json::json!({
                    "data": {
                        "temperature": 30.0,
                        "humidity": 60,
                        "wind": "Southeast 2"
                    }
                })),
                points: None,
                timestamp: None,
                is_virtual: None,
                source: None,
                source_id: None,
                source_name: None,
                unit: None,
            }),
        )
        .await
        .expect("batch write succeeds");
        let resp_data = resp.0.data.as_ref().expect("batch response data");
        assert_eq!(resp_data["written"], serde_json::json!(true));
        assert_eq!(resp_data["written_count"], serde_json::json!(3));
        assert_eq!(
            resp_data["metrics"],
            serde_json::json!(["humidity", "temperature", "wind"])
        );

        let current = super::super::crud::get_device_current_handler(
            State(state.clone()),
            Path("xiamen-weather-batch".to_string()),
        )
        .await
        .expect("post-batch current handler");
        let current_data = current.0.data.as_ref().expect("post-batch current data");
        assert_eq!(current_data["device"]["status"], "online");
        assert!(current_data["device"]["last_seen"].is_string());
        assert_eq!(
            current_data["metrics"]["temperature"]["value"],
            serde_json::json!(30.0)
        );
        assert_eq!(
            current_data["metrics"]["humidity"]["value"],
            serde_json::json!(60)
        );
        assert_eq!(
            current_data["metrics"]["wind"]["value"],
            serde_json::json!("Southeast 2")
        );

        let mut online_events = Vec::new();
        let mut metric_events = Vec::new();
        let deadline = std::time::Instant::now() + std::time::Duration::from_millis(800);
        while std::time::Instant::now() < deadline {
            match tokio::time::timeout(std::time::Duration::from_millis(150), rx.recv()).await {
                Ok(Some((event, _))) => match event {
                    neomind_core::NeoMindEvent::DeviceOnline {
                        device_id,
                        device_type,
                        ..
                    } if device_id == "xiamen-weather-batch" => {
                        online_events.push(device_type);
                    }
                    neomind_core::NeoMindEvent::DeviceMetric {
                        device_id, metric, ..
                    } if device_id == "xiamen-weather-batch" => {
                        metric_events.push(metric);
                    }
                    _ => {}
                },
                _ => break,
            }
        }
        assert_eq!(online_events, vec!["xiamenweather".to_string()]);
        assert!(metric_events.contains(&"humidity".to_string()));
        assert!(metric_events.contains(&"temperature".to_string()));
        assert!(metric_events.contains(&"wind".to_string()));
    }

    #[tokio::test]
    async fn write_metric_points_batch_persists_multiple_timestamps_and_syncs_status() {
        let state = ServerState::new_for_testing().await;
        use neomind_devices::{
            DeviceTypeTemplate, MdlMetricDefinition as MetricDefinition, MetricDataType,
        };
        let template = DeviceTypeTemplate::new("vth_type", "Virtual TH")
            .with_metric(MetricDefinition {
                name: "temperature".to_string(),
                display_name: "Temperature".to_string(),
                data_type: MetricDataType::Float,
                unit: "°C".to_string(),
                min: None,
                max: None,
                required: false,
            })
            .with_metric(MetricDefinition {
                name: "humidity".to_string(),
                display_name: "Humidity".to_string(),
                data_type: MetricDataType::Float,
                unit: "%".to_string(),
                min: None,
                max: None,
                required: false,
            });
        let _ = state.devices.registry.register_template(template).await;
        let _ = super::super::crud::add_device_handler(
            State(state.clone()),
            Json(super::super::models::AddDeviceRequest {
                device_id: Some("vth_living_test".to_string()),
                name: "Living TH".to_string(),
                device_type: "vth_type".to_string(),
                adapter_type: "webhook".to_string(),
                connection_config: serde_json::json!({}),
                adapter_id: None,
                offline_timeout_secs: None,
            }),
        )
        .await
        .expect("create vth_living_test");

        let resp = write_metric_handler(
            Path("vth_living_test".to_string()),
            State(state.clone()),
            Json(WriteMetricRequest {
                metric: None,
                value: serde_json::Value::Null,
                data: None,
                points: Some(vec![
                    WriteMetricPoint {
                        timestamp: Some(1_797_400_000_000i64),
                        data: serde_json::json!({"temperature": 21.5, "humidity": 52.0}),
                    },
                    WriteMetricPoint {
                        timestamp: Some(1_797_403_600_000i64),
                        data: serde_json::json!({"temperature": 22.8, "humidity": 55.0}),
                    },
                    WriteMetricPoint {
                        timestamp: Some(1_797_407_200i64), // 10-digit seconds auto-normalized
                        data: serde_json::json!({"temperature": 23.4, "humidity": 57.0}),
                    },
                ]),
                timestamp: None,
                is_virtual: None,
                source: None,
                source_id: None,
                source_name: None,
                unit: None,
            }),
        )
        .await
        .expect("points batch write succeeds");
        let resp_data = resp.0.data.as_ref().expect("points response");
        assert_eq!(resp_data["point_count"], serde_json::json!(3));
        assert_eq!(resp_data["written_count"], serde_json::json!(6));

        let pts = state
            .devices
            .telemetry
            .query(
                "device:vth_living_test",
                "temperature",
                1_797_399_000,
                1_797_410_000,
            )
            .await
            .expect("telemetry query");
        assert_eq!(pts.len(), 3, "all 3 historical points must be stored");
        assert_eq!(
            pts[2].value,
            neomind_devices::MetricValue::Float(23.4),
            "newest point from 10-digit second timestamp must align cleanly"
        );
    }

    #[tokio::test]
    async fn write_metric_enforces_template_scalar_type_and_allows_untyped_arrays() {
        let state = ServerState::new_for_testing().await;
        use neomind_devices::{
            DeviceTypeTemplate, MdlMetricDefinition as MetricDefinition, MetricDataType,
        };
        let template =
            DeviceTypeTemplate::new("vth_scalar_tpl", "Scalar TH").with_metric(MetricDefinition {
                name: "temperature".to_string(),
                display_name: "Temperature".to_string(),
                data_type: MetricDataType::Float,
                unit: "C".to_string(),
                min: None,
                max: None,
                required: false,
            });
        let _ = state.devices.registry.register_template(template).await;
        let _ = super::super::crud::add_device_handler(
            State(state.clone()),
            Json(super::super::models::AddDeviceRequest {
                device_id: Some("vth_scalar_test".to_string()),
                name: "Scalar TH".to_string(),
                device_type: "vth_scalar_tpl".to_string(),
                adapter_type: "webhook".to_string(),
                connection_config: serde_json::json!({}),
                adapter_id: None,
                offline_timeout_secs: None,
            }),
        )
        .await
        .expect("create vth_scalar_test");

        let err = write_metric_handler(
            Path("vth_scalar_test".to_string()),
            State(state.clone()),
            Json(WriteMetricRequest {
                metric: None,
                value: serde_json::Value::Null,
                data: Some(serde_json::json!({
                    "temperature": [24.5, 25.2, 24.8]
                })),
                points: None,
                timestamp: None,
                is_virtual: None,
                source: None,
                source_id: None,
                source_name: None,
                unit: None,
            }),
        )
        .await
        .expect_err("template Float metric must reject array");
        let body = format!("{err:?}");
        assert!(
            body.contains("expects a scalar value (Float)"),
            "expected template scalar error, got {body}"
        );

        let untyped_resp = write_metric_handler(
            Path("untyped_bbox_dev".to_string()),
            State(state),
            Json(WriteMetricRequest {
                metric: None,
                value: serde_json::Value::Null,
                data: Some(serde_json::json!({
                    "bbox": [10, 20, 30, 40]
                })),
                points: None,
                timestamp: None,
                is_virtual: None,
                source: None,
                source_id: None,
                source_name: None,
                unit: None,
            }),
        )
        .await
        .expect("untyped device must accept array values without false rejection");
        assert_eq!(
            untyped_resp.0.data.as_ref().expect("data")["written"],
            serde_json::json!(true)
        );
    }

    #[tokio::test]
    async fn write_metric_normalizes_unix_seconds_timestamp() {
        let state = ServerState::new_for_testing().await;
        let resp = write_metric_handler(
            Path("vth_sec_ts".to_string()),
            State(state.clone()),
            Json(WriteMetricRequest {
                metric: Some("temperature".to_string()),
                value: serde_json::json!(24.0),
                data: None,
                points: None,
                timestamp: Some(1_797_400_000i64),
                is_virtual: None,
                source: None,
                source_id: None,
                source_name: None,
                unit: None,
            }),
        )
        .await
        .expect("unix seconds timestamp must succeed");
        let resp_data = resp.0.data.as_ref().expect("response data");
        assert_eq!(
            resp_data["timestamp"],
            serde_json::json!(1_797_400_000_000i64)
        );
        let pts = state
            .devices
            .telemetry
            .query(
                "device:vth_sec_ts",
                "temperature",
                1_797_399_900,
                1_797_400_100,
            )
            .await
            .expect("query normalized point");
        assert_eq!(pts.len(), 1);
    }

    #[tokio::test]
    async fn rapid_write_metric_burst_persists_all_points_and_paginates() {
        use axum::extract::Query;
        use neomind_devices::{
            DeviceTypeTemplate, MdlMetricDefinition as MetricDefinition, MetricDataType,
        };
        use std::collections::HashMap;

        let state = ServerState::new_for_testing().await;
        let device_id = "burst_api_01";
        let template = DeviceTypeTemplate::new("burst_api_tpl", "Burst Sensor").with_metric(
            MetricDefinition {
                name: "pressure".to_string(),
                display_name: "Pressure".to_string(),
                data_type: MetricDataType::Float,
                unit: "bar".to_string(),
                min: None,
                max: None,
                required: false,
            },
        );
        state
            .devices
            .registry
            .register_template(template)
            .await
            .expect("register template");
        let _ = super::super::crud::add_device_handler(
            State(state.clone()),
            Json(super::super::models::AddDeviceRequest {
                device_id: Some(device_id.to_string()),
                name: "Burst API Sensor".to_string(),
                device_type: "burst_api_tpl".to_string(),
                adapter_type: "webhook".to_string(),
                connection_config: serde_json::json!({}),
                adapter_id: None,
                offline_timeout_secs: None,
            }),
        )
        .await
        .expect("create burst_api_01");

        for i in 0..5 {
            let _ = write_metric_handler(
                Path(device_id.to_string()),
                State(state.clone()),
                Json(WriteMetricRequest {
                    metric: Some("pressure".to_string()),
                    value: serde_json::json!(100.0 + i as f64),
                    data: None,
                    points: None,
                    timestamp: None,
                    is_virtual: None,
                    source: None,
                    source_id: None,
                    source_name: None,
                    unit: None,
                }),
            )
            .await
            .expect("write metric burst item");
        }

        let mut q1 = HashMap::new();
        q1.insert("metric".to_string(), "pressure".to_string());
        q1.insert("limit".to_string(), "3".to_string());
        let p1 = crate::handlers::devices::telemetry::get_device_telemetry_handler(
            State(state.clone()),
            Path(device_id.to_string()),
            Query(q1),
        )
        .await
        .expect("page 1")
        .0
        .data
        .unwrap();
        assert_eq!(p1["pagination"]["total"], serde_json::json!(5));
        let rows1 = p1["data"]["pressure"].as_array().unwrap();
        assert_eq!(rows1.len(), 3);
        let cursor = p1["pagination"]["next_cursor"].as_i64().expect("cursor");

        let mut q2 = HashMap::new();
        q2.insert("metric".to_string(), "pressure".to_string());
        q2.insert("limit".to_string(), "3".to_string());
        q2.insert("cursor".to_string(), cursor.to_string());
        let p2 = crate::handlers::devices::telemetry::get_device_telemetry_handler(
            State(state),
            Path(device_id.to_string()),
            Query(q2),
        )
        .await
        .expect("page 2")
        .0
        .data
        .unwrap();
        let rows2 = p2["data"]["pressure"].as_array().unwrap();
        assert_eq!(rows2.len(), 2);
    }

    #[tokio::test]
    async fn write_metric_burst_with_live_device_service_creates_no_duplicate_points() {
        use axum::extract::Query;
        use neomind_devices::{
            DeviceTypeTemplate, MdlMetricDefinition as MetricDefinition, MetricDataType,
        };
        use std::collections::HashMap;

        let state = ServerState::new_for_testing().await;
        state.devices.service.start().await;
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;

        let device_id = "nodup_api_01";
        let template = DeviceTypeTemplate::new("nodup_api_tpl", "NoDup Sensor").with_metric(
            MetricDefinition {
                name: "vib".to_string(),
                display_name: "Vibration".to_string(),
                data_type: MetricDataType::Float,
                unit: "mm/s".to_string(),
                min: None,
                max: None,
                required: false,
            },
        );
        state
            .devices
            .registry
            .register_template(template)
            .await
            .expect("register template");
        let _ = super::super::crud::add_device_handler(
            State(state.clone()),
            Json(super::super::models::AddDeviceRequest {
                device_id: Some(device_id.to_string()),
                name: "NoDup API Sensor".to_string(),
                device_type: "nodup_api_tpl".to_string(),
                adapter_type: "webhook".to_string(),
                connection_config: serde_json::json!({}),
                adapter_id: None,
                offline_timeout_secs: None,
            }),
        )
        .await
        .expect("create nodup_api_01");

        for val in [50.0, 52.0, 54.0, 56.0, 58.0, 60.0] {
            let _ = write_metric_handler(
                Path(device_id.to_string()),
                State(state.clone()),
                Json(WriteMetricRequest {
                    metric: Some("vib".to_string()),
                    value: serde_json::json!(val),
                    data: None,
                    points: None,
                    timestamp: None,
                    is_virtual: None,
                    source: None,
                    source_id: None,
                    source_name: None,
                    unit: None,
                }),
            )
            .await
            .expect("write metric burst item");
        }

        // Wait for DeviceService EventBus consumer to process all 6 events.
        tokio::time::sleep(std::time::Duration::from_millis(150)).await;

        let mut q = HashMap::new();
        q.insert("metric".to_string(), "vib".to_string());
        q.insert("limit".to_string(), "20".to_string());
        let resp = crate::handlers::devices::telemetry::get_device_telemetry_handler(
            State(state.clone()),
            Path(device_id.to_string()),
            Query(q),
        )
        .await
        .expect("history query")
        .0
        .data
        .unwrap();
        assert_eq!(resp["pagination"]["total"], serde_json::json!(6));
        let rows = resp["data"]["vib"].as_array().unwrap();
        assert_eq!(
            rows.len(),
            6,
            "live DeviceService listener must NOT insert duplicate 10-digit rows: {rows:?}"
        );
        assert!(
            rows.iter().all(|r| {
                r["timestamp"]
                    .as_i64()
                    .is_some_and(|ts| ts >= neomind_storage::EPOCH_MS_THRESHOLD)
            }),
            "every returned timestamp must be in ms band: {rows:?}"
        );
    }
}

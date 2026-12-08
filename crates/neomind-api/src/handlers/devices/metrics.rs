//! Device metric queries and commands.

use axum::{
    extract::{Path, State},
    Json,
};
use base64::{engine::general_purpose::STANDARD, Engine as _};
use serde::Deserialize;
use serde_json::json;

use neomind_devices::{DataPoint, MetricValue};

use super::models::SendCommandRequest;
use crate::automation::metric_publish;
use crate::handlers::{
    common::{ok, HandlerResult},
    ServerState,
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
    if let Some(config) = state.devices.service.get_device(&device_id) {
        if let Some(template) = state.devices.service.get_template(&config.device_type) {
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

/// Request body for writing one or a batch of metric data points.
#[derive(utoipa::ToSchema, Debug, Deserialize)]
pub struct WriteMetricRequest {
    /// Metric name (required for single-metric writes; mutually exclusive with `data`).
    #[serde(default)]
    pub metric: Option<String>,
    /// Value (number, string, boolean, or null) for single-metric writes.
    #[serde(default)]
    pub value: serde_json::Value,
    /// Batch metric map `{metric: value}` (or webhook envelope `{"data": {...}}`); mutually exclusive with `metric`.
    #[serde(default)]
    pub data: Option<serde_json::Value>,
    /// Timestamp in milliseconds (defaults to now).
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
        if is_webhook_envelope {
            inner
        } else {
            top
        }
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

fn resolve_metric_entries(
    req: &WriteMetricRequest,
) -> Result<(bool, Vec<(String, serde_json::Value)>), ErrorResponse> {
    if let Some(ref batch) = req.data {
        if req.metric.as_deref().is_some_and(|s| !s.trim().is_empty()) {
            return Err(ErrorResponse::bad_request(
                "Specify either 'metric'+'value' or 'data', not both",
            ));
        }
        return Ok((true, extract_batch_entries(batch)?));
    }
    let metric = req
        .metric
        .as_deref()
        .ok_or_else(|| ErrorResponse::bad_request("Provide either 'metric'+'value' or 'data'"))?;
    let metric_name = validate_metric_name(metric)?;
    Ok((false, vec![(metric_name, req.value.clone())]))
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
        (status = 200, description = "Single ({metric, value}) or batch ({data: {...}}) point(s) written, flushed, and non-virtual writes sync device online status"),
        (status = 400, description = "Invalid metric/value or conflicting metric/data fields"),
    )
)]
pub async fn write_metric_handler(
    Path(device_id): Path<String>,
    State(state): State<ServerState>,
    Json(req): Json<WriteMetricRequest>,
) -> HandlerResult<serde_json::Value> {
    let (is_batch, entries) = resolve_metric_entries(&req)?;

    // The API contract documents milliseconds, but telemetry storage is
    // SECONDS (every other write path uses Utc::now().timestamp()) — the
    // old default (timestamp_millis) wrote millis into the seconds store,
    // making the point invisible to seconds-based range queries and
    // rendering as year ~58000 on the frontend. Convert the millis
    // contract to seconds at the boundary.
    let timestamp_ms = req
        .timestamp
        .unwrap_or_else(|| chrono::Utc::now().timestamp_millis());
    let timestamp_secs = timestamp_ms / 1000;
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

        let mut written_metrics = Vec::with_capacity(entries.len());
        for (metric_name, val) in entries {
            let metric_value = json_to_metric_value(&val);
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
                        timestamp_secs,
                        Some(1.0),
                        Some(("device", device_id.as_str())),
                        Some(meta_val.clone()),
                    )
                    .await;
            } else {
                let mut point = DataPoint::new(timestamp_secs, metric_value);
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
            written_metrics.push(metric_name);
        }

        // Flush buffered writes immediately so follow-up range queries and current-metrics
        // reads after AI/virtual metric writes see the new metric right away.
        let telemetry = state.devices.telemetry.clone();
        let _ = tokio::task::spawn_blocking(move || telemetry.flush()).await;

        let effective_source = source_tag.unwrap_or_else(|| "virtual".to_string());
        if is_batch {
            return ok(json!({
                "device_id": device_id,
                "written": true,
                "written_count": written_metrics.len(),
                "metrics": written_metrics,
                "timestamp": timestamp_ms,
                "is_virtual": true,
                "source": effective_source,
                "unit": req.unit,
            }));
        }
        return ok(json!({
            "device_id": device_id,
            "metric": written_metrics.into_iter().next().unwrap_or_default(),
            "timestamp": timestamp_ms,
            "written": true,
            "is_virtual": true,
            "source": effective_source,
            "unit": req.unit,
        }));
    }

    let mut written_pairs = Vec::with_capacity(entries.len());
    for (metric_name, val) in entries {
        let metric_value = json_to_metric_value(&val);
        let point = DataPoint::new(timestamp_secs, metric_value.clone());
        state
            .devices
            .telemetry
            .write(&source_id, &metric_name, point)
            .await
            .map_err(|e| ErrorResponse::internal(format!("Failed to write metric: {:?}", e)))?;
        written_pairs.push((metric_name, metric_value));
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
        for (metric_name, metric_value) in &written_pairs {
            let core_value = metric_publish::devices_to_core(metric_value);
            let _ = bus
                .publish(neomind_core::NeoMindEvent::DeviceMetric {
                    device_id: device_id.clone(),
                    metric: metric_name.clone(),
                    value: core_value,
                    timestamp: timestamp_secs,
                    quality: None,
                    is_virtual: Some(false),
                })
                .await;
        }
    }

    if is_batch {
        let metric_names: Vec<String> = written_pairs.into_iter().map(|(m, _)| m).collect();
        return ok(json!({
            "device_id": device_id,
            "written": true,
            "written_count": metric_names.len(),
            "metrics": metric_names,
            "timestamp": timestamp_ms,
        }));
    }

    ok(json!({
        "device_id": device_id,
        "metric": written_pairs.into_iter().next().map(|(m, _)| m).unwrap_or_default(),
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
    use axum::extract::{Path, State};
    use axum::Json;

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
                    {
                        if device_id == "rest-write-dev" && metric == "temperature" {
                            saw = true;
                            break;
                        }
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
            {
                if device_id == "device:cam-zone-a" && metric == "person_count" {
                    assert_eq!(is_virtual, Some(true));
                    saw_virtual = true;
                    break;
                }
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
}

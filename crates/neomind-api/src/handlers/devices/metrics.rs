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

/// Request body for writing a metric data point.
#[derive(utoipa::ToSchema, Debug, Deserialize)]
pub struct WriteMetricRequest {
    /// Metric name.
    pub metric: String,
    /// Value (number, string, boolean, or null).
    pub value: serde_json::Value,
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

/// Write a metric data point for a device.
///
/// POST /api/devices/:id/metrics
#[utoipa::path(
    post,
    path = "/api/devices/{id}/metrics",
    tag = "telemetry",
    params(("id" = String, Path, description = "Device id")),
    request_body = WriteMetricRequest,
    responses(
        (status = 200, description = "Point written (timestamp in the response is milliseconds; storage uses seconds)"),
        (status = 400, description = "Invalid metric/value"),
    )
)]
pub async fn write_metric_handler(
    Path(device_id): Path<String>,
    State(state): State<ServerState>,
    Json(req): Json<WriteMetricRequest>,
) -> HandlerResult<serde_json::Value> {
    let metric_name = req.metric.trim();
    if metric_name.is_empty()
        || metric_name == "_raw"
        || metric_name.chars().count() > 128
        || metric_name.chars().any(|c| c.is_control())
    {
        return Err(ErrorResponse::bad_request(
            "Invalid metric name: must be 1..=128 non-control characters and cannot be '_raw'",
        ));
    }

    let metric_value = json_to_metric_value(&req.value);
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
                    metric_name,
                    &core_value,
                    timestamp_secs,
                    Some(1.0),
                    Some(("device", device_id.as_str())),
                    Some(meta_val),
                )
                .await;
        } else {
            let mut point = DataPoint::new(timestamp_secs, metric_value);
            point.quality = Some(1.0);
            point.metadata = Some(meta_val);
            state
                .devices
                .telemetry
                .write(&source_id, metric_name, point)
                .await
                .map_err(|e| ErrorResponse::internal(format!("Failed to write metric: {:?}", e)))?;
        }

        // Flush buffered writes immediately so follow-up range queries and current-metrics
        // reads after AI/virtual metric writes see the new metric right away.
        let telemetry = state.devices.telemetry.clone();
        let _ = tokio::task::spawn_blocking(move || telemetry.flush()).await;

        return ok(json!({
            "device_id": device_id,
            "metric": metric_name,
            "timestamp": timestamp_ms,
            "written": true,
            "is_virtual": true,
            "source": source_tag.unwrap_or_else(|| "virtual".to_string()),
            "unit": req.unit,
        }));
    }

    // Clone for the event publish below; the point takes ownership.
    let point = DataPoint::new(timestamp_secs, metric_value.clone());

    state
        .devices
        .telemetry
        .write(&source_id, metric_name, point)
        .await
        .map_err(|e| ErrorResponse::internal(format!("Failed to write metric: {:?}", e)))?;

    // Publish DeviceMetric so REST-ingested data behaves like every other
    // ingestion path. The MQTT and webhook adapters both publish this event;
    // this endpoint used to write storage ONLY — data arriving via the REST
    // API silently bypassed the whole event spine: rules bound to the metric
    // never fired, dashboards didn't live-update, event-driven data-push
    // targets never delivered, event-triggered agents never ran, and the
    // device's last_seen never advanced (a REST-fed device showed offline
    // despite fresh data).
    if let Some(bus) = &state.core.event_bus {
        let core_value = metric_publish::devices_to_core(&metric_value);
        let event_device_id = device_id.clone();
        let event_metric = metric_name.to_string();
        let event_ts = timestamp_secs;
        let _ = bus
            .publish(neomind_core::NeoMindEvent::DeviceMetric {
                device_id: event_device_id,
                metric: event_metric,
                value: core_value,
                timestamp: event_ts,
                quality: None,
                is_virtual: Some(false),
            })
            .await;
    }

    ok(json!({
        "device_id": device_id,
        "metric": metric_name,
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
                metric: "temperature".to_string(),
                value: serde_json::json!(42.5),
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
                metric: "person_count".to_string(),
                value: serde_json::json!(4),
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
                metric: "health_score".to_string(),
                value: serde_json::json!(98.5),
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
        assert_eq!(
            super::infer_metric_data_type(&pt.value),
            "float"
        );
    }
}

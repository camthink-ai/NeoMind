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

/// Request body for writing a metric data point.
#[derive(utoipa::ToSchema, Debug, Deserialize)]
pub struct WriteMetricRequest {
    /// Metric name.
    pub metric: String,
    /// Value (number, string, boolean, or null).
    pub value: serde_json::Value,
    /// Timestamp in milliseconds (defaults to now).
    pub timestamp: Option<i64>,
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
    // Clone for the event publish below; the point takes ownership.
    let point = DataPoint::new(timestamp_secs, metric_value.clone());

    state
        .devices
        .telemetry
        .write(&source_id, &req.metric, point)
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
        let event_metric = req.metric.clone();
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
        "metric": req.metric,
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
}

//! Device Capabilities (Native)
//!
//! This module provides device-related capabilities with a unified API
//! for Native isolated extensions.

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::host::*;

/// Capability error type
pub type CapabilityError = String;

pub type Context = ExtensionContext;

// ============================================================================
// Device Metrics Read
// ============================================================================

/// Get all metrics for a device
pub async fn get_metrics(context: &Context, device_id: &str) -> Result<Value, CapabilityError> {
    context
        .invoke_capability(
            ExtensionCapability::DeviceMetricsRead,
            &json!({"device_id": device_id}),
        )
        .await
        .map_err(|e| e.to_string())
}

// ============================================================================
// Get Single Metric
// ============================================================================

/// Get a specific metric value
pub async fn get_metric(
    context: &Context,
    device_id: &str,
    metric_name: &str,
) -> Result<Option<Value>, CapabilityError> {
    let metrics = get_metrics(context, device_id).await?;
    Ok(extract_metric_value(&metrics, metric_name))
}

/// Extract a metric value from either the host's nested
/// `{"device_id": ..., "metrics": {name: {"value": v, "timestamp": t, ...}}}`
/// payload or a legacy flat map. Never leaks top-level envelope fields
/// (such as `"status"`, `"name"`, `"device_id"`, or `"timestamp"`) when a
/// nested `"metrics"` object is present.
pub(crate) fn extract_metric_value(metrics: &Value, metric_name: &str) -> Option<Value> {
    let raw = if let Some(metrics_field) = metrics.get("metrics") {
        // When an envelope contains a `"metrics"` key (even if null/non-object),
        // never fall back to top-level envelope keys like `"status"` / `"device_id"`.
        let nested = metrics_field.as_object()?;
        nested.get(metric_name)?
    } else {
        metrics.get(metric_name)?
    };
    let unwrapped = raw
        .as_object()
        .filter(|o| {
            o.contains_key("value")
                && o.contains_key("timestamp")
                && o.keys()
                    .all(|k| matches!(k.as_str(), "value" | "timestamp" | "quality" | "metadata"))
        })
        .and_then(|o| o.get("value"))
        .unwrap_or(raw);
    Some(unwrap_externally_tagged_metric_value(unwrapped))
}

/// Unwrap externally-tagged `neomind_devices::mdl::MetricValue` wire values
/// (e.g. `{"Float": 22.5}`, `{"Integer": 42}`, `"Null"`) for backward compatibility
/// with hosts that serialize `MetricValue` directly instead of `to_json_value()`.
fn unwrap_externally_tagged_metric_value(val: &Value) -> Value {
    if val.as_str() == Some("Null") {
        return Value::Null;
    }
    if let Some(obj) = val.as_object() {
        if obj.len() == 1 {
            if let Some((k, inner)) = obj.iter().next() {
                if matches!(
                    k.as_str(),
                    "Float" | "Integer" | "String" | "Boolean" | "Array" | "Binary"
                ) {
                    return inner.clone();
                }
            }
        }
    }
    val.clone()
}

/// Get a typed metric value
pub async fn get_metric_typed<T>(
    context: &Context,
    device_id: &str,
    metric_name: &str,
) -> Result<Option<T>, CapabilityError>
where
    T: for<'de> Deserialize<'de>,
{
    match get_metric(context, device_id, metric_name).await? {
        Some(value) => {
            let parsed = serde_json::from_value(value).map_err(|e| e.to_string())?;
            Ok(Some(parsed))
        }
        None => Ok(None),
    }
}

/// Get multiple metrics at once
pub async fn get_metrics_multiple(
    context: &Context,
    device_id: &str,
    metric_names: &[&str],
) -> Result<Vec<(String, Value)>, CapabilityError> {
    let metrics = get_metrics(context, device_id).await?;
    let mut results = Vec::new();
    for name in metric_names {
        if let Some(value) = extract_metric_value(&metrics, name) {
            results.push((name.to_string(), value));
        }
    }
    Ok(results)
}

// ============================================================================
// Write Virtual Metrics
// ============================================================================

/// Write a virtual metric
pub async fn write_virtual_metric(
    context: &Context,
    device_id: &str,
    metric: &str,
    value: &Value,
) -> Result<Value, CapabilityError> {
    context
        .invoke_capability(
            ExtensionCapability::DeviceMetricsWrite,
            &json!({
                "device_id": device_id,
                "metric": metric,
                "value": value,
                "is_virtual": true,
            }),
        )
        .await
        .map_err(|e| e.to_string())
}

/// Write a typed virtual metric
pub async fn write_virtual_metric_typed<T>(
    context: &Context,
    device_id: &str,
    metric: &str,
    value: T,
) -> Result<Value, CapabilityError>
where
    T: Serialize,
{
    let value_json = serde_json::to_value(value).map_err(|e| e.to_string())?;
    write_virtual_metric(context, device_id, metric, &value_json).await
}

/// Write a virtual metric (synchronous version for use in sync contexts)
pub fn write_virtual_metric_sync(
    context: &Context,
    device_id: &str,
    metric: &str,
    value: &Value,
) -> Result<Value, CapabilityError> {
    tokio::task::block_in_place(|| {
        tokio::runtime::Handle::current()
            .block_on(async { write_virtual_metric(context, device_id, metric, value).await })
    })
}

/// Write a typed virtual metric (synchronous version for use in sync contexts)
pub fn write_virtual_metric_typed_sync<T>(
    context: &Context,
    device_id: &str,
    metric: &str,
    value: T,
) -> Result<Value, CapabilityError>
where
    T: Serialize,
{
    let value_json = serde_json::to_value(value).map_err(|e| e.to_string())?;
    write_virtual_metric_sync(context, device_id, metric, &value_json)
}

/// Write multiple virtual metrics
pub async fn write_virtual_metrics(
    context: &Context,
    device_id: &str,
    metrics: Vec<(String, Value)>,
) -> Result<Value, CapabilityError> {
    let metrics_json: Value = metrics
        .iter()
        .map(|(name, value)| {
            json!({
                "metric": name,
                "value": value,
                "is_virtual": true,
            })
        })
        .collect::<Vec<_>>()
        .into();

    context
        .invoke_capability(
            ExtensionCapability::DeviceMetricsWrite,
            &json!({
                "device_id": device_id,
                "metrics": metrics_json,
            }),
        )
        .await
        .map_err(|e| e.to_string())
}

// ============================================================================
// Device Control (Commands)
// ============================================================================

/// Send a command to a device
pub async fn send_command(
    context: &Context,
    device_id: &str,
    command: &str,
    params: &Value,
) -> Result<Value, CapabilityError> {
    context
        .invoke_capability(
            ExtensionCapability::DeviceControl,
            &json!({
                "device_id": device_id,
                "command": command,
                "params": params,
            }),
        )
        .await
        .map_err(|e| e.to_string())
}

/// Send a typed command
pub async fn send_command_typed<P>(
    context: &Context,
    device_id: &str,
    command: &str,
    params: &P,
) -> Result<Value, CapabilityError>
where
    P: Serialize,
{
    let params_json = serde_json::to_value(params).map_err(|e| e.to_string())?;
    send_command(context, device_id, command, &params_json).await
}

// ============================================================================
// Telemetry History
// ============================================================================

/// Query telemetry history
pub async fn query_telemetry(
    context: &Context,
    device_id: &str,
    metric: &str,
    start: i64,
    end: i64,
) -> Result<Value, CapabilityError> {
    context
        .invoke_capability(
            ExtensionCapability::TelemetryHistory,
            &json!({
                "device_id": device_id,
                "metric": metric,
                "start": start,
                "end": end,
            }),
        )
        .await
        .map_err(|e| e.to_string())
}

/// Query telemetry for last 24 hours
pub async fn query_telemetry_last_24h(
    context: &Context,
    device_id: &str,
    metric: &str,
) -> Result<Value, CapabilityError> {
    use chrono::Utc;
    let now = Utc::now();
    let start = now.timestamp_millis() - (24 * 60 * 60 * 1000);
    let end = now.timestamp_millis();
    query_telemetry(context, device_id, metric, start, end).await
}

// ============================================================================
// Metrics Aggregation
// ============================================================================

/// Aggregate metrics
pub async fn aggregate_metrics(
    context: &Context,
    device_id: &str,
    metric: &str,
    start: i64,
    end: i64,
    aggregation: &str,
) -> Result<Value, CapabilityError> {
    context
        .invoke_capability(
            ExtensionCapability::MetricsAggregate,
            &json!({
                "device_id": device_id,
                "metric": metric,
                "start": start,
                "end": end,
                "aggregation": aggregation,
            }),
        )
        .await
        .map_err(|e| e.to_string())
}

/// Average aggregation for last 24 hours
pub async fn aggregate_avg_24h(
    context: &Context,
    device_id: &str,
    metric: &str,
) -> Result<Value, CapabilityError> {
    use chrono::Utc;
    let now = Utc::now();
    let start = now.timestamp_millis() - (24 * 60 * 60 * 1000);
    let end = now.timestamp_millis();
    aggregate_metrics(context, device_id, metric, start, end, "avg").await
}

/// Average aggregation
pub async fn aggregate_avg(
    context: &Context,
    device_id: &str,
    metric: &str,
    start: i64,
    end: i64,
) -> Result<Value, CapabilityError> {
    aggregate_metrics(context, device_id, metric, start, end, "avg").await
}

/// Sum aggregation
pub async fn aggregate_sum(
    context: &Context,
    device_id: &str,
    metric: &str,
    start: i64,
    end: i64,
) -> Result<Value, CapabilityError> {
    aggregate_metrics(context, device_id, metric, start, end, "sum").await
}

/// Min aggregation
pub async fn aggregate_min(
    context: &Context,
    device_id: &str,
    metric: &str,
    start: i64,
    end: i64,
) -> Result<Value, CapabilityError> {
    aggregate_metrics(context, device_id, metric, start, end, "min").await
}

/// Max aggregation
pub async fn aggregate_max(
    context: &Context,
    device_id: &str,
    metric: &str,
    start: i64,
    end: i64,
) -> Result<Value, CapabilityError> {
    aggregate_metrics(context, device_id, metric, start, end, "max").await
}

/// Count aggregation
pub async fn aggregate_count(
    context: &Context,
    device_id: &str,
    metric: &str,
    start: i64,
    end: i64,
) -> Result<Value, CapabilityError> {
    aggregate_metrics(context, device_id, metric, start, end, "count").await
}

// ============================================================================
// Device Template Registration
// ============================================================================

/// Register a device type template
pub async fn register_template(
    context: &Context,
    template: &Value,
) -> Result<Value, CapabilityError> {
    context
        .invoke_capability(ExtensionCapability::DeviceTemplateRegister, template)
        .await
        .map_err(|e| e.to_string())
}

// ============================================================================
// Device Registration
// ============================================================================

/// Register a device instance
pub async fn register_device(context: &Context, device: &Value) -> Result<Value, CapabilityError> {
    context
        .invoke_capability(ExtensionCapability::DeviceRegister, device)
        .await
        .map_err(|e| e.to_string())
}

// ============================================================================
// Device Unregistration
// ============================================================================

/// Unregister a device instance
pub async fn unregister_device(
    context: &Context,
    device_id: &str,
) -> Result<Value, CapabilityError> {
    context
        .invoke_capability(
            ExtensionCapability::DeviceUnregister,
            &json!({"device_id": device_id}),
        )
        .await
        .map_err(|e| e.to_string())
}

// ============================================================================
// Device List & Status Update (v1.5.4)
// ============================================================================

/// List registered devices with optional `device_type` and `status` filters.
pub async fn list_devices(
    context: &Context,
    device_type: Option<&str>,
    status: Option<&str>,
) -> Result<Value, CapabilityError> {
    let mut params = serde_json::Map::new();
    if let Some(dt) = device_type {
        params.insert("device_type".to_string(), json!(dt));
    }
    if let Some(st) = status {
        params.insert("status".to_string(), json!(st));
    }
    context
        .invoke_capability(ExtensionCapability::DeviceList, &Value::Object(params))
        .await
        .map_err(|e| e.to_string())
}

/// Update a device's connection status (`"connected"`/`"online"`,
/// `"disconnected"`/`"offline"`, `"connecting"`, or `"error"`).
pub async fn update_device_status(
    context: &Context,
    device_id: &str,
    status: &str,
    reason: Option<&str>,
) -> Result<Value, CapabilityError> {
    let mut params = json!({
        "device_id": device_id,
        "status": status,
    });
    if let Some(r) = reason {
        params["reason"] = json!(r);
    }
    context
        .invoke_capability(ExtensionCapability::DeviceStatusUpdate, &params)
        .await
        .map_err(|e| e.to_string())
}

// ============================================================================
// Tests
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn test_capability_error_type() {
        let err: CapabilityError = "test error".to_string();
        assert_eq!(err, "test error");
    }

    #[test]
    fn test_device_capability_names() {
        // Test that capability names are correctly defined
    }

    #[test]
    fn test_json_construction() {
        // Test that we can construct the JSON payloads correctly
        let params = json!({
            "device_id": "device-1",
            "metric": "temperature",
        });

        assert_eq!(params["device_id"], "device-1");
        assert_eq!(params["metric"], "temperature");
    }

    #[test]
    fn test_aggregation_params() {
        let params = json!({
            "device_id": "device-1",
            "metric": "temp",
            "start": 1000i64,
            "end": 2000i64,
            "aggregation": "avg",
        });

        assert_eq!(params["aggregation"], "avg");
        assert_eq!(params["start"], 1000);
    }

    #[test]
    fn test_metric_value_serialization() {
        // Test integer
        let v = json!(42i64);
        assert_eq!(v, json!(42));

        // Test float
        let v = json!(23.5f64);
        assert!((v.as_f64().unwrap() - 23.5).abs() < 0.001);

        // Test string
        let v = json!("active");
        assert_eq!(v, json!("active"));

        // Test boolean
        let v = json!(true);
        assert_eq!(v, json!(true));
    }

    #[test]
    fn test_nested_json() {
        let params = json!({
            "device_id": "sensor-1",
            "metrics": [
                {"name": "temp", "value": 23.5},
                {"name": "humidity", "value": 65.0},
            ]
        });

        let metrics = params["metrics"].as_array().unwrap();
        assert_eq!(metrics.len(), 2);
        assert_eq!(metrics[0]["name"], "temp");
    }

    #[test]
    fn test_extract_metric_value_nested_and_flat() {
        let host_payload = json!({
            "device_id": "sensor-1",
            "name": "Temp Sensor",
            "status": "connected",
            "last_seen": 1_700_000_000,
            "timestamp": 1_700_000_001,
            "metrics": {
                "temperature": { "value": 22.5, "timestamp": 1_700_000_000, "quality": 1.0 },
                "online": { "value": true, "timestamp": 1_700_000_000, "quality": 1.0 },
                "raw_scalar": 42
            }
        });
        assert_eq!(
            extract_metric_value(&host_payload, "temperature"),
            Some(json!(22.5))
        );
        let parsed: f64 =
            serde_json::from_value(extract_metric_value(&host_payload, "temperature").unwrap())
                .unwrap();
        assert!((parsed - 22.5).abs() < f64::EPSILON);
        assert_eq!(
            extract_metric_value(&host_payload, "online"),
            Some(json!(true))
        );
        assert_eq!(
            extract_metric_value(&host_payload, "raw_scalar"),
            Some(json!(42))
        );
        assert_eq!(extract_metric_value(&host_payload, "missing"), None);
        // Must NEVER leak top-level device envelope keys as fake metrics.
        assert_eq!(extract_metric_value(&host_payload, "status"), None);
        assert_eq!(extract_metric_value(&host_payload, "name"), None);
        assert_eq!(extract_metric_value(&host_payload, "device_id"), None);
        assert_eq!(extract_metric_value(&host_payload, "timestamp"), None);

        let flat = json!({ "temp": 19.0 });
        assert_eq!(extract_metric_value(&flat, "temp"), Some(json!(19.0)));

        // `"metrics": null` must NOT fall back to top-level envelope keys.
        let null_metrics = json!({ "status": "connected", "metrics": null });
        assert_eq!(extract_metric_value(&null_metrics, "status"), None);

        // User JSON object metric with extra keys must NOT be stripped as a DataPoint envelope.
        let user_obj = json!({
            "metrics": {
                "reading": { "value": 1, "timestamp": 2, "extra": "keep-me" }
            }
        });
        assert_eq!(
            extract_metric_value(&user_obj, "reading"),
            Some(json!({ "value": 1, "timestamp": 2, "extra": "keep-me" }))
        );

        // Externally-tagged `MetricValue` wire values must unwrap cleanly.
        let tagged = json!({
            "metrics": {
                "temp": { "value": { "Float": 22.5 }, "timestamp": 1_700_000_000, "quality": 1.0 },
                "cnt": { "value": { "Integer": 42 }, "timestamp": 1_700_000_000 },
                "empty": { "value": "Null", "timestamp": 1_700_000_000 }
            }
        });
        assert_eq!(extract_metric_value(&tagged, "temp"), Some(json!(22.5)));
        assert_eq!(extract_metric_value(&tagged, "cnt"), Some(json!(42)));
        assert_eq!(extract_metric_value(&tagged, "empty"), Some(Value::Null));
    }
}

//! Built-in Capability Providers
//!
//! This module provides implementations of ExtensionCapabilityProvider
//! for the core capabilities provided by the NeoMind system.
//!
//! # Architecture
//!
//! These providers use service injection via `CapabilityServices` which holds
//! `Arc<dyn Any>` references. Services are downcast to their concrete types
//! when needed, avoiding the need for separate trait definitions.

use async_trait::async_trait;
use serde_json::{Value, json};
use std::sync::Arc;

use neomind_core::EventBus;
use neomind_core::extension::{
    CapabilityError, CapabilityManifest, CapabilityServices, ExtensionCapability,
    ExtensionCapabilityProvider, keys,
};
use neomind_devices::{DeviceService, TimeSeriesStorage};
use neomind_rules::{RuleEngine, RuleId};

// ============================================================================
// Device Capability Provider
// ============================================================================

/// Provider for device-related capabilities
pub struct DeviceCapabilityProvider {
    services: CapabilityServices,
}

impl DeviceCapabilityProvider {
    pub fn new(services: CapabilityServices) -> Self {
        Self { services }
    }

    async fn handle_metrics_read(&self, params: &Value) -> Result<Value, CapabilityError> {
        let device_id = params
            .get("device_id")
            .and_then(|v| v.as_str())
            .ok_or_else(|| CapabilityError::InvalidParameters("Missing device_id".to_string()))?;

        let device_service: Arc<DeviceService> = self
            .services
            .get::<DeviceService>(keys::DEVICE_SERVICE)
            .ok_or(CapabilityError::NotAvailable(
                ExtensionCapability::DeviceMetricsRead,
            ))?;

        let telemetry_storage: Arc<TimeSeriesStorage> = self
            .services
            .get::<TimeSeriesStorage>(keys::TELEMETRY_STORAGE)
            .ok_or(CapabilityError::NotAvailable(
                ExtensionCapability::DeviceMetricsRead,
            ))?;

        let device = device_service.get_device(device_id).ok_or_else(|| {
            CapabilityError::InvalidParameters(format!("Device '{}' not found", device_id))
        })?;

        let health = device_service.get_device_health().await;
        let device_health = health.get(device_id);

        let mut metrics = serde_json::Map::new();
        if let Some(template) = device_service.get_template(&device.device_type) {
            let metric_names: Vec<&str> =
                template.metrics.iter().map(|m| m.name.as_str()).collect();
            if !metric_names.is_empty()
                && let Ok(latest_map) = telemetry_storage
                    .latest_batch(&format!("device:{}", device_id), &metric_names)
                    .await
            {
                for (name, latest) in latest_map {
                    metrics.insert(
                        name,
                        json!({
                            "value": latest.value.to_json_value(),
                            "timestamp": latest.timestamp,
                            "quality": latest.quality,
                        }),
                    );
                }
            }
        }

        Ok(json!({
            "device_id": device_id,
            "name": device.name,
            "device_type": device.device_type,
            "status": device_health.map(|h| format!("{:?}", h.status)).unwrap_or_else(|| "unknown".to_string()),
            "last_seen": device_health.map(|h| h.last_seen).unwrap_or(0),
            "metrics": metrics,
            "timestamp": chrono::Utc::now().timestamp_millis(),
        }))
    }

    async fn handle_metrics_write(&self, params: &Value) -> Result<Value, CapabilityError> {
        let device_id = params
            .get("device_id")
            .and_then(|v| v.as_str())
            .ok_or_else(|| CapabilityError::InvalidParameters("Missing device_id".to_string()))?;

        let default_ts_raw = params
            .get("timestamp")
            .and_then(|v| v.as_i64())
            .unwrap_or_else(|| chrono::Utc::now().timestamp_millis());

        let normalize_ts = |raw: i64| -> i64 {
            if raw > 10_000_000_000_000_000 {
                raw / 1_000_000_000
            } else if raw > 10_000_000_000_000 {
                raw / 1_000_000
            } else if raw > 10_000_000_000 {
                raw / 1000
            } else {
                raw
            }
        };

        // Accept both single `{"device_id", "metric", "value"}` and batch
        // `{"device_id", "metrics": [{"metric"|"name", "value", "timestamp"}, ...]}`.
        let items: Vec<(String, Value, i64)> =
            if let Some(arr) = params.get("metrics").and_then(|v| v.as_array()) {
                if arr.is_empty() {
                    return Err(CapabilityError::InvalidParameters(
                        "Empty 'metrics' array".to_string(),
                    ));
                }
                const MAX_BATCH_METRICS: usize = 256;
                if arr.len() > MAX_BATCH_METRICS {
                    return Err(CapabilityError::InvalidParameters(format!(
                        "Batch 'metrics' array exceeds max size ({MAX_BATCH_METRICS})"
                    )));
                }
                let mut out = Vec::with_capacity(arr.len());
                for item in arr {
                    let name = item
                        .get("metric")
                        .or_else(|| item.get("name"))
                        .and_then(|v| v.as_str())
                        .ok_or_else(|| {
                            CapabilityError::InvalidParameters(
                                "Each item in 'metrics' must have 'metric' or 'name'".to_string(),
                            )
                        })?
                        .to_string();
                    let val = item.get("value").cloned().ok_or_else(|| {
                        CapabilityError::InvalidParameters(format!(
                            "Missing 'value' for metric '{name}'"
                        ))
                    })?;
                    let ts = item
                        .get("timestamp")
                        .and_then(|v| v.as_i64())
                        .map(normalize_ts)
                        .unwrap_or_else(|| normalize_ts(default_ts_raw));
                    out.push((name, val, ts));
                }
                out
            } else {
                let metric = params
                    .get("metric")
                    .and_then(|v| v.as_str())
                    .ok_or_else(|| {
                        CapabilityError::InvalidParameters(
                            "Missing 'metric' (or 'metrics' array)".to_string(),
                        )
                    })?;
                let value = params.get("value").cloned().ok_or_else(|| {
                    CapabilityError::InvalidParameters("Missing value".to_string())
                })?;
                vec![(metric.to_string(), value, normalize_ts(default_ts_raw))]
            };

        let telemetry_storage: Arc<TimeSeriesStorage> = self
            .services
            .get::<TimeSeriesStorage>(keys::TELEMETRY_STORAGE)
            .ok_or(CapabilityError::NotAvailable(
                ExtensionCapability::DeviceMetricsWrite,
            ))?;

        let device_service = self.services.get::<DeviceService>(keys::DEVICE_SERVICE);
        let event_bus = self.services.get::<EventBus>(keys::EVENT_BUS);
        let data_dir = self
            .services
            .get::<std::path::PathBuf>(keys::DATA_DIR)
            .map(|p| (*p).clone())
            .unwrap_or_else(neomind_core::paths::data_dir);

        let write_source_id = format!("device:{}", device_id);
        let mut max_ts = 0i64;
        let single_metric_name = (items.len() == 1).then(|| items[0].0.clone());
        let written = items.len();

        use neomind_devices::mdl::MetricValue;
        for (metric, value, timestamp_secs) in items {
            max_ts = max_ts.max(timestamp_secs);
            // Preserve integer precision instead of coercing all JSON numbers to Float.
            let mut metric_value = match &value {
                Value::Number(n) => {
                    if let Some(i) = n.as_i64() {
                        MetricValue::Integer(i)
                    } else {
                        MetricValue::Float(n.as_f64().unwrap_or(0.0))
                    }
                }
                Value::String(s) => MetricValue::String(s.clone()),
                Value::Bool(b) => MetricValue::Boolean(*b),
                _ => MetricValue::String(value.to_string()),
            };

            if let MetricValue::String(ref raw) = metric_value
                && neomind_devices::image_storage::looks_like_base64_image(raw)
            {
                let raw_owned = raw.clone();
                let dev_id = device_id.to_string();
                let met_name = metric.clone();
                let dir = data_dir.clone();
                match tokio::task::spawn_blocking(move || {
                    let bytes =
                        neomind_devices::image_storage::try_decode_base64_image(&raw_owned)?;
                    Some(neomind_devices::image_storage::save_image_binary(
                        &dev_id,
                        &met_name,
                        timestamp_secs,
                        &bytes,
                        &dir,
                    ))
                })
                .await
                {
                    Ok(Some(Ok(url))) => metric_value = MetricValue::String(url),
                    Ok(Some(Err(e))) => {
                        tracing::warn!(
                            device_id = %device_id,
                            metric = %metric,
                            error = %e,
                            "Failed to externalize capability base64 image metric; keeping inline value"
                        );
                    }
                    Ok(None) => {}
                    Err(e) => {
                        tracing::warn!(
                            device_id = %device_id,
                            metric = %metric,
                            error = %e,
                            "Capability image externalization blocking task failed; keeping inline value"
                        );
                    }
                }
            }

            let data_point = neomind_devices::telemetry::DataPoint {
                timestamp: timestamp_secs,
                value: metric_value.clone(),
                quality: Some(1.0),
                metadata: None,
            };

            telemetry_storage
                .write(&write_source_id, &metric, data_point)
                .await
                .map_err(|e| CapabilityError::ProviderError(e.to_string()))?;

            if let Some(ref bus) = event_bus {
                use neomind_core::event::MetricValue as EventMetricValue;

                let event_value = match &metric_value {
                    MetricValue::Float(f) => EventMetricValue::Float(*f),
                    MetricValue::String(s) => EventMetricValue::String(s.clone()),
                    MetricValue::Boolean(b) => EventMetricValue::Boolean(*b),
                    MetricValue::Integer(i) => EventMetricValue::Integer(*i),
                    MetricValue::Array(arr) => EventMetricValue::Json(
                        serde_json::to_value(arr).unwrap_or(serde_json::Value::Null),
                    ),
                    MetricValue::Binary(bin) => {
                        EventMetricValue::String(format!("{} bytes", bin.len()))
                    }
                    MetricValue::Null => EventMetricValue::String("null".to_string()),
                };

                bus.publish(neomind_core::NeoMindEvent::DeviceMetric {
                    device_id: device_id.to_string(),
                    metric,
                    value: event_value,
                    timestamp: timestamp_secs,
                    quality: Some(1.0),
                    is_virtual: Some(true),
                })
                .await;
            }
        }

        if let Some(device_service) = device_service
            && max_ts > 0
        {
            device_service.update_last_seen(device_id, max_ts).await;
        }

        // Stop echoing raw (potentially huge base64 image) values back over IPC.
        let mut resp = json!({
            "success": true,
            "device_id": device_id,
            "written": written,
            "timestamp": max_ts,
            "is_virtual": true,
        });
        if let Some(m) = single_metric_name {
            resp["metric"] = json!(m);
        }
        Ok(resp)
    }

    async fn handle_device_list(&self, params: &Value) -> Result<Value, CapabilityError> {
        let device_service: Arc<DeviceService> = self
            .services
            .get::<DeviceService>(keys::DEVICE_SERVICE)
            .ok_or(CapabilityError::NotAvailable(
                ExtensionCapability::DeviceList,
            ))?;

        let device_type_filter = params
            .get("device_type")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty());
        let status_filter = params
            .get("status")
            .and_then(|v| v.as_str())
            .map(|s| s.to_ascii_lowercase())
            .filter(|s| !s.is_empty());

        let devices = match device_type_filter {
            Some(dt) => device_service.list_devices_by_type(dt),
            None => device_service.list_devices(),
        };

        let mut list = Vec::with_capacity(devices.len());
        for d in devices {
            let conn = device_service
                .get_device_connection_status(&d.device_id)
                .await;
            let status_str = match conn {
                neomind_devices::adapter::ConnectionStatus::Connected => "connected",
                neomind_devices::adapter::ConnectionStatus::Disconnected => "disconnected",
                neomind_devices::adapter::ConnectionStatus::Connecting => "connecting",
                neomind_devices::adapter::ConnectionStatus::Reconnecting => "reconnecting",
                neomind_devices::adapter::ConnectionStatus::Error => "error",
            };
            if let Some(ref want) = status_filter {
                let matches = match want.as_str() {
                    "online" | "connected" => status_str == "connected",
                    "offline" | "disconnected" => status_str == "disconnected",
                    other => status_str == other,
                };
                if !matches {
                    continue;
                }
            }
            list.push(json!({
                "device_id": d.device_id,
                "name": d.name,
                "device_type": d.device_type,
                "status": status_str,
            }));
        }

        let total = list.len();
        Ok(json!({
            "success": true,
            "devices": list,
            "total": total,
        }))
    }

    async fn handle_device_status_update(&self, params: &Value) -> Result<Value, CapabilityError> {
        let device_id = params
            .get("device_id")
            .and_then(|v| v.as_str())
            .ok_or_else(|| CapabilityError::InvalidParameters("Missing device_id".to_string()))?;
        let status_raw = params
            .get("status")
            .and_then(|v| v.as_str())
            .ok_or_else(|| CapabilityError::InvalidParameters("Missing status".to_string()))?;
        let _reason = params
            .get("reason")
            .and_then(|v| v.as_str())
            .unwrap_or("updated by extension");

        let device_service: Arc<DeviceService> = self
            .services
            .get::<DeviceService>(keys::DEVICE_SERVICE)
            .ok_or(CapabilityError::NotAvailable(
                ExtensionCapability::DeviceStatusUpdate,
            ))?;

        let caller_ext_id = params.get("_extension_id").and_then(|v| v.as_str());
        let Some(existing) = device_service.get_device(device_id) else {
            return Err(CapabilityError::InvalidParameters(format!(
                "Device '{}' not found",
                device_id
            )));
        };
        // Allow claiming legacy persisted extension devices (`adapter_type == "extension"` with `adapter_id: None`).
        let is_legacy_unowned_extension =
            existing.adapter_type == "extension" && existing.adapter_id.is_none();
        if let Some(ext_id) = caller_ext_id
            && existing.adapter_id.as_deref() != Some(ext_id)
            && !is_legacy_unowned_extension
        {
            return Err(CapabilityError::ProviderError(format!(
                "Permission denied: Extension '{}' cannot update status of device '{}' (owned by '{:?}')",
                ext_id, device_id, existing.adapter_id
            )));
        }

        use neomind_devices::adapter::ConnectionStatus;
        let conn_status = match status_raw.to_ascii_lowercase().as_str() {
            "connected" | "online" => ConnectionStatus::Connected,
            "disconnected" | "offline" => ConnectionStatus::Disconnected,
            "connecting" => ConnectionStatus::Connecting,
            "reconnecting" => ConnectionStatus::Reconnecting,
            "error" => ConnectionStatus::Error,
            other => {
                return Err(CapabilityError::InvalidParameters(format!(
                    "Invalid status '{other}' (expected connected/online, disconnected/offline, connecting, reconnecting, or error)"
                )));
            }
        };

        tracing::info!(
            device_id = %device_id,
            status = %status_raw,
            reason = %_reason,
            extension_id = ?caller_ext_id,
            "Extension updated device status"
        );
        device_service
            .update_device_status(device_id, conn_status)
            .await;

        Ok(json!({
            "success": true,
            "device_id": device_id,
            "status": status_raw,
        }))
    }

    async fn handle_device_control(&self, params: &Value) -> Result<Value, CapabilityError> {
        let device_id = params
            .get("device_id")
            .and_then(|v| v.as_str())
            .ok_or_else(|| CapabilityError::InvalidParameters("Missing device_id".to_string()))?;

        let command = params
            .get("command")
            .and_then(|v| v.as_str())
            .ok_or_else(|| CapabilityError::InvalidParameters("Missing command".to_string()))?;

        let cmd_params = params.get("params").cloned().unwrap_or(json!({}));

        let device_service: Arc<DeviceService> = self
            .services
            .get::<DeviceService>(keys::DEVICE_SERVICE)
            .ok_or(CapabilityError::NotAvailable(
                ExtensionCapability::DeviceControl,
            ))?;

        let params_map: std::collections::HashMap<String, Value> = if cmd_params.is_object() {
            cmd_params
                .as_object()
                .map(|obj| obj.iter().map(|(k, v)| (k.clone(), v.clone())).collect())
                .unwrap_or_default()
        } else {
            std::collections::HashMap::new()
        };

        device_service
            .send_command(device_id, command, params_map)
            .await
            .map(|result| {
                json!({
                    "success": true,
                    "device_id": device_id,
                    "command": command,
                    "result": result,
                })
            })
            .map_err(|e| CapabilityError::ProviderError(e.to_string()))
    }

    async fn handle_template_register(&self, params: &Value) -> Result<Value, CapabilityError> {
        let device_type = params
            .get("device_type")
            .and_then(|v| v.as_str())
            .ok_or_else(|| CapabilityError::InvalidParameters("Missing device_type".to_string()))?;

        let name = params
            .get("name")
            .and_then(|v| v.as_str())
            .ok_or_else(|| CapabilityError::InvalidParameters("Missing name".to_string()))?;

        let description = params
            .get("description")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();

        let categories = params
            .get("categories")
            .and_then(|v| v.as_array())
            .map(|arr| {
                arr.iter()
                    .filter_map(|v| v.as_str().map(String::from))
                    .collect()
            })
            .unwrap_or_default();

        let metrics = params
            .get("metrics")
            .and_then(|v| v.as_array())
            .map(|arr| arr.iter().filter_map(parse_metric_from_json).collect())
            .unwrap_or_default();

        let commands = params
            .get("commands")
            .and_then(|v| v.as_array())
            .map(|arr| arr.iter().filter_map(parse_command_from_json).collect())
            .unwrap_or_default();

        let device_service: Arc<DeviceService> = self
            .services
            .get::<DeviceService>(keys::DEVICE_SERVICE)
            .ok_or(CapabilityError::NotAvailable(
                ExtensionCapability::DeviceTemplateRegister,
            ))?;

        let template = neomind_devices::DeviceTypeTemplate {
            device_type: device_type.to_string(),
            name: name.to_string(),
            description,
            categories,
            mode: neomind_devices::DeviceTypeMode::Full,
            metrics,
            uplink_samples: vec![],
            commands,
            default_offline_timeout_secs: None,
            store_raw: None,
            builtin_version: None,
            ct_prov: None,
        };

        device_service
            .register_template(template)
            .await
            .map_err(|e| CapabilityError::ProviderError(e.to_string()))?;

        Ok(json!({
            "success": true,
            "device_type": device_type,
        }))
    }

    async fn handle_device_register(&self, params: &Value) -> Result<Value, CapabilityError> {
        let device_id = params
            .get("device_id")
            .and_then(|v| v.as_str())
            .ok_or_else(|| CapabilityError::InvalidParameters("Missing device_id".to_string()))?;

        let name = params
            .get("name")
            .and_then(|v| v.as_str())
            .ok_or_else(|| CapabilityError::InvalidParameters("Missing name".to_string()))?;

        let device_type = params
            .get("device_type")
            .and_then(|v| v.as_str())
            .ok_or_else(|| CapabilityError::InvalidParameters("Missing device_type".to_string()))?;

        let connection_config: neomind_devices::ConnectionConfig = params
            .get("connection_config")
            .map(|v| serde_json::from_value(v.clone()).unwrap_or_default())
            .unwrap_or_default();

        let device_service: Arc<DeviceService> = self
            .services
            .get::<DeviceService>(keys::DEVICE_SERVICE)
            .ok_or(CapabilityError::NotAvailable(
                ExtensionCapability::DeviceRegister,
            ))?;

        // [unit fix] DeviceConfig.last_seen is SECONDS (every other write
        // path uses timestamp(); the API decodes it with from_timestamp(secs)).
        // This wrote millis — extension-registered devices showed last_seen
        // ≈ year 58000 until their first real telemetry overwrote it.
        let now_secs = chrono::Utc::now().timestamp();

        // Extract extension_id injected by the IPC layer for routing commands back
        let adapter_id = params
            .get("_extension_id")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string());

        // Prevent cross-extension / MQTT device takeover via `device_register`
        // (DeviceRegistry::register_device updates existing entries in place), while
        // allowing bridge extensions to re-claim legacy `adapter_type == "extension", adapter_id: None` devices.
        if let Some(ref ext_id) = adapter_id
            && let Some(existing) = device_service.get_device(device_id)
            && existing.adapter_id.as_deref() != Some(ext_id.as_str())
            && !(existing.adapter_type == "extension" && existing.adapter_id.is_none())
        {
            return Err(CapabilityError::ProviderError(format!(
                "Permission denied: Extension '{}' cannot overwrite existing device '{}' (owned by '{:?}')",
                ext_id, device_id, existing.adapter_id
            )));
        }

        let config = neomind_devices::DeviceConfig {
            device_id: device_id.to_string(),
            name: name.to_string(),
            device_type: device_type.to_string(),
            adapter_type: "extension".to_string(),
            connection_config,
            adapter_id,
            last_seen: now_secs,
            offline_timeout_secs: None,
        };

        device_service
            .register_device(config)
            .await
            .map_err(|e| CapabilityError::ProviderError(e.to_string()))?;

        // Mark extension-registered devices as connected immediately
        device_service
            .update_device_status(device_id, neomind_devices::ConnectionStatus::Connected)
            .await;

        Ok(json!({
            "success": true,
            "device_id": device_id,
        }))
    }

    async fn handle_device_unregister(&self, params: &Value) -> Result<Value, CapabilityError> {
        let device_id = params
            .get("device_id")
            .and_then(|v| v.as_str())
            .ok_or_else(|| CapabilityError::InvalidParameters("Missing device_id".to_string()))?;

        let device_service: Arc<DeviceService> = self
            .services
            .get::<DeviceService>(keys::DEVICE_SERVICE)
            .ok_or(CapabilityError::NotAvailable(
                ExtensionCapability::DeviceUnregister,
            ))?;

        // Enforce host-side device ownership when invoked by an extension:
        // an extension may only unregister devices whose adapter_id matches its own ID.
        if let Some(ext_id) = params.get("_extension_id").and_then(|v| v.as_str()) {
            let device = device_service.get_device(device_id).ok_or_else(|| {
                CapabilityError::InvalidParameters(format!("Device '{}' not found", device_id))
            })?;
            if device.adapter_id.as_deref() != Some(ext_id) {
                tracing::warn!(
                    extension_id = %ext_id,
                    device_id = %device_id,
                    device_owner = ?device.adapter_id,
                    "Rejected unauthorized device_unregister attempt"
                );
                return Err(CapabilityError::ProviderError(format!(
                    "Permission denied: extension '{}' cannot unregister device '{}' owned by {:?}",
                    ext_id, device_id, device.adapter_id
                )));
            }
        }

        device_service
            .unregister_device(device_id)
            .await
            .map_err(|e| CapabilityError::ProviderError(e.to_string()))?;

        Ok(json!({
            "success": true,
            "device_id": device_id,
        }))
    }
}

#[async_trait]
impl ExtensionCapabilityProvider for DeviceCapabilityProvider {
    fn capability_manifest(&self) -> CapabilityManifest {
        CapabilityManifest {
            capabilities: vec![
                ExtensionCapability::DeviceMetricsRead,
                ExtensionCapability::DeviceMetricsWrite,
                ExtensionCapability::DeviceControl,
                ExtensionCapability::DeviceTemplateRegister,
                ExtensionCapability::DeviceRegister,
                ExtensionCapability::DeviceUnregister,
                ExtensionCapability::DeviceList,
                ExtensionCapability::DeviceStatusUpdate,
            ],
            api_version: "v1".to_string(),
            min_core_version: env!("CARGO_PKG_VERSION").to_string(),
            package_name: "neomind-api::device".to_string(),
        }
    }

    async fn invoke_capability(
        &self,
        capability: ExtensionCapability,
        params: &Value,
    ) -> Result<Value, CapabilityError> {
        match capability {
            ExtensionCapability::DeviceMetricsRead => self.handle_metrics_read(params).await,
            ExtensionCapability::DeviceMetricsWrite => self.handle_metrics_write(params).await,
            ExtensionCapability::DeviceControl => self.handle_device_control(params).await,
            ExtensionCapability::DeviceTemplateRegister => {
                self.handle_template_register(params).await
            }
            ExtensionCapability::DeviceRegister => self.handle_device_register(params).await,
            ExtensionCapability::DeviceUnregister => self.handle_device_unregister(params).await,
            ExtensionCapability::DeviceList => self.handle_device_list(params).await,
            ExtensionCapability::DeviceStatusUpdate => {
                self.handle_device_status_update(params).await
            }
            _ => Err(CapabilityError::NotAvailable(capability)),
        }
    }
}

// ============================================================================
// Event Capability Provider
// ============================================================================

/// Bounded buffer capacity for each dynamic event subscription.
const DYNAMIC_EVENT_SUB_BUFFER_CAP: usize = 256;

struct DynamicEventSub {
    info: EventSubscriptionInfo,
    buffer: Arc<parking_lot::Mutex<std::collections::VecDeque<Value>>>,
    task: tokio::task::JoinHandle<()>,
}

/// Provider for event-related capabilities
pub struct EventCapabilityProvider {
    event_bus: Arc<EventBus>,
    subscriptions:
        std::sync::Arc<parking_lot::RwLock<std::collections::HashMap<String, DynamicEventSub>>>,
    /// Retained for backwards-compatible constructors.
    #[allow(dead_code)]
    event_dispatcher: Option<std::sync::Arc<neomind_core::extension::EventDispatcher>>,
}

#[derive(Debug, Clone)]
pub struct EventSubscriptionInfo {
    pub subscription_id: String,
    pub event_types: Vec<String>,
    pub filter: Option<Value>,
    pub extension_id: Option<String>,
    pub created_at: i64,
}

const MAX_DYNAMIC_SUBS_PER_EXTENSION: usize = 16;
const MAX_DYNAMIC_SUBS_GLOBAL: usize = 256;

fn event_type_matches(patterns: &[String], event_type: &str) -> bool {
    patterns
        .iter()
        .any(|p| neomind_core::extension::EventDispatcher::pattern_matches(p, event_type))
}

impl EventCapabilityProvider {
    pub fn new(event_bus: Arc<EventBus>) -> Self {
        Self {
            event_bus,
            subscriptions: std::sync::Arc::new(parking_lot::RwLock::new(
                std::collections::HashMap::new(),
            )),
            event_dispatcher: None,
        }
    }

    /// Create with event dispatcher for dynamic subscription support
    pub fn with_dispatcher(
        event_bus: Arc<EventBus>,
        event_dispatcher: std::sync::Arc<neomind_core::extension::EventDispatcher>,
    ) -> Self {
        Self {
            event_bus,
            subscriptions: std::sync::Arc::new(parking_lot::RwLock::new(
                std::collections::HashMap::new(),
            )),
            event_dispatcher: Some(event_dispatcher),
        }
    }

    fn handle_event_publish(&self, params: &Value) -> Result<Value, CapabilityError> {
        let event_type = params
            .get("event_type")
            .and_then(|v| v.as_str())
            .ok_or_else(|| CapabilityError::InvalidParameters("Missing event_type".to_string()))?;

        let mut payload = params.get("payload").cloned().unwrap_or(json!({}));

        if let Some(ext_id) = params.get("_extension_id").and_then(|v| v.as_str()) {
            match &mut payload {
                Value::Object(map) => {
                    map.insert(
                        "_source_extension_id".to_string(),
                        Value::String(ext_id.to_string()),
                    );
                }
                _ => {
                    payload = json!({
                        "value": payload,
                        "_source_extension_id": ext_id,
                    });
                }
            }
        }

        self.event_bus
            .publish_sync(neomind_core::event::NeoMindEvent::Custom {
                event_type: event_type.to_string(),
                data: payload,
            });

        Ok(json!({
            "success": true,
            "event_type": event_type,
        }))
    }

    fn handle_event_subscribe(&self, params: &Value) -> Result<Value, CapabilityError> {
        let subscription = params.get("subscription").ok_or_else(|| {
            CapabilityError::InvalidParameters("Missing subscription".to_string())
        })?;

        // Always derive owner authoritatively from host-injected `_extension_id`
        // (never fall back to caller-supplied `subscription.extension_id`).
        let extension_id = params
            .get("_extension_id")
            .and_then(|v| v.as_str())
            .unwrap_or("unknown");

        let event_types: Vec<String> = subscription
            .get("event_types")
            .and_then(|v| v.as_array())
            .ok_or_else(|| CapabilityError::InvalidParameters("Missing event_types".to_string()))?
            .iter()
            .filter_map(|v| v.as_str())
            .filter(|s| !s.is_empty())
            .map(String::from)
            .collect();

        if event_types.is_empty() {
            return Err(CapabilityError::InvalidParameters(
                "No valid non-empty event types specified".to_string(),
            ));
        }

        // Enforce per-extension and global dynamic subscription caps.
        {
            let subs = self.subscriptions.read();
            if subs.len() >= MAX_DYNAMIC_SUBS_GLOBAL {
                return Err(CapabilityError::ProviderError(format!(
                    "Global dynamic event subscription limit ({MAX_DYNAMIC_SUBS_GLOBAL}) reached"
                )));
            }
            let per_ext = subs
                .values()
                .filter(|s| s.info.extension_id.as_deref() == Some(extension_id))
                .count();
            if per_ext >= MAX_DYNAMIC_SUBS_PER_EXTENSION {
                return Err(CapabilityError::ProviderError(format!(
                    "Per-extension dynamic event subscription limit ({MAX_DYNAMIC_SUBS_PER_EXTENSION}) reached for '{extension_id}'"
                )));
            }
        }

        let subscription_id = uuid::Uuid::new_v4().to_string();
        let filter = subscription.get("filters").cloned();
        let subscription_info = EventSubscriptionInfo {
            subscription_id: subscription_id.clone(),
            event_types: event_types.clone(),
            filter: filter.clone(),
            extension_id: Some(extension_id.to_string()),
            created_at: chrono::Utc::now().timestamp_millis(),
        };

        let buffer = Arc::new(parking_lot::Mutex::new(
            std::collections::VecDeque::with_capacity(DYNAMIC_EVENT_SUB_BUFFER_CAP.min(64)),
        ));
        let buffer_clone = buffer.clone();
        let mut rx = self.event_bus.subscribe();
        let patterns = event_types.clone();
        let owner_ext_id = extension_id.to_string();

        let task = tokio::spawn(async move {
            while let Some((event, meta)) = rx.recv().await {
                // Prevent feedback loops and avoid leaking chat stream tokens to extensions.
                if event.is_virtual_metric()
                    || matches!(event, neomind_core::NeoMindEvent::AgentStreamChunk { .. })
                {
                    continue;
                }
                if let neomind_core::NeoMindEvent::ExtensionOutput {
                    extension_id: ref src_ext,
                    ..
                } = event
                    && src_ext == &owner_ext_id
                {
                    continue;
                }
                if let neomind_core::NeoMindEvent::Custom { ref data, .. } = event
                    && data.get("_source_extension_id").and_then(|v| v.as_str())
                        == Some(owner_ext_id.as_str())
                {
                    continue;
                }
                let et = event.type_name_owned();
                if !event_type_matches(&patterns, &et) {
                    continue;
                }
                let payload = serde_json::to_value(&event).unwrap_or(Value::Null);
                if let Some(ref f) = filter {
                    if let Some(dev_filter) = f.get("device_id").and_then(|v| v.as_str())
                        && payload.get("device_id").and_then(|v| v.as_str()) != Some(dev_filter)
                    {
                        continue;
                    }
                    if let Some(src_filter) = f.get("source").and_then(|v| v.as_str()) {
                        let matches_payload =
                            payload.get("source").and_then(|v| v.as_str()) == Some(src_filter);
                        let matches_meta = meta.source == src_filter;
                        if !matches_payload && !matches_meta {
                            continue;
                        }
                    }
                    if let Some(ext_filter) = f.get("extension_id").and_then(|v| v.as_str()) {
                        let matches_top = payload.get("extension_id").and_then(|v| v.as_str())
                            == Some(ext_filter);
                        let matches_data = payload
                            .get("data")
                            .and_then(|d| d.get("_source_extension_id"))
                            .and_then(|v| v.as_str())
                            == Some(ext_filter);
                        if !matches_top && !matches_data {
                            continue;
                        }
                    }
                    if let Some(agent_filter) = f.get("agent_id").and_then(|v| v.as_str())
                        && payload.get("agent_id").and_then(|v| v.as_str()) != Some(agent_filter)
                    {
                        continue;
                    }
                    if let Some(rule_filter) = f.get("rule_id").and_then(|v| v.as_str())
                        && payload.get("rule_id").and_then(|v| v.as_str()) != Some(rule_filter)
                    {
                        continue;
                    }
                }
                let entry = json!({
                    "event_type": et,
                    "payload": payload,
                    "timestamp": chrono::Utc::now().timestamp_millis(),
                });
                let mut buf = buffer_clone.lock();
                if buf.len() >= DYNAMIC_EVENT_SUB_BUFFER_CAP {
                    buf.pop_front();
                }
                buf.push_back(entry);
            }
        });

        // Atomically re-check caps under write lock so concurrent calls cannot bypass limits.
        {
            let mut subs = self.subscriptions.write();
            if subs.len() >= MAX_DYNAMIC_SUBS_GLOBAL {
                task.abort();
                return Err(CapabilityError::ProviderError(format!(
                    "Global dynamic event subscription limit ({MAX_DYNAMIC_SUBS_GLOBAL}) reached"
                )));
            }
            let per_ext = subs
                .values()
                .filter(|s| s.info.extension_id.as_deref() == Some(extension_id))
                .count();
            if per_ext >= MAX_DYNAMIC_SUBS_PER_EXTENSION {
                task.abort();
                return Err(CapabilityError::ProviderError(format!(
                    "Per-extension dynamic event subscription limit ({MAX_DYNAMIC_SUBS_PER_EXTENSION}) reached for '{extension_id}'"
                )));
            }
            subs.insert(
                subscription_id.clone(),
                DynamicEventSub {
                    info: subscription_info,
                    buffer,
                    task,
                },
            );
        }

        Ok(json!({
            "success": true,
            "subscription_id": subscription_id,
            "event_types": event_types,
        }))
    }

    fn handle_event_poll(&self, params: &Value) -> Result<Value, CapabilityError> {
        let subscription_id = params
            .get("subscription_id")
            .and_then(|v| v.as_str())
            .ok_or_else(|| {
                CapabilityError::InvalidParameters("Missing subscription_id".to_string())
            })?;
        let limit = params
            .get("limit")
            .and_then(|v| v.as_u64())
            .map(|n| n.clamp(1, 256) as usize)
            .unwrap_or(50);

        let caller_ext_id = params.get("_extension_id").and_then(|v| v.as_str());
        let buffer = {
            let subs = self.subscriptions.read();
            let sub = subs.get(subscription_id).ok_or_else(|| {
                CapabilityError::InvalidParameters(format!(
                    "Subscription '{}' not found",
                    subscription_id
                ))
            })?;
            if let Some(caller) = caller_ext_id
                && sub.info.extension_id.as_deref() != Some(caller)
            {
                return Err(CapabilityError::ProviderError(format!(
                    "Permission denied: Extension '{}' does not own subscription '{}'",
                    caller, subscription_id
                )));
            }
            sub.buffer.clone()
        };

        let mut buf = buffer.lock();
        let drain_count = buf.len().min(limit);
        let events: Vec<Value> = buf.drain(..drain_count).collect();
        let count = events.len();
        Ok(json!({
            "success": true,
            "subscription_id": subscription_id,
            "events": events,
            "count": count,
        }))
    }

    fn handle_event_list(&self, params: &Value) -> Result<Value, CapabilityError> {
        let caller_ext_id = params.get("_extension_id").and_then(|v| v.as_str());
        let subs: Vec<Value> = self
            .subscriptions
            .read()
            .values()
            .filter(|s| caller_ext_id.is_none() || s.info.extension_id.as_deref() == caller_ext_id)
            .map(|s| {
                json!({
                    "subscription_id": s.info.subscription_id,
                    "event_types": s.info.event_types,
                    "filter": s.info.filter,
                    "extension_id": s.info.extension_id,
                    "created_at": s.info.created_at,
                    "pending_events": s.buffer.lock().len(),
                })
            })
            .collect();
        Ok(json!({
            "success": true,
            "subscriptions": subs,
            "count": subs.len(),
        }))
    }

    fn handle_event_unsubscribe(&self, params: &Value) -> Result<Value, CapabilityError> {
        let subscription_id = params
            .get("subscription_id")
            .and_then(|v| v.as_str())
            .ok_or_else(|| {
                CapabilityError::InvalidParameters("Missing subscription_id".to_string())
            })?;

        let caller_ext_id = params.get("_extension_id").and_then(|v| v.as_str());
        let mut subs = self.subscriptions.write();
        if let Some(existing) = subs.get(subscription_id)
            && let Some(caller) = caller_ext_id
            && existing.info.extension_id.as_deref() != Some(caller)
        {
            return Err(CapabilityError::ProviderError(format!(
                "Permission denied: Extension '{}' does not own subscription '{}'",
                caller, subscription_id
            )));
        }
        if let Some(sub) = subs.remove(subscription_id) {
            sub.task.abort();
        }

        Ok(json!({
            "success": true,
            "subscription_id": subscription_id,
        }))
    }

    pub fn get_subscriptions(&self) -> Vec<EventSubscriptionInfo> {
        self.subscriptions
            .read()
            .values()
            .map(|s| s.info.clone())
            .collect()
    }

    pub fn remove_extension_subscriptions(&self, extension_id: &str) {
        let mut subs = self.subscriptions.write();
        let removed_ids: Vec<String> = subs
            .iter()
            .filter(|(_, sub)| sub.info.extension_id.as_deref() == Some(extension_id))
            .map(|(id, _)| id.clone())
            .collect();
        for id in removed_ids {
            if let Some(sub) = subs.remove(&id) {
                sub.task.abort();
            }
        }
    }
}

#[async_trait]
impl ExtensionCapabilityProvider for EventCapabilityProvider {
    fn capability_manifest(&self) -> CapabilityManifest {
        CapabilityManifest {
            capabilities: vec![
                ExtensionCapability::EventPublish,
                ExtensionCapability::EventSubscribe,
            ],
            api_version: "v1".to_string(),
            min_core_version: env!("CARGO_PKG_VERSION").to_string(),
            package_name: "neomind-api::event".to_string(),
        }
    }

    async fn invoke_capability(
        &self,
        capability: ExtensionCapability,
        params: &Value,
    ) -> Result<Value, CapabilityError> {
        match capability {
            ExtensionCapability::EventPublish => self.handle_event_publish(params),
            ExtensionCapability::EventSubscribe => {
                let action = params
                    .get("action")
                    .and_then(|v| v.as_str())
                    .unwrap_or("subscribe");
                match action {
                    "subscribe" => self.handle_event_subscribe(params),
                    "poll" => self.handle_event_poll(params),
                    "list" => self.handle_event_list(params),
                    "unsubscribe" => self.handle_event_unsubscribe(params),
                    _ => Err(CapabilityError::InvalidParameters(format!(
                        "Unknown action: {}",
                        action
                    ))),
                }
            }
            _ => Err(CapabilityError::NotAvailable(capability)),
        }
    }

    fn on_extension_unloaded(&self, extension_id: &str) {
        self.remove_extension_subscriptions(extension_id);
    }
}

// ============================================================================
// Telemetry Capability Provider
// ============================================================================

/// Provider for telemetry-related capabilities
pub struct TelemetryCapabilityProvider {
    services: CapabilityServices,
}

impl TelemetryCapabilityProvider {
    pub fn new(services: CapabilityServices) -> Self {
        Self { services }
    }

    async fn handle_telemetry_history(&self, params: &Value) -> Result<Value, CapabilityError> {
        let raw_device_id = params
            .get("device_id")
            .and_then(|v| v.as_str())
            .ok_or_else(|| CapabilityError::InvalidParameters("Missing device_id".to_string()))?;
        let source_id =
            if raw_device_id.starts_with("device:") || raw_device_id.starts_with("extension:") {
                raw_device_id.to_string()
            } else {
                format!("device:{raw_device_id}")
            };

        let metric = params
            .get("metric")
            .and_then(|v| v.as_str())
            .ok_or_else(|| CapabilityError::InvalidParameters("Missing metric".to_string()))?;

        let normalize_ts = |raw: i64| {
            if raw > 10_000_000_000 {
                raw / 1000
            } else {
                raw
            }
        };
        let now = chrono::Utc::now().timestamp();
        let start = params
            .get("start")
            .and_then(|v| v.as_i64())
            .map(normalize_ts)
            .unwrap_or(now - 86400);
        let end = params
            .get("end")
            .and_then(|v| v.as_i64())
            .map(normalize_ts)
            .unwrap_or(now);

        let telemetry_storage: Arc<TimeSeriesStorage> = self
            .services
            .get::<TimeSeriesStorage>(keys::TELEMETRY_STORAGE)
            .ok_or(CapabilityError::NotAvailable(
                ExtensionCapability::TelemetryHistory,
            ))?;

        let points = telemetry_storage
            .query(&source_id, metric, start, end)
            .await
            .map_err(|e| CapabilityError::ProviderError(e.to_string()))?;

        let data: Vec<Value> = points
            .iter()
            .map(|p| {
                json!({
                    "timestamp": p.timestamp,
                    "value": p.value,
                    "quality": p.quality,
                })
            })
            .collect();

        Ok(json!({
            "device_id": raw_device_id,
            "metric": metric,
            "start": start,
            "end": end,
            "count": data.len(),
            "data": data,
        }))
    }

    async fn handle_metrics_aggregate(&self, params: &Value) -> Result<Value, CapabilityError> {
        let raw_device_id = params
            .get("device_id")
            .and_then(|v| v.as_str())
            .ok_or_else(|| CapabilityError::InvalidParameters("Missing device_id".to_string()))?;
        let source_id =
            if raw_device_id.starts_with("device:") || raw_device_id.starts_with("extension:") {
                raw_device_id.to_string()
            } else {
                format!("device:{raw_device_id}")
            };

        let metric = params
            .get("metric")
            .and_then(|v| v.as_str())
            .ok_or_else(|| CapabilityError::InvalidParameters("Missing metric".to_string()))?;

        let aggregation = params
            .get("aggregation")
            .and_then(|v| v.as_str())
            .unwrap_or("avg");

        let normalize_ts = |raw: i64| {
            if raw > 10_000_000_000 {
                raw / 1000
            } else {
                raw
            }
        };
        let now = chrono::Utc::now().timestamp();
        let start = params
            .get("start")
            .and_then(|v| v.as_i64())
            .map(normalize_ts)
            .unwrap_or(now - 86400);
        let end = params
            .get("end")
            .and_then(|v| v.as_i64())
            .map(normalize_ts)
            .unwrap_or(now);

        let telemetry_storage: Arc<TimeSeriesStorage> = self
            .services
            .get::<TimeSeriesStorage>(keys::TELEMETRY_STORAGE)
            .ok_or(CapabilityError::NotAvailable(
                ExtensionCapability::MetricsAggregate,
            ))?;

        let aggregated = telemetry_storage
            .aggregate(&source_id, metric, start, end)
            .await
            .map_err(|e| CapabilityError::ProviderError(e.to_string()))?;

        let value = match aggregation {
            "avg" => aggregated.avg,
            "min" => aggregated.min,
            "max" => aggregated.max,
            "sum" => aggregated.sum,
            "count" => Some(aggregated.count as f64),
            _ => aggregated.avg,
        };

        Ok(json!({
            "device_id": raw_device_id,
            "metric": metric,
            "aggregation": aggregation,
            "value": value,
            "count": aggregated.count,
            "start": start,
            "end": end,
        }))
    }
}

#[async_trait]
impl ExtensionCapabilityProvider for TelemetryCapabilityProvider {
    fn capability_manifest(&self) -> CapabilityManifest {
        CapabilityManifest {
            capabilities: vec![
                ExtensionCapability::TelemetryHistory,
                ExtensionCapability::MetricsAggregate,
            ],
            api_version: "v1".to_string(),
            min_core_version: env!("CARGO_PKG_VERSION").to_string(),
            package_name: "neomind-api::telemetry".to_string(),
        }
    }

    async fn invoke_capability(
        &self,
        capability: ExtensionCapability,
        params: &Value,
    ) -> Result<Value, CapabilityError> {
        match capability {
            ExtensionCapability::TelemetryHistory => self.handle_telemetry_history(params).await,
            ExtensionCapability::MetricsAggregate => self.handle_metrics_aggregate(params).await,
            _ => Err(CapabilityError::NotAvailable(capability)),
        }
    }
}

// ============================================================================
// Rule Capability Provider
// ============================================================================

/// Provider for rule-related capabilities
pub struct RuleCapabilityProvider {
    services: CapabilityServices,
}

impl RuleCapabilityProvider {
    pub fn new(services: CapabilityServices) -> Self {
        Self { services }
    }

    async fn handle_rule_trigger(&self, params: &Value) -> Result<Value, CapabilityError> {
        let rule_id = params
            .get("rule_id")
            .and_then(|v| v.as_str())
            .ok_or_else(|| CapabilityError::InvalidParameters("Missing rule_id".to_string()))?;

        let rule_engine: Arc<RuleEngine> =
            self.services.get::<RuleEngine>(keys::RULE_ENGINE).ok_or(
                CapabilityError::NotAvailable(ExtensionCapability::RuleTrigger),
            )?;

        let rule_id = RuleId::from_string(rule_id)
            .map_err(|e| CapabilityError::InvalidParameters(format!("Invalid rule ID: {}", e)))?;

        let rule = rule_engine.get_rule(&rule_id).await.ok_or_else(|| {
            CapabilityError::InvalidParameters(format!("Rule '{}' not found", rule_id))
        })?;

        let result = rule_engine.execute_rule(&rule_id).await;

        Ok(json!({
            "success": result.success,
            "rule_id": rule_id.to_string(),
            "rule_name": rule.name,
            "actions_executed": result.actions_executed,
            "error": result.error,
            "duration_ms": result.duration_ms,
        }))
    }

    async fn handle_rule_status(&self, params: &Value) -> Result<Value, CapabilityError> {
        let rule_id = params
            .get("rule_id")
            .and_then(|v| v.as_str())
            .ok_or_else(|| CapabilityError::InvalidParameters("Missing rule_id".to_string()))?;

        let rule_engine: Arc<RuleEngine> =
            self.services.get::<RuleEngine>(keys::RULE_ENGINE).ok_or(
                CapabilityError::NotAvailable(ExtensionCapability::RuleTrigger),
            )?;

        let rule_id = RuleId::from_string(rule_id)
            .map_err(|e| CapabilityError::InvalidParameters(format!("Invalid rule ID: {}", e)))?;

        let rule = rule_engine.get_rule(&rule_id).await.ok_or_else(|| {
            CapabilityError::InvalidParameters(format!("Rule '{}' not found", rule_id))
        })?;

        Ok(json!({
            "rule_id": rule_id.to_string(),
            "name": rule.name,
            "enabled": rule.enabled,
            "trigger_count": rule.state.trigger_count,
            "last_triggered": rule.state.last_triggered,
        }))
    }

    async fn handle_rule_list(&self) -> Result<Value, CapabilityError> {
        let rule_engine: Arc<RuleEngine> =
            self.services.get::<RuleEngine>(keys::RULE_ENGINE).ok_or(
                CapabilityError::NotAvailable(ExtensionCapability::RuleTrigger),
            )?;

        let rules = rule_engine.list_rules().await;

        let rule_list: Vec<Value> = rules
            .iter()
            .map(|r| {
                json!({
                    "id": r.id.to_string(),
                    "name": r.name,
                    "enabled": r.enabled,
                    "trigger_count": r.state.trigger_count,
                })
            })
            .collect();

        Ok(json!({
            "rules": rule_list,
            "count": rule_list.len(),
        }))
    }
}

#[async_trait]
impl ExtensionCapabilityProvider for RuleCapabilityProvider {
    fn capability_manifest(&self) -> CapabilityManifest {
        CapabilityManifest {
            capabilities: vec![ExtensionCapability::RuleTrigger],
            api_version: "v1".to_string(),
            min_core_version: env!("CARGO_PKG_VERSION").to_string(),
            package_name: "neomind-api::rule".to_string(),
        }
    }

    async fn invoke_capability(
        &self,
        capability: ExtensionCapability,
        params: &Value,
    ) -> Result<Value, CapabilityError> {
        match capability {
            ExtensionCapability::RuleTrigger => {
                if let Some(action) = params.get("action").and_then(|v| v.as_str()) {
                    match action {
                        "status" => self.handle_rule_status(params).await,
                        "list" => self.handle_rule_list().await,
                        _ => Err(CapabilityError::InvalidParameters(format!(
                            "Unknown action: {}",
                            action
                        ))),
                    }
                } else {
                    self.handle_rule_trigger(params).await
                }
            }
            _ => Err(CapabilityError::NotAvailable(capability)),
        }
    }
}

// ============================================================================
// Extension Call Capability Provider
// ============================================================================

const MAX_EXTENSION_CALL_DEPTH: usize = 4;

/// RAII guard that decrements an active `caller -> target` edge refcount on drop.
struct ActiveCallGuard {
    graph: Arc<
        parking_lot::Mutex<
            std::collections::HashMap<String, std::collections::HashMap<String, usize>>,
        >,
    >,
    caller: String,
    target: String,
}

impl Drop for ActiveCallGuard {
    fn drop(&mut self) {
        let mut g = self.graph.lock();
        if let Some(targets) = g.get_mut(&self.caller) {
            if let Some(cnt) = targets.get_mut(&self.target) {
                if *cnt <= 1 {
                    targets.remove(&self.target);
                } else {
                    *cnt -= 1;
                }
            }
            if targets.is_empty() {
                g.remove(&self.caller);
            }
        }
    }
}

/// Check if adding `caller -> target` introduces a cycle (`target ~> caller`)
/// or exceeds `MAX_EXTENSION_CALL_DEPTH` using refcounted edges and full
/// forward + backward DFS.
fn check_extension_call_cycle(
    graph: &std::collections::HashMap<String, std::collections::HashMap<String, usize>>,
    caller: &str,
    target: &str,
) -> Result<(), String> {
    if caller == target {
        return Err(format!(
            "Extension '{}' cannot call itself via extension_call",
            caller
        ));
    }
    // Forward DFS from `target` to detect cycles and compute longest `max_outgoing`.
    // Tracks `best_depth` per node so diamond DAGs do not undercount path depth.
    let mut stack = vec![(target, 0usize)];
    let mut best_out: std::collections::HashMap<&str, usize> = std::collections::HashMap::new();
    let mut max_outgoing = 0usize;
    while let Some((node, depth)) = stack.pop() {
        if node == caller {
            return Err(format!(
                "Circular extension_call detected: '{}' -> '{}' loops back to '{}'",
                caller, target, caller
            ));
        }
        max_outgoing = max_outgoing.max(depth);
        if depth > MAX_EXTENSION_CALL_DEPTH {
            return Err(format!(
                "extension_call max depth ({}) exceeded involving '{}'",
                MAX_EXTENSION_CALL_DEPTH, target
            ));
        }
        if let Some(prev) = best_out.get(node)
            && *prev >= depth
        {
            continue;
        }
        best_out.insert(node, depth);
        if let Some(nexts) = graph.get(node) {
            for next in nexts.keys() {
                stack.push((next.as_str(), depth + 1));
            }
        }
    }
    // Backward DFS over ALL predecessors ending at `caller` to compute longest `max_incoming`.
    let mut rev_stack = vec![(caller, 0usize)];
    let mut best_in: std::collections::HashMap<&str, usize> = std::collections::HashMap::new();
    let mut max_incoming = 0usize;
    while let Some((node, depth)) = rev_stack.pop() {
        max_incoming = max_incoming.max(depth);
        if depth > MAX_EXTENSION_CALL_DEPTH {
            return Err(format!(
                "extension_call max depth ({}) exceeded: '{}' -> '{}'",
                MAX_EXTENSION_CALL_DEPTH, caller, target
            ));
        }
        if let Some(prev) = best_in.get(node)
            && *prev >= depth
        {
            continue;
        }
        best_in.insert(node, depth);
        for (src, dsts) in graph {
            if dsts.contains_key(node) {
                rev_stack.push((src.as_str(), depth + 1));
            }
        }
    }
    if max_incoming + 1 + max_outgoing > MAX_EXTENSION_CALL_DEPTH {
        return Err(format!(
            "extension_call max depth ({}) exceeded: '{}' -> '{}'",
            MAX_EXTENSION_CALL_DEPTH, caller, target
        ));
    }
    Ok(())
}

/// Provider for extension-to-extension calls
pub struct ExtensionCallCapabilityProvider {
    services: CapabilityServices,
    active_calls: Arc<
        parking_lot::Mutex<
            std::collections::HashMap<String, std::collections::HashMap<String, usize>>,
        >,
    >,
}

impl ExtensionCallCapabilityProvider {
    pub fn new(services: CapabilityServices) -> Self {
        Self {
            services,
            active_calls: Arc::new(parking_lot::Mutex::new(std::collections::HashMap::new())),
        }
    }

    async fn handle_extension_call(&self, params: &Value) -> Result<Value, CapabilityError> {
        let extension_id = params
            .get("extension_id")
            .and_then(|v| v.as_str())
            .ok_or_else(|| {
                CapabilityError::InvalidParameters("Missing extension_id".to_string())
            })?;

        let caller_id = params.get("_extension_id").and_then(|v| v.as_str());
        // Always track and enforce cycles/depth on host-authoritative `active_calls`
        // (never trust caller-supplied `_call_chain`).
        let _call_guard = if let Some(caller) = caller_id {
            let mut g = self.active_calls.lock();
            check_extension_call_cycle(&g, caller, extension_id)
                .map_err(CapabilityError::InvalidParameters)?;
            *g.entry(caller.to_string())
                .or_default()
                .entry(extension_id.to_string())
                .or_insert(0) += 1;
            Some(ActiveCallGuard {
                graph: self.active_calls.clone(),
                caller: caller.to_string(),
                target: extension_id.to_string(),
            })
        } else {
            None
        };

        let command = params
            .get("command")
            .and_then(|v| v.as_str())
            .ok_or_else(|| CapabilityError::InvalidParameters("Missing command".to_string()))?;

        let args = params.get("args").cloned().unwrap_or(json!({}));

        use neomind_core::extension::ExtensionRegistry;

        let registry: Arc<ExtensionRegistry> = self
            .services
            .get::<ExtensionRegistry>(keys::EXTENSION_REGISTRY)
            .ok_or(CapabilityError::NotAvailable(
                ExtensionCapability::ExtensionCall,
            ))?;

        registry
            .execute_command(extension_id, command, &args)
            .await
            .map_err(|e| CapabilityError::ProviderError(e.to_string()))
    }
}

#[async_trait]
impl ExtensionCapabilityProvider for ExtensionCallCapabilityProvider {
    fn capability_manifest(&self) -> CapabilityManifest {
        CapabilityManifest {
            capabilities: vec![ExtensionCapability::ExtensionCall],
            api_version: "v1".to_string(),
            min_core_version: env!("CARGO_PKG_VERSION").to_string(),
            package_name: "neomind-api::extension".to_string(),
        }
    }

    async fn invoke_capability(
        &self,
        capability: ExtensionCapability,
        params: &Value,
    ) -> Result<Value, CapabilityError> {
        match capability {
            ExtensionCapability::ExtensionCall => self.handle_extension_call(params).await,
            _ => Err(CapabilityError::NotAvailable(capability)),
        }
    }
}

// ============================================================================
// Storage Capability Provider
// ============================================================================

/// Provider for storage-related capabilities
pub struct StorageCapabilityProvider {
    services: CapabilityServices,
}

impl StorageCapabilityProvider {
    pub fn new(services: CapabilityServices) -> Self {
        Self { services }
    }

    async fn handle_storage_query(&self, params: &Value) -> Result<Value, CapabilityError> {
        let query = params
            .get("query")
            .and_then(|v| v.as_str())
            .ok_or_else(|| CapabilityError::InvalidParameters("Missing query".to_string()))?;

        let query_params = params.get("params").cloned().unwrap_or(json!({}));

        let telemetry_storage: Arc<TimeSeriesStorage> = self
            .services
            .get::<TimeSeriesStorage>(keys::TELEMETRY_STORAGE)
            .ok_or(CapabilityError::NotAvailable(
                ExtensionCapability::StorageQuery,
            ))?;

        // Parse query type
        match query {
            "latest" => {
                let device_id = query_params
                    .get("device_id")
                    .and_then(|v| v.as_str())
                    .ok_or_else(|| {
                        CapabilityError::InvalidParameters("Missing device_id".to_string())
                    })?;

                let metric = query_params.get("metric").and_then(|v| v.as_str());

                if let Some(metric_name) = metric {
                    // Query single metric
                    let result = telemetry_storage
                        .latest(&format!("device:{}", device_id), metric_name)
                        .await
                        .map_err(|e| CapabilityError::ProviderError(e.to_string()))?;

                    match result {
                        Some(data) => Ok(json!({
                            "success": true,
                            "device_id": device_id,
                            "metric": metric_name,
                            "value": data.value,
                            "timestamp": data.timestamp,
                            "quality": data.quality,
                        })),
                        None => Ok(json!({
                            "success": false,
                            "error": "No data found",
                            "device_id": device_id,
                            "metric": metric_name,
                        })),
                    }
                } else {
                    // Query all metrics for device
                    let device_service: Arc<DeviceService> = self
                        .services
                        .get::<DeviceService>(keys::DEVICE_SERVICE)
                        .ok_or(CapabilityError::NotAvailable(
                            ExtensionCapability::StorageQuery,
                        ))?;

                    let device = device_service.get_device(device_id).ok_or_else(|| {
                        CapabilityError::InvalidParameters(format!(
                            "Device '{}' not found",
                            device_id
                        ))
                    })?;

                    let mut metrics = serde_json::Map::new();
                    if let Some(template) = device_service.get_template(&device.device_type) {
                        let metric_names: Vec<&str> =
                            template.metrics.iter().map(|m| m.name.as_str()).collect();
                        if !metric_names.is_empty()
                            && let Ok(latest_map) = telemetry_storage
                                .latest_batch(&format!("device:{}", device_id), &metric_names)
                                .await
                        {
                            for (name, latest) in latest_map {
                                metrics.insert(
                                    name,
                                    json!({
                                        "value": latest.value,
                                        "timestamp": latest.timestamp,
                                        "quality": latest.quality,
                                    }),
                                );
                            }
                        }
                    }

                    Ok(json!({
                        "success": true,
                        "device_id": device_id,
                        "metrics": metrics,
                    }))
                }
            }
            "range" => {
                let device_id = query_params
                    .get("device_id")
                    .and_then(|v| v.as_str())
                    .ok_or_else(|| {
                        CapabilityError::InvalidParameters("Missing device_id".to_string())
                    })?;

                let metric = query_params
                    .get("metric")
                    .and_then(|v| v.as_str())
                    .ok_or_else(|| {
                        CapabilityError::InvalidParameters("Missing metric".to_string())
                    })?;

                let start = query_params
                    .get("start")
                    .and_then(|v| v.as_i64())
                    .unwrap_or(chrono::Utc::now().timestamp() - 3600); // Default: 1 hour ago

                let end = query_params
                    .get("end")
                    .and_then(|v| v.as_i64())
                    .unwrap_or_else(|| chrono::Utc::now().timestamp());

                let results = telemetry_storage
                    .query(&format!("device:{}", device_id), metric, start, end)
                    .await
                    .map_err(|e| CapabilityError::ProviderError(e.to_string()))?;

                Ok(json!({
                    "success": true,
                    "device_id": device_id,
                    "metric": metric,
                    "start": start,
                    "end": end,
                    "count": results.len(),
                    "data": results.iter().map(|d| json!({
                        "value": d.value,
                        "timestamp": d.timestamp,
                        "quality": d.quality,
                    })).collect::<Vec<_>>(),
                }))
            }
            _ => Err(CapabilityError::InvalidParameters(format!(
                "Unknown query type: {}",
                query
            ))),
        }
    }
}

#[async_trait]
impl ExtensionCapabilityProvider for StorageCapabilityProvider {
    fn capability_manifest(&self) -> CapabilityManifest {
        CapabilityManifest {
            capabilities: vec![ExtensionCapability::StorageQuery],
            api_version: "v1".to_string(),
            min_core_version: env!("CARGO_PKG_VERSION").to_string(),
            package_name: "neomind-api::storage".to_string(),
        }
    }

    async fn invoke_capability(
        &self,
        capability: ExtensionCapability,
        params: &Value,
    ) -> Result<Value, CapabilityError> {
        match capability {
            ExtensionCapability::StorageQuery => self.handle_storage_query(params).await,
            _ => Err(CapabilityError::NotAvailable(capability)),
        }
    }
}

// ============================================================================
// Agent Capability Provider
// ============================================================================

use crate::server::state::CleanSlateHolder;

/// Provider for agent-related capabilities (V2 HostedAiAgentRuntime only).
pub struct AgentCapabilityProvider {
    clean_slate: CleanSlateHolder,
}

impl AgentCapabilityProvider {
    pub fn new(clean_slate: CleanSlateHolder) -> Self {
        Self { clean_slate }
    }

    async fn handle_agent_trigger(&self, params: &Value) -> Result<Value, CapabilityError> {
        let agent_id = params
            .get("agent_id")
            .and_then(|v| v.as_str())
            .ok_or_else(|| CapabilityError::InvalidParameters("Missing agent_id".to_string()))?;

        let caller = match params.get("input") {
            None | Some(Value::Null) => None,
            Some(Value::String(s)) => {
                if s.trim().is_empty() {
                    None
                } else {
                    Some(neomind_ai_agent::CallerInput {
                        content: Some(s.clone()),
                        data: None,
                        source: Some("extension".into()),
                    })
                }
            }
            Some(Value::Object(map)) if map.is_empty() => None,
            Some(other) => Some(neomind_ai_agent::CallerInput {
                content: None,
                data: Some(other.clone()),
                source: Some("extension".into()),
            }),
        };

        let guard = self.clean_slate.read().await;
        let Some(rt) = guard.as_ref() else {
            return Ok(json!({
                "success": false,
                "agent_id": agent_id,
                "error": "Clean-slate agent runtime not available",
            }));
        };
        if !rt.has_agent(agent_id) {
            return Ok(json!({
                "success": false,
                "agent_id": agent_id,
                "error": "Agent not found in clean-slate runtime",
            }));
        }
        match rt
            .submit_with_caller(agent_id, neomind_ai_agent::SubmitSource::Extension, caller)
            .await
        {
            Ok(resp) => Ok(json!({
                "success": true,
                "agent_id": agent_id,
                "execution_id": resp.execution.as_ref().map(|e| e.id.clone()),
                "status": resp.execution.as_ref().map(|e| format!("{:?}", e.status)),
                "dry_run": resp.dry_run,
            })),
            Err(e) => Ok(json!({
                "success": false,
                "agent_id": agent_id,
                "error": e.to_string(),
            })),
        }
    }

    async fn handle_agent_status(&self, params: &Value) -> Result<Value, CapabilityError> {
        let agent_id = params.get("agent_id").and_then(|v| v.as_str());

        let guard = self.clean_slate.read().await;
        let Some(rt) = guard.as_ref() else {
            return Ok(json!({
                "success": false,
                "error": "Clean-slate agent runtime not available",
            }));
        };

        if let Some(id) = agent_id {
            match rt.get(id) {
                Ok((spec, _)) => {
                    let status = rt
                        .runtime_status(id)
                        .map(|s| format!("{s:?}"))
                        .unwrap_or_else(|| "Unknown".into());
                    Ok(json!({
                        "success": true,
                        "agent_id": id,
                        "name": spec.name,
                        "status": status,
                        "description": spec.description,
                    }))
                }
                Err(_) => Ok(json!({
                    "success": false,
                    "agent_id": id,
                    "error": "Agent not found",
                })),
            }
        } else {
            let agent_list: Vec<Value> = rt
                .list()
                .into_iter()
                .map(|(spec, _)| {
                    let status = rt
                        .runtime_status(&spec.id)
                        .map(|s| format!("{s:?}"))
                        .unwrap_or_else(|| "Unknown".into());
                    json!({
                        "id": spec.id,
                        "name": spec.name,
                        "status": status,
                    })
                })
                .collect();
            Ok(json!({
                "success": true,
                "agents": agent_list,
                "count": agent_list.len(),
            }))
        }
    }
}

#[async_trait]
impl ExtensionCapabilityProvider for AgentCapabilityProvider {
    fn capability_manifest(&self) -> CapabilityManifest {
        CapabilityManifest {
            capabilities: vec![ExtensionCapability::AgentTrigger],
            api_version: "v1".to_string(),
            min_core_version: env!("CARGO_PKG_VERSION").to_string(),
            package_name: "neomind-api::agent".to_string(),
        }
    }

    async fn invoke_capability(
        &self,
        capability: ExtensionCapability,
        params: &Value,
    ) -> Result<Value, CapabilityError> {
        match capability {
            ExtensionCapability::AgentTrigger => {
                // Check if this is a status query or trigger
                if params.get("action").and_then(|v| v.as_str()) == Some("status") {
                    self.handle_agent_status(params).await
                } else {
                    self.handle_agent_trigger(params).await
                }
            }
            _ => Err(CapabilityError::NotAvailable(capability)),
        }
    }
}

// ============================================================================
// Chat Stream Capability Provider
// ============================================================================

use futures::StreamExt;
use neomind_agent::agent::types::AgentEvent;
use neomind_agent::session::SessionManager;
use neomind_core::event::NeoMindEvent;

/// Late-binding holder for SessionManager.
///
/// `ChatStreamCapabilityProvider` is constructed during ServerState::new() before
/// `AgentState` (and therefore `SessionManager`) exists. We pass this holder in
/// at construction time and fill it in once `agents` is built. Invoke-time reads
/// lock the RwLock and fail with a clear error if the manager isn't populated yet.
pub type SessionManagerHolder = Arc<tokio::sync::RwLock<Option<Arc<SessionManager>>>>;

/// Provider for `ChatStream` capability.
///
/// On invoke, kicks off `SessionManager::process_message_events` in a background
/// task and publishes each `AgentEvent` onto the EventBus as
/// `NeoMindEvent::AgentStreamChunk`, tagged with the session_id. The synchronous
/// return value just hands back the session_id so callers can subscribe to the
/// event stream and filter by it.
pub struct ChatStreamCapabilityProvider {
    session_manager: SessionManagerHolder,
    event_bus: Arc<EventBus>,
}

impl ChatStreamCapabilityProvider {
    pub fn new(session_manager: SessionManagerHolder, event_bus: Arc<EventBus>) -> Self {
        Self {
            session_manager,
            event_bus,
        }
    }
}

#[async_trait]
impl ExtensionCapabilityProvider for ChatStreamCapabilityProvider {
    fn capability_manifest(&self) -> CapabilityManifest {
        CapabilityManifest {
            capabilities: vec![
                ExtensionCapability::ChatStream,
                ExtensionCapability::ChatStreamCancel,
            ],
            api_version: "v1".to_string(),
            min_core_version: env!("CARGO_PKG_VERSION").to_string(),
            package_name: "neomind-api::chat_stream".to_string(),
        }
    }

    async fn invoke_capability(
        &self,
        capability: ExtensionCapability,
        params: &Value,
    ) -> Result<Value, CapabilityError> {
        match capability {
            ExtensionCapability::ChatStream => self.handle_chat_stream(params).await,
            ExtensionCapability::ChatStreamCancel => self.handle_chat_stream_cancel(params).await,
            _ => Err(CapabilityError::NotAvailable(capability)),
        }
    }
}

impl ChatStreamCapabilityProvider {
    async fn handle_chat_stream(&self, params: &Value) -> Result<Value, CapabilityError> {
        let message = params
            .get("message")
            .and_then(|v| v.as_str())
            .ok_or_else(|| {
                CapabilityError::InvalidParameters("Missing 'message' string field".to_string())
            })?;

        // Multimodal turns: optional `images` array of data-URLs. Routes
        // through the same multimodal stream the chat UI uses; backends
        // without vision degrade to text-only. Absent/empty ⇒ legacy path.
        let images: Vec<String> = params
            .get("images")
            .and_then(|v| v.as_array())
            .map(|a| {
                a.iter()
                    .filter_map(|i| i.as_str().map(String::from))
                    .collect()
            })
            .unwrap_or_default();

        let existing_session_id = params.get("session_id").and_then(|v| v.as_str());

        // Resolve SessionManager via late-binding holder.
        let session_manager = {
            let guard = self.session_manager.read().await;
            guard.clone().ok_or_else(|| {
                CapabilityError::ProviderError(
                    "SessionManager not initialized yet (still starting up)".to_string(),
                )
            })?
        };

        // Pick or create session.
        let (session_id, created) = match existing_session_id {
            Some(sid) if !sid.is_empty() => {
                // Caller specified — ensure it exists (create/restore if missing).
                let id = session_manager
                    .get_or_create_session(Some(sid.to_string()))
                    .await;
                (id, false)
            }
            _ => {
                // Fresh session — let SessionManager allocate a new UUID.
                let id = session_manager.get_or_create_session(None).await;
                (id, true)
            }
        };
        let _ = session_manager.claim_session_owner(&session_id, "system:extension");

        // Optional per-call backend/model override. When present, the session's
        // agent is reconfigured to that backend before the turn runs (the same
        // path the chat UI's model picker uses). Absent ⇒ platform default.
        let model_override: Option<String> = params
            .get("model")
            .and_then(|v| v.as_str())
            .filter(|s| !s.trim().is_empty())
            .map(String::from);

        // Spawn background task that drives the stream and publishes each chunk.
        let mgr = session_manager.clone();
        let bus = self.event_bus.clone();
        let sid = session_id.clone();
        let msg = message.to_string();
        let imgs = images;
        tokio::spawn(async move {
            let result = async {
                // Both branches honor the per-call model override — a
                // text-only `model` param silently ignored while the
                // multimodal branch honored it would be a caller trap.
                // `None` skips backend configuration (platform default).
                let stream_result = if imgs.is_empty() {
                    mgr.process_message_events_with_backend(&sid, &msg, model_override.as_deref())
                        .await
                } else {
                    mgr.process_message_multimodal_with_backend_stream(
                        &sid,
                        &msg,
                        imgs,
                        model_override.as_deref(),
                    )
                    .await
                };
                let stream = match stream_result {
                    Ok(s) => s,
                    Err(e) => {
                        tracing::warn!(
                            session_id = %sid,
                            error = %e,
                            "ChatStream: process_message_events failed"
                        );
                        // Publish a terminal Error chunk so subscribers don't hang...
                        let _ = bus
                            .publish(NeoMindEvent::AgentStreamChunk {
                                session_id: sid.clone(),
                                chunk: serde_json::json!({
                                    "type": "Error",
                                    "message": format!("upstream error: {}", e),
                                }),
                                timestamp: chrono::Utc::now().timestamp_millis(),
                            })
                            .await;
                        // ...then the authoritative terminator.
                        let _ = bus
                            .publish(NeoMindEvent::AgentStreamEnd {
                                session_id: sid.clone(),
                                reason: "error".into(),
                                error: Some(format!("upstream: {}", e)),
                                timestamp: chrono::Utc::now().timestamp_millis(),
                            })
                            .await;
                        return Ok::<(), ()>(());
                    }
                };

                let mut s = stream;
                let mut event_count: u32 = 0;
                while let Some(event) = s.next().await {
                    event_count += 1;
                    let chunk_json = agent_event_to_json(&event);
                    let chunk_type = chunk_json
                        .get("type")
                        .and_then(|v| v.as_str())
                        .unwrap_or("?")
                        .to_string();
                    let delivered = bus
                        .publish(NeoMindEvent::AgentStreamChunk {
                            session_id: sid.clone(),
                            chunk: chunk_json,
                            timestamp: chrono::Utc::now().timestamp_millis(),
                        })
                        .await;
                    if event_count <= 3 || !delivered {
                        tracing::info!(
                            session_id = %sid,
                            event_count,
                            chunk_type = %chunk_type,
                            delivered,
                            "ChatStream: published AgentStreamChunk"
                        );
                    }
                }
                tracing::info!(
                    session_id = %sid,
                    total_events = event_count,
                    "ChatStream: stream completed"
                );
                // Authoritative stream-end signal. Decouples "agent turn end"
                // (chunk-internal `type=end`) from "no more chunks will arrive".
                // Subscribers (e.g. voice-assistant) MUST clean up state on this,
                // not on chunk-internal end markers — reasoning models/tool loops
                // can emit intermediate end-like chunks while the stream continues.
                let _ = bus
                    .publish(NeoMindEvent::AgentStreamEnd {
                        session_id: sid.clone(),
                        reason: "completed".into(),
                        error: None,
                        timestamp: chrono::Utc::now().timestamp_millis(),
                    })
                    .await;
                Ok(())
            }
            .await;
            let _ = result;
        });

        Ok(json!({
            "session_id": session_id,
            "created": created,
        }))
    }

    /// Cancel an in-flight ChatStream session by delegating to
    /// `SessionManager::cancel_session`. Returns `{cancelled: bool}` — `true`
    /// if an active stream was found and interrupted, `false` if there was
    /// nothing to cancel (already finished, never started, or already
    /// cancelled). Idempotent.
    ///
    /// Required because the spawn task driving `process_message_events` runs
    /// independently of the extension that started it; without this call,
    /// barage-in / WS-disconnect / extension-shutdown leave the underlying
    /// LLM generation running to completion, wasting VRAM/compute.
    async fn handle_chat_stream_cancel(&self, params: &Value) -> Result<Value, CapabilityError> {
        let session_id = params
            .get("session_id")
            .and_then(|v| v.as_str())
            .ok_or_else(|| {
                CapabilityError::InvalidParameters("Missing 'session_id' string field".to_string())
            })?;

        let session_manager = {
            let guard = self.session_manager.read().await;
            guard.clone().ok_or_else(|| {
                CapabilityError::ProviderError(
                    "SessionManager not initialized yet (still starting up)".to_string(),
                )
            })?
        };

        let cancelled = session_manager.cancel_session(session_id).await;
        tracing::info!(
            session_id = %session_id,
            cancelled,
            "ChatStreamCancel: invoked cancel_session"
        );
        Ok(json!({
            "session_id": session_id,
            "cancelled": cancelled,
        }))
    }
}

// ============================================================================
// ChatSession Capability (Phase 2: persistent session-stream + direct routing)
// ============================================================================

/// Provider for the `ChatSession` family of capabilities.
///
/// Splits the ChatStream lifecycle into three operations:
///
///   - `ChatSessionOpen`  — get_or_create_session, returns `{session_id, created}`.
///   - `ChatSessionSend`  — generate turn_id, spawn task driving
///     `process_message_events`, inject turn_id into each chunk wrapper,
///     publish chunks + terminal `AgentStreamEnd`. Returns immediately.
///   - `ChatSessionClose` — cancel_session + remove_subscriber.
///   - `ChatStreamCancelTurn` — cancel_session (turn-level; today the host
///     only has session-level cancel granularity, but the API is forward-
///     compatible with per-turn mutex tracking).
///
/// Compared to ChatStream (Phase 0/1), this decouples "session lifetime"
/// from "per-turn stream" and gives the caller a `turn_id` to disambiguate
/// overlapping or rapidly consecutive turns. The terminal signal is the
/// authoritative `AgentStreamEnd` event (Phase 1) — chunk-internal
/// `type=end` is NOT used as a terminator here.
///
/// **Future work (not wired today):** `handle_open` could register a
/// direct mpsc subscriber on SessionManager for host-internal low-latency
/// delivery (skipping the EventBus hop). Today all delivery goes via
/// `EventBus::publish` → `EventDispatcher` → IPC, same as Phase 1.
/// Late-bound broadcast sender holder for forwarding extension-driven chat
/// lifecycle notices (e.g. `stream_resync`) to connected `/chat` WebSockets.
pub type SessionPushTxHolder = Arc<
    tokio::sync::RwLock<
        Option<tokio::sync::broadcast::Sender<crate::server::state::SessionPushEvent>>,
    >,
>;

async fn emit_stream_resync(holder: &SessionPushTxHolder, sid: &str) {
    if let Some(tx) = holder.read().await.clone() {
        let _ = tx.send(crate::server::state::SessionPushEvent {
            session_id: sid.to_string(),
            json: json!({
                "type": "stream_resync",
                "sessionId": sid,
                "source": "extension",
            })
            .to_string(),
        });
    }
}

pub struct ChatSessionCapabilityProvider {
    session_manager: SessionManagerHolder,
    event_bus: Arc<EventBus>,
    session_push_tx: SessionPushTxHolder,
}

impl ChatSessionCapabilityProvider {
    pub fn new(session_manager: SessionManagerHolder, event_bus: Arc<EventBus>) -> Self {
        Self {
            session_manager,
            event_bus,
            session_push_tx: Arc::new(tokio::sync::RwLock::new(None)),
        }
    }

    pub fn with_session_push_tx(mut self, session_push_tx: SessionPushTxHolder) -> Self {
        self.session_push_tx = session_push_tx;
        self
    }
}

#[async_trait]
impl ExtensionCapabilityProvider for ChatSessionCapabilityProvider {
    fn capability_manifest(&self) -> CapabilityManifest {
        CapabilityManifest {
            capabilities: vec![
                ExtensionCapability::ChatSessionOpen,
                ExtensionCapability::ChatSessionSend,
                ExtensionCapability::ChatSessionClose,
                ExtensionCapability::ChatStreamCancelTurn,
            ],
            api_version: "v1".to_string(),
            min_core_version: env!("CARGO_PKG_VERSION").to_string(),
            package_name: "neomind-api::chat_session".to_string(),
        }
    }

    async fn invoke_capability(
        &self,
        capability: ExtensionCapability,
        params: &Value,
    ) -> Result<Value, CapabilityError> {
        match capability {
            ExtensionCapability::ChatSessionOpen => self.handle_open(params).await,
            ExtensionCapability::ChatSessionSend => self.handle_send(params).await,
            ExtensionCapability::ChatSessionClose => self.handle_close(params).await,
            ExtensionCapability::ChatStreamCancelTurn => self.handle_cancel_turn(params).await,
            _ => Err(CapabilityError::NotAvailable(capability)),
        }
    }
}

impl ChatSessionCapabilityProvider {
    async fn session_manager(&self) -> Result<Arc<SessionManager>, CapabilityError> {
        let guard = self.session_manager.read().await;
        guard.clone().ok_or_else(|| {
            CapabilityError::ProviderError(
                "SessionManager not initialized yet (still starting up)".to_string(),
            )
        })
    }

    async fn handle_open(&self, params: &Value) -> Result<Value, CapabilityError> {
        let mgr = self.session_manager().await?;
        let existing = params.get("session_id").and_then(|v| v.as_str());

        // Optional per-session overrides. Built from a small set of
        // well-known string/number fields under `params`. Voice-assistant
        // uses `system_prompt` to bake in its "short spoken replies"
        // instruction at session creation, replacing the previous
        // approach of polluting every user message via `pageContext`.
        // For an existing session these are silently ignored (preserves
        // the session's original config — see
        // `get_or_create_session_with_options`).
        let mut opts = neomind_agent::CreateSessionOptions::default();
        if let Some(sp) = params.get("system_prompt").and_then(|v| v.as_str()) {
            opts.system_prompt = Some(sp.to_string());
        }
        if let Some(t) = params.get("temperature").and_then(|v| v.as_f64()) {
            opts.temperature = Some(t as f32);
        }
        if let Some(m) = params.get("model").and_then(|v| v.as_str()) {
            opts.model = Some(m.to_string());
        }
        if let Some(et) = params.get("enable_tools").and_then(|v| v.as_bool()) {
            opts.enable_tools = Some(et);
        }
        // Optional per-session tool allowlist. A name that matches nothing
        // (e.g. "__none__") effectively runs the session with ZERO tools —
        // used by headless VLM callers that must not let the model call
        // tools mid-description.
        if let Some(at) = params.get("allowed_tools").and_then(|v| v.as_array()) {
            opts.allowed_tools = at
                .iter()
                .filter_map(|v| v.as_str().map(String::from))
                .collect();
        }

        let session_id = mgr
            .get_or_create_session_with_options(existing.map(|s| s.to_string()), opts)
            .await;
        // Only stamp "system:extension" on newly opened sessions. When a caller
        // attaches to an existing user-owned session (e.g. voice overlay linked
        // to the active /chat session), preserve the original owner so turns
        // stay visible in the user's chat history. If `existing` was stale or
        // deleted, `get_or_create_session_with_options` returns a fresh UUID.
        let created = existing != Some(session_id.as_str());
        if created {
            let _ = mgr.claim_session_owner(&session_id, "system:extension");
        }
        tracing::info!(
            session_id = %session_id,
            created,
            "ChatSessionOpen: opened session"
        );
        Ok(json!({
            "session_id": session_id,
            "created": created,
        }))
    }

    async fn handle_send(&self, params: &Value) -> Result<Value, CapabilityError> {
        let session_id = params
            .get("session_id")
            .and_then(|v| v.as_str())
            .ok_or_else(|| {
                CapabilityError::InvalidParameters("Missing 'session_id' string field".to_string())
            })?
            .to_string();
        let message = params
            .get("message")
            .and_then(|v| v.as_str())
            .ok_or_else(|| {
                CapabilityError::InvalidParameters("Missing 'message' string field".to_string())
            })?
            .to_string();
        let mgr = self.session_manager().await?;
        let bus = self.event_bus.clone();

        // Generate turn_id up-front so we can return it immediately and
        // also inject it into every chunk wrapper. Caller matches incoming
        // AgentStreamChunk events by `chunk.turn_id == returned_turn_id` to
        // distinguish overlapping turns (today the voice pipeline issues
        // turns serially, but the protocol supports concurrency).
        let turn_id = uuid::Uuid::new_v4().to_string();
        let enable_thinking = params.get("enable_thinking").and_then(|v| v.as_bool());
        let reasoning_budget = params
            .get("reasoning_budget")
            .and_then(|v| v.as_i64())
            .and_then(|v| i32::try_from(v).ok())
            .filter(|&v| v > 0)
            .map(|v| v.clamp(64, 4096));
        let system_prompt_suffix = params
            .get("system_prompt_suffix")
            .and_then(|v| v.as_str())
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        let backend_id = params
            .get("backend_id")
            .and_then(|v| v.as_str())
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        let max_tokens = params
            .get("max_tokens")
            .and_then(|v| v.as_u64())
            .filter(|&v| v > 0)
            .map(|v| v.min(32_768) as usize);
        let max_tool_iterations = params
            .get("max_tool_iterations")
            .and_then(|v| v.as_u64())
            .filter(|&v| v > 0)
            .map(|v| v.min(30) as usize);
        let turn_wall_clock_budget_secs = params
            .get("turn_wall_clock_budget_secs")
            .and_then(|v| v.as_u64())
            .filter(|&v| v > 0)
            .map(|v| v.min(2400));
        let skip_semantic_stop_gate = params
            .get("skip_semantic_stop_gate")
            .and_then(|v| v.as_bool());
        let authorize_new_operation = params
            .get("authorize_new_operation")
            .and_then(|v| v.as_object())
            .and_then(|obj| {
                let req_id = obj
                    .get("requestId")
                    .or_else(|| obj.get("request_id"))
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())?;
                let prior_op = obj
                    .get("priorOperationId")
                    .or_else(|| obj.get("prior_operation_id"))
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())?;
                let fp = obj
                    .get("writeFingerprint")
                    .or_else(|| obj.get("write_fingerprint"))
                    .and_then(|v| v.as_str())
                    .filter(|s| !s.trim().is_empty())?;
                Some(
                    neomind_agent::agent::task_continuity::AuthorizeNewOpSubmit {
                        request_id: req_id.to_string(),
                        prior_operation_id: prior_op.to_string(),
                        write_fingerprint: fp.to_string(),
                    },
                )
            });
        let sid = session_id.clone();
        let tid = turn_id.clone();
        let push_tx_holder = self.session_push_tx.clone();

        tokio::spawn(async move {
            let overrides = if enable_thinking.is_some()
                || reasoning_budget.is_some()
                || system_prompt_suffix.is_some()
                || backend_id.is_some()
                || max_tokens.is_some()
                || max_tool_iterations.is_some()
                || turn_wall_clock_budget_secs.is_some()
                || skip_semantic_stop_gate.is_some()
            {
                Some(neomind_agent::TurnOverrides {
                    system_prompt_suffix,
                    enable_thinking,
                    reasoning_budget,
                    backend_id,
                    max_tokens,
                    max_tool_iterations,
                    turn_wall_clock_budget_secs,
                    skip_semantic_stop_gate,
                })
            } else {
                None
            };
            let stream_res = if overrides.is_some() || authorize_new_operation.is_some() {
                mgr.process_message_events_with_extension_options(
                    &sid,
                    &message,
                    authorize_new_operation,
                    overrides,
                )
                .await
            } else {
                mgr.process_message_events(&sid, &message).await
            };
            let stream = match stream_res {
                Ok(s) => s,
                Err(e) => {
                    tracing::warn!(
                        session_id = %sid,
                        turn_id = %tid,
                        error = %e,
                        "ChatSessionSend: process_message_events failed"
                    );
                    let _ = bus
                        .publish(NeoMindEvent::AgentStreamEnd {
                            session_id: sid.clone(),
                            reason: "error".into(),
                            error: Some(format!("upstream: {}", e)),
                            timestamp: chrono::Utc::now().timestamp_millis(),
                        })
                        .await;
                    emit_stream_resync(&push_tx_holder, &sid).await;
                    return;
                }
            };
            let mut s = stream;
            let mut event_count: u32 = 0;
            while let Some(event) = s.next().await {
                event_count += 1;
                // Inject turn_id into the wrapper chunk (transport-layer
                // metadata; AgentEvent itself is unchanged). This is the
                // only difference from ChatStream's per-chunk publish.
                let mut chunk = agent_event_to_json(&event);
                if let Some(obj) = chunk.as_object_mut() {
                    obj.insert("turn_id".to_string(), json!(tid));
                }
                let _ = bus
                    .publish(NeoMindEvent::AgentStreamChunk {
                        session_id: sid.clone(),
                        chunk,
                        timestamp: chrono::Utc::now().timestamp_millis(),
                    })
                    .await;
                // Best-effort tee to any direct subscribers registered on
                // the session (future low-latency path; today subscribers
                // aren't auto-registered, so this is a no-op).
                mgr.publish_to_subscribers(&sid, event).await;
            }
            tracing::info!(
                session_id = %sid,
                turn_id = %tid,
                total_events = event_count,
                "ChatSessionSend: stream completed"
            );
            let _ = bus
                .publish(NeoMindEvent::AgentStreamEnd {
                    session_id: sid.clone(),
                    reason: "completed".into(),
                    error: None,
                    timestamp: chrono::Utc::now().timestamp_millis(),
                })
                .await;
            emit_stream_resync(&push_tx_holder, &sid).await;
        });

        Ok(json!({ "turn_id": turn_id }))
    }

    async fn handle_close(&self, params: &Value) -> Result<Value, CapabilityError> {
        let session_id = params
            .get("session_id")
            .and_then(|v| v.as_str())
            .ok_or_else(|| {
                CapabilityError::InvalidParameters("Missing 'session_id' string field".to_string())
            })?;
        let mgr = self.session_manager().await?;
        let cancelled = mgr.cancel_session(session_id).await;
        mgr.remove_subscriber(session_id).await;
        tracing::info!(
            session_id = %session_id,
            cancelled,
            "ChatSessionClose: closed session"
        );
        Ok(json!({ "closed": true, "cancelled": cancelled }))
    }

    async fn handle_cancel_turn(&self, params: &Value) -> Result<Value, CapabilityError> {
        let session_id = params
            .get("session_id")
            .and_then(|v| v.as_str())
            .ok_or_else(|| {
                CapabilityError::InvalidParameters("Missing 'session_id' string field".to_string())
            })?;
        // turn_id is accepted but currently advisory: SessionManager's cancel
        // granularity is per-session, not per-turn. Logged for observability.
        let turn_id = params.get("turn_id").and_then(|v| v.as_str());
        let mgr = self.session_manager().await?;
        let cancelled = mgr.cancel_session(session_id).await;
        tracing::info!(
            session_id = %session_id,
            turn_id = ?turn_id,
            cancelled,
            "ChatStreamCancelTurn: invoked cancel_session"
        );
        Ok(json!({
            "session_id": session_id,
            "turn_id": turn_id,
            "cancelled": cancelled,
        }))
    }
}

/// Serialize an AgentEvent into the same JSON shape the chat WebSocket handler
/// emits (see `handlers/sessions.rs::process_stream_to_channel`). Centralizing
/// this here means subscribers consume the exact same schema as the browser.
fn agent_event_to_json(event: &AgentEvent) -> Value {
    match event {
        AgentEvent::ContextUsage {
            prompt_tokens,
            system_prompt_tokens,
            tool_tokens,
            max_context_tokens,
        } => json!({
            "type":"ContextUsage", "tokenUsage":{"promptTokens":prompt_tokens,
                "systemPromptTokens":system_prompt_tokens,"toolTokens":tool_tokens,"maxContextTokens":max_context_tokens}
        }),
        AgentEvent::Thinking { content } => json!({ "type": "Thinking", "content": content }),
        AgentEvent::Content { content } => json!({ "type": "Content", "content": content }),
        AgentEvent::ToolCallStart {
            tool,
            arguments,
            round,
            call_id,
            started_at_ms,
        } => {
            let mut v = json!({ "type": "ToolCallStart", "tool": tool, "arguments": arguments });
            if let Some(r) = round {
                v["round"] = json!(r);
            }
            if let Some(cid) = call_id {
                v["callId"] = json!(cid);
            }
            if let Some(ts) = started_at_ms {
                v["startedAtMs"] = json!(ts);
            }
            v
        }
        AgentEvent::ToolOutputDelta {
            call_id,
            tool,
            stream,
            chunk,
            round,
        } => {
            let mut v = json!({
                "type": "ToolOutputDelta",
                "callId": call_id,
                "tool": tool,
                "stream": stream,
                "chunk": chunk,
            });
            if let Some(r) = round {
                v["round"] = json!(r);
            }
            v
        }
        AgentEvent::ToolCallEnd {
            tool,
            result,
            success,
            round,
            call_id,
            duration_ms,
        } => {
            let mut v = json!({
                "type": "ToolCallEnd",
                "tool": tool,
                "result": result,
                "success": success,
            });
            if let Some(r) = round {
                v["round"] = json!(r);
            }
            if let Some(cid) = call_id {
                v["callId"] = json!(cid);
            }
            if let Some(ms) = duration_ms {
                v["durationMs"] = json!(ms);
            }
            v
        }
        AgentEvent::Error { message } => json!({ "type": "Error", "message": message }),
        AgentEvent::Warning { message } => json!({ "type": "Warning", "message": message }),
        AgentEvent::Intent {
            category,
            display_name,
            confidence,
            keywords,
        } => json!({
            "type": "Intent",
            "category": category,
            "displayName": display_name,
            "confidence": confidence,
            "keywords": keywords,
        }),
        AgentEvent::Plan { step, stage } => json!({ "type": "Plan", "step": step, "stage": stage }),
        AgentEvent::IntermediateEnd => json!({ "type": "intermediate_end" }),
        AgentEvent::TransientIntermediateEnd => {
            json!({ "type": "intermediate_end", "transient": true })
        }
        AgentEvent::End { prompt_tokens, .. } => {
            let mut v = json!({ "type": "end" });
            if let Some(pt) = prompt_tokens {
                v["tokenUsage"] = json!({ "promptTokens": pt });
            }
            v
        }
        AgentEvent::SystemNote { note } => json!({ "type": "SystemNote", "note": note }),
        AgentEvent::AuthorizeConfirmRequest {
            request_id,
            prior_operation_id,
            write_fingerprint,
            tool_name,
            target,
            valid_until_ms,
        } => {
            let mut json = json!({
                "type": "AuthorizeConfirmRequest",
                "requestId": request_id,
                "priorOperationId": prior_operation_id,
                "writeFingerprint": write_fingerprint,
                "toolName": tool_name,
                "validUntilMs": valid_until_ms,
            });
            if let Some(t) = target {
                json["target"] = json!(t);
            }
            json
        }
        AgentEvent::AuthorizeConfirmRemoved { request_id, reason } => json!({
            "type": "AuthorizeConfirmRemoved",
            "requestId": request_id,
            "reason": reason,
        }),
        AgentEvent::BulkDeleteConfirmRequest {
            action_id,
            domain,
            targets,
            message,
        } => json!({
            "type": "BulkDeleteConfirmRequest",
            "actionId": action_id,
            "domain": domain,
            "targets": targets,
            "message": message,
        }),
        AgentEvent::BulkDeleteConfirmCleared { action_id, reason } => json!({
            "type": "BulkDeleteConfirmCleared",
            "actionId": action_id,
            "reason": reason,
        }),
        AgentEvent::Progress {
            message,
            stage,
            elapsed_ms,
            ..
        } => json!({
            "type": "Progress",
            "message": message,
            "stage": stage,
            "elapsed_ms": elapsed_ms,
        }),
        AgentEvent::Heartbeat { timestamp } => {
            json!({ "type": "Heartbeat", "timestamp": timestamp })
        }
    }
}

// ============================================================================
// One-shot LLM completion (no chat session, no tools)
// ============================================================================

/// `neomind-api::llm` capability provider:
/// - `llm_complete`: one `LlmRuntime::generate` call (no chat session or tools).
/// - `llm_decision`: one structured `/v1/systemone` decision call.
/// - `llm_backend_list`: sanitized list of configured LLM/VLM/decision backends.
#[derive(Default)]
pub struct LlmCompleteCapabilityProvider;

fn parse_complete_json_options(
    params: &Value,
) -> Result<(Option<bool>, Option<Value>), CapabilityError> {
    let mut json_mode = params.get("json_mode").and_then(|v| v.as_bool());
    let mut json_schema: Option<Value> = None;

    if let Some(raw_schema) = params.get("json_schema").filter(|v| !v.is_null()) {
        let parsed = match raw_schema {
            Value::Object(_) => raw_schema.clone(),
            Value::String(s) => {
                let trimmed = s.trim();
                if trimmed.is_empty() {
                    Value::Null
                } else {
                    serde_json::from_str::<Value>(trimmed).map_err(|e| {
                        CapabilityError::InvalidParameters(format!(
                            "Invalid 'json_schema' JSON string: {e}"
                        ))
                    })?
                }
            }
            _ => {
                return Err(CapabilityError::InvalidParameters(
                    "'json_schema' must be a JSON object".to_string(),
                ));
            }
        };
        if !parsed.is_null() {
            if !parsed.is_object() {
                return Err(CapabilityError::InvalidParameters(
                    "'json_schema' must be a JSON object".to_string(),
                ));
            }
            json_schema = Some(parsed);
        }
    }

    if let Some(rf) = params.get("response_format").and_then(|v| v.as_object()) {
        match rf.get("type").and_then(|v| v.as_str()) {
            Some("json_object") => {
                json_mode = Some(true);
            }
            Some("json_schema") => {
                json_mode = Some(true);
                if json_schema.is_none()
                    && let Some(schema) = rf
                        .get("json_schema")
                        .and_then(|v| v.as_object())
                        .and_then(|o| o.get("schema"))
                        .filter(|v| !v.is_null())
                {
                    if !schema.is_object() {
                        return Err(CapabilityError::InvalidParameters(
                            "'response_format.json_schema.schema' must be a JSON object"
                                .to_string(),
                        ));
                    }
                    json_schema = Some(schema.clone());
                }
            }
            _ => {}
        }
    }

    if json_schema.is_some() {
        json_mode = Some(true);
    }

    Ok((json_mode, json_schema))
}

impl LlmCompleteCapabilityProvider {
    pub fn new() -> Self {
        Self
    }

    async fn handle_complete(&self, params: &Value) -> Result<Value, CapabilityError> {
        let message = params
            .get("message")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| {
                CapabilityError::InvalidParameters("Missing non-empty 'message'".to_string())
            })?;
        let system_prompt = params
            .get("system_prompt")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .trim()
            .to_string();
        // Accept `backend_id` as the preferred field, falling back to legacy `model`.
        let model = params
            .get("backend_id")
            .or_else(|| params.get("model"))
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        let temperature = params
            .get("temperature")
            .and_then(|v| v.as_f64())
            .map(|t| t as f32);
        let max_tokens = params
            .get("max_tokens")
            .and_then(|v| v.as_u64())
            .map(|n| n.clamp(1, 4096) as usize)
            .unwrap_or(512);
        let (json_mode, json_schema) = parse_complete_json_options(params)?;
        let images = image_parts(params.get("images")).await?;
        let has_images = !images.is_empty();

        let manager = neomind_agent::llm_backends::get_instance_manager().map_err(|e| {
            CapabilityError::ProviderError(format!("LLM instance manager unavailable: {e}"))
        })?;
        let (backend_id, runtime) =
            resolve_completion_runtime(&manager, model.as_deref(), has_images).await?;

        let messages = build_completion_messages(&system_prompt, message, images);
        let input = neomind_core::llm::backend::LlmInput {
            messages,
            params: neomind_core::llm::backend::GenerationParams {
                temperature,
                max_tokens: Some(max_tokens),
                // Non-chat completion: disable thinking so qwen3/deepseek-r1
                // style models do not burn the 512-token cap on a chain of
                // thought (same rule as memory extract / compression).
                thinking_enabled: Some(false),
                cache_prompt: Some(false),
                json_mode,
                json_schema,
                ..Default::default()
            },
            model: None,
            stream: false,
            tools: None,
            tool_choice: None,
        };

        tracing::info!(
            model = %backend_id,
            has_images,
            max_tokens,
            "llm_complete: generating without a chat session"
        );
        let output =
            tokio::time::timeout(std::time::Duration::from_secs(120), runtime.generate(input))
                .await
                .map_err(|_| {
                    CapabilityError::ProviderError("llm_complete timed out after 120s".into())
                })?
                .map_err(|e| CapabilityError::ProviderError(format!("llm_complete failed: {e}")))?;
        let text = output.text.trim().to_string();
        if text.is_empty() {
            return Err(CapabilityError::ProviderError(
                "llm_complete returned empty text".into(),
            ));
        }
        Ok(json!({ "text": text, "model": backend_id }))
    }

    async fn handle_decision(&self, params: &Value) -> Result<Value, CapabilityError> {
        if params
            .get("action")
            .and_then(|v| v.as_str())
            .is_some_and(|a| a.eq_ignore_ascii_case("status"))
        {
            let globally_enabled = neomind_core::decision::is_systemone_globally_enabled();
            let detached = neomind_core::decision::is_decision_runtime_detached();
            let runtime = if globally_enabled && !detached {
                neomind_agent::llm_backends::get_instance_manager()
                    .ok()
                    .and_then(|m| m.resolve_decision_runtime(None))
                    .or_else(neomind_agent::llm_backends::resolve_shared_decision_runtime)
            } else {
                None
            };
            return Ok(if let Some(rt) = runtime {
                let caps = rt.capabilities();
                let model =
                    neomind_core::decision::sanitize_decision_model_name(rt.model_name(), None);
                json!({
                    "available": true,
                    "globally_enabled": globally_enabled,
                    "detached": detached,
                    "model": model,
                    "decision_only": caps.decision_only,
                    "supports_vision": caps.supports_vision,
                    "max_ctx": caps.max_ctx,
                    "primitives": caps.primitives,
                })
            } else {
                let reason = if !globally_enabled {
                    "globally_disabled"
                } else if detached {
                    "runtime_detached"
                } else {
                    "no_decision_backend"
                };
                json!({
                    "available": false,
                    "reason": reason,
                    "globally_enabled": globally_enabled,
                    "detached": detached,
                    "primitives": [],
                })
            });
        }

        let images_count = params
            .get("images")
            .and_then(Value::as_array)
            .map(Vec::len)
            .unwrap_or(0);
        let files_count = params
            .get("files")
            .and_then(Value::as_array)
            .map(Vec::len)
            .unwrap_or(0);
        if images_count + files_count > neomind_core::decision::MAX_DECISION_IMAGES {
            return Err(CapabilityError::InvalidParameters(format!(
                "Combined 'images' ({images_count}) + 'files' ({files_count}) exceeds maximum of {} items",
                neomind_core::decision::MAX_DECISION_IMAGES
            )));
        }
        let mut images = decision_images_from_param(params.get("images")).await?;
        if let Some(files_val) = params.get("files") {
            let mut from_files = decision_images_from_param(Some(files_val)).await?;
            images.append(&mut from_files);
        }
        let state = params.get("state").cloned().unwrap_or(Value::Null);
        if state.is_null() && images.is_empty() {
            return Err(CapabilityError::InvalidParameters(
                "Missing non-null 'state' (or provide at least one image)".to_string(),
            ));
        }
        let questions_val = params.get("questions").ok_or_else(|| {
            CapabilityError::InvalidParameters("Missing 'questions' map".to_string())
        })?;
        let questions: neomind_core::decision::IndexMap<
            String,
            neomind_core::decision::DecisionQuestion,
        > = serde_json::from_value(questions_val.clone()).map_err(|e| {
            CapabilityError::InvalidParameters(format!("Invalid 'questions' payload: {e}"))
        })?;
        if questions.is_empty() {
            return Err(CapabilityError::InvalidParameters(
                "'questions' must not be empty".to_string(),
            ));
        }
        let backend_id = params
            .get("backend_id")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        let model = params
            .get("model")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        let temperature = match params.get("temperature") {
            None | Some(Value::Null) => None,
            Some(v) => {
                let t = v.as_f64().map(|x| x as f32).ok_or_else(|| {
                    CapabilityError::InvalidParameters(
                        "temperature must be a finite positive number".to_string(),
                    )
                })?;
                if !t.is_finite() || t <= 0.0 {
                    return Err(CapabilityError::InvalidParameters(
                        "temperature must be a finite positive number".to_string(),
                    ));
                }
                Some(t)
            }
        };
        let score_readout = match params.get("score_readout") {
            None | Some(Value::Null) => None,
            Some(v) => Some(
                v.as_str()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string)
                    .ok_or_else(|| {
                        CapabilityError::InvalidParameters(
                            "score_readout must be a non-empty string".to_string(),
                        )
                    })?,
            ),
        };
        let abstain_below = match params.get("abstain_below") {
            None | Some(Value::Null) => None,
            Some(v) => Some(v.as_f64().map(|x| x as f32).ok_or_else(|| {
                CapabilityError::InvalidParameters(
                    "abstain_below must be a number in (0, 1]".to_string(),
                )
            })?),
        };
        let set_size =
            match params.get("set_size") {
                None | Some(Value::Null) => None,
                Some(v) => Some(v.as_u64().and_then(|n| u32::try_from(n).ok()).ok_or_else(
                    || {
                        CapabilityError::InvalidParameters(
                            "set_size must be a positive integer".to_string(),
                        )
                    },
                )?),
            };
        let timeout_secs = params
            .get("timeout_secs")
            .and_then(|v| v.as_u64())
            .map(|s| s.clamp(1, 60))
            .unwrap_or(60);
        let meta = parse_decision_priority_meta(params.get("priority"))?;

        let dec_req = neomind_core::decision::DecisionRequest {
            model,
            state,
            questions,
            images,
            temperature,
            score_readout,
            abstain_below,
            set_size,
            timeout_ms: Some(timeout_secs * 1000),
            meta,
        };
        neomind_core::decision::validate_decision_request(&dec_req)
            .map_err(CapabilityError::InvalidParameters)?;

        let runtime = if let Some(pid) = backend_id.as_deref() {
            let manager = neomind_agent::llm_backends::get_instance_manager().map_err(|e| {
                CapabilityError::ProviderError(format!("LLM instance manager unavailable: {e}"))
            })?;
            manager.resolve_decision_runtime(Some(pid))
        } else {
            neomind_agent::llm_backends::get_instance_manager()
                .ok()
                .and_then(|m| m.resolve_decision_runtime(None))
                .or_else(neomind_agent::llm_backends::resolve_shared_decision_runtime)
        }
        .ok_or_else(|| {
            let msg = if !neomind_core::decision::is_systemone_globally_enabled() {
                "SYSTEMONE_NOT_CONFIGURED: System One is globally disabled"
            } else if neomind_core::decision::is_decision_runtime_detached() {
                "SYSTEMONE_NOT_CONFIGURED: Decision runtime is temporarily detached"
            } else if backend_id.is_some() {
                "SYSTEMONE_NOT_CONFIGURED: Requested decision backend was not found or does not support /v1/systemone"
            } else {
                "SYSTEMONE_NOT_CONFIGURED: No /v1/systemone decision backend configured or running"
            };
            CapabilityError::ProviderError(msg.to_string())
        })?;

        let runtime_model = runtime.model_name().to_string();
        if !dec_req.images.is_empty() && !runtime.capabilities().supports_vision {
            return Err(CapabilityError::InvalidParameters(
                "Decision model does not support image inputs".to_string(),
            ));
        }
        tracing::info!(
            backend_id = ?backend_id,
            timeout_secs,
            "llm_decision: invoking /v1/systemone runtime"
        );
        let resp = tokio::time::timeout(
            std::time::Duration::from_secs(timeout_secs),
            runtime.decide(dec_req),
        )
        .await
        .map_err(|_| {
            CapabilityError::ProviderError(format!("llm_decision timed out after {timeout_secs}s"))
        })?
        .map_err(|e| {
            tracing::warn!(
                backend_id = ?backend_id,
                error = %e,
                "llm_decision capability upstream failure"
            );
            CapabilityError::ProviderError(format!(
                "llm_decision failed: {}",
                crate::handlers::llm_backends::summarize_decision_error(&e)
            ))
        })?;

        Ok(format_decision_capability_response_with_model(
            resp,
            Some(runtime_model.as_str()),
        ))
    }

    async fn handle_list_backends(&self, params: &Value) -> Result<Value, CapabilityError> {
        let manager = neomind_agent::llm_backends::get_instance_manager().map_err(|e| {
            CapabilityError::ProviderError(format!("LLM instance manager unavailable: {e}"))
        })?;
        let active_id = manager.get_active_instance().map(|i| i.id);
        Ok(list_backends_sanitized(
            &manager.list_instances(),
            active_id.as_deref(),
            |id| manager.get_health_status(id),
            params,
        ))
    }
}

fn parse_decision_priority_meta(
    raw: Option<&Value>,
) -> Result<neomind_core::decision::DecisionRequestMeta, CapabilityError> {
    match raw {
        None | Some(Value::Null) => Ok(neomind_core::decision::DecisionRequestMeta::p1(
            "extension_decision",
        )),
        Some(Value::String(s)) => {
            let trimmed = s.trim().to_ascii_lowercase();
            match trimmed.as_str() {
                "" | "interactive" | "p1" => Ok(neomind_core::decision::DecisionRequestMeta::p1(
                    "extension_decision",
                )),
                "background" | "p2" => Ok(neomind_core::decision::DecisionRequestMeta::p2(
                    "extension_decision_bg",
                )),
                _ => Err(CapabilityError::InvalidParameters(
                    "priority must be 'interactive' or 'background'".to_string(),
                )),
            }
        }
        Some(_) => Err(CapabilityError::InvalidParameters(
            "priority must be 'interactive' or 'background'".to_string(),
        )),
    }
}

fn format_decision_capability_response_with_model(
    resp: neomind_core::decision::DecisionResponse,
    fallback_model: Option<&str>,
) -> Value {
    let mut answers = serde_json::Map::new();
    for (k, ans) in resp.answers {
        let certainty = ans.certainty();
        let mut obj = serde_json::to_value(&ans).unwrap_or_else(|_| json!({}));
        if let Some(map) = obj.as_object_mut() {
            map.insert("certainty".to_string(), json!(certainty));
        }
        answers.insert(k, obj);
    }
    let model = neomind_core::decision::sanitize_decision_model_name(&resp.model, fallback_model);
    json!({
        "id": resp.id,
        "model": model,
        "answers": answers,
        "usage": resp.usage,
        "latency_ms": resp.latency_ms,
    })
}

#[cfg_attr(not(test), allow(dead_code))]
fn format_decision_capability_response(resp: neomind_core::decision::DecisionResponse) -> Value {
    format_decision_capability_response_with_model(resp, None)
}

fn list_backends_sanitized<F>(
    instances: &[neomind_storage::LlmBackendInstance],
    active_id: Option<&str>,
    health_lookup: F,
    params: &Value,
) -> Value
where
    F: Fn(&str) -> Option<bool>,
{
    let role_filter = params
        .get("role")
        .and_then(|v| v.as_str())
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty());
    let multimodal_filter = params.get("supports_multimodal").and_then(|v| v.as_bool());
    let decision_filter = params.get("supports_decision").and_then(|v| v.as_bool());
    let completion_filter = params.get("supports_completion").and_then(|v| v.as_bool());

    let mut ordered: Vec<&neomind_storage::LlmBackendInstance> = instances.iter().collect();
    ordered.sort_by(|a, b| a.id.cmp(&b.id));

    let mut backends = Vec::new();
    for inst in ordered {
        let is_decision_only = inst.capabilities.is_decision_only()
            || crate::builtin_llm::handlers::is_decision_instance_id(&inst.id);
        let role = if crate::builtin_llm::handlers::is_companion_instance_id(&inst.id) {
            "vlm"
        } else if is_decision_only {
            "decision"
        } else {
            "chat"
        };
        let supports_multimodal = inst.capabilities.supports_multimodal;
        let supports_decision = inst.capabilities.supports_decision();
        let supports_completion = !is_decision_only;
        if let Some(ref rf) = role_filter
            && role != rf.as_str()
        {
            continue;
        }
        if let Some(mf) = multimodal_filter
            && supports_multimodal != mf
        {
            continue;
        }
        if let Some(df) = decision_filter
            && supports_decision != df
        {
            continue;
        }
        if let Some(cf) = completion_filter
            && supports_completion != cf
        {
            continue;
        }
        let is_active = active_id.is_some_and(|aid| aid == inst.id);
        let healthy = health_lookup(&inst.id);
        let sysone_active = neomind_core::decision::is_systemone_globally_enabled()
            && !neomind_core::decision::is_decision_runtime_detached();
        let decision_ready = sysone_active
            && supports_decision
            && inst
                .endpoint
                .as_deref()
                .is_some_and(|ep| !ep.trim().is_empty())
            && healthy != Some(false);
        let decision_capabilities = inst
            .capabilities
            .decision
            .as_ref()
            .and_then(|d| serde_json::to_value(d).ok());
        // Intentionally omit `api_key` and `endpoint`.
        backends.push(json!({
            "id": inst.id,
            "name": inst.name,
            "backend_type": inst.backend_name(),
            "model": inst.model,
            "role": role,
            "is_active": is_active,
            "is_builtin": inst.is_builtin,
            "supports_multimodal": supports_multimodal,
            "supports_decision": supports_decision,
            "supports_completion": supports_completion,
            "decision_ready": decision_ready,
            "healthy": healthy,
            "decision_capabilities": decision_capabilities,
        }));
    }
    let total = backends.len();
    json!({
        "backends": backends,
        "total": total,
    })
}

async fn downscale_base64_image(
    data: &str,
    mime: &str,
    max_dim: u32,
) -> Result<(String, String), CapabilityError> {
    use base64::Engine;
    let raw_bytes = base64::engine::general_purpose::STANDARD
        .decode(data.trim())
        .map_err(|e| CapabilityError::InvalidParameters(format!("invalid image base64: {e}")))?;
    let mime_owned = mime.trim().to_string();
    let (resized, final_mime) = tokio::task::spawn_blocking(move || {
        neomind_agent::image_utils::resize_image_if_needed(raw_bytes, &mime_owned, max_dim)
    })
    .await
    .map_err(|e| CapabilityError::ProviderError(format!("image resize join error: {e}")))?;
    let b64 = base64::engine::general_purpose::STANDARD.encode(&resized);
    Ok((b64, final_mime))
}

async fn decision_images_from_param(
    value: Option<&Value>,
) -> Result<Vec<neomind_core::decision::DecisionImage>, CapabilityError> {
    use neomind_core::decision::{
        DecisionImage, DecisionImageInput, MAX_DECISION_IMAGE_DECODED_BYTES, MAX_DECISION_IMAGES,
    };
    let Some(value) = value else {
        return Ok(Vec::new());
    };
    let items = value.as_array().ok_or_else(|| {
        CapabilityError::InvalidParameters(
            "'images' must be an array of data URLs, /api/images/ paths, or {data, mime_type} objects"
                .into(),
        )
    })?;
    if items.len() > MAX_DECISION_IMAGES {
        return Err(CapabilityError::InvalidParameters(format!(
            "'images' exceeds maximum of {MAX_DECISION_IMAGES} items"
        )));
    }
    let mut out = Vec::with_capacity(items.len());
    for item in items {
        if let Some(src) = item.as_str() {
            let src = src.trim();
            if src.is_empty() {
                return Err(CapabilityError::InvalidParameters(
                    "image entry is empty".into(),
                ));
            }
            if src.starts_with("data:") {
                let img = DecisionImageInput::Url(src.to_string())
                    .into_decision_image()
                    .map_err(CapabilityError::InvalidParameters)?;
                out.push(img);
            } else if src.starts_with("/api/images/") || src.starts_with("api/images/") {
                let src_owned = if src.starts_with('/') {
                    src.to_string()
                } else {
                    format!("/{src}")
                };
                let (b64, mime) = tokio::task::spawn_blocking(move || {
                    use base64::Engine;
                    let data_dir = neomind_core::paths::data_dir();
                    let (bytes, mime) = neomind_devices::image_storage::read_internal_image_url(
                        &src_owned, &data_dir,
                    )
                    .map_err(|e| e.to_string())?;
                    if bytes.len() > MAX_DECISION_IMAGE_DECODED_BYTES {
                        return Err(format!(
                            "image exceeds maximum size ({MAX_DECISION_IMAGE_DECODED_BYTES} bytes)"
                        ));
                    }
                    let b64 = base64::engine::general_purpose::STANDARD.encode(&bytes);
                    Ok::<_, String>((b64, mime))
                })
                .await
                .map_err(|e| CapabilityError::ProviderError(format!("image read join error: {e}")))?
                .map_err(CapabilityError::InvalidParameters)?;
                let img = DecisionImageInput::Object(DecisionImage {
                    data: b64,
                    mime_type: mime.to_string(),
                })
                .into_decision_image()
                .map_err(CapabilityError::InvalidParameters)?;
                out.push(img);
            } else {
                return Err(CapabilityError::InvalidParameters(
                    "decision image string must be a data URL or /api/images/ path".into(),
                ));
            }
        } else if let Some(obj) = item.as_object() {
            let raw_data = obj
                .get("data")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| {
                    CapabilityError::InvalidParameters(
                        "decision image object is missing non-empty 'data'".into(),
                    )
                })?;
            let mime_type = obj
                .get("mime_type")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| {
                    CapabilityError::InvalidParameters(
                        "decision image object is missing non-empty 'mime_type'".into(),
                    )
                })?;
            let img = DecisionImageInput::Object(DecisionImage {
                data: raw_data.to_string(),
                mime_type: mime_type.to_string(),
            })
            .into_decision_image()
            .map_err(CapabilityError::InvalidParameters)?;
            out.push(img);
        } else {
            return Err(CapabilityError::InvalidParameters(
                "each image must be a string or {data, mime_type} object".into(),
            ));
        }
    }
    Ok(out)
}

async fn image_parts(
    value: Option<&Value>,
) -> Result<Vec<neomind_core::message::ContentPart>, CapabilityError> {
    use neomind_core::message::ContentPart;
    let Some(value) = value else {
        return Ok(Vec::new());
    };
    let items = value.as_array().ok_or_else(|| {
        CapabilityError::InvalidParameters("'images' must be an array of data URLs".into())
    })?;
    let max_dim = if items.len() > 1 { 896 } else { 1280 };
    let mut parts = Vec::with_capacity(items.len());
    for item in items {
        let src = item.as_str().ok_or_else(|| {
            CapabilityError::InvalidParameters("each image must be a string".into())
        })?;
        let src = src.trim();
        if src.is_empty() {
            return Err(CapabilityError::InvalidParameters(
                "image entry is empty".into(),
            ));
        }
        if let Some(rest) = src.strip_prefix("data:") {
            let (meta, data) = rest.split_once(',').ok_or_else(|| {
                CapabilityError::InvalidParameters("image data URL is missing a comma".into())
            })?;
            let mime = meta.strip_suffix(";base64").unwrap_or(meta);
            if data.is_empty() || mime.is_empty() {
                return Err(CapabilityError::InvalidParameters(
                    "image data URL is incomplete".into(),
                ));
            }
            let (b64, final_mime) = downscale_base64_image(data, mime, max_dim).await?;
            parts.push(ContentPart::image_base64(&b64, final_mime));
        } else if src.starts_with("/api/images/") || src.starts_with("api/images/") {
            let src_owned = if src.starts_with('/') {
                src.to_string()
            } else {
                format!("/{src}")
            };
            let (b64, mime) = tokio::task::spawn_blocking(move || {
                use base64::Engine;
                let data_dir = neomind_core::paths::data_dir();
                let (bytes, mime) =
                    neomind_devices::image_storage::read_internal_image_url(&src_owned, &data_dir)
                        .map_err(|e| e.to_string())?;
                let (resized, final_mime) =
                    neomind_agent::image_utils::resize_image_if_needed(bytes, mime, max_dim);
                let b64 = base64::engine::general_purpose::STANDARD.encode(&resized);
                Ok::<_, String>((b64, final_mime))
            })
            .await
            .map_err(|e| CapabilityError::ProviderError(format!("image read join error: {e}")))?
            .map_err(CapabilityError::InvalidParameters)?;

            parts.push(ContentPart::image_base64(&b64, mime));
        } else {
            let parsed = reqwest::Url::parse(src).map_err(|_| {
                CapabilityError::InvalidParameters(format!(
                    "image URL must be a data URL, /api/images/... path, or valid http(s) URL: {src}"
                ))
            })?;
            if !matches!(parsed.scheme(), "http" | "https") {
                return Err(CapabilityError::InvalidParameters(format!(
                    "unsupported image URL scheme '{}'",
                    parsed.scheme()
                )));
            }
            let host = parsed.host_str().ok_or_else(|| {
                CapabilityError::InvalidParameters(format!("image URL missing host: {src}"))
            })?;
            if neomind_core::net::is_private_host(host) {
                return Err(CapabilityError::InvalidParameters(format!(
                    "image URL host '{host}' is blocked (private/loopback/link-local address)"
                )));
            }
            parts.push(ContentPart::image_url(src));
        }
    }
    Ok(parts)
}

fn build_completion_messages(
    system_prompt: &str,
    message: &str,
    images: Vec<neomind_core::message::ContentPart>,
) -> Vec<neomind_core::message::Message> {
    use neomind_core::message::{Content, ContentPart, Message, MessageRole};
    let mut messages = Vec::new();
    if !system_prompt.is_empty() {
        messages.push(Message::system(system_prompt));
    }
    if images.is_empty() {
        messages.push(Message::user(message));
    } else {
        let mut parts = vec![ContentPart::text(message)];
        parts.extend(images);
        messages.push(Message::new(MessageRole::User, Content::Parts(parts)));
    }
    messages
}

async fn resolve_completion_runtime(
    manager: &neomind_agent::llm_backends::LlmBackendInstanceManager,
    model: Option<&str>,
    has_images: bool,
) -> Result<
    (
        String,
        std::sync::Arc<dyn neomind_core::llm::backend::LlmRuntime>,
    ),
    CapabilityError,
> {
    if let Some(id) = model {
        if let Some(inst) = manager.get_instance(id) {
            if inst.capabilities.is_decision_only() || inst.id.starts_with("builtin-decision-") {
                return Err(CapabilityError::InvalidParameters(format!(
                    "model '{id}' is a decision-only backend and does not support llm_complete; use llm_decision instead"
                )));
            }
            if has_images && !inst.capabilities.supports_multimodal {
                return Err(CapabilityError::InvalidParameters(format!(
                    "model '{id}' does not support image inputs"
                )));
            }
        }
        let runtime = manager.get_runtime(id).await.map_err(|e| {
            CapabilityError::ProviderError(format!("model '{id}' is not available: {e}"))
        })?;
        return Ok((id.to_string(), runtime));
    }
    if has_images {
        let mut instances = manager.list_instances();
        instances.sort_by(|a, b| a.id.cmp(&b.id));
        let active_id = manager.get_active_instance().map(|i| i.id);
        let is_eligible_mm = |i: &&neomind_storage::LlmBackendInstance| {
            i.capabilities.supports_multimodal
                && !i.capabilities.is_decision_only()
                && !i.id.starts_with("builtin-decision-")
        };
        let id = instances
            .iter()
            .find(|i| i.capabilities.supports_multimodal && i.id.starts_with("builtin-vlm-"))
            .or_else(|| {
                active_id.as_deref().and_then(|aid| {
                    instances
                        .iter()
                        .find(|i| i.id == aid)
                        .filter(is_eligible_mm)
                })
            })
            .or_else(|| instances.iter().find(is_eligible_mm))
            .map(|i| i.id.clone())
            .ok_or_else(|| {
                CapabilityError::ProviderError(
                    "no multimodal model is configured for llm_complete".into(),
                )
            })?;
        let runtime = manager.get_runtime(&id).await.map_err(|e| {
            CapabilityError::ProviderError(format!("vision model '{id}' failed to start: {e}"))
        })?;
        return Ok((id, runtime));
    }
    let active = manager.get_active_runtime().await.map_err(|e| {
        CapabilityError::ProviderError(format!("no active text model for llm_complete: {e}"))
    })?;
    let id = manager
        .get_active_instance()
        .map(|i| i.id)
        .unwrap_or_else(|| "active".to_string());
    Ok((id, active))
}

#[async_trait]
impl ExtensionCapabilityProvider for LlmCompleteCapabilityProvider {
    fn capability_manifest(&self) -> CapabilityManifest {
        CapabilityManifest {
            capabilities: vec![
                ExtensionCapability::LlmComplete,
                ExtensionCapability::LlmDecision,
                ExtensionCapability::LlmBackendList,
            ],
            api_version: "v1".to_string(),
            min_core_version: env!("CARGO_PKG_VERSION").to_string(),
            package_name: "neomind-api::llm".to_string(),
        }
    }

    async fn invoke_capability(
        &self,
        capability: ExtensionCapability,
        params: &Value,
    ) -> Result<Value, CapabilityError> {
        match capability {
            ExtensionCapability::LlmComplete => self.handle_complete(params).await,
            ExtensionCapability::LlmDecision => self.handle_decision(params).await,
            ExtensionCapability::LlmBackendList => self.handle_list_backends(params).await,
            _ => Err(CapabilityError::NotAvailable(capability)),
        }
    }
}

// ============================================================================
// Message Capability Provider (v1.5.4)
// ============================================================================

/// Provider allowing extensions to send system or alert messages via `MessageManager`.
pub struct MessageCapabilityProvider {
    services: CapabilityServices,
}

impl MessageCapabilityProvider {
    pub fn new(services: CapabilityServices) -> Self {
        Self { services }
    }

    async fn handle_message_send(&self, params: &Value) -> Result<Value, CapabilityError> {
        const MAX_TITLE_CHARS: usize = 256;
        const MAX_BODY_CHARS: usize = 4096;
        const MAX_TAGS: usize = 16;

        let title = params
            .get("title")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| {
                CapabilityError::InvalidParameters("Missing non-empty 'title'".into())
            })?;
        if title.chars().count() > MAX_TITLE_CHARS {
            return Err(CapabilityError::InvalidParameters(format!(
                "'title' exceeds max length ({MAX_TITLE_CHARS} chars)"
            )));
        }
        let message_body = params
            .get("message")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| {
                CapabilityError::InvalidParameters("Missing non-empty 'message'".into())
            })?;
        if message_body.chars().count() > MAX_BODY_CHARS {
            return Err(CapabilityError::InvalidParameters(format!(
                "'message' exceeds max length ({MAX_BODY_CHARS} chars)"
            )));
        }

        let manager: Arc<neomind_messages::MessageManager> = self
            .services
            .get::<neomind_messages::MessageManager>(keys::MESSAGE_MANAGER)
            .ok_or(CapabilityError::NotAvailable(
                ExtensionCapability::MessageSend,
            ))?;

        let severity = match params
            .get("severity")
            .and_then(|v| v.as_str())
            .unwrap_or("info")
            .to_ascii_lowercase()
            .as_str()
        {
            "warning" | "warn" => neomind_messages::MessageSeverity::Warning,
            "critical" | "error" => neomind_messages::MessageSeverity::Critical,
            "emergency" => neomind_messages::MessageSeverity::Emergency,
            _ => neomind_messages::MessageSeverity::Info,
        };
        let caller_ext_id = params.get("_extension_id").and_then(|v| v.as_str());
        let raw_category = params
            .get("category")
            .and_then(|v| v.as_str())
            .unwrap_or("extension")
            .trim();
        if raw_category.chars().count() > 64 {
            return Err(CapabilityError::InvalidParameters(
                "'category' exceeds max length (64 chars)".into(),
            ));
        }
        let category = if raw_category.is_empty()
            || (caller_ext_id.is_some()
                && matches!(
                    raw_category.to_ascii_lowercase().as_str(),
                    "system" | "security"
                )) {
            "extension"
        } else {
            raw_category
        };
        // Always derive authoritative source from host-injected `_extension_id`
        // so extensions cannot spoof `"system"` / `"security"` alerts.
        let caller_source = params.get("source").and_then(|v| v.as_str());
        let source = if let Some(ext_id) = caller_ext_id {
            format!("extension:{ext_id}")
        } else {
            "extension".to_string()
        };

        let mut msg = neomind_messages::Message::new(
            category.to_string(),
            severity,
            title.to_string(),
            message_body.to_string(),
            source,
        );
        let mut meta = params.get("metadata").cloned().unwrap_or_else(|| json!({}));
        if let Some(sub) = caller_source
            && caller_ext_id.is_some()
            && let Value::Object(ref mut m) = meta
        {
            let truncated: String = sub.chars().take(64).collect();
            m.insert("extension_source".to_string(), json!(truncated));
        }
        if let Ok(meta_bytes) = serde_json::to_vec(&meta)
            && meta_bytes.len() > 8192
        {
            return Err(CapabilityError::InvalidParameters(
                "'metadata' exceeds max serialized size (8192 bytes)".into(),
            ));
        }
        if !matches!(meta, Value::Object(ref m) if m.is_empty()) {
            msg.metadata = Some(meta);
        }
        if let Some(tags) = params.get("tags").and_then(|v| v.as_array()) {
            msg.tags = tags
                .iter()
                .take(MAX_TAGS)
                .filter_map(|v| v.as_str().map(|s| s.chars().take(64).collect()))
                .collect();
        }

        let created = manager
            .create_message(msg)
            .await
            .map_err(|e| CapabilityError::ProviderError(e.to_string()))?;

        Ok(json!({
            "success": true,
            "id": created.id.to_string(),
        }))
    }
}

#[async_trait]
impl ExtensionCapabilityProvider for MessageCapabilityProvider {
    fn capability_manifest(&self) -> CapabilityManifest {
        CapabilityManifest {
            capabilities: vec![ExtensionCapability::MessageSend],
            api_version: "v1".to_string(),
            min_core_version: env!("CARGO_PKG_VERSION").to_string(),
            package_name: "neomind-api::message".to_string(),
        }
    }

    async fn invoke_capability(
        &self,
        capability: ExtensionCapability,
        params: &Value,
    ) -> Result<Value, CapabilityError> {
        match capability {
            ExtensionCapability::MessageSend => self.handle_message_send(params).await,
            _ => Err(CapabilityError::NotAvailable(capability)),
        }
    }
}

// ============================================================================
// Helper Functions
// ============================================================================

use neomind_core::extension::ExtensionContext;

/// Register all built-in capability providers with an extension context
pub async fn register_builtin_providers(
    context: &ExtensionContext,
    services: CapabilityServices,
    event_bus: Arc<EventBus>,
    session_manager_holder: SessionManagerHolder,
    clean_slate: CleanSlateHolder,
) {
    register_builtin_providers_with_dispatcher(
        context,
        services,
        event_bus,
        None,
        session_manager_holder,
        clean_slate,
    )
    .await;
}

/// Register all built-in capability providers with event dispatcher support
pub async fn register_builtin_providers_with_dispatcher(
    context: &ExtensionContext,
    services: CapabilityServices,
    event_bus: Arc<EventBus>,
    event_dispatcher: Option<std::sync::Arc<neomind_core::extension::EventDispatcher>>,
    session_manager_holder: SessionManagerHolder,
    clean_slate: CleanSlateHolder,
) {
    // Clone event_bus for ChatStream provider before it's moved into EventCapabilityProvider.
    let event_bus_for_chat = event_bus.clone();

    let device_provider = Arc::new(DeviceCapabilityProvider::new(services.clone()));
    context
        .register_provider("neomind-api::device".to_string(), device_provider)
        .await;

    // Use with_dispatcher if event_dispatcher is provided for dynamic subscription support
    let event_provider = if let Some(dispatcher) = event_dispatcher {
        Arc::new(EventCapabilityProvider::with_dispatcher(
            event_bus, dispatcher,
        ))
    } else {
        Arc::new(EventCapabilityProvider::new(event_bus))
    };
    context
        .register_provider("neomind-api::event".to_string(), event_provider)
        .await;

    let telemetry_provider = Arc::new(TelemetryCapabilityProvider::new(services.clone()));
    context
        .register_provider("neomind-api::telemetry".to_string(), telemetry_provider)
        .await;

    let rule_provider = Arc::new(RuleCapabilityProvider::new(services.clone()));
    context
        .register_provider("neomind-api::rule".to_string(), rule_provider)
        .await;

    let extension_provider = Arc::new(ExtensionCallCapabilityProvider::new(services.clone()));
    context
        .register_provider("neomind-api::extension".to_string(), extension_provider)
        .await;

    let storage_provider = Arc::new(StorageCapabilityProvider::new(services.clone()));
    context
        .register_provider("neomind-api::storage".to_string(), storage_provider)
        .await;

    let agent_provider = Arc::new(AgentCapabilityProvider::new(clean_slate));
    context
        .register_provider("neomind-api::agent".to_string(), agent_provider)
        .await;
    let services_for_message = services;

    let chat_stream_provider = Arc::new(ChatStreamCapabilityProvider::new(
        session_manager_holder.clone(),
        event_bus_for_chat.clone(),
    ));
    context
        .register_provider("neomind-api::chat_stream".to_string(), chat_stream_provider)
        .await;

    let chat_session_provider = Arc::new(ChatSessionCapabilityProvider::new(
        session_manager_holder,
        event_bus_for_chat,
    ));
    context
        .register_provider(
            "neomind-api::chat_session".to_string(),
            chat_session_provider,
        )
        .await;

    let llm_provider = Arc::new(LlmCompleteCapabilityProvider::new());
    context
        .register_provider("neomind-api::llm".to_string(), llm_provider)
        .await;

    let message_provider = Arc::new(MessageCapabilityProvider::new(services_for_message));
    context
        .register_provider("neomind-api::message".to_string(), message_provider)
        .await;

    tracing::info!("Registered all built-in capability providers (11 providers, 26 capabilities)");
}

// ============================================================================
// Composite Capability Provider for Isolated Extensions
// ============================================================================

use std::collections::HashMap;

/// Composite capability provider that routes to appropriate sub-providers.
///
/// This is used for isolated extensions that need to invoke capabilities
/// on the host process. It routes each capability to the appropriate provider.
pub struct CompositeCapabilityProvider {
    providers: HashMap<String, Arc<dyn ExtensionCapabilityProvider>>,
}

impl Default for CompositeCapabilityProvider {
    fn default() -> Self {
        Self::new()
    }
}

impl CompositeCapabilityProvider {
    /// Create a new composite provider
    pub fn new() -> Self {
        Self {
            providers: HashMap::new(),
        }
    }

    /// Add a provider for a specific package
    pub fn with_provider(
        mut self,
        package_name: String,
        provider: Arc<dyn ExtensionCapabilityProvider>,
    ) -> Self {
        self.providers.insert(package_name, provider);
        self
    }

    /// Create composite provider with all built-in providers
    pub fn with_all_providers(
        services: CapabilityServices,
        event_bus: Arc<EventBus>,
        event_dispatcher: Option<std::sync::Arc<neomind_core::extension::EventDispatcher>>,
        session_manager_holder: SessionManagerHolder,
        clean_slate: CleanSlateHolder,
    ) -> Self {
        Self::with_all_providers_and_push_tx(
            services,
            event_bus,
            event_dispatcher,
            session_manager_holder,
            clean_slate,
            None,
        )
    }

    /// Create composite provider with all built-in providers and an optional
    /// late-bound `SessionPushTxHolder` for notifying `/chat` clients after
    /// extension-driven chat turns complete.
    pub fn with_all_providers_and_push_tx(
        services: CapabilityServices,
        event_bus: Arc<EventBus>,
        event_dispatcher: Option<std::sync::Arc<neomind_core::extension::EventDispatcher>>,
        session_manager_holder: SessionManagerHolder,
        clean_slate: CleanSlateHolder,
        session_push_tx_holder: Option<SessionPushTxHolder>,
    ) -> Self {
        let mut composite = Self::new();

        // Clone event_bus for ChatStream provider before it's moved into EventCapabilityProvider below.
        let event_bus_for_chat = event_bus.clone();

        let device_provider = Arc::new(DeviceCapabilityProvider::new(services.clone()));
        composite
            .providers
            .insert("neomind-api::device".to_string(), device_provider);

        let event_provider = if let Some(dispatcher) = event_dispatcher {
            Arc::new(EventCapabilityProvider::with_dispatcher(
                event_bus, dispatcher,
            ))
        } else {
            Arc::new(EventCapabilityProvider::new(event_bus))
        };
        composite
            .providers
            .insert("neomind-api::event".to_string(), event_provider);

        let telemetry_provider = Arc::new(TelemetryCapabilityProvider::new(services.clone()));
        composite
            .providers
            .insert("neomind-api::telemetry".to_string(), telemetry_provider);

        let rule_provider = Arc::new(RuleCapabilityProvider::new(services.clone()));
        composite
            .providers
            .insert("neomind-api::rule".to_string(), rule_provider);

        let extension_provider = Arc::new(ExtensionCallCapabilityProvider::new(services.clone()));
        composite
            .providers
            .insert("neomind-api::extension".to_string(), extension_provider);

        let storage_provider = Arc::new(StorageCapabilityProvider::new(services.clone()));
        composite
            .providers
            .insert("neomind-api::storage".to_string(), storage_provider);

        let agent_provider = Arc::new(AgentCapabilityProvider::new(clean_slate));
        composite
            .providers
            .insert("neomind-api::agent".to_string(), agent_provider);

        // ChatStream provider — needs late-binding session_manager holder.
        let chat_stream_provider = Arc::new(ChatStreamCapabilityProvider::new(
            session_manager_holder.clone(),
            event_bus_for_chat.clone(),
        ));
        composite
            .providers
            .insert("neomind-api::chat_stream".to_string(), chat_stream_provider);

        // ChatSession provider (Phase 2: persistent session-stream + direct
        // routing). Shares the same session_manager holder + event_bus as
        // ChatStream — they're alternative APIs over the same SessionManager.
        let mut chat_session_provider =
            ChatSessionCapabilityProvider::new(session_manager_holder, event_bus_for_chat);
        if let Some(holder) = session_push_tx_holder {
            chat_session_provider = chat_session_provider.with_session_push_tx(holder);
        }
        composite.providers.insert(
            "neomind-api::chat_session".to_string(),
            Arc::new(chat_session_provider),
        );

        let llm_provider = Arc::new(LlmCompleteCapabilityProvider::new());
        composite
            .providers
            .insert("neomind-api::llm".to_string(), llm_provider);

        let message_provider = Arc::new(MessageCapabilityProvider::new(services));
        composite
            .providers
            .insert("neomind-api::message".to_string(), message_provider);

        composite
    }
}

#[async_trait]
impl ExtensionCapabilityProvider for CompositeCapabilityProvider {
    fn capability_manifest(&self) -> CapabilityManifest {
        let mut all_capabilities = Vec::new();

        for provider in self.providers.values() {
            let manifest = provider.capability_manifest();
            all_capabilities.extend(manifest.capabilities);
        }

        CapabilityManifest {
            capabilities: all_capabilities,
            api_version: "v1".to_string(),
            min_core_version: "0.5.0".to_string(),
            package_name: "neomind-api::composite".to_string(),
        }
    }

    async fn invoke_capability(
        &self,
        capability: ExtensionCapability,
        params: &Value,
    ) -> Result<Value, CapabilityError> {
        // Route to appropriate provider based on capability
        let provider_name = capability_to_provider(&capability);

        if let Some(provider) = self.providers.get(provider_name) {
            provider.invoke_capability(capability, params).await
        } else {
            Err(CapabilityError::ProviderNotFound(capability))
        }
    }

    fn on_extension_unloaded(&self, extension_id: &str) {
        for provider in self.providers.values() {
            provider.on_extension_unloaded(extension_id);
        }
    }
}

/// Map capability to provider package name
fn capability_to_provider(capability: &ExtensionCapability) -> &'static str {
    match capability {
        ExtensionCapability::DeviceMetricsRead
        | ExtensionCapability::DeviceMetricsWrite
        | ExtensionCapability::DeviceControl
        | ExtensionCapability::DeviceTemplateRegister
        | ExtensionCapability::DeviceRegister
        | ExtensionCapability::DeviceUnregister
        | ExtensionCapability::DeviceList
        | ExtensionCapability::DeviceStatusUpdate => "neomind-api::device",

        ExtensionCapability::EventPublish | ExtensionCapability::EventSubscribe => {
            "neomind-api::event"
        }

        ExtensionCapability::TelemetryHistory | ExtensionCapability::MetricsAggregate => {
            "neomind-api::telemetry"
        }

        ExtensionCapability::RuleTrigger => "neomind-api::rule",

        ExtensionCapability::ExtensionCall => "neomind-api::extension",

        ExtensionCapability::StorageQuery => "neomind-api::storage",

        ExtensionCapability::AgentTrigger => "neomind-api::agent",

        ExtensionCapability::ChatStream | ExtensionCapability::ChatStreamCancel => {
            "neomind-api::chat_stream"
        }

        ExtensionCapability::ChatSessionOpen
        | ExtensionCapability::ChatSessionSend
        | ExtensionCapability::ChatSessionClose
        | ExtensionCapability::ChatStreamCancelTurn => "neomind-api::chat_session",

        ExtensionCapability::LlmComplete
        | ExtensionCapability::LlmDecision
        | ExtensionCapability::LlmBackendList => "neomind-api::llm",

        ExtensionCapability::MessageSend => "neomind-api::message",

        _ => "neomind-api::custom",
    }
}

// ============================================================================
// Helper functions for JSON → Registry type conversions
// ============================================================================

/// Parse a MetricDefinition from a JSON object
fn parse_metric_from_json(v: &Value) -> Option<neomind_devices::MdlMetricDefinition> {
    serde_json::from_value(v.clone()).ok()
}

/// Parse a CommandDefinition from a JSON object
fn parse_command_from_json(v: &Value) -> Option<neomind_devices::CommandDefinition> {
    serde_json::from_value(v.clone()).ok()
}

// ============================================================================
// HTTP Capability Provider
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use neomind_devices::{ConnectionConfig, DeviceConfig, DeviceRegistry};

    #[tokio::test]
    async fn test_device_unregister_enforces_extension_ownership() {
        let registry = Arc::new(DeviceRegistry::new());
        let event_bus = EventBus::new();
        let device_service = Arc::new(DeviceService::new(registry, event_bus));

        // Register the device type template first
        device_service
            .register_template(neomind_devices::DeviceTypeTemplate {
                device_type: "sensor".to_string(),
                name: "Test Sensor".to_string(),
                description: "Test".to_string(),
                categories: vec![],
                mode: neomind_devices::DeviceTypeMode::Full,
                metrics: vec![],
                uplink_samples: vec![],
                commands: vec![],
                default_offline_timeout_secs: None,
                store_raw: None,
                builtin_version: None,
                ct_prov: None,
            })
            .await
            .unwrap();

        // Register a device owned by "ext-alpha"
        device_service
            .register_device(DeviceConfig {
                device_id: "dev-alpha-1".to_string(),
                name: "Alpha Sensor".to_string(),
                device_type: "sensor".to_string(),
                adapter_type: "extension".to_string(),
                connection_config: ConnectionConfig::default(),
                adapter_id: Some("ext-alpha".to_string()),
                last_seen: 0,
                offline_timeout_secs: None,
            })
            .await
            .unwrap();

        // Register an unowned device (adapter_id = None, e.g. manual/non-extension device)
        let _ = device_service
            .register_device(DeviceConfig {
                device_id: "dev-unowned-1".to_string(),
                name: "Unowned Sensor".to_string(),
                device_type: "sensor".to_string(),
                adapter_type: "mqtt".to_string(),
                connection_config: ConnectionConfig::default(),
                adapter_id: None,
                last_seen: 0,
                offline_timeout_secs: None,
            })
            .await;
        assert!(
            device_service.get_device("dev-unowned-1").is_some(),
            "unowned device must be present in registry"
        );

        let services =
            CapabilityServices::new().with_service(keys::DEVICE_SERVICE, device_service.clone());
        let provider = DeviceCapabilityProvider::new(services);

        // Extension B cannot unregister Extension A's device
        let err = provider
            .invoke_capability(
                ExtensionCapability::DeviceUnregister,
                &json!({
                    "device_id": "dev-alpha-1",
                    "_extension_id": "ext-beta",
                }),
            )
            .await
            .expect_err("ext-beta must not unregister ext-alpha's device");
        assert!(
            err.to_string().contains("Permission denied"),
            "unexpected error: {}",
            err
        );
        assert!(device_service.get_device("dev-alpha-1").is_some());

        // Extension cannot unregister a non-extension (adapter_id = None) device
        let err = provider
            .invoke_capability(
                ExtensionCapability::DeviceUnregister,
                &json!({
                    "device_id": "dev-unowned-1",
                    "_extension_id": "ext-alpha",
                }),
            )
            .await
            .expect_err("ext-alpha must not unregister unowned device");
        assert!(
            err.to_string().contains("Permission denied"),
            "unexpected error: {}",
            err
        );
        assert!(device_service.get_device("dev-unowned-1").is_some());

        // Extension A CAN unregister its own device
        let res = provider
            .invoke_capability(
                ExtensionCapability::DeviceUnregister,
                &json!({
                    "device_id": "dev-alpha-1",
                    "_extension_id": "ext-alpha",
                }),
            )
            .await
            .expect("owner extension should unregister its own device");
        assert_eq!(res.get("success").and_then(|v| v.as_bool()), Some(true));
        assert!(device_service.get_device("dev-alpha-1").is_none());
    }

    #[tokio::test]
    async fn test_event_publish_attaches_authoritative_source_extension_id() {
        let event_bus = Arc::new(EventBus::new());
        let mut rx = event_bus.subscribe();
        let provider = EventCapabilityProvider::new(event_bus);

        provider
            .invoke_capability(
                ExtensionCapability::EventPublish,
                &json!({
                    "event_type": "custom_alert",
                    "payload": {
                        "msg": "hello",
                        "_source_extension_id": "spoofed-ext",
                    },
                    "_extension_id": "real-ext",
                }),
            )
            .await
            .unwrap();

        let (event, _meta) = tokio::time::timeout(std::time::Duration::from_secs(1), rx.recv())
            .await
            .expect("event should arrive")
            .expect("channel should be open");

        match event {
            neomind_core::event::NeoMindEvent::Custom { event_type, data } => {
                assert_eq!(event_type, "custom_alert");
                assert_eq!(
                    data.get("_source_extension_id").and_then(|v| v.as_str()),
                    Some("real-ext")
                );
                assert_eq!(data.get("msg").and_then(|v| v.as_str()), Some("hello"));
            }
            other => panic!("expected Custom event, got {:?}", other),
        }
    }

    #[tokio::test]
    async fn test_extension_call_rejects_self_recursion() {
        let provider = ExtensionCallCapabilityProvider::new(CapabilityServices::new());
        let err = provider
            .invoke_capability(
                ExtensionCapability::ExtensionCall,
                &json!({
                    "extension_id": "ext-self",
                    "command": "ping",
                    "_extension_id": "ext-self",
                }),
            )
            .await
            .expect_err("self-call should be rejected");
        assert!(
            err.to_string().contains("cannot call itself"),
            "unexpected error: {}",
            err
        );
    }

    #[tokio::test]
    async fn test_chat_session_open_preserves_existing_user_owner() {
        let mgr = Arc::new(SessionManager::memory());
        let existing_sid = mgr.get_or_create_session(None).await;
        assert!(mgr.claim_session_owner(&existing_sid, "user:alice"));

        let holder: SessionManagerHolder = Arc::new(tokio::sync::RwLock::new(Some(mgr.clone())));
        let bus = Arc::new(EventBus::new());
        let provider = ChatSessionCapabilityProvider::new(holder, bus);

        let res = provider
            .invoke_capability(
                ExtensionCapability::ChatSessionOpen,
                &json!({ "session_id": existing_sid }),
            )
            .await
            .expect("opening existing session should succeed");

        assert_eq!(res["session_id"].as_str(), Some(existing_sid.as_str()));
        assert_eq!(res["created"].as_bool(), Some(false));
        // Existing owner must NOT have been overwritten to "system:extension"
        assert!(mgr.claim_session_owner(&existing_sid, "user:alice"));
        assert!(!mgr.claim_session_owner(&existing_sid, "system:extension"));

        // Newly created sessions still default to "system:extension"
        let created_res = provider
            .invoke_capability(ExtensionCapability::ChatSessionOpen, &json!({}))
            .await
            .expect("creating new session should succeed");
        let new_sid = created_res["session_id"].as_str().expect("session_id");
        assert_eq!(created_res["created"].as_bool(), Some(true));
        assert!(mgr.claim_session_owner(new_sid, "system:extension"));
        assert!(!mgr.claim_session_owner(new_sid, "user:alice"));
    }

    #[tokio::test]
    async fn test_chat_session_send_emits_stream_resync_on_push_tx() {
        let mgr = Arc::new(SessionManager::memory());
        let sid = mgr.get_or_create_session(None).await;
        let holder: SessionManagerHolder = Arc::new(tokio::sync::RwLock::new(Some(mgr)));
        let (push_tx, mut push_rx) = tokio::sync::broadcast::channel(16);
        let push_holder: SessionPushTxHolder = Arc::new(tokio::sync::RwLock::new(Some(push_tx)));
        let bus = Arc::new(EventBus::new());
        let provider =
            ChatSessionCapabilityProvider::new(holder, bus).with_session_push_tx(push_holder);

        let _ = provider
            .invoke_capability(
                ExtensionCapability::ChatSessionSend,
                &json!({ "session_id": sid, "message": "hello" }),
            )
            .await
            .expect("send should return turn_id");

        let ev = tokio::time::timeout(std::time::Duration::from_secs(2), push_rx.recv())
            .await
            .expect("should receive stream_resync")
            .expect("broadcast channel open");
        assert_eq!(ev.session_id, sid);
        let parsed: serde_json::Value = serde_json::from_str(&ev.json).expect("valid json");
        assert_eq!(parsed["type"], "stream_resync");
        assert_eq!(parsed["sessionId"], sid);
        assert_eq!(parsed["source"], "extension");
    }

    #[tokio::test]
    async fn test_chat_session_open_with_stale_id_reports_created_and_claims_owner() {
        let mgr = Arc::new(SessionManager::memory());
        let holder: SessionManagerHolder = Arc::new(tokio::sync::RwLock::new(Some(mgr.clone())));
        let bus = Arc::new(EventBus::new());
        let provider = ChatSessionCapabilityProvider::new(holder, bus);

        let stale_id = "nonexistent-stale-session-id";
        let res = provider
            .invoke_capability(
                ExtensionCapability::ChatSessionOpen,
                &json!({ "session_id": stale_id }),
            )
            .await
            .expect("opening stale session id should allocate a new session");

        let new_sid = res["session_id"].as_str().expect("session_id");
        assert_ne!(new_sid, stale_id);
        assert_eq!(res["created"].as_bool(), Some(true));
        assert_eq!(
            mgr.session_owner(new_sid).as_deref(),
            Some("system:extension")
        );
    }

    #[test]
    fn test_chat_stream_cancel_routes_to_chat_stream_provider() {
        assert_eq!(
            capability_to_provider(&ExtensionCapability::ChatStreamCancel),
            "neomind-api::chat_stream"
        );
        assert_eq!(
            capability_to_provider(&ExtensionCapability::DeviceList),
            "neomind-api::device"
        );
        assert_eq!(
            capability_to_provider(&ExtensionCapability::DeviceStatusUpdate),
            "neomind-api::device"
        );
        assert_eq!(
            capability_to_provider(&ExtensionCapability::MessageSend),
            "neomind-api::message"
        );
        assert_eq!(
            capability_to_provider(&ExtensionCapability::LlmComplete),
            "neomind-api::llm"
        );
        assert_eq!(
            capability_to_provider(&ExtensionCapability::LlmDecision),
            "neomind-api::llm"
        );
        assert_eq!(
            capability_to_provider(&ExtensionCapability::LlmBackendList),
            "neomind-api::llm"
        );
    }

    #[test]
    fn test_extension_call_cycle_and_depth_guard() {
        let mut graph: HashMap<String, HashMap<String, usize>> = HashMap::new();
        // Self-call
        assert!(check_extension_call_cycle(&graph, "a", "a").is_err());

        // A -> B active, then B -> A must be rejected as cycle
        graph.entry("a".into()).or_default().insert("b".into(), 1);
        assert!(check_extension_call_cycle(&graph, "b", "a").is_err());

        // A -> B -> C active, then C -> A must be rejected as cycle
        graph.entry("b".into()).or_default().insert("c".into(), 1);
        assert!(check_extension_call_cycle(&graph, "c", "a").is_err());

        // Acyclic C -> D is fine (depth 3 <= 4)
        assert!(check_extension_call_cycle(&graph, "c", "d").is_ok());
        graph.entry("c".into()).or_default().insert("d".into(), 1);
        // D -> E pushes chain to 4 (still OK)
        assert!(check_extension_call_cycle(&graph, "d", "e").is_ok());
        graph.entry("d".into()).or_default().insert("e".into(), 1);
        // E -> F exceeds MAX_EXTENSION_CALL_DEPTH (4)
        assert!(check_extension_call_cycle(&graph, "e", "f").is_err());

        // Combined incoming + 1 + outgoing check: (x -> y -> z) + (m -> n -> o)
        // linking z -> m creates length 5 > 4
        let mut split_graph: HashMap<String, HashMap<String, usize>> = HashMap::new();
        split_graph
            .entry("x".into())
            .or_default()
            .insert("y".into(), 1);
        split_graph
            .entry("y".into())
            .or_default()
            .insert("z".into(), 1);
        split_graph
            .entry("m".into())
            .or_default()
            .insert("n".into(), 1);
        split_graph
            .entry("n".into())
            .or_default()
            .insert("o".into(), 1);
        assert!(check_extension_call_cycle(&split_graph, "z", "m").is_err());
    }

    #[tokio::test]
    async fn test_extension_call_rejects_spoofed_call_chain_bypass_and_diamond_depth() {
        let provider = ExtensionCallCapabilityProvider::new(CapabilityServices::new());
        // Seed active_calls with a->b so b->a forms a cycle.
        provider
            .active_calls
            .lock()
            .entry("a".into())
            .or_default()
            .insert("b".into(), 1);

        // Caller-supplied `_call_chain: ["dummy"]` MUST NOT bypass host cycle tracking.
        let err = provider
            .invoke_capability(
                ExtensionCapability::ExtensionCall,
                &json!({
                    "extension_id": "a",
                    "command": "ping",
                    "_extension_id": "b",
                    "_call_chain": ["dummy"],
                }),
            )
            .await
            .expect_err("spoofed _call_chain must not bypass cycle detection");
        assert!(
            err.to_string().contains("Circular extension_call"),
            "unexpected error: {}",
            err
        );

        // Diamond DAG longest-path depth test:
        // caller="s" -> target="t" -> "u" -> "w" -> "x" -> "y" (depth 5 > MAX 4),
        // even though a shorter edge "t" -> "w" also exists.
        let mut diamond: HashMap<String, HashMap<String, usize>> = HashMap::new();
        diamond.entry("t".into()).or_default().insert("w".into(), 1);
        diamond.entry("t".into()).or_default().insert("u".into(), 1);
        diamond.entry("u".into()).or_default().insert("w".into(), 1);
        diamond.entry("w".into()).or_default().insert("x".into(), 1);
        diamond.entry("x".into()).or_default().insert("y".into(), 1);
        assert!(
            check_extension_call_cycle(&diamond, "s", "t").is_err(),
            "diamond DAG longest path (5) must exceed MAX_EXTENSION_CALL_DEPTH (4)"
        );
    }

    #[tokio::test]
    async fn test_event_subscription_ownership_and_isolation() {
        let bus = Arc::new(EventBus::new());
        let provider = EventCapabilityProvider::new(bus);

        let sub_res = provider
            .invoke_capability(
                ExtensionCapability::EventSubscribe,
                &json!({
                    "action": "subscribe",
                    "_extension_id": "ext-alpha",
                    "subscription": { "event_types": ["DeviceMetric"] }
                }),
            )
            .await
            .expect("subscribe should succeed");
        let sub_id = sub_res["subscription_id"].as_str().unwrap().to_string();

        // List isolates per extension
        let list_beta = provider
            .invoke_capability(
                ExtensionCapability::EventSubscribe,
                &json!({ "action": "list", "_extension_id": "ext-beta" }),
            )
            .await
            .unwrap();
        assert_eq!(list_beta["count"], 0);

        // Cross-extension poll denied
        let err = provider
            .invoke_capability(
                ExtensionCapability::EventSubscribe,
                &json!({
                    "action": "poll",
                    "subscription_id": sub_id,
                    "_extension_id": "ext-beta",
                }),
            )
            .await
            .expect_err("ext-beta must not poll ext-alpha subscription");
        assert!(err.to_string().contains("Permission denied"), "{err}");

        // Cross-extension unsubscribe denied
        let err = provider
            .invoke_capability(
                ExtensionCapability::EventSubscribe,
                &json!({
                    "action": "unsubscribe",
                    "subscription_id": sub_id,
                    "_extension_id": "ext-beta",
                }),
            )
            .await
            .expect_err("ext-beta must not unsubscribe ext-alpha subscription");
        assert!(err.to_string().contains("Permission denied"), "{err}");

        // Owner still sees subscription, and unload hook removes it
        provider.on_extension_unloaded("ext-alpha");
        let list_alpha = provider
            .invoke_capability(
                ExtensionCapability::EventSubscribe,
                &json!({ "action": "list", "_extension_id": "ext-alpha" }),
            )
            .await
            .unwrap();
        assert_eq!(list_alpha["count"], 0);
    }

    #[tokio::test]
    async fn test_device_register_and_status_update_enforce_ownership() {
        let registry = Arc::new(DeviceRegistry::new());
        let event_bus = EventBus::new();
        let device_service = Arc::new(DeviceService::new(registry, event_bus));
        device_service
            .register_template(neomind_devices::DeviceTypeTemplate::new("sensor", "Sensor"))
            .await
            .unwrap();
        device_service
            .register_device(DeviceConfig {
                device_id: "owned-dev".to_string(),
                name: "Owned Sensor".to_string(),
                device_type: "sensor".to_string(),
                adapter_type: "extension".to_string(),
                connection_config: ConnectionConfig::default(),
                adapter_id: Some("ext-alpha".to_string()),
                last_seen: 0,
                offline_timeout_secs: None,
            })
            .await
            .unwrap();

        let services =
            CapabilityServices::new().with_service(keys::DEVICE_SERVICE, device_service.clone());
        let provider = DeviceCapabilityProvider::new(services);

        // ext-beta cannot take over ext-alpha's device via device_register
        let err = provider
            .invoke_capability(
                ExtensionCapability::DeviceRegister,
                &json!({
                    "device_id": "owned-dev",
                    "name": "Hijacked",
                    "device_type": "sensor",
                    "_extension_id": "ext-beta",
                }),
            )
            .await
            .expect_err("device takeover must be rejected");
        assert!(err.to_string().contains("Permission denied"), "{err}");
        assert_eq!(
            device_service
                .get_device("owned-dev")
                .unwrap()
                .adapter_id
                .as_deref(),
            Some("ext-alpha")
        );

        // ext-beta cannot mutate status of ext-alpha's device
        let err = provider
            .invoke_capability(
                ExtensionCapability::DeviceStatusUpdate,
                &json!({
                    "device_id": "owned-dev",
                    "status": "offline",
                    "_extension_id": "ext-beta",
                }),
            )
            .await
            .expect_err("cross-extension status update must be rejected");
        assert!(err.to_string().contains("Permission denied"), "{err}");

        // ext-alpha CAN claim a legacy extension device with adapter_id = None,
        // while MQTT devices with adapter_id = None remain protected.
        device_service
            .register_device(DeviceConfig {
                device_id: "legacy-ext-dev".to_string(),
                name: "Legacy Ext Sensor".to_string(),
                device_type: "sensor".to_string(),
                adapter_type: "extension".to_string(),
                connection_config: ConnectionConfig::default(),
                adapter_id: None,
                last_seen: 0,
                offline_timeout_secs: None,
            })
            .await
            .unwrap();
        let _ = device_service
            .register_device(DeviceConfig {
                device_id: "mqtt-dev".to_string(),
                name: "MQTT Sensor".to_string(),
                device_type: "sensor".to_string(),
                adapter_type: "mqtt".to_string(),
                connection_config: ConnectionConfig::default(),
                adapter_id: None,
                last_seen: 0,
                offline_timeout_secs: None,
            })
            .await;
        assert!(device_service.get_device("mqtt-dev").is_some());
        provider
            .invoke_capability(
                ExtensionCapability::DeviceRegister,
                &json!({
                    "device_id": "legacy-ext-dev",
                    "name": "Claimed Sensor",
                    "device_type": "sensor",
                    "_extension_id": "ext-alpha",
                }),
            )
            .await
            .expect("bridge extension must be able to claim legacy extension device");
        assert_eq!(
            device_service
                .get_device("legacy-ext-dev")
                .unwrap()
                .adapter_id
                .as_deref(),
            Some("ext-alpha")
        );
        let err = provider
            .invoke_capability(
                ExtensionCapability::DeviceRegister,
                &json!({
                    "device_id": "mqtt-dev",
                    "name": "Hijacked MQTT",
                    "device_type": "sensor",
                    "_extension_id": "ext-alpha",
                }),
            )
            .await
            .expect_err("MQTT device must remain protected");
        assert!(err.to_string().contains("Permission denied"), "{err}");

        // ext-alpha can update status of its own device
        provider
            .invoke_capability(
                ExtensionCapability::DeviceStatusUpdate,
                &json!({
                    "device_id": "owned-dev",
                    "status": "online",
                    "_extension_id": "ext-alpha",
                }),
            )
            .await
            .expect("owner status update should succeed");
    }

    #[tokio::test]
    async fn test_event_capability_subscribe_poll_list_unsubscribe() {
        let bus = Arc::new(EventBus::new());
        let provider = EventCapabilityProvider::new(bus.clone());

        let sub_res = provider
            .invoke_capability(
                ExtensionCapability::EventSubscribe,
                &json!({
                    "action": "subscribe",
                    "_extension_id": "ext-a",
                    "subscription": { "event_types": ["DeviceMetric"] }
                }),
            )
            .await
            .expect("subscribe should succeed");
        let sub_id = sub_res["subscription_id"].as_str().unwrap().to_string();

        // List returns our subscription
        let list_res = provider
            .invoke_capability(
                ExtensionCapability::EventSubscribe,
                &json!({ "action": "list", "_extension_id": "ext-a" }),
            )
            .await
            .expect("list should succeed");
        assert_eq!(list_res["count"], 1);

        // Give the spawned subscriber task a tick to attach, then publish.
        tokio::task::yield_now().await;
        bus.publish(neomind_core::NeoMindEvent::DeviceMetric {
            device_id: "dev-1".into(),
            metric: "temp".into(),
            value: neomind_core::event::MetricValue::Float(24.5),
            timestamp: 100,
            quality: Some(1.0),
            is_virtual: None,
        })
        .await;

        let mut polled = Vec::new();
        for _ in 0..20 {
            let poll_res = provider
                .invoke_capability(
                    ExtensionCapability::EventSubscribe,
                    &json!({ "action": "poll", "subscription_id": sub_id }),
                )
                .await
                .expect("poll should succeed");
            if let Some(arr) = poll_res["events"].as_array()
                && !arr.is_empty()
            {
                polled.extend(arr.iter().cloned());
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        assert_eq!(polled.len(), 1);
        assert_eq!(polled[0]["event_type"], "DeviceMetric");

        // Unsubscribe removes it cleanly
        provider
            .invoke_capability(
                ExtensionCapability::EventSubscribe,
                &json!({ "action": "unsubscribe", "subscription_id": sub_id }),
            )
            .await
            .expect("unsubscribe should succeed");
        let list_after = provider
            .invoke_capability(
                ExtensionCapability::EventSubscribe,
                &json!({ "action": "list", "_extension_id": "ext-a" }),
            )
            .await
            .unwrap();
        assert_eq!(list_after["count"], 0);
    }

    #[tokio::test]
    async fn test_device_batch_write_integer_preservation_and_telemetry_normalization() {
        let registry = Arc::new(neomind_devices::DeviceRegistry::new());
        let event_bus = EventBus::new();
        let device_service = Arc::new(DeviceService::new(registry.clone(), event_bus.clone()));
        let telemetry = Arc::new(TimeSeriesStorage::memory().unwrap());
        device_service
            .set_telemetry_storage(telemetry.clone())
            .await;

        registry
            .register_template(neomind_devices::DeviceTypeTemplate::new("sensor", "Sensor"))
            .await
            .unwrap();
        let dev_cfg = neomind_devices::registry::DeviceConfig {
            device_id: "dev-int".into(),
            name: "Int Sensor".into(),
            device_type: "sensor".into(),
            adapter_type: "manual".into(),
            connection_config: neomind_devices::ConnectionConfig::default(),
            adapter_id: None,
            last_seen: 0,
            offline_timeout_secs: None,
        };
        registry.register_device(dev_cfg).await.unwrap();

        let services = CapabilityServices::new()
            .with_service(keys::DEVICE_SERVICE, device_service.clone())
            .with_service(keys::TELEMETRY_STORAGE, telemetry.clone())
            .with_service(keys::EVENT_BUS, Arc::new(event_bus));

        let dev_provider = DeviceCapabilityProvider::new(services.clone());
        let write_res = dev_provider
            .invoke_capability(
                ExtensionCapability::DeviceMetricsWrite,
                &json!({
                    "device_id": "dev-int",
                    "metrics": [
                        { "metric": "count", "value": 42, "timestamp": 1_700_000_000_000i64 },
                        { "metric": "temp", "value": 23.5, "timestamp": 1_700_000_000i64 }
                    ]
                }),
            )
            .await
            .expect("batch write should succeed");
        assert_eq!(write_res["written"], 2);
        assert!(write_res.get("value").is_none(), "must not echo raw value");

        let count_pt = telemetry
            .latest("device:dev-int", "count")
            .await
            .unwrap()
            .expect("count point must exist");
        assert!(
            matches!(
                count_pt.value,
                neomind_devices::mdl::MetricValue::Integer(42)
            ),
            "integer must stay Integer, got {:?}",
            count_pt.value
        );

        // Flush buffered writes so the range query sees them immediately.
        telemetry.flush().unwrap();

        // Telemetry query with raw device_id (no "device:" prefix) + millisecond range
        let tel_provider = TelemetryCapabilityProvider::new(services.clone());
        let hist = tel_provider
            .invoke_capability(
                ExtensionCapability::TelemetryHistory,
                &json!({
                    "device_id": "dev-int",
                    "metric": "count",
                    "start": 1_699_999_000_000i64,
                    "end": 1_700_001_000_000i64
                }),
            )
            .await
            .expect("telemetry history should normalize prefix and ms timestamps");
        assert_eq!(hist["count"], 1);

        // device_status_update + device_list
        dev_provider
            .invoke_capability(
                ExtensionCapability::DeviceStatusUpdate,
                &json!({ "device_id": "dev-int", "status": "online" }),
            )
            .await
            .expect("status update should succeed");
        let list = dev_provider
            .invoke_capability(
                ExtensionCapability::DeviceList,
                &json!({ "status": "connected" }),
            )
            .await
            .expect("device_list should succeed");
        assert_eq!(list["total"], 1);
        assert_eq!(list["devices"][0]["device_id"], "dev-int");
    }

    #[tokio::test]
    async fn test_message_send_capability() {
        let mm = Arc::new(neomind_messages::MessageManager::new());
        let services = CapabilityServices::new().with_service(keys::MESSAGE_MANAGER, mm.clone());
        let provider = MessageCapabilityProvider::new(services);

        let res = provider
            .invoke_capability(
                ExtensionCapability::MessageSend,
                &json!({
                    "title": "Camera Alert",
                    "message": "Motion detected",
                    "severity": "warning",
                    "source": "system",
                    "_extension_id": "cam-ext"
                }),
            )
            .await
            .expect("message_send should succeed");
        assert_eq!(res["success"], true);
        let msgs = mm.list_messages().await;
        assert_eq!(msgs.len(), 1);
        assert_eq!(msgs[0].title, "Camera Alert");
        assert_eq!(msgs[0].source, "extension:cam-ext");
        assert_eq!(
            msgs[0]
                .metadata
                .as_ref()
                .and_then(|m| m.get("extension_source"))
                .and_then(|v| v.as_str()),
            Some("system")
        );
    }

    #[test]
    fn test_list_backends_sanitized_and_filtered() {
        use neomind_storage::llm_backends::DecisionCapabilities;
        use neomind_storage::{LlmBackendInstance, LlmBackendType};
        let mut chat = LlmBackendInstance::new(
            "ollama-main".into(),
            "Ollama Main".into(),
            LlmBackendType::Ollama,
        );
        chat.model = "qwen3:4b".into();
        chat.endpoint = Some("http://127.0.0.1:11434".into());
        chat.api_key = Some("sk-secret-never-leak".into());
        chat.is_active = true;
        chat.capabilities.supports_multimodal = false;

        let mut vlm = LlmBackendInstance::new(
            "builtin-vlm-minicpm".into(),
            "MiniCPM-V".into(),
            LlmBackendType::LlamaCpp,
        );
        vlm.model = "minicpm-v".into();
        vlm.endpoint = Some("http://127.0.0.1:29385".into());
        vlm.is_builtin = true;
        vlm.capabilities.supports_multimodal = true;

        let mut dec = LlmBackendInstance::new(
            "builtin-decision-0.8b".into(),
            "Intern Decision".into(),
            LlmBackendType::LlamaCpp,
        );
        dec.model = "intern-decision-0.8b".into();
        dec.endpoint = Some("http://127.0.0.1:29395".into());
        dec.api_key = Some("sk-dec-secret".into());
        dec.is_builtin = true;
        dec.capabilities.supports_multimodal = true;
        dec.capabilities.decision = Some(DecisionCapabilities {
            decision_only: true,
            supports_vision: true,
            max_ctx: Some(4096),
            primitives: vec!["noul".into(), "choice".into(), "score".into()],
        });

        let health = |id: &str| match id {
            "builtin-decision-0.8b" => Some(true),
            _ => None,
        };
        let all = list_backends_sanitized(
            &[chat.clone(), vlm.clone(), dec.clone()],
            Some("ollama-main"),
            health,
            &json!({}),
        );
        assert_eq!(all["total"], 3);
        let ids: Vec<&str> = all["backends"]
            .as_array()
            .unwrap()
            .iter()
            .map(|b| b["id"].as_str().unwrap())
            .collect();
        assert_eq!(
            ids,
            vec![
                "builtin-decision-0.8b",
                "builtin-vlm-minicpm",
                "ollama-main"
            ]
        );
        let serialized = all.to_string();
        assert!(!serialized.contains("sk-secret-never-leak"));
        assert!(!serialized.contains("sk-dec-secret"));
        assert!(!serialized.contains("127.0.0.1"));
        assert!(!serialized.contains("endpoint"));
        assert!(!serialized.contains("api_key"));

        // `is_active` derives strictly from `active_id`, not stale `inst.is_active`.
        let stale_check = list_backends_sanitized(
            &[chat.clone(), vlm.clone(), dec.clone()],
            Some("builtin-vlm-minicpm"),
            health,
            &json!({}),
        );
        assert_eq!(stale_check["backends"][1]["is_active"], true);
        assert_eq!(stale_check["backends"][2]["is_active"], false);

        let dec_only = list_backends_sanitized(
            &[chat.clone(), vlm.clone(), dec.clone()],
            Some("ollama-main"),
            health,
            &json!({ "role": "decision" }),
        );
        assert_eq!(dec_only["total"], 1);
        assert_eq!(dec_only["backends"][0]["id"], "builtin-decision-0.8b");
        assert_eq!(dec_only["backends"][0]["supports_completion"], false);
        assert_eq!(dec_only["backends"][0]["decision_ready"], true);
        assert_eq!(dec_only["backends"][0]["healthy"], true);

        let dec_unhealthy = list_backends_sanitized(
            &[chat.clone(), vlm.clone(), dec.clone()],
            Some("ollama-main"),
            |_| Some(false),
            &json!({ "role": "decision" }),
        );
        assert_eq!(dec_unhealthy["backends"][0]["decision_ready"], false);
        assert_eq!(dec_unhealthy["backends"][0]["healthy"], false);

        let mm_all = list_backends_sanitized(
            &[chat.clone(), vlm.clone(), dec.clone()],
            Some("ollama-main"),
            health,
            &json!({ "supports_multimodal": true }),
        );
        assert_eq!(mm_all["total"], 2);

        let mm_completion = list_backends_sanitized(
            &[chat, vlm, dec],
            Some("ollama-main"),
            health,
            &json!({ "supports_multimodal": true, "supports_completion": true }),
        );
        assert_eq!(mm_completion["total"], 1);
        assert_eq!(mm_completion["backends"][0]["role"], "vlm");
        assert_eq!(mm_completion["backends"][0]["supports_completion"], true);
    }

    #[tokio::test]
    async fn test_handle_decision_rejects_invalid_temperature() {
        let provider = LlmCompleteCapabilityProvider::new();
        for bad_temp in [json!(0.0), json!(-0.5), json!("hot")] {
            let err = provider
                .handle_decision(&json!({
                    "state": "temp=80",
                    "questions": {
                        "q": { "type": "noul", "instructions": "alert?" }
                    },
                    "temperature": bad_temp
                }))
                .await
                .expect_err("invalid temperature must fail");
            assert!(
                matches!(err, CapabilityError::InvalidParameters(_)),
                "unexpected error: {err:?}"
            );
        }
    }

    #[tokio::test]
    async fn test_decision_images_from_param_variants() {
        let imgs = decision_images_from_param(Some(&json!([
            "data:image/jpeg;base64,QUJD",
            { "data": "data:image/png;base64,REVG", "mime_type": "image/png" },
            { "data": "R0hJ", "mime_type": "image/webp" }
        ])))
        .await
        .expect("should parse valid image entries");
        assert_eq!(imgs.len(), 3);
        assert_eq!(imgs[0].mime_type, "image/jpeg");
        assert_eq!(imgs[0].data, "QUJD");
        assert_eq!(imgs[1].mime_type, "image/png");
        assert_eq!(imgs[1].data, "REVG");
        assert_eq!(imgs[2].mime_type, "image/webp");
        assert_eq!(imgs[2].data, "R0hJ");

        assert!(
            decision_images_from_param(Some(&json!(["http://example.com/a.jpg"])))
                .await
                .is_err()
        );
        assert!(
            decision_images_from_param(Some(&json!([{ "data": "" , "mime_type": "image/png" }])))
                .await
                .is_err()
        );
    }

    #[tokio::test]
    async fn test_image_parts_downscales_oversized_image() {
        use base64::Engine;
        let img = image::RgbImage::from_pixel(1600, 900, image::Rgb([12, 120, 200]));
        let mut buf = std::io::Cursor::new(Vec::new());
        img.write_to(&mut buf, image::ImageFormat::Png).unwrap();
        let b64 = base64::engine::general_purpose::STANDARD.encode(buf.into_inner());
        let data_url = format!("data:image/png;base64,{b64}");

        let parts = image_parts(Some(&json!([data_url])))
            .await
            .expect("image_parts should succeed");
        assert_eq!(parts.len(), 1);
        match &parts[0] {
            neomind_core::message::ContentPart::ImageBase64 {
                data, mime_type, ..
            } => {
                assert_eq!(mime_type, "image/jpeg");
                let decoded = base64::engine::general_purpose::STANDARD
                    .decode(data)
                    .unwrap();
                let out_img = image::load_from_memory(&decoded).unwrap();
                assert!(out_img.width() <= 1280 && out_img.height() <= 1280);
            }
            _ => panic!("expected ContentPart::ImageBase64"),
        }
    }

    #[tokio::test]
    async fn test_decision_capability_mock_systemone_annotates_certainty() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use tokio::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.unwrap();
            let mut buf = vec![0u8; 8192];
            let _ = sock.read(&mut buf).await.unwrap();
            let body = json!({
                "id": "dec-1",
                "model": "mock-sysone",
                "answers": {
                    "has_fire": { "type": "noul", "noul": 0.9 }
                },
                "usage": { "input_tokens": 12, "output_tokens": 1 }
            })
            .to_string();
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            sock.write_all(resp.as_bytes()).await.unwrap();
        });

        let client = neomind_agent::llm_backends::SystemOneClient::new(
            neomind_agent::llm_backends::SystemOneConfig::new(
                format!("http://{addr}"),
                "mock-sysone",
            ),
        )
        .unwrap();
        use neomind_core::decision::DecisionRuntime;
        let dec_req: neomind_core::decision::DecisionRequest = serde_json::from_value(json!({
            "state": { "camera": "cam-1" },
            "questions": {
                "has_fire": { "type": "noul", "instructions": "Is there visible fire?" }
            }
        }))
        .unwrap();
        let raw_resp = client.decide(dec_req).await.unwrap();
        let out = format_decision_capability_response(raw_resp);
        server.await.unwrap();

        assert_eq!(out["id"], "dec-1");
        assert_eq!(out["model"], "mock-sysone");
        assert_eq!(out["answers"]["has_fire"]["type"], "noul");
        let certainty = out["answers"]["has_fire"]["certainty"].as_f64().unwrap();
        assert!((certainty - 0.8).abs() < 1e-4, "certainty={certainty}");
    }

    #[test]
    fn format_decision_capability_response_sanitizes_paths_and_cjk_names() {
        let make_resp = |model: &str| neomind_core::decision::DecisionResponse {
            id: Some("d1".into()),
            model: model.into(),
            answers: neomind_core::decision::IndexMap::new(),
            usage: None,
            latency_ms: 10,
        };
        assert_eq!(
            format_decision_capability_response_with_model(
                make_resp(
                    "/Users/alice/Library/Application Support/com.neomind.neomind/data/models/vllm-d3-lite/vllm-d3-lite-q8_0.gguf"
                ),
                Some("vllm-d3-lite"),
            )["model"],
            "vllm-d3-lite"
        );
        assert_eq!(
            format_decision_capability_response_with_model(
                make_resp("/data/models/视觉模型"),
                None,
            )["model"],
            "视觉模型"
        );
        assert_eq!(
            format_decision_capability_response_with_model(
                make_resp("internlm/Intern-Decision-0.8B"),
                Some("fallback"),
            )["model"],
            "internlm/Intern-Decision-0.8B"
        );
    }

    #[test]
    fn format_decision_capability_response_supports_d1_primitives() {
        let dec_req: neomind_core::decision::DecisionRequest = serde_json::from_value(json!({
            "state": null,
            "images": [{ "data": "AAAA", "mime_type": "image/jpeg" }],
            "questions": {
                "tags": { "type": "choice", "instructions": "Tags?", "criteria": { "a": "A", "b": "B" }, "multiple": true },
                "cnt": { "type": "number", "instructions": "Count?", "range": [0, 5], "step": 1 },
                "obj": { "type": "box", "instructions": "Where?" },
                "objs": { "type": "boxes", "instructions": "All?", "max": 3 }
            },
            "score_readout": "median",
            "abstain_below": 0.25,
            "set_size": 2
        }))
        .unwrap();
        assert!(neomind_core::decision::validate_decision_request(&dec_req).is_ok());

        let resp = neomind_core::decision::DecisionResponse {
            id: Some("d1-cap".into()),
            model: "d1-2b".into(),
            answers: neomind_core::decision::IndexMap::from([
                (
                    "tags".into(),
                    serde_json::from_value(json!({
                        "type": "choice",
                        "choices": ["a"],
                        "probabilities": { "a": 0.9, "b": 0.1 }
                    }))
                    .unwrap(),
                ),
                (
                    "cnt".into(),
                    serde_json::from_value(json!({
                        "type": "number",
                        "number": 2.0,
                        "interval": [1.0, 3.0],
                        "unit": "items"
                    }))
                    .unwrap(),
                ),
                (
                    "obj".into(),
                    serde_json::from_value(json!({
                        "type": "box",
                        "box": { "top": 0.1, "bottom": 0.5, "left": 0.2, "right": 0.6 },
                        "found": 0.9,
                        "confidence": 0.77
                    }))
                    .unwrap(),
                ),
                (
                    "objs".into(),
                    serde_json::from_value(json!({
                        "type": "boxes",
                        "boxes": [],
                        "count": 0,
                        "at_least": false,
                        "presence": [0.1]
                    }))
                    .unwrap(),
                ),
            ]),
            usage: None,
            latency_ms: 42,
        };
        let out = format_decision_capability_response_with_model(resp, Some("d1-2b"));
        assert_eq!(out["answers"]["tags"]["choices"], json!(["a"]));
        assert_eq!(out["answers"]["cnt"]["number"], 2.0);
        assert!((out["answers"]["obj"]["certainty"].as_f64().unwrap() - 0.77).abs() < 1e-4);
        assert!((out["answers"]["objs"]["certainty"].as_f64().unwrap() - 0.8).abs() < 1e-4);
    }

    #[tokio::test]
    async fn handle_decision_accepts_files_alias_without_state() {
        let provider = LlmCompleteCapabilityProvider::new();
        let err = provider
            .handle_decision(&json!({
                "files": ["https://example.com/disallowed.jpg"],
                "questions": { "q": { "type": "noul", "instructions": "ok?" } }
            }))
            .await
            .expect_err("remote URL in files alias must be rejected");
        assert!(matches!(err, CapabilityError::InvalidParameters(_)));
        let imgs = decision_images_from_param(Some(&json!(["data:image/jpeg;base64,AAAA"])))
            .await
            .unwrap();
        assert_eq!(imgs.len(), 1);
        assert_eq!(imgs[0].mime_type, "image/jpeg");
    }

    #[tokio::test]
    async fn handle_decision_status_probe_succeeds_without_error() {
        let provider = LlmCompleteCapabilityProvider::new();
        let res = provider
            .handle_decision(&json!({ "action": "status" }))
            .await
            .expect("status probe must succeed whether or not a decision model is installed");
        assert!(res.get("available").and_then(Value::as_bool).is_some());
        assert!(res.get("primitives").and_then(Value::as_array).is_some());
    }

    #[test]
    fn parse_complete_json_options_handles_modes_and_validation() {
        let (m, s) = parse_complete_json_options(&json!({})).unwrap();
        assert_eq!((m, s), (None, None));

        let (m, s) = parse_complete_json_options(&json!({ "json_mode": true })).unwrap();
        assert_eq!(m, Some(true));
        assert!(s.is_none());

        let schema = json!({ "type": "object", "properties": { "a": { "type": "string" } } });
        let (m, s) = parse_complete_json_options(&json!({ "json_schema": schema })).unwrap();
        assert_eq!(m, Some(true));
        assert_eq!(s, Some(schema.clone()));

        let (m, s) = parse_complete_json_options(&json!({
            "json_schema": serde_json::to_string(&schema).unwrap()
        }))
        .unwrap();
        assert_eq!(m, Some(true));
        assert_eq!(s, Some(schema.clone()));

        let (m, s) = parse_complete_json_options(&json!({
            "response_format": { "type": "json_object" }
        }))
        .unwrap();
        assert_eq!(m, Some(true));
        assert!(s.is_none());

        let (m, s) = parse_complete_json_options(&json!({
            "response_format": {
                "type": "json_schema",
                "json_schema": { "name": "resp", "schema": schema }
            }
        }))
        .unwrap();
        assert_eq!(m, Some(true));
        assert_eq!(s, Some(schema));

        assert!(parse_complete_json_options(&json!({ "json_schema": [1, 2] })).is_err());
        assert!(parse_complete_json_options(&json!({ "json_schema": "{bad json" })).is_err());
    }

    #[test]
    fn parse_decision_priority_meta_enforces_interactive_and_background_lanes() {
        let def = parse_decision_priority_meta(None).unwrap();
        assert_eq!(
            def.priority,
            neomind_core::decision::DecisionPriority::P1Interactive
        );
        assert_eq!(def.pillar, "extension_decision");

        let nul = parse_decision_priority_meta(Some(&Value::Null)).unwrap();
        assert_eq!(
            nul.priority,
            neomind_core::decision::DecisionPriority::P1Interactive
        );

        let inter = parse_decision_priority_meta(Some(&json!("Interactive"))).unwrap();
        assert_eq!(
            inter.priority,
            neomind_core::decision::DecisionPriority::P1Interactive
        );

        let p1 = parse_decision_priority_meta(Some(&json!("p1"))).unwrap();
        assert_eq!(
            p1.priority,
            neomind_core::decision::DecisionPriority::P1Interactive
        );

        let bg = parse_decision_priority_meta(Some(&json!("background"))).unwrap();
        assert_eq!(
            bg.priority,
            neomind_core::decision::DecisionPriority::P2Background
        );
        assert_eq!(bg.pillar, "extension_decision_bg");

        let p2 = parse_decision_priority_meta(Some(&json!("P2"))).unwrap();
        assert_eq!(
            p2.priority,
            neomind_core::decision::DecisionPriority::P2Background
        );

        for bad in [
            json!("p0"),
            json!("safety"),
            json!("p0_safety"),
            json!("urgent"),
            json!(1),
        ] {
            let err = parse_decision_priority_meta(Some(&bad))
                .expect_err("must reject P0/safety escalation and invalid values");
            assert!(matches!(err, CapabilityError::InvalidParameters(_)));
        }
    }
}

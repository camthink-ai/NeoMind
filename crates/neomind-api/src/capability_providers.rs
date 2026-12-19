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
            for metric_def in &template.metrics {
                if let Ok(Some(latest)) = telemetry_storage
                    .latest(&format!("device:{}", device_id), &metric_def.name)
                    .await
                {
                    metrics.insert(
                        metric_def.name.clone(),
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

        let metric = params
            .get("metric")
            .and_then(|v| v.as_str())
            .ok_or_else(|| CapabilityError::InvalidParameters("Missing metric".to_string()))?;

        let value = params
            .get("value")
            .ok_or_else(|| CapabilityError::InvalidParameters("Missing value".to_string()))?;

        // Optional timestamp parameter.
        // Auto-detect seconds vs milliseconds: values > 10_000_000_000 are milliseconds
        // (corresponds to year 2286 in seconds), otherwise treat as seconds.
        let timestamp_raw = params
            .get("timestamp")
            .and_then(|v| v.as_i64())
            .unwrap_or_else(|| chrono::Utc::now().timestamp_millis());
        let timestamp_secs = if timestamp_raw > 10_000_000_000 {
            timestamp_raw / 1000 // milliseconds → seconds
        } else {
            timestamp_raw // already in seconds
        };

        let telemetry_storage: Arc<TimeSeriesStorage> = self
            .services
            .get::<TimeSeriesStorage>(keys::TELEMETRY_STORAGE)
            .ok_or(CapabilityError::NotAvailable(
                ExtensionCapability::DeviceMetricsWrite,
            ))?;

        use neomind_devices::mdl::MetricValue;
        let mut metric_value = if value.is_number() {
            MetricValue::Float(value.as_f64().unwrap_or(0.0))
        } else if value.is_string() {
            MetricValue::String(value.as_str().unwrap_or("").to_string())
        } else if value.is_boolean() {
            MetricValue::Boolean(value.as_bool().unwrap_or(false))
        } else {
            MetricValue::String(value.to_string())
        };
        if let MetricValue::String(ref raw) = metric_value
            && neomind_devices::image_storage::looks_like_base64_image(raw)
        {
            let raw_owned = raw.clone();
            let dev_id = device_id.to_string();
            let met_name = metric.to_string();
            let data_dir = self
                .services
                .get::<std::path::PathBuf>(keys::DATA_DIR)
                .map(|p| (*p).clone())
                .unwrap_or_else(neomind_core::paths::data_dir);
            match tokio::task::spawn_blocking(move || {
                let bytes = neomind_devices::image_storage::try_decode_base64_image(&raw_owned)?;
                Some(neomind_devices::image_storage::save_image_binary(
                    &dev_id,
                    &met_name,
                    timestamp_secs,
                    &bytes,
                    &data_dir,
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

        // Store with seconds timestamp (internal storage unit is seconds)
        let data_point = neomind_devices::telemetry::DataPoint {
            timestamp: timestamp_secs,
            value: metric_value.clone(),
            quality: Some(1.0),
            metadata: None,
        };

        let write_source_id = format!("device:{}", device_id);
        telemetry_storage
            .write(&write_source_id, metric, data_point)
            .await
            .map_err(|e| CapabilityError::ProviderError(e.to_string()))?;

        // Update last_seen so the device doesn't show "Never Connected"
        if let Some(device_service) = self.services.get::<DeviceService>(keys::DEVICE_SERVICE) {
            device_service
                .update_last_seen(device_id, timestamp_secs)
                .await;
        }

        // Publish DeviceMetric event to EventBus so frontend receives real-time updates.
        // The is_virtual flag prevents feedback loops: ExtensionEventSubscriptionService
        // skips re-dispatching virtual DeviceMetric events to extensions, breaking the
        // cycle: extension → write metric → DeviceMetric → extension → write metric → ...
        if let Some(event_bus) = self.services.get::<EventBus>(keys::EVENT_BUS) {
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

            event_bus
                .publish(neomind_core::NeoMindEvent::DeviceMetric {
                    device_id: device_id.to_string(),
                    metric: metric.to_string(),
                    value: event_value,
                    timestamp: timestamp_secs,
                    quality: Some(1.0),
                    is_virtual: Some(true),
                })
                .await;
        }

        Ok(json!({
            "success": true,
            "device_id": device_id,
            "metric": metric,
            "value": value,
            "is_virtual": true,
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
            _ => Err(CapabilityError::NotAvailable(capability)),
        }
    }
}

// ============================================================================
// Event Capability Provider
// ============================================================================

/// Provider for event-related capabilities
pub struct EventCapabilityProvider {
    event_bus: Arc<EventBus>,
    subscriptions: std::sync::Arc<
        parking_lot::RwLock<std::collections::HashMap<String, EventSubscriptionInfo>>,
    >,
    /// Event dispatcher for registering dynamic subscriptions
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

        // Attach authoritative source extension ID so extension-published custom events
        // are attributable and auditable (overwriting any caller-supplied value).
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

        let extension_id = subscription
            .get("extension_id")
            .and_then(|v| v.as_str())
            .ok_or_else(|| {
                CapabilityError::InvalidParameters(
                    "Missing extension_id in subscription".to_string(),
                )
            })?;

        let event_types: Vec<String> = subscription
            .get("event_types")
            .and_then(|v| v.as_array())
            .ok_or_else(|| CapabilityError::InvalidParameters("Missing event_types".to_string()))?
            .iter()
            .filter_map(|v| v.as_str())
            .map(String::from)
            .collect();

        if event_types.is_empty() {
            return Err(CapabilityError::InvalidParameters(
                "No event types specified".to_string(),
            ));
        }

        let subscription_id = uuid::Uuid::new_v4().to_string();
        let subscription_info = EventSubscriptionInfo {
            subscription_id: subscription_id.clone(),
            event_types: event_types.clone(),
            filter: subscription.get("filters").cloned(),
            extension_id: Some(extension_id.to_string()),
            created_at: chrono::Utc::now().timestamp_millis(),
        };

        // Store subscription info
        self.subscriptions
            .write()
            .insert(subscription_id.clone(), subscription_info);

        // Register with EventDispatcher if available
        // This enables dynamic event subscription at runtime
        if let Some(dispatcher) = &self.event_dispatcher {
            // Create a channel for receiving events (for isolated extensions)
            let (tx, _rx) = tokio::sync::mpsc::channel(100);

            // Register the subscription with the dispatcher
            // Note: For in-process extensions, they should use event_subscriptions() method
            // This dynamic subscription is mainly for isolated extensions
            dispatcher.register_isolated_extension(
                format!("dynamic:{}", subscription_id),
                event_types.clone(),
                tx,
            );

            tracing::info!(
                subscription_id = %subscription_id,
                extension_id = %extension_id,
                event_types = ?event_types,
                "Registered dynamic event subscription with EventDispatcher"
            );
        }

        Ok(json!({
            "success": true,
            "subscription_id": subscription_id,
            "event_types": event_types,
        }))
    }

    fn handle_event_unsubscribe(&self, params: &Value) -> Result<Value, CapabilityError> {
        let subscription_id = params
            .get("subscription_id")
            .and_then(|v| v.as_str())
            .ok_or_else(|| {
                CapabilityError::InvalidParameters("Missing subscription_id".to_string())
            })?;

        self.subscriptions.write().remove(subscription_id);

        Ok(json!({
            "success": true,
            "subscription_id": subscription_id,
        }))
    }

    pub fn get_subscriptions(&self) -> Vec<EventSubscriptionInfo> {
        self.subscriptions.read().values().cloned().collect()
    }

    pub fn remove_extension_subscriptions(&self, extension_id: &str) {
        let mut subs = self.subscriptions.write();
        subs.retain(|_, sub| sub.extension_id.as_deref() != Some(extension_id));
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
        let source_id = params
            .get("device_id")
            .and_then(|v| v.as_str())
            .ok_or_else(|| CapabilityError::InvalidParameters("Missing device_id".to_string()))?;

        let metric = params
            .get("metric")
            .and_then(|v| v.as_str())
            .ok_or_else(|| CapabilityError::InvalidParameters("Missing metric".to_string()))?;

        let now = chrono::Utc::now().timestamp();
        let start = params
            .get("start")
            .and_then(|v| v.as_i64())
            .unwrap_or(now - 86400);
        let end = params.get("end").and_then(|v| v.as_i64()).unwrap_or(now);

        let telemetry_storage: Arc<TimeSeriesStorage> = self
            .services
            .get::<TimeSeriesStorage>(keys::TELEMETRY_STORAGE)
            .ok_or(CapabilityError::NotAvailable(
                ExtensionCapability::TelemetryHistory,
            ))?;

        let points = telemetry_storage
            .query(source_id, metric, start, end)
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
            "device_id": source_id,
            "metric": metric,
            "start": start,
            "end": end,
            "count": data.len(),
            "data": data,
        }))
    }

    async fn handle_metrics_aggregate(&self, params: &Value) -> Result<Value, CapabilityError> {
        let source_id = params
            .get("device_id")
            .and_then(|v| v.as_str())
            .ok_or_else(|| CapabilityError::InvalidParameters("Missing device_id".to_string()))?;

        let metric = params
            .get("metric")
            .and_then(|v| v.as_str())
            .ok_or_else(|| CapabilityError::InvalidParameters("Missing metric".to_string()))?;

        let aggregation = params
            .get("aggregation")
            .and_then(|v| v.as_str())
            .unwrap_or("avg");

        let now = chrono::Utc::now().timestamp();
        let start = params
            .get("start")
            .and_then(|v| v.as_i64())
            .unwrap_or(now - 86400);
        let end = params.get("end").and_then(|v| v.as_i64()).unwrap_or(now);

        let telemetry_storage: Arc<TimeSeriesStorage> = self
            .services
            .get::<TimeSeriesStorage>(keys::TELEMETRY_STORAGE)
            .ok_or(CapabilityError::NotAvailable(
                ExtensionCapability::MetricsAggregate,
            ))?;

        let aggregated = telemetry_storage
            .aggregate(source_id, metric, start, end)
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
            "device_id": source_id,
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

/// Provider for extension-to-extension calls
pub struct ExtensionCallCapabilityProvider {
    services: CapabilityServices,
}

impl ExtensionCallCapabilityProvider {
    pub fn new(services: CapabilityServices) -> Self {
        Self { services }
    }

    async fn handle_extension_call(&self, params: &Value) -> Result<Value, CapabilityError> {
        let extension_id = params
            .get("extension_id")
            .and_then(|v| v.as_str())
            .ok_or_else(|| {
                CapabilityError::InvalidParameters("Missing extension_id".to_string())
            })?;

        // Loop guard: prevent an extension from calling itself via extension_call,
        // which would deadlock its single-threaded IPC command loop.
        if let Some(caller_id) = params.get("_extension_id").and_then(|v| v.as_str())
            && caller_id == extension_id
        {
            return Err(CapabilityError::InvalidParameters(format!(
                "Extension '{}' cannot call itself via extension_call",
                caller_id
            )));
        }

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
                        for metric_def in &template.metrics {
                            if let Ok(Some(latest)) = telemetry_storage
                                .latest(&format!("device:{}", device_id), &metric_def.name)
                                .await
                            {
                                metrics.insert(
                                    metric_def.name.clone(),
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
pub struct ChatSessionCapabilityProvider {
    session_manager: SessionManagerHolder,
    event_bus: Arc<EventBus>,
}

impl ChatSessionCapabilityProvider {
    pub fn new(session_manager: SessionManagerHolder, event_bus: Arc<EventBus>) -> Self {
        Self {
            session_manager,
            event_bus,
        }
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
        let _ = mgr.claim_session_owner(&session_id, "system:extension");
        let created = existing.is_none();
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
        let sid = session_id.clone();
        let tid = turn_id.clone();

        tokio::spawn(async move {
            let stream = match mgr.process_message_events(&sid, &message).await {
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
                            session_id: sid,
                            reason: "error".into(),
                            error: Some(format!("upstream: {}", e)),
                            timestamp: chrono::Utc::now().timestamp_millis(),
                        })
                        .await;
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
                    session_id: sid,
                    reason: "completed".into(),
                    error: None,
                    timestamp: chrono::Utc::now().timestamp_millis(),
                })
                .await;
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

/// `llm_complete`: one `LlmRuntime::generate` call.
///
/// Extensions that need a picture described (tuyun watermark) use this instead
/// of `chat_session_open`. Nothing is written to the chat session store.
#[derive(Default)]
pub struct LlmCompleteCapabilityProvider;

impl LlmCompleteCapabilityProvider {
    pub fn new() -> Self {
        Self
    }

    async fn handle(&self, params: &Value) -> Result<Value, CapabilityError> {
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
        let model = params
            .get("model")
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
        let images = image_parts(params.get("images"))?;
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
}

fn image_parts(
    value: Option<&Value>,
) -> Result<Vec<neomind_core::message::ContentPart>, CapabilityError> {
    use neomind_core::message::ContentPart;
    let Some(value) = value else {
        return Ok(Vec::new());
    };
    let items = value.as_array().ok_or_else(|| {
        CapabilityError::InvalidParameters("'images' must be an array of data URLs".into())
    })?;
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
            parts.push(ContentPart::image_base64(data, mime));
        } else {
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
        let runtime = manager.get_runtime(id).await.map_err(|e| {
            CapabilityError::ProviderError(format!("model '{id}' is not available: {e}"))
        })?;
        return Ok((id.to_string(), runtime));
    }
    if has_images {
        let instances = manager.list_instances();
        let id = instances
            .iter()
            .find(|i| i.capabilities.supports_multimodal && i.id.starts_with("builtin-vlm-"))
            .or_else(|| {
                instances
                    .iter()
                    .find(|i| i.capabilities.supports_multimodal)
            })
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
        .list_instances()
        .into_iter()
        .find(|i| i.is_active)
        .map(|i| i.id)
        .unwrap_or_else(|| "active".to_string());
    Ok((id, active))
}

#[async_trait]
impl ExtensionCapabilityProvider for LlmCompleteCapabilityProvider {
    fn capability_manifest(&self) -> CapabilityManifest {
        CapabilityManifest {
            capabilities: vec![ExtensionCapability::LlmComplete],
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
            ExtensionCapability::LlmComplete => self.handle(params).await,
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
    let _ = services;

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

    tracing::info!("Registered all built-in capability providers (10 providers, 21 capabilities)");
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
        let _ = services;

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
        let chat_session_provider = Arc::new(ChatSessionCapabilityProvider::new(
            session_manager_holder,
            event_bus_for_chat,
        ));
        composite.providers.insert(
            "neomind-api::chat_session".to_string(),
            chat_session_provider,
        );

        let llm_provider = Arc::new(LlmCompleteCapabilityProvider::new());
        composite
            .providers
            .insert("neomind-api::llm".to_string(), llm_provider);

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
}

/// Map capability to provider package name
fn capability_to_provider(capability: &ExtensionCapability) -> &'static str {
    match capability {
        ExtensionCapability::DeviceMetricsRead
        | ExtensionCapability::DeviceMetricsWrite
        | ExtensionCapability::DeviceControl
        | ExtensionCapability::DeviceTemplateRegister
        | ExtensionCapability::DeviceRegister
        | ExtensionCapability::DeviceUnregister => "neomind-api::device",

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

        ExtensionCapability::ChatStream => "neomind-api::chat_stream",

        ExtensionCapability::ChatStreamCancel => "neomind-api::chat_stream_cancel",

        ExtensionCapability::ChatSessionOpen
        | ExtensionCapability::ChatSessionSend
        | ExtensionCapability::ChatSessionClose
        | ExtensionCapability::ChatStreamCancelTurn => "neomind-api::chat_session",

        ExtensionCapability::LlmComplete => "neomind-api::llm",

        ExtensionCapability::Custom(_) => "neomind-api::custom",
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
}

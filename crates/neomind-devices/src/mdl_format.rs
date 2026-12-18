//! Machine Description Language (MDL) - Device Type Definition
//!
//! MDL is a JSON-based format for describing device types in the NeoMind IoT platform.
//!
//! ## MDL Structure
//!
//! MDL supports two modes:
//!
//! ### Simple Mode (Raw data + LLM)
//! ```json
//! {
//!   "device_type": "camera",
//!   "name": "AI Camera",
//!   "mode": "simple",
//!   "description": "AI摄像头，支持拍照和休眠",
//!   "uplink": {
//!     "samples": [
//!       {"cmd": "frame", "data": "base64...", "ts": 1234567890},
//!       {"cmd": "status", "ai_enabled": true}
//!     ]
//!   },
//!   "downlink": {
//!     "commands": [
//!       {
//!         "name": "capture",
//!         "display_name": "Capture",
//!         "description": "拍照命令，params.enable_ai 控制是否开启AI识别",
//!         "payload_template": "{\"cmd\": \"capture\", \"request_id\": \"${uuid}\", \"params\": ${params}}",
//!         "samples": [
//!           {"cmd": "capture", "params": {"enable_ai": true}}
//!         ]
//!       }
//!     ]
//!   }
//! }
//! ```
//!
//! ### Full Mode (Structured templates)
//! ```json
//! {
//!   "device_type": "dht22_sensor",
//!   "mode": "full",
//!   "uplink": {
//!     "metrics": [
//!       {
//!         "name": "temperature",
//!         "display_name": "温度",
//!         "data_type": "Float",
//!         "unit": "°C"
//!       }
//!     ]
//!   },
//!   "downlink": {
//!     "commands": [
//!       {
//!         "name": "set_interval",
//!         "parameters": [
//!           {"name": "interval", "data_type": "Integer", "default_value": 60}
//!         ]
//!       }
//!     ]
//!   }
//! }
//! ```

use serde::{Deserialize, Serialize};
use std::collections::HashMap;

use super::mdl::{MetricDataType, MetricValue};

/// Custom deserializer for `default_value` in `ParameterDefinition`
///
/// This function handles plain JSON values (true, false, 42, "hello", null)
/// and automatically infers the correct `MetricValue` variant.
///
/// This is needed because GitHub device type definitions use plain values like:
/// - "default_value": true  (not {"Boolean": true})
/// - "default_value": 42    (not {"Integer": 42})
fn deserialize_metric_value_option<'de, D>(deserializer: D) -> Result<Option<MetricValue>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    struct MetricValueVisitor;

    impl<'de> serde::de::Visitor<'de> for MetricValueVisitor {
        type Value = Option<MetricValue>;

        fn expecting(&self, formatter: &mut std::fmt::Formatter) -> std::fmt::Result {
            formatter.write_str("null, a boolean, number, string, or array")
        }

        fn visit_none<E>(self) -> Result<Self::Value, E>
        where
            E: serde::de::Error,
        {
            Ok(None)
        }

        fn visit_some<D>(self, deserializer: D) -> Result<Self::Value, D::Error>
        where
            D: serde::Deserializer<'de>,
        {
            deserializer.deserialize_any(MetricValueVisitor)
        }

        fn visit_bool<E>(self, v: bool) -> Result<Self::Value, E>
        where
            E: serde::de::Error,
        {
            Ok(Some(MetricValue::Boolean(v)))
        }

        fn visit_i64<E>(self, v: i64) -> Result<Self::Value, E>
        where
            E: serde::de::Error,
        {
            Ok(Some(MetricValue::Integer(v)))
        }

        fn visit_u64<E>(self, v: u64) -> Result<Self::Value, E>
        where
            E: serde::de::Error,
        {
            Ok(Some(MetricValue::Integer(v as i64)))
        }

        fn visit_f64<E>(self, v: f64) -> Result<Self::Value, E>
        where
            E: serde::de::Error,
        {
            Ok(Some(MetricValue::Float(v)))
        }

        fn visit_str<E>(self, v: &str) -> Result<Self::Value, E>
        where
            E: serde::de::Error,
        {
            Ok(Some(MetricValue::String(v.to_string())))
        }

        fn visit_string<E>(self, v: String) -> Result<Self::Value, E>
        where
            E: serde::de::Error,
        {
            Ok(Some(MetricValue::String(v)))
        }

        fn visit_seq<A>(self, mut seq: A) -> Result<Self::Value, A::Error>
        where
            A: serde::de::SeqAccess<'de>,
        {
            let mut vec = Vec::new();
            while let Some(elem) = seq.next_element()? {
                vec.push(elem);
            }
            Ok(Some(MetricValue::Array(vec)))
        }

        fn visit_unit<E>(self) -> Result<Self::Value, E>
        where
            E: serde::de::Error,
        {
            Ok(Some(MetricValue::Null))
        }

        /// Handle tagged enum format like {"Boolean": true}, {"Integer": 42}, etc.
        /// This is needed because the standard MetricValue serialization produces
        /// tagged enums, but we also accept plain values for user convenience.
        fn visit_map<A>(self, mut map: A) -> Result<Self::Value, A::Error>
        where
            A: serde::de::MapAccess<'de>,
        {
            // Get the first (and should be only) key-value pair
            if let Some((key, value)) = map.next_entry::<String, serde_json::Value>()? {
                match key.as_str() {
                    "Boolean" => match value {
                        serde_json::Value::Bool(b) => Ok(Some(MetricValue::Boolean(b))),
                        _ => Err(serde::de::Error::custom(format!(
                            "Expected boolean for Boolean variant, got {:?}",
                            value
                        ))),
                    },
                    "Integer" => match value {
                        serde_json::Value::Number(n) => {
                            if let Some(i) = n.as_i64() {
                                Ok(Some(MetricValue::Integer(i)))
                            } else {
                                Err(serde::de::Error::custom(format!(
                                    "Expected integer for Integer variant, got {:?}",
                                    n
                                )))
                            }
                        }
                        _ => Err(serde::de::Error::custom(format!(
                            "Expected number for Integer variant, got {:?}",
                            value
                        ))),
                    },
                    "Float" => match value {
                        serde_json::Value::Number(n) => {
                            if let Some(f) = n.as_f64() {
                                Ok(Some(MetricValue::Float(f)))
                            } else {
                                Err(serde::de::Error::custom(format!(
                                    "Expected float for Float variant, got {:?}",
                                    n
                                )))
                            }
                        }
                        _ => Err(serde::de::Error::custom(format!(
                            "Expected number for Float variant, got {:?}",
                            value
                        ))),
                    },
                    "String" => match value {
                        serde_json::Value::String(s) => Ok(Some(MetricValue::String(s))),
                        _ => Err(serde::de::Error::custom(format!(
                            "Expected string for String variant, got {:?}",
                            value
                        ))),
                    },
                    "Array" => {
                        match value {
                            serde_json::Value::Array(arr) => {
                                // Parse each element as MetricValue
                                let mut vec = Vec::new();
                                for elem in arr {
                                    let mv = serde_json::from_value(elem.clone())
                                        .map_err(serde::de::Error::custom)?;
                                    vec.push(mv);
                                }
                                Ok(Some(MetricValue::Array(vec)))
                            }
                            _ => Err(serde::de::Error::custom(format!(
                                "Expected array for Array variant, got {:?}",
                                value
                            ))),
                        }
                    }
                    "Binary" => match value {
                        serde_json::Value::String(s) => {
                            use base64::{Engine as _, engine::general_purpose::STANDARD};
                            STANDARD
                                .decode(&s)
                                .map(|bytes| Some(MetricValue::Binary(bytes)))
                                .map_err(|e| {
                                    serde::de::Error::custom(format!(
                                        "Invalid base64 for Binary variant: {}",
                                        e
                                    ))
                                })
                        }
                        _ => Err(serde::de::Error::custom(format!(
                            "Expected base64 string for Binary variant, got {:?}",
                            value
                        ))),
                    },
                    "Null" => Ok(Some(MetricValue::Null)),
                    _ => Err(serde::de::Error::custom(format!(
                        "Unknown MetricValue variant: {}",
                        key
                    ))),
                }
            } else {
                // Empty map, treat as null
                Ok(Some(MetricValue::Null))
            }
        }
    }

    deserializer.deserialize_option(MetricValueVisitor)
}

/// MDL Device Type Definition
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DeviceTypeDefinition {
    /// Unique identifier for this device type (e.g., "dht22_sensor")
    /// Only alphanumeric, underscore, and hyphen allowed
    pub device_type: String,

    /// Human-readable name
    pub name: String,

    /// Description of this device type
    #[serde(default)]
    pub description: String,

    /// Categories for grouping (e.g., ["sensor", "climate"])
    #[serde(default)]
    pub categories: Vec<String>,

    /// Device type mode
    /// - "simple": Raw data storage, LLM interprets
    /// - "full": Structured metrics and parameters
    #[serde(default = "default_device_mode")]
    pub mode: DeviceTypeMode,

    /// Uplink configuration (device -> system)
    #[serde(default)]
    pub uplink: UplinkConfig,

    /// Downlink configuration (system -> device)
    #[serde(default)]
    pub downlink: DownlinkConfig,
}

/// Default device mode is "full" for backward compatibility
fn default_device_mode() -> DeviceTypeMode {
    DeviceTypeMode::Full
}

/// Device type mode
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum DeviceTypeMode {
    /// Simple mode: Store raw JSON, LLM interprets
    Simple,
    /// Full mode: Structured metrics and parameters
    Full,
}

/// Uplink configuration - data flowing from device to system
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct UplinkConfig {
    /// Metrics that this device publishes (full mode)
    #[serde(default)]
    pub metrics: Vec<MetricDefinition>,

    /// Sample uplink data for LLM reference (simple mode)
    #[serde(default)]
    pub samples: Vec<serde_json::Value>,
}

/// Downlink configuration - commands flowing from system to device
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct DownlinkConfig {
    /// Commands that this device accepts
    #[serde(default)]
    pub commands: Vec<CommandDefinition>,
}

/// Metric definition in MDL
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MetricDefinition {
    /// Metric identifier (unique within device type)
    /// Can use dot notation for nested JSON fields (e.g., "values.temperature")
    pub name: String,

    /// Display name
    #[serde(default)]
    pub display_name: String,

    /// Data type
    #[serde(default)]
    pub data_type: MetricDataType,

    /// Unit of measurement
    #[serde(default)]
    pub unit: String,

    /// Minimum value (for numeric types)
    #[serde(default)]
    pub min: Option<f64>,

    /// Maximum value (for numeric types)
    #[serde(default)]
    pub max: Option<f64>,

    /// Whether this metric is required
    #[serde(default)]
    pub required: bool,
}

/// Command definition in MDL
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CommandDefinition {
    /// Command identifier
    pub name: String,

    /// Display name
    #[serde(default)]
    pub display_name: String,
    /// Description (optional — defaults to empty). A command without a
    /// description is valid; this matches the tolerance of every other field
    /// here and of MetricDefinition. Previously required, which 422'd valid
    /// template-registration payloads missing it.
    #[serde(default)]
    pub description: String,

    /// Payload template (supports ${param} variables)
    /// This is protocol-specific; use protocol mappings for multi-protocol support.
    #[serde(default)]
    pub payload_template: String,

    /// Command parameters (full mode)
    #[serde(default)]
    pub parameters: Vec<ParameterDefinition>,

    /// Fixed values - parameters that are always sent with the same value
    /// These values are not visible to the user and are automatically included
    /// Example: {"protocol_version": 2, "device_type": "sensor_v1"}
    #[serde(default)]
    pub fixed_values: HashMap<String, serde_json::Value>,

    /// Sample command payloads for LLM reference (simple mode)
    #[serde(default)]
    pub samples: Vec<serde_json::Value>,

    /// Parameter groups - organizes parameters into collapsible sections
    #[serde(default)]
    pub parameter_groups: Vec<ParameterGroup>,
}

/// Parameter definition for commands
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ParameterDefinition {
    /// Parameter name
    pub name: String,

    /// Display name
    #[serde(default)]
    pub display_name: String,

    /// Data type
    #[serde(default)]
    pub data_type: MetricDataType,

    /// Default value
    /// Supports plain JSON values (true, false, 42, "hello") that are auto-converted
    /// to the appropriate MetricValue variant
    #[serde(default, deserialize_with = "deserialize_metric_value_option")]
    pub default_value: Option<MetricValue>,

    /// Minimum value (for numeric types)
    #[serde(default)]
    pub min: Option<f64>,

    /// Maximum value (for numeric types)
    #[serde(default)]
    pub max: Option<f64>,

    /// Unit
    #[serde(default)]
    pub unit: String,

    /// Allowed values (for enum types)
    #[serde(default)]
    pub allowed_values: Vec<MetricValue>,

    /// Whether this parameter is required
    #[serde(default)]
    pub required: bool,

    /// Conditional visibility - show this parameter only when condition is met
    /// Example: "mode == 'advanced'" or "brightness > 50"
    #[serde(default)]
    pub visible_when: Option<String>,

    /// Parameter group for organizing related parameters
    #[serde(default)]
    pub group: Option<String>,

    /// Help text for this parameter
    #[serde(default)]
    pub help_text: String,

    /// Validation rules
    #[serde(default)]
    pub validation: Vec<ValidationRule>,
}

/// Validation rule for parameter values
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ValidationRule {
    /// Pattern validation for strings (regex)
    Pattern {
        regex: String,
        error_message: String,
    },
    /// Range validation for numbers
    Range {
        min: f64,
        max: f64,
        error_message: String,
    },
    /// Length validation for strings/arrays
    Length {
        min: usize,
        max: usize,
        error_message: String,
    },
    /// Custom validation (by name)
    Custom {
        validator: String,
        params: serde_json::Value,
    },
}

/// Parameter group for organizing parameters in the UI
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ParameterGroup {
    /// Group identifier
    pub id: String,

    /// Display name
    pub display_name: String,

    /// Group description
    #[serde(default)]
    pub description: String,

    /// Whether this group is collapsed by default
    #[serde(default)]
    pub collapsed: bool,

    /// Parameter names in this group
    pub parameters: Vec<String>,

    /// Order for this group (lower = higher in the list)
    #[serde(default)]
    pub order: i32,
}

/// Extract a value from JSON using dot notation path (e.g., "values.temperature")
#[cfg(test)]
fn extract_json_value(
    json: &serde_json::Value,
    path: &str,
) -> Result<serde_json::Value, super::mdl::DeviceError> {
    use super::mdl::DeviceError;
    let parts: Vec<&str> = path.split('.').collect();
    let mut current = json;

    for (i, part) in parts.iter().enumerate() {
        match current {
            serde_json::Value::Object(map) => {
                if let Some(value) = map.get(*part) {
                    current = value;
                } else {
                    return Err(DeviceError::InvalidParameter(format!(
                        "Path '{}' not found in JSON (part '{}' at index {})",
                        path, part, i
                    )));
                }
            }
            serde_json::Value::Array(arr) => {
                // Try to parse as array index
                if let Ok(index) = part.parse::<usize>() {
                    if index < arr.len() {
                        current = &arr[index];
                    } else {
                        return Err(DeviceError::InvalidParameter(format!(
                            "Array index {} out of bounds (length: {})",
                            index,
                            arr.len()
                        )));
                    }
                } else {
                    return Err(DeviceError::InvalidParameter(format!(
                        "Cannot use string key '{}' on array at path part '{}'",
                        part, i
                    )));
                }
            }
            _ => {
                return Err(DeviceError::InvalidParameter(format!(
                    "Cannot traverse into primitive value at path part '{}'",
                    part
                )));
            }
        }
    }

    Ok(current.clone())
}

/// Device instance - created from a device type definition
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DeviceInstance {
    /// Device type this instance belongs to
    pub device_type: String,

    /// Unique device ID
    pub device_id: String,

    /// Device name (optional override)
    pub name: Option<String>,

    /// Connection status
    pub status: ConnectionStatus,

    /// Last seen timestamp
    pub last_seen: chrono::DateTime<chrono::Utc>,

    /// Instance-specific configuration
    pub config: HashMap<String, String>,

    /// Current metric values
    pub current_values: HashMap<String, (MetricValue, chrono::DateTime<chrono::Utc>)>,

    /// Adapter/Plugin ID that manages this device (e.g., "hass-discovery", "external-mqtt-1")
    /// None means manually added via internal MQTT
    #[serde(skip_serializing_if = "Option::is_none")]
    pub adapter_id: Option<String>,
}

/// Connection status for device instances
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ConnectionStatus {
    Disconnected,
    Connecting,
    Online,
    Offline,
    Error,
}

impl ConnectionStatus {
    /// Convert to lowercase string for API responses
    pub fn as_str(&self) -> &'static str {
        match self {
            ConnectionStatus::Disconnected => "disconnected",
            ConnectionStatus::Connecting => "connecting",
            ConnectionStatus::Online => "online",
            ConnectionStatus::Offline => "offline",
            ConnectionStatus::Error => "error",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_device_type_deserialization() {
        let json = r#"
        {
            "device_type": "dht22_sensor",
            "name": "DHT22 温湿度传感器",
            "description": "基于 DHT22 的温湿度传感器",
            "categories": ["sensor", "climate"],
            "uplink": {
                "metrics": [
                    {
                        "name": "temperature",
                        "display_name": "温度",
                        "data_type": "float",
                        "unit": "°C"
                    },
                    {
                        "name": "humidity",
                        "display_name": "湿度",
                        "data_type": "float",
                        "unit": "%"
                    }
                ]
            },
            "downlink": {
                "commands": []
            }
        }
        "#;

        let def: DeviceTypeDefinition = serde_json::from_str(json).unwrap();
        assert_eq!(def.device_type, "dht22_sensor");
        assert_eq!(def.uplink.metrics.len(), 2);
        assert_eq!(def.uplink.metrics[0].name, "temperature");
        assert_eq!(def.uplink.metrics[1].name, "humidity");
    }

    #[test]
    fn test_command_with_parameters() {
        let json = r#"
        {
            "device_type": "smart_switch",
            "name": "智能开关",
            "downlink": {
                "commands": [
                    {
                        "name": "set_state",
                        "display_name": "设置状态",
                        "description": "设置开关状态",
                        "payload_template": "{\"state\": \"${{state}}\"}",
                        "parameters": [
                            {
                                "name": "state",
                                "display_name": "状态",
                                "data_type": "string",
                                "allowed_values": [{"String": "on"}, {"String": "off"}]
                            }
                        ]
                    }
                ]
            }
        }
        "#;

        let def: DeviceTypeDefinition = serde_json::from_str(json).unwrap();
        assert_eq!(def.device_type, "smart_switch");
        assert_eq!(def.downlink.commands.len(), 1);
        assert_eq!(def.downlink.commands[0].name, "set_state");
        assert_eq!(def.downlink.commands[0].parameters.len(), 1);
    }

    #[test]
    fn test_extract_json_value_nested_2_levels() {
        let json = serde_json::json!({
            "temp": {
                "value": 25.5
            }
        });

        let result = extract_json_value(&json, "temp.value").unwrap();
        assert_eq!(result, serde_json::json!(25.5));
    }

    #[test]
    fn test_extract_json_value_nested_5_levels() {
        let json = serde_json::json!({
            "data": {
                "sensor": {
                    "reading": {
                        "temperature": 22.3
                    }
                }
            }
        });

        let result = extract_json_value(&json, "data.sensor.reading.temperature").unwrap();
        assert_eq!(result, serde_json::json!(22.3));
    }

    #[test]
    fn test_extract_json_value_nested_10_levels() {
        let json = serde_json::json!({
            "l1": {
                "l2": {
                    "l3": {
                        "l4": {
                            "l5": {
                                "l6": {
                                    "l7": {
                                        "l8": {
                                            "l9": {
                                                "l10": 999
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        });

        let result = extract_json_value(&json, "l1.l2.l3.l4.l5.l6.l7.l8.l9.l10").unwrap();
        assert_eq!(result, serde_json::json!(999));
    }

    #[test]
    fn test_extract_json_value_with_array_index() {
        let json = serde_json::json!({
            "values": [
                {"temp": 20},
                {"temp": 25},
                {"temp": 30}
            ]
        });

        let result = extract_json_value(&json, "values.1.temp").unwrap();
        assert_eq!(result, serde_json::json!(25));
    }

    #[test]
    fn test_extract_json_value_mixed_array_and_object() {
        let json = serde_json::json!({
            "data": {
                "readings": [
                    {"value": 10},
                    {"value": 20}
                ]
            }
        });

        let result = extract_json_value(&json, "data.readings.0.value").unwrap();
        assert_eq!(result, serde_json::json!(10));
    }

    #[test]
    fn test_default_value_tagged_enum_format() {
        // Test that tagged enum format (from serialization) is accepted
        let json = r#"
        {
            "device_type": "test_device",
            "name": "Test Device",
            "downlink": {
                "commands": [
                    {
                        "name": "set_value",
                        "display_name": "Set Value",
                        "description": "Set device value",
                        "parameters": [
                            {
                                "name": "bool_param",
                                "display_name": "Boolean",
                                "data_type": "Boolean",
                                "default_value": {"Boolean": true}
                            },
                            {
                                "name": "int_param",
                                "display_name": "Integer",
                                "data_type": "Integer",
                                "default_value": {"Integer": 42}
                            },
                            {
                                "name": "float_param",
                                "display_name": "Float",
                                "data_type": "Float",
                                "default_value": {"Float": 2.71}
                            },
                            {
                                "name": "string_param",
                                "display_name": "String",
                                "data_type": "String",
                                "default_value": {"String": "hello"}
                            }
                        ]
                    }
                ]
            }
        }
        "#;

        let def: DeviceTypeDefinition = serde_json::from_str(json).unwrap();
        assert_eq!(def.device_type, "test_device");
        let cmd = &def.downlink.commands[0];
        assert_eq!(cmd.parameters.len(), 4);

        // Check that default values were parsed correctly
        assert!(matches!(
            &cmd.parameters[0].default_value,
            Some(MetricValue::Boolean(true))
        ));
        assert!(matches!(
            &cmd.parameters[1].default_value,
            Some(MetricValue::Integer(42))
        ));
        assert!(matches!(
            &cmd.parameters[2].default_value,
            Some(MetricValue::Float(v)) if (*v - 2.71).abs() < 0.001
        ));
        assert!(matches!(
            &cmd.parameters[3].default_value,
            Some(MetricValue::String(s)) if s == "hello"
        ));
    }

    #[test]
    fn test_default_value_plain_format() {
        // Test that plain value format (from user input) is accepted
        let json = r#"
        {
            "device_type": "test_device",
            "name": "Test Device",
            "downlink": {
                "commands": [
                    {
                        "name": "set_value",
                        "display_name": "Set Value",
                        "description": "Set device value",
                        "parameters": [
                            {
                                "name": "bool_param",
                                "display_name": "Boolean",
                                "data_type": "Boolean",
                                "default_value": true
                            },
                            {
                                "name": "int_param",
                                "display_name": "Integer",
                                "data_type": "Integer",
                                "default_value": 42
                            },
                            {
                                "name": "float_param",
                                "display_name": "Float",
                                "data_type": "Float",
                                "default_value": 2.71
                            },
                            {
                                "name": "string_param",
                                "display_name": "String",
                                "data_type": "String",
                                "default_value": "hello"
                            }
                        ]
                    }
                ]
            }
        }
        "#;

        let def: DeviceTypeDefinition = serde_json::from_str(json).unwrap();
        assert_eq!(def.device_type, "test_device");
        let cmd = &def.downlink.commands[0];
        assert_eq!(cmd.parameters.len(), 4);

        // Check that default values were parsed correctly
        assert!(matches!(
            &cmd.parameters[0].default_value,
            Some(MetricValue::Boolean(true))
        ));
        assert!(matches!(
            &cmd.parameters[1].default_value,
            Some(MetricValue::Integer(42))
        ));
        assert!(matches!(
            &cmd.parameters[2].default_value,
            Some(MetricValue::Float(v)) if (*v - 2.71).abs() < 0.001
        ));
        assert!(matches!(
            &cmd.parameters[3].default_value,
            Some(MetricValue::String(s)) if s == "hello"
        ));
    }
}

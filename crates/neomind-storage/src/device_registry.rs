//! Device registry storage using redb.
//!
//! Provides persistent storage for device type templates and device configurations.

use parking_lot::Mutex;
use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;

use redb::{Database, ReadableTable, TableDefinition};
use serde::{Deserialize, Serialize};
use sha2::Digest;

use crate::Error;

// Templates table: key = device_type, value = DeviceTypeTemplate (JSON)
const TEMPLATES_TABLE: TableDefinition<&str, &str> = TableDefinition::new("device_templates");

// Devices table: key = device_id, value = DeviceConfig (JSON)
const DEVICES_TABLE: TableDefinition<&str, &str> = TableDefinition::new("device_configs");

// Type index table: key = device_type, value = comma-separated device_ids
const TYPE_INDEX_TABLE: TableDefinition<&str, &str> = TableDefinition::new("device_type_index");

// Command history table: key = (device_id, command_id), value = CommandHistoryRecord (JSON)
const COMMAND_HISTORY_TABLE: TableDefinition<(&str, &str), &str> =
    TableDefinition::new("command_history");

/// Device type mode: simple (raw data + LLM) or full (structured definitions)
#[derive(utoipa::ToSchema, Debug, Clone, Serialize, Deserialize, Default, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum DeviceTypeMode {
    #[default]
    Simple,
    Full,
}

/// Device type template (simplified version matching neomind_devices::mdl_format::DeviceTypeTemplate)
#[derive(utoipa::ToSchema, Debug, Clone, Serialize, Deserialize, Default)]
pub struct DeviceTypeTemplate {
    pub device_type: String,
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub categories: Vec<String>,
    /// Definition mode
    #[serde(default)]
    pub mode: DeviceTypeMode,
    #[serde(default)]
    pub metrics: Vec<MetricDefinition>,
    /// Sample uplink data for Simple mode
    #[serde(default)]
    pub uplink_samples: Vec<serde_json::Value>,
    #[serde(default)]
    pub commands: Vec<CommandDefinition>,
    /// Suggested offline threshold (seconds) for devices of this type.
    /// `None` = use global default. Forward-compatible via `#[serde(default)]`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_offline_timeout_secs: Option<u64>,
    /// If `Some(false)`, skip storing the `_raw` metric (full payload snapshot)
    /// for devices of this type. `None` (default) = inherit the extractor's
    /// `store_raw` config (currently always true). Set `Some(false)` for
    /// large-payload devices (e.g. cameras) whose structured metrics already
    /// cover all fields. Forward-compatible via `#[serde(default)]`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub store_raw: Option<bool>,
    /// Built-in template version marker: `Some(version)` for templates
    /// seeded or synced from the built-in bundle, `None` for user-created or
    /// cloud-imported templates (which are never touched by built-in sync).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub builtin_version: Option<String>,
    /// Canonical SHA-256 content digest of the built-in template at the time it
    /// was seeded or last full-synced (excluding `builtin_version` and
    /// `builtin_content_hash`). Used on upgrades to distinguish unmodified
    /// built-in templates (safe for full sync) from user-modified ones
    /// (additive structural merge only, never clobbering user edits).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub builtin_content_hash: Option<String>,
    /// Optional CamThink CT-Prov discovery/provision metadata.
    /// Forward-compatible: absent on older templates; ignored by older NeoMind.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ct_prov: Option<CtProvMetadata>,
}

/// CamThink CT-Prov metadata carried on a device type template.
#[derive(utoipa::ToSchema, Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct CtProvMetadata {
    /// BLE advertising model_code (e.g. 0x01 = NE101).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_code: Option<u8>,
    /// Canonical model string reported by device.info (e.g. "NE101").
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_name: Option<String>,
    /// SoftAP / legacy SSID family prefixes (e.g. "NE101", "NE503").
    /// `CT-AP-<MAC6>` is always recognized separately by the client.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ap_ssid_families: Vec<String>,
    /// SoftAP HTTP gateway host (no scheme), e.g. "192.168.1.1".
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub softap_default_host: Option<String>,
    /// Discovery channels this type supports: `"ble"` and/or `"ap"`
    /// (`"softap"` is also accepted as a legacy alias for `"ap"`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub supported_discovery: Vec<String>,
}

/// Metric definition (matches neomind_devices::mdl_format::MetricDefinition)
#[derive(utoipa::ToSchema, Debug, Clone, Serialize, Deserialize)]
pub struct MetricDefinition {
    pub name: String,
    #[serde(default)]
    pub display_name: String,
    #[serde(default)]
    pub data_type: MetricDataType,
    #[serde(default)]
    pub unit: String,
    #[serde(default)]
    pub min: Option<f64>,
    #[serde(default)]
    pub max: Option<f64>,
    #[serde(default)]
    pub required: bool,
}

/// Metric data type.
/// Accepts both lowercase ("integer") and PascalCase ("Integer") forms,
/// plus `{"array": {"element_type": ...}}` for typed arrays.
#[derive(utoipa::ToSchema, Debug, Clone, Default)]
pub enum MetricDataType {
    Float,
    Integer,
    Boolean,
    #[default]
    String,
    Binary,
    Array {
        #[schema(value_type = Option<Object>)]
        element_type: Option<Box<MetricDataType>>,
    },
    Enum {
        options: Vec<String>,
    },
}

impl Serialize for MetricDataType {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: serde::Serializer,
    {
        use serde::ser::SerializeMap;
        match self {
            Self::Float => serializer.serialize_str("float"),
            Self::Integer => serializer.serialize_str("integer"),
            Self::Boolean => serializer.serialize_str("boolean"),
            Self::String => serializer.serialize_str("string"),
            Self::Binary => serializer.serialize_str("binary"),
            Self::Array { element_type: None } => serializer.serialize_str("array"),
            Self::Array {
                element_type: Some(inner),
            } => {
                #[derive(Serialize)]
                struct ArrayData<'a> {
                    element_type: &'a MetricDataType,
                }
                let mut map = serializer.serialize_map(Some(1))?;
                map.serialize_entry(
                    "array",
                    &ArrayData {
                        element_type: inner,
                    },
                )?;
                map.end()
            }
            Self::Enum { options } => {
                #[derive(Serialize)]
                struct EnumData<'a> {
                    options: &'a [String],
                }
                let mut map = serializer.serialize_map(Some(1))?;
                map.serialize_entry("enum", &EnumData { options })?;
                map.end()
            }
        }
    }
}

impl<'de> Deserialize<'de> for MetricDataType {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        struct MetricDataTypeVisitor;

        impl<'de> serde::de::Visitor<'de> for MetricDataTypeVisitor {
            type Value = MetricDataType;

            fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
                f.write_str("a string or object representing MetricDataType")
            }

            fn visit_str<E>(self, value: &str) -> Result<Self::Value, E>
            where
                E: serde::de::Error,
            {
                match value.to_ascii_lowercase().as_str() {
                    "float" => Ok(MetricDataType::Float),
                    "integer" => Ok(MetricDataType::Integer),
                    "boolean" => Ok(MetricDataType::Boolean),
                    "string" => Ok(MetricDataType::String),
                    "binary" => Ok(MetricDataType::Binary),
                    "array" => Ok(MetricDataType::Array { element_type: None }),
                    _ => Err(E::custom(format!("unknown metric data type '{}'", value))),
                }
            }

            fn visit_map<A>(self, mut map: A) -> Result<Self::Value, A::Error>
            where
                A: serde::de::MapAccess<'de>,
            {
                let key = map.next_key::<std::string::String>()?.ok_or_else(|| {
                    serde::de::Error::custom("expected non-empty object for MetricDataType")
                })?;
                match key.to_ascii_lowercase().as_str() {
                    "float" => {
                        let _ = map.next_value::<serde::de::IgnoredAny>()?;
                        Ok(MetricDataType::Float)
                    }
                    "integer" => {
                        let _ = map.next_value::<serde::de::IgnoredAny>()?;
                        Ok(MetricDataType::Integer)
                    }
                    "boolean" => {
                        let _ = map.next_value::<serde::de::IgnoredAny>()?;
                        Ok(MetricDataType::Boolean)
                    }
                    "string" => {
                        let _ = map.next_value::<serde::de::IgnoredAny>()?;
                        Ok(MetricDataType::String)
                    }
                    "binary" => {
                        let _ = map.next_value::<serde::de::IgnoredAny>()?;
                        Ok(MetricDataType::Binary)
                    }
                    "array" => {
                        #[derive(Deserialize)]
                        struct ArrayData {
                            #[serde(default)]
                            element_type: Option<Box<MetricDataType>>,
                        }
                        let data = map
                            .next_value::<Option<ArrayData>>()?
                            .unwrap_or(ArrayData { element_type: None });
                        Ok(MetricDataType::Array {
                            element_type: data.element_type,
                        })
                    }
                    "enum" => {
                        #[derive(Deserialize)]
                        struct EnumData {
                            options: Vec<std::string::String>,
                        }
                        let data = map.next_value::<EnumData>()?;
                        Ok(MetricDataType::Enum {
                            options: data.options,
                        })
                    }
                    _ => Err(serde::de::Error::custom(format!(
                        "unknown metric data type '{}'",
                        key
                    ))),
                }
            }
        }

        deserializer.deserialize_any(MetricDataTypeVisitor)
    }
}

/// Command definition (matches neomind_devices::mdl_format::CommandDefinition)
#[derive(utoipa::ToSchema, Debug, Clone, Serialize, Deserialize)]
pub struct CommandDefinition {
    pub name: String,
    #[serde(default)]
    pub display_name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub payload_template: String,
    #[serde(default)]
    pub parameters: Vec<ParameterDefinition>,
    /// Fixed values - parameters that are always sent with the same value
    #[serde(default)]
    pub fixed_values: std::collections::HashMap<String, serde_json::Value>,
    /// Sample command payloads (for Simple mode / LLM reference)
    #[serde(default)]
    pub samples: Vec<serde_json::Value>,
    /// Parameter groups for organizing related parameters
    #[serde(default)]
    pub parameter_groups: Vec<ParameterGroup>,
}

/// Parameter definition (matches neomind_devices::mdl_format::ParameterDefinition)
#[derive(utoipa::ToSchema, Debug, Clone, Serialize, Deserialize)]
pub struct ParameterDefinition {
    pub name: String,
    #[serde(default)]
    pub display_name: String,
    #[serde(default)]
    pub data_type: MetricDataType,
    /// Default value — accepts both tagged format `{"boolean": true}` and bare values `true`, `0`.
    #[serde(default, deserialize_with = "deserialize_default_value")]
    pub default_value: Option<ParamMetricValue>,
    #[serde(default)]
    pub min: Option<f64>,
    #[serde(default)]
    pub max: Option<f64>,
    #[serde(default)]
    pub unit: String,
    /// Allowed values (for enum types)
    #[serde(default)]
    pub allowed_values: Vec<ParamMetricValue>,
    /// Whether this parameter is required
    #[serde(default)]
    pub required: bool,
    /// Conditional visibility - show this parameter only when condition is met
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
#[derive(utoipa::ToSchema, Debug, Clone, Serialize, Deserialize)]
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
#[derive(utoipa::ToSchema, Debug, Clone, Serialize, Deserialize)]
pub struct ParameterGroup {
    pub id: String,
    pub display_name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub collapsed: bool,
    pub parameters: Vec<String>,
    #[serde(default)]
    pub order: i32,
}

/// Metric value for parameter defaults (renamed to avoid conflict with device_state::MetricValue)
#[derive(utoipa::ToSchema, Debug, Clone, Serialize, Deserialize)]
pub enum ParamMetricValue {
    #[serde(rename = "integer")]
    Integer(i64),
    #[serde(rename = "float")]
    Float(f64),
    #[serde(rename = "string")]
    String(String),
    #[serde(rename = "boolean")]
    Boolean(bool),
    #[serde(rename = "null")]
    Null,
}

/// Custom deserializer for `default_value` that accepts both:
/// - Externally-tagged: `{"boolean": true}` (standard serde format)
/// - Bare JSON values: `true`, `0`, `"hello"` (official DeviceTypes format)
fn deserialize_default_value<'de, D>(deserializer: D) -> Result<Option<ParamMetricValue>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let value: Option<serde_json::Value> = Option::deserialize(deserializer)?;
    match value {
        None => Ok(None),
        Some(json_val) => {
            // Try externally-tagged format first: {"boolean": true}
            if let Ok(v) = serde_json::from_value::<ParamMetricValue>(json_val.clone()) {
                return Ok(Some(v));
            }
            // Fallback: interpret as bare JSON value
            Ok(match json_val {
                serde_json::Value::Bool(b) => Some(ParamMetricValue::Boolean(b)),
                serde_json::Value::Number(n) => {
                    if let Some(i) = n.as_i64() {
                        Some(ParamMetricValue::Integer(i))
                    } else {
                        n.as_f64().map(ParamMetricValue::Float)
                    }
                }
                serde_json::Value::String(s) => Some(ParamMetricValue::String(s)),
                serde_json::Value::Null => Some(ParamMetricValue::Null),
                _ => None,
            })
        }
    }
}

/// Device configuration (simplified version matching neomind_devices::registry::DeviceConfig)
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct DeviceConfig {
    pub device_id: String,
    pub name: String,
    pub device_type: String,
    pub adapter_type: String,
    #[serde(default)]
    pub connection_config: ConnectionConfig,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub adapter_id: Option<String>,
    #[serde(default)]
    pub last_seen: i64,
    /// Per-device offline threshold (seconds). None = use global default.
    /// Forward-compatible: old stored devices without this field deserialize
    /// to None via `#[serde(default)]`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub offline_timeout_secs: Option<u64>,
}

/// Connection configuration.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct ConnectionConfig {
    #[serde(rename = "telemetryTopic")]
    pub telemetry_topic: Option<String>,
    #[serde(rename = "commandTopic")]
    pub command_topic: Option<String>,
    #[serde(rename = "jsonPath")]
    pub json_path: Option<String>,
    pub host: Option<String>,
    pub port: Option<u16>,
    #[serde(rename = "slaveId")]
    pub slave_id: Option<u8>,
    #[serde(rename = "registerMap")]
    pub register_map: Option<::std::collections::HashMap<String, u16>>,
    #[serde(rename = "entityId")]
    pub entity_id: Option<String>,
    #[serde(flatten)]
    pub extra: ::std::collections::HashMap<String, serde_json::Value>,
}

/// Command history record.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CommandHistoryRecord {
    pub command_id: String,
    pub device_id: String,
    pub command_name: String,
    pub parameters: ::std::collections::HashMap<String, serde_json::Value>,
    pub status: CommandStatus,
    pub result: Option<String>,
    pub error: Option<String>,
    pub created_at: i64,
    pub completed_at: Option<i64>,
}

/// Command status.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum CommandStatus {
    Pending,
    Sent,
    Completed,
    Failed,
    Timeout,
}

/// Device registry store using redb.
pub struct DeviceRegistryStore {
    db: Arc<Database>,
    path: String,
}

/// Global device registry store singleton (thread-safe).
static REGISTRY_STORE_SINGLETON: Mutex<Option<Arc<DeviceRegistryStore>>> = Mutex::new(None);

impl DeviceRegistryStore {
    /// Open or create a device registry store at the given path.
    /// Uses a singleton pattern to prevent multiple opens of the same database.
    pub fn open<P: AsRef<Path>>(path: P) -> Result<Arc<Self>, Error> {
        let path_str = path.as_ref().to_string_lossy().to_string();

        // Check if we already have a store for this path
        {
            let singleton = REGISTRY_STORE_SINGLETON.lock();
            if let Some(store) = singleton.as_ref()
                && store.path == path_str
            {
                return Ok(store.clone());
            }
        }

        // Create new store
        let path_ref = path.as_ref();
        if let Some(parent) = path_ref.parent() {
            std::fs::create_dir_all(parent)?;
        }

        let is_new = !path_ref.exists();
        let db = if is_new {
            Database::create(path_ref)?
        } else {
            Database::open(path_ref)?
        };
        // Rollback guard: refuse databases stamped by a newer build (see schema.rs).
        crate::schema::check_or_stamp(&db)
            .map_err(|e| Error::Storage(format!("schema version: {e}")))?;

        // Create tables if this is a new database OR verify/create for existing databases
        // This handles cases where a database file exists but tables weren't created properly
        let _tables_created = if is_new {
            let write_txn = db.begin_write()?;
            {
                // Create all tables
                let _templates = write_txn.open_table(TEMPLATES_TABLE)?;
                let _devices = write_txn.open_table(DEVICES_TABLE)?;
                let _type_index = write_txn.open_table(TYPE_INDEX_TABLE)?;
                let _commands = write_txn.open_table(COMMAND_HISTORY_TABLE)?;
            }
            write_txn.commit()?;
            true
        } else {
            // For existing databases, try to open tables to verify they exist
            // If tables don't exist, recreate the database
            match db.begin_read()?.open_table(TEMPLATES_TABLE) {
                Ok(_) => false, // Tables exist, no need to create
                Err(_) => {
                    // Tables don't exist - need to recreate
                    drop(db);
                    std::fs::remove_file(path_ref)?;
                    let new_db = Database::create(path_ref)?;
                    let write_txn = new_db.begin_write()?;
                    {
                        let _templates = write_txn.open_table(TEMPLATES_TABLE)?;
                        let _devices = write_txn.open_table(DEVICES_TABLE)?;
                        let _type_index = write_txn.open_table(TYPE_INDEX_TABLE)?;
                        let _commands = write_txn.open_table(COMMAND_HISTORY_TABLE)?;
                    }
                    write_txn.commit()?;
                    return Ok(Arc::new(DeviceRegistryStore {
                        db: Arc::new(new_db),
                        path: path_str,
                    }));
                }
            }
        };

        let store = Arc::new(DeviceRegistryStore {
            db: Arc::new(db),
            path: path_str,
        });

        *REGISTRY_STORE_SINGLETON.lock() = Some(store.clone());
        Ok(store)
    }

    /// Clear the process-global singleton cache and release the file lock.
    ///
    /// redb only allows one process to hold a database file open at a time.
    /// `open()` caches the store in a global singleton so that repeated opens
    /// within the same process (e.g. ServerState::new() followed by
    /// init_device_storage) don't fight over the lock. Test harnesses that
    /// need to pre-seed a database file and then hand it off to a child
    /// process must call this to drop the cached Arc and release the lock.
    pub fn close_singleton() {
        *REGISTRY_STORE_SINGLETON.lock() = None;
    }

    // ========== Template Management ==========

    /// Save a device type template.
    pub fn save_template(&self, template: &DeviceTypeTemplate) -> Result<(), Error> {
        let write_txn = self.db.begin_write()?;
        {
            let mut table = write_txn.open_table(TEMPLATES_TABLE)?;
            let json = serde_json::to_string(template)?;
            table.insert(template.device_type.as_str(), json.as_str())?;
        }
        write_txn.commit()?;
        Ok(())
    }

    /// Load a device type template.
    pub fn load_template(&self, device_type: &str) -> Result<Option<DeviceTypeTemplate>, Error> {
        let read_txn = self.db.begin_read()?;
        let table = read_txn.open_table(TEMPLATES_TABLE)?;

        match table.get(device_type)? {
            Some(value) => {
                let json = value.value();
                let template: DeviceTypeTemplate = serde_json::from_str(json)?;
                Ok(Some(template))
            }
            None => Ok(None),
        }
    }

    /// List all device type templates.
    pub fn list_templates(&self) -> Result<Vec<DeviceTypeTemplate>, Error> {
        let read_txn = self.db.begin_read()?;
        let table = read_txn.open_table(TEMPLATES_TABLE)?;

        let mut templates = Vec::new();
        for result in table.iter()? {
            let (_key, value) = result?;
            let json = value.value();
            if let Ok(template) = serde_json::from_str::<DeviceTypeTemplate>(json) {
                templates.push(template);
            }
        }

        Ok(templates)
    }

    /// Delete a device type template.
    pub fn delete_template(&self, device_type: &str) -> Result<bool, Error> {
        let write_txn = self.db.begin_write()?;
        let deleted = {
            let mut table = write_txn.open_table(TEMPLATES_TABLE)?;

            table.remove(device_type)?.is_some()
        };
        write_txn.commit()?;
        Ok(deleted)
    }

    /// Check if a template exists.
    pub fn template_exists(&self, device_type: &str) -> Result<bool, Error> {
        let read_txn = self.db.begin_read()?;
        let table = read_txn.open_table(TEMPLATES_TABLE)?;
        Ok(table.get(device_type)?.is_some())
    }

    // ========== Device Configuration Management ==========

    /// Save a device configuration.
    pub fn save_device(&self, config: &DeviceConfig) -> Result<(), Error> {
        let device_id = config.device_id.clone();
        let device_type = config.device_type.clone();

        let write_txn = self.db.begin_write()?;
        {
            // Save device config
            let mut devices_table = write_txn.open_table(DEVICES_TABLE)?;
            let json = serde_json::to_string(config)?;
            devices_table.insert(device_id.as_str(), json.as_str())?;

            // Update type index
            let mut index_table = write_txn.open_table(TYPE_INDEX_TABLE)?;
            let key = device_type.as_str();

            // Get existing device IDs for this type
            let mut device_ids: Vec<String> = match index_table.get(key)? {
                Some(value) => value
                    .value()
                    .split(',')
                    .filter(|s| !s.is_empty())
                    .map(String::from)
                    .collect(),
                None => Vec::new(),
            };

            // Add this device if not already present
            if !device_ids.contains(&device_id) {
                device_ids.push(device_id);
            }

            // Save updated index
            let index_value = device_ids.join(",");
            index_table.insert(key, index_value.as_str())?;
        }
        write_txn.commit()?;
        Ok(())
    }

    /// Load a device configuration.
    pub fn load_device(&self, device_id: &str) -> Result<Option<DeviceConfig>, Error> {
        let read_txn = self.db.begin_read()?;
        let table = read_txn.open_table(DEVICES_TABLE)?;

        match table.get(device_id)? {
            Some(value) => {
                let json = value.value();
                let config: DeviceConfig = serde_json::from_str(json)?;
                Ok(Some(config))
            }
            None => Ok(None),
        }
    }

    /// List all device configurations.
    pub fn list_devices(&self) -> Result<Vec<DeviceConfig>, Error> {
        let read_txn = self.db.begin_read()?;
        let table = read_txn.open_table(DEVICES_TABLE)?;

        let mut devices = Vec::new();
        for result in table.iter()? {
            let (_key, value) = result?;
            let json = value.value();
            if let Ok(config) = serde_json::from_str::<DeviceConfig>(json) {
                devices.push(config);
            }
        }

        Ok(devices)
    }

    /// List devices by type.
    pub fn list_devices_by_type(&self, device_type: &str) -> Result<Vec<DeviceConfig>, Error> {
        let read_txn = self.db.begin_read()?;

        // Get device IDs for this type from index
        let device_ids: Vec<String> = {
            let index_table = read_txn.open_table(TYPE_INDEX_TABLE)?;
            match index_table.get(device_type)? {
                Some(value) => value
                    .value()
                    .split(',')
                    .filter(|s| !s.is_empty())
                    .map(String::from)
                    .collect(),
                None => return Ok(Vec::new()),
            }
        };

        if device_ids.is_empty() {
            return Ok(Vec::new());
        }

        // Load device configs
        let devices_table = read_txn.open_table(DEVICES_TABLE)?;
        let mut devices = Vec::new();

        for device_id in device_ids {
            if let Some(value) = devices_table.get(device_id.as_str())? {
                let json = value.value();
                if let Ok(config) = serde_json::from_str::<DeviceConfig>(json) {
                    devices.push(config);
                }
            }
        }

        Ok(devices)
    }

    /// Delete a device configuration.
    pub fn delete_device(&self, device_id: &str) -> Result<Option<String>, Error> {
        let write_txn = self.db.begin_write()?;

        // First get the device to find its type
        let device_type = {
            match write_txn.open_table(DEVICES_TABLE)?.get(device_id)? {
                Some(value) => {
                    let json = value.value().as_bytes();
                    let config: DeviceConfig = serde_json::from_slice(json)?;
                    Some(config.device_type)
                }
                None => None,
            }
        };

        if device_type.is_none() {
            return Ok(None);
        }

        let device_type = device_type.unwrap();

        // Delete device
        {
            let mut devices_table = write_txn.open_table(DEVICES_TABLE)?;
            devices_table.remove(device_id)?;
        }

        // Update type index
        {
            let mut index_table = write_txn.open_table(TYPE_INDEX_TABLE)?;
            let key = device_type.as_str();

            // Read the value first, then drop the borrow
            let device_ids: Vec<String> = match index_table.get(key)? {
                Some(value) => value
                    .value()
                    .split(',')
                    .filter(|s| !s.is_empty() && *s != device_id)
                    .map(String::from)
                    .collect(),
                None => Vec::new(),
            };

            if device_ids.is_empty() {
                index_table.remove(key)?;
            } else {
                index_table.insert(key, device_ids.join(",").as_str())?;
            }
        }

        write_txn.commit()?;
        Ok(Some(device_type))
    }

    /// Update a device configuration.
    pub fn update_device(&self, device_id: &str, config: &DeviceConfig) -> Result<(), Error> {
        // Ensure device_id matches
        if config.device_id != device_id {
            return Err(Error::InvalidInput("device_id mismatch".to_string()));
        }

        // Check if device exists to handle type change
        let old_device_type = self.load_device(device_id)?.map(|d| d.device_type);

        let new_device_type = config.device_type.clone();

        let write_txn = self.db.begin_write()?;
        {
            // Update device config
            let mut devices_table = write_txn.open_table(DEVICES_TABLE)?;
            let json = serde_json::to_string(config)?;
            devices_table.insert(device_id, json.as_str())?;

            // Update type index if type changed
            if let Some(old_type) = old_device_type
                && old_type != new_device_type
            {
                let mut index_table = write_txn.open_table(TYPE_INDEX_TABLE)?;

                // Remove from old type
                let old_type_key = old_type.as_str();
                let old_device_ids: Vec<String> = match index_table.get(old_type_key)? {
                    Some(value) => value
                        .value()
                        .split(',')
                        .filter(|s| !s.is_empty() && *s != device_id)
                        .map(String::from)
                        .collect(),
                    None => Vec::new(),
                };

                if old_device_ids.is_empty() {
                    index_table.remove(old_type_key)?;
                } else {
                    index_table.insert(old_type_key, old_device_ids.join(",").as_str())?;
                }

                // Add to new type
                let key = new_device_type.as_str();
                let mut device_ids: Vec<String> = match index_table.get(key)? {
                    Some(value) => value
                        .value()
                        .split(',')
                        .filter(|s| !s.is_empty())
                        .map(String::from)
                        .collect(),
                    None => Vec::new(),
                };

                if !device_ids.contains(&device_id.to_string()) {
                    device_ids.push(device_id.to_string());
                }

                index_table.insert(key, device_ids.join(",").as_str())?;
            }
        }
        write_txn.commit()?;
        Ok(())
    }

    /// Update only the `last_seen` field for a device. Lightweight alternative to `update_device`.
    pub fn update_last_seen(&self, device_id: &str, last_seen: i64) -> Result<(), Error> {
        let mut config = self
            .load_device(device_id)?
            .ok_or_else(|| Error::NotFound(device_id.to_string()))?;
        config.last_seen = last_seen;
        let json = serde_json::to_string(&config)?;
        let write_txn = self.db.begin_write()?;
        {
            let mut table = write_txn.open_table(DEVICES_TABLE)?;
            table.insert(device_id, json.as_str())?;
        }
        write_txn.commit()?;
        Ok(())
    }

    /// Check if a device exists.
    pub fn device_exists(&self, device_id: &str) -> Result<bool, Error> {
        let read_txn = self.db.begin_read()?;
        let table = read_txn.open_table(DEVICES_TABLE)?;
        Ok(table.get(device_id)?.is_some())
    }

    /// Get device count.
    pub fn device_count(&self) -> Result<usize, Error> {
        let read_txn = self.db.begin_read()?;
        let table = read_txn.open_table(DEVICES_TABLE)?;
        Ok(table.iter()?.count())
    }

    /// Get template count.
    pub fn template_count(&self) -> Result<usize, Error> {
        let read_txn = self.db.begin_read()?;
        let table = read_txn.open_table(TEMPLATES_TABLE)?;
        Ok(table.iter()?.count())
    }

    // ========== Command History Management ==========

    /// Save a command history record.
    pub fn save_command(&self, record: &CommandHistoryRecord) -> Result<(), Error> {
        let write_txn = self.db.begin_write()?;
        {
            let mut table = write_txn.open_table(COMMAND_HISTORY_TABLE)?;
            let json = serde_json::to_string(record)?;
            table.insert(
                (record.device_id.as_str(), record.command_id.as_str()),
                json.as_str(),
            )?;
        }
        write_txn.commit()?;
        Ok(())
    }

    /// Load a command history record.
    pub fn load_command(
        &self,
        device_id: &str,
        command_id: &str,
    ) -> Result<Option<CommandHistoryRecord>, Error> {
        let read_txn = self.db.begin_read()?;
        let table = read_txn.open_table(COMMAND_HISTORY_TABLE)?;

        match table.get((device_id, command_id))? {
            Some(value) => {
                let json = value.value();
                let record: CommandHistoryRecord = serde_json::from_str(json)?;
                Ok(Some(record))
            }
            None => Ok(None),
        }
    }

    /// List command history for a device.
    pub fn list_commands(
        &self,
        device_id: &str,
        limit: Option<usize>,
    ) -> Result<Vec<CommandHistoryRecord>, Error> {
        let read_txn = self.db.begin_read()?;
        let table = read_txn.open_table(COMMAND_HISTORY_TABLE)?;

        let mut commands = Vec::new();
        let start_key = (device_id, "");
        let end_key = (device_id, "\x7F");

        for result in table
            .range(start_key..=end_key)?
            .take(limit.unwrap_or(usize::MAX))
        {
            let (_key, value) = result?;
            let json = value.value();
            if let Ok(record) = serde_json::from_str::<CommandHistoryRecord>(json) {
                commands.push(record);
            }
        }

        // Sort by created_at descending (newest first)
        commands.sort_by_key(|c| std::cmp::Reverse(c.created_at));

        Ok(commands)
    }

    /// List all command history records.
    pub fn list_all_commands(
        &self,
        limit: Option<usize>,
    ) -> Result<Vec<CommandHistoryRecord>, Error> {
        let read_txn = self.db.begin_read()?;
        let table = read_txn.open_table(COMMAND_HISTORY_TABLE)?;

        let mut commands = Vec::new();
        for result in table.iter()?.take(limit.unwrap_or(usize::MAX)) {
            let (_key, value) = result?;
            let json = value.value();
            if let Ok(record) = serde_json::from_str::<CommandHistoryRecord>(json) {
                commands.push(record);
            }
        }

        // Sort by created_at descending (newest first)
        commands.sort_by_key(|c| std::cmp::Reverse(c.created_at));

        Ok(commands)
    }

    // ========== Builtin Templates ==========

    /// Seed or upgrade built-in device type templates (NE101, NE301, etc.).
    ///
    /// - Absent built-ins are inserted with `builtin_version` and `builtin_content_hash`.
    /// - User-created or cloud-imported templates (`builtin_version: None`) are never touched.
    /// - Unmodified built-ins (hash matches recorded digest) are full-synced on bundle changes.
    /// - User-modified or legacy pre-hash built-ins only receive additive structural merges on
    ///   version upgrades (never clobbering user edits or resurrecting deletions on same-version
    ///   restarts).
    pub fn seed_builtin_templates(&self) -> Result<usize, Error> {
        const BUILTIN_TEMPLATES: &[(&str, &str)] = &[
            (
                "ne101_camera",
                include_str!("builtin_types/ne101_camera.json"),
            ),
            (
                "ne301_camera",
                include_str!("builtin_types/ne301_camera.json"),
            ),
            (
                "ne302_camera",
                include_str!("builtin_types/ne302_camera.json"),
            ),
            (
                "ne503_camera",
                include_str!("builtin_types/ne503_camera.json"),
            ),
            ("ek410_Eink", include_str!("builtin_types/ek410_Eink.json")),
        ];
        self.seed_builtin_templates_for_version(BUILTIN_TEMPLATES, env!("CARGO_PKG_VERSION"))
    }

    /// Version-parameterized built-in template seeder & incremental upgrader.
    pub fn seed_builtin_templates_for_version(
        &self,
        templates: &[(&str, &str)],
        target_version: &str,
    ) -> Result<usize, Error> {
        let mut changed = 0;
        for (device_type, json) in templates {
            let mut bundled: DeviceTypeTemplate = serde_json::from_str(json).map_err(|e| {
                Error::Serialization(format!("Invalid builtin template {}: {}", device_type, e))
            })?;
            let bundled_hash = compute_template_content_hash(&bundled);

            let Some(mut existing) = self.load_template(device_type)? else {
                bundled.builtin_version = Some(target_version.to_string());
                bundled.builtin_content_hash = Some(bundled_hash);
                self.save_template(&bundled)?;
                changed += 1;
                continue;
            };

            if existing.builtin_version.is_none() {
                continue;
            }

            let current_hash = compute_template_content_hash(&existing);
            let version_changed = existing.builtin_version.as_deref() != Some(target_version);

            if let Some(recorded_hash) = existing.builtin_content_hash.clone() {
                if current_hash == recorded_hash {
                    if current_hash != bundled_hash || version_changed {
                        bundled.builtin_version = Some(target_version.to_string());
                        bundled.builtin_content_hash = Some(bundled_hash);
                        self.save_template(&bundled)?;
                        tracing::info!(
                            category = "storage",
                            device_type = %device_type,
                            version = %target_version,
                            mode = "full_sync",
                            "Synchronized unmodified built-in device type template"
                        );
                        changed += 1;
                    }
                } else {
                    if !version_changed {
                        continue;
                    }
                    let merged = merge_builtin_structural_updates(&mut existing, &bundled);
                    existing.builtin_version = Some(target_version.to_string());
                    // Preserve original recorded_hash so future upgrades still recognize user edits.
                    existing.builtin_content_hash = Some(recorded_hash);
                    self.save_template(&existing)?;
                    tracing::info!(
                        category = "storage",
                        device_type = %device_type,
                        version = %target_version,
                        mode = "structural_merge",
                        merged,
                        "Merged structural additions into customized built-in device type template"
                    );
                    changed += 1;
                }
            } else if current_hash == bundled_hash {
                existing.builtin_version = Some(target_version.to_string());
                existing.builtin_content_hash = Some(bundled_hash);
                self.save_template(&existing)?;
                tracing::info!(
                    category = "storage",
                    device_type = %device_type,
                    version = %target_version,
                    mode = "hash_backfill",
                    "Backfilled built-in template content digest"
                );
                changed += 1;
            } else if version_changed {
                let merged = merge_builtin_structural_updates(&mut existing, &bundled);
                existing.builtin_version = Some(target_version.to_string());
                // If post-merge content matches the bundled template hash exactly,
                // this legacy record had no divergent user customizations — backfill its
                // digest so future releases can full-sync cleanly. Otherwise leave None.
                let post_merge_hash = compute_template_content_hash(&existing);
                let backfilled = post_merge_hash == bundled_hash;
                if backfilled {
                    existing.builtin_content_hash = Some(bundled_hash);
                }
                self.save_template(&existing)?;
                tracing::info!(
                    category = "storage",
                    device_type = %device_type,
                    version = %target_version,
                    mode = if backfilled { "legacy_hash_backfill" } else { "legacy_structural_merge" },
                    merged,
                    "Upgraded legacy built-in device type template"
                );
                changed += 1;
            }
        }
        Ok(changed)
    }

    // ========== Bulk Operations ==========

    /// Load all templates into memory.
    pub fn load_all_templates(
        &self,
    ) -> Result<::std::collections::HashMap<String, DeviceTypeTemplate>, Error> {
        let templates = self.list_templates()?;
        let mut map = ::std::collections::HashMap::new();
        for template in templates {
            map.insert(template.device_type.clone(), template);
        }
        Ok(map)
    }

    /// Load all devices into memory.
    pub fn load_all_devices(
        &self,
    ) -> Result<::std::collections::HashMap<String, DeviceConfig>, Error> {
        let devices = self.list_devices()?;
        let mut map = ::std::collections::HashMap::new();
        for device in devices {
            map.insert(device.device_id.clone(), device);
        }
        Ok(map)
    }

    /// Load type index into memory.
    pub fn load_type_index(
        &self,
    ) -> Result<::std::collections::HashMap<String, Vec<String>>, Error> {
        let read_txn = self.db.begin_read()?;
        let table = read_txn.open_table(TYPE_INDEX_TABLE)?;

        let mut index = ::std::collections::HashMap::new();
        for result in table.iter()? {
            let (key, value) = result?;
            let device_type = key.value().to_string();
            let device_ids: Vec<String> = value
                .value()
                .split(',')
                .filter(|s| !s.is_empty())
                .map(String::from)
                .collect();
            index.insert(device_type, device_ids);
        }

        Ok(index)
    }

    /// Save all data from memory (bulk backup).
    pub fn save_all(
        &self,
        templates: &::std::collections::HashMap<String, DeviceTypeTemplate>,
        devices: &::std::collections::HashMap<String, DeviceConfig>,
        type_index: &::std::collections::HashMap<String, Vec<String>>,
    ) -> Result<(), Error> {
        let write_txn = self.db.begin_write()?;
        {
            // Save templates
            let mut templates_table = write_txn.open_table(TEMPLATES_TABLE)?;
            for template in templates.values() {
                let json = serde_json::to_string(template)?;
                templates_table.insert(template.device_type.as_str(), json.as_str())?;
            }

            // Save devices
            let mut devices_table = write_txn.open_table(DEVICES_TABLE)?;
            for device in devices.values() {
                let json = serde_json::to_string(device)?;
                devices_table.insert(device.device_id.as_str(), json.as_str())?;
            }

            // Save type index
            let mut index_table = write_txn.open_table(TYPE_INDEX_TABLE)?;
            for (device_type, device_ids) in type_index {
                let index_value = device_ids.join(",");
                index_table.insert(device_type.as_str(), index_value.as_str())?;
            }
        }
        write_txn.commit()?;
        Ok(())
    }
}

/// Compute a deterministic SHA-256 content digest for a [`DeviceTypeTemplate`],
/// excluding version and hash provenance fields.
pub fn compute_template_content_hash(template: &DeviceTypeTemplate) -> String {
    let mut normalized = template.clone();
    normalized.builtin_version = None;
    normalized.builtin_content_hash = None;
    let value = serde_json::to_value(&normalized).unwrap_or(serde_json::Value::Null);
    let canonical = canonicalize_json_value(value);
    let bytes = serde_json::to_vec(&canonical).unwrap_or_default();
    let digest = sha2::Sha256::digest(&bytes);
    format!("sha256:{digest:x}")
}

fn canonicalize_json_value(value: serde_json::Value) -> serde_json::Value {
    match value {
        serde_json::Value::Object(map) => {
            let mut sorted = BTreeMap::new();
            for (k, v) in map {
                sorted.insert(k, canonicalize_json_value(v));
            }
            serde_json::Value::Object(sorted.into_iter().collect())
        }
        serde_json::Value::Array(arr) => {
            serde_json::Value::Array(arr.into_iter().map(canonicalize_json_value).collect())
        }
        other => other,
    }
}

fn normalize_payload_template_to_json(tpl: &str) -> Option<serde_json::Value> {
    let chars: Vec<char> = tpl.chars().collect();
    let mut out = String::with_capacity(tpl.len() + 16);
    let mut i = 0usize;
    let mut in_string = false;
    let mut escaped = false;

    while i < chars.len() {
        let ch = chars[i];
        if escaped {
            out.push(ch);
            escaped = false;
            i += 1;
            continue;
        }
        if in_string && ch == '\\' {
            out.push(ch);
            escaped = true;
            i += 1;
            continue;
        }
        if ch == '$' && chars.get(i + 1) == Some(&'{') {
            let mut j = i + 2;
            while j < chars.len() && chars[j] != '}' {
                let name_ch = chars[j];
                if !(name_ch.is_ascii_alphanumeric() || matches!(name_ch, '_' | '.' | '-')) {
                    break;
                }
                j += 1;
            }
            if j > i + 2 && chars.get(j) == Some(&'}') {
                let name: String = chars[i + 2..j].iter().collect();
                if in_string {
                    out.push_str("__NEOMIND_PH_");
                    out.push_str(&name);
                    out.push_str("__");
                } else {
                    out.push_str("\"__NEOMIND_PH_");
                    out.push_str(&name);
                    out.push_str("__\"");
                }
                i = j + 1;
                continue;
            }
        }
        if ch == '"' {
            in_string = !in_string;
        }
        out.push(ch);
        i += 1;
    }

    serde_json::from_str(&out).ok()
}

fn json_is_compatible_subset(existing: &serde_json::Value, bundled: &serde_json::Value) -> bool {
    match (existing, bundled) {
        (serde_json::Value::Object(ex), serde_json::Value::Object(bu)) => {
            ex.iter().all(|(k, ex_v)| {
                bu.get(k)
                    .is_some_and(|bu_v| json_is_compatible_subset(ex_v, bu_v))
            })
        }
        (serde_json::Value::Array(ex), serde_json::Value::Array(bu)) => {
            ex.len() == bu.len()
                && ex
                    .iter()
                    .zip(bu.iter())
                    .all(|(ex_v, bu_v)| json_is_compatible_subset(ex_v, bu_v))
        }
        _ => existing == bundled,
    }
}

fn is_payload_template_compatible_subset(existing_tpl: &str, bundled_tpl: &str) -> bool {
    let Some(ex) = normalize_payload_template_to_json(existing_tpl) else {
        return false;
    };
    let Some(bu) = normalize_payload_template_to_json(bundled_tpl) else {
        return false;
    };
    json_is_compatible_subset(&ex, &bu)
}

/// Additively merge structural additions from `bundled` into `existing` without
/// overwriting user-edited names, descriptions, metrics, commands, parameters, or
/// custom payload templates. Returns `true` if any structural field changed.
fn merge_builtin_structural_updates(
    existing: &mut DeviceTypeTemplate,
    bundled: &DeviceTypeTemplate,
) -> bool {
    let mut changed = false;

    if existing.default_offline_timeout_secs.is_none()
        && let Some(timeout) = bundled.default_offline_timeout_secs
    {
        existing.default_offline_timeout_secs = Some(timeout);
        changed = true;
    }

    if existing.store_raw.is_none()
        && let Some(store_raw) = bundled.store_raw
    {
        existing.store_raw = Some(store_raw);
        changed = true;
    }

    match (&mut existing.ct_prov, &bundled.ct_prov) {
        (None, Some(bu_ct)) => {
            existing.ct_prov = Some(bu_ct.clone());
            changed = true;
        }
        (Some(ex_ct), Some(bu_ct)) => {
            if ex_ct.model_code.is_none() && bu_ct.model_code.is_some() {
                ex_ct.model_code = bu_ct.model_code;
                changed = true;
            }
            if ex_ct.model_name.is_none() && bu_ct.model_name.is_some() {
                ex_ct.model_name = bu_ct.model_name.clone();
                changed = true;
            }
            if ex_ct.softap_default_host.is_none() && bu_ct.softap_default_host.is_some() {
                ex_ct.softap_default_host = bu_ct.softap_default_host.clone();
                changed = true;
            }
            for fam in &bu_ct.ap_ssid_families {
                if !ex_ct.ap_ssid_families.iter().any(|f| f == fam) {
                    ex_ct.ap_ssid_families.push(fam.clone());
                    changed = true;
                }
            }
            for disc in &bu_ct.supported_discovery {
                if !ex_ct.supported_discovery.iter().any(|d| d == disc) {
                    ex_ct.supported_discovery.push(disc.clone());
                    changed = true;
                }
            }
        }
        _ => {}
    }

    for bu_metric in &bundled.metrics {
        if let Some(ex_metric) = existing
            .metrics
            .iter_mut()
            .find(|m| m.name == bu_metric.name)
        {
            // Upgrade pre-1.5.2 legacy `Array` types that were stored coerced to `String`.
            if matches!(ex_metric.data_type, MetricDataType::String)
                && matches!(bu_metric.data_type, MetricDataType::Array { .. })
            {
                ex_metric.data_type = bu_metric.data_type.clone();
                changed = true;
            }
        } else {
            existing.metrics.push(bu_metric.clone());
            changed = true;
        }
    }

    for bu_cmd in &bundled.commands {
        if let Some(ex_cmd) = existing.commands.iter_mut().find(|c| c.name == bu_cmd.name) {
            for bu_grp in &bu_cmd.parameter_groups {
                if !ex_cmd.parameter_groups.iter().any(|g| g.id == bu_grp.id) {
                    ex_cmd.parameter_groups.push(bu_grp.clone());
                    changed = true;
                }
            }

            let mut added_param = false;
            for bu_param in &bu_cmd.parameters {
                if let Some(ex_param) = ex_cmd
                    .parameters
                    .iter_mut()
                    .find(|p| p.name == bu_param.name)
                {
                    if matches!(ex_param.data_type, MetricDataType::String)
                        && matches!(bu_param.data_type, MetricDataType::Array { .. })
                    {
                        ex_param.data_type = bu_param.data_type.clone();
                        changed = true;
                    }
                } else {
                    ex_cmd.parameters.push(bu_param.clone());
                    added_param = true;
                    changed = true;
                }
            }

            let mut added_fixed = false;
            for (k, v) in &bu_cmd.fixed_values {
                if !ex_cmd.fixed_values.contains_key(k) {
                    ex_cmd.fixed_values.insert(k.clone(), v.clone());
                    added_fixed = true;
                    changed = true;
                }
            }

            if (added_param || added_fixed)
                && ex_cmd.payload_template != bu_cmd.payload_template
                && is_payload_template_compatible_subset(
                    &ex_cmd.payload_template,
                    &bu_cmd.payload_template,
                )
            {
                ex_cmd.payload_template = bu_cmd.payload_template.clone();
                changed = true;
            }
        } else {
            existing.commands.push(bu_cmd.clone());
            changed = true;
        }
    }

    changed
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn create_temp_store() -> Arc<DeviceRegistryStore> {
        crate::prune_stale_temp_entries(
            "device_registry_test_",
            std::time::Duration::from_secs(3600),
        );
        let temp_dir =
            std::env::temp_dir().join(format!("device_registry_test_{}", uuid::Uuid::new_v4()));
        let _ = fs::remove_dir_all(&temp_dir);
        fs::create_dir_all(&temp_dir).unwrap();
        let db_path = temp_dir.join("devices.redb");
        DeviceRegistryStore::open(&db_path).unwrap()
    }

    #[test]
    fn test_template_crud() {
        let store = create_temp_store();

        let template = DeviceTypeTemplate {
            device_type: "dht22".to_string(),
            name: "DHT22 Sensor".to_string(),
            description: "Temperature and humidity sensor".to_string(),
            categories: vec!["sensor".to_string(), "climate".to_string()],
            mode: DeviceTypeMode::Full,
            metrics: vec![MetricDefinition {
                name: "temperature".to_string(),
                display_name: "Temperature".to_string(),
                data_type: MetricDataType::Float,
                unit: "°C".to_string(),
                min: Some(-40.0),
                max: Some(80.0),
                required: false,
            }],
            uplink_samples: vec![],
            commands: vec![],
            default_offline_timeout_secs: None,
            store_raw: None,
            builtin_version: None,
            builtin_content_hash: None,
            ct_prov: None,
        };

        store.save_template(&template).unwrap();

        let loaded = store.load_template("dht22").unwrap();
        assert!(loaded.is_some());
        let loaded = loaded.unwrap();
        assert_eq!(loaded.device_type, "dht22");
        assert_eq!(loaded.name, "DHT22 Sensor");
        assert_eq!(loaded.metrics.len(), 1);

        assert!(store.template_exists("dht22").unwrap());

        store.delete_template("dht22").unwrap();
        assert!(!store.template_exists("dht22").unwrap());
    }

    #[test]
    fn test_device_crud() {
        let store = create_temp_store();

        let config = DeviceConfig {
            device_id: "sensor1".to_string(),
            name: "Sensor 1".to_string(),
            device_type: "dht22".to_string(),
            adapter_type: "mqtt".to_string(),
            connection_config: ConnectionConfig {
                telemetry_topic: Some("sensors/sensor1".to_string()),
                ..Default::default()
            },
            adapter_id: Some("main-mqtt".to_string()),
            offline_timeout_secs: None,
            last_seen: 0,
        };

        store.save_device(&config).unwrap();

        let loaded = store.load_device("sensor1").unwrap();
        assert!(loaded.is_some());
        let loaded = loaded.unwrap();
        assert_eq!(loaded.device_id, "sensor1");
        assert_eq!(loaded.name, "Sensor 1");

        assert!(store.device_exists("sensor1").unwrap());

        let deleted = store.delete_device("sensor1").unwrap();
        assert_eq!(deleted, Some("dht22".to_string()));
        assert!(!store.device_exists("sensor1").unwrap());
    }

    #[test]
    fn test_list_devices_by_type() {
        let store = create_temp_store();

        store
            .save_device(&DeviceConfig {
                device_id: "sensor1".to_string(),
                name: "Sensor 1".to_string(),
                device_type: "dht22".to_string(),
                adapter_type: "mqtt".to_string(),
                connection_config: Default::default(),
                adapter_id: None,
                last_seen: 0,
                offline_timeout_secs: None,
            })
            .unwrap();

        store
            .save_device(&DeviceConfig {
                device_id: "sensor2".to_string(),
                name: "Sensor 2".to_string(),
                device_type: "dht22".to_string(),
                adapter_type: "mqtt".to_string(),
                connection_config: Default::default(),
                adapter_id: None,
                last_seen: 0,
                offline_timeout_secs: None,
            })
            .unwrap();

        store
            .save_device(&DeviceConfig {
                device_id: "light1".to_string(),
                name: "Light 1".to_string(),
                device_type: "switch".to_string(),
                adapter_type: "mqtt".to_string(),
                connection_config: Default::default(),
                adapter_id: None,
                last_seen: 0,
                offline_timeout_secs: None,
            })
            .unwrap();

        let dht22_devices = store.list_devices_by_type("dht22").unwrap();
        assert_eq!(dht22_devices.len(), 2);

        let switch_devices = store.list_devices_by_type("switch").unwrap();
        assert_eq!(switch_devices.len(), 1);
    }

    #[test]
    fn test_command_history() {
        let store = create_temp_store();

        let record = CommandHistoryRecord {
            command_id: "cmd1".to_string(),
            device_id: "sensor1".to_string(),
            command_name: "read".to_string(),
            parameters: std::collections::HashMap::new(),
            status: CommandStatus::Completed,
            result: Some("{\"temperature\": 23.5}".to_string()),
            error: None,
            created_at: 1234567890,
            completed_at: Some(1234567895),
        };

        store.save_command(&record).unwrap();

        let loaded = store.load_command("sensor1", "cmd1").unwrap();
        assert!(loaded.is_some());
        assert_eq!(loaded.unwrap().status, CommandStatus::Completed);

        let commands = store.list_commands("sensor1", None).unwrap();
        assert_eq!(commands.len(), 1);
    }

    #[test]
    fn test_bulk_operations() {
        let store = create_temp_store();

        let mut templates = std::collections::HashMap::new();
        templates.insert(
            "dht22".to_string(),
            DeviceTypeTemplate {
                device_type: "dht22".to_string(),
                name: "DHT22".to_string(),
                ..Default::default()
            },
        );

        let mut devices = std::collections::HashMap::new();
        devices.insert(
            "sensor1".to_string(),
            DeviceConfig {
                device_id: "sensor1".to_string(),
                name: "Sensor 1".to_string(),
                device_type: "dht22".to_string(),
                adapter_type: "mqtt".to_string(),
                ..Default::default()
            },
        );

        let mut type_index = std::collections::HashMap::new();
        type_index.insert("dht22".to_string(), vec!["sensor1".to_string()]);

        store.save_all(&templates, &devices, &type_index).unwrap();

        assert_eq!(store.template_count().unwrap(), 1);
        assert_eq!(store.device_count().unwrap(), 1);

        let loaded_templates = store.load_all_templates().unwrap();
        assert_eq!(loaded_templates.len(), 1);
        assert!(loaded_templates.contains_key("dht22"));
    }

    #[test]
    fn test_seed_builtin_templates() {
        let store = create_temp_store();

        // First seed should insert NE101, NE301, NE302, NE503, EK410
        let seeded = store.seed_builtin_templates().unwrap();
        assert_eq!(seeded, 5);

        // Templates should exist
        assert!(store.template_exists("ne101_camera").unwrap());
        assert!(store.template_exists("ne301_camera").unwrap());
        assert!(store.template_exists("ne503_camera").unwrap());
        assert!(store.template_exists("ne302_camera").unwrap());
        assert!(store.template_exists("ek410_Eink").unwrap());

        // Verify NE101 content
        let ne101 = store.load_template("ne101_camera").unwrap().unwrap();
        assert_eq!(ne101.device_type, "ne101_camera");
        assert!(ne101.name.contains("NE101") || ne101.name.contains("Sensing"));
        assert!(!ne101.metrics.is_empty());
        let ne101_ct = ne101.ct_prov.as_ref().expect("ne101 ct_prov metadata");
        assert_eq!(ne101_ct.model_code, Some(1));
        assert_eq!(ne101_ct.softap_default_host.as_deref(), Some("192.168.1.1"));

        // Verify NE301 content
        let ne301 = store.load_template("ne301_camera").unwrap().unwrap();
        assert_eq!(ne301.device_type, "ne301_camera");
        assert!(ne301.name.contains("NE301") || ne301.name.contains("Edge AI"));
        assert!(!ne301.metrics.is_empty());
        assert!(!ne301.commands.is_empty()); // NE301 has capture/sleep commands
        assert_eq!(
            ne301
                .ct_prov
                .as_ref()
                .and_then(|c| c.softap_default_host.as_deref()),
            Some("192.168.10.10")
        );

        let ne503 = store.load_template("ne503_camera").unwrap().unwrap();
        assert_eq!(ne503.device_type, "ne503_camera");
        assert_eq!(
            ne503
                .ct_prov
                .as_ref()
                .and_then(|c| c.softap_default_host.as_deref()),
            Some("10.0.0.1")
        );

        // Verify NE302 content (NE301-compatible protocol + trigger_type)
        let ne302 = store.load_template("ne302_camera").unwrap().unwrap();
        assert_eq!(ne302.device_type, "ne302_camera");
        assert!(ne302.name.contains("NE302") || ne302.name.contains("Edge AI"));
        assert!(!ne302.metrics.is_empty());
        assert!(!ne302.commands.is_empty()); // NE302 shares NE301 capture/sleep commands
        assert!(
            ne302
                .metrics
                .iter()
                .any(|m| m.name == "metadata.trigger_type")
        ); // NE302-only field
        assert_eq!(ne302.store_raw, Some(false)); // NE301 parity: skip _raw
        assert!(
            ne302.builtin_version.is_some(),
            "seeded builtins carry their origin marker"
        );
        assert_eq!(
            ne302
                .ct_prov
                .as_ref()
                .and_then(|c| c.softap_default_host.as_deref()),
            Some("192.168.10.10")
        );

        let ek410 = store.load_template("ek410_Eink").unwrap().unwrap();
        assert_eq!(ek410.device_type, "ek410_Eink");
        let ek_ct = ek410.ct_prov.as_ref().expect("ek410 ct_prov");
        assert_eq!(ek_ct.model_code, Some(4));
        assert_eq!(ek_ct.model_name.as_deref(), Some("EK410"));
        assert_eq!(ek_ct.softap_default_host.as_deref(), Some("192.168.4.1"));
        assert!(ek_ct.supported_discovery.iter().any(|d| d == "ble"));
        assert!(ek410.metrics.iter().any(|m| m.name == "lanHttpEnabled"));
        assert!(ek410.commands.iter().any(|c| c.name == "set_security"));

        // Second seed is a no-op (insert-only: existing templates are never touched)
        let seeded_again = store.seed_builtin_templates().unwrap();
        assert_eq!(seeded_again, 0);
    }

    #[test]
    fn test_seed_never_overwrites_existing_template() {
        // Software upgrades must not overwrite a user's local device types.
        // Pre-seed NE101 with custom content; the seeder must leave it
        // untouched and only insert the still-absent NE301. Users update a
        // type explicitly via cloud import — never via the builtin seeder.
        let store = create_temp_store();

        // Pre-seed NE101 with custom user content (store_raw unset on purpose)
        let custom = DeviceTypeTemplate {
            device_type: "ne101_camera".to_string(),
            name: "My Custom NE101".to_string(),
            description: "user-modified".to_string(),
            categories: vec![],
            mode: DeviceTypeMode::Full,
            metrics: vec![],
            uplink_samples: vec![],
            commands: vec![],
            default_offline_timeout_secs: None,
            store_raw: None,
            builtin_version: None,
            builtin_content_hash: None,
            ct_prov: None,
        };
        store.save_template(&custom).unwrap();

        // Seed must NOT overwrite the existing NE101; insert remaining builtins
        let seeded = store.seed_builtin_templates().unwrap();
        assert_eq!(
            seeded, 4,
            "NE301/NE302/NE503/EK410 inserted; existing NE101 untouched"
        );

        // Existing NE101 is preserved verbatim (not reset to the bundled one)
        let loaded = store.load_template("ne101_camera").unwrap().unwrap();
        assert_eq!(loaded.name, "My Custom NE101");
        assert_eq!(loaded.store_raw, None);
    }

    #[test]
    fn test_seed_builtin_preserves_user_templates() {
        let store = create_temp_store();

        // Pre-insert a user-created template with the same device_type as a builtin
        let user_template = DeviceTypeTemplate {
            device_type: "ne101_camera".to_string(),
            name: "My Custom Camera".to_string(),
            description: "User-modified".to_string(),
            categories: vec![],
            mode: DeviceTypeMode::Full,
            metrics: vec![],
            uplink_samples: vec![],
            commands: vec![],
            default_offline_timeout_secs: None,
            builtin_version: None, // No version = user-created
            builtin_content_hash: None,
            ct_prov: None,
            store_raw: None,
        };
        store.save_template(&user_template).unwrap();

        // Seed should NOT overwrite the user template
        let seeded = store.seed_builtin_templates().unwrap();
        assert_eq!(seeded, 4); // NE301/NE302/NE503/EK410 inserted; NE101 skipped

        // Verify user template is preserved
        let loaded = store.load_template("ne101_camera").unwrap().unwrap();
        assert_eq!(loaded.name, "My Custom Camera");
        assert!(loaded.builtin_version.is_none());
    }

    #[test]
    fn test_seed_syncs_unmodified_builtin_on_upgrade() {
        let store = create_temp_store();
        let v1_json = r#"{
            "device_type": "demo_cam",
            "name": "Demo Cam v1",
            "description": "v1 desc",
            "mode": "simple",
            "metrics": [{"name": "rssi", "display_name": "RSSI", "data_type": "Integer"}],
            "commands": []
        }"#;
        let v2_json = r#"{
            "device_type": "demo_cam",
            "name": "Demo Cam v2",
            "description": "v2 desc",
            "mode": "full",
            "metrics": [
                {"name": "rssi", "display_name": "Signal RSSI", "data_type": "Integer"},
                {"name": "battery", "display_name": "Battery", "data_type": "Integer"}
            ],
            "commands": [{"name": "reboot", "display_name": "Reboot", "payload_template": "{\"cmd\":\"reboot\"}"}],
            "store_raw": false
        }"#;

        assert_eq!(
            store
                .seed_builtin_templates_for_version(&[("demo_cam", v1_json)], "1.5.1")
                .unwrap(),
            1
        );
        let seeded = store.load_template("demo_cam").unwrap().unwrap();
        assert_eq!(seeded.builtin_version.as_deref(), Some("1.5.1"));
        assert!(seeded.builtin_content_hash.is_some());

        // Upgrading unmodified builtin performs full sync to v2
        assert_eq!(
            store
                .seed_builtin_templates_for_version(&[("demo_cam", v2_json)], "1.5.2")
                .unwrap(),
            1
        );
        let upgraded = store.load_template("demo_cam").unwrap().unwrap();
        assert_eq!(upgraded.name, "Demo Cam v2");
        assert_eq!(upgraded.description, "v2 desc");
        assert_eq!(upgraded.mode, DeviceTypeMode::Full);
        assert_eq!(upgraded.store_raw, Some(false));
        assert_eq!(upgraded.metrics.len(), 2);
        assert_eq!(upgraded.metrics[0].display_name, "Signal RSSI");
        assert_eq!(upgraded.commands.len(), 1);
        assert_eq!(upgraded.builtin_version.as_deref(), Some("1.5.2"));

        // Second boot at same version is a no-op
        assert_eq!(
            store
                .seed_builtin_templates_for_version(&[("demo_cam", v2_json)], "1.5.2")
                .unwrap(),
            0
        );
    }

    #[test]
    fn test_seed_merges_structural_additions_without_clobbering_user_edits() {
        let store = create_temp_store();
        let v1_json = r#"{
            "device_type": "demo_panel",
            "name": "Demo Panel",
            "description": "Original desc",
            "mode": "simple",
            "metrics": [
                {"name": "rssi", "display_name": "RSSI", "data_type": "Integer"}
            ],
            "commands": [
                {
                    "name": "set_power",
                    "display_name": "Set Power",
                    "payload_template": "{\"cmd\":\"set_power\",\"params\":{\"mode\":${mode}}}",
                    "parameters": [
                        {"name": "mode", "display_name": "Mode", "data_type": "String", "required": true}
                    ]
                }
            ],
            "ct_prov": {
                "model_code": null,
                "model_name": "DEMO",
                "ap_ssid_families": ["DEMO"],
                "softap_default_host": "192.168.4.1",
                "supported_discovery": ["ap"]
            }
        }"#;
        let v2_json = r#"{
            "device_type": "demo_panel",
            "name": "Bundled Renamed Panel",
            "description": "Bundled new desc",
            "mode": "simple",
            "metrics": [
                {"name": "rssi", "display_name": "Bundled RSSI", "data_type": "Integer"},
                {"name": "ip", "display_name": "LAN IP", "data_type": "String"}
            ],
            "commands": [
                {
                    "name": "set_power",
                    "display_name": "Bundled Power",
                    "payload_template": "{\"cmd\":\"set_power\",\"params\":{\"mode\":${mode},\"quality\":${quality}}}",
                    "parameters": [
                        {"name": "mode", "display_name": "Bundled Mode", "data_type": "String", "required": false},
                        {"name": "quality", "display_name": "Quality", "data_type": "String", "required": false}
                    ]
                },
                {
                    "name": "set_security",
                    "display_name": "Set Security",
                    "payload_template": "{\"cmd\":\"set_security\"}"
                }
            ],
            "default_offline_timeout_secs": 180,
            "ct_prov": {
                "model_code": 4,
                "model_name": "DEMO_NEW",
                "ap_ssid_families": ["DEMO", "DEMO_V2"],
                "softap_default_host": "10.0.0.1",
                "supported_discovery": ["ble", "ap"]
            }
        }"#;
        let v3_json = r#"{
            "device_type": "demo_panel",
            "name": "Bundled v3 Name",
            "description": "Bundled v3 desc",
            "mode": "simple",
            "metrics": [
                {"name": "rssi", "display_name": "Bundled v3 RSSI", "data_type": "Integer"},
                {"name": "ip", "display_name": "LAN IP", "data_type": "String"},
                {"name": "fw", "display_name": "Firmware", "data_type": "String"}
            ],
            "commands": []
        }"#;

        store
            .seed_builtin_templates_for_version(&[("demo_panel", v1_json)], "1.5.1")
            .unwrap();
        let mut customized = store.load_template("demo_panel").unwrap().unwrap();
        let recorded_hash = customized.builtin_content_hash.clone().unwrap();
        customized.name = "User Custom Panel".to_string();
        customized.description = "User custom notes".to_string();
        customized.metrics[0].display_name = "User Signal".to_string();
        store.save_template(&customized).unwrap();

        // v1 -> v2 structural merge
        assert_eq!(
            store
                .seed_builtin_templates_for_version(&[("demo_panel", v2_json)], "1.5.2")
                .unwrap(),
            1
        );
        let merged = store.load_template("demo_panel").unwrap().unwrap();
        // User edits preserved
        assert_eq!(merged.name, "User Custom Panel");
        assert_eq!(merged.description, "User custom notes");
        assert_eq!(merged.metrics[0].display_name, "User Signal");
        assert_eq!(merged.builtin_version.as_deref(), Some("1.5.2"));
        assert_eq!(
            merged.builtin_content_hash.as_deref(),
            Some(recorded_hash.as_str())
        );
        // Structural additions merged
        assert!(merged.metrics.iter().any(|m| m.name == "ip"));
        assert!(merged.commands.iter().any(|c| c.name == "set_security"));
        let set_power = merged
            .commands
            .iter()
            .find(|c| c.name == "set_power")
            .unwrap();
        assert_eq!(set_power.display_name, "Set Power");
        assert!(set_power.parameters[0].required);
        assert!(set_power.parameters.iter().any(|p| p.name == "quality"));
        assert!(set_power.payload_template.contains("${quality}"));
        assert_eq!(merged.default_offline_timeout_secs, Some(180));
        let ct = merged.ct_prov.as_ref().unwrap();
        assert_eq!(ct.model_code, Some(4));
        assert_eq!(ct.model_name.as_deref(), Some("DEMO"));
        assert_eq!(ct.softap_default_host.as_deref(), Some("192.168.4.1"));
        assert!(ct.ap_ssid_families.contains(&"DEMO_V2".to_string()));
        assert!(ct.supported_discovery.contains(&"ble".to_string()));

        // Subsequent v2 -> v3 upgrade still recognizes original hash & preserves user edits
        assert_eq!(
            store
                .seed_builtin_templates_for_version(&[("demo_panel", v3_json)], "1.5.3")
                .unwrap(),
            1
        );
        let merged_v3 = store.load_template("demo_panel").unwrap().unwrap();
        assert_eq!(merged_v3.name, "User Custom Panel");
        assert!(merged_v3.metrics.iter().any(|m| m.name == "fw"));
    }

    #[test]
    fn test_seed_respects_user_deletions_on_same_version_restart() {
        let store = create_temp_store();
        let v1_json = r#"{
            "device_type": "demo_del",
            "name": "Demo Del",
            "metrics": [],
            "commands": [
                {"name": "capture", "display_name": "Capture", "payload_template": "{\"cmd\":\"capture\"}"}
            ]
        }"#;
        store
            .seed_builtin_templates_for_version(&[("demo_del", v1_json)], "1.5.2")
            .unwrap();

        let mut edited = store.load_template("demo_del").unwrap().unwrap();
        edited.commands.clear();
        store.save_template(&edited).unwrap();

        // Same-version restart must NOT resurrect deleted command
        assert_eq!(
            store
                .seed_builtin_templates_for_version(&[("demo_del", v1_json)], "1.5.2")
                .unwrap(),
            0
        );
        let reloaded = store.load_template("demo_del").unwrap().unwrap();
        assert!(reloaded.commands.is_empty());
    }

    #[test]
    fn test_seed_preserves_custom_payload_template_on_structural_merge() {
        let store = create_temp_store();
        let v1_json = r#"{
            "device_type": "demo_tpl",
            "name": "Demo Tpl",
            "commands": [{
                "name": "send",
                "payload_template": "{\"cmd\":\"send\",\"mode\":${mode}}",
                "parameters": [{"name": "mode", "data_type": "String"}]
            }]
        }"#;
        let v2_json = r#"{
            "device_type": "demo_tpl",
            "name": "Demo Tpl",
            "commands": [{
                "name": "send",
                "payload_template": "{\"cmd\":\"send\",\"mode\":${mode},\"extra\":${extra}}",
                "parameters": [
                    {"name": "mode", "data_type": "String"},
                    {"name": "extra", "data_type": "String"}
                ]
            }]
        }"#;

        // Case 1: custom extra field in JSON payload_template
        store
            .seed_builtin_templates_for_version(&[("demo_tpl", v1_json)], "1.5.1")
            .unwrap();
        let mut custom_json = store.load_template("demo_tpl").unwrap().unwrap();
        let custom_payload = r#"{"cmd":"send","mode":${mode},"custom_tag":"keep"}"#;
        custom_json.commands[0].payload_template = custom_payload.to_string();
        store.save_template(&custom_json).unwrap();

        store
            .seed_builtin_templates_for_version(&[("demo_tpl", v2_json)], "1.5.2")
            .unwrap();
        let after_json = store.load_template("demo_tpl").unwrap().unwrap();
        assert_eq!(after_json.commands[0].payload_template, custom_payload);
        assert!(
            after_json.commands[0]
                .parameters
                .iter()
                .any(|p| p.name == "extra")
        );

        // Case 2: non-JSON payload_template
        let store2 = create_temp_store();
        store2
            .seed_builtin_templates_for_version(&[("demo_tpl", v1_json)], "1.5.1")
            .unwrap();
        let mut non_json = store2.load_template("demo_tpl").unwrap().unwrap();
        non_json.commands[0].payload_template = "RAW:${mode}".to_string();
        store2.save_template(&non_json).unwrap();

        store2
            .seed_builtin_templates_for_version(&[("demo_tpl", v2_json)], "1.5.2")
            .unwrap();
        let after_non_json = store2.load_template("demo_tpl").unwrap().unwrap();
        assert_eq!(after_non_json.commands[0].payload_template, "RAW:${mode}");
    }

    #[test]
    fn test_seed_legacy_pre_hash_builtin_upgrade_identical_and_diverged() {
        let ek410_v152 = include_str!("builtin_types/ek410_Eink.json");

        // Subcase A: legacy <= 1.5.1 template identical to current bundle backfills hash cleanly
        let store_same = create_temp_store();
        let mut legacy_same: DeviceTypeTemplate = serde_json::from_str(ek410_v152).unwrap();
        legacy_same.builtin_version = Some("1.5.1".to_string());
        legacy_same.builtin_content_hash = None;
        store_same.save_template(&legacy_same).unwrap();

        assert_eq!(
            store_same
                .seed_builtin_templates_for_version(&[("ek410_Eink", ek410_v152)], "1.5.2")
                .unwrap(),
            1
        );
        let backfilled = store_same.load_template("ek410_Eink").unwrap().unwrap();
        assert_eq!(backfilled.builtin_version.as_deref(), Some("1.5.2"));
        assert!(backfilled.builtin_content_hash.is_some());
        assert_eq!(
            store_same
                .seed_builtin_templates_for_version(&[("ek410_Eink", ek410_v152)], "1.5.2")
                .unwrap(),
            0
        );

        // Subcase B: genuine v1.5.1 EK410 template where `render_canvas.items` was persisted as `"string"`,
        // plus user's edited description and missing new v1.5.2 fields -> upgrades `items` to Array and
        // merges new fields while keeping user's description & keeping builtin_content_hash = None.
        let store_div = create_temp_store();
        let mut legacy_div_val: serde_json::Value = serde_json::from_str(ek410_v152).unwrap();
        legacy_div_val["builtin_version"] = serde_json::json!("1.5.1");
        legacy_div_val["builtin_content_hash"] = serde_json::Value::Null;
        legacy_div_val["description"] = serde_json::json!("User edited legacy description");
        if let Some(cmds) = legacy_div_val["commands"].as_array_mut() {
            for cmd in cmds.iter_mut() {
                if cmd["name"] == "render_canvas"
                    && let Some(params) = cmd["parameters"].as_array_mut()
                {
                    for p in params.iter_mut() {
                        if p["name"] == "items" {
                            // Simulate v1.5.1 storage coercion where "Array" serialized as "string"
                            p["data_type"] = serde_json::json!("string");
                        }
                    }
                }
            }
        }
        let mut legacy_div: DeviceTypeTemplate = serde_json::from_value(legacy_div_val).unwrap();
        legacy_div.metrics.retain(|m| m.name != "lanHttpEnabled");
        legacy_div.commands.retain(|c| c.name != "set_security");
        if let Some(ref mut ct) = legacy_div.ct_prov {
            ct.model_code = None;
            ct.supported_discovery.retain(|d| d != "ble");
        }
        store_div.save_template(&legacy_div).unwrap();

        assert_eq!(
            store_div
                .seed_builtin_templates_for_version(&[("ek410_Eink", ek410_v152)], "1.5.2")
                .unwrap(),
            1
        );
        let upgraded = store_div.load_template("ek410_Eink").unwrap().unwrap();
        assert_eq!(upgraded.builtin_version.as_deref(), Some("1.5.2"));
        assert_eq!(upgraded.builtin_content_hash, None);
        assert_eq!(upgraded.description, "User edited legacy description");
        assert!(upgraded.metrics.iter().any(|m| m.name == "lanHttpEnabled"));
        assert!(upgraded.commands.iter().any(|c| c.name == "set_security"));
        let items_param = upgraded
            .commands
            .iter()
            .find(|c| c.name == "render_canvas")
            .unwrap()
            .parameters
            .iter()
            .find(|p| p.name == "items")
            .unwrap();
        assert!(
            matches!(
                items_param.data_type,
                MetricDataType::Array { element_type: None }
            ),
            "legacy String-coerced render_canvas.items must upgrade to Array: {:?}",
            items_param.data_type
        );
        let ct = upgraded.ct_prov.as_ref().unwrap();
        assert_eq!(ct.model_code, Some(4));
        assert!(ct.supported_discovery.iter().any(|d| d == "ble"));

        // Re-running on same version is idempotent
        assert_eq!(
            store_div
                .seed_builtin_templates_for_version(&[("ek410_Eink", ek410_v152)], "1.5.2")
                .unwrap(),
            0
        );

        // Subcase C: unmodified v1.5.1 template whose ONLY difference was Array->string coercion
        // upgrades to Array and backfills builtin_content_hash.
        let store_unmod_legacy = create_temp_store();
        let bundled_ne301 = r#"{
            "device_type": "ne301_demo",
            "name": "NE301 Demo",
            "metrics": [{"name": "ai_result.detections", "display_name": "Detections", "data_type": "Array"}],
            "commands": []
        }"#;
        let legacy_ne301 = r#"{
            "device_type": "ne301_demo",
            "name": "NE301 Demo",
            "builtin_version": "1.5.1",
            "metrics": [{"name": "ai_result.detections", "display_name": "Detections", "data_type": "string"}],
            "commands": []
        }"#;
        let legacy_tpl: DeviceTypeTemplate = serde_json::from_str(legacy_ne301).unwrap();
        store_unmod_legacy.save_template(&legacy_tpl).unwrap();
        assert_eq!(
            store_unmod_legacy
                .seed_builtin_templates_for_version(&[("ne301_demo", bundled_ne301)], "1.5.2")
                .unwrap(),
            1
        );
        let fixed_ne301 = store_unmod_legacy
            .load_template("ne301_demo")
            .unwrap()
            .unwrap();
        assert!(matches!(
            fixed_ne301.metrics[0].data_type,
            MetricDataType::Array { element_type: None }
        ));
        assert!(fixed_ne301.builtin_content_hash.is_some());
    }

    #[test]
    fn test_storage_typed_array_roundtrip_preserves_element_type() {
        let typed = MetricDataType::Array {
            element_type: Some(Box::new(MetricDataType::Integer)),
        };
        let v = serde_json::to_value(&typed).unwrap();
        assert_eq!(v, serde_json::json!({"array": {"element_type": "integer"}}));
        let back: MetricDataType = serde_json::from_value(v).unwrap();
        assert!(matches!(
            back,
            MetricDataType::Array {
                element_type: Some(inner)
            } if matches!(*inner, MetricDataType::Integer)
        ));
        let untyped = MetricDataType::Array { element_type: None };
        assert_eq!(
            serde_json::to_value(&untyped).unwrap(),
            serde_json::json!("array")
        );
        assert!(matches!(
            serde_json::from_value::<MetricDataType>(serde_json::json!("Array")).unwrap(),
            MetricDataType::Array { element_type: None }
        ));
    }

    #[test]
    fn test_seed_unmodified_builtin_syncs_within_same_version_on_bundle_change() {
        let store = create_temp_store();
        let bundle_a = r#"{
            "device_type": "demo_same_ver",
            "name": "Bundle A",
            "metrics": [{"name": "temp", "display_name": "Temp A", "data_type": "Float"}],
            "commands": []
        }"#;
        let bundle_b = r#"{
            "device_type": "demo_same_ver",
            "name": "Bundle B",
            "metrics": [{"name": "temp", "display_name": "Temp B", "data_type": "Float"}],
            "commands": []
        }"#;

        store
            .seed_builtin_templates_for_version(&[("demo_same_ver", bundle_a)], "1.5.2")
            .unwrap();
        assert_eq!(
            store
                .seed_builtin_templates_for_version(&[("demo_same_ver", bundle_b)], "1.5.2")
                .unwrap(),
            1
        );
        let synced = store.load_template("demo_same_ver").unwrap().unwrap();
        assert_eq!(synced.name, "Bundle B");
        assert_eq!(synced.metrics[0].display_name, "Temp B");
    }
}

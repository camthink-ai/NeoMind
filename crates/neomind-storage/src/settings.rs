//! Settings storage using redb.
//!
//! Provides persistent storage for LLM and MQTT configuration.

use parking_lot::Mutex;
use std::path::Path;
use std::sync::Arc;

use redb::{Database, ReadableTable, TableDefinition};
use serde::{Deserialize, Serialize};

use crate::Error;

// Settings table: key = "llm_config", value = LlmSettings (serialized)
pub const SETTINGS_TABLE: TableDefinition<&str, &[u8]> = TableDefinition::new("settings");

// Settings keys
pub const KEY_LLM_CONFIG: &str = "llm_config";
pub const KEY_MQTT_CONFIG: &str = "mqtt_config";
pub const KEY_GLOBAL_TIMEZONE: &str = "global_timezone";
pub const KEY_RETENTION_CONFIG: &str = "retention_config";
pub const KEY_AGENT_DEFAULTS: &str = "agent_defaults";
pub const KEY_DEVICE_DEFAULTS: &str = "device_defaults";
pub const KEY_BACKUP_CONFIG: &str = "backup_config";
pub const KEY_WEB_SEARCH_CONFIG: &str = "web_search_config";
pub const KEY_IMAGE_STORAGE_CONFIG: &str = "image_storage_config";
pub const KEY_SYSTEMONE_POLICY: &str = "systemone_policy";

/// Default global timezone (IANA format)
pub const DEFAULT_GLOBAL_TIMEZONE: &str = "Asia/Shanghai";

// External brokers table: key = broker_id, value = ExternalBroker (serialized)
const EXTERNAL_BROKERS_TABLE: TableDefinition<&str, &[u8]> =
    TableDefinition::new("external_brokers");

// Config history table: key = timestamp_id, value = ConfigChangeEntry (serialized)
const CONFIG_HISTORY_TABLE: TableDefinition<&str, &[u8]> = TableDefinition::new("config_history");

// MQTT credentials table: key = username, value = MqttCredential (serialized)
pub const MQTT_CREDENTIALS_TABLE: TableDefinition<&str, &[u8]> =
    TableDefinition::new("mqtt_credentials");

// Settings keys for embedded broker
pub const KEY_MQTT_BROKER_CONFIG: &str = "embedded_broker_config";
pub const KEY_SYSTEM_MQTT_CREDENTIAL: &str = "system_mqtt_internal_credential";

/// Configuration change history entry.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ConfigChangeEntry {
    /// Unique entry ID.
    pub id: String,
    /// Configuration key that was changed.
    pub config_key: String,
    /// Previous value (if any).
    pub old_value: Option<serde_json::Value>,
    /// New value.
    pub new_value: serde_json::Value,
    /// Change timestamp.
    pub timestamp: i64,
    /// Source of the change (user, system, api).
    pub source: String,
}

impl ConfigChangeEntry {
    /// Create a new config change entry.
    pub fn new(
        config_key: String,
        old_value: Option<serde_json::Value>,
        new_value: serde_json::Value,
        source: String,
    ) -> Self {
        Self {
            id: format!(
                "cfg_{}_{}",
                chrono::Utc::now().timestamp_millis(),
                uuid::Uuid::new_v4().to_string().split_at(8).0
            ),
            config_key,
            old_value,
            new_value,
            timestamp: chrono::Utc::now().timestamp(),
            source,
        }
    }
}

/// MQTT broker credential (username + bcrypt hash).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MqttCredential {
    pub username: String,
    pub password_hash: String,
}

/// Global settings store singleton (thread-safe).
/// Keeps the database open across all calls to avoid lock conflicts.
static SETTINGS_STORE_SINGLETON: Mutex<Option<Arc<SettingsStore>>> = Mutex::new(None);

/// LLM backend type.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum LlmBackendType {
    /// Ollama (local LLM runner).
    Ollama,
    /// llama.cpp standalone server.
    LlamaCpp,
    /// OpenAI API.
    OpenAi,
    /// Anthropic API.
    Anthropic,
    /// Google AI API.
    Google,
    /// xAI (Grok) API.
    XAi,
    /// Qwen (通义千问) API.
    Qwen,
    /// DeepSeek API.
    DeepSeek,
    /// GLM (智谱) API.
    GLM,
    /// MiniMax API.
    MiniMax,
}

impl LlmBackendType {
    /// Canonical lowercase backend identifier.
    pub fn as_str(&self) -> &'static str {
        match self {
            LlmBackendType::Ollama => "ollama",
            LlmBackendType::LlamaCpp => "llamacpp",
            LlmBackendType::OpenAi => "openai",
            LlmBackendType::Anthropic => "anthropic",
            LlmBackendType::Google => "google",
            LlmBackendType::XAi => "xai",
            LlmBackendType::Qwen => "qwen",
            LlmBackendType::DeepSeek => "deepseek",
            LlmBackendType::GLM => "glm",
            LlmBackendType::MiniMax => "minimax",
        }
    }

    /// Parse a backend name string (case-insensitive).
    pub fn from_name(name: &str) -> Option<Self> {
        match name.to_ascii_lowercase().as_str() {
            "ollama" => Some(LlmBackendType::Ollama),
            "llamacpp" => Some(LlmBackendType::LlamaCpp),
            "openai" => Some(LlmBackendType::OpenAi),
            "anthropic" => Some(LlmBackendType::Anthropic),
            "google" => Some(LlmBackendType::Google),
            "xai" => Some(LlmBackendType::XAi),
            "qwen" => Some(LlmBackendType::Qwen),
            "deepseek" => Some(LlmBackendType::DeepSeek),
            "glm" => Some(LlmBackendType::GLM),
            "minimax" => Some(LlmBackendType::MiniMax),
            _ => None,
        }
    }
}

impl std::str::FromStr for LlmBackendType {
    type Err = ();

    fn from_str(s: &str) -> std::result::Result<Self, Self::Err> {
        Self::from_name(s).ok_or(())
    }
}

/// LLM settings persisted to database.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LlmSettings {
    /// Backend type.
    pub backend: LlmBackendType,

    /// API endpoint URL.
    pub endpoint: Option<String>,

    /// Model name/ID.
    pub model: String,

    /// API key (for cloud providers).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub api_key: Option<String>,

    /// Temperature (0.0 to 2.0).
    #[serde(default = "default_temperature")]
    pub temperature: f32,

    /// Top-p sampling.
    #[serde(default = "default_top_p")]
    pub top_p: f32,

    /// Maximum tokens to generate.
    #[serde(default = "default_max_tokens")]
    pub max_tokens: usize,

    /// Last updated timestamp.
    pub updated_at: i64,
}

fn default_temperature() -> f32 {
    0.7
}

fn default_top_p() -> f32 {
    0.9
}

fn default_max_tokens() -> usize {
    usize::MAX
}

impl Default for LlmSettings {
    fn default() -> Self {
        Self {
            backend: LlmBackendType::Ollama,
            endpoint: Some("http://localhost:11434".to_string()),
            model: "qwen3.5:4b".to_string(),
            api_key: None,
            temperature: default_temperature(),
            top_p: default_top_p(),
            max_tokens: default_max_tokens(),
            updated_at: chrono::Utc::now().timestamp(),
        }
    }
}

impl LlmSettings {
    /// Create default Ollama settings.
    pub fn ollama(model: impl Into<String>) -> Self {
        Self {
            backend: LlmBackendType::Ollama,
            endpoint: Some("http://localhost:11434".to_string()),
            model: model.into(),
            api_key: None,
            temperature: default_temperature(),
            top_p: default_top_p(),
            max_tokens: default_max_tokens(),
            updated_at: chrono::Utc::now().timestamp(),
        }
    }

    /// Create default OpenAI settings.
    pub fn openai(model: impl Into<String>, api_key: impl Into<String>) -> Self {
        Self {
            backend: LlmBackendType::OpenAi,
            endpoint: Some("https://api.openai.com/v1".to_string()),
            model: model.into(),
            api_key: Some(api_key.into()),
            temperature: default_temperature(),
            top_p: default_top_p(),
            max_tokens: default_max_tokens(),
            updated_at: chrono::Utc::now().timestamp(),
        }
    }

    /// Update the timestamp.
    pub fn touch(&mut self) {
        self.updated_at = chrono::Utc::now().timestamp();
    }

    /// Get the backend name as a string.
    pub fn backend_name(&self) -> &'static str {
        self.backend.as_str()
    }

    /// Create from backend name string.
    pub fn from_backend_name(name: &str) -> Option<Self> {
        let backend = LlmBackendType::from_name(name)?;

        Some(Self {
            backend,
            endpoint: None,
            model: "default".to_string(),
            api_key: None,
            temperature: default_temperature(),
            top_p: default_top_p(),
            max_tokens: default_max_tokens(),
            updated_at: chrono::Utc::now().timestamp(),
        })
    }
}

/// MQTT settings persisted to database.
///
/// Note: NeoMind now uses an embedded MQTT broker by default.
/// External broker connections are managed via the data sources page (ExternalBroker).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MqttSettings {
    /// Listen address for embedded broker.
    #[serde(default = "default_listen")]
    pub listen: String,

    /// Listen port for embedded broker.
    #[serde(default = "default_listen_port")]
    pub port: u16,

    /// Discovery topic prefix.
    #[serde(default = "default_discovery_prefix")]
    pub discovery_prefix: String,

    /// Enable auto-discovery of devices.
    #[serde(default = "default_auto_discovery")]
    pub auto_discovery: bool,

    /// Last updated timestamp.
    pub updated_at: i64,
}

fn default_listen() -> String {
    "0.0.0.0".to_string()
}

fn default_listen_port() -> u16 {
    1883
}

fn default_discovery_prefix() -> String {
    "neomind/discovery".to_string()
}

fn default_auto_discovery() -> bool {
    true
}

impl Default for MqttSettings {
    fn default() -> Self {
        Self {
            listen: default_listen(),
            port: default_listen_port(),
            discovery_prefix: default_discovery_prefix(),
            auto_discovery: default_auto_discovery(),
            updated_at: chrono::Utc::now().timestamp(),
        }
    }
}

impl MqttSettings {
    /// Update the timestamp.
    pub fn touch(&mut self) {
        self.updated_at = chrono::Utc::now().timestamp();
    }

    /// Get the listen address for the embedded broker.
    pub fn listen_address(&self) -> String {
        format!("{}:{}", self.listen, self.port)
    }
}

/// Retention configuration for data cleanup.
/// Runtime-configurable backup schedule (Settings → Preferences in the web
/// UI; executed by the api server's scheduler and the manual admin trigger).
/// Env vars seed the factory default; a saved value always wins over them.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct BackupConfig {
    /// Whether the periodic scheduler runs at all.
    #[serde(default = "default_backup_enabled")]
    pub enabled: bool,
    /// Seconds between scheduled backups (>= 300).
    #[serde(default = "default_backup_interval_secs")]
    pub interval_secs: u64,
    /// How many newest backups to keep.
    #[serde(default = "default_backup_keep")]
    pub keep: usize,
    /// Whether to include `telemetry.redb` in backups (default `false` so
    /// multi-GB live telemetry does not slow down backups or cause torn reads).
    #[serde(default)]
    pub include_telemetry: bool,
}

fn default_backup_enabled() -> bool {
    true
}
fn default_backup_interval_secs() -> u64 {
    24 * 60 * 60
}
fn default_backup_keep() -> usize {
    3
}

impl Default for BackupConfig {
    fn default() -> Self {
        Self {
            enabled: default_backup_enabled(),
            interval_secs: default_backup_interval_secs(),
            keep: default_backup_keep(),
            include_telemetry: false,
        }
    }
}

impl BackupConfig {
    /// Factory default seeded from the environment: `NEOMIND_BACKUP_INTERVAL_SECS=0`
    /// starts disabled (until enabled in the UI), any other value sets the
    /// interval; `NEOMIND_BACKUP_KEEP` overrides retention;
    /// `NEOMIND_BACKUP_INCLUDE_TELEMETRY=1|true|yes` enables backing up
    /// `telemetry.redb`. Used when nothing has been saved to the settings
    /// store yet.
    pub fn from_env_or_default() -> Self {
        let mut config = Self::default();
        if let Ok(v) = std::env::var("NEOMIND_BACKUP_INTERVAL_SECS")
            && let Ok(secs) = v.parse::<u64>()
        {
            if secs == 0 {
                config.enabled = false;
            } else {
                config.interval_secs = secs.max(300);
            }
        }
        if let Ok(v) = std::env::var("NEOMIND_BACKUP_KEEP")
            && let Ok(keep) = v.parse::<usize>()
        {
            config.keep = keep.clamp(1, 50);
        }
        if let Ok(v) = std::env::var("NEOMIND_BACKUP_INCLUDE_TELEMETRY") {
            let trimmed = v.trim().to_ascii_lowercase();
            config.include_telemetry = matches!(trimmed.as_str(), "1" | "true" | "yes");
        }
        config
    }
}

fn default_web_search_provider() -> String {
    "auto".to_string()
}

fn default_s3_region() -> String {
    "us-east-1".to_string()
}

fn default_s3_force_path_style() -> bool {
    true
}

fn default_s3_delete_local_after_upload() -> bool {
    true
}

fn default_s3_local_grace_secs() -> u64 {
    60
}

/// Persistent S3-compatible object storage configuration for image offloading.
///
/// NeoMind only writes (`PUT`) and reads back (`GET`/`HEAD`) objects — it never
/// deletes objects in S3, leaving bucket lifecycle/retention to the operator.
/// `secret_access_key` is sealed at rest with `CryptoService` via `SettingsStore`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ImageStorageConfig {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default)]
    pub endpoint: Option<String>,
    #[serde(default = "default_s3_region")]
    pub region: String,
    #[serde(default)]
    pub bucket: Option<String>,
    #[serde(default)]
    pub prefix: Option<String>,
    #[serde(default)]
    pub access_key_id: Option<String>,
    #[serde(default)]
    pub secret_access_key: Option<String>,
    #[serde(default = "default_s3_force_path_style")]
    pub force_path_style: bool,
    #[serde(default = "default_s3_delete_local_after_upload")]
    pub delete_local_after_upload: bool,
    #[serde(default = "default_s3_local_grace_secs")]
    pub local_grace_secs: u64,
}

impl Default for ImageStorageConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            endpoint: None,
            region: default_s3_region(),
            bucket: None,
            prefix: None,
            access_key_id: None,
            secret_access_key: None,
            force_path_style: default_s3_force_path_style(),
            delete_local_after_upload: default_s3_delete_local_after_upload(),
            local_grace_secs: default_s3_local_grace_secs(),
        }
    }
}

impl ImageStorageConfig {
    /// Seed from `NEOMIND_S3_*` environment variables when nothing has been
    /// persisted in `settings.redb` yet.
    pub fn from_env_or_default() -> Self {
        let non_empty_env = |name: &str| {
            std::env::var(name)
                .ok()
                .map(|v| v.trim().to_string())
                .filter(|v| !v.is_empty())
        };
        let parse_bool = |name: &str, default: bool| match non_empty_env(name) {
            None => default,
            Some(v) => match v.to_ascii_lowercase().as_str() {
                "1" | "true" | "yes" | "on" => true,
                "0" | "false" | "no" | "off" => false,
                other => {
                    tracing::warn!(
                        env = name,
                        value = other,
                        default,
                        "Unrecognized boolean value for S3 env var; falling back to default"
                    );
                    default
                }
            },
        };
        let endpoint = non_empty_env("NEOMIND_S3_ENDPOINT");
        let bucket = non_empty_env("NEOMIND_S3_BUCKET");
        let access_key_id = non_empty_env("NEOMIND_S3_ACCESS_KEY_ID");
        let secret_access_key = non_empty_env("NEOMIND_S3_SECRET_ACCESS_KEY");
        let enabled = parse_bool("NEOMIND_S3_ENABLED", false);
        let region = non_empty_env("NEOMIND_S3_REGION").unwrap_or_else(default_s3_region);
        let prefix = non_empty_env("NEOMIND_S3_PREFIX");
        let force_path_style =
            parse_bool("NEOMIND_S3_FORCE_PATH_STYLE", default_s3_force_path_style());
        let delete_local_after_upload = parse_bool(
            "NEOMIND_S3_DELETE_LOCAL",
            default_s3_delete_local_after_upload(),
        );
        let local_grace_secs = non_empty_env("NEOMIND_S3_LOCAL_GRACE_SECS")
            .and_then(|v| v.parse::<u64>().ok())
            .map(|v| v.min(86_400))
            .unwrap_or_else(default_s3_local_grace_secs);

        Self {
            enabled,
            endpoint,
            region,
            bucket,
            prefix,
            access_key_id,
            secret_access_key,
            force_path_style,
            delete_local_after_upload,
            local_grace_secs,
        }
    }

    /// Validate and convert into runtime [`neomind_core::s3::S3ClientConfig`]
    /// + [`neomind_core::s3::S3OffloadPolicy`].
    pub fn to_s3_client_config(
        &self,
    ) -> std::result::Result<
        (
            neomind_core::s3::S3ClientConfig,
            neomind_core::s3::S3OffloadPolicy,
        ),
        String,
    > {
        let client_cfg = neomind_core::s3::S3ClientConfig {
            endpoint: self.endpoint.clone().unwrap_or_default(),
            region: self.region.clone(),
            bucket: self.bucket.clone().unwrap_or_default(),
            prefix: self.prefix.clone().unwrap_or_default(),
            access_key_id: self.access_key_id.clone().unwrap_or_default(),
            secret_access_key: self.secret_access_key.clone().unwrap_or_default(),
            force_path_style: self.force_path_style,
        }
        .normalized()
        .map_err(|e| e.to_string())?;
        let policy = neomind_core::s3::S3OffloadPolicy {
            delete_local_after_upload: self.delete_local_after_upload,
            local_grace_secs: self.local_grace_secs.min(86_400),
        };
        Ok((client_cfg, policy))
    }
}

/// Persistent web search provider configuration (Settings → Preferences).
/// API keys are sealed at rest with `CryptoService` via `SettingsStore`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct WebSearchConfig {
    /// Active provider mode: "auto", "searxng", "bocha", "tavily", "brave", or "disabled".
    #[serde(default = "default_web_search_provider")]
    pub provider: String,
    #[serde(default)]
    pub searxng_url: Option<String>,
    #[serde(default)]
    pub bocha_api_key: Option<String>,
    #[serde(default)]
    pub tavily_api_key: Option<String>,
    #[serde(default)]
    pub brave_api_key: Option<String>,
}

impl Default for WebSearchConfig {
    fn default() -> Self {
        Self {
            provider: default_web_search_provider(),
            searxng_url: None,
            bocha_api_key: None,
            tavily_api_key: None,
            brave_api_key: None,
        }
    }
}

impl WebSearchConfig {
    /// Seed from environment variables when nothing has been saved in `settings.redb` yet.
    pub fn from_env_or_default() -> Self {
        let non_empty_env = |name: &str| {
            std::env::var(name)
                .ok()
                .map(|v| v.trim().to_string())
                .filter(|v| !v.is_empty())
        };
        Self {
            provider: default_web_search_provider(),
            searxng_url: non_empty_env("NEOMIND_SEARXNG_URL"),
            bocha_api_key: non_empty_env("BOCHA_API_KEY"),
            tavily_api_key: non_empty_env("TAVILY_API_KEY"),
            brave_api_key: non_empty_env("BRAVE_API_KEY"),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RetentionConfig {
    /// Whether automatic cleanup is enabled.
    #[serde(default = "default_retention_enabled")]
    pub enabled: bool,
    /// Cleanup interval in hours.
    #[serde(default = "default_retention_interval")]
    pub interval_hours: u64,

    /// Default retention period in hours for numeric metrics (None = forever).
    #[serde(default = "default_retention_default")]
    pub default_retention: Option<u64>,

    /// Retention period in hours for image/binary data (None = forever).
    #[serde(default = "default_retention_image")]
    pub image_retention: Option<u64>,

    /// Retention period in hours for chat sessions (None = forever).
    /// Prunes whole sessions (history + metadata) whose last update is older
    /// than the window — sessions.redb otherwise grows without bound on
    /// long-lived edge boxes. Default OFF: never surprise-delete history.
    #[serde(default)]
    pub session_retention_hours: Option<u64>,

    /// Retention period in hours for system telemetry metrics (`system:*`).
    /// Default 336 hours (14 days). `Some(0)` disables persistence and prunes
    /// stored system points on cleanup; `None` keeps forever.
    #[serde(default = "default_retention_system_metrics")]
    pub system_metrics_retention: Option<u64>,

    /// Maximum on-disk footprint for the images directory in MiB (`None` = unlimited).
    #[serde(default)]
    pub max_images_mb: Option<u64>,

    /// Maximum on-disk footprint for telemetry storage (legacy + weekly shards) in MiB (`None` = unlimited).
    #[serde(default)]
    pub max_telemetry_mb: Option<u64>,

    /// Minimum free disk space percentage watermark (1..=50, default 15, `None` = disabled).
    /// When a partition holding data or images drops below this threshold, oldest unprotected
    /// images and oldest closed weekly telemetry shards are evicted automatically.
    #[serde(default = "default_retention_min_free_disk_percent")]
    pub min_free_disk_percent: Option<u8>,
}

/// Agent execution defaults (configurable via /api/settings/agent).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgentDefaults {
    /// Max tool-loop rounds (default 30).
    #[serde(default = "default_agent_max_rounds")]
    pub max_rounds: u32,
    /// Global execution timeout in seconds (default 300).
    #[serde(default = "default_agent_execution_timeout")]
    pub execution_timeout_secs: u64,
    /// Tool execution parallelism (default 6).
    #[serde(default = "default_agent_tool_concurrency")]
    pub tool_concurrency: usize,
    /// Default sampling temperature (default 0.3).
    #[serde(default = "default_agent_temperature")]
    pub default_temperature: f32,
    /// Default top_p (default 0.7).
    #[serde(default = "default_agent_top_p")]
    pub default_top_p: f32,
    /// Default thinking_enabled override (None = use backend default).
    #[serde(default)]
    pub default_thinking_enabled: Option<bool>,
    /// Chat conversation history depth — how many recent TURNS (user+assistant
    /// pairs) the chat pipeline sends to the model. Applies to chat sessions;
    /// scheduled agents keep their per-agent context_window_size. Default 50.
    #[serde(default = "default_agent_chat_history_depth")]
    pub chat_history_depth: usize,
    /// Wall-clock budget for ONE interactive chat turn (all multi-round tool
    /// loop rounds combined). When exhausted the loop exits into the forced
    /// summary so the user always gets a text reply. Distinct from
    /// `execution_timeout_secs` (scheduled-agent path) and from the
    /// per-stream duration cap. Default 1800s.
    #[serde(default = "default_agent_chat_turn_timeout")]
    pub chat_turn_timeout_secs: u64,
    /// LLM instance id used for background conversation summarization
    /// (compaction). None (default) = use each session's own model. Point this
    /// at a smaller/faster instance (e.g. a 0.5-2B model) so compaction stops
    /// competing with the main model for capacity; if the instance cannot be
    /// resolved the session model is used, and if that fails too a
    /// deterministic no-LLM digest is written instead.
    #[serde(default)]
    pub summary_instance_id: Option<String>,
}

fn default_agent_max_rounds() -> u32 {
    30
}
fn default_agent_execution_timeout() -> u64 {
    300
}
fn default_agent_tool_concurrency() -> usize {
    6
}
fn default_agent_temperature() -> f32 {
    0.3
}
fn default_agent_top_p() -> f32 {
    0.7
}
fn default_agent_chat_history_depth() -> usize {
    50
}
fn default_agent_chat_turn_timeout() -> u64 {
    1800
}

impl Default for AgentDefaults {
    fn default() -> Self {
        Self {
            max_rounds: default_agent_max_rounds(),
            execution_timeout_secs: default_agent_execution_timeout(),
            tool_concurrency: default_agent_tool_concurrency(),
            default_temperature: default_agent_temperature(),
            default_top_p: default_agent_top_p(),
            default_thinking_enabled: None,
            chat_history_depth: default_agent_chat_history_depth(),
            chat_turn_timeout_secs: default_agent_chat_turn_timeout(),
            summary_instance_id: None,
        }
    }
}

impl AgentDefaults {
    /// Load from the settings store (singleton), or defaults if unset/unavailable.
    /// Mirrors the inline read pattern in `data_collector::get_time_context`.
    pub fn get() -> Self {
        SettingsStore::open_default()
            .ok()
            .map(|s| s.get_agent_defaults())
            .unwrap_or_default()
    }
}

/// Device defaults (configurable via /api/settings/device and /api/devices/drafts/config).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DeviceDefaults {
    /// Global default offline timeout in seconds (fallback for all devices).
    #[serde(default = "default_device_offline_timeout")]
    pub default_offline_timeout_secs: u64,
    /// Whether unknown MQTT devices are auto-onboarded.
    #[serde(default = "default_device_auto_onboard")]
    pub auto_onboard_enabled: bool,
    /// Max samples collected per unknown device before type inference (1-100).
    #[serde(default = "default_device_auto_onboard_max_samples")]
    pub auto_onboard_max_samples: usize,
    /// Draft retention duration in seconds before expiration (3600-604800).
    #[serde(default = "default_device_auto_onboard_retention_secs")]
    pub auto_onboard_draft_retention_secs: u64,
}

fn default_device_offline_timeout() -> u64 {
    300
}
fn default_device_auto_onboard() -> bool {
    true
}
fn default_device_auto_onboard_max_samples() -> usize {
    10
}
fn default_device_auto_onboard_retention_secs() -> u64 {
    86400
}

impl Default for DeviceDefaults {
    fn default() -> Self {
        Self {
            default_offline_timeout_secs: default_device_offline_timeout(),
            auto_onboard_enabled: default_device_auto_onboard(),
            auto_onboard_max_samples: default_device_auto_onboard_max_samples(),
            auto_onboard_draft_retention_secs: default_device_auto_onboard_retention_secs(),
        }
    }
}

impl DeviceDefaults {
    pub fn get() -> Self {
        SettingsStore::open_default()
            .ok()
            .map(|s| s.get_device_defaults())
            .unwrap_or_default()
    }
}

fn default_retention_enabled() -> bool {
    true
}

fn default_retention_interval() -> u64 {
    1 // 1 hour
}

fn default_retention_default() -> Option<u64> {
    Some(720) // 30 days
}

fn default_retention_image() -> Option<u64> {
    Some(72) // 3 days
}

fn default_retention_system_metrics() -> Option<u64> {
    Some(336) // 14 days
}

fn default_retention_min_free_disk_percent() -> Option<u8> {
    Some(15)
}

impl Default for RetentionConfig {
    fn default() -> Self {
        Self {
            enabled: default_retention_enabled(),
            interval_hours: default_retention_interval(),
            default_retention: default_retention_default(),
            image_retention: default_retention_image(),
            session_retention_hours: None, // sessions keep forever unless opted in
            system_metrics_retention: default_retention_system_metrics(),
            max_images_mb: None,
            max_telemetry_mb: None,
            min_free_disk_percent: default_retention_min_free_disk_percent(),
        }
    }
}

impl RetentionConfig {
    /// Convert to a RetentionPolicy for the time-series store.
    pub fn to_retention_policy(&self) -> super::timeseries::RetentionPolicy {
        let mut policy = super::timeseries::RetentionPolicy::new(self.default_retention);
        // Image/binary fallback: any metric whose name contains an image
        // keyword (image/frame/snapshot/jpg/png/…) picks up the shorter
        // image retention automatically. Covers `image_data`,
        // `__webhook_image`, `detection_frame`, etc. without registering
        // every alias explicitly.
        policy.set_image_retention(self.image_retention);
        let sys_retention = match std::env::var("NEOMIND_SYSTEM_METRICS_RETENTION_DAYS")
            .ok()
            .and_then(|v| v.trim().parse::<u64>().ok())
        {
            Some(0) => Some(0),
            Some(days) => Some(days.saturating_mul(24)),
            None => self.system_metrics_retention,
        };
        policy.set_system_metrics_retention(sys_retention);
        policy
    }
}

/// External MQTT broker configuration for data source subscription.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExternalBroker {
    /// Unique identifier for this broker.
    pub id: String,

    /// Display name.
    pub name: String,

    /// Broker address.
    pub broker: String,

    /// Broker port.
    #[serde(default = "default_external_broker_port")]
    pub port: u16,

    /// Use TLS/mqtts connection.
    #[serde(default)]
    pub tls: bool,

    /// Username for authentication.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub username: Option<String>,

    /// Password for authentication.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub password: Option<String>,

    /// CA certificate for TLS verification (PEM format).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ca_cert: Option<String>,

    /// Client certificate for mTLS (PEM format).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub client_cert: Option<String>,

    /// Client private key for mTLS (PEM format).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub client_key: Option<String>,

    /// Custom client ID for MQTT connection.
    /// If not specified, a random ID will be generated.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub client_id: Option<String>,

    /// Whether this broker is enabled.
    #[serde(default = "default_external_broker_enabled")]
    pub enabled: bool,

    /// Connection status (updated when connection is tested).
    #[serde(default)]
    pub connected: bool,

    /// Last connection error.
    #[serde(default)]
    pub last_error: Option<String>,

    /// Last updated timestamp.
    pub updated_at: i64,

    /// Topics to subscribe to on this broker.
    /// Defaults to ["#"] for all topics, or ["device/+/+/uplink"] for standard format.
    #[serde(default = "default_external_broker_subscribe_topics")]
    #[serde(skip_serializing_if = "is_default_subscribe_topics")]
    pub subscribe_topics: Vec<String>,

    /// Payload field used as the device identity when the topic cannot
    /// uniquely identify a device (gateway forwarding many devices on one
    /// topic). Empty/None → auto-detect common fields.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device_id_field: Option<String>,
}

fn default_external_broker_port() -> u16 {
    1883
}

fn default_external_broker_enabled() -> bool {
    true
}

fn default_external_broker_subscribe_topics() -> Vec<String> {
    // Note: Many public brokers (EMQX, HiveMQ, etc.) reject "#" for security.
    // Use common topic prefixes instead. User can customize as needed.
    vec![
        "sensor/#".to_string(),
        "device/#".to_string(),
        "tele/#".to_string(),
    ]
}

fn is_default_subscribe_topics(topics: &[String]) -> bool {
    let default = default_external_broker_subscribe_topics();
    topics.len() == default.len() && topics.iter().zip(default.iter()).all(|(a, b)| a == b)
}

impl ExternalBroker {
    /// Create a new external broker.
    pub fn new(id: String, name: String, broker: String, port: u16) -> Self {
        Self {
            id,
            name,
            broker,
            port,
            tls: false,
            username: None,
            password: None,
            ca_cert: None,
            client_cert: None,
            client_key: None,
            client_id: None,
            enabled: true,
            connected: false,
            last_error: None,
            updated_at: chrono::Utc::now().timestamp(),
            subscribe_topics: default_external_broker_subscribe_topics(),
            device_id_field: None,
        }
    }

    /// Update the timestamp.
    pub fn touch(&mut self) {
        self.updated_at = chrono::Utc::now().timestamp();
    }

    /// Get the broker connection URL.
    pub fn broker_url(&self) -> String {
        format!("{}:{}", self.broker, self.port)
    }

    /// Get the broker connection URL with scheme.
    pub fn broker_url_with_scheme(&self) -> String {
        let scheme = if self.tls { "mqtts" } else { "mqtt" };
        let trimmed = self.broker.trim();
        let host = match trimmed.find("://") {
            Some(idx) => trimmed[idx + 3..]
                .split(['/', '?', '#'])
                .next()
                .unwrap_or(trimmed),
            None => trimmed,
        };
        format!("{}://{}:{}", scheme, host, self.port)
    }

    /// Get the default port for the broker (MQTT or MQTTS).
    pub fn default_port_for_tls(tls: bool) -> u16 {
        if tls { 8883 } else { 1883 }
    }

    /// Check if authentication is configured.
    pub fn has_auth(&self) -> bool {
        self.username.is_some() && self.password.is_some()
    }

    /// Validate security settings for this broker.
    ///
    /// Returns warnings if security best practices are not followed.
    pub fn validate_security(&self) -> Vec<SecurityWarning> {
        let mut warnings = Vec::new();

        // Check if connecting over public internet without TLS
        if self.is_public_address() && !self.tls {
            warnings.push(SecurityWarning {
                level: SecurityLevel::High,
                message: "Connecting to public broker without TLS is insecure".to_string(),
                recommendation: "Enable TLS for this broker connection".to_string(),
            });
        }

        // Check if username/password is provided but connection is not TLS
        if self.has_auth() && !self.tls {
            warnings.push(SecurityWarning {
                level: SecurityLevel::Medium,
                message: "Authentication credentials sent over unencrypted connection".to_string(),
                recommendation: "Enable TLS to protect credentials in transit".to_string(),
            });
        }

        // Check if no authentication is configured
        if !self.has_auth() {
            warnings.push(SecurityWarning {
                level: SecurityLevel::Low,
                message: "Broker connection has no authentication".to_string(),
                recommendation: "Configure username and password for the broker".to_string(),
            });
        }

        warnings
    }

    /// Check if the broker address appears to be a public IP address or hostname.
    fn is_public_address(&self) -> bool {
        // Check for localhost
        if self.broker == "localhost" || self.broker == "127.0.0.1" || self.broker == "::1" {
            return false;
        }

        // Check for private IP ranges
        if let Ok(addr) = self.broker.parse::<std::net::IpAddr>() {
            match addr {
                std::net::IpAddr::V4(ipv4) => {
                    let octets = ipv4.octets();
                    // 10.0.0.0/8
                    if octets[0] == 10 {
                        return false;
                    }
                    // 172.16.0.0/12
                    if octets[0] == 172 && octets[1] >= 16 && octets[1] <= 31 {
                        return false;
                    }
                    // 192.168.0.0/16
                    if octets[0] == 192 && octets[1] == 168 {
                        return false;
                    }
                }
                std::net::IpAddr::V6(ipv6) => {
                    let segments = ipv6.segments();
                    // fc00::/7 (unique local)
                    if segments[0] & 0xfe00 == 0xfc00 {
                        return false;
                    }
                    // fe80::/10 (link local)
                    if segments[0] & 0xffc0 == 0xfe80 {
                        return false;
                    }
                }
            }
            // If it's a parsed IP that's not private, it's public
            return true;
        }

        // For hostnames, assume public unless it's a known local domain
        if self.broker.contains('.') {
            let lower = self.broker.to_lowercase();
            if lower.ends_with(".local")
                || lower.ends_with(".localhost")
                || lower.contains("home.")
                || lower.contains("lan.")
            {
                return false;
            }
            // Assume non-local domains are public
            true
        } else {
            // Single word hostname without dots - likely local
            false
        }
    }

    /// Generate a unique ID for a new broker.
    pub fn generate_id() -> String {
        format!("broker_{}", uuid::Uuid::new_v4().to_string().split_at(8).0)
    }
}

/// Security warning level.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum SecurityLevel {
    Low,
    Medium,
    High,
    Critical,
}

/// Security warning for broker configuration.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SecurityWarning {
    pub level: SecurityLevel,
    pub message: String,
    pub recommendation: String,
}

/// Settings storage using redb.
pub struct SettingsStore {
    db: Arc<Database>,
    /// Path to the database file (for singleton management)
    path: String,
    /// Seals secret fields (LLM api_key) at rest; key file lives next to the db.
    crypto: neomind_core::crypto::CryptoService,
}

impl SettingsStore {
    /// Open the settings store at its canonical location
    /// (`$NEOMIND_DATA_DIR/settings.redb`, legacy-compat fallback — see
    /// `neomind_core::paths`). Callers that used the old
    /// `SettingsStore::open("data/settings.redb")` literal should use this.
    pub fn open_default() -> Result<Arc<Self>, Error> {
        Self::open(neomind_core::paths::store_path("settings.redb"))
    }

    /// Get or create the settings store singleton for the given path.
    /// This keeps the database open across all calls to avoid redb lock conflicts.
    pub fn open<P: AsRef<Path>>(path: P) -> Result<Arc<Self>, Error> {
        let path_ref = path.as_ref();
        let path_str = path_ref.to_string_lossy().to_string();

        // Check if we already have a store for this path
        {
            let singleton = SETTINGS_STORE_SINGLETON.lock();
            if let Some(store) = singleton.as_ref()
                && store.path == path_str
            {
                return Ok(store.clone());
            }
        }

        // Create a new store. NOTE on lock errors: redb's file lock is
        // EXCLUSIVE ACROSS PROCESSES — a second server on the same data dir
        // (desktop app + headless CLI) fails here by design. Do NOT "fix"
        // this by falling back to a cached handle: with the legacy↔canonical
        // path split the cache can point at a DIFFERENT FILE, silently
        // writing config where no one reads it. Fail loudly instead.
        let db = if path_ref.exists() {
            Database::open(path_ref)?
        } else {
            Database::create(path_ref)?
        };
        // Rollback guard: refuse databases stamped by a newer build (see schema.rs).
        crate::schema::check_or_stamp(&db)
            .map_err(|e| Error::Storage(format!("schema version: {e}")))?;
        let crypto = crate::secret::crypto_for_db(path_ref);
        let store = Arc::new(SettingsStore {
            db: Arc::new(db),
            path: path_str,
            crypto,
        });

        // Ensure all tables exist (create them if they don't)
        store.ensure_tables()?;

        // Update the singleton
        *SETTINGS_STORE_SINGLETON.lock() = Some(store.clone());

        Ok(store)
    }

    /// Ensure all required tables exist in the database.
    fn ensure_tables(&self) -> Result<(), Error> {
        let write_txn = self.db.begin_write()?;
        {
            // Open or create the settings table
            let _ = write_txn.open_table(SETTINGS_TABLE)?;
            // Open or create the external_brokers table
            let _ = write_txn.open_table(EXTERNAL_BROKERS_TABLE)?;
            // Open or create the config_history table
            let _ = write_txn.open_table(CONFIG_HISTORY_TABLE)?;
            // Open or create the mqtt_credentials table
            let _ = write_txn.open_table(MQTT_CREDENTIALS_TABLE)?;
        }
        write_txn.commit()?;
        Ok(())
    }

    /// Save LLM settings with change tracking.
    pub fn save_llm_settings_tracked(
        &self,
        settings: &LlmSettings,
        source: &str,
    ) -> Result<(), Error> {
        // Get old value for history (sealed form — history never stores
        // plaintext secrets)
        let old_value = self
            .load_llm_settings()
            .ok()
            .flatten()
            .and_then(|s| self.llm_settings_for_history(&s));

        // Save the new settings
        self.save_llm_settings(settings)?;

        // Record the change
        if let Some(new_value) = self.llm_settings_for_history(settings) {
            let entry = ConfigChangeEntry::new(
                "llm_config".to_string(),
                old_value,
                new_value,
                source.to_string(),
            );
            self.record_config_change(&entry)?;
        }

        Ok(())
    }

    /// JSON form of LLM settings for config history, with `api_key` sealed.
    fn llm_settings_for_history(&self, settings: &LlmSettings) -> Option<serde_json::Value> {
        let mut sealed = settings.clone();
        sealed.api_key = crate::secret::seal(&self.crypto, &settings.api_key);
        serde_json::to_value(sealed).ok()
    }

    /// Save MQTT settings with change tracking.
    pub fn save_mqtt_settings_tracked(
        &self,
        settings: &MqttSettings,
        source: &str,
    ) -> Result<(), Error> {
        let old_value = self
            .load_mqtt_settings()
            .ok()
            .flatten()
            .and_then(|s| serde_json::to_value(s).ok());

        self.save_mqtt_settings(settings)?;

        if let Ok(new_value) = serde_json::to_value(settings) {
            let entry = ConfigChangeEntry::new(
                "mqtt_config".to_string(),
                old_value,
                new_value,
                source.to_string(),
            );
            self.record_config_change(&entry)?;
        }

        Ok(())
    }

    /// Record a configuration change in history.
    pub fn record_config_change(&self, entry: &ConfigChangeEntry) -> Result<(), Error> {
        let write_txn = self.db.begin_write()?;
        {
            let mut table = write_txn.open_table(CONFIG_HISTORY_TABLE)?;
            let value =
                serde_json::to_vec(entry).map_err(|e| Error::Serialization(e.to_string()))?;
            table.insert(entry.id.as_str(), value.as_slice())?;
        }
        write_txn.commit()?;
        Ok(())
    }

    /// Get configuration change history for a specific key.
    pub fn get_config_history(
        &self,
        config_key: &str,
        limit: usize,
    ) -> Result<Vec<ConfigChangeEntry>, Error> {
        let read_txn = self.db.begin_read()?;
        let table = read_txn.open_table(CONFIG_HISTORY_TABLE)?;

        let mut entries = Vec::new();
        let iter = table.iter()?;
        for result in iter {
            let (_, data) = result?;
            if let Ok(entry) = serde_json::from_slice::<ConfigChangeEntry>(data.value())
                && entry.config_key == config_key
            {
                entries.push(entry);
            }
        }

        // Sort by timestamp descending (newest first)
        entries.sort_by_key(|e| std::cmp::Reverse(e.timestamp));

        // Apply limit
        entries.truncate(limit);

        Ok(entries)
    }

    /// Get all configuration changes.
    pub fn get_all_config_history(&self, limit: usize) -> Result<Vec<ConfigChangeEntry>, Error> {
        let read_txn = self.db.begin_read()?;
        let table = read_txn.open_table(CONFIG_HISTORY_TABLE)?;

        let mut entries = Vec::new();
        let iter = table.iter()?;
        for result in iter {
            let (_, data) = result?;
            if let Ok(entry) = serde_json::from_slice::<ConfigChangeEntry>(data.value()) {
                entries.push(entry);
            }
        }

        // Sort by timestamp descending
        entries.sort_by_key(|e| std::cmp::Reverse(e.timestamp));

        entries.truncate(limit);

        Ok(entries)
    }

    /// Clear old config history entries (keep only the most recent N entries).
    pub fn cleanup_config_history(&self, keep_count: usize) -> Result<usize, Error> {
        let read_txn = self.db.begin_read()?;
        let table = read_txn.open_table(CONFIG_HISTORY_TABLE)?;

        // Collect all entries
        let mut entries: Vec<(String, i64)> = Vec::new();
        let iter = table.iter()?;
        for result in iter {
            let (key, data) = result?;
            if let Ok(entry) = serde_json::from_slice::<ConfigChangeEntry>(data.value()) {
                entries.push((key.value().to_string(), entry.timestamp));
            }
        }
        drop(table);
        drop(read_txn);

        // Sort by timestamp descending
        entries.sort_by_key(|&(_, t)| std::cmp::Reverse(t));

        // Delete entries beyond keep_count
        let mut deleted = 0;
        if entries.len() > keep_count {
            let write_txn = self.db.begin_write()?;
            {
                let mut table = write_txn.open_table(CONFIG_HISTORY_TABLE)?;
                for (key, _) in entries.iter().skip(keep_count) {
                    if table.remove(key.as_str())?.is_some() {
                        deleted += 1;
                    }
                }
            }
            write_txn.commit()?;
        }

        Ok(deleted)
    }

    /// Save LLM settings.
    ///
    /// The `api_key` field is sealed (AES-256-GCM, shared `encryption_key`)
    /// before it touches the database; callers keep passing plaintext.
    pub fn save_llm_settings(&self, settings: &LlmSettings) -> Result<(), Error> {
        let mut sealed = settings.clone();
        sealed.api_key = crate::secret::seal(&self.crypto, &settings.api_key);

        let write_txn = self.db.begin_write()?;
        {
            let mut table = write_txn.open_table(SETTINGS_TABLE)?;
            let value =
                serde_json::to_vec(&sealed).map_err(|e| Error::Serialization(e.to_string()))?;
            table.insert("llm_config", value.as_slice())?;
        }
        write_txn.commit()?;
        Ok(())
    }

    /// Load LLM settings.
    ///
    /// Unseals `api_key` on the way out; pre-encryption plaintext rows load
    /// unchanged (and get sealed on their next save).
    pub fn load_llm_settings(&self) -> Result<Option<LlmSettings>, Error> {
        let read_txn = self.db.begin_read()?;
        let table = read_txn.open_table(SETTINGS_TABLE)?;

        match table.get("llm_config")? {
            Some(data) => {
                let mut settings: LlmSettings = serde_json::from_slice(data.value())
                    .map_err(|e| Error::Serialization(e.to_string()))?;
                settings.api_key = crate::secret::unseal(&self.crypto, settings.api_key.take());
                Ok(Some(settings))
            }
            _ => Ok(None),
        }
    }

    /// Get LLM settings or return default.
    pub fn get_llm_settings(&self) -> LlmSettings {
        self.load_llm_settings().ok().flatten().unwrap_or_default()
    }

    /// Delete LLM settings.
    pub fn delete_llm_settings(&self) -> Result<bool, Error> {
        let write_txn = self.db.begin_write()?;
        let existed = {
            let mut table = write_txn.open_table(SETTINGS_TABLE)?;

            table.remove("llm_config")?.is_some()
        };
        write_txn.commit()?;
        Ok(existed)
    }

    /// Check if LLM settings exist.
    pub fn has_llm_settings(&self) -> bool {
        self.load_llm_settings().ok().flatten().is_some()
    }

    /// Save arbitrary settings value.
    pub fn save(&self, key: &str, value: &str) -> Result<(), Error> {
        let write_txn = self.db.begin_write()?;
        {
            let mut table = write_txn.open_table(SETTINGS_TABLE)?;
            table.insert(key, value.as_bytes())?;
        }
        write_txn.commit()?;
        Ok(())
    }

    /// Load arbitrary settings value.
    pub fn load(&self, key: &str) -> Result<Option<String>, Error> {
        let read_txn = self.db.begin_read()?;
        let table = read_txn.open_table(SETTINGS_TABLE)?;

        match table.get(key)? {
            Some(data) => Ok(Some(
                std::str::from_utf8(data.value())
                    .map_err(|e| Error::Serialization(e.to_string()))?
                    .to_string(),
            )),
            _ => Ok(None),
        }
    }

    /// Save MQTT settings.
    pub fn save_mqtt_settings(&self, settings: &MqttSettings) -> Result<(), Error> {
        let write_txn = self.db.begin_write()?;
        {
            let mut table = write_txn.open_table(SETTINGS_TABLE)?;
            let value =
                serde_json::to_vec(settings).map_err(|e| Error::Serialization(e.to_string()))?;
            table.insert("mqtt_config", value.as_slice())?;
        }
        write_txn.commit()?;
        Ok(())
    }

    /// Load MQTT settings.
    pub fn load_mqtt_settings(&self) -> Result<Option<MqttSettings>, Error> {
        let read_txn = self.db.begin_read()?;
        let table = read_txn.open_table(SETTINGS_TABLE)?;

        match table.get("mqtt_config")? {
            Some(data) => {
                let settings: MqttSettings = serde_json::from_slice(data.value())
                    .map_err(|e| Error::Serialization(e.to_string()))?;
                Ok(Some(settings))
            }
            _ => Ok(None),
        }
    }

    /// Get MQTT settings or return default.
    pub fn get_mqtt_settings(&self) -> MqttSettings {
        self.load_mqtt_settings().ok().flatten().unwrap_or_default()
    }

    /// Delete MQTT settings.
    pub fn delete_mqtt_settings(&self) -> Result<bool, Error> {
        let write_txn = self.db.begin_write()?;
        let existed = {
            let mut table = write_txn.open_table(SETTINGS_TABLE)?;

            table.remove("mqtt_config")?.is_some()
        };
        write_txn.commit()?;
        Ok(existed)
    }

    /// Check if MQTT settings exist.
    pub fn has_mqtt_settings(&self) -> bool {
        self.load_mqtt_settings().ok().flatten().is_some()
    }

    /// Save an external broker configuration.
    pub fn save_external_broker(&self, broker: &ExternalBroker) -> Result<(), Error> {
        let write_txn = self.db.begin_write()?;
        {
            let mut table = write_txn.open_table(EXTERNAL_BROKERS_TABLE)?;
            let value =
                serde_json::to_vec(broker).map_err(|e| Error::Serialization(e.to_string()))?;
            table.insert(broker.id.as_str(), value.as_slice())?;
        }
        write_txn.commit()?;
        Ok(())
    }

    /// Load an external broker by ID.
    pub fn load_external_broker(&self, id: &str) -> Result<Option<ExternalBroker>, Error> {
        let read_txn = self.db.begin_read()?;
        let table = read_txn.open_table(EXTERNAL_BROKERS_TABLE)?;

        match table.get(id)? {
            Some(data) => {
                let broker: ExternalBroker = serde_json::from_slice(data.value())
                    .map_err(|e| Error::Serialization(e.to_string()))?;
                Ok(Some(broker))
            }
            _ => Ok(None),
        }
    }

    /// Load all external brokers.
    pub fn load_all_external_brokers(&self) -> Result<Vec<ExternalBroker>, Error> {
        let read_txn = self.db.begin_read()?;
        let table = read_txn.open_table(EXTERNAL_BROKERS_TABLE)?;

        let mut brokers = Vec::new();
        let iter = table.iter()?;
        for result in iter {
            let (_, data) = result?;
            let broker: ExternalBroker = serde_json::from_slice(data.value())
                .map_err(|e| Error::Serialization(e.to_string()))?;
            brokers.push(broker);
        }
        Ok(brokers)
    }

    /// Delete an external broker by ID.
    pub fn delete_external_broker(&self, id: &str) -> Result<bool, Error> {
        let write_txn = self.db.begin_write()?;
        let existed = {
            let mut table = write_txn.open_table(EXTERNAL_BROKERS_TABLE)?;

            table.remove(id)?.is_some()
        };
        write_txn.commit()?;
        Ok(existed)
    }

    /// Get all enabled external brokers.
    pub fn get_enabled_brokers(&self) -> Result<Vec<ExternalBroker>, Error> {
        let all = self.load_all_external_brokers()?;
        Ok(all.into_iter().filter(|b| b.enabled).collect())
    }

    // ========================================================================
    // Global Timezone Settings
    // ========================================================================

    /// Save the global timezone setting (IANA format, e.g., "Asia/Shanghai").
    pub fn save_global_timezone(&self, timezone: &str) -> Result<(), Error> {
        self.save(KEY_GLOBAL_TIMEZONE, timezone)
    }

    /// Load the global timezone setting.
    /// Returns the stored timezone, or None if not set.
    pub fn load_global_timezone(&self) -> Result<Option<String>, Error> {
        self.load(KEY_GLOBAL_TIMEZONE)
    }

    /// Get the global timezone setting, returning the default if not set.
    pub fn get_global_timezone(&self) -> String {
        self.load_global_timezone()
            .ok()
            .flatten()
            .unwrap_or_else(|| DEFAULT_GLOBAL_TIMEZONE.to_string())
    }

    // ========================================================================
    // Retention Configuration
    // ========================================================================

    /// Save retention configuration.
    pub fn save_retention_config(&self, config: &RetentionConfig) -> Result<(), Error> {
        let write_txn = self.db.begin_write()?;
        {
            let mut table = write_txn.open_table(SETTINGS_TABLE)?;
            let value =
                serde_json::to_vec(config).map_err(|e| Error::Serialization(e.to_string()))?;
            table.insert(KEY_RETENTION_CONFIG, value.as_slice())?;
        }
        write_txn.commit()?;
        Ok(())
    }

    /// Load retention configuration.
    pub fn load_retention_config(&self) -> Result<Option<RetentionConfig>, Error> {
        let read_txn = self.db.begin_read()?;
        let table = read_txn.open_table(SETTINGS_TABLE)?;

        match table.get(KEY_RETENTION_CONFIG)? {
            Some(data) => {
                let config: RetentionConfig = serde_json::from_slice(data.value())
                    .map_err(|e| Error::Serialization(e.to_string()))?;
                Ok(Some(config))
            }
            _ => Ok(None),
        }
    }

    /// Save backup schedule configuration.
    pub fn save_backup_config(&self, config: &BackupConfig) -> Result<(), Error> {
        let write_txn = self.db.begin_write()?;
        {
            let mut table = write_txn.open_table(SETTINGS_TABLE)?;
            let value =
                serde_json::to_vec(config).map_err(|e| Error::Serialization(e.to_string()))?;
            table.insert(KEY_BACKUP_CONFIG, value.as_slice())?;
        }
        write_txn.commit()?;
        Ok(())
    }

    /// Load backup schedule configuration (None = never saved; callers fall
    /// back to [`BackupConfig::from_env_or_default`]).
    pub fn load_backup_config(&self) -> Result<Option<BackupConfig>, Error> {
        let read_txn = self.db.begin_read()?;
        let table = read_txn.open_table(SETTINGS_TABLE)?;

        match table.get(KEY_BACKUP_CONFIG)? {
            Some(data) => {
                let config: BackupConfig = serde_json::from_slice(data.value())
                    .map_err(|e| Error::Serialization(e.to_string()))?;
                Ok(Some(config))
            }
            _ => Ok(None),
        }
    }

    /// Save web search provider configuration (API keys sealed at rest).
    pub fn save_web_search_config(&self, config: &WebSearchConfig) -> Result<(), Error> {
        let mut sealed = config.clone();
        sealed.bocha_api_key = crate::secret::seal(&self.crypto, &config.bocha_api_key);
        sealed.tavily_api_key = crate::secret::seal(&self.crypto, &config.tavily_api_key);
        sealed.brave_api_key = crate::secret::seal(&self.crypto, &config.brave_api_key);

        let write_txn = self.db.begin_write()?;
        {
            let mut table = write_txn.open_table(SETTINGS_TABLE)?;
            let value =
                serde_json::to_vec(&sealed).map_err(|e| Error::Serialization(e.to_string()))?;
            table.insert(KEY_WEB_SEARCH_CONFIG, value.as_slice())?;
        }
        write_txn.commit()?;
        Ok(())
    }

    /// Load web search provider configuration (None = never saved; callers fall
    /// back to [`WebSearchConfig::from_env_or_default`]).
    pub fn load_web_search_config(&self) -> Result<Option<WebSearchConfig>, Error> {
        let read_txn = self.db.begin_read()?;
        let table = read_txn.open_table(SETTINGS_TABLE)?;

        match table.get(KEY_WEB_SEARCH_CONFIG)? {
            Some(data) => {
                let mut config: WebSearchConfig = serde_json::from_slice(data.value())
                    .map_err(|e| Error::Serialization(e.to_string()))?;
                config.bocha_api_key =
                    crate::secret::unseal(&self.crypto, config.bocha_api_key.take());
                config.tavily_api_key =
                    crate::secret::unseal(&self.crypto, config.tavily_api_key.take());
                config.brave_api_key =
                    crate::secret::unseal(&self.crypto, config.brave_api_key.take());
                Ok(Some(config))
            }
            _ => Ok(None),
        }
    }

    /// Save S3-compatible image storage configuration (seals `secret_access_key` at rest).
    pub fn save_image_storage_config(&self, config: &ImageStorageConfig) -> Result<(), Error> {
        let mut sealed = config.clone();
        sealed.secret_access_key = crate::secret::seal(&self.crypto, &config.secret_access_key);

        let write_txn = self.db.begin_write()?;
        {
            let mut table = write_txn.open_table(SETTINGS_TABLE)?;
            let value =
                serde_json::to_vec(&sealed).map_err(|e| Error::Serialization(e.to_string()))?;
            table.insert(KEY_IMAGE_STORAGE_CONFIG, value.as_slice())?;
        }
        write_txn.commit()?;
        Ok(())
    }

    /// Load S3-compatible image storage configuration (unseals `secret_access_key`).
    pub fn load_image_storage_config(&self) -> Result<Option<ImageStorageConfig>, Error> {
        let read_txn = self.db.begin_read()?;
        let table = read_txn.open_table(SETTINGS_TABLE)?;

        match table.get(KEY_IMAGE_STORAGE_CONFIG)? {
            Some(data) => {
                let mut config: ImageStorageConfig = serde_json::from_slice(data.value())
                    .map_err(|e| Error::Serialization(e.to_string()))?;
                config.secret_access_key =
                    crate::secret::unseal(&self.crypto, config.secret_access_key.take());
                Ok(Some(config))
            }
            _ => Ok(None),
        }
    }

    /// Get retention configuration, returning defaults if not set.
    pub fn get_retention_config(&self) -> RetentionConfig {
        self.load_retention_config()
            .ok()
            .flatten()
            .unwrap_or_default()
    }

    // ========================================================================
    // Agent Defaults
    // ========================================================================

    pub fn save_agent_defaults(&self, config: &AgentDefaults) -> Result<(), Error> {
        let write_txn = self.db.begin_write()?;
        {
            let mut table = write_txn.open_table(SETTINGS_TABLE)?;
            let value =
                serde_json::to_vec(config).map_err(|e| Error::Serialization(e.to_string()))?;
            table.insert(KEY_AGENT_DEFAULTS, value.as_slice())?;
        }
        write_txn.commit()?;
        Ok(())
    }

    pub fn load_agent_defaults(&self) -> Result<Option<AgentDefaults>, Error> {
        let loaded = {
            let read_txn = self.db.begin_read()?;
            let table = read_txn.open_table(SETTINGS_TABLE)?;
            match table.get(KEY_AGENT_DEFAULTS)? {
                Some(data) => {
                    let config: AgentDefaults = serde_json::from_slice(data.value())
                        .map_err(|e| Error::Serialization(e.to_string()))?;
                    Some(config)
                }
                _ => None,
            }
        };

        if let Some(mut config) = loaded {
            if config.summary_instance_id.as_deref()
                == Some(neomind_core::builtin_llm::manifest::LEGACY_BUILTIN_INSTANCE_ID)
            {
                config.summary_instance_id =
                    Some(neomind_core::builtin_llm::manifest::BUILTIN_INSTANCE_ID.to_string());
                let _ = self.save_agent_defaults(&config);
            }
            Ok(Some(config))
        } else {
            Ok(None)
        }
    }

    /// Get agent defaults, returning defaults if not set.
    pub fn get_agent_defaults(&self) -> AgentDefaults {
        self.load_agent_defaults()
            .ok()
            .flatten()
            .unwrap_or_default()
    }

    // Device Defaults

    pub fn save_device_defaults(&self, config: &DeviceDefaults) -> Result<(), Error> {
        let write_txn = self.db.begin_write()?;
        {
            let mut table = write_txn.open_table(SETTINGS_TABLE)?;
            let value =
                serde_json::to_vec(config).map_err(|e| Error::Serialization(e.to_string()))?;
            table.insert(KEY_DEVICE_DEFAULTS, value.as_slice())?;
        }
        write_txn.commit()?;
        Ok(())
    }

    pub fn load_device_defaults(&self) -> Result<Option<DeviceDefaults>, Error> {
        let read_txn = self.db.begin_read()?;
        let table = read_txn.open_table(SETTINGS_TABLE)?;
        match table.get(KEY_DEVICE_DEFAULTS)? {
            Some(data) => {
                let config: DeviceDefaults = serde_json::from_slice(data.value())
                    .map_err(|e| Error::Serialization(e.to_string()))?;
                Ok(Some(config))
            }
            _ => Ok(None),
        }
    }

    pub fn get_device_defaults(&self) -> DeviceDefaults {
        self.load_device_defaults()
            .ok()
            .flatten()
            .unwrap_or_default()
    }

    // ========================================================================
    // Embedded MQTT Broker Configuration
    // ========================================================================

    /// Save embedded broker configuration (JSON value).
    pub fn save_embedded_broker_config(&self, config: &serde_json::Value) -> Result<(), Error> {
        let write_txn = self.db.begin_write()?;
        {
            let mut table = write_txn.open_table(SETTINGS_TABLE)?;
            let value =
                serde_json::to_vec(config).map_err(|e| Error::Serialization(e.to_string()))?;
            table.insert(KEY_MQTT_BROKER_CONFIG, value.as_slice())?;
        }
        write_txn.commit()?;
        Ok(())
    }

    /// Load embedded broker configuration.
    pub fn load_embedded_broker_config(&self) -> Result<Option<serde_json::Value>, Error> {
        let read_txn = self.db.begin_read()?;
        let table = read_txn.open_table(SETTINGS_TABLE)?;

        match table.get(KEY_MQTT_BROKER_CONFIG)? {
            Some(data) => {
                let config: serde_json::Value = serde_json::from_slice(data.value())
                    .map_err(|e| Error::Serialization(e.to_string()))?;
                Ok(Some(config))
            }
            _ => Ok(None),
        }
    }

    // ========================================================================
    // System One Runtime Policy Persistence
    // ========================================================================

    /// Save System One runtime policy snapshot (JSON value).
    pub fn save_systemone_policy(&self, policy: &serde_json::Value) -> Result<(), Error> {
        let write_txn = self.db.begin_write()?;
        {
            let mut table = write_txn.open_table(SETTINGS_TABLE)?;
            let value =
                serde_json::to_vec(policy).map_err(|e| Error::Serialization(e.to_string()))?;
            table.insert(KEY_SYSTEMONE_POLICY, value.as_slice())?;
        }
        write_txn.commit()?;
        Ok(())
    }

    /// Load System One runtime policy snapshot.
    pub fn load_systemone_policy(&self) -> Result<Option<serde_json::Value>, Error> {
        let read_txn = self.db.begin_read()?;
        let table = read_txn.open_table(SETTINGS_TABLE)?;

        match table.get(KEY_SYSTEMONE_POLICY)? {
            Some(data) => {
                let policy: serde_json::Value = serde_json::from_slice(data.value())
                    .map_err(|e| Error::Serialization(e.to_string()))?;
                Ok(Some(policy))
            }
            _ => Ok(None),
        }
    }

    /// Add an MQTT credential (username + bcrypt hash).
    pub fn add_mqtt_credential(&self, username: &str, password_hash: &str) -> Result<(), Error> {
        let write_txn = self.db.begin_write()?;
        {
            let mut table = write_txn.open_table(MQTT_CREDENTIALS_TABLE)?;
            let credential = MqttCredential {
                username: username.to_string(),
                password_hash: password_hash.to_string(),
            };
            let value =
                serde_json::to_vec(&credential).map_err(|e| Error::Serialization(e.to_string()))?;
            table.insert(username, value.as_slice())?;
        }
        write_txn.commit()?;
        Ok(())
    }

    /// Atomically insert a credential only if the username is not already
    /// present, returning the resulting count after the (attempted) insert.
    ///
    /// The check + insert + count run inside a single redb write transaction,
    /// which uses MVCC + table-level write locking — concurrent callers are
    /// serialized at the transaction boundary, eliminating the TOCTOU window
    /// that existed when `list_mqtt_credentials` and `add_mqtt_credential`
    /// were separate transactions and two simultaneous same-username requests
    /// could both pass the uniqueness check and silently overwrite each
    /// other's bcrypt hash.
    ///
    /// Returns `(inserted, count_after)`:
    /// - `inserted = false` if the username already existed (no row touched)
    /// - `count_after` is the total credential count in the table (handy for
    ///   enforcing the 100-credential cap without a second transaction)
    pub fn try_add_mqtt_credential(
        &self,
        username: &str,
        password_hash: &str,
    ) -> Result<(bool, usize), Error> {
        let write_txn = self.db.begin_write()?;
        let (inserted, count_after) = {
            let mut table = write_txn.open_table(MQTT_CREDENTIALS_TABLE)?;
            // redb serializes write transactions, so this check + insert is
            // atomic w.r.t. concurrent callers. Previously, the handler did
            // check-then-add across two transactions, allowing two
            // same-username requests to both pass and silently overwrite.
            if table.get(username)?.is_some() {
                let count = table.iter()?.count();
                (false, count)
            } else {
                let credential = MqttCredential {
                    username: username.to_string(),
                    password_hash: password_hash.to_string(),
                };
                let value = serde_json::to_vec(&credential)
                    .map_err(|e| Error::Serialization(e.to_string()))?;
                table.insert(username, value.as_slice())?;
                let count = table.iter()?.count();
                (true, count)
            }
        };
        write_txn.commit()?;
        Ok((inserted, count_after))
    }

    /// Delete an MQTT credential by username.
    pub fn delete_mqtt_credential(&self, username: &str) -> Result<bool, Error> {
        let write_txn = self.db.begin_write()?;
        let existed = {
            let mut table = write_txn.open_table(MQTT_CREDENTIALS_TABLE)?;
            let removed = table.remove(username)?;
            removed.is_some()
        };
        write_txn.commit()?;
        Ok(existed)
    }

    /// List all MQTT credentials.
    pub fn list_mqtt_credentials(&self) -> Result<Vec<MqttCredential>, Error> {
        let read_txn = self.db.begin_read()?;
        let table = read_txn.open_table(MQTT_CREDENTIALS_TABLE)?;

        let mut credentials = Vec::new();
        let iter = table.iter()?;
        for result in iter {
            let (_, data) = result?;
            let credential: MqttCredential = serde_json::from_slice(data.value())
                .map_err(|e| Error::Serialization(e.to_string()))?;
            credentials.push(credential);
        }
        Ok(credentials)
    }

    /// Get the system MQTT credential (internal password for system components).
    pub fn get_system_mqtt_credential(&self) -> Result<Option<String>, Error> {
        let read_txn = self.db.begin_read()?;
        let table = read_txn.open_table(SETTINGS_TABLE)?;

        match table.get(KEY_SYSTEM_MQTT_CREDENTIAL)? {
            Some(data) => {
                let password = std::str::from_utf8(data.value())
                    .map_err(|e| Error::Serialization(e.to_string()))?;
                Ok(Some(password.to_string()))
            }
            _ => Ok(None),
        }
    }

    /// Set the system MQTT credential (internal password for system components).
    pub fn set_system_mqtt_credential(&self, password: &str) -> Result<(), Error> {
        let write_txn = self.db.begin_write()?;
        {
            let mut table = write_txn.open_table(SETTINGS_TABLE)?;
            table.insert(KEY_SYSTEM_MQTT_CREDENTIAL, password.as_bytes())?;
        }
        write_txn.commit()?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_llm_settings_default() {
        let settings = LlmSettings::default();
        assert_eq!(settings.backend_name(), "ollama");
        assert_eq!(settings.model, "qwen3.5:4b");
        assert_eq!(settings.temperature, 0.7);
    }

    #[test]
    fn test_llm_settings_ollama() {
        let settings = LlmSettings::ollama("qwen2.5:7b");
        assert_eq!(settings.backend_name(), "ollama");
        assert_eq!(settings.model, "qwen2.5:7b");
        assert_eq!(
            settings.endpoint,
            Some("http://localhost:11434".to_string())
        );
    }

    #[test]
    fn test_llm_settings_openai() {
        let settings = LlmSettings::openai("gpt-4o-mini", "sk-test");
        assert_eq!(settings.backend_name(), "openai");
        assert_eq!(settings.model, "gpt-4o-mini");
        assert_eq!(settings.api_key, Some("sk-test".to_string()));
    }

    #[test]
    fn test_settings_store() {
        let store = SettingsStore::open(":memory:").unwrap();

        // Initially no settings
        assert!(!store.has_llm_settings());

        // Save settings
        let settings = LlmSettings::ollama("qwen2.5:7b");
        store.save_llm_settings(&settings).unwrap();

        // Load settings
        let loaded = store.load_llm_settings().unwrap().unwrap();
        assert_eq!(loaded.model, "qwen2.5:7b");

        // Delete settings
        assert!(store.delete_llm_settings().unwrap());
        assert!(!store.has_llm_settings());
    }

    #[test]
    fn test_llm_settings_api_key_sealed_at_rest() {
        // Own temp dir (NOT the ":memory:" singleton): that store is shared
        // across all tests in this binary, and this test writes llm_config
        // concurrently with test_settings_store. A real dir also exercises
        // the persisted encryption_key-next-to-the-db path.
        let tmp = tempfile::tempdir().unwrap();
        let store = SettingsStore::open(tmp.path().join("settings.redb")).unwrap();

        // Save settings carrying a cloud API key
        let mut settings = LlmSettings::openai("gpt-4o-mini", "sk-rest-plaintext-leak");
        settings.touch();
        store.save_llm_settings(&settings).unwrap();

        // The raw stored row must not contain the plaintext key
        let read_txn = store.db.begin_read().unwrap();
        let table = read_txn.open_table(SETTINGS_TABLE).unwrap();
        let raw = table.get("llm_config").unwrap().unwrap();
        let raw_str = String::from_utf8_lossy(raw.value()).to_string();
        assert!(
            !raw_str.contains("sk-rest-plaintext-leak"),
            "api_key must be sealed at rest, got raw row: {raw_str}"
        );
        assert!(raw_str.contains("enc1:"), "sealed marker expected");

        // Loading hands back the plaintext key for runtime use
        let loaded = store.load_llm_settings().unwrap().unwrap();
        assert_eq!(loaded.api_key.as_deref(), Some("sk-rest-plaintext-leak"));

        // Config history must not leak the plaintext key either
        store.save_llm_settings_tracked(&settings, "test").unwrap();
        let history = store.get_all_config_history(50).unwrap();
        for entry in &history {
            let rendered = serde_json::to_string(entry).unwrap();
            assert!(
                !rendered.contains("sk-rest-plaintext-leak"),
                "config history leaked plaintext api_key: {rendered}"
            );
        }
    }

    #[test]
    fn test_web_search_config_keys_sealed_at_rest() {
        let tmp = tempfile::tempdir().unwrap();
        let store = SettingsStore::open(tmp.path().join("settings.redb")).unwrap();

        let cfg = WebSearchConfig {
            provider: "bocha".to_string(),
            searxng_url: Some("http://127.0.0.1:8080".to_string()),
            bocha_api_key: Some("sk-bocha-secret-1234".to_string()),
            tavily_api_key: Some("tvly-secret-5678".to_string()),
            brave_api_key: Some("BSA-secret-9999".to_string()),
        };
        store.save_web_search_config(&cfg).unwrap();

        let read_txn = store.db.begin_read().unwrap();
        let table = read_txn.open_table(SETTINGS_TABLE).unwrap();
        let raw = table.get(KEY_WEB_SEARCH_CONFIG).unwrap().unwrap();
        let raw_str = String::from_utf8_lossy(raw.value()).to_string();
        assert!(!raw_str.contains("sk-bocha-secret-1234"));
        assert!(!raw_str.contains("tvly-secret-5678"));
        assert!(!raw_str.contains("BSA-secret-9999"));
        assert!(raw_str.contains("enc1:"));

        let loaded = store.load_web_search_config().unwrap().unwrap();
        assert_eq!(loaded, cfg);
    }
}

#[cfg(test)]
mod broker_security_tests {
    use super::*;
    use std::net::IpAddr;

    fn broker_at(host: &str, tls: bool, user: Option<&str>, pass: Option<&str>) -> ExternalBroker {
        let mut b = ExternalBroker::new("t".into(), "t".into(), host.into(), 1883);
        b.tls = tls;
        b.username = user.map(str::to_string);
        b.password = pass.map(str::to_string);
        b
    }

    fn levels(warnings: &[SecurityWarning]) -> Vec<&SecurityWarning> {
        warnings.iter().collect()
    }

    /// Public broker + plaintext + credentials = the worst practical setup:
    /// High (public no-TLS) AND Medium (creds in cleartext). Both warnings
    /// must fire — dropping either hides a real exposure from the user.
    #[test]
    fn public_broker_without_tls_and_with_creds_warns_high_and_medium() {
        let warnings = broker_at("broker.emqx.io", false, Some("u"), Some("p")).validate_security();
        let lv: Vec<_> = warnings.iter().map(|w| &w.level).collect();
        assert!(
            lv.iter().any(|l| matches!(l, SecurityLevel::High)),
            "public+no-TLS must be High: {warnings:?}"
        );
        assert!(
            lv.iter().any(|l| matches!(l, SecurityLevel::Medium)),
            "creds over plaintext must be Medium: {warnings:?}"
        );
    }

    /// TLS on a public broker with auth configured = clean bill.
    #[test]
    fn public_broker_with_tls_and_auth_is_clean() {
        assert!(
            broker_at("broker.emqx.io", true, Some("u"), Some("p"))
                .validate_security()
                .is_empty()
        );
    }

    /// RFC1918 / loopback / link-local addresses are NOT public: a LAN
    /// deployment without TLS must not be scared with the High warning
    /// (it's the normal on-prem topology).
    #[test]
    fn private_addresses_are_not_public() {
        for host in [
            "localhost",
            "127.0.0.1",
            "::1",
            "10.1.2.3",
            "172.16.0.1",
            "172.31.255.254",
            "192.168.1.10",
        ] {
            let warnings = broker_at(host, false, Some("u"), Some("p")).validate_security();
            assert!(
                !warnings
                    .iter()
                    .any(|w| matches!(w.level, SecurityLevel::High)),
                "{host} is private — must not warn High"
            );
        }
        // Boundary checks: 172.15.x and 172.32.x are OUTSIDE 172.16/12 → public.
        for host in ["172.15.0.1", "172.32.0.1", "8.8.8.8"] {
            let warnings = broker_at(host, false, None, None).validate_security();
            assert!(
                warnings
                    .iter()
                    .any(|w| matches!(w.level, SecurityLevel::High)),
                "{host} is public — must warn High"
            );
        }
        // sanity: the parser really round-trips these
        assert!("172.15.0.1".parse::<IpAddr>().is_ok());
    }

    /// mDNS/local hostnames are treated as private; dotted public-looking
    /// hostnames as public; bare single-word hostnames as local.
    #[test]
    fn hostname_classification() {
        for host in ["printer.local", "gateway.localhost", "nas.lan."] {
            let warnings = broker_at(host, false, None, None).validate_security();
            assert!(
                !warnings
                    .iter()
                    .any(|w| matches!(w.level, SecurityLevel::High)),
                "{host} is a local-suffix hostname — must not warn High"
            );
        }
        let warnings = broker_at("my-broker.example.com", false, None, None).validate_security();
        assert!(
            warnings
                .iter()
                .any(|w| matches!(w.level, SecurityLevel::High)),
            "public hostname must warn High"
        );
        let warnings = broker_at("edgebox", false, None, None).validate_security();
        assert!(
            !warnings
                .iter()
                .any(|w| matches!(w.level, SecurityLevel::High)),
            "bare hostname is likely local"
        );
        // no-auth always warns Low at minimum
        assert!(
            warnings
                .iter()
                .any(|w| matches!(w.level, SecurityLevel::Low)),
            "no-auth must warn Low"
        );
        let _ = levels(&warnings);
    }

    #[test]
    fn retention_config_backward_compat_defaults_system_metrics_to_14_days() {
        let legacy_json = r#"{
            "enabled": true,
            "interval_hours": 1,
            "default_retention": 720,
            "image_retention": 72,
            "session_retention_hours": null
        }"#;
        let parsed: RetentionConfig = serde_json::from_str(legacy_json).unwrap();
        assert_eq!(parsed.system_metrics_retention, Some(336));
        assert_eq!(
            parsed.to_retention_policy().system_metrics_retention_hours,
            Some(336)
        );
        assert_eq!(parsed.max_images_mb, None);
        assert_eq!(parsed.max_telemetry_mb, None);
        assert_eq!(parsed.min_free_disk_percent, Some(15));
    }

    #[test]
    fn retention_config_round_trips_explicit_quota_values() {
        let cfg = RetentionConfig {
            max_images_mb: Some(2048),
            max_telemetry_mb: Some(1024),
            min_free_disk_percent: None,
            ..Default::default()
        };
        let json = serde_json::to_string(&cfg).unwrap();
        let parsed: RetentionConfig = serde_json::from_str(&json).unwrap();
        assert_eq!(parsed.max_images_mb, Some(2048));
        assert_eq!(parsed.max_telemetry_mb, Some(1024));
        assert_eq!(parsed.min_free_disk_percent, None);
    }

    #[test]
    fn load_agent_defaults_migrates_legacy_builtin_summary_instance_id() {
        use neomind_core::builtin_llm::manifest::{
            BUILTIN_INSTANCE_ID, LEGACY_BUILTIN_INSTANCE_ID,
        };

        let dir = tempfile::tempdir().unwrap();
        let store = SettingsStore::open(dir.path().join("settings.redb")).unwrap();
        let defaults = AgentDefaults {
            summary_instance_id: Some(LEGACY_BUILTIN_INSTANCE_ID.to_string()),
            ..Default::default()
        };
        store.save_agent_defaults(&defaults).unwrap();

        let loaded = store.load_agent_defaults().unwrap().unwrap();
        assert_eq!(
            loaded.summary_instance_id.as_deref(),
            Some(BUILTIN_INSTANCE_ID)
        );

        // Verify persisted migration in storage.
        let reloaded = store.load_agent_defaults().unwrap().unwrap();
        assert_eq!(
            reloaded.summary_instance_id.as_deref(),
            Some(BUILTIN_INSTANCE_ID)
        );
    }

    #[test]
    fn image_storage_config_seals_secret_at_rest_and_defaults_safely() {
        let dir = tempfile::tempdir().unwrap();
        let store = SettingsStore::open(dir.path().join("settings.redb")).unwrap();
        let cfg = ImageStorageConfig {
            enabled: true,
            endpoint: Some("http://127.0.0.1:9000".to_string()),
            region: "us-east-1".to_string(),
            bucket: Some("neomind".to_string()),
            prefix: Some("edge-1".to_string()),
            access_key_id: Some("minioadmin".to_string()),
            secret_access_key: Some("super-secret-s3-key".to_string()),
            force_path_style: true,
            delete_local_after_upload: true,
            local_grace_secs: 30,
        };
        store.save_image_storage_config(&cfg).unwrap();

        let read_txn = store.db.begin_read().unwrap();
        let table = read_txn.open_table(SETTINGS_TABLE).unwrap();
        let raw = table.get(KEY_IMAGE_STORAGE_CONFIG).unwrap().unwrap();
        let raw_str = std::str::from_utf8(raw.value()).unwrap();
        assert!(
            !raw_str.contains("super-secret-s3-key"),
            "secret_access_key must be sealed at rest"
        );
        drop(raw);
        drop(table);
        drop(read_txn);

        let loaded = store.load_image_storage_config().unwrap().unwrap();
        assert_eq!(loaded, cfg);

        let minimal: ImageStorageConfig = serde_json::from_str("{}").unwrap();
        assert!(!minimal.enabled);
        assert_eq!(minimal.region, "us-east-1");
        assert!(minimal.force_path_style);
        assert!(minimal.delete_local_after_upload);
        assert_eq!(minimal.local_grace_secs, 60);
    }

    #[test]
    fn systemone_policy_roundtrip_in_settings_store() {
        let dir = tempfile::tempdir().unwrap();
        let store = SettingsStore::open(dir.path().join("settings.redb")).unwrap();
        assert!(store.load_systemone_policy().unwrap().is_none());

        let policy = serde_json::json!({
            "global_enabled": true,
            "runtime_detached": false,
            "pillars": {
                "patrol_gate": {
                    "mode": "shadow",
                    "threshold": 0.14,
                    "timeout_ms": 2500
                }
            }
        });
        store.save_systemone_policy(&policy).unwrap();
        let loaded = store
            .load_systemone_policy()
            .unwrap()
            .expect("saved policy");
        assert_eq!(loaded, policy);
    }
}

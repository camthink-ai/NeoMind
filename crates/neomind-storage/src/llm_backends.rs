//! LLM Backend Instance Storage
//!
//! This module provides storage for multiple LLM backend instances,
//! supporting dynamic backend switching and multi-configuration management.

use parking_lot::Mutex;
use std::path::Path;
use std::sync::Arc;

use chrono::Utc;
use redb::{Database, ReadableTable, TableDefinition};
use serde::{Deserialize, Serialize};

use crate::{Error, settings::LlmBackendType};

// LLM backend instances table: key = instance_id, value = LlmBackendInstance (serialized)
const LLM_BACKENDS_TABLE: TableDefinition<&str, &[u8]> = TableDefinition::new("llm_backends");

// Active backend tracking: key = "active_backend", value = instance_id
const ACTIVE_BACKEND_TABLE: TableDefinition<&str, &str> =
    TableDefinition::new("active_llm_backend");

/// Singleton for LLM backend storage
static LLM_BACKEND_STORE_SINGLETON: Mutex<Option<Arc<LlmBackendStore>>> = Mutex::new(None);

/// LLM backend instance configuration
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LlmBackendInstance {
    /// Unique instance ID (e.g., "ollama-local", "openai-primary")
    pub id: String,

    /// Display name
    pub name: String,

    /// Backend type
    pub backend_type: LlmBackendType,

    /// API endpoint URL
    pub endpoint: Option<String>,

    /// Model name/ID
    pub model: String,

    /// API key (for cloud providers)
    #[serde(skip_serializing_if = "Option::is_none")]
    pub api_key: Option<String>,

    /// Whether this is the currently active backend
    pub is_active: bool,

    /// 是否为内置(bundled llama-server)提供的实例——非用户配置。
    #[serde(default)]
    pub is_builtin: bool,

    /// Whether this instance runs on an RKNN3 NPU server (`neomind-rkllm-server`),
    /// stamped from the package manifest (`format == "rknn3"`) and/or live `/props`.
    #[serde(default)]
    pub is_rknn3: bool,

    /// 模型的思考是否不可关(如 LFM2.5):非 chat 调用也不强制 thinking_enabled=false。
    #[serde(default)]
    pub thinking_is_integral: bool,

    /// Generation parameters
    #[serde(default = "default_temperature")]
    pub temperature: f32,

    #[serde(default = "default_top_p")]
    pub top_p: f32,

    #[serde(default = "default_max_tokens")]
    pub max_tokens: usize,

    #[serde(default = "default_top_k")]
    pub top_k: usize,

    /// Enable thinking/reasoning mode for models that support it
    #[serde(default = "default_thinking_enabled")]
    pub thinking_enabled: bool,

    /// Unified thinking/reasoning effort (preferred over `thinking_enabled`).
    /// `None` = not explicitly set; the backend falls back to `thinking_enabled`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thinking_effort: Option<neomind_core::ThinkingEffort>,

    /// Backend capabilities
    #[serde(default)]
    pub capabilities: BackendCapabilities,

    /// Last updated timestamp
    pub updated_at: i64,
}

/// Backend capabilities description
#[derive(utoipa::ToSchema, Debug, Clone, Serialize, Deserialize, Default)]
pub struct BackendCapabilities {
    /// Supports streaming responses
    #[serde(default)]
    pub supports_streaming: bool,

    /// Supports multimodal (vision) input.
    ///
    /// This is the *effective* value: if `multimodal_user_override` is `Some(v)`,
    /// that value is used; otherwise this reflects auto-detection (registry →
    /// heuristic → runtime API).
    #[serde(default)]
    pub supports_multimodal: bool,

    /// User-set override for multimodal capability.
    ///
    /// - `Some(true)`  — user explicitly marked this backend as vision-capable.
    /// - `Some(false)` — user explicitly marked this backend as text-only.
    /// - `None`        — auto-detection governs `supports_multimodal`.
    ///
    /// When set, automatic capability sync respects this and does NOT overwrite
    /// it. Cleared by passing `None` via the PATCH capabilities API.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub multimodal_user_override: Option<bool>,

    /// Provenance of the current `supports_multimodal` value, for diagnostics.
    ///
    /// Values: `"user_override"`, `"runtime_api"`, `"registry"`, `"heuristic"`,
    /// `"default"`. `None` on legacy rows predating this field.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub multimodal_source: Option<String>,

    /// Supports thinking/reasoning output
    #[serde(default)]
    pub supports_thinking: bool,

    /// Declared reasoning/thinking capabilities — which effort levels this
    /// backend can honor, how thinking is controlled, and whether it's
    /// mandatory. Populated from the runtime's `capabilities().reasoning`
    /// (which reflects the actual backend + model); drives the frontend's
    /// thinking-effort UI. `None` on rows predating this field.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning: Option<ReasoningCapabilities>,

    /// Supports function/tool calling
    #[serde(default)]
    pub supports_tools: bool,

    /// Declared `/v1/systemone` decision capabilities. `None` for regular
    /// chat/VLM backends and legacy rows predating decision-model support.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decision: Option<DecisionCapabilities>,

    /// Maximum context window size
    #[serde(default = "default_max_context")]
    pub max_context: usize,
}

impl BackendCapabilities {
    /// True when this backend supports `/v1/systemone` structured decisions.
    pub fn supports_decision(&self) -> bool {
        self.decision.is_some()
    }

    /// True when this backend is decision-only (must never be activated as a
    /// conversational chat backend).
    pub fn is_decision_only(&self) -> bool {
        self.decision.as_ref().is_some_and(|d| d.decision_only)
    }
}

/// Declared `/v1/systemone` decision capabilities, serialized to the frontend.
/// Mirrors `neomind_core::decision::DecisionCapabilities`; kept storage-local
/// to avoid a core OpenAPI schema coupling.
#[derive(utoipa::ToSchema, Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DecisionCapabilities {
    /// True when `output_modalities` includes `"decisions"` and NOT `"text"`.
    #[serde(default)]
    pub decision_only: bool,
    /// True when the decision engine accepts image inputs via top-level `files`.
    #[serde(default)]
    pub supports_vision: bool,
    /// Maximum context window reported by the runtime, if known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_ctx: Option<usize>,
    /// Supported decision primitives (e.g. `["noul", "choice", "score"]`).
    #[serde(default)]
    pub primitives: Vec<String>,
}

/// Declared reasoning/thinking capabilities, serialized to the frontend.
/// Mirrors `neomind_core::ReasoningCapabilities`; kept storage-local to avoid
/// a core dependency in the serialized schema. Populated from the runtime's
/// `capabilities().reasoning` so the UI can render the right control.
#[derive(utoipa::ToSchema, Debug, Clone, Default, Serialize, Deserialize)]
pub struct ReasoningCapabilities {
    /// Effort levels this backend can honor. Empty = unknown.
    #[serde(default)]
    pub supported_efforts: Vec<String>,
    /// The model's default effort when nothing is set.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_effort: Option<String>,
    /// Whether thinking is mandatory (cannot be turned off).
    #[serde(default)]
    pub mandatory: bool,
    /// How the backend controls thinking: "readonly" | "boolean" | "level" | "effort".
    #[serde(default)]
    pub control: String,
}

/// Connection test result
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ConnectionTestResult {
    /// Whether the connection was successful
    pub success: bool,

    /// Latency in milliseconds
    pub latency_ms: Option<u64>,

    /// Error message if failed
    pub error: Option<String>,

    /// Test timestamp
    pub tested_at: i64,
}

impl ConnectionTestResult {
    /// Create a successful result
    pub fn success(latency_ms: u64) -> Self {
        Self {
            success: true,
            latency_ms: Some(latency_ms),
            error: None,
            tested_at: Utc::now().timestamp(),
        }
    }

    /// Create a failed result
    pub fn failed(error: String) -> Self {
        Self {
            success: false,
            latency_ms: None,
            error: Some(error),
            tested_at: Utc::now().timestamp(),
        }
    }
}

fn default_temperature() -> f32 {
    0.6 // Lowered for faster, more focused responses
}

fn default_top_p() -> f32 {
    0.85 // Lowered to reduce thinking time
}

fn default_top_k() -> usize {
    20 // Significantly reduced for faster sampling
}

fn default_max_tokens() -> usize {
    usize::MAX
}

fn default_thinking_enabled() -> bool {
    // Default to true - let models with thinking capability use it
    // The models should naturally decide when to use thinking
    true
}

fn default_max_context() -> usize {
    128000
}

impl LlmBackendInstance {
    /// Create a new LLM backend instance
    pub fn new(id: String, name: String, backend_type: LlmBackendType) -> Self {
        let (endpoint, model, capabilities) = match &backend_type {
            LlmBackendType::Ollama => (
                Some("http://localhost:11434".to_string()),
                "ministral-3:3b".to_string(),
                BackendCapabilities {
                    supports_streaming: true,
                    supports_multimodal: true,
                    supports_thinking: true,
                    supports_tools: true,
                    max_context: 8192,
                    ..Default::default()
                },
            ),
            LlmBackendType::OpenAi => (
                Some("https://api.openai.com/v1".to_string()),
                "gpt-4o-mini".to_string(),
                BackendCapabilities {
                    supports_streaming: true,
                    supports_multimodal: true,
                    supports_thinking: false,
                    supports_tools: true,
                    max_context: 128000,
                    ..Default::default()
                },
            ),
            LlmBackendType::Anthropic => (
                Some("https://api.anthropic.com/v1".to_string()),
                "claude-3-5-sonnet-20241022".to_string(),
                BackendCapabilities {
                    supports_streaming: true,
                    supports_multimodal: true,
                    supports_thinking: false,
                    supports_tools: true,
                    max_context: 200000,
                    ..Default::default()
                },
            ),
            LlmBackendType::Google => (
                Some("https://generativelanguage.googleapis.com/v1beta".to_string()),
                "gemini-1.5-flash".to_string(),
                BackendCapabilities {
                    supports_streaming: true,
                    supports_multimodal: true,
                    supports_thinking: false,
                    supports_tools: true,
                    max_context: 1000000,
                    ..Default::default()
                },
            ),
            LlmBackendType::XAi => (
                Some("https://api.x.ai/v1".to_string()),
                "grok-beta".to_string(),
                BackendCapabilities {
                    supports_streaming: true,
                    supports_multimodal: false,
                    supports_thinking: false,
                    supports_tools: false,
                    max_context: 128000,
                    ..Default::default()
                },
            ),
            LlmBackendType::Qwen => (
                Some("https://dashscope.aliyuncs.com/compatible-mode/v1".to_string()),
                "qwen-plus".to_string(),
                BackendCapabilities {
                    supports_streaming: true,
                    supports_multimodal: true,
                    supports_thinking: false,
                    supports_tools: true,
                    max_context: 128000,
                    ..Default::default()
                },
            ),
            LlmBackendType::DeepSeek => (
                Some("https://api.deepseek.com/v1".to_string()),
                "deepseek-chat".to_string(),
                BackendCapabilities {
                    supports_streaming: true,
                    supports_multimodal: false,
                    supports_thinking: true,
                    supports_tools: true,
                    max_context: 128000,
                    ..Default::default()
                },
            ),
            LlmBackendType::GLM => (
                Some("https://open.bigmodel.cn/api/paas/v4".to_string()),
                "glm-4-flash".to_string(),
                BackendCapabilities {
                    supports_streaming: true,
                    supports_multimodal: true,
                    supports_thinking: false,
                    supports_tools: true,
                    max_context: 128000,
                    ..Default::default()
                },
            ),
            LlmBackendType::LlamaCpp => (
                Some("http://127.0.0.1:8080".to_string()),
                "".to_string(), // Model loaded at server startup
                BackendCapabilities {
                    supports_streaming: true,
                    supports_multimodal: false,
                    supports_thinking: true,
                    supports_tools: true,
                    max_context: 4096,
                    ..Default::default()
                },
            ),
            LlmBackendType::MiniMax => (
                Some("https://api.minimax.chat/v1".to_string()),
                "abab6.5s-chat".to_string(),
                BackendCapabilities {
                    supports_streaming: true,
                    supports_multimodal: false,
                    supports_thinking: false,
                    supports_tools: false,
                    max_context: 512000,
                    ..Default::default()
                },
            ),
        };

        Self {
            id,
            name,
            backend_type,
            endpoint,
            model,
            api_key: None,
            is_active: false,
            is_builtin: false,
            is_rknn3: false,
            thinking_is_integral: false,
            temperature: default_temperature(),
            top_p: default_top_p(),
            max_tokens: default_max_tokens(),
            top_k: default_top_k(),
            thinking_enabled: default_thinking_enabled(),
            thinking_effort: None,
            capabilities,
            updated_at: Utc::now().timestamp(),
        }
    }

    /// Update the timestamp
    pub fn touch(&mut self) {
        self.updated_at = Utc::now().timestamp();
    }

    /// Get the backend name as a string
    pub fn backend_name(&self) -> &'static str {
        self.backend_type.as_str()
    }

    /// Ensure capabilities are populated (for backends loaded from old data)
    /// This fixes the case where old backends in the database don't have capabilities set
    pub fn ensure_capabilities(&mut self) {
        let defaults = Self::default_capabilities(&self.backend_type);

        // Fix max_context if it's still the serde default (4096) but should be higher
        // This handles the case where old backends got the wrong default on deserialization
        if self.capabilities.max_context == default_max_context()
            && defaults.max_context > default_max_context()
        {
            self.capabilities.max_context = defaults.max_context;
        }

        // If all capabilities are false (the default), populate with proper defaults
        if !self.capabilities.supports_streaming
            && !self.capabilities.supports_multimodal
            && !self.capabilities.supports_thinking
            && !self.capabilities.supports_tools
            && self.capabilities.max_context == default_max_context()
        {
            self.capabilities = defaults;
        }
    }

    /// Get default capabilities for a backend type
    pub fn default_capabilities(backend_type: &LlmBackendType) -> BackendCapabilities {
        match backend_type {
            LlmBackendType::LlamaCpp => BackendCapabilities {
                supports_streaming: true,
                supports_multimodal: false,
                supports_thinking: true,
                supports_tools: true,
                max_context: 4096,
                ..Default::default()
            },
            LlmBackendType::Ollama => BackendCapabilities {
                supports_streaming: true,
                supports_multimodal: true,
                supports_thinking: true,
                supports_tools: true,
                max_context: 8192,
                ..Default::default()
            },
            LlmBackendType::OpenAi => BackendCapabilities {
                supports_streaming: true,
                supports_multimodal: true,
                supports_thinking: false,
                supports_tools: true,
                max_context: 128000,
                ..Default::default()
            },
            LlmBackendType::Anthropic => BackendCapabilities {
                supports_streaming: true,
                supports_multimodal: true,
                supports_thinking: false,
                supports_tools: true,
                max_context: 200000,
                ..Default::default()
            },
            LlmBackendType::Google => BackendCapabilities {
                supports_streaming: true,
                supports_multimodal: true,
                supports_thinking: false,
                supports_tools: true,
                max_context: 1000000,
                ..Default::default()
            },
            LlmBackendType::XAi => BackendCapabilities {
                supports_streaming: true,
                supports_multimodal: false,
                supports_thinking: false,
                supports_tools: false,
                max_context: 128000,
                ..Default::default()
            },
            LlmBackendType::Qwen => BackendCapabilities {
                supports_streaming: true,
                supports_multimodal: true,
                supports_thinking: false,
                supports_tools: true,
                max_context: 128000,
                ..Default::default()
            },
            LlmBackendType::DeepSeek => BackendCapabilities {
                supports_streaming: true,
                supports_multimodal: false,
                supports_thinking: false,
                supports_tools: true,
                max_context: 128000,
                ..Default::default()
            },
            LlmBackendType::GLM => BackendCapabilities {
                supports_streaming: true,
                supports_multimodal: true,
                supports_thinking: false,
                supports_tools: true,
                max_context: 128000,
                ..Default::default()
            },
            LlmBackendType::MiniMax => BackendCapabilities {
                supports_streaming: true,
                supports_multimodal: true,
                supports_thinking: false,
                supports_tools: true,
                max_context: 512000,
                ..Default::default()
            },
        }
    }

    /// Validate the instance configuration
    pub fn validate(&self) -> Result<(), String> {
        if self.id.is_empty() {
            return Err("Instance ID cannot be empty".to_string());
        }

        if self.name.is_empty() {
            return Err("Name cannot be empty".to_string());
        }

        if self.model.is_empty() && !matches!(self.backend_type, LlmBackendType::LlamaCpp) {
            return Err("Model name cannot be empty".to_string());
        }

        match self.backend_type {
            LlmBackendType::Ollama => {
                if self.endpoint.as_ref().is_some_and(|e| e.is_empty()) {
                    return Err("Ollama endpoint must be specified".to_string());
                }
            }
            LlmBackendType::LlamaCpp => {
                // llama.cpp server — endpoint required, model optional (loaded at server startup)
                if self.endpoint.as_ref().is_some_and(|e| e.is_empty()) {
                    return Err("llama.cpp endpoint must be specified".to_string());
                }
            }
            LlmBackendType::OpenAi
            | LlmBackendType::Anthropic
            | LlmBackendType::Google
            | LlmBackendType::XAi
            | LlmBackendType::Qwen
            | LlmBackendType::DeepSeek
            | LlmBackendType::GLM
            | LlmBackendType::MiniMax => {
                if self.api_key.as_ref().is_none_or(|k| k.is_empty()) {
                    return Err(format!("{:?} requires an API key", self.backend_type));
                }
            }
        }

        if self.temperature < 0.0 || self.temperature > 2.0 {
            return Err("Temperature must be between 0.0 and 2.0".to_string());
        }

        if self.top_p < 0.0 || self.top_p > 1.0 {
            return Err("Top-p must be between 0.0 and 1.0".to_string());
        }

        Ok(())
    }
}

/// LLM backend storage
pub struct LlmBackendStore {
    db: Arc<Database>,
    /// Path to the database file
    path: String,
    /// Seals the `api_key` field at rest; key file lives next to the db.
    crypto: neomind_core::crypto::CryptoService,
}

impl LlmBackendStore {
    /// Get or create the backend store singleton
    pub fn open<P: AsRef<Path>>(path: P) -> Result<Arc<Self>, Error> {
        let path_ref = path.as_ref();
        let path_str = path_ref.to_string_lossy().to_string();

        // Check if we already have a store for this path
        {
            let singleton = LLM_BACKEND_STORE_SINGLETON.lock();
            if let Some(store) = singleton.as_ref()
                && store.path == path_str
            {
                return Ok(store.clone());
            }
        }

        // Use the same database as settings store
        let db = if path_ref.exists() {
            Database::open(path_ref)?
        } else {
            Database::create(path_ref)?
        };
        // Rollback guard: refuse databases stamped by a newer build (see schema.rs).
        crate::schema::check_or_stamp(&db)
            .map_err(|e| Error::Storage(format!("schema version: {e}")))?;

        let store = Arc::new(LlmBackendStore {
            db: Arc::new(db),
            path: path_str,
            crypto: crate::secret::crypto_for_db(path_ref),
        });

        // Ensure tables exist
        store.ensure_tables()?;
        store.migrate_legacy_builtin_instance_id()?;

        // Update the singleton
        *LLM_BACKEND_STORE_SINGLETON.lock() = Some(store.clone());

        Ok(store)
    }

    /// Ensure all required tables exist
    fn ensure_tables(&self) -> Result<(), Error> {
        let write_txn = self.db.begin_write()?;
        {
            let _ = write_txn.open_table(LLM_BACKENDS_TABLE)?;
            let _ = write_txn.open_table(ACTIVE_BACKEND_TABLE)?;
        }
        write_txn.commit()?;
        Ok(())
    }

    /// Migrate pre-1.5.2 `"builtin-lfm25-2.6b"` backend IDs to `"builtin-llm"`.
    ///
    /// Rewrites serialized bytes directly without calling `save_instance()` so an
    /// already-sealed `api_key` ciphertext is never double-sealed.
    fn migrate_legacy_builtin_instance_id(&self) -> Result<(), Error> {
        use neomind_core::builtin_llm::manifest::{
            BUILTIN_INSTANCE_ID, LEGACY_BUILTIN_INSTANCE_ID,
        };

        let needs_migration = {
            let read_txn = self.db.begin_read()?;
            let backends_table = read_txn.open_table(LLM_BACKENDS_TABLE)?;
            let active_table = read_txn.open_table(ACTIVE_BACKEND_TABLE)?;
            let has_legacy_row = backends_table.get(LEGACY_BUILTIN_INSTANCE_ID)?.is_some();
            let has_legacy_active = active_table
                .get("active_backend")?
                .is_some_and(|v| v.value() == LEGACY_BUILTIN_INSTANCE_ID);
            has_legacy_row || has_legacy_active
        };

        if !needs_migration {
            return Ok(());
        }

        let write_txn = self.db.begin_write()?;
        {
            let mut backends_table = write_txn.open_table(LLM_BACKENDS_TABLE)?;
            let legacy_bytes = backends_table
                .get(LEGACY_BUILTIN_INSTANCE_ID)?
                .map(|v| v.value().to_vec());
            let has_canonical = backends_table.get(BUILTIN_INSTANCE_ID)?.is_some();
            let has_any_builtin = legacy_bytes.is_some() || has_canonical;

            if let Some(bytes) = legacy_bytes {
                if !has_canonical {
                    let mut inst: LlmBackendInstance = serde_json::from_slice(&bytes)
                        .map_err(|e| Error::Serialization(e.to_string()))?;
                    inst.id = BUILTIN_INSTANCE_ID.to_string();
                    inst.is_builtin = true;
                    let updated = serde_json::to_vec(&inst)
                        .map_err(|e| Error::Serialization(e.to_string()))?;
                    backends_table.insert(BUILTIN_INSTANCE_ID, updated.as_slice())?;
                }
                backends_table.remove(LEGACY_BUILTIN_INSTANCE_ID)?;
            }

            let mut active_table = write_txn.open_table(ACTIVE_BACKEND_TABLE)?;
            let active_is_legacy = active_table
                .get("active_backend")?
                .is_some_and(|v| v.value() == LEGACY_BUILTIN_INSTANCE_ID);
            if active_is_legacy {
                if has_any_builtin {
                    active_table.insert("active_backend", BUILTIN_INSTANCE_ID)?;
                } else {
                    active_table.remove("active_backend")?;
                }
            }
        }
        write_txn.commit()?;
        tracing::info!("Migrated legacy builtin LLM instance ID to builtin-llm");
        Ok(())
    }

    /// Save an LLM backend instance
    ///
    /// The `api_key` field is sealed (AES-256-GCM, shared `encryption_key`)
    /// before it touches the database; callers keep passing plaintext.
    pub fn save_instance(&self, instance: &LlmBackendInstance) -> Result<(), Error> {
        instance
            .validate()
            .map_err(|e| Error::InvalidInput(e.to_string()))?;

        let mut sealed = instance.clone();
        sealed.api_key = crate::secret::seal(&self.crypto, &instance.api_key);

        let write_txn = self.db.begin_write()?;
        {
            let mut table = write_txn.open_table(LLM_BACKENDS_TABLE)?;
            let value =
                serde_json::to_vec(&sealed).map_err(|e| Error::Serialization(e.to_string()))?;
            table.insert(instance.id.as_str(), value.as_slice())?;
        }
        write_txn.commit()?;
        Ok(())
    }

    /// Load an LLM backend instance by ID
    ///
    /// Unseals `api_key` on the way out; pre-encryption plaintext rows load
    /// unchanged (and get sealed on their next save).
    pub fn load_instance(&self, id: &str) -> Result<Option<LlmBackendInstance>, Error> {
        let read_txn = self.db.begin_read()?;
        let table = read_txn.open_table(LLM_BACKENDS_TABLE)?;

        match table.get(id)? {
            Some(data) => {
                let mut instance: LlmBackendInstance = serde_json::from_slice(data.value())
                    .map_err(|e| Error::Serialization(e.to_string()))?;
                instance.ensure_capabilities(); // Fix missing capabilities for old data
                instance.api_key = crate::secret::unseal(&self.crypto, instance.api_key.take());
                Ok(Some(instance))
            }
            _ => Ok(None),
        }
    }

    /// Load all LLM backend instances
    pub fn load_all_instances(&self) -> Result<Vec<LlmBackendInstance>, Error> {
        let read_txn = self.db.begin_read()?;
        let table = read_txn.open_table(LLM_BACKENDS_TABLE)?;

        let mut instances = Vec::new();
        let iter = table.iter()?;
        for result in iter {
            let (_, data) = result?;
            let mut instance: LlmBackendInstance = serde_json::from_slice(data.value())
                .map_err(|e| Error::Serialization(e.to_string()))?;
            instance.ensure_capabilities(); // Fix missing capabilities for old data
            instance.api_key = crate::secret::unseal(&self.crypto, instance.api_key.take());
            instances.push(instance);
        }

        Ok(instances)
    }

    /// Delete an LLM backend instance
    pub fn delete_instance(&self, id: &str) -> Result<bool, Error> {
        // Check if it's the active backend
        if let Ok(Some(active_id)) = self.get_active_backend_id()
            && active_id == id
        {
            return Err(Error::InvalidInput(
                "Cannot delete the active backend".to_string(),
            ));
        }

        let write_txn = self.db.begin_write()?;
        let existed = {
            let mut table = write_txn.open_table(LLM_BACKENDS_TABLE)?;

            table.remove(id)?.is_some()
        };
        write_txn.commit()?;
        Ok(existed)
    }

    /// Get the active backend ID
    pub fn get_active_backend_id(&self) -> Result<Option<String>, Error> {
        let read_txn = self.db.begin_read()?;
        let table = read_txn.open_table(ACTIVE_BACKEND_TABLE)?;

        match table.get("active_backend")? {
            Some(id) => Ok(Some(id.value().to_string())),
            _ => Ok(None),
        }
    }

    /// Set the active backend
    pub fn set_active_backend(&self, id: &str) -> Result<(), Error> {
        // Verify the instance exists
        if self.load_instance(id)?.is_none() {
            return Err(Error::NotFound(format!("Backend instance {}", id)));
        }

        let write_txn = self.db.begin_write()?;
        {
            let mut table = write_txn.open_table(ACTIVE_BACKEND_TABLE)?;
            table.insert("active_backend", id)?;
        }
        write_txn.commit()?;
        Ok(())
    }

    /// Clear the active backend pointer (leaves the system with no active
    /// backend; callers do this when the active backend is being torn down)
    pub fn clear_active_backend(&self) -> Result<(), Error> {
        let write_txn = self.db.begin_write()?;
        {
            let mut table = write_txn.open_table(ACTIVE_BACKEND_TABLE)?;
            table.remove("active_backend")?;
        }
        write_txn.commit()?;
        Ok(())
    }

    /// Get the active backend instance
    pub fn get_active_backend(&self) -> Result<Option<LlmBackendInstance>, Error> {
        if let Some(id) = self.get_active_backend_id()? {
            self.load_instance(&id)
        } else {
            Ok(None)
        }
    }

    /// Generate a unique ID for a new instance
    pub fn generate_id(prefix: &str) -> String {
        format!(
            "{}_{}",
            prefix,
            uuid::Uuid::new_v4().to_string().split_at(8).0
        )
    }

    /// Export all backend instances
    pub fn export_instances(&self) -> Result<serde_json::Value, Error> {
        let instances = self.load_all_instances()?;
        let active_id = self.get_active_backend_id()?;

        Ok(serde_json::json!({
            "instances": instances,
            "active_id": active_id,
        }))
    }

    /// Import backend instances
    pub fn import_instances(&self, data: serde_json::Value) -> Result<(), Error> {
        use neomind_core::builtin_llm::manifest::{
            BUILTIN_INSTANCE_ID, LEGACY_BUILTIN_INSTANCE_ID, normalize_builtin_instance_id,
        };

        if let Some(instances) = data.get("instances").and_then(|v| v.as_array()) {
            for instance_value in instances {
                if let Ok(mut instance) =
                    serde_json::from_value::<LlmBackendInstance>(instance_value.clone())
                {
                    if instance.id == LEGACY_BUILTIN_INSTANCE_ID {
                        instance.id = BUILTIN_INSTANCE_ID.to_string();
                        instance.is_builtin = true;
                    }
                    self.save_instance(&instance)?;
                }
            }
        }

        if let Some(active_id) = data.get("active_id").and_then(|v| v.as_str()) {
            let active_id = normalize_builtin_instance_id(active_id);
            if self.load_instance(active_id)?.is_some() {
                self.set_active_backend(active_id)?;
            }
        }

        Ok(())
    }

    /// Get statistics about backend instances
    pub fn get_stats(&self) -> Result<LlmBackendStats, Error> {
        let instances = self.load_all_instances()?;
        let active_id = self.get_active_backend_id()?;

        let total_by_type =
            instances
                .iter()
                .fold(std::collections::HashMap::new(), |mut acc, inst| {
                    *acc.entry(inst.backend_name().to_string()).or_insert(0) += 1;
                    acc
                });

        Ok(LlmBackendStats {
            total_instances: instances.len(),
            active_instance_id: active_id,
            total_by_type,
        })
    }
}

/// Statistics about LLM backend instances
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LlmBackendStats {
    pub total_instances: usize,
    pub active_instance_id: Option<String>,
    pub total_by_type: std::collections::HashMap<String, usize>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_backend_instance_creation() {
        let instance = LlmBackendInstance::new(
            "test-ollama".to_string(),
            "Test Ollama".to_string(),
            LlmBackendType::Ollama,
        );

        assert_eq!(instance.id, "test-ollama");
        assert_eq!(instance.name, "Test Ollama");
        assert_eq!(instance.backend_name(), "ollama");
        assert_eq!(instance.model, "ministral-3:3b");
        assert!(instance.endpoint.is_some());
        assert!(instance.capabilities.supports_streaming);
    }

    #[test]
    fn new_fields_default_false() {
        let inst = LlmBackendInstance::new("id".into(), "name".into(), LlmBackendType::LlamaCpp);
        assert!(!inst.is_builtin);
        assert!(!inst.thinking_is_integral);
    }

    #[test]
    fn legacy_json_deserializes_without_new_fields() {
        // 模拟旧存储数据(无 is_builtin / thinking_is_integral 键)
        let json = r#"{"id":"old","name":"old","backend_type":"llamacpp","model":"","is_active":false,"updated_at":0}"#;
        let inst: LlmBackendInstance = serde_json::from_str(json).unwrap();
        assert!(!inst.is_builtin);
        assert!(!inst.thinking_is_integral);
    }

    #[test]
    fn test_backend_instance_validation() {
        let mut instance = LlmBackendInstance::new(
            "test".to_string(),
            "Test".to_string(),
            LlmBackendType::Ollama,
        );

        // Valid instance
        assert!(instance.validate().is_ok());

        // Empty ID
        instance.id = "".to_string();
        assert!(instance.validate().is_err());

        // Invalid temperature
        instance.id = "test".to_string();
        instance.temperature = 3.0;
        assert!(instance.validate().is_err());
    }

    #[test]
    fn test_connection_test_result() {
        let success = ConnectionTestResult::success(45);
        assert!(success.success);
        assert_eq!(success.latency_ms, Some(45));
        assert!(success.error.is_none());

        let failed = ConnectionTestResult::failed("Connection refused".to_string());
        assert!(!failed.success);
        assert!(failed.latency_ms.is_none());
        assert_eq!(failed.error, Some("Connection refused".to_string()));
    }

    #[test]
    fn test_generate_id() {
        let id1 = LlmBackendStore::generate_id("ollama");
        let id2 = LlmBackendStore::generate_id("ollama");

        assert!(id1.starts_with("ollama_"));
        assert!(id2.starts_with("ollama_"));
        assert_ne!(id1, id2);
        assert_eq!(id1.len(), "ollama_".len() + 8);
    }

    fn seed_raw_backend(
        path: &std::path::Path,
        instances: &[LlmBackendInstance],
        active_id: Option<&str>,
    ) {
        let db = Database::create(path).unwrap();
        let write_txn = db.begin_write().unwrap();
        {
            let mut backends = write_txn.open_table(LLM_BACKENDS_TABLE).unwrap();
            for inst in instances {
                let bytes = serde_json::to_vec(inst).unwrap();
                backends.insert(inst.id.as_str(), bytes.as_slice()).unwrap();
            }
            let mut active = write_txn.open_table(ACTIVE_BACKEND_TABLE).unwrap();
            if let Some(id) = active_id {
                active.insert("active_backend", id).unwrap();
            }
        }
        write_txn.commit().unwrap();
    }

    #[test]
    fn migrates_legacy_builtin_instance_and_active_pointer() {
        use neomind_core::builtin_llm::manifest::{
            BUILTIN_INSTANCE_ID, LEGACY_BUILTIN_INSTANCE_ID,
        };

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("backends.redb");
        let mut legacy = LlmBackendInstance::new(
            LEGACY_BUILTIN_INSTANCE_ID.to_string(),
            "Spark-X2.6-1.7B".to_string(),
            LlmBackendType::LlamaCpp,
        );
        legacy.is_builtin = false;
        seed_raw_backend(&path, &[legacy], Some(LEGACY_BUILTIN_INSTANCE_ID));

        let store = LlmBackendStore::open(&path).unwrap();
        assert!(
            store
                .load_instance(LEGACY_BUILTIN_INSTANCE_ID)
                .unwrap()
                .is_none()
        );
        let migrated = store
            .load_instance(BUILTIN_INSTANCE_ID)
            .unwrap()
            .expect("canonical builtin-llm row must exist");
        assert_eq!(migrated.id, BUILTIN_INSTANCE_ID);
        assert!(migrated.is_builtin);
        assert_eq!(
            store.get_active_backend_id().unwrap().as_deref(),
            Some(BUILTIN_INSTANCE_ID)
        );

        // Re-open via fresh path copy (avoids mutating process-global singleton) is idempotent.
        drop(store);
        let reopen_path = dir.path().join("backends_reopened.redb");
        std::fs::copy(&path, &reopen_path).unwrap();
        let reopened = LlmBackendStore::open(&reopen_path).unwrap();
        assert_eq!(
            reopened.get_active_backend_id().unwrap().as_deref(),
            Some(BUILTIN_INSTANCE_ID)
        );
    }

    #[test]
    fn migrates_legacy_row_preserving_other_active_and_existing_canonical() {
        use neomind_core::builtin_llm::manifest::{
            BUILTIN_INSTANCE_ID, LEGACY_BUILTIN_INSTANCE_ID,
        };

        // Case 1: non-builtin active backend stays untouched.
        let dir1 = tempfile::tempdir().unwrap();
        let path1 = dir1.path().join("backends1.redb");
        let legacy = LlmBackendInstance::new(
            LEGACY_BUILTIN_INSTANCE_ID.to_string(),
            "Old Builtin".to_string(),
            LlmBackendType::LlamaCpp,
        );
        let custom = LlmBackendInstance::new(
            "openai_custom".to_string(),
            "Custom OpenAI".to_string(),
            LlmBackendType::OpenAi,
        );
        seed_raw_backend(&path1, &[legacy, custom], Some("openai_custom"));

        let store1 = LlmBackendStore::open(&path1).unwrap();
        assert!(store1.load_instance(BUILTIN_INSTANCE_ID).unwrap().is_some());
        assert!(
            store1
                .load_instance(LEGACY_BUILTIN_INSTANCE_ID)
                .unwrap()
                .is_none()
        );
        assert_eq!(
            store1.get_active_backend_id().unwrap().as_deref(),
            Some("openai_custom")
        );

        // Case 2: both legacy and canonical exist -> duplicate legacy row dropped, canonical kept.
        let dir2 = tempfile::tempdir().unwrap();
        let path2 = dir2.path().join("backends2.redb");
        let legacy2 = LlmBackendInstance::new(
            LEGACY_BUILTIN_INSTANCE_ID.to_string(),
            "Old Name".to_string(),
            LlmBackendType::LlamaCpp,
        );
        let mut canonical = LlmBackendInstance::new(
            BUILTIN_INSTANCE_ID.to_string(),
            "Canonical Name".to_string(),
            LlmBackendType::LlamaCpp,
        );
        canonical.is_builtin = true;
        seed_raw_backend(&path2, &[legacy2, canonical], Some(BUILTIN_INSTANCE_ID));

        let store2 = LlmBackendStore::open(&path2).unwrap();
        assert!(
            store2
                .load_instance(LEGACY_BUILTIN_INSTANCE_ID)
                .unwrap()
                .is_none()
        );
        let kept = store2
            .load_instance(BUILTIN_INSTANCE_ID)
            .unwrap()
            .expect("canonical row preserved");
        assert_eq!(kept.name, "Canonical Name");
    }

    #[test]
    fn dangling_legacy_active_pointer_without_rows_is_cleared() {
        use neomind_core::builtin_llm::manifest::LEGACY_BUILTIN_INSTANCE_ID;

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("backends_dangling.redb");
        seed_raw_backend(&path, &[], Some(LEGACY_BUILTIN_INSTANCE_ID));

        let store = LlmBackendStore::open(&path).unwrap();
        assert_eq!(store.get_active_backend_id().unwrap(), None);
    }

    #[test]
    fn import_instances_normalizes_legacy_builtin_id_and_active() {
        use neomind_core::builtin_llm::manifest::{
            BUILTIN_INSTANCE_ID, LEGACY_BUILTIN_INSTANCE_ID,
        };

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("backends_import.redb");
        let store = LlmBackendStore::open(&path).unwrap();

        let mut legacy = LlmBackendInstance::new(
            LEGACY_BUILTIN_INSTANCE_ID.to_string(),
            "Bundled LLM".to_string(),
            LlmBackendType::LlamaCpp,
        );
        legacy.is_builtin = false;
        let payload = serde_json::json!({
            "instances": [legacy],
            "active_id": LEGACY_BUILTIN_INSTANCE_ID,
        });
        store.import_instances(payload).unwrap();

        assert!(
            store
                .load_instance(LEGACY_BUILTIN_INSTANCE_ID)
                .unwrap()
                .is_none()
        );
        let imported = store
            .load_instance(BUILTIN_INSTANCE_ID)
            .unwrap()
            .expect("imported builtin instance normalized");
        assert!(imported.is_builtin);
        assert_eq!(
            store.get_active_backend_id().unwrap().as_deref(),
            Some(BUILTIN_INSTANCE_ID)
        );
    }
}

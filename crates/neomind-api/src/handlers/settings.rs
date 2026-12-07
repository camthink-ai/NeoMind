//! LLM generation handler for one-shot LLM requests.
//! Used for features like AI-assisted MDL generation.

use axum::{extract::State, Json};
use serde_json::json;

use super::{
    common::{ok, HandlerResult},
    ServerState,
};
use crate::models::ErrorResponse;

/// Request body for LLM generation.
#[derive(utoipa::ToSchema, serde::Deserialize)]
pub struct LlmGenerateRequest {
    pub prompt: String,
}

/// Generate LLM response (one-shot, no session required).
/// This bypasses the agent's tool calling pipeline and calls LLM directly.
/// Useful for features like AI-assisted MDL generation.
#[utoipa::path(
    post,
    path = "/api/llm/generate",
    tag = "llm-backends",
    request_body = LlmGenerateRequest,
    responses(
        (status = 200, description = "One-shot LLM completion (no session)"),
    )
)]
pub async fn llm_generate_handler(
    State(_state): State<ServerState>,
    Json(req): Json<LlmGenerateRequest>,
) -> HandlerResult<serde_json::Value> {
    use neomind_agent::LlmBackend;
    use neomind_core::{
        llm::backend::{GenerationParams, LlmInput, LlmRuntime},
        Message,
    };

    // Load current LLM backend configuration
    let backend_config = crate::config::load_llm_config().ok_or_else(|| {
        ErrorResponse::bad_request("LLM not configured. Please configure LLM settings first.")
    })?;

    // Convert LlmBackend to a Box<dyn LlmRuntime>
    let (llm_runtime, model_name): (Box<dyn LlmRuntime>, String) = match backend_config {
        LlmBackend::Ollama {
            endpoint,
            model,
            capabilities: _,
        } => {
            use neomind_agent::llm_backends::{OllamaConfig, OllamaRuntime};
            let config = OllamaConfig::new(&model).with_endpoint(&endpoint);
            let runtime = OllamaRuntime::new(config).map_err(|e| {
                ErrorResponse::internal(format!("Failed to create Ollama runtime: {}", e))
            })?;
            (Box::new(runtime) as Box<dyn LlmRuntime>, model)
        }
        LlmBackend::OpenAi {
            api_key,
            endpoint,
            model,
            capabilities: _,
        } => {
            use neomind_agent::llm_backends::{CloudConfig, CloudRuntime};
            let config = if endpoint.is_empty() || endpoint.contains("api.openai.com") {
                CloudConfig::openai(&api_key).with_model(&model)
            } else {
                CloudConfig::custom(&api_key, &endpoint).with_model(&model)
            };
            let runtime = CloudRuntime::new(config).map_err(|e| {
                ErrorResponse::internal(format!("Failed to create Cloud runtime: {}", e))
            })?;
            (Box::new(runtime) as Box<dyn LlmRuntime>, model)
        }
        // Other backends (Anthropic, Google, XAi, Qwen, DeepSeek, GLM, MiniMax)
        // use CloudConfig with custom endpoint
        _backend => {
            use neomind_agent::llm_backends::{CloudConfig, CloudRuntime};
            let (api_key, endpoint, model) = match &_backend {
                LlmBackend::Anthropic {
                    api_key,
                    endpoint,
                    model,
                    capabilities: _,
                }
                | LlmBackend::Google {
                    api_key,
                    endpoint,
                    model,
                    capabilities: _,
                }
                | LlmBackend::XAi {
                    api_key,
                    endpoint,
                    model,
                    capabilities: _,
                }
                | LlmBackend::Qwen {
                    api_key,
                    endpoint,
                    model,
                    capabilities: _,
                }
                | LlmBackend::DeepSeek {
                    api_key,
                    endpoint,
                    model,
                    capabilities: _,
                }
                | LlmBackend::GLM {
                    api_key,
                    endpoint,
                    model,
                    capabilities: _,
                }
                | LlmBackend::MiniMax {
                    api_key,
                    endpoint,
                    model,
                    capabilities: _,
                } => (api_key.clone(), endpoint.clone(), model.clone()),
                _ => return Err(ErrorResponse::bad_request("Unsupported LLM backend")),
            };
            let config = CloudConfig::custom(&api_key, &endpoint).with_model(&model);
            let runtime = CloudRuntime::new(config).map_err(|e| {
                ErrorResponse::internal(format!("Failed to create Cloud runtime: {}", e))
            })?;
            (Box::new(runtime) as Box<dyn LlmRuntime>, model)
        }
    };

    // Build the input with system prompt (includes language policy to respond in user's language).
    // Canonical copy lives in `crates/neomind-agent/src/prompts/system_prompt.md` (Language Policy
    // section) — keep this in sync if that policy text changes.
    const LANGUAGE_POLICY: &str = "## Language Policy (Highest Priority)\n\nYou MUST respond in the EXACT SAME language as the user's message.\n- User writes in English → respond in English\n- User writes in Chinese → respond in Chinese\n- Never mix languages in a single response\n- When uncertain, default to English";
    let system_prompt = format!("You are a helpful assistant.\n\n{}", LANGUAGE_POLICY);
    let input = LlmInput {
        messages: vec![Message::system(system_prompt), Message::user(&req.prompt)],
        params: GenerationParams {
            temperature: Some(0.7),
            top_p: Some(0.9),
            top_k: None,
            max_tokens: Some(usize::MAX),
            stop: None,
            frequency_penalty: None,
            presence_penalty: None,
            thinking_enabled: None,
            thinking_effort: None,
            max_context: None,
            json_mode: None, // prompt-test path — free-form output
            cache_prompt: Some(false),
            reasoning_budget: None,
        },
        model: Some(model_name),
        stream: false,
        tools: None,
        tool_choice: None,
    };

    let start = std::time::Instant::now();

    // Call LLM directly (bypassing agent's tool calling)
    let output = llm_runtime
        .generate(input)
        .await
        .map_err(|e| ErrorResponse::internal(format!("LLM generation failed: {}", e)))?;

    let latency_ms = start.elapsed().as_millis();

    ok(json!({
        "response": output.text,
        "thinking": null,
        "tools_used": [],
        "processing_time_ms": latency_ms,
    }))
}

// ============================================================================
// Global Timezone Settings Handlers
// ============================================================================

/// Request body for updating timezone.
#[derive(utoipa::ToSchema, serde::Deserialize)]
pub struct TimezoneRequest {
    pub timezone: String,
}

/// Response for timezone requests.
#[derive(serde::Serialize)]
pub struct TimezoneResponse {
    pub timezone: String,
    pub is_default: bool,
}

/// Get the current global timezone setting.
#[utoipa::path(
    get,
    path = "/api/settings/timezone",
    tag = "settings",
    responses(
        (status = 200, description = "Configured timezone (IANA name)"),
    )
)]
pub async fn get_timezone(State(_state): State<ServerState>) -> HandlerResult<TimezoneResponse> {
    use neomind_storage::SettingsStore;

    let settings_store = SettingsStore::open_default()
        .map_err(|e| ErrorResponse::internal(format!("Failed to open settings store: {}", e)))?;

    let timezone = settings_store.get_global_timezone();
    let is_default = timezone == neomind_storage::DEFAULT_GLOBAL_TIMEZONE;

    ok(TimezoneResponse {
        timezone,
        is_default,
    })
}

/// Update the global timezone setting.
#[utoipa::path(
    put,
    path = "/api/settings/timezone",
    tag = "settings",
    request_body = TimezoneRequest,
    responses(
        (status = 200, description = "Timezone saved"),
    )
)]
pub async fn update_timezone(
    State(_state): State<ServerState>,
    Json(req): Json<TimezoneRequest>,
) -> HandlerResult<serde_json::Value> {
    use neomind_storage::SettingsStore;

    // Validate timezone using chrono-tz
    if req.timezone.parse::<chrono_tz::Tz>().is_err() {
        return Err(ErrorResponse::bad_request(format!(
            "Invalid timezone: '{}'. Expected IANA format like 'Asia/Shanghai'",
            req.timezone
        )));
    }

    let settings_store = SettingsStore::open_default()
        .map_err(|e| ErrorResponse::internal(format!("Failed to open settings store: {}", e)))?;

    settings_store
        .save_global_timezone(&req.timezone)
        .map_err(|e| ErrorResponse::internal(format!("Failed to save timezone: {}", e)))?;

    tracing::info!("Global timezone updated to: {}", req.timezone);

    ok(json!({
        "timezone": req.timezone,
    }))
}

/// Get available timezone options.
#[utoipa::path(
    get,
    path = "/api/settings/timezones",
    tag = "settings",
    responses(
        (status = 200, description = "Valid IANA timezone names"),
    )
)]
pub async fn list_timezones() -> HandlerResult<serde_json::Value> {
    // Common IANA timezones with display names
    let timezones = vec![
        ("Asia/Shanghai", "中国 (UTC+8)"),
        ("Asia/Tokyo", "日本 (UTC+9)"),
        ("Asia/Seoul", "韩国 (UTC+9)"),
        ("Asia/Singapore", "新加坡 (UTC+8)"),
        ("Asia/Dubai", "迪拜 (UTC+4)"),
        ("Europe/London", "伦敦 (UTC+0/+1)"),
        ("Europe/Paris", "巴黎 (UTC+1/+2)"),
        ("Europe/Berlin", "柏林 (UTC+1/+2)"),
        ("Europe/Moscow", "莫斯科 (UTC+3)"),
        ("America/New_York", "纽约 (UTC-5/-4)"),
        ("America/Los_Angeles", "洛杉矶 (UTC-8/-7)"),
        ("America/Chicago", "芝加哥 (UTC-6/-5)"),
        ("America/Toronto", "多伦多 (UTC-5/-4)"),
        ("America/Sao_Paulo", "圣保罗 (UTC-3/-2)"),
        ("Australia/Sydney", "悉尼 (UTC+10/+11)"),
        ("Pacific/Auckland", "奥克兰 (UTC+12/+13)"),
        ("UTC", "UTC (UTC+0)"),
    ];

    ok(json!({
        "timezones": timezones.iter().map(|(id, name)| {
            json!({
                "id": id,
                "name": name,
            })
        }).collect::<Vec<_>>()
    }))
}

// ============================================================================
// Retention Configuration Handlers
// ============================================================================

/// Get the current retention configuration.
#[utoipa::path(
    get,
    path = "/api/settings/retention",
    tag = "settings",
    responses(
        (status = 200, description = "Data-retention windows"),
    )
)]
pub async fn get_retention_config(
    State(_state): State<ServerState>,
) -> HandlerResult<serde_json::Value> {
    use neomind_storage::SettingsStore;

    let settings_store = SettingsStore::open_default()
        .map_err(|e| ErrorResponse::internal(format!("Failed to open settings store: {}", e)))?;

    let config = settings_store.get_retention_config();

    ok(json!({
        "enabled": config.enabled,
        "interval_hours": config.interval_hours,
        "default_retention": config.default_retention,
        "image_retention": config.image_retention,
        "session_retention_hours": config.session_retention_hours,
        "system_metrics_retention": config.system_metrics_retention,
    }))
}

/// Update the retention configuration.
#[utoipa::path(
    put,
    path = "/api/settings/retention",
    tag = "settings",
    request_body = RetentionConfigRequest,
    responses(
        (status = 200, description = "Retention windows saved"),
    )
)]
pub async fn update_retention_config(
    State(state): State<ServerState>,
    Json(req): Json<RetentionConfigRequest>,
) -> HandlerResult<serde_json::Value> {
    use neomind_storage::SettingsStore;

    // Validate interval
    if req.interval_hours == 0 {
        return Err(ErrorResponse::bad_request(
            "interval_hours must be greater than 0",
        ));
    }

    let settings_store = SettingsStore::open_default()
        .map_err(|e| ErrorResponse::internal(format!("Failed to open settings store: {}", e)))?;

    let config = neomind_storage::settings::RetentionConfig {
        enabled: req.enabled,
        interval_hours: req.interval_hours,
        default_retention: req.default_retention,
        image_retention: req.image_retention,
        session_retention_hours: req.session_retention_hours,
        system_metrics_retention: req.system_metrics_retention,
    };

    settings_store
        .save_retention_config(&config)
        .map_err(|e| ErrorResponse::internal(format!("Failed to save retention config: {}", e)))?;

    let effective_policy = config.to_retention_policy();
    state
        .system_metrics
        .set_persistence_enabled(effective_policy.system_metrics_retention_hours != Some(0));

    if let Ok(ts_store) =
        neomind_storage::TimeSeriesStore::open(neomind_core::paths::store_path("telemetry.redb"))
    {
        ts_store.set_retention_policy(effective_policy).await;
    }

    tracing::info!(
        enabled = config.enabled,
        interval_h = config.interval_hours,
        default_h = ?config.default_retention,
        image_h = ?config.image_retention,
        session_h = ?config.session_retention_hours,
        system_metrics_h = ?config.system_metrics_retention,
        "Retention configuration updated"
    );

    ok(json!({
        "enabled": config.enabled,
        "interval_hours": config.interval_hours,
        "default_retention": config.default_retention,
        "image_retention": config.image_retention,
        "session_retention_hours": config.session_retention_hours,
        "system_metrics_retention": config.system_metrics_retention,
    }))
}

#[derive(utoipa::ToSchema, Debug, serde::Deserialize)]
pub struct AgentDefaultsRequest {
    /// Absent => keep existing. Present => clamp and apply.
    #[serde(default)]
    pub max_rounds: Option<u32>,
    #[serde(default)]
    pub execution_timeout_secs: Option<u64>,
    #[serde(default)]
    pub tool_concurrency: Option<usize>,
    #[serde(default)]
    pub default_temperature: Option<f32>,
    #[serde(default)]
    pub default_top_p: Option<f32>,
    /// Absent => keep; Some(None) not used here — send explicit bool to set.
    #[serde(default)]
    pub default_thinking_enabled: Option<bool>,
    /// Chat history depth in turns (5-200)
    pub chat_history_depth: Option<usize>,
    /// Wall-clock budget for one interactive chat turn, seconds (60-7200)
    pub chat_turn_timeout_secs: Option<u64>,
    /// LLM instance id used for background conversation summarization.
    /// Outer None = field not sent, keep current value; Some(None) = clear
    /// (use each session's own model); Some(Some(id)) = dedicated instance.
    #[serde(default, deserialize_with = "double_option")]
    pub summary_instance_id: Option<Option<String>>,
}

/// Deserializer that distinguishes "field absent" from "field is null" for
/// `Option<Option<T>>` — lets callers clear the setting by sending null.
fn double_option<'de, D, T>(de: D) -> Result<Option<Option<T>>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: serde::Deserialize<'de>,
{
    use serde::Deserialize as _;
    Ok(Some(Option::<T>::deserialize(de)?))
}

/// Get agent execution defaults (max_rounds, timeout, concurrency, sampling).
#[utoipa::path(
    get,
    path = "/api/settings/agent",
    tag = "settings",
    responses(
        (status = 200, description = "Default agent runtime settings"),
    )
)]
pub async fn get_agent_defaults(
    State(_state): State<ServerState>,
) -> HandlerResult<serde_json::Value> {
    use neomind_storage::SettingsStore;

    let settings_store = SettingsStore::open_default()
        .map_err(|e| ErrorResponse::internal(format!("Failed to open settings store: {}", e)))?;
    let config = settings_store.get_agent_defaults();

    ok(json!({
        "max_rounds": config.max_rounds,
        "execution_timeout_secs": config.execution_timeout_secs,
        "tool_concurrency": config.tool_concurrency,
        "default_temperature": config.default_temperature,
        "default_top_p": config.default_top_p,
        "default_thinking_enabled": config.default_thinking_enabled,
        "chat_history_depth": config.chat_history_depth,
        "chat_turn_timeout_secs": config.chat_turn_timeout_secs,
        "summary_instance_id": config.summary_instance_id,
    }))
}

/// Apply a partial [`AgentDefaultsRequest`] onto existing defaults, preserving
/// omitted fields and clamping supplied values to valid ranges.
fn apply_agent_defaults_patch(
    existing: &neomind_storage::AgentDefaults,
    req: AgentDefaultsRequest,
) -> neomind_storage::AgentDefaults {
    neomind_storage::AgentDefaults {
        max_rounds: req
            .max_rounds
            .map(|v| v.clamp(1, 50))
            .unwrap_or(existing.max_rounds),
        execution_timeout_secs: req
            .execution_timeout_secs
            .map(|v| v.clamp(30, 1800))
            .unwrap_or(existing.execution_timeout_secs),
        tool_concurrency: req
            .tool_concurrency
            .map(|v| v.clamp(1, 16))
            .unwrap_or(existing.tool_concurrency),
        default_temperature: req
            .default_temperature
            .map(|v| v.clamp(0.0, 2.0))
            .unwrap_or(existing.default_temperature),
        default_top_p: req
            .default_top_p
            .map(|v| v.clamp(0.0, 1.0))
            .unwrap_or(existing.default_top_p),
        default_thinking_enabled: match req.default_thinking_enabled {
            Some(v) => Some(v),
            None => existing.default_thinking_enabled,
        },
        chat_history_depth: req
            .chat_history_depth
            .map(|d| d.clamp(5, 200))
            .unwrap_or(existing.chat_history_depth),
        chat_turn_timeout_secs: req
            .chat_turn_timeout_secs
            .map(|s| s.clamp(60, 7200))
            .unwrap_or(existing.chat_turn_timeout_secs),
        summary_instance_id: req
            .summary_instance_id
            .unwrap_or_else(|| existing.summary_instance_id.clone()),
    }
}

/// Update agent execution defaults. Values are clamped to sane ranges.
/// Applies to the NEXT agent execution (not mid-flight).
#[utoipa::path(
    put,
    path = "/api/settings/agent",
    tag = "settings",
    request_body = AgentDefaultsRequest,
    responses(
        (status = 200, description = "Agent defaults saved"),
    )
)]
pub async fn update_agent_defaults(
    State(_state): State<ServerState>,
    Json(req): Json<AgentDefaultsRequest>,
) -> HandlerResult<serde_json::Value> {
    use neomind_storage::SettingsStore;

    // Missing optional fields keep their current value (not a silent reset).
    let existing = SettingsStore::open_default()
        .map(|s| s.get_agent_defaults())
        .unwrap_or_default();
    let config = apply_agent_defaults_patch(&existing, req);

    let settings_store = SettingsStore::open_default()
        .map_err(|e| ErrorResponse::internal(format!("Failed to open settings store: {}", e)))?;
    settings_store
        .save_agent_defaults(&config)
        .map_err(|e| ErrorResponse::internal(format!("Failed to save agent defaults: {}", e)))?;

    tracing::info!(
        max_rounds = config.max_rounds,
        timeout_secs = config.execution_timeout_secs,
        tool_conc = config.tool_concurrency,
        temp = config.default_temperature,
        top_p = config.default_top_p,
        thinking = ?config.default_thinking_enabled,
        "Agent defaults updated"
    );

    ok(json!({
        "max_rounds": config.max_rounds,
        "execution_timeout_secs": config.execution_timeout_secs,
        "tool_concurrency": config.tool_concurrency,
        "default_temperature": config.default_temperature,
        "default_top_p": config.default_top_p,
        "default_thinking_enabled": config.default_thinking_enabled,
        "chat_history_depth": config.chat_history_depth,
        "chat_turn_timeout_secs": config.chat_turn_timeout_secs,
    }))
}

#[derive(utoipa::ToSchema, Debug, serde::Deserialize)]
pub struct DeviceDefaultsRequest {
    #[serde(default)]
    pub default_offline_timeout_secs: u64,
    #[serde(default)]
    pub auto_onboard_enabled: bool,
}

/// Get device defaults (offline timeout, auto-onboarding).
#[utoipa::path(
    get,
    path = "/api/settings/device",
    tag = "settings",
    responses(
        (status = 200, description = "Default device settings (heartbeat, offline timeout)"),
    )
)]
pub async fn get_device_defaults(
    State(_state): State<ServerState>,
) -> HandlerResult<serde_json::Value> {
    use neomind_storage::SettingsStore;

    let settings_store = SettingsStore::open_default()
        .map_err(|e| ErrorResponse::internal(format!("Failed to open settings store: {}", e)))?;
    let config = settings_store.get_device_defaults();

    ok(json!({
        "default_offline_timeout_secs": config.default_offline_timeout_secs,
        "auto_onboard_enabled": config.auto_onboard_enabled,
    }))
}

/// Update device defaults. offline_timeout is live; auto_onboard applies on next restart.
#[utoipa::path(
    put,
    path = "/api/settings/device",
    tag = "settings",
    request_body = DeviceDefaultsRequest,
    responses(
        (status = 200, description = "Device defaults saved"),
    )
)]
pub async fn update_device_defaults(
    State(_state): State<ServerState>,
    Json(req): Json<DeviceDefaultsRequest>,
) -> HandlerResult<serde_json::Value> {
    use neomind_storage::SettingsStore;

    let config = neomind_storage::DeviceDefaults {
        default_offline_timeout_secs: req.default_offline_timeout_secs.max(10),
        auto_onboard_enabled: req.auto_onboard_enabled,
    };

    let settings_store = SettingsStore::open_default()
        .map_err(|e| ErrorResponse::internal(format!("Failed to open settings store: {}", e)))?;
    settings_store
        .save_device_defaults(&config)
        .map_err(|e| ErrorResponse::internal(format!("Failed to save device defaults: {}", e)))?;

    tracing::info!(
        offline_timeout = config.default_offline_timeout_secs,
        auto_onboard = config.auto_onboard_enabled,
        "Device defaults updated"
    );

    ok(json!({
        "default_offline_timeout_secs": config.default_offline_timeout_secs,
        "auto_onboard_enabled": config.auto_onboard_enabled,
    }))
}

/// Manually trigger a retention cleanup.
#[utoipa::path(
    post,
    path = "/api/settings/retention/cleanup",
    tag = "settings",
    responses(
        (status = 200, description = "Retention purge executed now"),
    )
)]
pub async fn trigger_retention_cleanup(
    State(_state): State<ServerState>,
) -> HandlerResult<serde_json::Value> {
    use neomind_storage::{SettingsStore, TimeSeriesStore};

    let settings_store = SettingsStore::open_default()
        .map_err(|e| ErrorResponse::internal(format!("Failed to open settings store: {}", e)))?;

    let config = settings_store.get_retention_config();
    let policy = config.to_retention_policy();

    let ts_store = TimeSeriesStore::open(neomind_core::paths::store_path("telemetry.redb"))
        .map_err(|e| ErrorResponse::internal(format!("Failed to open telemetry store: {}", e)))?;

    // Apply the policy synchronously (cheap) so the config is live before
    // we trigger cleanup.
    ts_store.set_retention_policy(policy).await;

    // Spawn the actual cleanup in the background so the HTTP request
    // doesn't block on what could be minutes of deletion work (large
    // backlogs with millions of expired points). The in-progress flag
    // on TimeSeriesStore dedupes against the hourly background task.
    let ts_store_clone = ts_store.clone();
    tokio::spawn(async move {
        match ts_store_clone.apply_retention().await {
            Ok(result) => {
                if result.points_removed > 0 {
                    tracing::info!(
                        points_removed = result.points_removed,
                        metrics_cleaned = result.metrics_cleaned.len(),
                        "Manual retention cleanup completed (background)"
                    );
                }
            }
            Err(e) => {
                tracing::warn!(error = %e, "Manual retention cleanup failed (background)");
            }
        }
    });

    ok(json!({
        "triggered": true,
        "message": "Retention cleanup scheduled in background",
    }))
}

fn default_req_system_metrics_retention() -> Option<u64> {
    Some(336)
}

/// Request body for updating retention configuration.
#[derive(utoipa::ToSchema, serde::Deserialize)]
pub struct RetentionConfigRequest {
    pub enabled: bool,
    pub interval_hours: u64,
    pub default_retention: Option<u64>,
    pub image_retention: Option<u64>,
    /// Chat-session retention in hours (None = keep forever).
    pub session_retention_hours: Option<u64>,
    /// System metrics retention in hours (Some(0) = disable persistence, None = keep forever, default 336 = 14d).
    #[serde(default = "default_req_system_metrics_retention")]
    pub system_metrics_retention: Option<u64>,
}

/// Trigger an immediate data-directory backup (admin only).
///
/// Copies every `*.redb` + secret file into `data/backups/backup-<ts>/`,
/// verifies each copied database opens (redb crash-recovery check), and
/// prunes old backups down to the retention limit. The periodic scheduler
/// (`NEOMIND_BACKUP_INTERVAL_SECS`, default 24h) calls the same path.
#[utoipa::path(
    post,
    path = "/api/settings/backup",
    tag = "backups",
    responses(
        (status = 200, description = "Backup archive created (admin only)"),
    )
)]
pub async fn create_backup_handler(
    State(state): State<ServerState>,
    axum::extract::Extension(admin): axum::extract::Extension<crate::auth_users::SessionInfo>,
) -> HandlerResult<serde_json::Value> {
    if admin.role != crate::auth_users::UserRole::Admin {
        return Err(ErrorResponse::forbidden("Admin access required"));
    }

    let data_dir = state.data_dir.clone();
    // Retention from the saved schedule config (UI); env seeds the default.
    // Settings path follows the SAME data dir being backed up (the
    // hardcoded "data/settings.redb" split config-read from backup-target
    // when NEOMIND_DATA_DIR points elsewhere — pre-release audit finding).
    let keep: usize = neomind_storage::SettingsStore::open(state.data_dir.join("settings.redb"))
        .ok()
        .and_then(|s| s.load_backup_config().ok().flatten())
        .unwrap_or_else(neomind_storage::settings::BackupConfig::from_env_or_default)
        .keep;

    let result = tokio::task::spawn_blocking(move || {
        let manifest =
            neomind_storage::backup::create_backup(&data_dir, env!("CARGO_PKG_VERSION"))?;
        let pruned = neomind_storage::backup::prune_backups(&data_dir, keep);
        Ok::<_, neomind_storage::backup::BackupError>((manifest, pruned))
    })
    .await
    .map_err(|e| ErrorResponse::internal(format!("Backup task failed: {}", e)))?
    .map_err(|e| ErrorResponse::internal(format!("Backup failed: {}", e)))?;

    let (manifest, pruned) = result;
    tracing::info!(
        admin = %admin.username,
        id = %manifest.id,
        pruned,
        "Manual backup triggered"
    );

    ok(json!({
        "id": manifest.id,
        "created_at": manifest.created_at,
        "total_bytes": manifest.total_bytes,
        "files": manifest.files,
        "pruned_old_backups": pruned,
    }))
}

/// List existing backups (admin only), newest first.
///
/// Restoring is deliberately manual: stop the server, copy the files from
/// `data/backups/<id>/` back into the data dir, start the server.
#[utoipa::path(
    get,
    path = "/api/settings/backups",
    tag = "backups",
    responses(
        (status = 200, description = "Backup archive listing"),
    )
)]
pub async fn list_backups_handler(
    State(state): State<ServerState>,
    axum::extract::Extension(admin): axum::extract::Extension<crate::auth_users::SessionInfo>,
) -> HandlerResult<serde_json::Value> {
    if admin.role != crate::auth_users::UserRole::Admin {
        return Err(ErrorResponse::forbidden("Admin access required"));
    }

    let backups = neomind_storage::backup::list_backups(&state.data_dir);
    ok(json!({ "backups": backups }))
}

/// Backup schedule configuration (Settings → Preferences in the web UI).
/// The scheduler and the manual admin trigger both read this; env vars only
/// seed the default until something is saved here.
#[derive(utoipa::ToSchema, Debug, serde::Deserialize)]
pub struct BackupConfigRequest {
    pub enabled: bool,
    pub interval_secs: u64,
    pub keep: usize,
}

/// Get the effective backup schedule configuration.
#[utoipa::path(
    get,
    path = "/api/settings/backup-config",
    tag = "settings",
    responses(
        (status = 200, description = "Scheduled-backup configuration"),
    )
)]
pub async fn get_backup_config(
    State(_state): State<ServerState>,
) -> HandlerResult<serde_json::Value> {
    use neomind_storage::SettingsStore;

    let settings_store = SettingsStore::open_default()
        .map_err(|e| ErrorResponse::internal(format!("Failed to open settings store: {}", e)))?;
    let config = settings_store
        .load_backup_config()
        .ok()
        .flatten()
        .unwrap_or_else(neomind_storage::settings::BackupConfig::from_env_or_default);

    ok(json!({
        "enabled": config.enabled,
        "interval_secs": config.interval_secs,
        "keep": config.keep,
    }))
}

/// Update the backup schedule configuration (takes effect within a minute —
/// the scheduler re-reads this every tick).
#[utoipa::path(
    put,
    path = "/api/settings/backup-config",
    tag = "settings",
    request_body = BackupConfigRequest,
    responses(
        (status = 200, description = "Backup schedule saved"),
    )
)]
pub async fn update_backup_config(
    State(_state): State<ServerState>,
    Json(req): Json<BackupConfigRequest>,
) -> HandlerResult<serde_json::Value> {
    use neomind_storage::SettingsStore;

    if req.interval_secs < 300 {
        return Err(ErrorResponse::bad_request(
            "interval_secs must be at least 300 (5 minutes)",
        ));
    }
    if !(1..=50).contains(&req.keep) {
        return Err(ErrorResponse::bad_request("keep must be between 1 and 50"));
    }

    let settings_store = SettingsStore::open_default()
        .map_err(|e| ErrorResponse::internal(format!("Failed to open settings store: {}", e)))?;
    let config = neomind_storage::settings::BackupConfig {
        enabled: req.enabled,
        interval_secs: req.interval_secs,
        keep: req.keep,
    };
    settings_store
        .save_backup_config(&config)
        .map_err(|e| ErrorResponse::internal(format!("Failed to save backup config: {}", e)))?;

    tracing::info!(
        enabled = config.enabled,
        interval_secs = config.interval_secs,
        keep = config.keep,
        "Backup schedule updated"
    );

    ok(json!({
        "enabled": config.enabled,
        "interval_secs": config.interval_secs,
        "keep": config.keep,
    }))
}

/// GET /api/settings/market (admin): effective extension-marketplace source.
#[utoipa::path(
    get,
    path = "/api/settings/market",
    tag = "settings",
    responses(
        (status = 200, description = "Extension marketplace source URL"),
    )
)]
pub async fn get_market_source_handler(
    State(_state): State<ServerState>,
    axum::extract::Extension(admin): axum::extract::Extension<crate::auth_users::SessionInfo>,
) -> HandlerResult<serde_json::Value> {
    if admin.role != crate::auth_users::UserRole::Admin {
        return Err(ErrorResponse::forbidden("Admin access required"));
    }

    use neomind_storage::SettingsStore;
    let saved = SettingsStore::open_default()
        .ok()
        .and_then(|s| s.load("extension_market_url").ok().flatten());

    ok(json!({
        "market_url": crate::handlers::extensions::extension_market_base_url(),
        "saved_url": saved,
        "default_url": "https://raw.githubusercontent.com/camthink-ai/NeoMind-Extensions",
    }))
}

/// PUT /api/settings/market (admin): set or reset the marketplace source.
///
/// An empty body value resets to the default chain (env > built-in). Mirror
/// URLs follow the component-market shape, e.g.
/// `https://ghfast.top/https://raw.githubusercontent.com/camthink-ai/...`.
/// NOTE the trust boundary: after switching, sha256 verification checks the
/// MIRROR's artifacts, not the upstream ones.
#[derive(utoipa::ToSchema, Debug, serde::Deserialize)]
pub struct MarketSourceRequest {
    /// Empty string = reset to default.
    pub market_url: String,
}

#[utoipa::path(
    put,
    path = "/api/settings/market",
    tag = "settings",
    request_body = MarketSourceRequest,
    responses(
        (status = 200, description = "Marketplace source saved"),
    )
)]
pub async fn update_market_source_handler(
    State(_state): State<ServerState>,
    axum::extract::Extension(admin): axum::extract::Extension<crate::auth_users::SessionInfo>,
    Json(req): Json<MarketSourceRequest>,
) -> HandlerResult<serde_json::Value> {
    if admin.role != crate::auth_users::UserRole::Admin {
        return Err(ErrorResponse::forbidden("Admin access required"));
    }

    use neomind_storage::SettingsStore;
    let store = SettingsStore::open_default()
        .map_err(|e| ErrorResponse::internal(format!("Failed to open settings store: {}", e)))?;

    let trimmed = req.market_url.trim().trim_end_matches('/').to_string();
    if trimmed.is_empty() {
        // Reset: drop the saved override entirely.
        let _ = store.save("extension_market_url", "");
        tracing::info!(admin = %admin.username, "Extension marketplace source reset to default");
        return ok(json!({
            "market_url": crate::handlers::extensions::extension_market_base_url(),
            "saved_url": serde_json::Value::Null,
        }));
    }
    if !trimmed.starts_with("https://") && !trimmed.starts_with("http://") {
        return Err(ErrorResponse::bad_request(
            "market_url must be an http(s) URL",
        ));
    }

    // Validate against SSRF rules (blocks loopback/private/link-local/CGNAT
    // targets unless NEOMIND_ALLOW_PRIVATE_MARKET=true).
    crate::handlers::extensions::validate_market_url(&trimmed).await?;

    store
        .save("extension_market_url", &trimmed)
        .map_err(|e| ErrorResponse::internal(format!("Failed to save market source: {}", e)))?;
    tracing::info!(admin = %admin.username, url = %trimmed, "Extension marketplace source updated");

    ok(json!({
        "market_url": trimmed,
        "saved_url": trimmed,
    }))
}

// ---------------------------------------------------------------------------
// Builtin LLM download sources (mirror config, admin)
// ---------------------------------------------------------------------------

/// GET /api/settings/llm-sources (admin): the three builtin-LLM download
/// sources + whether each is a custom override. The default hosts are
/// unreachable from many networks (huggingface.co / raw.githubusercontent);
/// admins point them at mirrors (e.g. https://hf-mirror.com).
#[utoipa::path(
    get,
    path = "/api/settings/llm-sources",
    tag = "settings",
    responses(
        (status = 200, description = "Effective builtin-LLM download sources"),
    )
)]
pub async fn get_llm_sources_handler(
    State(_state): State<ServerState>,
    axum::extract::Extension(admin): axum::extract::Extension<crate::auth_users::SessionInfo>,
) -> HandlerResult<serde_json::Value> {
    if admin.role != crate::auth_users::UserRole::Admin {
        return Err(ErrorResponse::forbidden("Admin access required"));
    }
    let snap = crate::builtin_llm::sources::snapshot();
    ok(json!({
        "hf_base_url": snap.hf_base_url,
        "hf_custom": snap.hf_custom,
        "hf_default_url": crate::builtin_llm::sources::HF_BASE_DEFAULT,
        "catalog_url": snap.catalog_url,
        "catalog_custom": snap.catalog_custom,
        "catalog_default_url": crate::builtin_llm::catalog::CATALOG_URL,
        "runtime_channel_url": snap.runtime_channel_url,
        "runtime_channel_custom": snap.runtime_channel_custom,
        "runtime_channel_default_url": crate::builtin_llm::runtime_manager::RUNTIME_CHANNEL_URL,
        "last_download_error": crate::builtin_llm::runtime_manager::last_download_error(),
    }))
}

#[derive(utoipa::ToSchema, Debug, serde::Deserialize)]
pub struct LlmSourceRequest {
    /// One of: hf_base_url | catalog_url | runtime_channel_url.
    pub kind: String,
    /// The mirror URL — empty string resets to the default chain.
    pub url: String,
}

/// PUT /api/settings/llm-sources (admin): set or reset ONE builtin-LLM
/// download source. Applies to the next fetch/download. Trust boundary:
/// after switching, bytes come from the MIRROR — GGUF downloads still
/// SHA-verify against the catalog; the catalog/channel themselves are
/// trusted-by-URL exactly like the defaults.
#[utoipa::path(
    put,
    path = "/api/settings/llm-sources",
    tag = "settings",
    request_body = LlmSourceRequest,
    responses(
        (status = 200, description = "Source saved"),
    )
)]
pub async fn update_llm_sources_handler(
    State(_state): State<ServerState>,
    axum::extract::Extension(admin): axum::extract::Extension<crate::auth_users::SessionInfo>,
    Json(req): Json<LlmSourceRequest>,
) -> HandlerResult<serde_json::Value> {
    if admin.role != crate::auth_users::UserRole::Admin {
        return Err(ErrorResponse::forbidden("Admin access required"));
    }
    let effective = crate::builtin_llm::sources::set_override(&req.kind, &req.url)
        .map_err(ErrorResponse::bad_request)?;
    tracing::info!(admin = %admin.username, kind = %req.kind, url = %effective,
        "builtin llm download source updated");
    ok(json!({ "kind": req.kind, "url": effective }))
}

#[cfg(test)]
mod s2_4_tests {
    use super::*;
    use axum::http::StatusCode;

    fn non_admin_session() -> crate::auth_users::SessionInfo {
        crate::auth_users::SessionInfo {
            user_id: "u-non-admin".to_string(),
            username: "viewer".to_string(),
            role: crate::auth_users::UserRole::User,
            created_at: 0,
            expires_at: i64::MAX,
        }
    }

    #[tokio::test]
    async fn all_six_settings_admin_handlers_return_403_for_non_admin() {
        let state = ServerState::new_for_testing().await;
        let user = non_admin_session();

        let e1 =
            create_backup_handler(State(state.clone()), axum::extract::Extension(user.clone()))
                .await
                .expect_err("create_backup must reject non-admin");
        assert_eq!(e1.status, StatusCode::FORBIDDEN);

        let e2 = list_backups_handler(State(state.clone()), axum::extract::Extension(user.clone()))
            .await
            .expect_err("list_backups must reject non-admin");
        assert_eq!(e2.status, StatusCode::FORBIDDEN);

        let e3 =
            get_market_source_handler(State(state.clone()), axum::extract::Extension(user.clone()))
                .await
                .expect_err("get_market_source must reject non-admin");
        assert_eq!(e3.status, StatusCode::FORBIDDEN);

        let e4 = update_market_source_handler(
            State(state.clone()),
            axum::extract::Extension(user.clone()),
            Json(MarketSourceRequest {
                market_url: "https://example.com".to_string(),
            }),
        )
        .await
        .expect_err("update_market_source must reject non-admin");
        assert_eq!(e4.status, StatusCode::FORBIDDEN);

        let e5 =
            get_llm_sources_handler(State(state.clone()), axum::extract::Extension(user.clone()))
                .await
                .expect_err("get_llm_sources must reject non-admin");
        assert_eq!(e5.status, StatusCode::FORBIDDEN);

        let e6 = update_llm_sources_handler(
            State(state),
            axum::extract::Extension(user),
            Json(LlmSourceRequest {
                kind: "hf_base_url".to_string(),
                url: "https://example.com".to_string(),
            }),
        )
        .await
        .expect_err("update_llm_sources must reject non-admin");
        assert_eq!(e6.status, StatusCode::FORBIDDEN);
    }

    #[test]
    fn agent_defaults_partial_put_preserves_omitted_fields_and_clears_explicit_null() {
        let existing = neomind_storage::AgentDefaults {
            max_rounds: 20,
            execution_timeout_secs: 600,
            tool_concurrency: 6,
            default_temperature: 0.4,
            default_top_p: 0.85,
            default_thinking_enabled: Some(true),
            chat_history_depth: 40,
            chat_turn_timeout_secs: 900,
            summary_instance_id: Some("llm-summary-1".to_string()),
        };

        // Partial PUT sending only `max_rounds` must preserve all omitted fields.
        let req: AgentDefaultsRequest =
            serde_json::from_value(json!({ "max_rounds": 12 })).expect("partial deserialize");
        let patched = apply_agent_defaults_patch(&existing, req);
        assert_eq!(patched.max_rounds, 12);
        assert_eq!(patched.execution_timeout_secs, 600);
        assert_eq!(patched.tool_concurrency, 6);
        assert!((patched.default_temperature - 0.4).abs() < 1e-6);
        assert!((patched.default_top_p - 0.85).abs() < 1e-6);
        assert_eq!(patched.default_thinking_enabled, Some(true));
        assert_eq!(patched.chat_history_depth, 40);
        assert_eq!(patched.chat_turn_timeout_secs, 900);
        assert_eq!(
            patched.summary_instance_id.as_deref(),
            Some("llm-summary-1")
        );

        // Explicit null clears `summary_instance_id` without resetting other fields.
        let clear_req: AgentDefaultsRequest =
            serde_json::from_value(json!({ "summary_instance_id": null }))
                .expect("clear deserialize");
        let cleared = apply_agent_defaults_patch(&patched, clear_req);
        assert_eq!(cleared.max_rounds, 12);
        assert_eq!(cleared.execution_timeout_secs, 600);
        assert_eq!(cleared.summary_instance_id, None);
    }

    #[tokio::test]
    async fn update_market_source_rejects_private_ssrf_urls() {
        let state = ServerState::new_for_testing().await;
        let admin = crate::auth_users::SessionInfo {
            user_id: "u-admin".to_string(),
            username: "admin".to_string(),
            role: crate::auth_users::UserRole::Admin,
            created_at: 0,
            expires_at: i64::MAX,
        };

        for bad_url in [
            "http://127.0.0.1:9375/api",
            "http://169.254.169.254/latest/meta-data/",
            "http://10.0.0.1/market",
            "http://localhost:8080",
        ] {
            let err = update_market_source_handler(
                State(state.clone()),
                axum::extract::Extension(admin.clone()),
                Json(MarketSourceRequest {
                    market_url: bad_url.to_string(),
                }),
            )
            .await
            .expect_err(&format!("must reject private URL: {bad_url}"));
            assert_eq!(err.status, StatusCode::BAD_REQUEST);
        }
    }
}

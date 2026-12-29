//! LLM generation handler for one-shot LLM requests.
//! Used for features like AI-assisted MDL generation.

use axum::{Json, extract::State};
use serde_json::json;

use super::{
    ServerState,
    common::{HandlerResult, ok},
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
        Message,
        llm::backend::{GenerationParams, LlmInput, LlmRuntime},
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
            json_schema: None,
            cache_prompt: Some(false),
            reasoning_budget: None,
            grammar: None,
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
    State(state): State<ServerState>,
) -> HandlerResult<serde_json::Value> {
    use neomind_storage::SettingsStore;

    let settings_store = SettingsStore::open(state.data_dir.join("settings.redb"))
        .map_err(|e| ErrorResponse::internal(format!("Failed to open settings store: {}", e)))?;

    let config = settings_store.get_retention_config();
    let data_dir = state.data_dir.clone();
    let images_dir = neomind_core::paths::images_dir_for(&data_dir);
    let min_free_disk_percent = config.min_free_disk_percent;

    state.devices.telemetry.wait_for_storage_load().await;
    let ts_store = state.devices.telemetry.inner_store();
    let (storage, images_storage, disk, images_disk) = tokio::task::spawn_blocking(move || {
        let storage = ts_store.storage_stats();
        let images_storage =
            crate::server::image_cleanup::compute_images_storage_stats(&images_dir);
        let disk = crate::server::storage_guard::probe_partition_for_path(
            &data_dir,
            min_free_disk_percent,
        );
        let images_disk = crate::server::storage_guard::probe_partition_for_path(
            &images_dir,
            min_free_disk_percent,
        );
        (storage, images_storage, disk, images_disk)
    })
    .await
    .unwrap_or_default();

    ok(json!({
        "enabled": config.enabled,
        "interval_hours": config.interval_hours,
        "default_retention": config.default_retention,
        "image_retention": config.image_retention,
        "session_retention_hours": config.session_retention_hours,
        "system_metrics_retention": config.system_metrics_retention,
        "max_images_mb": config.max_images_mb,
        "max_telemetry_mb": config.max_telemetry_mb,
        "min_free_disk_percent": config.min_free_disk_percent,
        "storage": storage,
        "images_storage": images_storage,
        "disk": disk,
        "images_disk": images_disk,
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

    // Validate quota and watermark values
    if matches!(req.max_images_mb, Some(Some(0))) {
        return Err(ErrorResponse::bad_request(
            "max_images_mb must be greater than 0 or null",
        ));
    }
    if matches!(req.max_telemetry_mb, Some(Some(0))) {
        return Err(ErrorResponse::bad_request(
            "max_telemetry_mb must be greater than 0 or null",
        ));
    }
    if let Some(Some(pct)) = req.min_free_disk_percent
        && !(1..=50).contains(&pct)
    {
        return Err(ErrorResponse::bad_request(
            "min_free_disk_percent must be between 1 and 50 or null",
        ));
    }

    let settings_store = SettingsStore::open(state.data_dir.join("settings.redb"))
        .map_err(|e| ErrorResponse::internal(format!("Failed to open settings store: {}", e)))?;
    let existing = settings_store.get_retention_config();

    let config = neomind_storage::settings::RetentionConfig {
        enabled: req.enabled,
        interval_hours: req.interval_hours,
        default_retention: req.default_retention,
        image_retention: req.image_retention,
        session_retention_hours: req.session_retention_hours,
        system_metrics_retention: req.system_metrics_retention,
        max_images_mb: req.max_images_mb.unwrap_or(existing.max_images_mb),
        max_telemetry_mb: req.max_telemetry_mb.unwrap_or(existing.max_telemetry_mb),
        min_free_disk_percent: req
            .min_free_disk_percent
            .unwrap_or(existing.min_free_disk_percent),
    };

    settings_store
        .save_retention_config(&config)
        .map_err(|e| ErrorResponse::internal(format!("Failed to save retention config: {}", e)))?;

    let effective_policy = config.to_retention_policy();
    state
        .system_metrics
        .set_persistence_enabled(effective_policy.system_metrics_retention_hours != Some(0));

    state.devices.telemetry.wait_for_storage_load().await;
    state
        .devices
        .telemetry
        .inner_store()
        .set_retention_policy(effective_policy)
        .await;

    tracing::info!(
        enabled = config.enabled,
        interval_h = config.interval_hours,
        default_h = ?config.default_retention,
        image_h = ?config.image_retention,
        session_h = ?config.session_retention_hours,
        system_metrics_h = ?config.system_metrics_retention,
        max_images_mb = ?config.max_images_mb,
        max_telemetry_mb = ?config.max_telemetry_mb,
        min_free_disk_percent = ?config.min_free_disk_percent,
        "Retention configuration updated"
    );

    ok(json!({
        "enabled": config.enabled,
        "interval_hours": config.interval_hours,
        "default_retention": config.default_retention,
        "image_retention": config.image_retention,
        "session_retention_hours": config.session_retention_hours,
        "system_metrics_retention": config.system_metrics_retention,
        "max_images_mb": config.max_images_mb,
        "max_telemetry_mb": config.max_telemetry_mb,
        "min_free_disk_percent": config.min_free_disk_percent,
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
    /// Outer None = field not sent, keep existing; Some(None) = auto (follow
    /// model default); Some(Some(bool)) = explicit override.
    #[serde(default, deserialize_with = "double_option")]
    pub default_thinking_enabled: Option<Option<bool>>,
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
        default_thinking_enabled: req
            .default_thinking_enabled
            .unwrap_or(existing.default_thinking_enabled),
        chat_history_depth: req
            .chat_history_depth
            .map(|d| d.clamp(5, 200))
            .unwrap_or(existing.chat_history_depth),
        chat_turn_timeout_secs: req
            .chat_turn_timeout_secs
            .map(|s| s.clamp(60, 7200))
            .unwrap_or(existing.chat_turn_timeout_secs),
        summary_instance_id: neomind_core::builtin_llm::manifest::normalize_builtin_instance_id_opt(
            req.summary_instance_id
                .unwrap_or_else(|| existing.summary_instance_id.clone()),
        ),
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
        "summary_instance_id": config.summary_instance_id,
    }))
}

#[derive(utoipa::ToSchema, Debug, serde::Deserialize)]
pub struct DeviceDefaultsRequest {
    #[serde(default)]
    pub default_offline_timeout_secs: Option<u64>,
    #[serde(default)]
    pub auto_onboard_enabled: Option<bool>,
}

/// Apply a partial [`DeviceDefaultsRequest`] onto existing defaults, preserving
/// omitted fields (including auto-onboard tuning fields) and clamping timeout.
fn apply_device_defaults_patch(
    existing: &neomind_storage::DeviceDefaults,
    req: DeviceDefaultsRequest,
) -> neomind_storage::DeviceDefaults {
    neomind_storage::DeviceDefaults {
        default_offline_timeout_secs: req
            .default_offline_timeout_secs
            .map(|v| v.max(10))
            .unwrap_or(existing.default_offline_timeout_secs),
        auto_onboard_enabled: req
            .auto_onboard_enabled
            .unwrap_or(existing.auto_onboard_enabled),
        auto_onboard_max_samples: existing.auto_onboard_max_samples,
        auto_onboard_draft_retention_secs: existing.auto_onboard_draft_retention_secs,
    }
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

/// Update device defaults. Applies live to offline fallback and initialized AutoOnboardManager.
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
    State(state): State<ServerState>,
    Json(req): Json<DeviceDefaultsRequest>,
) -> HandlerResult<serde_json::Value> {
    use neomind_storage::SettingsStore;

    let settings_store = SettingsStore::open_default()
        .map_err(|e| ErrorResponse::internal(format!("Failed to open settings store: {}", e)))?;
    let existing = settings_store.get_device_defaults();
    let sync_auto_onboard = req.auto_onboard_enabled.is_some();
    let config = apply_device_defaults_patch(&existing, req);

    settings_store
        .save_device_defaults(&config)
        .map_err(|e| ErrorResponse::internal(format!("Failed to save device defaults: {}", e)))?;

    if sync_auto_onboard
        && let Some(mgr) = state.auto_onboard_manager.read().await.as_ref().cloned()
    {
        let mut mgr_cfg = mgr.get_config().await;
        mgr_cfg.enabled = config.auto_onboard_enabled;
        mgr.update_config(mgr_cfg).await;
    }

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
    State(state): State<ServerState>,
) -> HandlerResult<serde_json::Value> {
    use neomind_storage::SettingsStore;

    let settings_store = SettingsStore::open(state.data_dir.join("settings.redb"))
        .map_err(|e| ErrorResponse::internal(format!("Failed to open settings store: {}", e)))?;

    let config = settings_store.get_retention_config();
    let policy = config.to_retention_policy();

    state.devices.telemetry.wait_for_storage_load().await;
    let ts_store = state.devices.telemetry.inner_store();

    // Apply the policy synchronously (cheap) so the config is live before
    // we trigger cleanup.
    ts_store.set_retention_policy(policy).await;

    // Spawn the actual cleanup in the background so the HTTP request
    // doesn't block on what could be minutes of deletion work (large
    // backlogs with millions of expired points). The in-progress flag
    // on TimeSeriesStore dedupes against the hourly background task.
    let ts_store_clone = ts_store.clone();
    let data_dir = state.data_dir.clone();
    let images_dir = neomind_core::paths::images_dir_for(&data_dir);
    let session_store = state.agents.session_manager.session_store();
    let agent_store = state.agents.agent_store.clone();
    tokio::spawn(async move {
        let summary = crate::server::storage_guard::run_storage_cleanup_cycle(
            &data_dir,
            &images_dir,
            &config,
            &ts_store_clone,
            &session_store,
            &agent_store,
            true,
        )
        .await;
        if summary.points_removed > 0
            || summary.images_deleted > 0
            || summary.telemetry_shards_dropped > 0
        {
            tracing::info!(
                points_removed = summary.points_removed,
                telemetry_shards_dropped = summary.telemetry_shards_dropped,
                images_deleted = summary.images_deleted,
                watermark_triggered = summary.watermark_triggered,
                "Manual retention cleanup completed (background)"
            );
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
    /// Maximum images directory size in MiB. Omit to preserve existing; null clears cap.
    #[serde(default, deserialize_with = "double_option")]
    #[schema(value_type = Option<u64>)]
    pub max_images_mb: Option<Option<u64>>,
    /// Maximum telemetry storage size in MiB. Omit to preserve existing; null clears cap.
    #[serde(default, deserialize_with = "double_option")]
    #[schema(value_type = Option<u64>)]
    pub max_telemetry_mb: Option<Option<u64>>,
    /// Minimum free disk space percentage watermark (1..=50). Omit to preserve existing; null disables.
    #[serde(default, deserialize_with = "double_option")]
    #[schema(value_type = Option<u8>)]
    pub min_free_disk_percent: Option<Option<u8>>,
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
    let backup_cfg = neomind_storage::SettingsStore::open(state.data_dir.join("settings.redb"))
        .ok()
        .and_then(|s| s.load_backup_config().ok().flatten())
        .unwrap_or_else(neomind_storage::settings::BackupConfig::from_env_or_default);
    let keep: usize = backup_cfg.keep;
    let include_telemetry = backup_cfg.include_telemetry;

    let result = tokio::task::spawn_blocking(move || {
        let manifest = neomind_storage::backup::create_backup_with_options(
            &data_dir,
            env!("CARGO_PKG_VERSION"),
            neomind_storage::backup::BackupOptions { include_telemetry },
        )?;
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
    #[serde(default)]
    pub include_telemetry: Option<bool>,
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
    State(state): State<ServerState>,
) -> HandlerResult<serde_json::Value> {
    use neomind_storage::SettingsStore;

    let settings_store = SettingsStore::open(state.data_dir.join("settings.redb"))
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
        "include_telemetry": config.include_telemetry,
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
    State(state): State<ServerState>,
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

    let settings_store = SettingsStore::open(state.data_dir.join("settings.redb"))
        .map_err(|e| ErrorResponse::internal(format!("Failed to open settings store: {}", e)))?;
    let existing = settings_store
        .load_backup_config()
        .ok()
        .flatten()
        .unwrap_or_else(neomind_storage::settings::BackupConfig::from_env_or_default);
    let config = neomind_storage::settings::BackupConfig {
        enabled: req.enabled,
        interval_secs: req.interval_secs,
        keep: req.keep,
        include_telemetry: req.include_telemetry.unwrap_or(existing.include_telemetry),
    };
    settings_store
        .save_backup_config(&config)
        .map_err(|e| ErrorResponse::internal(format!("Failed to save backup config: {}", e)))?;

    tracing::info!(
        enabled = config.enabled,
        interval_secs = config.interval_secs,
        keep = config.keep,
        include_telemetry = config.include_telemetry,
        "Backup schedule updated"
    );

    ok(json!({
        "enabled": config.enabled,
        "interval_secs": config.interval_secs,
        "keep": config.keep,
        "include_telemetry": config.include_telemetry,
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
        "default_url": crate::handlers::extensions::DEFAULT_EXTENSION_MARKET_BASE_URL,
        "presets": crate::handlers::extensions::extension_market_presets(),
    }))
}

/// PUT /api/settings/market (admin): set or reset the marketplace source.
///
/// An empty body value resets to the default chain (env > built-in). Mirror
/// URLs follow the component-market shape, e.g.
/// `https://ghfast.top/https://raw.githubusercontent.com/camthink-ai/...`.
/// NOTE the trust boundary: after switching, sha256 verification checks the
/// MIRROR's artifacts, not the upstream ones.
#[derive(utoipa::ToSchema, Debug, Default, serde::Deserialize)]
pub struct MarketSourceRequest {
    /// Empty string = reset to default.
    pub market_url: String,
    /// Optional escape hatch to save without live reachability verification
    /// (e.g., offline / pre-staging setup). Syntax and SSRF checks still apply.
    #[serde(default)]
    pub skip_verify: bool,
}

#[derive(utoipa::ToSchema, Debug, Default, serde::Deserialize)]
pub struct MarketSourceTestRequest {
    /// Optional URL to test; omitted/empty probes the currently effective market source.
    #[serde(default)]
    pub market_url: Option<String>,
}

/// POST /api/settings/market/test (admin): probe a marketplace root URL.
#[utoipa::path(
    post,
    path = "/api/settings/market/test",
    tag = "settings",
    request_body = MarketSourceTestRequest,
    responses(
        (status = 200, description = "Marketplace source probe result"),
    )
)]
pub async fn test_market_source_handler(
    State(_state): State<ServerState>,
    axum::extract::Extension(admin): axum::extract::Extension<crate::auth_users::SessionInfo>,
    req: Option<Json<MarketSourceTestRequest>>,
) -> HandlerResult<serde_json::Value> {
    if admin.role != crate::auth_users::UserRole::Admin {
        return Err(ErrorResponse::forbidden("Admin access required"));
    }

    let target = req
        .and_then(|Json(r)| r.market_url)
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(crate::handlers::extensions::extension_market_base_url);

    let report = crate::handlers::extensions::probe_market_source(&target).await;
    let payload = serde_json::to_value(report)
        .map_err(|e| ErrorResponse::internal(format!("Failed to serialize probe report: {}", e)))?;
    ok(payload)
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
    let open_store = || {
        SettingsStore::open_default()
            .map_err(|e| ErrorResponse::internal(format!("Failed to open settings store: {}", e)))
    };

    let raw_trimmed = req.market_url.trim().trim_end_matches('/');
    if raw_trimmed.is_empty() {
        let store = open_store()?;
        // Reset: drop the saved override entirely.
        let _ = store.save("extension_market_url", "");
        tracing::info!(admin = %admin.username, "Extension marketplace source reset to default");
        return ok(json!({
            "market_url": crate::handlers::extensions::extension_market_base_url(),
            "saved_url": serde_json::Value::Null,
        }));
    }
    let trimmed =
        crate::handlers::extensions::normalize_market_url(raw_trimmed).ok_or_else(|| {
            ErrorResponse::bad_request("market_url must be a valid http:// or https:// URL")
        })?;

    // Validate against SSRF rules (blocks loopback/private/link-local/CGNAT
    // targets unless NEOMIND_ALLOW_PRIVATE_MARKET=true). When !skip_verify,
    // probe_market_source performs full DNS/SSRF validation across all hops.
    if !req.skip_verify {
        let probe = crate::handlers::extensions::probe_market_source(&trimmed).await;
        if !probe.ok {
            return match probe.error_code.as_deref() {
                Some("ssrf_blocked") => Err(ErrorResponse::new(
                    "MARKET_SSRF_BLOCKED",
                    probe.message,
                    axum::http::StatusCode::BAD_REQUEST,
                )),
                Some("invalid_url") => Err(ErrorResponse::bad_request(probe.message)),
                _ => Err(ErrorResponse::new(
                    "MARKET_PROBE_FAILED",
                    probe.message,
                    axum::http::StatusCode::BAD_REQUEST,
                )
                .with_hint(
                    "Verify the URL points to a valid NeoMind extension registry root (e.g. https://host/public), or pass skip_verify: true to save anyway.",
                )),
            };
        }

        let store = open_store()?;
        store
            .save("extension_market_url", &trimmed)
            .map_err(|e| ErrorResponse::internal(format!("Failed to save market source: {}", e)))?;
        let redacted_url = crate::handlers::extensions::redact_market_url(&trimmed);
        tracing::info!(
            admin = %admin.username,
            url = %redacted_url,
            extension_count = ?probe.extension_count,
            "Extension marketplace source verified and updated"
        );

        return ok(json!({
            "market_url": trimmed,
            "saved_url": trimmed,
            "verified": true,
            "extension_count": probe.extension_count,
            "latency_ms": probe.latency_ms,
        }));
    }

    crate::handlers::extensions::validate_market_url(&trimmed).await?;

    let store = open_store()?;
    store
        .save("extension_market_url", &trimmed)
        .map_err(|e| ErrorResponse::internal(format!("Failed to save market source: {}", e)))?;
    let redacted_url = crate::handlers::extensions::redact_market_url(&trimmed);
    tracing::info!(
        admin = %admin.username,
        url = %redacted_url,
        "Extension marketplace source updated without verification"
    );

    ok(json!({
        "market_url": trimmed,
        "saved_url": trimmed,
        "verified": false,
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

// ---------------------------------------------------------------------------
// Web search configuration (admin)
// ---------------------------------------------------------------------------

#[derive(utoipa::ToSchema, Debug, serde::Deserialize)]
pub struct WebSearchConfigRequest {
    /// "auto" | "searxng" | "bocha" | "tavily" | "brave" | "disabled"
    pub provider: String,
    /// Self-hosted SearXNG base URL (empty string clears).
    pub searxng_url: Option<String>,
    /// None = keep existing, Some("") = clear, Some(val) = set new key.
    pub bocha_api_key: Option<String>,
    /// None = keep existing, Some("") = clear, Some(val) = set new key.
    pub tavily_api_key: Option<String>,
    /// None = keep existing, Some("") = clear, Some(val) = set new key.
    pub brave_api_key: Option<String>,
}

#[derive(utoipa::ToSchema, Debug, Default, serde::Deserialize)]
pub struct WebSearchTestRequest {
    /// Optional query string (defaults to "NeoMind").
    pub query: Option<String>,
    /// Optional unsaved draft provider for non-destructive connectivity testing.
    #[serde(default)]
    pub provider: Option<String>,
    /// Optional unsaved SearXNG base URL override ("" = clear).
    #[serde(default)]
    pub searxng_url: Option<String>,
    /// Optional unsaved Bocha API key override (None = keep saved, "" = clear).
    #[serde(default)]
    pub bocha_api_key: Option<String>,
    /// Optional unsaved Tavily API key override (None = keep saved, "" = clear).
    #[serde(default)]
    pub tavily_api_key: Option<String>,
    /// Optional unsaved Brave API key override (None = keep saved, "" = clear).
    #[serde(default)]
    pub brave_api_key: Option<String>,
}

fn mask_key_hint(key: &Option<String>) -> Option<String> {
    let trimmed = key.as_deref().map(str::trim).filter(|s| !s.is_empty())?;
    let chars: Vec<char> = trimmed.chars().collect();
    if chars.len() <= 4 {
        Some("••••".to_string())
    } else {
        let tail: String = chars[chars.len() - 4..].iter().collect();
        Some(format!("••••{tail}"))
    }
}

fn web_search_config_response(cfg: &neomind_storage::WebSearchConfig) -> serde_json::Value {
    let bocha_hint = mask_key_hint(&cfg.bocha_api_key);
    let tavily_hint = mask_key_hint(&cfg.tavily_api_key);
    let brave_hint = mask_key_hint(&cfg.brave_api_key);
    json!({
        "provider": cfg.provider,
        "searxng_url": cfg.searxng_url,
        "has_bocha_key": bocha_hint.is_some(),
        "bocha_key_hint": bocha_hint,
        "has_tavily_key": tavily_hint.is_some(),
        "tavily_key_hint": tavily_hint,
        "has_brave_key": brave_hint.is_some(),
        "brave_key_hint": brave_hint,
    })
}

fn patch_optional_secret(current: Option<String>, incoming: Option<String>) -> Option<String> {
    match incoming {
        None => current,
        Some(v) => {
            let trimmed = v.trim().to_string();
            if trimmed.is_empty() {
                None
            } else {
                Some(trimmed)
            }
        }
    }
}

/// GET /api/settings/web-search (admin): current web search provider configuration (API keys masked).
#[utoipa::path(
    get,
    path = "/api/settings/web-search",
    tag = "settings",
    responses(
        (status = 200, description = "Web search configuration (masked keys)"),
    )
)]
pub async fn get_web_search_config(
    State(state): State<ServerState>,
    axum::extract::Extension(admin): axum::extract::Extension<crate::auth_users::SessionInfo>,
) -> HandlerResult<serde_json::Value> {
    if admin.role != crate::auth_users::UserRole::Admin {
        return Err(ErrorResponse::forbidden("Admin access required"));
    }

    let cfg = neomind_storage::SettingsStore::open(state.data_dir.join("settings.redb"))
        .ok()
        .and_then(|s| s.load_web_search_config().ok().flatten())
        .unwrap_or_else(|| {
            state
                .web_search_config
                .read()
                .unwrap_or_else(|e| e.into_inner())
                .clone()
        });
    ok(web_search_config_response(&cfg))
}

/// PUT /api/settings/web-search (admin): update web search provider and encrypted API keys.
#[utoipa::path(
    put,
    path = "/api/settings/web-search",
    tag = "settings",
    request_body = WebSearchConfigRequest,
    responses(
        (status = 200, description = "Web search configuration updated"),
    )
)]
pub async fn update_web_search_config(
    State(state): State<ServerState>,
    axum::extract::Extension(admin): axum::extract::Extension<crate::auth_users::SessionInfo>,
    Json(req): Json<WebSearchConfigRequest>,
) -> HandlerResult<serde_json::Value> {
    if admin.role != crate::auth_users::UserRole::Admin {
        return Err(ErrorResponse::forbidden("Admin access required"));
    }

    let provider = req.provider.trim().to_ascii_lowercase();
    if !matches!(
        provider.as_str(),
        "auto" | "searxng" | "bocha" | "tavily" | "brave" | "disabled"
    ) {
        return Err(ErrorResponse::bad_request(
            "provider must be one of: auto, searxng, bocha, tavily, brave, disabled",
        ));
    }

    let settings_store = neomind_storage::SettingsStore::open(state.data_dir.join("settings.redb"))
        .map_err(|e| ErrorResponse::internal(format!("Failed to open settings store: {}", e)))?;

    let existing = settings_store
        .load_web_search_config()
        .ok()
        .flatten()
        .unwrap_or_else(|| {
            state
                .web_search_config
                .read()
                .unwrap_or_else(|e| e.into_inner())
                .clone()
        });

    let searxng_url = match req.searxng_url {
        None => existing.searxng_url,
        Some(raw) => {
            let trimmed = raw.trim().trim_end_matches('/').to_string();
            if trimmed.is_empty() {
                None
            } else {
                neomind_agent::toolkit::web_search::validate_searxng_url(&trimmed)
                    .map_err(ErrorResponse::bad_request)?;
                Some(trimmed)
            }
        }
    };

    let updated = neomind_storage::WebSearchConfig {
        provider,
        searxng_url,
        bocha_api_key: patch_optional_secret(existing.bocha_api_key, req.bocha_api_key),
        tavily_api_key: patch_optional_secret(existing.tavily_api_key, req.tavily_api_key),
        brave_api_key: patch_optional_secret(existing.brave_api_key, req.brave_api_key),
    };

    match updated.provider.as_str() {
        "searxng" if updated.searxng_url.is_none() => {
            return Err(ErrorResponse::bad_request(
                "searxng_url is required when provider is set to 'searxng'",
            ));
        }
        "bocha" if updated.bocha_api_key.is_none() => {
            return Err(ErrorResponse::bad_request(
                "bocha_api_key is required when provider is set to 'bocha'",
            ));
        }
        "tavily" if updated.tavily_api_key.is_none() => {
            return Err(ErrorResponse::bad_request(
                "tavily_api_key is required when provider is set to 'tavily'",
            ));
        }
        "brave" if updated.brave_api_key.is_none() => {
            return Err(ErrorResponse::bad_request(
                "brave_api_key is required when provider is set to 'brave'",
            ));
        }
        _ => {}
    }

    settings_store
        .save_web_search_config(&updated)
        .map_err(|e| ErrorResponse::internal(format!("Failed to save web search config: {}", e)))?;

    {
        let mut live = state
            .web_search_config
            .write()
            .unwrap_or_else(|e| e.into_inner());
        *live = updated.clone();
    }

    tracing::info!(
        admin = %admin.username,
        provider = %updated.provider,
        has_searxng = updated.searxng_url.is_some(),
        has_bocha = updated.bocha_api_key.is_some(),
        has_tavily = updated.tavily_api_key.is_some(),
        has_brave = updated.brave_api_key.is_some(),
        "Web search configuration updated"
    );

    ok(web_search_config_response(&updated))
}

/// POST /api/settings/web-search/test (admin): probe live search connectivity with saved settings.
#[utoipa::path(
    post,
    path = "/api/settings/web-search/test",
    tag = "settings",
    request_body = WebSearchTestRequest,
    responses(
        (status = 200, description = "Web search connectivity test result"),
    )
)]
pub async fn test_web_search_config(
    State(state): State<ServerState>,
    axum::extract::Extension(admin): axum::extract::Extension<crate::auth_users::SessionInfo>,
    Json(req): Json<WebSearchTestRequest>,
) -> HandlerResult<serde_json::Value> {
    if admin.role != crate::auth_users::UserRole::Admin {
        return Err(ErrorResponse::forbidden("Admin access required"));
    }

    let saved = neomind_storage::SettingsStore::open(state.data_dir.join("settings.redb"))
        .ok()
        .and_then(|s| s.load_web_search_config().ok().flatten())
        .unwrap_or_else(|| {
            state
                .web_search_config
                .read()
                .unwrap_or_else(|e| e.into_inner())
                .clone()
        });

    let provider = match req.provider {
        Some(p) => {
            let normalized = p.trim().to_ascii_lowercase();
            if !matches!(
                normalized.as_str(),
                "auto" | "searxng" | "bocha" | "tavily" | "brave" | "disabled"
            ) {
                return Err(ErrorResponse::bad_request(
                    "provider must be one of: auto, searxng, bocha, tavily, brave, disabled",
                ));
            }
            normalized
        }
        None => saved.provider.clone(),
    };

    let searxng_url = match req.searxng_url {
        None => saved.searxng_url.clone(),
        Some(raw) => {
            let trimmed = raw.trim().trim_end_matches('/').to_string();
            if trimmed.is_empty() {
                None
            } else {
                neomind_agent::toolkit::web_search::validate_searxng_url(&trimmed)
                    .map_err(ErrorResponse::bad_request)?;
                Some(trimmed)
            }
        }
    };

    let effective_cfg = neomind_storage::WebSearchConfig {
        provider,
        searxng_url,
        bocha_api_key: patch_optional_secret(saved.bocha_api_key, req.bocha_api_key),
        tavily_api_key: patch_optional_secret(saved.tavily_api_key, req.tavily_api_key),
        brave_api_key: patch_optional_secret(saved.brave_api_key, req.brave_api_key),
    };

    let tool =
        neomind_agent::toolkit::WebSearchTool::with_shared_config(state.web_search_config.clone());
    let report = tool
        .test_search_with_config(req.query.as_deref().unwrap_or("NeoMind"), &effective_cfg)
        .await;
    ok(serde_json::to_value(report).unwrap_or_else(|_| json!({ "ok": false })))
}

// ---------------------------------------------------------------------------
// S3-compatible image offloading configuration (admin only)
// ---------------------------------------------------------------------------

/// Request body for updating or testing S3-compatible image storage.
#[derive(utoipa::ToSchema, Debug, Clone, Default, serde::Deserialize)]
pub struct ImageStorageConfigRequest {
    #[serde(default)]
    pub enabled: Option<bool>,
    #[serde(default)]
    pub endpoint: Option<String>,
    #[serde(default)]
    pub region: Option<String>,
    #[serde(default)]
    pub bucket: Option<String>,
    #[serde(default)]
    pub prefix: Option<String>,
    #[serde(default)]
    pub access_key_id: Option<String>,
    /// Omitted = keep saved secret; empty string `""` = clear secret.
    #[serde(default)]
    pub secret_access_key: Option<String>,
    #[serde(default)]
    pub force_path_style: Option<bool>,
    #[serde(default)]
    pub delete_local_after_upload: Option<bool>,
    #[serde(default)]
    pub local_grace_secs: Option<u64>,
}

fn image_storage_config_response(cfg: &neomind_storage::ImageStorageConfig) -> serde_json::Value {
    let secret_hint = mask_key_hint(&cfg.secret_access_key);
    json!({
        "enabled": cfg.enabled,
        "endpoint": cfg.endpoint,
        "region": cfg.region,
        "bucket": cfg.bucket,
        "prefix": cfg.prefix,
        "access_key_id": cfg.access_key_id,
        "has_secret_access_key": secret_hint.is_some(),
        "secret_access_key_hint": secret_hint,
        "force_path_style": cfg.force_path_style,
        "delete_local_after_upload": cfg.delete_local_after_upload,
        "local_grace_secs": cfg.local_grace_secs,
        "stats": neomind_core::s3::offload_stats(),
    })
}

fn merge_image_storage_config(
    existing: &neomind_storage::ImageStorageConfig,
    req: ImageStorageConfigRequest,
) -> neomind_storage::ImageStorageConfig {
    let clean_opt = |incoming: Option<String>, fallback: Option<String>| -> Option<String> {
        match incoming {
            None => fallback,
            Some(v) => {
                let t = v.trim().to_string();
                if t.is_empty() { None } else { Some(t) }
            }
        }
    };
    let region = req
        .region
        .map(|r| r.trim().to_string())
        .filter(|r| !r.is_empty())
        .unwrap_or_else(|| {
            if existing.region.trim().is_empty() {
                "us-east-1".to_string()
            } else {
                existing.region.clone()
            }
        });
    neomind_storage::ImageStorageConfig {
        enabled: req.enabled.unwrap_or(existing.enabled),
        endpoint: clean_opt(req.endpoint, existing.endpoint.clone()),
        region,
        bucket: clean_opt(req.bucket, existing.bucket.clone()),
        prefix: clean_opt(req.prefix, existing.prefix.clone()),
        access_key_id: clean_opt(req.access_key_id, existing.access_key_id.clone()),
        secret_access_key: patch_optional_secret(
            existing.secret_access_key.clone(),
            req.secret_access_key,
        ),
        force_path_style: req.force_path_style.unwrap_or(existing.force_path_style),
        delete_local_after_upload: req
            .delete_local_after_upload
            .unwrap_or(existing.delete_local_after_upload),
        local_grace_secs: req
            .local_grace_secs
            .unwrap_or(existing.local_grace_secs)
            .min(86_400),
    }
}

/// GET /api/settings/image-storage (admin): current S3 image offloading settings (secret masked).
#[utoipa::path(
    get,
    path = "/api/settings/image-storage",
    tag = "settings",
    responses(
        (status = 200, description = "S3 image offloading configuration (secret masked)"),
    )
)]
pub async fn get_image_storage_config(
    State(state): State<ServerState>,
    axum::extract::Extension(admin): axum::extract::Extension<crate::auth_users::SessionInfo>,
) -> HandlerResult<serde_json::Value> {
    if admin.role != crate::auth_users::UserRole::Admin {
        return Err(ErrorResponse::forbidden("Admin access required"));
    }
    let cfg = neomind_storage::SettingsStore::open(state.data_dir.join("settings.redb"))
        .ok()
        .and_then(|s| s.load_image_storage_config().ok().flatten())
        .unwrap_or_else(neomind_storage::ImageStorageConfig::from_env_or_default);
    ok(image_storage_config_response(&cfg))
}

/// PUT /api/settings/image-storage (admin): save and hot-reload S3 image offloading settings.
///
/// NeoMind only writes (`PUT`) and reads back (`GET`/`HEAD`) objects — it never
/// deletes objects in S3.
#[utoipa::path(
    put,
    path = "/api/settings/image-storage",
    tag = "settings",
    request_body = ImageStorageConfigRequest,
    responses(
        (status = 200, description = "S3 image offloading configuration updated"),
    )
)]
pub async fn update_image_storage_config(
    State(state): State<ServerState>,
    axum::extract::Extension(admin): axum::extract::Extension<crate::auth_users::SessionInfo>,
    Json(req): Json<ImageStorageConfigRequest>,
) -> HandlerResult<serde_json::Value> {
    if admin.role != crate::auth_users::UserRole::Admin {
        return Err(ErrorResponse::forbidden("Admin access required"));
    }

    let settings_store = neomind_storage::SettingsStore::open(state.data_dir.join("settings.redb"))
        .map_err(|e| ErrorResponse::internal(format!("Failed to open settings store: {}", e)))?;
    let existing = settings_store
        .load_image_storage_config()
        .ok()
        .flatten()
        .unwrap_or_else(neomind_storage::ImageStorageConfig::from_env_or_default);
    let updated = merge_image_storage_config(&existing, req);

    let validated = if updated.enabled {
        Some(
            updated
                .to_s3_client_config()
                .map_err(ErrorResponse::bad_request)?,
        )
    } else {
        None
    };

    settings_store
        .save_image_storage_config(&updated)
        .map_err(|e| {
            ErrorResponse::internal(format!("Failed to save image storage config: {}", e))
        })?;

    // Only hot-reload the process-global S3 runtime when operating on the
    // server's canonical data dir (keeps isolated TempDir unit tests hermetic).
    if neomind_core::paths::paths_refer_to_same_dir(
        &state.data_dir,
        &neomind_core::paths::data_dir(),
    ) {
        let images_dir = neomind_core::paths::images_dir_for(&state.data_dir);
        if let Err(e) = neomind_core::s3::configure_runtime(validated, images_dir) {
            return Err(ErrorResponse::internal(format!(
                "Saved configuration, but failed to apply S3 runtime: {}",
                e
            )));
        }
    }

    tracing::info!(
        category = "storage",
        admin = %admin.username,
        enabled = updated.enabled,
        bucket = ?updated.bucket,
        delete_local = updated.delete_local_after_upload,
        "S3 image storage configuration updated"
    );

    ok(image_storage_config_response(&updated))
}

/// POST /api/settings/image-storage/test (admin): probe S3 connectivity via signed `HEAD` on bucket root.
#[utoipa::path(
    post,
    path = "/api/settings/image-storage/test",
    tag = "settings",
    request_body = ImageStorageConfigRequest,
    responses(
        (status = 200, description = "S3 connectivity probe result"),
    )
)]
pub async fn test_image_storage_config(
    State(state): State<ServerState>,
    axum::extract::Extension(admin): axum::extract::Extension<crate::auth_users::SessionInfo>,
    req: Option<Json<ImageStorageConfigRequest>>,
) -> HandlerResult<serde_json::Value> {
    if admin.role != crate::auth_users::UserRole::Admin {
        return Err(ErrorResponse::forbidden("Admin access required"));
    }

    let existing = neomind_storage::SettingsStore::open(state.data_dir.join("settings.redb"))
        .ok()
        .and_then(|s| s.load_image_storage_config().ok().flatten())
        .unwrap_or_else(neomind_storage::ImageStorageConfig::from_env_or_default);
    let effective = match req {
        Some(Json(draft)) => merge_image_storage_config(&existing, draft),
        None => existing,
    };

    let (client_cfg, _) = effective
        .to_s3_client_config()
        .map_err(ErrorResponse::bad_request)?;
    let client = neomind_core::s3::S3Client::new(client_cfg)
        .map_err(|e| ErrorResponse::bad_request(e.to_string()))?;

    let started = std::time::Instant::now();
    match client.test_connection().await {
        Ok(()) => ok(json!({
            "ok": true,
            "message": "Connected to S3 bucket",
            "latency_ms": started.elapsed().as_millis() as u64,
        })),
        Err(e) => ok(json!({
            "ok": false,
            "message": e.to_string(),
            "latency_ms": started.elapsed().as_millis() as u64,
        })),
    }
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
                skip_verify: false,
            }),
        )
        .await
        .expect_err("update_market_source must reject non-admin");
        assert_eq!(e4.status, StatusCode::FORBIDDEN);

        let e4b = test_market_source_handler(
            State(state.clone()),
            axum::extract::Extension(user.clone()),
            Some(Json(MarketSourceTestRequest {
                market_url: Some("https://example.com".to_string()),
            })),
        )
        .await
        .expect_err("test_market_source must reject non-admin");
        assert_eq!(e4b.status, StatusCode::FORBIDDEN);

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

        // Explicit null clears `summary_instance_id` and `default_thinking_enabled`
        // without resetting other fields.
        let clear_req: AgentDefaultsRequest = serde_json::from_value(json!({
            "summary_instance_id": null,
            "default_thinking_enabled": null,
        }))
        .expect("clear deserialize");
        let cleared = apply_agent_defaults_patch(&patched, clear_req);
        assert_eq!(cleared.max_rounds, 12);
        assert_eq!(cleared.execution_timeout_secs, 600);
        assert_eq!(cleared.summary_instance_id, None);
        assert_eq!(cleared.default_thinking_enabled, None);
    }

    #[test]
    fn device_defaults_partial_put_preserves_omitted_fields() {
        let existing = neomind_storage::DeviceDefaults {
            default_offline_timeout_secs: 300,
            auto_onboard_enabled: false,
            auto_onboard_max_samples: 25,
            auto_onboard_draft_retention_secs: 259200,
        };

        let req: DeviceDefaultsRequest =
            serde_json::from_value(json!({ "default_offline_timeout_secs": 5 }))
                .expect("partial deserialize");
        let patched = apply_device_defaults_patch(&existing, req);
        assert_eq!(patched.default_offline_timeout_secs, 10);
        assert!(!patched.auto_onboard_enabled);
        assert_eq!(patched.auto_onboard_max_samples, 25);
        assert_eq!(patched.auto_onboard_draft_retention_secs, 259200);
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
            for skip_verify in [false, true] {
                let err = update_market_source_handler(
                    State(state.clone()),
                    axum::extract::Extension(admin.clone()),
                    Json(MarketSourceRequest {
                        market_url: bad_url.to_string(),
                        skip_verify,
                    }),
                )
                .await
                .expect_err(&format!(
                    "must reject private URL: {bad_url} (skip_verify={skip_verify})"
                ));
                assert_eq!(
                    err.status,
                    StatusCode::BAD_REQUEST,
                    "unexpected status for {bad_url} (skip_verify={skip_verify}): {err:?}"
                );
            }
        }
    }

    #[tokio::test]
    async fn test_market_source_reports_invalid_and_ssrf_urls() {
        let state = ServerState::new_for_testing().await;
        let admin = crate::auth_users::SessionInfo {
            user_id: "u-admin".to_string(),
            username: "admin".to_string(),
            role: crate::auth_users::UserRole::Admin,
            created_at: 0,
            expires_at: i64::MAX,
        };

        let invalid = test_market_source_handler(
            State(state.clone()),
            axum::extract::Extension(admin.clone()),
            Some(Json(MarketSourceTestRequest {
                market_url: Some("ftp://example.com".to_string()),
            })),
        )
        .await
        .expect("handler returns probe report")
        .0
        .data
        .expect("data present");
        assert_eq!(invalid["ok"], json!(false));
        assert_eq!(invalid["error_code"], json!("invalid_url"));

        let ssrf = test_market_source_handler(
            State(state),
            axum::extract::Extension(admin),
            Some(Json(MarketSourceTestRequest {
                market_url: Some("http://127.0.0.1:9375".to_string()),
            })),
        )
        .await
        .expect("handler returns probe report")
        .0
        .data
        .expect("data present");
        assert_eq!(ssrf["ok"], json!(false));
        assert_eq!(ssrf["error_code"], json!("ssrf_blocked"));
    }

    #[tokio::test]
    async fn web_search_settings_require_admin_and_mask_preserve_clear_keys() {
        let tmp = tempfile::tempdir().unwrap();
        let mut state = ServerState::new_for_testing().await;
        state.data_dir = tmp.path().to_path_buf();

        let non_admin = non_admin_session();
        let e1 = get_web_search_config(
            State(state.clone()),
            axum::extract::Extension(non_admin.clone()),
        )
        .await
        .expect_err("get_web_search_config must reject non-admin");
        assert_eq!(e1.status, StatusCode::FORBIDDEN);

        let e2 = update_web_search_config(
            State(state.clone()),
            axum::extract::Extension(non_admin.clone()),
            Json(WebSearchConfigRequest {
                provider: "auto".to_string(),
                searxng_url: None,
                bocha_api_key: None,
                tavily_api_key: None,
                brave_api_key: None,
            }),
        )
        .await
        .expect_err("update_web_search_config must reject non-admin");
        assert_eq!(e2.status, StatusCode::FORBIDDEN);

        let admin = crate::auth_users::SessionInfo {
            user_id: "u-admin".to_string(),
            username: "admin".to_string(),
            role: crate::auth_users::UserRole::Admin,
            created_at: 0,
            expires_at: i64::MAX,
        };

        // SSRF / metadata URL and missing pinned provider credentials must be rejected with 400
        let ssrf_err = update_web_search_config(
            State(state.clone()),
            axum::extract::Extension(admin.clone()),
            Json(WebSearchConfigRequest {
                provider: "auto".to_string(),
                searxng_url: Some("http://169.254.169.254/latest/meta-data/#".to_string()),
                bocha_api_key: None,
                tavily_api_key: None,
                brave_api_key: None,
            }),
        )
        .await
        .expect_err("metadata SSRF URL must be rejected");
        assert_eq!(ssrf_err.status, StatusCode::BAD_REQUEST);

        let missing_key_err = update_web_search_config(
            State(state.clone()),
            axum::extract::Extension(admin.clone()),
            Json(WebSearchConfigRequest {
                provider: "tavily".to_string(),
                searxng_url: None,
                bocha_api_key: None,
                tavily_api_key: None,
                brave_api_key: None,
            }),
        )
        .await
        .expect_err("pinning tavily without key must fail");
        assert_eq!(missing_key_err.status, StatusCode::BAD_REQUEST);

        // Save key + LAN SearXNG URL (localhost allowed for self-hosted SearXNG)
        let saved = update_web_search_config(
            State(state.clone()),
            axum::extract::Extension(admin.clone()),
            Json(WebSearchConfigRequest {
                provider: "bocha".to_string(),
                searxng_url: Some("http://127.0.0.1:8080/".to_string()),
                bocha_api_key: Some("sk-bocha-123456".to_string()),
                tavily_api_key: None,
                brave_api_key: None,
            }),
        )
        .await
        .unwrap()
        .0
        .data
        .unwrap();
        assert_eq!(saved["provider"], "bocha");
        assert_eq!(saved["searxng_url"], "http://127.0.0.1:8080");
        assert_eq!(saved["has_bocha_key"], true);
        assert_eq!(saved["bocha_key_hint"], "••••3456");
        assert!(!saved.to_string().contains("sk-bocha-123456"));

        // Partial update with None preserves key; empty string clears it
        let partial = update_web_search_config(
            State(state.clone()),
            axum::extract::Extension(admin.clone()),
            Json(WebSearchConfigRequest {
                provider: "auto".to_string(),
                searxng_url: None,
                bocha_api_key: None,
                tavily_api_key: Some("tvly-abcd".to_string()),
                brave_api_key: None,
            }),
        )
        .await
        .unwrap()
        .0
        .data
        .unwrap();
        assert_eq!(partial["has_bocha_key"], true);
        assert_eq!(partial["has_tavily_key"], true);

        let cleared = update_web_search_config(
            State(state.clone()),
            axum::extract::Extension(admin),
            Json(WebSearchConfigRequest {
                provider: "auto".to_string(),
                searxng_url: Some("".to_string()),
                bocha_api_key: Some("".to_string()),
                tavily_api_key: None,
                brave_api_key: None,
            }),
        )
        .await
        .unwrap()
        .0
        .data
        .unwrap();
        assert_eq!(cleared["searxng_url"], serde_json::Value::Null);
        assert_eq!(cleared["has_bocha_key"], false);
        assert_eq!(cleared["has_tavily_key"], true);
    }

    #[tokio::test]
    async fn backup_config_returns_and_preserves_include_telemetry() {
        let tmp = tempfile::tempdir().unwrap();
        let mut state = ServerState::new_for_testing().await;
        state.data_dir = tmp.path().to_path_buf();

        let initial = get_backup_config(State(state.clone()))
            .await
            .unwrap()
            .0
            .data
            .unwrap();
        assert_eq!(initial["include_telemetry"], false);

        let enabled_res = update_backup_config(
            State(state.clone()),
            Json(BackupConfigRequest {
                enabled: true,
                interval_secs: 3600,
                keep: 5,
                include_telemetry: Some(true),
            }),
        )
        .await
        .unwrap()
        .0
        .data
        .unwrap();
        assert_eq!(enabled_res["include_telemetry"], true);

        // Omitting include_telemetry in a subsequent PUT must preserve true.
        let omitted_res = update_backup_config(
            State(state.clone()),
            Json(BackupConfigRequest {
                enabled: false,
                interval_secs: 7200,
                keep: 7,
                include_telemetry: None,
            }),
        )
        .await
        .unwrap()
        .0
        .data
        .unwrap();
        assert_eq!(omitted_res["include_telemetry"], true);

        let fetched = get_backup_config(State(state))
            .await
            .unwrap()
            .0
            .data
            .unwrap();
        assert_eq!(fetched["include_telemetry"], true);
        assert_eq!(fetched["keep"], 7);
    }

    #[test]
    fn retention_config_request_distinguishes_absent_null_and_value() {
        let legacy: RetentionConfigRequest = serde_json::from_str(
            r#"{"enabled":true,"interval_hours":1,"default_retention":720,"image_retention":72,"session_retention_hours":null}"#,
        )
        .unwrap();
        assert_eq!(legacy.max_images_mb, None);
        assert_eq!(legacy.max_telemetry_mb, None);
        assert_eq!(legacy.min_free_disk_percent, None);

        let cleared: RetentionConfigRequest = serde_json::from_str(
            r#"{"enabled":true,"interval_hours":1,"default_retention":720,"image_retention":72,"session_retention_hours":null,"max_images_mb":null,"max_telemetry_mb":null,"min_free_disk_percent":null}"#,
        )
        .unwrap();
        assert_eq!(cleared.max_images_mb, Some(None));
        assert_eq!(cleared.max_telemetry_mb, Some(None));
        assert_eq!(cleared.min_free_disk_percent, Some(None));

        let set: RetentionConfigRequest = serde_json::from_str(
            r#"{"enabled":true,"interval_hours":1,"default_retention":720,"image_retention":72,"session_retention_hours":null,"max_images_mb":2048,"max_telemetry_mb":1024,"min_free_disk_percent":20}"#,
        )
        .unwrap();
        assert_eq!(set.max_images_mb, Some(Some(2048)));
        assert_eq!(set.max_telemetry_mb, Some(Some(1024)));
        assert_eq!(set.min_free_disk_percent, Some(Some(20)));
    }

    #[tokio::test]
    async fn image_storage_settings_require_admin_validate_and_mask_secret() {
        let state = ServerState::new_for_testing().await;
        let user = non_admin_session();
        let admin = crate::auth_users::SessionInfo {
            user_id: "u-admin".to_string(),
            username: "admin".to_string(),
            role: crate::auth_users::UserRole::Admin,
            created_at: 0,
            expires_at: i64::MAX,
        };

        assert_eq!(
            get_image_storage_config(State(state.clone()), axum::extract::Extension(user.clone()))
                .await
                .unwrap_err()
                .status,
            StatusCode::FORBIDDEN
        );
        assert_eq!(
            update_image_storage_config(
                State(state.clone()),
                axum::extract::Extension(user.clone()),
                Json(ImageStorageConfigRequest::default()),
            )
            .await
            .unwrap_err()
            .status,
            StatusCode::FORBIDDEN
        );
        assert_eq!(
            test_image_storage_config(State(state.clone()), axum::extract::Extension(user), None,)
                .await
                .unwrap_err()
                .status,
            StatusCode::FORBIDDEN
        );

        // Missing bucket/endpoint/credentials rejected when enabled=true.
        assert_eq!(
            update_image_storage_config(
                State(state.clone()),
                axum::extract::Extension(admin.clone()),
                Json(ImageStorageConfigRequest {
                    enabled: Some(true),
                    ..Default::default()
                }),
            )
            .await
            .unwrap_err()
            .status,
            StatusCode::BAD_REQUEST
        );

        // Save valid config -> secret masked in response.
        let saved = update_image_storage_config(
            State(state.clone()),
            axum::extract::Extension(admin.clone()),
            Json(ImageStorageConfigRequest {
                enabled: Some(true),
                endpoint: Some("http://127.0.0.1:9000".to_string()),
                region: Some("us-east-1".to_string()),
                bucket: Some("neomind".to_string()),
                prefix: Some("edge-1".to_string()),
                access_key_id: Some("minioadmin".to_string()),
                secret_access_key: Some("my-secret-value-1234".to_string()),
                force_path_style: Some(true),
                delete_local_after_upload: Some(true),
                local_grace_secs: Some(30),
            }),
        )
        .await
        .unwrap()
        .0
        .data
        .unwrap();
        assert_eq!(saved["has_secret_access_key"], true);
        assert!(
            !saved.to_string().contains("my-secret-value-1234"),
            "secret must never be echoed in response"
        );

        // Partial update omitting enabled and secret preserves both.
        let partial = update_image_storage_config(
            State(state.clone()),
            axum::extract::Extension(admin.clone()),
            Json(ImageStorageConfigRequest {
                prefix: Some("edge-2".to_string()),
                ..Default::default()
            }),
        )
        .await
        .unwrap()
        .0
        .data
        .unwrap();
        assert_eq!(partial["enabled"], true);
        assert_eq!(partial["has_secret_access_key"], true);
        assert_eq!(partial["prefix"], "edge-2");

        // Disable + empty secret clears stored secret.
        let cleared = update_image_storage_config(
            State(state),
            axum::extract::Extension(admin),
            Json(ImageStorageConfigRequest {
                enabled: Some(false),
                secret_access_key: Some(String::new()),
                ..Default::default()
            }),
        )
        .await
        .unwrap()
        .0
        .data
        .unwrap();
        assert_eq!(cleared["enabled"], false);
        assert_eq!(cleared["has_secret_access_key"], false);
    }
}

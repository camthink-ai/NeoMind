//! LLM Backend Management API Handlers
//!
//! This module provides REST API endpoints for managing multiple LLM backend instances.

use axum::{
    Json,
    extract::{Path, Query, State},
};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::sync::Arc;

use super::{
    ServerState,
    common::{HandlerResult, ok},
};
use crate::models::ErrorResponse;

use neomind_agent::llm_backends::{
    BackendTypeDefinition, LlmBackendInstanceManager, get_instance_manager,
};
use neomind_core::llm::detect_vision_capability;
use neomind_storage::{BackendCapabilities, LlmBackendInstance, LlmBackendStore, LlmBackendType};

/// Query parameters for listing LLM backends
#[derive(Debug, Deserialize)]
pub struct ListBackendsQuery {
    /// Filter by backend type
    pub r#type: Option<String>,
    /// Show only active backend
    pub active_only: Option<bool>,
    /// Include vision-companion instances (builtin-vlm-*) — hidden by
    /// DEFAULT so pre-companion UIs (and the chat picker) never see a
    /// non-chat backend they would try to activate. Settings surfaces that
    /// manage the companion pass ?include_vlm=true.
    pub include_vlm: Option<bool>,
    /// Include decision-companion instances (builtin-decision-*) — hidden by
    /// DEFAULT so chat pickers never try to activate a `/v1/systemone` engine.
    pub include_decision: Option<bool>,
}

/// Request to create/update an LLM backend instance
#[derive(utoipa::ToSchema, Debug, Deserialize)]
pub struct CreateBackendRequest {
    /// Display name
    pub name: String,

    /// Backend type
    pub backend_type: String,

    /// API endpoint URL
    pub endpoint: Option<String>,

    /// Model name
    pub model: String,

    /// API key (for cloud providers)
    pub api_key: Option<String>,

    /// Temperature (0.0 to 2.0)
    #[serde(default = "default_temperature")]
    pub temperature: f32,

    /// Top-P sampling (0.0 to 1.0)
    #[serde(default = "default_top_p")]
    pub top_p: f32,

    /// Top-K sampling (0 = disabled)
    #[serde(default = "default_top_k")]
    pub top_k: Option<usize>,

    /// Enable thinking/reasoning mode for models that support it
    #[serde(default = "default_thinking_enabled")]
    pub thinking_enabled: bool,

    /// Unified thinking/reasoning effort (preferred over `thinking_enabled`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schema(value_type = Option<ThinkingEffortMirror>)]
    pub thinking_effort: Option<neomind_core::ThinkingEffort>,

    /// Model capabilities (optional, from Ollama model detection)
    #[serde(default)]
    pub capabilities: Option<BackendCapabilities>,

    /// Explicit context window override (custom backends like RKLLM3 run a
    /// real -c that the default 128000 overstates — an over-sized prompt hangs
    /// the runtime). Merged into capabilities.max_context when set.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_context: Option<usize>,
}

fn default_temperature() -> f32 {
    0.6 // Lowered for faster responses
}
fn default_top_p() -> f32 {
    0.85 // Lowered to reduce thinking time
}
fn default_top_k() -> Option<usize> {
    Some(20) // Lowered for faster sampling
}
fn default_max_tokens() -> usize {
    usize::MAX
}
fn default_thinking_enabled() -> bool {
    true
}

/// Request to update an LLM backend instance
#[derive(utoipa::ToSchema, Debug, Deserialize)]
pub struct UpdateBackendRequest {
    /// Display name
    pub name: Option<String>,

    /// API endpoint URL
    pub endpoint: Option<String>,

    /// Model name
    pub model: Option<String>,

    /// API key
    pub api_key: Option<String>,

    /// Backend type / protocol (e.g. openai ↔ anthropic). Changing it
    /// re-bases capabilities on the new type's defaults (model-adjusted);
    /// endpoint/model/api_key are kept as-is.
    pub backend_type: Option<String>,

    /// Temperature
    pub temperature: Option<f32>,

    /// Top-P sampling
    pub top_p: Option<f32>,

    /// Top-K sampling
    pub top_k: Option<usize>,

    /// Enable thinking/reasoning mode for models that support it
    pub thinking_enabled: Option<bool>,

    /// Unified thinking/reasoning effort (preferred over `thinking_enabled`).
    #[schema(value_type = Option<ThinkingEffortMirror>)]
    pub thinking_effort: Option<neomind_core::ThinkingEffort>,

    /// Model capabilities (optional, from Ollama model detection)
    #[serde(default)]
    pub capabilities: Option<BackendCapabilities>,

    /// Explicit context window override (see create request).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_context: Option<usize>,
}

/// Backend instance DTO for API responses
#[derive(utoipa::ToSchema, Debug, Serialize)]
pub struct BackendInstanceDto {
    pub id: String,
    pub name: String,
    pub backend_type: String,
    pub endpoint: Option<String>,
    pub model: String,
    pub api_key_configured: bool,
    pub is_active: bool,
    pub is_builtin: bool,
    /// `"vlm"` = vision companion (describe-only), `"decision"` = `/v1/systemone`
    /// decision engine (decision-only); null = regular chat backend.
    pub role: Option<String>,
    pub thinking_is_integral: bool,
    pub temperature: f32,
    pub top_p: f32,
    pub top_k: usize,
    pub max_tokens: usize,
    pub thinking_enabled: bool,
    #[schema(value_type = Option<ThinkingEffortMirror>)]
    pub thinking_effort: Option<neomind_core::ThinkingEffort>,
    pub capabilities: BackendCapabilities,
    pub updated_at: i64,
    pub healthy: Option<bool>,
}

impl From<LlmBackendInstance> for BackendInstanceDto {
    fn from(instance: LlmBackendInstance) -> Self {
        let backend_type = instance.backend_name().to_string();
        // Role is derived, never stored — id prefix or `decision_only` capability
        // marks non-chat engines so no schema migration can drift it.
        let role = if crate::builtin_llm::handlers::is_companion_instance_id(&instance.id) {
            Some("vlm".to_string())
        } else if crate::builtin_llm::handlers::is_decision_instance_id(&instance.id)
            || instance.capabilities.is_decision_only()
        {
            Some("decision".to_string())
        } else {
            None
        };
        Self {
            id: instance.id,
            name: instance.name,
            backend_type,
            endpoint: instance.endpoint,
            model: instance.model,
            api_key_configured: instance.api_key.is_some()
                && !instance.api_key.as_ref().is_some_and(|k| k.is_empty()),
            is_active: instance.is_active,
            is_builtin: instance.is_builtin,
            role,
            thinking_is_integral: instance.thinking_is_integral,
            temperature: instance.temperature,
            top_p: instance.top_p,
            top_k: instance.top_k,
            max_tokens: instance.max_tokens,
            thinking_enabled: instance.thinking_enabled,
            thinking_effort: instance.thinking_effort,
            capabilities: instance.capabilities,
            updated_at: instance.updated_at,
            healthy: None, // Populated separately
        }
    }
}

/// Backend type definition DTO
#[derive(Debug, Serialize)]
pub struct BackendTypeDto {
    pub id: String,
    pub name: String,
    pub description: String,
    pub default_model: String,
    pub default_endpoint: Option<String>,
    pub requires_api_key: bool,
    pub supports_streaming: bool,
    pub supports_thinking: bool,
    pub supports_multimodal: bool,
    /// Configuration schema for dynamic form generation
    #[serde(skip_serializing_if = "Option::is_none")]
    pub config_schema: Option<serde_json::Value>,
}

impl From<BackendTypeDefinition> for BackendTypeDto {
    fn from(def: BackendTypeDefinition) -> Self {
        Self {
            id: def.id.clone(),
            name: def.name,
            description: def.description,
            default_model: def.default_model,
            default_endpoint: def.default_endpoint,
            requires_api_key: def.requires_api_key,
            supports_streaming: def.supports_streaming,
            supports_thinking: def.supports_thinking,
            supports_multimodal: def.supports_multimodal,
            config_schema: None, // Will be populated by the handler
        }
    }
}

impl BackendTypeDto {
    /// Create from BackendTypeDefinition and include config schema
    pub fn with_schema(def: BackendTypeDefinition, schema: serde_json::Value) -> Self {
        let mut dto: Self = def.into();
        dto.config_schema = Some(schema);
        dto
    }
}

/// Get the instance manager (returns error instead of panic)
fn get_manager() -> Result<Arc<LlmBackendInstanceManager>, ErrorResponse> {
    get_instance_manager().map_err(|e| ErrorResponse::internal(e.to_string()))
}

/// Get backend statistics through the manager
async fn get_backend_stats() -> Result<serde_json::Value, ErrorResponse> {
    let manager = get_manager()?;
    // Get stats from the instances
    let instances = manager.list_instances();
    let active_id = manager.get_active_instance().map(|i| i.id);

    let stats = serde_json::json!({
        "total": instances.len(),
        "active_id": active_id,
        "by_type": {
            "ollama": instances.iter().filter(|i| i.backend_name() == "ollama").count(),
            "openai": instances.iter().filter(|i| i.backend_name() == "openai").count(),
            "anthropic": instances.iter().filter(|i| i.backend_name() == "anthropic").count(),
            "google": instances.iter().filter(|i| i.backend_name() == "google").count(),
            "xai": instances.iter().filter(|i| i.backend_name() == "xai").count(),
        }
    });

    Ok(stats)
}

/// List all LLM backend instances
///
/// GET /api/llm-backends
///
/// Query parameters:
/// - type: Filter by backend type (e.g., "ollama", "openai")
/// - active_only: Show only the active backend
#[utoipa::path(
    get,
    path = "/api/llm-backends",
    tag = "llm-backends",
    params(
        ("type" = Option<String>, Query, description = "Filter by backend type"),
        ("active_only" = Option<bool>, Query, description = "Only the active backend"),
    ),
    responses(
        (status = 200, description = "Configured LLM backends"),
    )
)]
pub async fn list_backends_handler(
    State(_state): State<ServerState>,
    Query(query): Query<ListBackendsQuery>,
) -> HandlerResult<serde_json::Value> {
    let manager = get_manager()?;
    let mut instances = manager.list_instances();

    // Companions are hidden unless explicitly requested — the default list
    // feeds chat pickers and activation flows that must never see them.
    let include_vlm = query.include_vlm.unwrap_or(false);
    let include_decision = query.include_decision.unwrap_or(false);
    instances.retain(|inst| {
        if crate::builtin_llm::handlers::is_companion_instance_id(&inst.id) {
            return include_vlm;
        }
        if crate::builtin_llm::handlers::is_decision_instance_id(&inst.id)
            || inst.capabilities.is_decision_only()
        {
            return include_decision;
        }
        true
    });

    // Apply filters
    if let Some(type_filter) = query.r#type {
        instances.retain(|inst| inst.backend_name() == type_filter);
    }

    if query.active_only.unwrap_or(false) {
        instances.retain(|inst| inst.is_active);
    }

    let visible_ids: Vec<String> = instances.iter().map(|inst| inst.id.clone()).collect();
    manager.probe_local_health_for_ids(&visible_ids).await;

    // Convert to DTOs
    let mut dtos: Vec<BackendInstanceDto> = instances
        .into_iter()
        .map(|inst| {
            let mut dto: BackendInstanceDto = inst.clone().into();
            // Add health status if available
            dto.healthy = manager.get_health_status(&inst.id);
            dto
        })
        .collect();

    // Mark active backend
    if let Some(active_id) = manager.get_active_instance().map(|inst| inst.id) {
        for dto in &mut dtos {
            dto.is_active = dto.id == active_id;
        }
    }

    let active_id = manager.get_active_instance().map(|i| i.id);

    ok(json!({
        "backends": dtos,
        "count": dtos.len(),
        "active_id": active_id,
    }))
}

/// Get a specific LLM backend instance
///
/// GET /api/llm-backends/:id
#[utoipa::path(
    get,
    path = "/api/llm-backends/{id}",
    tag = "llm-backends",
    params(
        ("id" = String, Path, description = "Backend id"),
    ),
    responses(
        (status = 200, description = "One configured backend"),
        (status = 404, description = "Not found"),
    )
)]
pub async fn get_backend_handler(
    State(_state): State<ServerState>,
    Path(id): Path<String>,
) -> HandlerResult<serde_json::Value> {
    let manager = get_manager()?;
    manager.probe_local_health_for(&id).await;

    let instance = manager
        .get_instance(&id)
        .ok_or_else(|| ErrorResponse::not_found(format!("Backend instance {}", id)))?;

    let mut dto: BackendInstanceDto = instance.clone().into();
    dto.healthy = manager.get_health_status(&id);
    dto.is_active = manager
        .get_active_instance()
        .map(|a| a.id == id)
        .unwrap_or(false);

    ok(json!({
        "backend": dto,
    }))
}

#[utoipa::path(
    post,
    path = "/api/llm-backends",
    tag = "llm-backends",
    request_body = CreateBackendRequest,
    responses(
        (status = 200, description = "Backend created"),
    )
)]
pub async fn create_backend_handler(
    State(_state): State<ServerState>,
    Json(req): Json<CreateBackendRequest>,
) -> HandlerResult<serde_json::Value> {
    let manager = get_manager()?;

    // Parse backend type
    let backend_type = LlmBackendType::from_name(&req.backend_type).ok_or_else(|| {
        ErrorResponse::bad_request(format!("Unknown backend type: {}", req.backend_type))
    })?;

    // Generate unique ID
    let id = LlmBackendStore::generate_id(&req.backend_type);

    // Get capabilities: prefer API detection for Ollama, fallback to name-based
    let mut capabilities = if matches!(backend_type, LlmBackendType::Ollama) {
        // For Ollama, try to get capabilities from /api/show endpoint
        let endpoint = req.endpoint.as_deref().unwrap_or("http://localhost:11434");
        let show_url = format!("{}/api/show", endpoint.trim_end_matches('/'));
        let probe_result =
            match build_safe_llm_probe_client(endpoint, std::time::Duration::from_secs(10)).await {
                Ok(client) => {
                    get_model_capabilities_from_show(&client, &show_url, &req.model).await
                }
                Err(e) => Err(e.to_string()),
            };
        match probe_result {
            Ok(caps) => {
                tracing::info!(
                    model = %req.model,
                    multimodal = caps.supports_multimodal,
                    thinking = caps.supports_thinking,
                    tools = caps.supports_tools,
                    "Detected Ollama model capabilities via API"
                );
                caps
            }
            Err(e) => {
                tracing::warn!(
                    model = %req.model,
                    error = %e,
                    "Failed to get Ollama capabilities via API, using name-based detection"
                );
                // Preserve explicit caller-provided capabilities; otherwise fall back to name-based detection.
                if let Some(mut caps) = req.capabilities {
                    if caps.multimodal_user_override.is_some() && caps.multimodal_source.is_none() {
                        caps.multimodal_source = Some("user".to_string());
                    }
                    caps
                } else {
                    let mut caps = LlmBackendInstance::default_capabilities(&backend_type);
                    adjust_capabilities_for_model(&req.model, &mut caps);
                    caps
                }
            }
        }
    } else if let Some(mut caps) = req.capabilities {
        // Explicit capabilities supplied by the caller (e.g. VLM companion with
        // `supports_tools: false` and `supports_multimodal: true`) must be honored
        // rather than overwritten by model-name heuristics.
        if caps.multimodal_user_override.is_some() && caps.multimodal_source.is_none() {
            caps.multimodal_source = Some("user".to_string());
        }
        if caps.decision.is_some() {
            normalize_decision_only_capabilities(&mut caps);
        }
        caps
    } else {
        // No explicit capabilities supplied: use backend defaults + model-name refinement.
        let mut caps = LlmBackendInstance::default_capabilities(&backend_type);
        adjust_capabilities_for_model(&req.model, &mut caps);
        caps
    };
    // Best-effort `/v1/models` probe for external `/v1/systemone` decision backends
    // (llama-server / neomind-rkllm-server --mode decision). Fail-open for normal
    // chat backends or offline endpoints.
    let mut is_rknn3 = false;
    let probe_outcome = maybe_probe_external_decision_caps(
        &backend_type,
        req.endpoint.as_deref(),
        req.api_key.as_deref(),
        &mut capabilities,
        &mut is_rknn3,
    )
    .await;
    if matches!(
        probe_outcome,
        neomind_agent::llm_backends::DecisionProbeOutcome::Unsupported
    ) && capabilities.decision.is_some()
    {
        capabilities = LlmBackendInstance::default_capabilities(&backend_type);
        adjust_capabilities_for_model(&req.model, &mut capabilities);
        capabilities.decision = None;
        is_rknn3 = false;
    }
    // Explicit context override wins in both branches — applied after probing so
    // an explicit user `max_context` overrides the server's reported window while
    // omitted `max_context` inherits the probed `max_ctx`.
    if let Some(ctx) = req.max_context.filter(|&v| v > 0) {
        capabilities.max_context = ctx;
    }

    let instance = LlmBackendInstance {
        id: id.clone(),
        name: req.name.clone(),
        backend_type,
        endpoint: req.endpoint,
        model: req.model,
        api_key: req.api_key,
        is_active: false,
        is_builtin: false,
        is_rknn3,
        thinking_is_integral: false,
        temperature: req.temperature,
        top_p: req.top_p,
        max_tokens: default_max_tokens(),
        top_k: req.top_k.unwrap_or(20), // Default to 20 for faster responses
        thinking_enabled: req.thinking_enabled,
        thinking_effort: req.thinking_effort,
        capabilities,
        updated_at: chrono::Utc::now().timestamp(),
    };

    // Validate
    instance.validate().map_err(ErrorResponse::bad_request)?;

    // Save
    manager
        .upsert_instance(instance)
        .await
        .map_err(|e| ErrorResponse::internal(e.to_string()))?;

    ok(json!({
        "id": id,
        "message": "Backend instance created successfully",
    }))
}

/// Update an LLM backend instance
///
/// PUT /api/llm-backends/:id
#[utoipa::path(
    put,
    path = "/api/llm-backends/{id}",
    tag = "llm-backends",
    params(
        ("id" = String, Path, description = "Backend id"),
    ),
    request_body = UpdateBackendRequest,
    responses(
        (status = 200, description = "Backend updated"),
        (status = 404, description = "Not found"),
    )
)]
pub async fn update_backend_handler(
    State(state): State<ServerState>,
    Path(id): Path<String>,
    Json(mut req): Json<UpdateBackendRequest>,
) -> HandlerResult<serde_json::Value> {
    let manager = get_manager()?;

    // Get existing instance
    let mut instance = manager
        .get_instance(&id)
        .ok_or_else(|| ErrorResponse::not_found(format!("Backend instance {}", id)))?;

    // Protocol switch (openai ↔ anthropic ↔ vendor types). Capabilities are
    // type-specific, so re-base them on the new type's defaults (model-
    // adjusted). Endpoint/model/key are kept; the runtime cache is cleared
    // by upsert so the next request builds a runtime for the new type.
    // Note: the instance ID keeps its historical type prefix (e.g.
    // `anthropic_…` after switching to openai) — IDs are opaque and
    // referenced by active_id / sessions, so they never change.
    let mut type_changed = false;
    if let Some(new_type_str) = req.backend_type.as_deref() {
        let new_type = LlmBackendType::from_name(new_type_str).ok_or_else(|| {
            ErrorResponse::bad_request(format!("Unknown backend type: {new_type_str}"))
        })?;
        if new_type != instance.backend_type {
            type_changed = true;
            tracing::info!(
                backend_id = %id,
                from = ?instance.backend_type,
                to = ?new_type,
                "Backend type (protocol) changed"
            );
            let mut caps = LlmBackendInstance::default_capabilities(&new_type);
            adjust_capabilities_for_model(&instance.model, &mut caps);
            instance.backend_type = new_type;
            instance.capabilities = caps;
            // A type change supersedes the client-sent capabilities below —
            // drop them so the re-based ones aren't overwritten.
            req.capabilities = None;
        }
    }

    let endpoint_changed = req
        .endpoint
        .as_deref()
        .is_some_and(|e| instance.endpoint.as_deref() != Some(e));
    let model_changed = req.model.as_deref().is_some_and(|m| instance.model != m);
    let endpoint_or_model_changed = type_changed || endpoint_changed || model_changed;
    let was_decision_only = instance.capabilities.is_decision_only();
    let saved_decision_before = instance.capabilities.decision.clone();
    let req_had_capabilities = req.capabilities.is_some();

    // Update fields
    if let Some(name) = req.name {
        instance.name = name;
    }
    if let Some(endpoint) = req.endpoint {
        instance.endpoint = Some(endpoint);
    }
    let req_had_model = req.model.is_some();
    if let Some(model) = req.model {
        instance.model = model.clone();
        // Only re-detect capabilities when the model actually changed; a
        // partial PUT repeating the same model without `capabilities` must
        // not clobber runtime-probed decision or multimodal flags.
        if model_changed {
            let prev_user_override = instance.capabilities.multimodal_user_override;
            // Re-detect capabilities when model changes
            // For Ollama, try API detection first
            if matches!(instance.backend_type, LlmBackendType::Ollama) {
                let endpoint = instance
                    .endpoint
                    .as_deref()
                    .unwrap_or("http://localhost:11434");
                let show_url = format!("{}/api/show", endpoint.trim_end_matches('/'));
                let probe_result =
                    match build_safe_llm_probe_client(endpoint, std::time::Duration::from_secs(10))
                        .await
                    {
                        Ok(client) => {
                            get_model_capabilities_from_show(&client, &show_url, &model).await
                        }
                        Err(e) => Err(e.to_string()),
                    };
                match probe_result {
                    Ok(caps) => {
                        tracing::info!(
                            model = %model,
                            multimodal = caps.supports_multimodal,
                            thinking = caps.supports_thinking,
                            tools = caps.supports_tools,
                            "Updated Ollama model capabilities via API"
                        );
                        instance.capabilities = caps;
                    }
                    Err(e) => {
                        tracing::warn!(
                            model = %model,
                            error = %e,
                            "Failed to get Ollama capabilities, using name-based detection"
                        );
                        adjust_capabilities_for_model(&model, &mut instance.capabilities);
                    }
                }
            } else {
                adjust_capabilities_for_model(&model, &mut instance.capabilities);
            }
            if let Some(override_val) = prev_user_override {
                instance.capabilities.multimodal_user_override = Some(override_val);
                instance.capabilities.supports_multimodal = override_val;
                instance.capabilities.multimodal_source = Some("user_override".to_string());
            }
        }
    }
    if let Some(api_key) = req.api_key {
        instance.api_key = Some(api_key);
    }
    if let Some(temperature) = req.temperature {
        instance.temperature = temperature;
    }
    if let Some(top_p) = req.top_p {
        instance.top_p = top_p;
    }
    if let Some(top_k) = req.top_k {
        instance.top_k = top_k;
    }
    if let Some(thinking_enabled) = req.thinking_enabled {
        let prev = instance.thinking_enabled;
        instance.thinking_enabled = thinking_enabled;
        // Dedicated log so users can verify the toggle took effect.
        // The "Updated Ollama model capabilities" log above reports
        // caps.supports_thinking (model capability from /api/show), NOT
        // the user's enable/disable choice — these are different concepts
        // and conflating them causes "I turned it off but logs say true"
        // confusion.
        tracing::info!(
            backend_id = %id,
            model = %instance.model,
            prev_thinking_enabled = prev,
            new_thinking_enabled = thinking_enabled,
            "User thinking_enabled setting updated"
        );
    }
    if let Some(thinking_effort) = req.thinking_effort {
        let prev = instance.thinking_effort;
        instance.thinking_effort = Some(thinking_effort);
        tracing::info!(
            backend_id = %id,
            model = %instance.model,
            prev_thinking_effort = ?prev,
            new_thinking_effort = ?thinking_effort,
            "User thinking_effort setting updated"
        );
    }
    if let Some(mut capabilities) = req.capabilities {
        // Preserve fields that the frontend doesn't render.
        // The capabilities object sent by the frontend typically doesn't include
        // `multimodal_user_override` or `multimodal_source` (those are managed via
        // the dedicated PATCH /capabilities endpoint). Without this preservation,
        // any user override or runtime_api detection would be silently wiped every
        // time the user saved an unrelated field change like temperature.
        let saved_user_override = instance.capabilities.multimodal_user_override;
        let saved_source = instance.capabilities.multimodal_source.clone();
        let saved_multimodal = instance.capabilities.supports_multimodal;
        let saved_decision = instance.capabilities.decision.clone();
        let saved_max_context = instance.capabilities.max_context;

        // Honor explicit caller-provided capabilities (e.g. live `/props` or
        // `/api/show` probes, or custom VLM companions with `supports_tools: false`)
        // without clobbering them via model-name heuristics (matching create_backend_handler).
        if capabilities.multimodal_user_override.is_none() {
            capabilities.multimodal_user_override = saved_user_override;
            if let Some(override_val) = saved_user_override {
                capabilities.supports_multimodal = override_val;
                capabilities.multimodal_source = Some("user_override".to_string());
            } else if !endpoint_or_model_changed && saved_source.as_deref() == Some("runtime_api") {
                capabilities.supports_multimodal = saved_multimodal;
                capabilities.multimodal_source = saved_source;
            }
        } else if capabilities.multimodal_source.is_none() {
            capabilities.multimodal_source = Some("user_override".to_string());
        }

        if !endpoint_or_model_changed {
            let effective_dec = capabilities.decision.clone().or(saved_decision);
            if let Some(dec) = effective_dec {
                let dec_has_ctx = dec.max_ctx.filter(|&v| v > 0).is_some();
                capabilities.decision = Some(dec);
                normalize_decision_only_capabilities(&mut capabilities);
                if !dec_has_ctx {
                    capabilities.max_context = saved_max_context;
                }
            }
        } else if capabilities.decision.is_some() {
            normalize_decision_only_capabilities(&mut capabilities);
        }

        instance.capabilities = capabilities;
    }
    if endpoint_or_model_changed {
        let outcome = maybe_probe_external_decision_caps(
            &instance.backend_type,
            instance.endpoint.as_deref(),
            instance.api_key.as_deref(),
            &mut instance.capabilities,
            &mut instance.is_rknn3,
        )
        .await;
        match outcome {
            neomind_agent::llm_backends::DecisionProbeOutcome::Supported(_) => {}
            neomind_agent::llm_backends::DecisionProbeOutcome::Unsupported => {
                let had_decision = instance.capabilities.decision.is_some() || was_decision_only;
                instance.capabilities.decision = None;
                instance.is_rknn3 = false;
                if had_decision {
                    let saved_override = instance.capabilities.multimodal_user_override;
                    let mut restored =
                        LlmBackendInstance::default_capabilities(&instance.backend_type);
                    restored.multimodal_user_override = saved_override;
                    adjust_capabilities_for_model(&instance.model, &mut restored);
                    if let Some(override_val) = saved_override {
                        restored.supports_multimodal = override_val;
                        restored.multimodal_source = Some("user_override".to_string());
                    }
                    instance.capabilities = restored;
                }
            }
            neomind_agent::llm_backends::DecisionProbeOutcome::Unreachable => {
                // If a LlamaCpp instance switched to a new offline endpoint without
                // providing a fresh model or capabilities, clear the stale previous
                // server's model name & capabilities instead of leaking e.g. old
                // VLM/decision capabilities onto the new endpoint.
                let reset_offline_llamacpp = endpoint_changed
                    && matches!(instance.backend_type, LlmBackendType::LlamaCpp)
                    && !req_had_model
                    && !req_had_capabilities;
                if reset_offline_llamacpp {
                    instance.model = "default".to_string();
                }
                let stale_carried_over = !req_had_capabilities
                    || (saved_decision_before.is_some()
                        && instance.capabilities.decision == saved_decision_before);
                if (stale_carried_over
                    && (instance.capabilities.decision.is_some() || was_decision_only))
                    || reset_offline_llamacpp
                {
                    instance.capabilities.decision = None;
                    instance.is_rknn3 = false;
                    if was_decision_only || reset_offline_llamacpp {
                        let saved_override = instance.capabilities.multimodal_user_override;
                        let mut restored =
                            LlmBackendInstance::default_capabilities(&instance.backend_type);
                        restored.multimodal_user_override = saved_override;
                        adjust_capabilities_for_model(&instance.model, &mut restored);
                        if let Some(override_val) = saved_override {
                            restored.supports_multimodal = override_val;
                            restored.multimodal_source = Some("user_override".to_string());
                        }
                        instance.capabilities = restored;
                    }
                }
            }
        }
    }
    // Explicit context override (custom backends): the user knows their real
    // ctx (e.g. RKLLM3 -c 16384); a user-set value wins over name-detection
    // and decision `/v1/models` probing.
    if let Some(ctx) = req.max_context.filter(|&v| v > 0) {
        instance.capabilities.max_context = ctx;
    }
    instance.updated_at = chrono::Utc::now().timestamp();

    // Validate
    instance.validate().map_err(ErrorResponse::bad_request)?;

    // Save
    manager
        .upsert_instance(instance.clone())
        .await
        .map_err(|e| ErrorResponse::internal(e.to_string()))?;

    // Clear cache
    manager.clear_cache();

    // Editing the ACTIVE chat backend must retune sessions immediately:
    // the session manager holds a snapshot of the backend's request settings
    // (bound at activation/session-creation time), so without this rebind the
    // user's temperature/top_p/top_k/thinking edits would only apply after a
    // restart or manual re-activation. Sessions explicitly bound to a
    // different backend keep their own settings (isolation by design).
    let is_active = manager
        .get_active_instance()
        .map(|active| active.id == instance.id)
        .unwrap_or(false);
    if is_active {
        state
            .agents
            .session_manager
            .set_llm_backend_instance(&instance)
            .await
            .map_err(|e| ErrorResponse::internal(e.to_string()))?;
    } else {
        // Sessions pinned to this (non-active) backend still hold the
        // snapshot captured at bind time; refresh those so a mid-session
        // effort/toggle/sampling edit applies without a restart or manual
        // re-activation. Sessions bound to other backends are untouched
        // (isolation by design).
        let retuned = state
            .agents
            .session_manager
            .retune_sessions_bound_to_instance(&instance)
            .await;
        if retuned > 0 {
            tracing::info!(
                backend_id = %id,
                sessions = retuned,
                "Refreshed request defaults for sessions bound to edited backend"
            );
        }
    }

    ok(json!({
        "id": id,
        "message": "Backend instance updated successfully",
    }))
}

/// Delete an LLM backend instance
///
/// DELETE /api/llm-backends/:id
#[utoipa::path(
    delete,
    path = "/api/llm-backends/{id}",
    tag = "llm-backends",
    params(
        ("id" = String, Path, description = "Backend id"),
    ),
    responses(
        (status = 200, description = "Backend deleted"),
        (status = 404, description = "Not found"),
    )
)]
pub async fn delete_backend_handler(
    State(_state): State<ServerState>,
    Path(id): Path<String>,
) -> HandlerResult<serde_json::Value> {
    let manager = get_manager()?;

    // Built-in managed instances (main engine, vision companion, decision
    // companion) own local processes and `.active-*` pointers — removing only
    // the instance-manager record would leave zombie processes and cause silent
    // resurrection on restart. Direct callers to DELETE /api/builtin-llm/model.
    if crate::builtin_llm::handlers::is_any_companion_instance_id(&id)
        || manager
            .get_instance(&id)
            .is_some_and(|inst| inst.is_builtin)
    {
        return Err(ErrorResponse::bad_request(format!(
            "{id} is managed by the built-in LLM engine — remove it via DELETE /api/builtin-llm/model instead"
        )));
    }

    manager
        .remove_instance(&id)
        .await
        .map_err(|e| ErrorResponse::internal(e.to_string()))?;

    ok(json!({
        "message": format!("Backend instance {} deleted", id),
    }))
}

/// Request body for the capabilities-override PATCH endpoint.
///
/// All fields are optional. `multimodal: null` clears the override (returns
/// to auto-detection); `multimodal: true/false` pins the value.
#[derive(utoipa::ToSchema, Debug, Deserialize)]
pub struct UpdateCapabilitiesOverrideRequest {
    /// Override the multimodal/vision capability.
    ///
    /// - `Some(true)`/`Some(false)` — pin the value, skip auto-detection.
    /// - `None` — clear the override, resume auto-detection.
    ///
    /// JSON `null` and field-absence both deserialize to `None` (serde's
    /// default behavior for `Option<T>`).
    #[serde(default)]
    pub multimodal: Option<bool>,
}

/// Set or clear a user override on backend capabilities.
///
/// `PATCH /api/llm-backends/:id/capabilities`
///
/// Currently only the `multimodal` (vision) capability is overridable — this
/// is the main source of false positives in auto-detection, and is the field
/// users most commonly need to correct manually.
#[utoipa::path(
    patch,
    path = "/api/llm-backends/{id}/capabilities",
    tag = "llm-backends",
    params(
        ("id" = String, Path, description = "Backend id"),
    ),
    request_body = UpdateCapabilitiesOverrideRequest,
    responses(
        (status = 200, description = "Per-backend capability overrides (vision, tools, ...) saved"),
        (status = 404, description = "Not found"),
    )
)]
pub async fn update_capabilities_override_handler(
    State(_state): State<ServerState>,
    Path(id): Path<String>,
    Json(req): Json<UpdateCapabilitiesOverrideRequest>,
) -> HandlerResult<serde_json::Value> {
    let manager = get_manager()?;

    let mut instance = manager
        .get_instance(&id)
        .ok_or_else(|| ErrorResponse::not_found(format!("Backend instance {}", id)))?;

    // Apply override.
    instance.capabilities.multimodal_user_override = req.multimodal;
    if let Some(v) = req.multimodal {
        instance.capabilities.supports_multimodal = v;
        instance.capabilities.multimodal_source = Some("user_override".to_string());
        tracing::info!(
            backend_id = %id,
            model = %instance.model,
            override_value = v,
            "User set multimodal override"
        );
    } else {
        // Override cleared — re-run layered detection immediately so the
        // stored value reflects the auto-detected truth.
        let detected = neomind_core::llm::detect_vision_capability(&instance.model);
        // Source attribution: 3-tier (registry / heuristic / unknown).
        // Use the same logic as `adjust_capabilities_for_model` so the source
        // is consistent across creation, update, and override-clear paths.
        let source: Option<&str> =
            if neomind_core::llm::registry::lookup_vision(&instance.model).is_some() {
                Some("registry")
            } else if neomind_core::llm::registry::heuristic_vision_match(&instance.model) {
                Some("heuristic")
            } else {
                None
            };
        tracing::info!(
            backend_id = %id,
            model = %instance.model,
            detected = detected,
            source = ?source,
            "User cleared multimodal override, re-detected"
        );
        instance.capabilities.supports_multimodal = detected;
        instance.capabilities.multimodal_source = source.map(str::to_string);
    }
    instance.updated_at = chrono::Utc::now().timestamp();

    manager
        .upsert_instance(instance.clone())
        .await
        .map_err(|e| ErrorResponse::internal(e.to_string()))?;

    manager.clear_cache();

    ok(json!({
        "id": id,
        "supports_multimodal": instance.capabilities.supports_multimodal,
        "multimodal_user_override": instance.capabilities.multimodal_user_override,
        "multimodal_source": instance.capabilities.multimodal_source,
        "message": "Capabilities override applied",
    }))
}

/// Set a backend as active
///
/// POST /api/llm-backends/:id/activate
#[utoipa::path(
    post,
    path = "/api/llm-backends/{id}/activate",
    tag = "llm-backends",
    params(
        ("id" = String, Path, description = "Backend id"),
    ),
    responses(
        (status = 200, description = "Backend marked active for the agent runtime"),
        (status = 404, description = "Not found"),
    )
)]
pub async fn activate_backend_handler(
    State(state): State<ServerState>,
    Path(id): Path<String>,
) -> HandlerResult<serde_json::Value> {
    let manager = get_manager()?;

    // Companions (vision describe-only, decision `/v1/systemone`) are never
    // conversational chat backends — activating one would strand every session.
    if crate::builtin_llm::handlers::is_any_companion_instance_id(&id) {
        return Err(ErrorResponse::bad_request(format!(
            "{id} is a companion backend — activate a main chat backend instead"
        )));
    }

    // Get the backend instance to extract its configuration
    let instance = manager
        .get_instance(&id)
        .ok_or_else(|| ErrorResponse::not_found(format!("Backend instance {}", id)))?;

    if instance.capabilities.is_decision_only() {
        return Err(ErrorResponse::bad_request(format!(
            "{id} is a decision-only backend (/v1/systemone) — activate a main chat backend instead"
        )));
    }

    // Set active in the instance manager
    manager
        .set_active(&id)
        .await
        .map_err(|e| ErrorResponse::internal(e.to_string()))?;

    // Also update the SessionManager's LLM backend for existing sessions.
    // set_llm_backend_instance performs the instance→backend conversion
    // internally and binds the instance's sampling/thinking settings, so the
    // activated backend keeps its request parameters.
    state
        .agents
        .session_manager
        .set_llm_backend_instance(&instance)
        .await
        .map_err(|e| ErrorResponse::internal(e.to_string()))?;

    // Also save to SettingsStore for persistence across server restarts
    // This ensures init_llm() will load the correct backend on startup
    let settings_request = match instance.backend_type {
        LlmBackendType::Ollama => crate::config::LlmSettingsRequest {
            backend: "ollama".to_string(),
            model: instance.model.clone(),
            endpoint: instance.endpoint.clone(),
            api_key: None,
        },
        LlmBackendType::OpenAi => crate::config::LlmSettingsRequest {
            backend: "openai".to_string(),
            model: instance.model.clone(),
            endpoint: instance.endpoint.clone(),
            api_key: instance.api_key.clone(),
        },
        LlmBackendType::Anthropic => crate::config::LlmSettingsRequest {
            backend: "anthropic".to_string(),
            model: instance.model.clone(),
            endpoint: instance.endpoint.clone(),
            api_key: instance.api_key.clone(),
        },
        LlmBackendType::Google => crate::config::LlmSettingsRequest {
            backend: "google".to_string(),
            model: instance.model.clone(),
            endpoint: instance.endpoint.clone(),
            api_key: instance.api_key.clone(),
        },
        LlmBackendType::XAi => crate::config::LlmSettingsRequest {
            backend: "xai".to_string(),
            model: instance.model.clone(),
            endpoint: instance.endpoint.clone(),
            api_key: instance.api_key.clone(),
        },
        LlmBackendType::Qwen => crate::config::LlmSettingsRequest {
            backend: "qwen".to_string(),
            model: instance.model.clone(),
            endpoint: instance.endpoint.clone(),
            api_key: instance.api_key.clone(),
        },
        LlmBackendType::DeepSeek => crate::config::LlmSettingsRequest {
            backend: "deepseek".to_string(),
            model: instance.model.clone(),
            endpoint: instance.endpoint.clone(),
            api_key: instance.api_key.clone(),
        },
        LlmBackendType::GLM => crate::config::LlmSettingsRequest {
            backend: "glm".to_string(),
            model: instance.model.clone(),
            endpoint: instance.endpoint.clone(),
            api_key: instance.api_key.clone(),
        },
        LlmBackendType::MiniMax => crate::config::LlmSettingsRequest {
            backend: "minimax".to_string(),
            model: instance.model.clone(),
            endpoint: instance.endpoint.clone(),
            api_key: instance.api_key.clone(),
        },
        LlmBackendType::LlamaCpp => crate::config::LlmSettingsRequest {
            backend: "llamacpp".to_string(),
            model: instance.model.clone(),
            endpoint: instance.endpoint.clone(),
            api_key: None,
        },
    };

    if let Err(e) = state.save_llm_config(&settings_request).await {
        tracing::warn!(category = "settings", error = %e, "Failed to save LLM config to SettingsStore after backend activation");
    }

    // Start the memory scheduler (temp file cleanup)
    if let Err(e) = state.agents.start_memory_scheduler().await {
        tracing::warn!(category = "memory", error = %e, "Failed to start memory scheduler");
    }

    ok(json!({
        "id": id,
        "message": "Backend activated successfully",
    }))
}

/// Test connection to a backend
///
/// POST /api/llm-backends/:id/test
#[utoipa::path(
    post,
    path = "/api/llm-backends/{id}/test",
    tag = "llm-backends",
    params(
        ("id" = String, Path, description = "Backend id"),
    ),
    responses(
        (status = 200, description = "Round-trip chat completion against the backend"),
        (status = 404, description = "Not found"),
    )
)]
pub async fn test_backend_handler(
    State(_state): State<ServerState>,
    Path(id): Path<String>,
) -> HandlerResult<serde_json::Value> {
    let manager = get_manager()?;

    // Probe external `/v1/models` decision capabilities BEFORE calling
    // `test_connection` so a previously unprobed decision-only server is
    // routed to `/v1/systemone` instead of failing `/v1/chat/completions`.
    if let Some(mut instance) = manager.get_instance(&id)
        && !instance.is_builtin
    {
        let prev_decision = instance.capabilities.decision.clone();
        let prev_mm = instance.capabilities.supports_multimodal;
        let prev_tools = instance.capabilities.supports_tools;
        let prev_streaming = instance.capabilities.supports_streaming;
        let prev_thinking = instance.capabilities.supports_thinking;
        let prev_max_ctx = instance.capabilities.max_context;
        let prev_is_rknn3 = instance.is_rknn3;
        let outcome = maybe_probe_external_decision_caps(
            &instance.backend_type,
            instance.endpoint.as_deref(),
            instance.api_key.as_deref(),
            &mut instance.capabilities,
            &mut instance.is_rknn3,
        )
        .await;
        if matches!(
            outcome,
            neomind_agent::llm_backends::DecisionProbeOutcome::Unsupported
        ) && prev_decision.is_some()
        {
            let saved_override = instance.capabilities.multimodal_user_override;
            let mut restored = LlmBackendInstance::default_capabilities(&instance.backend_type);
            restored.multimodal_user_override = saved_override;
            adjust_capabilities_for_model(&instance.model, &mut restored);
            if let Some(override_val) = saved_override {
                restored.supports_multimodal = override_val;
                restored.multimodal_source = Some("user_override".to_string());
            }
            instance.capabilities = restored;
            instance.is_rknn3 = false;
        }
        let changed = instance.capabilities.decision != prev_decision
            || instance.capabilities.supports_multimodal != prev_mm
            || instance.capabilities.supports_tools != prev_tools
            || instance.capabilities.supports_streaming != prev_streaming
            || instance.capabilities.supports_thinking != prev_thinking
            || instance.capabilities.max_context != prev_max_ctx
            || instance.is_rknn3 != prev_is_rknn3;
        if changed {
            let _ = manager.upsert_instance(instance).await;
        }
    }

    let result = manager.test_connection(&id).await.map_err(|e| match &e {
        // A missing instance surfaces as BackendUnavailable("Backend
        // instance X") — a 404, not a 500. Other unavailability
        // (runtime creation failing for an EXISTING backend) stays 500.
        neomind_core::llm::backend::LlmError::BackendUnavailable(msg)
            if msg.starts_with("Backend instance") =>
        {
            ErrorResponse::not_found(e.to_string())
        }
        _ => ErrorResponse::internal(e.to_string()),
    })?;

    ok(json!({
        "backend_id": id,
        "result": result,
    }))
}

/// Get available backend types
///
/// GET /api/llm-backends/types
#[utoipa::path(
    get,
    path = "/api/llm-backends/types",
    tag = "llm-backends",
    responses(
        (status = 200, description = "Static metadata for every supported backend type"),
    )
)]
pub async fn list_backend_types_handler(
    State(_state): State<ServerState>,
) -> HandlerResult<serde_json::Value> {
    let manager = get_manager()?;
    let types = manager.get_available_types();

    let dtos: Vec<BackendTypeDto> = types
        .into_iter()
        .map(|def| {
            let schema = manager.get_config_schema(&def.id);
            BackendTypeDto::with_schema(def, schema)
        })
        .collect();

    ok(json!({
        "types": dtos,
    }))
}

/// Get configuration schema for a backend type
///
/// GET /api/llm-backends/types/:type/schema
#[utoipa::path(
    get,
    path = "/api/llm-backends/types/{type}/schema",
    tag = "llm-backends",
    params(
        ("type" = String, Path, description = "Backend type key"),
    ),
    responses(
        (status = 200, description = "JSON-schema of the config object for a backend type"),
        (status = 404, description = "Not found"),
    )
)]
pub async fn get_backend_schema_handler(
    State(_state): State<ServerState>,
    Path(backend_type): Path<String>,
) -> HandlerResult<serde_json::Value> {
    let manager = get_manager()?;
    let schema = manager.get_config_schema(&backend_type);

    ok(json!({
        "backend_type": backend_type,
        "schema": schema,
    }))
}

/// Get backend statistics
///
/// GET /api/llm-backends/stats
#[utoipa::path(
    get,
    path = "/api/llm-backends/stats",
    tag = "llm-backends",
    responses(
        (status = 200, description = "Usage counters per backend"),
    )
)]
pub async fn get_backend_stats_handler(
    State(_state): State<ServerState>,
) -> HandlerResult<serde_json::Value> {
    let stats = get_backend_stats()
        .await
        .map_err(|e| ErrorResponse::internal(e.to_string()))?;

    ok(stats)
}

enum LlmProbeClientError {
    BadRequest(String),
    Unreachable(String),
    Internal(String),
}

impl std::fmt::Display for LlmProbeClientError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::BadRequest(msg) | Self::Unreachable(msg) | Self::Internal(msg) => {
                f.write_str(msg)
            }
        }
    }
}

/// Build an SSRF-hardened HTTP client for probing user-supplied LLM endpoints
/// (Ollama / llama.cpp).
///
/// Unlike remote-instance probes, loopback (`127.0.0.1` / `::1`) and private
/// LAN addresses are intentionally allowed because Ollama and llama.cpp
/// typically run locally or on the local network. Link-local / cloud metadata
/// (`169.254.0.0/16`, `fe80::/10`), unspecified (`0.0.0.0`, `::`), multicast,
/// and broadcast destinations are blocked, redirects are disabled, and the
/// validated DNS result is pinned on the client to prevent DNS rebinding.
async fn build_safe_llm_probe_client(
    endpoint: &str,
    timeout: std::time::Duration,
) -> Result<reqwest::Client, LlmProbeClientError> {
    let parsed_url = reqwest::Url::parse(endpoint)
        .map_err(|e| LlmProbeClientError::BadRequest(format!("Invalid endpoint URL: {e}")))?;
    if !matches!(parsed_url.scheme(), "http" | "https") {
        return Err(LlmProbeClientError::BadRequest(
            "Endpoint URL must use http:// or https://".to_string(),
        ));
    }
    let host = parsed_url
        .host_str()
        .ok_or_else(|| LlmProbeClientError::BadRequest("Endpoint URL missing host".to_string()))?;
    let host_unbracketed = host.trim_start_matches('[').trim_end_matches(']');
    let port = parsed_url.port_or_known_default().unwrap_or(80);
    let resolved_addrs: Vec<std::net::SocketAddr> =
        tokio::net::lookup_host((host_unbracketed, port))
            .await
            .map_err(|e| {
                LlmProbeClientError::Unreachable(format!(
                    "Failed to resolve endpoint host '{host_unbracketed}': {e}"
                ))
            })?
            .collect();
    if resolved_addrs.is_empty() {
        return Err(LlmProbeClientError::Unreachable(format!(
            "Endpoint host '{host_unbracketed}' resolved to no addresses"
        )));
    }
    let is_blocked_ip = |ip: std::net::IpAddr| -> bool {
        match ip {
            std::net::IpAddr::V4(v4) => {
                v4.is_link_local() || v4.is_unspecified() || v4.is_multicast() || v4.is_broadcast()
            }
            std::net::IpAddr::V6(v6) => {
                if let Some(v4) = v6.to_ipv4_mapped() {
                    v4.is_link_local()
                        || v4.is_unspecified()
                        || v4.is_multicast()
                        || v4.is_broadcast()
                } else {
                    v6.is_unspecified()
                        || v6.is_multicast()
                        || (v6.segments()[0] & 0xffc0) == 0xfe80
                }
            }
        }
    };
    for addr in &resolved_addrs {
        if is_blocked_ip(addr.ip()) {
            return Err(LlmProbeClientError::BadRequest(format!(
                "Endpoint URL resolves to a blocked address ({})",
                addr.ip()
            )));
        }
    }

    let mut builder = reqwest::Client::builder()
        .timeout(timeout)
        .redirect(reqwest::redirect::Policy::none());
    if resolved_addrs.iter().all(|a| a.ip().is_loopback()) {
        builder = builder.no_proxy();
    }
    if host_unbracketed.parse::<std::net::IpAddr>().is_err() {
        builder = builder.resolve_to_addrs(host_unbracketed, &resolved_addrs);
    }
    builder
        .build()
        .map_err(|e| LlmProbeClientError::Internal(format!("Failed to create HTTP client: {e}")))
}

/// Fetch available models from an Ollama server
///
/// GET /api/llm-backends/ollama/models?endpoint=http://localhost:11434
///
/// Returns the list of available models from the specified Ollama server,
/// along with their detected capabilities (multimodal, thinking, tools, etc.)
///
/// Uses /api/show endpoint to get accurate capabilities from Ollama's response.
/// The capabilities field contains "vision" for multimodal models.
#[utoipa::path(
    get,
    path = "/api/llm-backends/ollama/models",
    tag = "llm-backends",
    params(
        ("endpoint" = Option<String>, Query, description = "Ollama base URL (defaults to the active backend)"),
    ),
    responses(
        (status = 200, description = "Models exposed by a live Ollama server"),
    )
)]
pub async fn list_ollama_models_handler(
    Query(params): Query<OllamaModelsQuery>,
) -> HandlerResult<serde_json::Value> {
    let endpoint = params
        .endpoint
        .unwrap_or_else(|| "http://localhost:11434".to_string());
    let base_url = endpoint.trim_end_matches('/');

    let client = build_safe_llm_probe_client(base_url, std::time::Duration::from_secs(30))
        .await
        .map_err(|e| match e {
            LlmProbeClientError::BadRequest(msg) => ErrorResponse::bad_request(msg),
            LlmProbeClientError::Unreachable(msg) => {
                ErrorResponse::internal(format!("Failed to connect to Ollama: {msg}"))
            }
            LlmProbeClientError::Internal(msg) => ErrorResponse::internal(msg),
        })?;

    // First, get the list of models from /api/tags
    let tags_url = format!("{}/api/tags", base_url);
    let response = client
        .get(&tags_url)
        .send()
        .await
        .map_err(|e| ErrorResponse::internal(format!("Failed to connect to Ollama: {}", e)))?;

    if !response.status().is_success() {
        return Err(ErrorResponse::internal(format!(
            "Ollama returned status: {}",
            response.status()
        )));
    }

    let ollama_response: OllamaTagsResponse = response
        .json()
        .await
        .map_err(|e| ErrorResponse::internal(format!("Failed to parse Ollama response: {}", e)))?;

    // Enrich models with capabilities from /api/show
    let mut models_with_caps = Vec::new();
    for model in ollama_response.models {
        // Get detailed info including capabilities from /api/show
        let show_url = format!("{}/api/show", base_url);
        let caps = match get_model_capabilities_from_show(&client, &show_url, &model.name).await {
            Ok(c) => c,
            Err(e) => {
                tracing::warn!(
                    "Failed to get capabilities for {}: {}, using fallback detection",
                    model.name,
                    e
                );
                // Fallback to name-based detection if /api/show fails
                detect_ollama_model_capabilities_from_name(&model.name)
            }
        };

        models_with_caps.push(OllamaModelWithCapabilities {
            name: model.name.clone(),
            size: model.size,
            modified_at: model.modified_at,
            digest: model.digest,
            details: model.details,
            supports_multimodal: caps.supports_multimodal,
            supports_thinking: caps.supports_thinking,
            supports_tools: caps.supports_tools,
            max_context: caps.max_context,
            reasoning: reasoning_for_ollama_model(&model.name, caps.supports_thinking),
        });
    }

    ok(json!({
        "models": models_with_caps,
        "count": models_with_caps.len(),
    }))
}

/// Get model capabilities from Ollama /api/show endpoint
///
/// The /api/show endpoint returns accurate capabilities including "vision" for multimodal models.
/// Only thinking capability needs to be inferred from model name since Ollama doesn't provide it.
async fn get_model_capabilities_from_show(
    client: &reqwest::Client,
    show_url: &str,
    model_name: &str,
) -> Result<BackendCapabilities, String> {
    use serde_json::Value;

    let response = client
        .post(show_url)
        .json(&serde_json::json!({ "model": model_name }))
        .send()
        .await
        .map_err(|e| format!("Request failed: {}", e))?;

    if !response.status().is_success() {
        return Err(format!("HTTP status: {}", response.status()));
    }

    let show_response: Value = response
        .json()
        .await
        .map_err(|e| format!("Failed to parse response: {}", e))?;

    // Extract capabilities from the response
    // Ollama returns capabilities as an array like ["completion", "vision", "tools"]
    let supports_multimodal = show_response["capabilities"]
        .as_array()
        .map(|caps| caps.iter().any(|c| c.as_str() == Some("vision")))
        .unwrap_or(false);

    // Extract details for context size detection
    let _details = show_response["details"].as_object();

    // Thinking capability is NOT provided by Ollama's API, need to infer from model name
    let supports_thinking = detect_thinking_from_name(model_name);

    // Tool calling — registry (supports_function_calling) with a conservative
    // name fallback for models absent from the registry.
    let supports_tools = neomind_core::llm::detect_tools_capability(model_name);

    // Detect max context from model info or details
    let max_context = if let Some(model_info) = show_response["model_info"].as_object() {
        // Try to get context length from model_info
        model_info
            .iter()
            .find_map(|(k, v)| {
                if k.contains("context") || k.contains("context_length") {
                    v.as_u64().map(|u| u as usize)
                } else {
                    None
                }
            })
            .unwrap_or_else(|| detect_ollama_model_context(model_name))
    } else {
        detect_ollama_model_context(model_name)
    };

    Ok(BackendCapabilities {
        supports_streaming: true,
        supports_multimodal,
        // Track that this value came from a live runtime probe, so that
        // `ensure_instance_capabilities` doesn't second-guess it with the
        // less-accurate name-based heuristic on next load.
        multimodal_source: Some("runtime_api".to_string()),
        supports_thinking,
        supports_tools,
        max_context,
        ..Default::default()
    })
}

/// Detect thinking capability from model name only
///
/// Ollama's API doesn't provide thinking capability, so we infer it from model
/// naming patterns. Delegates to neomind-core's single `detect_thinking` to
/// stay consistent with the Ollama/llama.cpp runtimes (historically this
/// duplicated the rule and disagreed with them — e.g. it excluded `-vl` while
/// the runtime allowed modern multimodal+thinking models).
fn detect_thinking_from_name(model_name: &str) -> bool {
    neomind_core::llm::detect_thinking(model_name)
}

/// Fallback: Detect capabilities from model name when /api/show is not available.
/// Uses neomind-core's unified detect_vision_capability for consistency.
fn detect_ollama_model_capabilities_from_name(model_name: &str) -> BackendCapabilities {
    // Use unified vision detection from neomind-core
    let supports_multimodal = detect_vision_capability(model_name);

    let supports_thinking = detect_thinking_from_name(model_name);

    let supports_tools = neomind_core::llm::detect_tools_capability(model_name);

    let max_context = detect_ollama_model_context(model_name);

    // Source attribution matches `adjust_capabilities_for_model`.
    let multimodal_source = if neomind_core::llm::registry::lookup_vision(model_name).is_some() {
        Some("registry".to_string())
    } else if neomind_core::llm::registry::heuristic_vision_match(model_name) {
        Some("heuristic".to_string())
    } else {
        None
    };

    BackendCapabilities {
        supports_streaming: true,
        supports_multimodal,
        multimodal_source,
        supports_thinking,
        supports_tools,
        max_context,
        ..Default::default()
    }
}

/// Query parameters for fetching Ollama models
#[derive(Debug, Deserialize)]
pub struct OllamaModelsQuery {
    /// Ollama server endpoint (default: http://localhost:11434)
    pub endpoint: Option<String>,
}

/// Ollama /api/tags response structure
#[derive(Debug, Deserialize)]
struct OllamaTagsResponse {
    models: Vec<OllamaModel>,
}

#[derive(Debug, Deserialize)]
struct OllamaModel {
    name: String,
    #[serde(default)]
    size: Option<u64>,
    #[serde(default)]
    modified_at: Option<String>,
    #[serde(default)]
    digest: Option<String>,
    #[serde(default)]
    details: Option<OllamaModelDetails>,
}

#[derive(Debug, Deserialize, Serialize)]
struct OllamaModelDetails {
    #[serde(default)]
    format: Option<String>,
    #[serde(default)]
    family: Option<String>,
    #[serde(default)]
    families: Option<Vec<String>>,
    #[serde(default)]
    parameter_size: Option<String>,
    #[serde(default)]
    quantization_level: Option<String>,
}

/// Ollama model with detected capabilities
#[derive(Debug, Serialize)]
struct OllamaModelWithCapabilities {
    name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    size: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    modified_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    digest: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    details: Option<OllamaModelDetails>,
    supports_multimodal: bool,
    supports_thinking: bool,
    supports_tools: bool,
    max_context: usize,
    /// Declared reasoning control for this model — drives the frontend's
    /// thinking-effort widget (readonly / boolean / level / effort).
    #[serde(skip_serializing_if = "Option::is_none")]
    reasoning: Option<ReasoningCapabilitiesDto>,
}

/// Reasoning capabilities surfaced per-model in the Ollama list (and the
/// llama.cpp server-info probe). Mirrors the fields the frontend reads.
#[derive(Debug, Clone, Serialize)]
pub struct ReasoningCapabilitiesDto {
    supported_efforts: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    default_effort: Option<String>,
    mandatory: bool,
    control: String,
}

/// Reasoning capabilities for an Ollama model in the list API.
/// Ollama controls thinking via `think: true/false/low/medium/high`, so a
/// thinking-capable model gets a Level control with the full effort set.
fn reasoning_for_ollama_model(
    model_name: &str,
    supports_thinking: bool,
) -> Option<ReasoningCapabilitiesDto> {
    // Use the unified thinking detector as an additional check — /api/show
    // reports `supports_thinking` from attention heads, but the name check
    // covers models the API probe might miss (e.g. qwq-* naming).
    if !supports_thinking && !neomind_core::llm::detect_thinking(model_name) {
        return None;
    }
    Some(ReasoningCapabilitiesDto {
        supported_efforts: ["none", "low", "medium", "high"]
            .iter()
            .map(|s| s.to_string())
            .collect(),
        default_effort: Some("high".to_string()),
        mandatory: false,
        control: "level".to_string(),
    })
}

/// Detect maximum context window size for a model (works across all backends)
fn detect_model_context(model_name: &str) -> usize {
    // Tier 1: consult the embedded LiteLLM-backed model capability registry
    // first so concrete cloud models get exact vendor-reported limits instead
    // of falling into broad name heuristics.
    if let Some(tokens) = neomind_core::llm::registry::lookup_max_input_tokens(model_name) {
        return tokens;
    }

    let name_lower = model_name.to_lowercase();

    // OpenAI models (most specific prefixes first so gpt-4.1 doesn't fall into gpt-4 -> 8192)
    if name_lower.contains("gpt-5.4") {
        return 1_050_000;
    }
    if name_lower.contains("gpt-5") {
        return 272_000;
    }
    if name_lower.contains("gpt-4.1") {
        return 1_000_000;
    }
    if name_lower.starts_with("o1")
        || name_lower.starts_with("o3")
        || name_lower.starts_with("o4")
        || name_lower.contains("/o1")
        || name_lower.contains("/o3")
        || name_lower.contains("/o4")
    {
        return 200_000;
    }
    if name_lower.contains("gpt-4") {
        if name_lower.contains("gpt-4-turbo") || name_lower.contains("gpt-4o") {
            return 128000;
        }
        if name_lower.contains("32k") {
            return 32000;
        }
        return 8192;
    }

    if name_lower.contains("gpt-3.5") {
        if name_lower.contains("16k") {
            return 16000;
        }
        return 4096;
    }

    // Anthropic models (Claude 3 & Claude 4 family)
    if name_lower.contains("claude-4")
        || name_lower.contains("claude-sonnet-4")
        || name_lower.contains("claude-opus-4")
        || name_lower.contains("claude-haiku-4")
        || name_lower.contains("claude-3")
    {
        return 200000;
    }

    if name_lower.contains("claude") {
        return 100000;
    }

    // Google models
    if name_lower.contains("gemini") {
        return 1000000;
    }

    // Qwen cloud models (keep local Ollama tags like `qwen3:8b` falling through below)
    if name_lower.contains("qwen-long") {
        return 1_000_000;
    }
    if name_lower.contains("qwen3.5-plus")
        || name_lower.contains("qwen3.5-flash")
        || name_lower.contains("qwen3.5-turbo")
        || name_lower.contains("qwen3.5-max")
    {
        return 262_144;
    }
    if name_lower.contains("qwen-plus")
        || name_lower.contains("qwen-max")
        || name_lower.contains("qwen-turbo")
        || name_lower.contains("qwen-flash")
    {
        return 131_072;
    }

    // DeepSeek cloud models
    if name_lower.contains("deepseek-chat")
        || name_lower.contains("deepseek-reasoner")
        || name_lower.contains("deepseek-v3")
    {
        return 128_000;
    }

    // Moonshot / Kimi & Volcengine Doubao models
    if name_lower.contains("kimi") || name_lower.contains("moonshot") {
        return 262_144;
    }
    if name_lower.contains("doubao") {
        return 256_000;
    }

    // xAI models
    if name_lower.contains("grok") {
        return 128000;
    }

    // GLM models (智谱)
    if name_lower.contains("glm-5") {
        return 200_000;
    }
    if name_lower.contains("glm") {
        return 128000;
    }

    // MiniMax models
    if name_lower.contains("minimax-m2.5") {
        return 1_000_000;
    }
    if name_lower.contains("abab") || name_lower.contains("minimax") {
        return 200_000;
    }

    // Fallback to Ollama model detection for local models
    detect_ollama_model_context(model_name)
}

/// Detect maximum context window size for an Ollama model
fn detect_ollama_model_context(model_name: &str) -> usize {
    neomind_agent::llm_backends::backends::ollama::detect_model_context(model_name)
}

/// Adjust capabilities based on the actual model name.
/// This refines the default backend-type capabilities with model-specific knowledge.
fn adjust_capabilities_for_model(model_name: &str, capabilities: &mut BackendCapabilities) {
    let name_lower = model_name.to_lowercase();

    // === Multimodal (vision) detection ===
    // Use the same logic as neomind-core capability detection.
    // Also record provenance so the frontend and diagnostics can show WHERE
    // the value came from. We do NOT touch `multimodal_user_override` here —
    // that field is sacred and only set by the explicit override endpoint.
    capabilities.supports_multimodal = detect_vision_capability(&name_lower);
    if capabilities.multimodal_user_override.is_none() {
        // Determine source: registry hit vs heuristic vs unknown.
        // We can't tell "registry" from "heuristic" from this call site without
        // re-running the layered lookup, so we use the more specific helper.
        if neomind_core::llm::registry::lookup_vision(&name_lower).is_some() {
            capabilities.multimodal_source = Some("registry".to_string());
        } else if neomind_core::llm::registry::heuristic_vision_match(&name_lower) {
            capabilities.multimodal_source = Some("heuristic".to_string());
        } else {
            capabilities.multimodal_source = None;
        }
    }

    // === Thinking detection ===
    // Models that support extended thinking (deepseek-r1, qwen thinking models).
    // NOTE: do NOT couple this to `supports_multimodal` — modern multimodal
    // models (gpt-4o, qwen3.5-vl, gemini-2.0-flash-thinking, claude-opus-4)
    // support both vision and thinking. The old "vision blocks thinking" rule
    // was correct for 2024-era llava-class models but is now stale; users can
    // always override via PATCH /capabilities.
    capabilities.supports_thinking = neomind_core::llm::detect_thinking(&name_lower);

    // === Tool support ===
    // registry (supports_function_calling) with name fallback, plus an
    // explicit guard for sub-1B models whose names don't contain the
    // fallback's "1b"/"tiny" keywords (e.g. `:0.5`).
    capabilities.supports_tools = neomind_core::llm::detect_tools_capability(model_name)
        && !name_lower.contains(":0.5")
        && !name_lower.contains(":0.5b");

    // Detect max context from model name
    capabilities.max_context = detect_model_context(model_name);
}

// ---------------------------------------------------------------------------
// llama.cpp server info endpoint
// ---------------------------------------------------------------------------

/// Lightweight /props response — only fields we need, ignores the huge chat_template.
#[derive(Debug, Deserialize)]
struct LlamaCppPropsLight {
    #[serde(default)]
    model_alias: Option<String>,
    #[serde(default)]
    model_path: Option<String>,
    #[serde(default)]
    default_generation_settings: Option<LlamaCppPropsGenSettings>,
    #[serde(default)]
    total_slots: Option<usize>,
    #[serde(default)]
    modalities: Option<LlamaCppModalities>,
    #[serde(default)]
    build_info: Option<String>,
}

#[derive(Debug, Deserialize)]
struct LlamaCppPropsGenSettings {
    #[serde(default)]
    n_ctx: Option<usize>,
    #[serde(default)]
    params: Option<LlamaCppPropsParams>,
}

#[derive(Debug, Deserialize)]
struct LlamaCppPropsParams {
    #[serde(default)]
    n_ctx: Option<usize>,
}

#[derive(Debug, Deserialize)]
struct LlamaCppModalities {
    #[serde(default)]
    vision: Option<bool>,
}

impl LlamaCppPropsLight {
    fn n_ctx(&self) -> Option<usize> {
        self.default_generation_settings
            .as_ref()
            .and_then(|s| s.n_ctx.or_else(|| s.params.as_ref().and_then(|p| p.n_ctx)))
    }
}

/// Query parameters for fetching llama.cpp server info
#[derive(Debug, Deserialize)]
pub struct LlamaCppServerInfoQuery {
    /// llama.cpp server endpoint (default: http://127.0.0.1:8080)
    pub endpoint: Option<String>,
    /// Optional API key for --api-key authentication
    pub api_key: Option<String>,
}

/// llama.cpp server health response
#[derive(Debug, Serialize)]
struct LlamaCppHealthInfo {
    status: String,
    latency_ms: u64,
}

/// llama.cpp server properties info
#[derive(Debug, Serialize)]
struct LlamaCppServerDetails {
    /// Loaded model file name (extracted from full path)
    model_name: Option<String>,
    /// Context window size
    n_ctx: Option<usize>,
    /// Number of total slots
    total_slots: Option<usize>,
    /// Server version
    version: Option<String>,
}

/// Combined llama.cpp server info response
#[derive(Debug, Serialize)]
struct LlamaCppServerInfoResponse {
    status: String,
    health: LlamaCppHealthInfo,
    server: LlamaCppServerDetails,
    capabilities: BackendCapabilities,
}

/// GET /api/llm-backends/llamacpp/server-info?endpoint=http://127.0.0.1:8080
///
/// Fetches health check and server properties from a llama.cpp server,
/// returns combined info with auto-detected capabilities.
#[utoipa::path(
    get,
    path = "/api/llm-backends/llamacpp/server-info",
    tag = "llm-backends",
    params(
        ("endpoint" = Option<String>, Query, description = "llama.cpp server base URL"),
        ("api_key" = Option<String>, Query, description = "Bearer token for the server"),
    ),
    responses(
        (status = 200, description = "Runtime info from a llama.cpp server (/health + /props)"),
    )
)]
pub async fn list_llamacpp_server_info_handler(
    Query(params): Query<LlamaCppServerInfoQuery>,
) -> HandlerResult<serde_json::Value> {
    let endpoint = params
        .endpoint
        .unwrap_or_else(|| "http://127.0.0.1:8080".to_string());
    let base_url = endpoint.trim_end_matches('/');

    let start = std::time::Instant::now();
    let client = match build_safe_llm_probe_client(base_url, std::time::Duration::from_secs(10))
        .await
    {
        Ok(c) => c,
        Err(LlmProbeClientError::BadRequest(msg)) => return Err(ErrorResponse::bad_request(msg)),
        Err(LlmProbeClientError::Internal(msg)) => return Err(ErrorResponse::internal(msg)),
        Err(LlmProbeClientError::Unreachable(msg)) => {
            let latency_ms = start.elapsed().as_millis() as u64;
            let capabilities = BackendCapabilities {
                supports_streaming: true,
                supports_multimodal: false,
                supports_thinking: true,
                supports_tools: true,
                max_context: 4096,
                ..Default::default()
            };
            return ok(json!({
                "health": LlamaCppHealthInfo {
                    status: format!("unreachable: {}", msg),
                    latency_ms,
                },
                "server": LlamaCppServerDetails {
                    model_name: None,
                    n_ctx: None,
                    total_slots: None,
                    version: None,
                },
                "capabilities": capabilities,
            }));
        }
    };

    // 1. Health check
    let health_url = format!("{}/health", base_url);
    let mut req = client.get(&health_url);
    if let Some(ref key) = params.api_key {
        req = req.bearer_auth(key);
    }

    let health_resp = req.send().await;
    let latency_ms = start.elapsed().as_millis() as u64;

    let health_info = match health_resp {
        Ok(resp) if resp.status().is_success() => LlamaCppHealthInfo {
            status: "ok".to_string(),
            latency_ms,
        },
        Ok(resp) => LlamaCppHealthInfo {
            status: format!("error: HTTP {}", resp.status()),
            latency_ms,
        },
        Err(e) => LlamaCppHealthInfo {
            status: format!("unreachable: {}", e),
            latency_ms,
        },
    };

    let is_healthy = health_info.status == "ok";

    // 2. Fetch server props (only if healthy)
    let mut server_details = LlamaCppServerDetails {
        model_name: None,
        n_ctx: None,
        total_slots: None,
        version: None,
    };

    let mut capabilities = BackendCapabilities {
        supports_streaming: true,
        supports_multimodal: false,
        supports_thinking: true,
        supports_tools: true,
        max_context: 4096,
        ..Default::default()
    };

    if is_healthy {
        let mut probed_decision: Option<neomind_core::decision::DecisionCapabilities> = None;

        // 1. Fetch /v1/models FIRST — small, clean response for model name and n_ctx_train
        let models_url = format!("{}/v1/models", base_url);
        let mut req = client.get(&models_url);
        if let Some(ref key) = params.api_key {
            req = req.bearer_auth(key);
        }

        if let Ok(resp) = req.send().await
            && resp.status().is_success()
            && let Ok(body) = resp.text().await
            && let Ok(models_resp) = serde_json::from_str::<serde_json::Value>(&body)
        {
            probed_decision =
                neomind_agent::llm_backends::parse_models_decision_capabilities(&models_resp);

            // Model name from data[0].id
            if let Some(model_id) = models_resp
                .get("data")
                .and_then(|d| d.as_array())
                .and_then(|arr| arr.first())
                .and_then(|m| m.get("id"))
                .and_then(|v| v.as_str())
                && !model_id.is_empty()
            {
                server_details.model_name = Some(model_id.to_string());
                adjust_capabilities_for_model(model_id, &mut capabilities);
            }

            // n_ctx_train from /v1/models is the model's trained context (more accurate)
            if let Some(n_ctx_train) = models_resp
                .get("data")
                .and_then(|d| d.as_array())
                .and_then(|arr| arr.first())
                .and_then(|m| m.get("meta"))
                .and_then(|m| m.get("n_ctx_train"))
                .and_then(|v| v.as_u64())
            {
                capabilities.max_context = n_ctx_train as usize;
            }
        }

        // 2. Fetch /props for runtime n_ctx, total_slots, modalities, and version
        // Use lightweight struct deserialization to avoid issues with the very large
        // chat_template field that can cause serde_json::Value parsing to fail.
        let props_url = format!("{}/props", base_url);
        let mut req = client.get(&props_url);
        if let Some(ref key) = params.api_key {
            req = req.bearer_auth(key);
        }

        if let Ok(resp) = req.send().await
            && resp.status().is_success()
            && let Ok(body) = resp.text().await
        {
            // Try typed deserialization first (ignores chat_template)
            if let Ok(props) = serde_json::from_str::<LlamaCppPropsLight>(&body) {
                // Fallback model name from model_alias or model_path
                if server_details.model_name.is_none()
                    && let Some(alias) = &props.model_alias
                    && !alias.is_empty()
                {
                    server_details.model_name = Some(alias.clone());
                    adjust_capabilities_for_model(alias, &mut capabilities);
                }
                if server_details.model_name.is_none()
                    && let Some(path) = &props.model_path
                    && !path.is_empty()
                {
                    let name = path.rsplit('/').next().unwrap_or(path).to_string();
                    server_details.model_name = Some(name.clone());
                    adjust_capabilities_for_model(&name, &mut capabilities);
                }

                // n_ctx from runtime settings
                server_details.n_ctx = props.n_ctx();

                // The runtime n_ctx from /props is the server's own
                // per-request truth (`slot_n_ctx`: per-slot quota on
                // partitioned servers, full pool on auto-slotted
                // ones) — more accurate than the model-name guess
                // from /v1/models above, so it wins when present.
                if let Some(n_ctx) = server_details.n_ctx {
                    capabilities.max_context = n_ctx;
                }

                server_details.total_slots = props.total_slots;

                // Multimodal from modalities field
                if let Some(vision) = props.modalities.as_ref().and_then(|m| m.vision) {
                    capabilities.supports_multimodal = vision;
                }

                // Version from build_info
                server_details.version = props.build_info.clone();
            }
        }

        // Apply decision capabilities AFTER /props so `/props` cannot re-enable
        // chat/tool flags on a decision-only server.
        if let Some(probed) = probed_decision {
            if probed.supports_vision {
                capabilities.supports_multimodal = true;
            }
            if probed.decision_only {
                capabilities.supports_tools = false;
                capabilities.supports_streaming = false;
                capabilities.supports_thinking = false;
            }
            capabilities.decision = Some(neomind_storage::llm_backends::DecisionCapabilities {
                decision_only: probed.decision_only,
                supports_vision: probed.supports_vision,
                max_ctx: probed.max_ctx,
                primitives: probed.primitives,
            });
        }
    }

    let response = LlamaCppServerInfoResponse {
        status: if is_healthy { "ok" } else { "error" }.to_string(),
        health: health_info,
        server: server_details,
        capabilities,
    };

    ok(json!(response))
}

/// Query parameters for static model capability lookup
#[derive(Debug, Deserialize)]
pub struct ModelCapabilitiesQuery {
    pub model: String,
    #[serde(default)]
    pub backend_type: Option<String>,
}

/// Look up static/registry capabilities and context window for a model name.
///
/// GET /api/llm-backends/model-capabilities?model=qwen3.5-plus&backend_type=openai
pub async fn lookup_model_capabilities_handler(
    Query(query): Query<ModelCapabilitiesQuery>,
) -> HandlerResult<serde_json::Value> {
    let model = query.model.trim();
    if model.is_empty() {
        return Err(ErrorResponse::bad_request("Model name is required"));
    }

    let backend_type = query
        .backend_type
        .as_deref()
        .and_then(LlmBackendType::from_name)
        .unwrap_or(LlmBackendType::OpenAi);

    let mut caps = LlmBackendInstance::default_capabilities(&backend_type);
    adjust_capabilities_for_model(model, &mut caps);

    let matched_registry = neomind_core::llm::registry::lookup_max_input_tokens(model).is_some()
        || neomind_core::llm::registry::lookup_vision(model).is_some()
        || neomind_core::llm::registry::lookup_reasoning(model).is_some()
        || neomind_core::llm::registry::lookup_function_calling(model).is_some();

    ok(json!({
        "model": model,
        "matched_registry": matched_registry,
        "max_context": caps.max_context,
        "supports_multimodal": caps.supports_multimodal,
        "supports_thinking": caps.supports_thinking,
        "supports_tools": caps.supports_tools,
    }))
}

#[cfg(test)]
mod cloud_context_tests {
    use super::{ModelCapabilitiesQuery, detect_model_context, lookup_model_capabilities_handler};
    use axum::extract::Query;

    #[tokio::test]
    async fn lookup_model_capabilities_handler_returns_registry_specs_and_rejects_empty() {
        let axum::Json(ok_resp) =
            lookup_model_capabilities_handler(Query(ModelCapabilitiesQuery {
                model: "qwen3.5-plus".to_string(),
                backend_type: Some("openai".to_string()),
            }))
            .await
            .expect("handler succeeds");

        let data = ok_resp.data.expect("response data");
        assert_eq!(data["model"], "qwen3.5-plus");
        assert_eq!(data["matched_registry"], true);
        assert_eq!(data["max_context"], 991_808);
        assert_eq!(data["supports_multimodal"], true);
        assert_eq!(data["supports_thinking"], true);
        assert_eq!(data["supports_tools"], true);

        let err = lookup_model_capabilities_handler(Query(ModelCapabilitiesQuery {
            model: "   ".to_string(),
            backend_type: None,
        }))
        .await
        .expect_err("empty model must return 400");
        assert_eq!(err.status, axum::http::StatusCode::BAD_REQUEST);
    }

    #[test]
    fn detect_model_context_uses_registry_for_cloud_models() {
        // Exact registry hits that previously fell into stale 8192 / 100k / 512k guesses
        assert_eq!(detect_model_context("gpt-4.1"), 1_047_576);
        assert_eq!(detect_model_context("gpt-5"), 272_000);
        assert_eq!(detect_model_context("gpt-5.4"), 1_050_000);
        assert_eq!(detect_model_context("claude-sonnet-4-5"), 200_000);
        assert_eq!(detect_model_context("qwen3.5-plus"), 991_808);
        assert_eq!(detect_model_context("minimax-m2"), 200_000);
        assert_eq!(detect_model_context("MiniMax-M2.5"), 1_000_000);
        assert_eq!(detect_model_context("glm-5"), 200_000);
        assert_eq!(detect_model_context("kimi-k2.5"), 262_144);
        assert_eq!(detect_model_context("deepseek-r1"), 65_536);
    }

    #[test]
    fn detect_model_context_unlisted_fallbacks_preserve_modern_limits() {
        assert_eq!(detect_model_context("gpt-4.1-custom-preview"), 1_000_000);
        assert_eq!(detect_model_context("gpt-5-custom-preview"), 272_000);
        assert_eq!(detect_model_context("o3-custom-preview"), 200_000);
        assert_eq!(detect_model_context("claude-sonnet-4-9-custom"), 200_000);
        assert_eq!(detect_model_context("grok-3"), 128_000);
        assert_eq!(detect_model_context("doubao-custom-pro"), 256_000);
        assert_eq!(detect_model_context("kimi-custom-preview"), 262_144);
        assert_eq!(detect_model_context("qwen-max-custom"), 131_072);
        // Legacy GPT-4 still stays 8192 when unmatched
        assert_eq!(detect_model_context("gpt-4-0613-custom"), 8_192);
    }

    #[test]
    fn detect_model_context_modern_local_models_avoid_legacy_8k_floor() {
        assert_eq!(detect_model_context("gemma-4-e4b-it"), 131_072);
        assert_eq!(detect_model_context("gemma-4-31b-it"), 262_144);
        assert_eq!(detect_model_context("gemma3:1b"), 32_768);
        assert_eq!(detect_model_context("gemma-3-4b"), 131_072);
        assert_eq!(detect_model_context("gemma3:4b"), 131_072);
        assert_eq!(detect_model_context("gemma2:9b"), 9_216);
        assert_eq!(detect_model_context("llama-3.2-3b"), 128_000);
        assert_eq!(detect_model_context("llama3:70b"), 8_192);
        assert_eq!(detect_model_context("llama3.1:8b"), 128_000);
        assert_eq!(detect_model_context("qwen3.5:4b"), 262_144);
        assert_eq!(detect_model_context("qwen3:8b"), 131_072);
        assert_eq!(detect_model_context("phi2"), 2_048);
        assert_eq!(detect_model_context("codellama"), 16_384);
        assert_eq!(detect_model_context("mistral-large"), 128_000);
    }

    #[test]
    fn decision_only_backend_reports_role_and_blocks_activation() {
        use super::{BackendInstanceDto, LlmBackendInstance, LlmBackendType};
        let mut inst = LlmBackendInstance::new(
            "ext-decision".to_string(),
            "External Decision".to_string(),
            LlmBackendType::LlamaCpp,
        );
        inst.capabilities.decision = Some(neomind_storage::llm_backends::DecisionCapabilities {
            decision_only: true,
            supports_vision: true,
            max_ctx: Some(4096),
            primitives: vec!["noul".into(), "choice".into(), "score".into()],
        });
        assert!(inst.capabilities.supports_decision());
        assert!(inst.capabilities.is_decision_only());
        let dto = BackendInstanceDto::from(inst);
        assert_eq!(dto.role.as_deref(), Some("decision"));

        let builtin = LlmBackendInstance::new(
            "builtin-decision-intern-decision-0.8b".to_string(),
            "Intern-Decision-0.8B".to_string(),
            LlmBackendType::LlamaCpp,
        );
        assert!(crate::builtin_llm::handlers::is_any_companion_instance_id(
            &builtin.id
        ));
        let bdto = BackendInstanceDto::from(builtin);
        assert_eq!(bdto.role.as_deref(), Some("decision"));
    }
}

/// Enforce consistent capability flags for `/v1/systemone` decision backends.
fn normalize_decision_only_capabilities(
    caps: &mut neomind_storage::llm_backends::BackendCapabilities,
) {
    let Some(dec) = caps.decision.as_ref() else {
        return;
    };
    if dec.decision_only {
        caps.supports_tools = false;
        caps.supports_streaming = false;
        caps.supports_thinking = false;
        if caps.multimodal_user_override.is_none() {
            caps.supports_multimodal = dec.supports_vision;
            caps.multimodal_source = Some("runtime_api".to_string());
        }
    } else if dec.supports_vision && caps.multimodal_user_override.is_none() {
        caps.supports_multimodal = true;
        caps.multimodal_source = Some("runtime_api".to_string());
    }
    if let Some(ctx) = dec.max_ctx.filter(|&v| v > 0) {
        caps.max_context = ctx;
    }
}

fn is_commercial_cloud_openai_host(endpoint: &str) -> bool {
    const COMMERCIAL_HOSTS: &[&str] = &[
        "api.openai.com",
        "openrouter.ai",
        "api.anthropic.com",
        "generativelanguage.googleapis.com",
        "api.x.ai",
        "dashscope.aliyuncs.com",
        "api.deepseek.com",
        "open.bigmodel.cn",
        "api.minimax.chat",
        "api.minimax.io",
        "api.groq.com",
        "api.together.xyz",
        "api.mistral.ai",
        "api.siliconflow.cn",
    ];
    let Ok(url) = reqwest::Url::parse(endpoint) else {
        return false;
    };
    let Some(host) = url.host_str() else {
        return false;
    };
    let h = host.to_ascii_lowercase();
    COMMERCIAL_HOSTS
        .iter()
        .any(|c| h == *c || h.ends_with(&format!(".{c}")))
}

/// Best-effort SSRF-hardened `/v1/models` probe for external `/v1/systemone`
/// decision backends. Fail-open: returns `Unreachable` for blocked/offline
/// endpoints or well-known commercial cloud hosts.
async fn maybe_probe_external_decision_caps(
    backend_type: &LlmBackendType,
    endpoint: Option<&str>,
    api_key: Option<&str>,
    caps: &mut neomind_storage::llm_backends::BackendCapabilities,
    is_rknn3: &mut bool,
) -> neomind_agent::llm_backends::DecisionProbeOutcome {
    use neomind_agent::llm_backends::DecisionProbeOutcome;
    if !matches!(
        backend_type,
        LlmBackendType::LlamaCpp | LlmBackendType::OpenAi
    ) {
        return DecisionProbeOutcome::Unreachable;
    }
    let Some(ep) = endpoint.map(str::trim).filter(|s| !s.is_empty()) else {
        return DecisionProbeOutcome::Unreachable;
    };
    if matches!(backend_type, LlmBackendType::OpenAi) && is_commercial_cloud_openai_host(ep) {
        return DecisionProbeOutcome::Unreachable;
    }
    let Ok(client) = build_safe_llm_probe_client(ep, std::time::Duration::from_secs(3)).await
    else {
        return DecisionProbeOutcome::Unreachable;
    };
    let outcome =
        neomind_agent::llm_backends::probe_decision_capabilities_with_client(&client, ep, api_key)
            .await;
    if let DecisionProbeOutcome::Supported(ref probed) = outcome {
        if let Some(detected_rknn3) =
            neomind_agent::llm_backends::probe_props_is_rknn3_with_client(&client, ep, api_key)
                .await
        {
            *is_rknn3 = detected_rknn3;
        }
        caps.decision = Some(neomind_storage::llm_backends::DecisionCapabilities {
            decision_only: probed.decision_only,
            supports_vision: probed.supports_vision,
            max_ctx: probed.max_ctx,
            primitives: probed.primitives.clone(),
        });
        normalize_decision_only_capabilities(caps);
    }
    outcome
}

/// Request payload for `POST /api/llm/decision` (proxied to `/v1/systemone`).
#[derive(utoipa::ToSchema, Debug, Deserialize)]
pub struct DecisionApiRequest {
    /// Optional explicit decision backend instance ID.
    #[serde(default)]
    pub backend_id: Option<String>,
    /// Optional model name override forwarded to `/v1/systemone`.
    #[serde(default)]
    pub model: Option<String>,
    /// Shared input state (text string, JSON object, messages array, or `null`/omitted
    /// when images are attached).
    #[serde(default)]
    pub state: serde_json::Value,
    /// Map of question key -> typed decision question (`noul`, `choice` [single/multiple],
    /// `score`, `number`, `box`, `boxes`).
    #[schema(value_type = Object)]
    pub questions:
        neomind_core::decision::IndexMap<String, neomind_core::decision::DecisionQuestion>,
    /// Optional image attachments (RFC 2397 `data:` URL strings or `{ data, mime_type }`
    /// objects). Accepts `"files"` as an alias to match `/v1/systemone`.
    #[serde(default, alias = "files")]
    #[schema(value_type = Vec<Object>)]
    pub images: Vec<neomind_core::decision::DecisionImageInput>,
    /// Optional temperature override for probability calibration.
    #[serde(default)]
    pub temperature: Option<f32>,
    /// Optional score aggregation mode (`"mean"`, `"median"`, `"argmax"`).
    #[serde(default)]
    pub score_readout: Option<String>,
    /// Optional abstention threshold share in `(0, 1]` for `choice` with an "I don't know" option.
    #[serde(default)]
    pub abstain_below: Option<f32>,
    /// Optional packed question set size (`>= 1`) for supported `llama.cpp` models.
    #[serde(default)]
    pub set_size: Option<u32>,
}

/// Response payload for `POST /api/llm/decision`.
#[derive(utoipa::ToSchema, Debug, Serialize)]
pub struct DecisionApiResponse {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    pub model: String,
    /// Normalized answers keyed by question name, each annotated with unified
    /// `certainty` in `0.0..=1.0` (`|2p-1|` for `noul`).
    #[schema(value_type = Object)]
    pub answers: serde_json::Map<String, serde_json::Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schema(value_type = Option<Object>)]
    pub usage: Option<neomind_core::decision::DecisionUsage>,
    pub latency_ms: u64,
}

/// Summary of a configured decision-capable backend returned by `GET /api/llm/decision/status`.
#[derive(utoipa::ToSchema, Debug, Serialize)]
pub struct DecisionBackendSummary {
    pub id: String,
    pub name: String,
    pub model: String,
    pub decision_only: bool,
    pub supports_vision: bool,
    pub is_builtin: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub healthy: Option<bool>,
}

/// Availability and capability snapshot for System One (`/v1/systemone`).
///
/// Always returns HTTP 200 with `available: false` when no decision model is
/// installed or enabled so callers can probe cleanly without error handling.
#[derive(utoipa::ToSchema, Debug, Serialize)]
pub struct DecisionStatusResponse {
    pub available: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    pub globally_enabled: bool,
    pub detached: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub decision_only: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub supports_vision: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_ctx: Option<usize>,
    pub primitives: Vec<String>,
    pub configured_backends: Vec<DecisionBackendSummary>,
}

/// One item inside `POST /api/llm/decision/batch`.
#[derive(utoipa::ToSchema, Debug, Deserialize)]
pub struct DecisionBatchItem {
    #[serde(default)]
    pub id: Option<String>,
    #[serde(default)]
    pub state: serde_json::Value,
    #[schema(value_type = Object)]
    pub questions:
        neomind_core::decision::IndexMap<String, neomind_core::decision::DecisionQuestion>,
    #[serde(default, alias = "files")]
    #[schema(value_type = Vec<Object>)]
    pub images: Vec<neomind_core::decision::DecisionImageInput>,
    #[serde(default)]
    pub temperature: Option<f32>,
    #[serde(default)]
    pub score_readout: Option<String>,
    #[serde(default)]
    pub abstain_below: Option<f32>,
    #[serde(default)]
    pub set_size: Option<u32>,
}

/// Request payload for `POST /api/llm/decision/batch`.
#[derive(utoipa::ToSchema, Debug, Deserialize)]
pub struct DecisionBatchApiRequest {
    #[serde(default)]
    pub backend_id: Option<String>,
    #[serde(default)]
    pub model: Option<String>,
    pub items: Vec<DecisionBatchItem>,
    /// Bounded concurrency for parallel System One execution (`1..=4`, further
    /// bounded by available gateway P2 slots).
    #[serde(default)]
    pub concurrency: Option<usize>,
}

/// Single item result in `POST /api/llm/decision/batch`.
#[derive(utoipa::ToSchema, Debug, Serialize)]
pub struct DecisionBatchItemResult {
    pub index: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    pub ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schema(value_type = Option<Object>)]
    pub answers: Option<serde_json::Map<String, serde_json::Value>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub latency_ms: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// Response payload for `POST /api/llm/decision/batch`.
#[derive(utoipa::ToSchema, Debug, Serialize)]
pub struct DecisionBatchApiResponse {
    pub model: String,
    pub total: usize,
    pub succeeded: usize,
    pub failed: usize,
    pub latency_ms: u64,
    pub results: Vec<DecisionBatchItemResult>,
}

fn resolve_decision_runtime_with_fallback(
    backend_id: Option<&str>,
) -> Result<std::sync::Arc<dyn neomind_core::decision::DecisionRuntime>, ErrorResponse> {
    let explicit = backend_id.map(str::trim).filter(|s| !s.is_empty());
    let runtime = if let Some(pid) = explicit {
        get_manager()?.resolve_decision_runtime(Some(pid))
    } else {
        get_manager()
            .ok()
            .and_then(|m| m.resolve_decision_runtime(None))
            .or_else(neomind_agent::llm_backends::resolve_shared_decision_runtime)
    };
    runtime.ok_or_else(|| {
        let msg = if !neomind_core::decision::is_systemone_globally_enabled() {
            "System One decision engine is globally disabled".to_string()
        } else if neomind_core::decision::is_decision_runtime_detached() {
            "System One decision runtime is temporarily detached".to_string()
        } else if let Some(pid) = explicit {
            format!("Decision backend '{pid}' not found or does not support /v1/systemone")
        } else {
            "No /v1/systemone decision backend configured or running".to_string()
        };
        ErrorResponse::new(
            "SYSTEMONE_NOT_CONFIGURED",
            msg,
            axum::http::StatusCode::SERVICE_UNAVAILABLE,
        )
    })
}

fn format_decision_answers(
    answers_in: neomind_core::decision::IndexMap<String, neomind_core::decision::DecisionAnswer>,
) -> serde_json::Map<String, serde_json::Value> {
    let mut answers = serde_json::Map::new();
    for (k, ans) in answers_in {
        let certainty = ans.certainty();
        let mut obj = serde_json::to_value(&ans).unwrap_or_else(|_| serde_json::json!({}));
        if let Some(map) = obj.as_object_mut() {
            map.insert("certainty".to_string(), serde_json::json!(certainty));
        }
        answers.insert(k, obj);
    }
    answers
}

/// Probe System One (`/v1/systemone`) availability and capabilities.
///
/// Always returns HTTP 200 so callers (CLI, Extensions, UI, AI Agents) can check
/// whether a decision model is installed before invoking `/api/llm/decision`.
#[utoipa::path(
    get,
    path = "/api/llm/decision/status",
    tag = "llm-backends",
    responses(
        (status = 200, description = "Decision engine availability", body = DecisionStatusResponse),
    )
)]
pub async fn decision_status_handler(
    State(_state): State<ServerState>,
) -> HandlerResult<serde_json::Value> {
    let globally_enabled = neomind_core::decision::is_systemone_globally_enabled();
    let detached = neomind_core::decision::is_decision_runtime_detached();
    let configured_backends: Vec<DecisionBackendSummary> = get_manager()
        .ok()
        .map(|m| {
            m.list_instances()
                .into_iter()
                .filter(|i| i.capabilities.supports_decision())
                .map(|i| {
                    let dec = i.capabilities.decision.as_ref();
                    DecisionBackendSummary {
                        id: i.id.clone(),
                        name: i.name,
                        model: neomind_core::decision::sanitize_decision_model_name(&i.model, None),
                        decision_only: dec.map(|d| d.decision_only).unwrap_or(false),
                        supports_vision: dec
                            .map(|d| d.supports_vision)
                            .unwrap_or(i.capabilities.supports_multimodal),
                        is_builtin: i.is_builtin,
                        healthy: m.get_health_status(&i.id),
                    }
                })
                .collect()
        })
        .unwrap_or_default();

    let runtime = if globally_enabled && !detached {
        get_manager()
            .ok()
            .and_then(|m| m.resolve_decision_runtime(None))
            .or_else(neomind_agent::llm_backends::resolve_shared_decision_runtime)
    } else {
        None
    };

    let body = if let Some(rt) = runtime {
        let caps = rt.capabilities();
        let model = neomind_core::decision::sanitize_decision_model_name(rt.model_name(), None);
        DecisionStatusResponse {
            available: true,
            reason: None,
            globally_enabled,
            detached,
            model: Some(model),
            decision_only: Some(caps.decision_only),
            supports_vision: Some(caps.supports_vision),
            max_ctx: caps.max_ctx,
            primitives: caps.primitives,
            configured_backends,
        }
    } else {
        let reason = if !globally_enabled {
            "globally_disabled"
        } else if detached {
            "runtime_detached"
        } else {
            "no_decision_backend"
        };
        DecisionStatusResponse {
            available: false,
            reason: Some(reason.to_string()),
            globally_enabled,
            detached,
            model: None,
            decision_only: None,
            supports_vision: None,
            max_ctx: None,
            primitives: Vec::new(),
            configured_backends,
        }
    };
    ok(serde_json::to_value(body).unwrap_or_else(|_| serde_json::json!({})))
}

fn global_decision_batch_semaphore() -> &'static tokio::sync::Semaphore {
    static SEM: std::sync::OnceLock<tokio::sync::Semaphore> = std::sync::OnceLock::new();
    SEM.get_or_init(|| tokio::sync::Semaphore::new(4))
}

pub(crate) fn summarize_decision_error(err: &neomind_core::decision::DecisionError) -> String {
    match err {
        neomind_core::decision::DecisionError::InvalidRequest(msg) => msg.clone(),
        neomind_core::decision::DecisionError::UnsupportedModel(msg) => {
            if msg.to_ascii_lowercase().contains("image") {
                "Decision model does not support image inputs".to_string()
            } else {
                "Decision model does not support this request".to_string()
            }
        }
        neomind_core::decision::DecisionError::Timeout(ms) => {
            format!("Decision request timed out after {ms}ms")
        }
        neomind_core::decision::DecisionError::Unavailable(msg)
            if matches!(
                msg.as_str(),
                "gateway_load_shed_p2" | "circuit_breaker_open" | "global_disabled"
            ) =>
        {
            msg.clone()
        }
        neomind_core::decision::DecisionError::Unavailable(_) => {
            "Decision backend is temporarily unavailable".to_string()
        }
        neomind_core::decision::DecisionError::Http { status, .. } => {
            format!("Decision backend returned HTTP {status}")
        }
        neomind_core::decision::DecisionError::InvalidResponse(_) => {
            "Decision backend returned an invalid response".to_string()
        }
    }
}

/// Run a structured `/v1/systemone` decision request against the resolved
/// decision backend (explicit `backend_id`, user-configured decision backend,
/// `builtin-decision-*` companion, or `NEOMIND_SYSTEMONE_ENDPOINT` env fallback).
#[utoipa::path(
    post,
    path = "/api/llm/decision",
    tag = "llm-backends",
    request_body = DecisionApiRequest,
    responses(
        (status = 200, description = "Decision probabilities", body = DecisionApiResponse),
        (status = 400, description = "Invalid request"),
        (status = 502, description = "Decision backend error"),
        (status = 503, description = "No decision backend configured"),
    )
)]
pub async fn decision_handler(
    State(_state): State<ServerState>,
    Json(req): Json<DecisionApiRequest>,
) -> HandlerResult<serde_json::Value> {
    if req.questions.is_empty() {
        return Err(ErrorResponse::bad_request(
            "questions must not be empty".to_string(),
        ));
    }
    if req.images.len() > neomind_core::decision::MAX_DECISION_IMAGES {
        return Err(ErrorResponse::bad_request(format!(
            "images exceeds maximum of {} items",
            neomind_core::decision::MAX_DECISION_IMAGES
        )));
    }
    let runtime = resolve_decision_runtime_with_fallback(req.backend_id.as_deref())?;
    if !req.images.is_empty() && !runtime.capabilities().supports_vision {
        return Err(ErrorResponse::bad_request(
            "Decision model does not support image inputs".to_string(),
        ));
    }
    let runtime_model = runtime.model_name().to_string();
    let images = req
        .images
        .into_iter()
        .map(neomind_core::decision::DecisionImageInput::into_decision_image)
        .collect::<Result<Vec<_>, _>>()
        .map_err(ErrorResponse::bad_request)?;
    let dec_req = neomind_core::decision::DecisionRequest {
        model: req.model,
        state: req.state,
        questions: req.questions,
        images,
        temperature: req.temperature,
        score_readout: req.score_readout,
        abstain_below: req.abstain_below,
        set_size: req.set_size,
        timeout_ms: Some(15_000),
        meta: neomind_core::decision::DecisionRequestMeta::p1("api_decision"),
    };
    neomind_core::decision::validate_decision_request(&dec_req)
        .map_err(ErrorResponse::bad_request)?;
    let resp = runtime.decide(dec_req).await.map_err(|e| match e {
        neomind_core::decision::DecisionError::InvalidRequest(msg) => {
            ErrorResponse::bad_request(msg)
        }
        neomind_core::decision::DecisionError::Unavailable(ref msg)
            if matches!(
                msg.as_str(),
                "gateway_load_shed_p2" | "circuit_breaker_open" | "global_disabled"
            ) =>
        {
            ErrorResponse::service_unavailable(msg.clone())
        }
        neomind_core::decision::DecisionError::Unavailable(_) => {
            ErrorResponse::service_unavailable(summarize_decision_error(&e))
        }
        neomind_core::decision::DecisionError::UnsupportedModel(_) => {
            ErrorResponse::bad_request(summarize_decision_error(&e))
        }
        other => {
            tracing::warn!(error = %other, "Decision backend call failed");
            ErrorResponse::new(
                "BAD_GATEWAY",
                summarize_decision_error(&other),
                axum::http::StatusCode::BAD_GATEWAY,
            )
        }
    })?;

    let answers = format_decision_answers(resp.answers);
    let model = neomind_core::decision::sanitize_decision_model_name(
        &resp.model,
        Some(runtime_model.as_str()),
    );
    let body = DecisionApiResponse {
        id: resp.id,
        model,
        answers,
        usage: resp.usage,
        latency_ms: resp.latency_ms,
    };
    ok(serde_json::to_value(body).unwrap_or_else(|_| serde_json::json!({})))
}

/// Run a bounded batch of `/v1/systemone` decision requests concurrently through
/// the shared `DecisionGateway` (circuit breaker, shedding, and single-flight).
#[utoipa::path(
    post,
    path = "/api/llm/decision/batch",
    tag = "llm-backends",
    request_body = DecisionBatchApiRequest,
    responses(
        (status = 200, description = "Batch decision results", body = DecisionBatchApiResponse),
        (status = 400, description = "Invalid batch request"),
        (status = 503, description = "No decision backend configured"),
    )
)]
pub async fn decision_batch_handler(
    State(_state): State<ServerState>,
    Json(req): Json<DecisionBatchApiRequest>,
) -> HandlerResult<serde_json::Value> {
    use futures::StreamExt;

    const MAX_BATCH_ITEMS: usize = 32;
    const MAX_BATCH_TOTAL_IMAGES: usize = 16;
    const BATCH_ITEM_TIMEOUT_MS: u64 = 10_000;
    if req.items.is_empty() {
        return Err(ErrorResponse::bad_request(
            "items must not be empty".to_string(),
        ));
    }
    if req.items.len() > MAX_BATCH_ITEMS {
        return Err(ErrorResponse::bad_request(format!(
            "items exceeds maximum batch size ({MAX_BATCH_ITEMS})"
        )));
    }
    let total_images: usize = req.items.iter().map(|i| i.images.len()).sum();
    if total_images > MAX_BATCH_TOTAL_IMAGES {
        return Err(ErrorResponse::bad_request(format!(
            "batch total images ({total_images}) exceeds maximum ({MAX_BATCH_TOTAL_IMAGES})"
        )));
    }
    let runtime = resolve_decision_runtime_with_fallback(req.backend_id.as_deref())?;
    if total_images > 0 && !runtime.capabilities().supports_vision {
        return Err(ErrorResponse::bad_request(
            "Decision model does not support image inputs".to_string(),
        ));
    }
    let runtime_model = runtime.model_name().to_string();
    let clean_model = neomind_core::decision::sanitize_decision_model_name(&runtime_model, None);
    let gateway_p2_slots = neomind_core::decision::global_gateway_p2_slots().clamp(1, 4);
    let concurrency = req
        .concurrency
        .unwrap_or(gateway_p2_slots)
        .clamp(1, gateway_p2_slots);
    let total = req.items.len();
    let model_override = req.model;
    let started = std::time::Instant::now();

    let mut results: Vec<DecisionBatchItemResult> =
        futures::stream::iter(req.items.into_iter().enumerate().map(|(index, item)| {
            let rt = runtime.clone();
            let model_override = model_override.clone();
            async move {
                let item_id = item.id;
                if item.questions.is_empty() {
                    return DecisionBatchItemResult {
                        index,
                        id: item_id,
                        ok: false,
                        answers: None,
                        latency_ms: None,
                        error: Some("questions must not be empty".to_string()),
                    };
                }
                if item.images.len() > neomind_core::decision::MAX_DECISION_IMAGES {
                    return DecisionBatchItemResult {
                        index,
                        id: item_id,
                        ok: false,
                        answers: None,
                        latency_ms: None,
                        error: Some(format!(
                            "images count ({}) exceeds maximum ({})",
                            item.images.len(),
                            neomind_core::decision::MAX_DECISION_IMAGES
                        )),
                    };
                }
                let images = match item
                    .images
                    .into_iter()
                    .map(neomind_core::decision::DecisionImageInput::into_decision_image)
                    .collect::<Result<Vec<_>, _>>()
                {
                    Ok(imgs) => imgs,
                    Err(e) => {
                        return DecisionBatchItemResult {
                            index,
                            id: item_id,
                            ok: false,
                            answers: None,
                            latency_ms: None,
                            error: Some(e),
                        };
                    }
                };
                let dec_req = neomind_core::decision::DecisionRequest {
                    model: model_override,
                    state: item.state,
                    questions: item.questions,
                    images,
                    temperature: item.temperature,
                    score_readout: item.score_readout,
                    abstain_below: item.abstain_below,
                    set_size: item.set_size,
                    timeout_ms: Some(BATCH_ITEM_TIMEOUT_MS),
                    meta: neomind_core::decision::DecisionRequestMeta::p2("api_decision_batch"),
                };
                if let Err(e) = neomind_core::decision::validate_decision_request(&dec_req) {
                    return DecisionBatchItemResult {
                        index,
                        id: item_id,
                        ok: false,
                        answers: None,
                        latency_ms: None,
                        error: Some(e),
                    };
                }
                let _batch_permit = match tokio::time::timeout(
                    std::time::Duration::from_millis(BATCH_ITEM_TIMEOUT_MS),
                    global_decision_batch_semaphore().acquire(),
                )
                .await
                {
                    Ok(Ok(p)) => p,
                    _ => {
                        return DecisionBatchItemResult {
                            index,
                            id: item_id,
                            ok: false,
                            answers: None,
                            latency_ms: None,
                            error: Some("Decision batch queue timed out".to_string()),
                        };
                    }
                };
                match rt.decide(dec_req).await {
                    Ok(resp) => DecisionBatchItemResult {
                        index,
                        id: item_id,
                        ok: true,
                        answers: Some(format_decision_answers(resp.answers)),
                        latency_ms: Some(resp.latency_ms),
                        error: None,
                    },
                    Err(e) => {
                        tracing::debug!(error = %e, item_index = index, "Decision batch item failed");
                        DecisionBatchItemResult {
                            index,
                            id: item_id,
                            ok: false,
                            answers: None,
                            latency_ms: None,
                            error: Some(summarize_decision_error(&e)),
                        }
                    }
                }
            }
        }))
        .buffer_unordered(concurrency)
        .collect()
        .await;

    results.sort_by_key(|r| r.index);
    let succeeded = results.iter().filter(|r| r.ok).count();
    let failed = total - succeeded;
    let body = DecisionBatchApiResponse {
        model: clean_model,
        total,
        succeeded,
        failed,
        latency_ms: started.elapsed().as_millis() as u64,
        results,
    };
    ok(serde_json::to_value(body).unwrap_or_else(|_| serde_json::json!({})))
}

#[cfg(test)]
mod decision_api_tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    async fn spawn_mock_systemone(body: String) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            if let Ok((mut sock, _)) = listener.accept().await {
                let mut buf = vec![0u8; 8192];
                let _ = sock.read(&mut buf).await;
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                let _ = sock.write_all(resp.as_bytes()).await;
            }
        });
        format!("http://{addr}")
    }

    #[tokio::test]
    async fn maybe_probe_external_decision_caps_marks_decision_only_backend() {
        let models_body = serde_json::json!({
            "data": [{
                "id": "Intern-Decision-0.8B",
                "architecture": {
                    "input_modalities": ["text", "image"],
                    "output_modalities": ["decisions"]
                },
                "meta": { "n_ctx_train": 4096, "modalities": { "vision": true } }
            }]
        })
        .to_string();
        let ep = spawn_mock_systemone(models_body).await;
        let mut caps = neomind_storage::llm_backends::BackendCapabilities {
            supports_streaming: true,
            supports_multimodal: false,
            multimodal_user_override: None,
            multimodal_source: None,
            supports_thinking: true,
            supports_tools: true,
            decision: None,
            max_context: 128000,
            reasoning: None,
        };
        let mut is_rknn3 = false;
        maybe_probe_external_decision_caps(
            &LlmBackendType::LlamaCpp,
            Some(&ep),
            None,
            &mut caps,
            &mut is_rknn3,
        )
        .await;
        assert!(caps.is_decision_only());
        assert!(caps.supports_multimodal);
        assert!(!caps.supports_tools);
        assert!(!caps.supports_streaming);
        assert!(!caps.supports_thinking);
        assert_eq!(caps.max_context, 4096);
    }

    #[tokio::test]
    async fn decision_handler_rejects_empty_questions_with_400() {
        let state = ServerState::new_for_testing().await;
        let req = DecisionApiRequest {
            backend_id: None,
            model: None,
            state: serde_json::json!("temp=80"),
            questions: neomind_core::decision::IndexMap::new(),
            images: vec![],
            temperature: None,
            score_readout: None,
            abstain_below: None,
            set_size: None,
        };
        let err = decision_handler(State(state), Json(req))
            .await
            .expect_err("empty questions must 400");
        assert_eq!(err.status, axum::http::StatusCode::BAD_REQUEST);
    }

    #[tokio::test]
    async fn decision_handler_sanitizes_local_gguf_model_path() {
        let state = ServerState::new_for_testing().await;
        let body = serde_json::json!({
            "id": "sysone-path-test",
            "model": "/Users/alice/data/models/视觉模型/视觉模型.GGUF",
            "answers": {
                "is_alert": { "type": "noul", "noul": 0.8 }
            },
            "usage": { "input_tokens": 10, "output_tokens": 0 }
        })
        .to_string();
        let ep = spawn_mock_systemone(body).await;
        let manager = get_manager().unwrap();
        let mut inst = LlmBackendInstance::new(
            "ext-mock-decision-path".into(),
            "Mock Decision Path".into(),
            LlmBackendType::LlamaCpp,
        );
        inst.endpoint = Some(ep);
        inst.model = "vllm-d3-lite".into();
        inst.capabilities.decision = Some(neomind_storage::llm_backends::DecisionCapabilities {
            decision_only: true,
            supports_vision: false,
            max_ctx: Some(4096),
            primitives: vec!["noul".into()],
        });
        manager.upsert_instance(inst).await.unwrap();

        let mut questions = neomind_core::decision::IndexMap::new();
        questions.insert(
            "is_alert".into(),
            neomind_core::decision::DecisionQuestion::Noul {
                instructions: "Alert?".into(),
                criteria: None,
            },
        );
        let resp = decision_handler(
            State(state),
            Json(DecisionApiRequest {
                backend_id: Some("ext-mock-decision-path".into()),
                model: None,
                state: serde_json::json!("temp=90"),
                questions,
                images: vec![],
                temperature: None,
                score_readout: None,
                abstain_below: None,
                set_size: None,
            }),
        )
        .await
        .expect("decision_handler must succeed")
        .0
        .data
        .expect("data present");
        assert_eq!(resp["model"], "vllm-d3-lite");
    }

    #[tokio::test]
    async fn decision_handler_forwards_d1_2b_primitives_and_rejects_bad_params() {
        let state = ServerState::new_for_testing().await;
        let body = serde_json::json!({
            "id": "sysone-d1-rest",
            "model": "d1-2b",
            "answers": {
                "tags": {
                    "type": "choice",
                    "choices": ["ppe", "smoke"],
                    "probabilities": { "ppe": 0.94, "smoke": 0.88, "normal": 0.04 }
                },
                "count": { "type": "number", "number": 3.0, "interval": [2.0, 4.0], "unit": "workers" },
                "helmet": {
                    "type": "box",
                    "box": { "top": 0.1, "bottom": 0.3, "left": 0.4, "right": 0.6 },
                    "found": 0.95,
                    "confidence": 0.81
                }
            }
        })
        .to_string();
        let ep = spawn_mock_systemone(body).await;
        let manager = get_manager().unwrap();
        let mut inst = LlmBackendInstance::new(
            "ext-mock-d1-2b".into(),
            "Mock d1-2B".into(),
            LlmBackendType::LlamaCpp,
        );
        inst.endpoint = Some(ep);
        inst.model = "d1-2b".into();
        inst.capabilities.decision = Some(neomind_storage::llm_backends::DecisionCapabilities {
            decision_only: true,
            supports_vision: true,
            max_ctx: Some(8192),
            primitives: neomind_core::decision::D1_DECISION_PRIMITIVES
                .iter()
                .map(|s| (*s).to_string())
                .collect(),
        });
        manager.upsert_instance(inst).await.unwrap();

        let bad_req = DecisionApiRequest {
            backend_id: Some("ext-mock-d1-2b".into()),
            model: None,
            state: serde_json::json!("x"),
            questions: neomind_core::decision::IndexMap::from([(
                "q".into(),
                neomind_core::decision::DecisionQuestion::Noul {
                    instructions: "ok?".into(),
                    criteria: None,
                },
            )]),
            images: vec![],
            temperature: None,
            score_readout: Some("invalid".into()),
            abstain_below: None,
            set_size: None,
        };
        let err = decision_handler(State(state.clone()), Json(bad_req))
            .await
            .expect_err("invalid score_readout must return 400");
        assert_eq!(err.status, axum::http::StatusCode::BAD_REQUEST);

        let req = DecisionApiRequest {
            backend_id: Some("ext-mock-d1-2b".into()),
            model: None,
            state: serde_json::json!("site snapshot"),
            questions: neomind_core::decision::IndexMap::from([
                (
                    "tags".into(),
                    neomind_core::decision::DecisionQuestion::Choice {
                        instructions: "tags?".into(),
                        criteria: neomind_core::decision::IndexMap::from([
                            ("ppe".into(), "PPE".into()),
                            ("smoke".into(), "Smoke".into()),
                            ("normal".into(), "Normal".into()),
                        ]),
                        multiple: true,
                    },
                ),
                (
                    "count".into(),
                    neomind_core::decision::DecisionQuestion::Number {
                        instructions: "workers?".into(),
                        range: [0.0, 10.0],
                        step: Some(1.0),
                        unit: Some("workers".into()),
                    },
                ),
                (
                    "helmet".into(),
                    neomind_core::decision::DecisionQuestion::Box {
                        instructions: "helmet?".into(),
                    },
                ),
            ]),
            images: vec![],
            temperature: None,
            score_readout: Some("median".into()),
            abstain_below: Some(0.25),
            set_size: Some(2),
        };
        let resp = decision_handler(State(state), Json(req))
            .await
            .expect("d1-2b decision_handler 200")
            .0
            .data
            .expect("data");
        assert_eq!(
            resp["answers"]["tags"]["choices"],
            serde_json::json!(["ppe", "smoke"])
        );
        assert_eq!(resp["answers"]["count"]["number"], 3.0);
        assert!((resp["answers"]["helmet"]["certainty"].as_f64().unwrap() - 0.81).abs() < 1e-4);
    }

    #[tokio::test]
    async fn decision_handler_accepts_files_alias_without_state_and_rejects_remote_url() {
        let state = ServerState::new_for_testing().await;
        let body = serde_json::json!({
            "id": "sysone-files-alias",
            "model": "d1-2b",
            "answers": {
                "cat": {
                    "type": "box",
                    "box": null,
                    "found": 0.08,
                    "confidence": 0.0
                }
            }
        })
        .to_string();
        let ep = spawn_mock_systemone(body).await;
        let manager = get_manager().unwrap();
        let mut inst = LlmBackendInstance::new(
            "ext-mock-files-alias".into(),
            "Mock Files Alias".into(),
            LlmBackendType::LlamaCpp,
        );
        inst.endpoint = Some(ep);
        inst.model = "d1-2b".into();
        inst.capabilities.decision = Some(neomind_storage::llm_backends::DecisionCapabilities {
            decision_only: true,
            supports_vision: true,
            max_ctx: Some(8192),
            primitives: neomind_core::decision::D1_DECISION_PRIMITIVES
                .iter()
                .map(|s| (*s).to_string())
                .collect(),
        });
        manager.upsert_instance(inst).await.unwrap();

        let req: DecisionApiRequest = serde_json::from_value(serde_json::json!({
            "backend_id": "ext-mock-files-alias",
            "files": ["data:image/jpeg;base64,AAAA"],
            "questions": { "cat": { "type": "box", "instructions": "Where is the cat?" } }
        }))
        .unwrap();
        let resp = decision_handler(State(state.clone()), Json(req))
            .await
            .expect("image-only files alias must succeed")
            .0
            .data
            .expect("data");
        assert!((resp["answers"]["cat"]["certainty"].as_f64().unwrap() - 0.84).abs() < 1e-4);

        let bad_req: DecisionApiRequest = serde_json::from_value(serde_json::json!({
            "backend_id": "ext-mock-files-alias",
            "files": ["https://example.com/cat.jpg"],
            "questions": { "cat": { "type": "box", "instructions": "Where is the cat?" } }
        }))
        .unwrap();
        let err = decision_handler(State(state), Json(bad_req))
            .await
            .expect_err("remote URL must be rejected");
        assert_eq!(err.status, axum::http::StatusCode::BAD_REQUEST);
    }

    #[tokio::test]
    async fn decision_handler_returns_200_with_unified_certainty() {
        let state = ServerState::new_for_testing().await;
        let body = serde_json::json!({
            "id": "sysone-t1",
            "model": "mock-decision",
            "answers": {
                "is_alert": { "type": "noul", "noul": 0.9 }
            },
            "usage": { "input_tokens": 20, "output_tokens": 0 }
        })
        .to_string();
        let ep = spawn_mock_systemone(body).await;
        let manager = get_manager().unwrap();
        let mut inst = LlmBackendInstance::new(
            "ext-mock-decision".into(),
            "Mock Decision".into(),
            LlmBackendType::LlamaCpp,
        );
        inst.endpoint = Some(ep);
        inst.model = "mock-decision".into();
        inst.capabilities.decision = Some(neomind_storage::llm_backends::DecisionCapabilities {
            decision_only: true,
            supports_vision: false,
            max_ctx: Some(4096),
            primitives: vec!["noul".into()],
        });
        manager.upsert_instance(inst).await.unwrap();

        let mut questions = neomind_core::decision::IndexMap::new();
        questions.insert(
            "is_alert".into(),
            neomind_core::decision::DecisionQuestion::Noul {
                instructions: "Alert?".into(),
                criteria: None,
            },
        );
        let resp = decision_handler(
            State(state.clone()),
            Json(DecisionApiRequest {
                backend_id: Some("ext-mock-decision".into()),
                model: None,
                state: serde_json::json!("temp=90"),
                questions,
                images: vec![],
                temperature: None,
                score_readout: None,
                abstain_below: None,
                set_size: None,
            }),
        )
        .await
        .expect("decision_handler 200");
        let json = resp.0.data.unwrap();
        let cert = json["answers"]["is_alert"]["certainty"].as_f64().unwrap();
        assert!(
            (cert - 0.8).abs() < 1e-4,
            "expected |2*0.9 - 1|=0.8, got {cert}"
        );

        // External decision-only backend must be hidden by default, shown with ?include_decision=true.
        let hidden = list_backends_handler(
            State(state.clone()),
            Query(ListBackendsQuery {
                r#type: None,
                active_only: None,
                include_vlm: None,
                include_decision: None,
            }),
        )
        .await
        .unwrap();
        assert!(
            !hidden.0.data.unwrap()["backends"]
                .as_array()
                .unwrap()
                .iter()
                .any(|v| v["id"] == "ext-mock-decision")
        );
        let shown = list_backends_handler(
            State(state),
            Query(ListBackendsQuery {
                r#type: None,
                active_only: None,
                include_vlm: None,
                include_decision: Some(true),
            }),
        )
        .await
        .unwrap();
        assert!(
            shown.0.data.unwrap()["backends"]
                .as_array()
                .unwrap()
                .iter()
                .any(|v| v["id"] == "ext-mock-decision")
        );
    }

    #[tokio::test]
    async fn decision_status_and_batch_handlers_work_end_to_end() {
        let state = ServerState::new_for_testing().await;
        // Status probe always succeeds cleanly (200 OK).
        let st = decision_status_handler(State(state.clone()))
            .await
            .expect("decision_status_handler must return 200")
            .0
            .data
            .expect("status data");
        assert!(st["available"].is_boolean());
        assert!(st["configured_backends"].is_array());

        // Empty batch rejected with 400.
        let empty_err = decision_batch_handler(
            State(state.clone()),
            Json(DecisionBatchApiRequest {
                backend_id: None,
                model: None,
                items: vec![],
                concurrency: None,
            }),
        )
        .await
        .expect_err("empty batch must 400");
        assert_eq!(empty_err.status, axum::http::StatusCode::BAD_REQUEST);

        // Multi-item batch against mock /v1/systemone server preserves ordering.
        let ep = spawn_mock_router_server(|_req| {
            (
                200,
                serde_json::json!({
                    "id": "batch-r",
                    "model": "d1-2b",
                    "answers": {
                        "is_hot": { "type": "noul", "noul": 0.92 }
                    }
                })
                .to_string(),
            )
        })
        .await;
        let manager = get_manager().unwrap();
        let mut inst = LlmBackendInstance::new(
            "ext-mock-batch-decision".into(),
            "Mock Batch Decision".into(),
            LlmBackendType::LlamaCpp,
        );
        inst.endpoint = Some(ep);
        inst.model = "d1-2b".into();
        inst.capabilities.decision = Some(neomind_storage::llm_backends::DecisionCapabilities {
            decision_only: true,
            supports_vision: false,
            max_ctx: Some(4096),
            primitives: vec!["noul".into()],
        });
        manager.upsert_instance(inst).await.unwrap();

        let make_q = || {
            let mut q = neomind_core::decision::IndexMap::new();
            q.insert(
                "is_hot".into(),
                neomind_core::decision::DecisionQuestion::Noul {
                    instructions: "Overheat?".into(),
                    criteria: None,
                },
            );
            q
        };
        let batch_resp = decision_batch_handler(
            State(state),
            Json(DecisionBatchApiRequest {
                backend_id: Some("ext-mock-batch-decision".into()),
                model: None,
                items: vec![
                    DecisionBatchItem {
                        id: Some("dev-1".into()),
                        state: serde_json::json!("temp=90"),
                        questions: make_q(),
                        images: vec![],
                        temperature: None,
                        score_readout: None,
                        abstain_below: None,
                        set_size: None,
                    },
                    DecisionBatchItem {
                        id: Some("dev-2".into()),
                        state: serde_json::json!("temp=95"),
                        questions: make_q(),
                        images: vec![],
                        temperature: None,
                        score_readout: None,
                        abstain_below: None,
                        set_size: None,
                    },
                ],
                concurrency: Some(2),
            }),
        )
        .await
        .expect("batch decision must succeed")
        .0
        .data
        .expect("batch data");
        assert_eq!(batch_resp["total"], 2);
        assert_eq!(batch_resp["succeeded"], 2);
        assert_eq!(batch_resp["failed"], 0);
        assert_eq!(batch_resp["results"][0]["id"], "dev-1");
        assert_eq!(batch_resp["results"][1]["id"], "dev-2");
        assert!(batch_resp["results"][0]["ok"].as_bool().unwrap());
        assert!(
            (batch_resp["results"][0]["answers"]["is_hot"]["certainty"]
                .as_f64()
                .unwrap()
                - 0.84)
                .abs()
                < 1e-4
        );
    }

    async fn spawn_mock_router_server(
        handler: impl Fn(&str) -> (u16, String) + Send + Sync + 'static,
    ) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let handler = std::sync::Arc::new(handler);
        tokio::spawn(async move {
            loop {
                let Ok((mut sock, _)) = listener.accept().await else {
                    break;
                };
                let handler = handler.clone();
                tokio::spawn(async move {
                    let mut buf = vec![0u8; 8192];
                    let n = match sock.read(&mut buf).await {
                        Ok(n) if n > 0 => n,
                        _ => return,
                    };
                    let req_line = String::from_utf8_lossy(&buf[..n]);
                    let path = req_line
                        .lines()
                        .next()
                        .and_then(|l| l.split_whitespace().nth(1))
                        .unwrap_or("/");
                    let (status, body) = handler(path);
                    let reason = match status {
                        200 => "OK",
                        404 => "Not Found",
                        501 => "Not Implemented",
                        _ => "Error",
                    };
                    let resp = format!(
                        "HTTP/1.1 {status} {reason}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        body.len(),
                        body
                    );
                    let _ = sock.write_all(resp.as_bytes()).await;
                });
            }
        });
        format!("http://{addr}")
    }

    #[tokio::test]
    async fn test_backend_handler_succeeds_for_unprobed_decision_only_server() {
        let state = ServerState::new_for_testing().await;
        let models_body = serde_json::json!({
            "data": [{
                "id": "Intern-Decision-0.8B",
                "architecture": {
                    "input_modalities": ["text", "image"],
                    "output_modalities": ["decisions"]
                },
                "meta": { "n_ctx_train": 4096 }
            }]
        })
        .to_string();
        let sysone_body = serde_json::json!({
            "id": "sysone-health",
            "model": "Intern-Decision-0.8B",
            "answers": {
                "health": { "type": "noul", "noul": 0.99 }
            },
            "usage": { "input_tokens": 5, "output_tokens": 0 }
        })
        .to_string();
        let ep = spawn_mock_router_server(move |path| match path {
            "/v1/models" => (200, models_body.clone()),
            "/v1/systemone" => (200, sysone_body.clone()),
            "/v1/chat/completions" => (501, r#"{"error":"decision-only"}"#.to_string()),
            _ => (404, "{}".to_string()),
        })
        .await;

        let manager = get_manager().unwrap();
        let mut inst = LlmBackendInstance::new(
            "ext-unprobed-decision".into(),
            "Unprobed Decision".into(),
            LlmBackendType::LlamaCpp,
        );
        inst.endpoint = Some(ep);
        inst.model = "Intern-Decision-0.8B".into();
        manager.upsert_instance(inst).await.unwrap();

        let resp = test_backend_handler(State(state), Path("ext-unprobed-decision".into()))
            .await
            .expect("test_backend_handler should succeed for decision-only server");
        let data = resp.0.data.unwrap();
        assert_eq!(data["result"]["success"].as_bool(), Some(true));

        let updated = manager.get_instance("ext-unprobed-decision").unwrap();
        assert!(updated.capabilities.is_decision_only());
        assert!(updated.capabilities.supports_multimodal);
        assert!(!updated.capabilities.supports_tools);
        assert!(!updated.capabilities.supports_streaming);
        assert!(!updated.capabilities.supports_thinking);
    }

    #[tokio::test]
    async fn list_llamacpp_server_info_detects_decision_only_server() {
        let models_body = serde_json::json!({
            "data": [{
                "id": "Intern-Decision-0.8B",
                "architecture": {
                    "input_modalities": ["text", "image"],
                    "output_modalities": ["decisions"]
                },
                "meta": { "n_ctx_train": 4096 }
            }]
        })
        .to_string();
        let ep = spawn_mock_router_server(move |path| match path {
            "/health" => (200, r#"{"status":"ok"}"#.to_string()),
            "/v1/models" => (200, models_body.clone()),
            "/props" => (404, "{}".to_string()),
            _ => (404, "{}".to_string()),
        })
        .await;

        let resp = list_llamacpp_server_info_handler(Query(LlamaCppServerInfoQuery {
            endpoint: Some(ep),
            api_key: None,
        }))
        .await
        .expect("server info should succeed");
        let data = resp.0.data.unwrap();
        assert_eq!(
            data["capabilities"]["decision"]["decision_only"].as_bool(),
            Some(true)
        );
        assert_eq!(
            data["capabilities"]["supports_multimodal"].as_bool(),
            Some(true)
        );
        assert_eq!(
            data["capabilities"]["supports_tools"].as_bool(),
            Some(false)
        );
        assert_eq!(
            data["capabilities"]["supports_thinking"].as_bool(),
            Some(false)
        );
        assert_eq!(
            data["capabilities"]["supports_streaming"].as_bool(),
            Some(false)
        );
    }

    #[tokio::test]
    async fn test_backend_handler_detects_external_rknn3_decision_server() {
        let state = ServerState::new_for_testing().await;
        let models_body = serde_json::json!({
            "data": [{
                "id": "Intern-Decision-0.8B",
                "architecture": {
                    "input_modalities": ["text", "image"],
                    "output_modalities": ["decisions"]
                },
                "meta": { "n_ctx_train": 4096 }
            }]
        })
        .to_string();
        let props_body = serde_json::json!({
            "runtime": "rknn3",
            "mode": "decision",
            "build_info": "neomind-rkllm-server 0.5.6 (rknn3)"
        })
        .to_string();
        let sysone_body = serde_json::json!({
            "id": "sysone-rk-health",
            "model": "Intern-Decision-0.8B",
            "answers": {
                "health": { "type": "noul", "noul": 0.99 }
            },
            "usage": { "input_tokens": 5, "output_tokens": 0 }
        })
        .to_string();
        let ep = spawn_mock_router_server(move |path| match path {
            "/v1/models" => (200, models_body.clone()),
            "/props" => (200, props_body.clone()),
            "/v1/systemone" => (200, sysone_body.clone()),
            _ => (404, "{}".to_string()),
        })
        .await;

        let manager = get_manager().unwrap();
        let mut inst = LlmBackendInstance::new(
            "ext-rknn3-decision".into(),
            "External RKNN3 Decision".into(),
            LlmBackendType::LlamaCpp,
        );
        inst.endpoint = Some(ep);
        inst.model = "Intern-Decision-0.8B".into();
        manager.upsert_instance(inst).await.unwrap();

        let resp = test_backend_handler(State(state), Path("ext-rknn3-decision".into()))
            .await
            .expect("test_backend_handler should succeed for RKNN3 decision server");
        let data = resp.0.data.unwrap();
        assert_eq!(data["result"]["success"].as_bool(), Some(true));

        let updated = manager.get_instance("ext-rknn3-decision").unwrap();
        assert!(
            updated.is_rknn3,
            "expected external RKNN3 decision server to set is_rknn3=true"
        );
        assert!(updated.capabilities.is_decision_only());
        assert!(updated.capabilities.supports_multimodal);
        assert_eq!(updated.capabilities.max_context, 4096);
    }

    #[tokio::test]
    async fn update_backend_handler_preserves_decision_capabilities_when_omitted() {
        let state = ServerState::new_for_testing().await;
        let manager = get_manager().unwrap();
        let mut inst = LlmBackendInstance::new(
            "ext-preserve-decision".into(),
            "External Decision".into(),
            LlmBackendType::LlamaCpp,
        );
        inst.endpoint = Some("http://127.0.0.1:18080".into());
        inst.model = "vllm-d3-lite".into();
        inst.capabilities.supports_streaming = false;
        inst.capabilities.supports_tools = false;
        inst.capabilities.supports_thinking = false;
        inst.capabilities.supports_multimodal = true;
        inst.capabilities.max_context = 4096;
        inst.capabilities.decision = Some(neomind_storage::llm_backends::DecisionCapabilities {
            decision_only: true,
            supports_vision: true,
            max_ctx: Some(4096),
            primitives: vec!["noul".into(), "choice".into(), "score".into()],
        });
        manager.upsert_instance(inst).await.unwrap();

        let req = UpdateBackendRequest {
            name: Some("Renamed Decision".into()),
            endpoint: None,
            model: None,
            api_key: None,
            backend_type: None,
            temperature: Some(0.2),
            top_p: None,
            top_k: None,
            thinking_enabled: None,
            thinking_effort: None,
            capabilities: Some(neomind_storage::llm_backends::BackendCapabilities {
                supports_streaming: true,
                supports_multimodal: false,
                multimodal_user_override: None,
                multimodal_source: None,
                supports_thinking: true,
                supports_tools: true,
                decision: None,
                max_context: 4096,
                reasoning: None,
            }),
            max_context: None,
        };
        let _ = update_backend_handler(
            State(state),
            Path("ext-preserve-decision".into()),
            Json(req),
        )
        .await
        .expect("update_backend_handler should succeed");

        let updated = manager.get_instance("ext-preserve-decision").unwrap();
        assert_eq!(updated.name, "Renamed Decision");
        assert!(
            updated.capabilities.is_decision_only(),
            "caps={:?}",
            updated.capabilities
        );
        assert!(
            updated.capabilities.supports_multimodal,
            "caps={:?}",
            updated.capabilities
        );
        assert!(!updated.capabilities.supports_tools);
        assert!(!updated.capabilities.supports_streaming);
        assert!(!updated.capabilities.supports_thinking);
        assert_eq!(
            updated
                .capabilities
                .decision
                .as_ref()
                .and_then(|d| d.max_ctx),
            Some(4096)
        );
        assert_eq!(updated.capabilities.max_context, 4096);
    }

    #[tokio::test]
    async fn update_with_unchanged_endpoint_and_model_preserves_decision_caps_offline() {
        let state = ServerState::new_for_testing().await;
        let manager = get_manager().unwrap();
        let mut inst = LlmBackendInstance::new(
            "ext-offline-preserve".into(),
            "Offline Decision".into(),
            LlmBackendType::LlamaCpp,
        );
        inst.endpoint = Some("http://127.0.0.1:1".into());
        inst.model = "vllm-d3-lite".into();
        inst.capabilities.supports_streaming = false;
        inst.capabilities.supports_tools = false;
        inst.capabilities.supports_thinking = false;
        inst.capabilities.supports_multimodal = true;
        inst.capabilities.max_context = 4096;
        let dec = neomind_storage::llm_backends::DecisionCapabilities {
            decision_only: true,
            supports_vision: true,
            max_ctx: Some(4096),
            primitives: vec!["noul".into(), "choice".into(), "score".into()],
        };
        inst.capabilities.decision = Some(dec.clone());
        manager.upsert_instance(inst).await.unwrap();

        let req = UpdateBackendRequest {
            name: Some("Offline Renamed".into()),
            endpoint: Some("http://127.0.0.1:1".into()),
            model: Some("vllm-d3-lite".into()),
            api_key: None,
            backend_type: None,
            temperature: Some(0.1),
            top_p: None,
            top_k: None,
            thinking_enabled: None,
            thinking_effort: None,
            capabilities: Some(neomind_storage::llm_backends::BackendCapabilities {
                supports_streaming: true,
                supports_multimodal: true,
                multimodal_user_override: None,
                multimodal_source: None,
                supports_thinking: true,
                supports_tools: true,
                decision: Some(dec),
                max_context: 4096,
                reasoning: None,
            }),
            max_context: None,
        };
        let _ =
            update_backend_handler(State(state), Path("ext-offline-preserve".into()), Json(req))
                .await
                .expect("update_backend_handler should succeed offline");

        let updated = manager.get_instance("ext-offline-preserve").unwrap();
        assert_eq!(updated.name, "Offline Renamed");
        assert!(updated.capabilities.is_decision_only());
        assert!(updated.capabilities.supports_multimodal);
        assert!(!updated.capabilities.supports_tools);
        assert!(!updated.capabilities.supports_streaming);
        assert!(!updated.capabilities.supports_thinking);
        assert_eq!(updated.capabilities.max_context, 4096);
    }

    #[tokio::test]
    async fn update_endpoint_to_chat_server_clears_stale_decision_caps() {
        let state = ServerState::new_for_testing().await;
        let chat_models = serde_json::json!({
            "data": [{
                "id": "qwen-chat",
                "architecture": {
                    "input_modalities": ["text"],
                    "output_modalities": ["text"]
                }
            }]
        })
        .to_string();
        let chat_ep = spawn_mock_router_server(move |path| match path {
            "/v1/models" => (200, chat_models.clone()),
            _ => (404, "{}".to_string()),
        })
        .await;

        let manager = get_manager().unwrap();
        let mut inst = LlmBackendInstance::new(
            "ext-switch-to-chat".into(),
            "Was Decision".into(),
            LlmBackendType::LlamaCpp,
        );
        inst.endpoint = Some("http://127.0.0.1:1".into());
        inst.model = "vllm-d3-lite".into();
        inst.is_rknn3 = true;
        inst.capabilities.supports_streaming = false;
        inst.capabilities.supports_tools = false;
        inst.capabilities.supports_thinking = false;
        inst.capabilities.supports_multimodal = true;
        inst.capabilities.max_context = 4096;
        inst.capabilities.decision = Some(neomind_storage::llm_backends::DecisionCapabilities {
            decision_only: true,
            supports_vision: true,
            max_ctx: Some(4096),
            primitives: vec!["noul".into()],
        });
        manager.upsert_instance(inst).await.unwrap();

        let req = UpdateBackendRequest {
            name: None,
            endpoint: Some(chat_ep),
            model: Some("qwen-chat".into()),
            api_key: None,
            backend_type: None,
            temperature: None,
            top_p: None,
            top_k: None,
            thinking_enabled: None,
            thinking_effort: None,
            capabilities: None,
            max_context: None,
        };
        let _ = update_backend_handler(State(state), Path("ext-switch-to-chat".into()), Json(req))
            .await
            .expect("update_backend_handler should clear decision caps");

        let updated = manager.get_instance("ext-switch-to-chat").unwrap();
        assert!(updated.capabilities.decision.is_none());
        assert!(!updated.is_rknn3);
        assert!(updated.capabilities.supports_streaming);
    }

    #[tokio::test]
    async fn maybe_probe_blocks_metadata_ssrf_and_commercial_hosts() {
        let mut caps = LlmBackendInstance::default_capabilities(&LlmBackendType::LlamaCpp);
        let mut is_rknn3 = false;
        let ssrf = maybe_probe_external_decision_caps(
            &LlmBackendType::LlamaCpp,
            Some("http://169.254.169.254/latest/meta-data"),
            None,
            &mut caps,
            &mut is_rknn3,
        )
        .await;
        assert_eq!(
            ssrf,
            neomind_agent::llm_backends::DecisionProbeOutcome::Unreachable
        );
        assert!(caps.decision.is_none());

        let cloud = maybe_probe_external_decision_caps(
            &LlmBackendType::OpenAi,
            Some("https://api.openai.com/v1"),
            None,
            &mut caps,
            &mut is_rknn3,
        )
        .await;
        assert_eq!(
            cloud,
            neomind_agent::llm_backends::DecisionProbeOutcome::Unreachable
        );
        assert!(caps.decision.is_none());
    }

    #[tokio::test]
    async fn update_with_unchanged_model_and_no_capabilities_preserves_decision_flags() {
        let state = ServerState::new_for_testing().await;
        let manager = get_manager().unwrap();
        let mut inst = LlmBackendInstance::new(
            "ext-partial-put-decision".into(),
            "Partial PUT Decision".into(),
            LlmBackendType::LlamaCpp,
        );
        inst.endpoint = Some("http://127.0.0.1:1".into());
        inst.model = "vllm-d3-lite".into();
        inst.capabilities.supports_streaming = false;
        inst.capabilities.supports_tools = false;
        inst.capabilities.supports_thinking = false;
        inst.capabilities.supports_multimodal = true;
        inst.capabilities.max_context = 4096;
        inst.capabilities.decision = Some(neomind_storage::llm_backends::DecisionCapabilities {
            decision_only: true,
            supports_vision: true,
            max_ctx: Some(4096),
            primitives: vec!["noul".into(), "choice".into(), "score".into()],
        });
        manager.upsert_instance(inst).await.unwrap();

        let req = UpdateBackendRequest {
            name: Some("Partial PUT Renamed".into()),
            endpoint: None,
            model: Some("vllm-d3-lite".into()),
            api_key: None,
            backend_type: None,
            temperature: None,
            top_p: None,
            top_k: None,
            thinking_enabled: None,
            thinking_effort: None,
            capabilities: None,
            max_context: None,
        };
        let _ = update_backend_handler(
            State(state),
            Path("ext-partial-put-decision".into()),
            Json(req),
        )
        .await
        .expect("partial PUT with unchanged model should succeed");

        let updated = manager.get_instance("ext-partial-put-decision").unwrap();
        assert_eq!(updated.name, "Partial PUT Renamed");
        assert!(updated.capabilities.is_decision_only());
        assert!(updated.capabilities.supports_multimodal);
        assert!(!updated.capabilities.supports_tools);
        assert!(!updated.capabilities.supports_streaming);
        assert!(!updated.capabilities.supports_thinking);
        assert_eq!(updated.capabilities.max_context, 4096);
    }
}

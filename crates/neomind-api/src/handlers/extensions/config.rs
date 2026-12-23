//! `config` handlers — split from the former extensions.rs monolith.

use axum::{
    Json,
    extract::{Path, State},
};
use serde::{Deserialize, Serialize};

use serde_json::json;

use crate::handlers::common::{HandlerResult, ok};
use crate::models::error::ErrorResponse;
use crate::server::ServerState;
use neomind_core::extension::{MetricDataType, ParameterDefinition};
use neomind_storage::ExtensionRecord;

use super::*;

/// PATCH /api/extensions/:id/enabled
///
/// Run / load switch. `enabled=false` excludes the extension from
/// `load_auto_start()` after restart. This is **not** the AI master switch
/// (see `PATCH .../ai-enabled`). Does not rewrite the LLM tool registry.
#[utoipa::path(
    patch,
    path = "/api/extensions/{id}/enabled",
    tag = "extensions",
    params(
        ("id" = String, Path, description = "Extension id"),
    ),
    request_body = SetToolEnabledRequest,
    responses(
        (status = 200, description = "Run/load enable flag updated"),
        (status = 404, description = "Not found"),
    )
)]
pub async fn set_extension_enabled_handler(
    State(state): State<ServerState>,
    Path(id): Path<String>,
    Json(req): Json<SetToolEnabledRequest>,
) -> HandlerResult<serde_json::Value> {
    validate_extension_id(&id)?;

    // Shared pre-opened store from ServerState (was: per-request
    // ExtensionStore::open, whose failure swallowed into a 500).
    let store = state.extensions.store.clone();
    let mut record = store
        .load(&id)
        .map_err(|e| ErrorResponse::internal(format!("Load extension: {e}")))?
        .filter(|r| !r.uninstalled)
        .ok_or_else(|| ErrorResponse::not_found(format!("Extension {id}")))?;

    let runtime = &state.extensions.runtime;
    let existing_info = runtime.get_info(&id).await;
    let mut runtime_active = existing_info.as_ref().is_some_and(|i| i.is_running);

    if !req.enabled && existing_info.is_some() {
        runtime
            .unload(&id)
            .await
            .map_err(|e| ErrorResponse::internal(format!("Failed to unload extension: {e}")))?;
        runtime_active = false;
    } else if req.enabled && !runtime_active {
        if existing_info.is_some() {
            // Unload stale/crashed handle before spawning fresh process.
            let _ = runtime.unload(&id).await;
        }
        let path = std::path::Path::new(&record.file_path);
        if !path.exists() {
            let msg = format!("Extension binary not found: {}", record.file_path);
            let _ = store.update_error_status(&id, &msg);
            state.refresh_extension_tools().await;
            return Err(ErrorResponse::bad_request(msg));
        }
        if path.exists() {
            match runtime.load(path).await {
                Ok(_) => {
                    runtime_active = true;
                    record.health_status = "ok".to_string();
                    record.last_error = None;
                    record.last_error_at = None;
                    if let Some(cfg) = record.user_config()
                        && let Err(e) = runtime.send_config_update(&id, &cfg).await
                    {
                        tracing::warn!(
                            extension = %id,
                            error = %e,
                            "Failed to apply saved config after enabling extension"
                        );
                    }
                }
                Err(e) => {
                    let msg = e.to_string();
                    tracing::warn!(extension = %id, error = %msg, "Failed to start enabled extension");
                    record.health_status = "error".to_string();
                    record.last_error = Some(msg);
                    record.last_error_at = Some(chrono::Utc::now().timestamp());
                }
            }
        }
    }

    record.enabled = req.enabled;
    record.touch();
    store
        .save(&record)
        .map_err(|e| ErrorResponse::internal(format!("Save extension: {e}")))?;
    state.refresh_extension_tools().await;

    tracing::info!(
        extension = %id,
        enabled = req.enabled,
        runtime_active,
        "extension run/load toggle updated"
    );
    ok(json!({ "id": id, "enabled": req.enabled, "runtime_active": runtime_active }))
}

/// PATCH /api/extensions/:id/ai-enabled
///
/// AI master switch. `ai_enabled=false` hides ALL of this extension's tools
/// from Chat/Agent (subject to per-command disables); the process still
/// loads when `enabled=true`. Storage is the source of truth; the live
/// ToolRegistry is refreshed from storage after the write.
#[utoipa::path(
    patch,
    path = "/api/extensions/{id}/ai-enabled",
    tag = "extensions",
    params(
        ("id" = String, Path, description = "Extension id"),
    ),
    request_body = SetAiEnabledRequest,
    responses(
        (status = 200, description = "AI enable flag updated"),
        (status = 404, description = "Not found"),
    )
)]
pub async fn set_extension_ai_enabled_handler(
    State(state): State<ServerState>,
    Path(id): Path<String>,
    Json(req): Json<SetAiEnabledRequest>,
) -> HandlerResult<serde_json::Value> {
    validate_extension_id(&id)?;

    let store = state.extensions.store.clone();
    let mut record = store
        .load(&id)
        .map_err(|e| ErrorResponse::internal(format!("Load extension: {e}")))?
        .ok_or_else(|| ErrorResponse::not_found(format!("Extension {id}")))?;

    record.ai_enabled = req.ai_enabled;
    record.touch();
    store
        .save(&record)
        .map_err(|e| ErrorResponse::internal(format!("Save extension: {e}")))?;

    refresh_tool_registry_disabled(&state).await;
    state.sync_extension_skills(&id).await;

    tracing::info!(
        extension = %id,
        ai_enabled = req.ai_enabled,
        "extension AI toggle updated"
    );
    ok(json!({ "id": id, "ai_enabled": req.ai_enabled }))
}

/// Mask placeholder returned for secret extension config values.
const SECRET_CONFIG_MASK: &str = "*****";

/// Classification of how a config field should be masked in API responses.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SecretClassification {
    /// Explicitly flagged `secret: true` in `ParameterDefinition`.
    Explicit,
    /// Matched via heuristic key/label patterns (strings only; never corrupts numbers/bools).
    Heuristic,
    /// Not secret.
    None,
}

/// Determine whether a config key should be treated as secret based on explicit
/// `ParameterDefinition::secret` first, falling back to heuristic name/label
/// matching only for non-numeric, non-boolean fields.
fn classify_secret_config_key(
    key: &str,
    parameters: Option<&[ParameterDefinition]>,
) -> SecretClassification {
    if let Some(params) = parameters
        && let Some(param) = params.iter().find(|p| p.name == key)
    {
        if param.secret {
            return SecretClassification::Explicit;
        }
        if matches!(
            param.param_type,
            MetricDataType::Integer | MetricDataType::Float | MetricDataType::Boolean
        ) {
            return SecretClassification::None;
        }
        let desc_lower = param.description.to_ascii_lowercase();
        let display_lower = param.display_name.to_ascii_lowercase();
        if desc_lower.contains("secret")
            || desc_lower.contains("password")
            || desc_lower.contains("passphrase")
            || desc_lower.contains("api key")
            || desc_lower.contains("access key")
            || desc_lower.contains("private key")
            || desc_lower.contains("credential")
            || display_lower.contains("secret")
            || display_lower.contains("password")
            || display_lower.contains("passphrase")
            || display_lower.contains("api key")
            || display_lower.contains("access key")
            || display_lower.contains("private key")
            || display_lower.contains("credential")
            || display_lower.contains("token")
        {
            return SecretClassification::Heuristic;
        }
    }

    let lower = key.to_ascii_lowercase();
    if lower.contains("password")
        || lower.contains("passwd")
        || lower.contains("passphrase")
        || lower.contains("api_key")
        || lower.contains("apikey")
        || lower.contains("access_key")
        || lower.contains("accesskey")
        || lower.contains("app_key")
        || lower.contains("appkey")
        || lower.contains("token")
        || lower.contains("secret")
        || lower.contains("private_key")
        || lower.contains("privatekey")
        || lower.contains("cookie")
        || lower.contains("credential")
        || lower.contains("client_cert")
        || lower.contains("private_cert")
        || lower.contains("tls_key")
    {
        return SecretClassification::Heuristic;
    }

    SecretClassification::None
}

/// Recursively mask secret fields in a config JSON value for API responses.
/// Explicit `secret: true` fields mask any non-null, non-empty value; heuristic
/// matches only mask non-empty strings so numeric/boolean knobs like
/// `max_tokens` or `use_token_auth` are never corrupted into `"*****"`.
fn mask_secret_config(
    value: &serde_json::Value,
    parameters: Option<&[ParameterDefinition]>,
) -> serde_json::Value {
    match value {
        serde_json::Value::Object(map) => {
            let mut out = serde_json::Map::with_capacity(map.len());
            for (k, v) in map {
                let masked = match classify_secret_config_key(k, parameters) {
                    SecretClassification::Explicit => match v {
                        serde_json::Value::Null => serde_json::Value::Null,
                        serde_json::Value::String(s) if s.is_empty() => {
                            serde_json::Value::String(String::new())
                        }
                        serde_json::Value::Object(_) => mask_secret_config(v, None),
                        _ => serde_json::Value::String(SECRET_CONFIG_MASK.to_string()),
                    },
                    SecretClassification::Heuristic => match v {
                        serde_json::Value::String(s) if !s.is_empty() => {
                            serde_json::Value::String(SECRET_CONFIG_MASK.to_string())
                        }
                        serde_json::Value::Object(_) => mask_secret_config(v, None),
                        _ => v.clone(),
                    },
                    SecretClassification::None => mask_secret_config(v, None),
                };
                out.insert(k.clone(), masked);
            }
            serde_json::Value::Object(out)
        }
        serde_json::Value::Array(arr) => serde_json::Value::Array(
            arr.iter()
                .map(|item| mask_secret_config(item, None))
                .collect(),
        ),
        _ => value.clone(),
    }
}

/// Recursively restore masked (`"*****"`) fields from the existing persisted config
/// before validating, saving, or applying an extension config update.
fn restore_masked_secrets(
    incoming: &serde_json::Value,
    existing: Option<&serde_json::Value>,
) -> serde_json::Value {
    match incoming {
        serde_json::Value::Object(inc_map) => {
            let existing_map = existing.and_then(|e| e.as_object());
            let mut out = serde_json::Map::with_capacity(inc_map.len());
            for (k, v) in inc_map {
                let existing_val = existing_map.and_then(|m| m.get(k));
                let resolved = if v.as_str() == Some(SECRET_CONFIG_MASK) {
                    existing_val.cloned().unwrap_or_else(|| v.clone())
                } else if v.is_object() {
                    restore_masked_secrets(v, existing_val)
                } else {
                    v.clone()
                };
                out.insert(k.clone(), resolved);
            }
            serde_json::Value::Object(out)
        }
        _ => incoming.clone(),
    }
}

/// GET /api/extensions/:id/config
///
/// Get the configuration schema and current values for an extension.
#[utoipa::path(
    get,
    path = "/api/extensions/{id}/config",
    tag = "extensions",
    params(
        ("id" = String, Path, description = "Extension id"),
    ),
    responses(
        (status = 200, description = "Extension config panel values"),
        (status = 404, description = "Not found"),
    )
)]
pub async fn get_extension_config_handler(
    State(state): State<ServerState>,
    Path(id): Path<String>,
) -> HandlerResult<serde_json::Value> {
    // Get extension info using unified service
    let ext_info = state
        .extensions
        .runtime
        .get(&id)
        .await
        .ok_or_else(|| ErrorResponse::not_found(format!("Extension {}", id)))?;

    // Get current user config from storage (strips legacy checksum/frontend_path keys)
    let current_config: Option<serde_json::Value> = state
        .extensions
        .store
        .load(&id)
        .ok()
        .flatten()
        .and_then(|r| r.user_config());

    // Build config schema from extension metadata
    let config_params = ext_info.metadata.config_parameters.as_deref();
    let config_schema = if let Some(config_params) = config_params {
        build_config_schema_dto(config_params)
    } else {
        // No config parameters defined
        json!({"type": "object", "properties": {}})
    };

    let masked_config = current_config
        .map(|cfg| mask_secret_config(&cfg, config_params))
        .unwrap_or_else(|| json!({}));

    ok(json!({
        "extension_id": id,
        "extension_name": ext_info.metadata.name,
        "config_schema": config_schema,
        "current_config": masked_config,
    }))
}

/// PUT /api/extensions/:id/config
///
/// Update the configuration for an extension.
///
/// Note: This updates the stored configuration. The extension will need to be
/// reloaded for the new configuration to take effect.
#[utoipa::path(
    put,
    path = "/api/extensions/{id}/config",
    tag = "extensions",
    params(
        ("id" = String, Path, description = "Extension id"),
    ),
    request_body = serde_json::Value,
    responses(
        (status = 200, description = "Config panel values saved"),
        (status = 404, description = "Not found"),
    )
)]
pub async fn update_extension_config_handler(
    State(state): State<ServerState>,
    Path(id): Path<String>,
    Json(config): Json<serde_json::Value>,
) -> HandlerResult<serde_json::Value> {
    // Verify extension exists using unified service
    let ext_info = state
        .extensions
        .runtime
        .get(&id)
        .await
        .ok_or_else(|| ErrorResponse::not_found(format!("Extension {}", id)))?;

    // Load existing persisted config so unchanged masked ("*****") secret fields
    // preserve their stored values instead of overwriting them with the mask.
    let store = state.extensions.store.clone();
    let existing_record = store.load(&id).ok().flatten();
    let existing_config = existing_record.as_ref().and_then(|r| r.user_config());
    let resolved_config = restore_masked_secrets(&config, existing_config.as_ref());

    // Validate resolved config against schema if present
    let config_params = ext_info.metadata.config_parameters.as_deref();
    if let Some(config_params) = config_params {
        validate_config(&resolved_config, config_params)
            .map_err(|e| ErrorResponse::bad_request(format!("Invalid config: {}", e)))?;
    }

    // Save resolved config to storage
    {
        if let Some(mut record) = existing_record {
            // Migrate legacy checksum/frontend_path out of `config` before replacing it.
            record.checksum = record.checksum().map(str::to_string);
            record.frontend_path = record.frontend_path().map(str::to_string);
            record.config = Some(resolved_config.clone());
            record.touch();
            store.save(&record)?;
        } else {
            // Create new record with config
            let new_record = ExtensionRecord::new(
                id.clone(),
                ext_info.metadata.name.clone(),
                ext_info
                    .path
                    .as_ref()
                    .and_then(|p| p.to_str())
                    .map(|s| s.to_string())
                    .unwrap_or_default(),
                "native".to_string(),
                ext_info.metadata.version.to_string(),
            )
            .with_config(resolved_config.clone());
            store.save(&new_record)?;
        }
    }

    // Attempt hot-reload: notify running extension without restart
    let hot_reload_result = state
        .extensions
        .runtime
        .send_config_update(&id, &resolved_config)
        .await;

    let message = match &hot_reload_result {
        Ok(()) => "Configuration updated and hot-reloaded to running extension.".to_string(),
        Err(e) => {
            tracing::warn!(
                extension_id = %id,
                error = %e,
                "Config hot-reload failed (config saved for next restart)"
            );
            "Configuration saved. Hot-reload failed — reload the extension for changes to take effect.".to_string()
        }
    };

    // Refresh extension skills in case config hot-reload updated the descriptor.
    state.sync_extension_skills(&id).await;

    ok(json!({
        "extension_id": id,
        "config": mask_secret_config(&resolved_config, config_params),
        "hot_reloaded": hot_reload_result.is_ok(),
        "message": message,
    }))
}

/// POST /api/extensions/:id/reload
///
/// Reload an extension with its current configuration.
/// Uses the unified extension service (native cdylib extensions)
/// via process isolation.
#[axum::debug_handler]
#[utoipa::path(
    post,
    path = "/api/extensions/{id}/reload",
    tag = "extensions",
    params(
        ("id" = String, Path, description = "Extension id"),
    ),
    responses(
        (status = 200, description = "Extension reloaded from disk"),
        (status = 404, description = "Not found"),
    )
)]
pub async fn reload_extension_handler(
    State(state): State<ServerState>,
    Path(id): Path<String>,
) -> HandlerResult<serde_json::Value> {
    let runtime = state.extensions.runtime.clone();

    // Get extension info before reloading
    let ext_info = runtime
        .get_info(&id)
        .await
        .ok_or_else(|| ErrorResponse::not_found(format!("Extension {}", id)))?;

    let file_path = ext_info.path.clone();

    // Get current user config (strips legacy metadata keys)
    let config: Option<serde_json::Value> = state
        .extensions
        .store
        .load(&id)
        .ok()
        .flatten()
        .and_then(|r| r.user_config());

    // Unload the extension
    runtime
        .unload(&id)
        .await
        .map_err(|e| ErrorResponse::internal(format!("Failed to unload: {}", e)))?;

    // Re-load from file if we have the path
    let mut config_applied = false;
    if let Some(ref path) = file_path {
        // Load via unified service
        match runtime.load(path).await {
            Ok(metadata) => {
                // Clear error status on successful reload
                let store = state.extensions.store.clone();
                {
                    if let Ok(Some(mut record)) = store.load(&id) {
                        record.health_status = "ok".to_string();
                        record.last_error = None;
                        record.last_error_at = None;
                        let _ = store.save(&record);
                    }
                }

                // Apply saved config via the lifecycle `configure()` method.
                // NOTE: must NOT use `execute_command(id, "configure", cfg)` —
                // `configure` is a lifecycle method, not a dispatched command,
                // and is not in any extension's commands list. Doing so fails
                // with "Command not found: configure" on every reload (see
                // the analogous hot-reload path at send_config_update above).
                // The runtime routes send_config_update through the proper
                // IPC channel (ConfigUpdate) that the runner turns into a
                // call to `neomind_extension_configure_json`.
                if let Some(ref cfg) = config {
                    if let Err(e) = runtime.send_config_update(&metadata.id, cfg).await {
                        tracing::warn!(
                            extension_id = %id,
                            error = %e,
                            "Failed to apply config to extension during reload"
                        );
                    } else {
                        config_applied = true;
                        tracing::info!(
                            extension_id = %id,
                            "Applied saved config to extension during reload"
                        );
                    }
                }

                let is_isolated = runtime.is_isolated(&id).await;
                tracing::info!(
                    extension_id = %id,
                    is_isolated = is_isolated,
                    "Extension reloaded"
                );
            }
            Err(e) => {
                // Record the reload failure in storage so the UI shows Error state
                let store = state.extensions.store.clone();
                {
                    let _ = store.update_error_status(&id, &format!("Reload failed: {}", e));
                }
                state.refresh_extension_tools().await;
                return Err(ErrorResponse::internal(format!(
                    "Failed to reload extension: {}",
                    e
                )));
            }
        }
    }

    // Rebuild tool registry: reload may change the command set
    state.refresh_extension_tools().await;

    ok(json!({
        "extension_id": id,
        "message": "Extension reloaded from file",
        "config_applied": config_applied,
        "file_path": file_path,
    }))
}

/// Build JSON Schema for configuration parameters.
fn build_config_schema_dto(parameters: &[ParameterDefinition]) -> serde_json::Value {
    use neomind_core::extension::system::ParamMetricValue;

    let mut properties = serde_json::Map::new();
    let mut required = Vec::new();
    let mut property_order = Vec::new();

    for param in parameters {
        let param_type = match param.param_type {
            MetricDataType::Float => "number",
            MetricDataType::Integer => "integer",
            MetricDataType::Boolean => "boolean",
            MetricDataType::String | MetricDataType::Enum { .. } => "string",
            MetricDataType::Binary => "string",
        };

        let mut param_schema = serde_json::json!({
            "type": param_type,
            "title": param.display_name.as_str(),
            "description": param.description.as_str(),
        });

        // Add enum options if present
        if let MetricDataType::Enum { options } = &param.param_type {
            param_schema["enum"] = serde_json::json!(options);
        }

        // Add default value if present - unwrap the ParamMetricValue to get actual JSON value
        if let Some(default_val) = &param.default_value {
            param_schema["default"] = match default_val {
                ParamMetricValue::Float(f) => serde_json::json!(f),
                ParamMetricValue::Integer(i) => serde_json::json!(i),
                ParamMetricValue::Boolean(b) => serde_json::json!(b),
                ParamMetricValue::String(s) => serde_json::json!(s),
                ParamMetricValue::Binary(_) => serde_json::json!(null),
                ParamMetricValue::Null => serde_json::json!(null),
            };
        }

        // Add min/max for numeric types
        if let Some(min) = param.min {
            param_schema["minimum"] = serde_json::json!(min);
        }
        if let Some(max) = param.max {
            param_schema["maximum"] = serde_json::json!(max);
        }
        if param.secret {
            param_schema["secret"] = serde_json::json!(true);
            param_schema["format"] = serde_json::json!("password");
        }

        property_order.push(param.name.clone());
        properties.insert(param.name.clone(), param_schema);

        if param.required {
            required.push(param.name.clone());
        }
    }

    serde_json::json!({
        "type": "object",
        "properties": properties,
        "required": required,
        "propertyOrder": property_order,
    })
}

/// Validate configuration against parameter definitions.
fn validate_config(
    config: &serde_json::Value,
    parameters: &[ParameterDefinition],
) -> std::result::Result<(), String> {
    let obj = config
        .as_object()
        .ok_or_else(|| "Config must be an object".to_string())?;

    for param in parameters {
        let value = obj.get(&param.name);

        // Check required parameters
        if param.required && value.is_none() {
            return Err(format!("Missing required parameter: {}", param.name));
        }

        if let Some(v) = value {
            // Validate type
            match &param.param_type {
                MetricDataType::Float => {
                    if !v.is_f64() && !v.is_i64() {
                        return Err(format!("Parameter '{}' must be a number", param.name));
                    }
                }
                MetricDataType::Integer => {
                    if !v.is_i64() {
                        return Err(format!("Parameter '{}' must be an integer", param.name));
                    }
                }
                MetricDataType::Boolean => {
                    if !v.is_boolean() {
                        return Err(format!("Parameter '{}' must be a boolean", param.name));
                    }
                }
                MetricDataType::String => {
                    if !v.is_string() {
                        return Err(format!("Parameter '{}' must be a string", param.name));
                    }
                }
                MetricDataType::Enum { options } => {
                    if let Some(s) = v.as_str()
                        && !options.contains(&s.to_string())
                    {
                        return Err(format!(
                            "Parameter '{}' must be one of: {:?}",
                            param.name, options
                        ));
                    }
                }
                MetricDataType::Binary => {
                    // Binary configs are typically base64 strings
                    if !v.is_string() {
                        return Err(format!(
                            "Parameter '{}' must be a string (base64)",
                            param.name
                        ));
                    }
                }
            }

            // Validate min/max for numeric types
            if let Some(n) = v.as_f64() {
                if let Some(min) = param.min
                    && n < min
                {
                    return Err(format!(
                        "Parameter '{}' must be at least {}",
                        param.name, min
                    ));
                }
                if let Some(max) = param.max
                    && n > max
                {
                    return Err(format!(
                        "Parameter '{}' must be at most {}",
                        param.name, max
                    ));
                }
            }
        }
    }

    Ok(())
}

// ============================================================================
// Dashboard Components API
// ============================================================================

/// Component category for dashboard components.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ComponentCategory {
    Chart,
    Metric,
    Table,
    Control,
    Media,
    Custom,
    Other,
}

#[cfg(test)]
mod config_secret_masking_tests {
    use super::*;

    #[test]
    fn masks_secret_fields_and_preserves_non_secret_fields() {
        let cfg = json!({
            "host": "example.com",
            "port": 8080,
            "api_key": "sk-real-key-123",
            "apiKey": "key-456",
            "db_password": "hunter2",
            "auth_token": "tok-abc",
            "webhook_secret": "sec-xyz",
            "private_key": "-----BEGIN KEY-----",
            "empty_secret": "",
            "nested": {
                "client_secret": "nested-secret",
                "region": "us-east-1"
            }
        });

        let masked = mask_secret_config(&cfg, None);
        assert_eq!(masked["host"], "example.com");
        assert_eq!(masked["port"], 8080);
        assert_eq!(masked["api_key"], SECRET_CONFIG_MASK);
        assert_eq!(masked["apiKey"], SECRET_CONFIG_MASK);
        assert_eq!(masked["db_password"], SECRET_CONFIG_MASK);
        assert_eq!(masked["auth_token"], SECRET_CONFIG_MASK);
        assert_eq!(masked["webhook_secret"], SECRET_CONFIG_MASK);
        assert_eq!(masked["private_key"], SECRET_CONFIG_MASK);
        assert_eq!(masked["empty_secret"], "");
        assert_eq!(masked["nested"]["client_secret"], SECRET_CONFIG_MASK);
        assert_eq!(masked["nested"]["region"], "us-east-1");
    }

    #[test]
    fn restores_masked_values_from_existing_config_on_put() {
        let existing = json!({
            "host": "old.example.com",
            "api_key": "sk-real-key-123",
            "password": "original-password",
            "nested": {
                "token": "nested-tok"
            }
        });

        let incoming = json!({
            "host": "new.example.com",
            "api_key": "*****",
            "password": "updated-password",
            "nested": {
                "token": "*****"
            }
        });

        let restored = restore_masked_secrets(&incoming, Some(&existing));
        assert_eq!(restored["host"], "new.example.com");
        assert_eq!(restored["api_key"], "sk-real-key-123");
        assert_eq!(restored["password"], "updated-password");
        assert_eq!(restored["nested"]["token"], "nested-tok");
    }

    #[test]
    fn numeric_and_boolean_token_fields_are_never_masked_and_explicit_secret_wins() {
        let params = vec![
            ParameterDefinition::new("max_tokens", MetricDataType::Integer)
                .with_display_name("Max Tokens"),
            ParameterDefinition::new("token_budget", MetricDataType::Integer),
            ParameterDefinition::new("refresh_token_ttl", MetricDataType::Float),
            ParameterDefinition::new("use_token_auth", MetricDataType::Boolean),
            ParameterDefinition::new("custom_auth_val", MetricDataType::String)
                .with_display_name("Custom Auth")
                .with_secret(),
        ];

        let cfg = json!({
            "max_tokens": 4096,
            "token_budget": 256,
            "refresh_token_ttl": 3600.0,
            "use_token_auth": true,
            "custom_auth_val": "opaque-secret-value",
            "access_key": "ak-123",
            "app_key": "app-456",
            "cookie": "sid=abc",
            "credential": "cred-789",
            "passphrase": "horse-battery-staple",
        });

        // With explicit ParameterDefinition metadata
        let masked_with_params = mask_secret_config(&cfg, Some(&params));
        assert_eq!(masked_with_params["max_tokens"], 4096);
        assert_eq!(masked_with_params["token_budget"], 256);
        assert_eq!(masked_with_params["refresh_token_ttl"], 3600.0);
        assert_eq!(masked_with_params["use_token_auth"], true);
        assert_eq!(masked_with_params["custom_auth_val"], SECRET_CONFIG_MASK);
        assert_eq!(masked_with_params["access_key"], SECRET_CONFIG_MASK);
        assert_eq!(masked_with_params["app_key"], SECRET_CONFIG_MASK);
        assert_eq!(masked_with_params["cookie"], SECRET_CONFIG_MASK);
        assert_eq!(masked_with_params["credential"], SECRET_CONFIG_MASK);
        assert_eq!(masked_with_params["passphrase"], SECRET_CONFIG_MASK);

        // Even without ParameterDefinition metadata, heuristic skips non-strings
        let masked_no_params = mask_secret_config(&cfg, None);
        assert_eq!(masked_no_params["max_tokens"], 4096);
        assert_eq!(masked_no_params["token_budget"], 256);
        assert_eq!(masked_no_params["refresh_token_ttl"], 3600.0);
        assert_eq!(masked_no_params["use_token_auth"], true);
        assert_eq!(masked_no_params["custom_auth_val"], "opaque-secret-value");
        assert_eq!(masked_no_params["access_key"], SECRET_CONFIG_MASK);
        assert_eq!(masked_no_params["app_key"], SECRET_CONFIG_MASK);
        assert_eq!(masked_no_params["cookie"], SECRET_CONFIG_MASK);
        assert_eq!(masked_no_params["credential"], SECRET_CONFIG_MASK);
        assert_eq!(masked_no_params["passphrase"], SECRET_CONFIG_MASK);

        // Schema DTO emits secret + format=password for explicit secret params
        let schema = build_config_schema_dto(&params);
        assert_eq!(schema["properties"]["custom_auth_val"]["secret"], true);
        assert_eq!(
            schema["properties"]["custom_auth_val"]["format"],
            "password"
        );
        assert!(schema["properties"]["max_tokens"].get("secret").is_none());
    }
}

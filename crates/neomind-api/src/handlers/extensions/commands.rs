//! `commands` handlers — split from the former extensions.rs monolith.

use axum::{
    Json,
    extract::{Extension, Path, State},
};
use serde::{Deserialize, Serialize};

use serde_json::json;

use crate::auth_users::SessionInfo;
use crate::handlers::common::{HandlerResult, ok};
use crate::models::error::ErrorResponse;
use crate::server::ServerState;
use neomind_core::extension::ExtensionCallerKind;

use super::*;

/// Derive trusted extension caller identity (NM-241).
///
/// Server-side only — never from a request body `caller=` field.
/// - Chat-issued `prepared_operation_id` → [`ExtensionCallerKind::AiChat`]
/// - Real JWT user session (not `apikey:` / share-proxy) → [`HumanAdmin`]
/// - Otherwise (API-key service account, missing session) → [`AgentRuntime`]
///
/// [`InternalAutomation`] is reserved for in-process Transform/rule paths that
/// do not enter this HTTP prepare boundary.
pub(crate) fn derive_extension_caller_kind(
    session: Option<&SessionInfo>,
    prepared_operation_id: Option<&str>,
) -> ExtensionCallerKind {
    if prepared_operation_id.is_some() {
        return ExtensionCallerKind::AiChat;
    }
    match session {
        Some(s)
            if !s.user_id.starts_with("apikey:")
                && s.user_id != "share-proxy"
                && s.role == crate::auth_users::UserRole::Admin =>
        {
            ExtensionCallerKind::HumanAdmin
        }
        _ => ExtensionCallerKind::AgentRuntime,
    }
}

fn is_share_proxy_session(session: Option<&SessionInfo>) -> bool {
    session.is_some_and(|s| s.user_id == "share-proxy")
}

/// Request to execute an extension command.
#[derive(utoipa::ToSchema, Debug, Deserialize)]
pub struct ExecuteCommandRequest {
    /// Command name
    pub command: String,
    /// Command arguments
    #[serde(default)]
    pub args: serde_json::Value,
    /// Chat write-gate bound PreparedInvoke token (NM-240).
    #[serde(default)]
    pub prepared_operation_id: Option<String>,
}

/// POST /api/extensions/:id/command
/// Execute a command on an extension.
///
/// Includes panic protection to prevent server crashes from buggy extensions.
#[utoipa::path(
    post,
    path = "/api/extensions/{id}/command",
    tag = "extensions",
    params(
        ("id" = String, Path, description = "Extension id"),
    ),
    request_body = ExecuteCommandRequest,
    responses(
        (status = 200, description = "Command dispatched; result payload returned"),
        (status = 404, description = "Not found"),
    )
)]
pub async fn execute_extension_command_handler(
    State(state): State<ServerState>,
    Path(id): Path<String>,
    session: Option<Extension<SessionInfo>>,
    Json(req): Json<ExecuteCommandRequest>,
) -> HandlerResult<serde_json::Value> {
    let runtime = &state.extensions.runtime;

    // Check if extension exists first
    if !runtime.contains(&id).await {
        return Err(ErrorResponse::not_found(format!(
            "Extension '{}' not found",
            id
        )));
    }

    // Validate command name (non-empty, max 256 chars, no control characters)
    if req.command.is_empty() || req.command.len() > 256 {
        return Err(ErrorResponse::bad_request(
            "Command name must be 1-256 characters",
        ));
    }
    if req.command.chars().any(|c| c.is_control()) {
        return Err(ErrorResponse::bad_request(
            "Command name contains invalid characters",
        ));
    }

    // Validate args payload size (max 1 MB)
    if let Ok(size) = serde_json::to_string(&req.args).map(|s| s.len())
        && size > 1024 * 1024
    {
        return Err(ErrorResponse::bad_request(
            "Command arguments too large (max 1 MB)",
        ));
    }

    let caller = derive_extension_caller_kind(
        session.as_ref().map(|e| &e.0),
        req.prepared_operation_id.as_deref(),
    );
    let allow_share_proxy_readonly = is_share_proxy_session(session.as_ref().map(|e| &e.0))
        && req.prepared_operation_id.is_none();
    let mut prepared = prepare_or_consume_extension_invoke_inner(
        &state,
        &id,
        &req.command,
        &req.args,
        req.prepared_operation_id.as_deref(),
        caller,
        allow_share_proxy_readonly,
    )
    .await?;
    // NM-314: host-side materialize `/api/images/` → raw base64 before IPC.
    // Fingerprint/claim already used the short reference form.
    materialize_prepared_image_params(&mut prepared).await?;

    // Consume the bound prepared invoke (generation + canonical params).
    // Do not re-resolve by id alone — a reload must refuse, not swap instances.
    let result = match runtime.execute_prepared(&prepared).await {
        Ok(r) => r,
        Err(e) => {
            tracing::warn!(
                extension_id = %id,
                command = %req.command,
                operation_id = %prepared.operation_id,
                error = %e,
                "Extension command execution failed"
            );
            let msg = e.to_string();
            if msg.contains("stale prepared") || msg.contains("generation expired") {
                return Err(ErrorResponse::bad_request(msg));
            }
            return Err(ErrorResponse::internal(format!(
                "Command execution failed: {}",
                e
            )));
        }
    };

    // Publish ExtensionOutput events for agent triggers and dashboard subscriptions
    publish_extension_metrics_safe(&state, &id, &result).await;
    publish_extension_data_changed(&state, &id, &req.command, prepared.contract.effect);

    ok(json!({
        "operation_id": prepared.operation_id,
        "contract_version": prepared.contract.contract_version,
        "command_id": prepared.contract.id,
        "target": prepared.target,
        "effect": prepared.contract.effect,
        "replay_safety": prepared.contract.replay_safety,
        "capability_source": prepared.contract.capability_source,
        "param_fingerprint": prepared.param_fingerprint,
        "result": result,
    }))
}

/// Request to invoke an extension.
#[derive(utoipa::ToSchema, Debug, Deserialize)]
pub struct InvokeExtensionRequest {
    /// Command/function to invoke
    pub command: String,
    /// Input parameters
    #[serde(default)]
    pub params: serde_json::Value,
    /// Chat write-gate bound PreparedInvoke token (NM-240). When set, HTTP
    /// consumes that exact authorized prepare instead of minting a new one.
    #[serde(default)]
    pub prepared_operation_id: Option<String>,
}

/// POST /api/extensions/:id/invoke
/// Invoke an extension and get JSON response.
///
/// This is a simplified version of execute_extension_command_handler
/// that returns results in a more JSON-friendly format for AI agents.
#[utoipa::path(
    post,
    path = "/api/extensions/{id}/invoke",
    tag = "extensions",
    params(
        ("id" = String, Path, description = "Extension id"),
    ),
    request_body = InvokeExtensionRequest,
    responses(
        (status = 200, description = "Tool-style invocation of an extension entry point"),
        (status = 404, description = "Not found"),
    )
)]
pub async fn invoke_extension_handler(
    State(state): State<ServerState>,
    Path(id): Path<String>,
    session: Option<Extension<SessionInfo>>,
    Json(req): Json<InvokeExtensionRequest>,
) -> HandlerResult<serde_json::Value> {
    let runtime = &state.extensions.runtime;

    // Check if extension exists
    if !runtime.contains(&id).await {
        return Err(ErrorResponse::not_found(format!("Extension {}", id)));
    }

    // Validate command name
    if req.command.is_empty() || req.command.len() > 256 {
        return Err(ErrorResponse::bad_request(
            "Command name must be 1-256 characters",
        ));
    }
    if req.command.chars().any(|c| c.is_control()) {
        return Err(ErrorResponse::bad_request(
            "Command name contains invalid characters",
        ));
    }

    // Validate params payload size (max 1 MB)
    if let Ok(size) = serde_json::to_string(&req.params).map(|s| s.len())
        && size > 1024 * 1024
    {
        return Err(ErrorResponse::bad_request(
            "Invoke parameters too large (max 1 MB)",
        ));
    }

    let caller = derive_extension_caller_kind(
        session.as_ref().map(|e| &e.0),
        req.prepared_operation_id.as_deref(),
    );
    let allow_share_proxy_readonly = is_share_proxy_session(session.as_ref().map(|e| &e.0))
        && req.prepared_operation_id.is_none();
    let mut prepared = prepare_or_consume_extension_invoke_inner(
        &state,
        &id,
        &req.command,
        &req.params,
        req.prepared_operation_id.as_deref(),
        caller,
        allow_share_proxy_readonly,
    )
    .await?;
    // NM-314: CLI-only Chat `extension invoke` lands here — resolve platform
    // image handles on the host before the child process sees params.
    materialize_prepared_image_params(&mut prepared).await?;

    let result = match runtime.execute_prepared(&prepared).await {
        Ok(r) => r,
        Err(e) => {
            tracing::warn!(
                extension_id = %id,
                command = %req.command,
                operation_id = %prepared.operation_id,
                error = %e,
                "Extension invoke failed"
            );
            let msg = e.to_string();
            if msg.contains("stale prepared") || msg.contains("generation expired") {
                return Err(ErrorResponse::bad_request(msg));
            }
            return Err(ErrorResponse::internal(format!("Invoke failed: {}", e)));
        }
    };

    publish_extension_metrics_safe(&state, &id, &result).await;
    publish_extension_data_changed(&state, &id, &req.command, prepared.contract.effect);

    ok(serde_json::json!({
        "extension_id": id,
        "command": req.command,
        "operation_id": prepared.operation_id,
        "contract_version": prepared.contract.contract_version,
        "command_id": prepared.contract.id,
        "target": prepared.target,
        "effect": prepared.contract.effect,
        "replay_safety": prepared.contract.replay_safety,
        "capability_source": prepared.contract.capability_source,
        "param_fingerprint": prepared.param_fingerprint,
        "result": result,
        "timestamp": chrono::Utc::now().to_rfc3339(),
    }))
}

/// Emit a lightweight `extension-data` DataChanged event after mutating
/// extension commands so mounted extension UIs refresh in place without
/// triggering `extensions-changed` UMD reloads. Read-only queries never emit.
fn publish_extension_data_changed(
    state: &ServerState,
    extension_id: &str,
    command: &str,
    effect: neomind_core::extension::CommandEffect,
) {
    if effect == neomind_core::extension::CommandEffect::ReadOnly {
        return;
    }
    let Some(bus) = state.core.event_bus.clone() else {
        return;
    };
    let path = format!("/api/extensions/{extension_id}/command/{command}");
    let event = neomind_core::NeoMindEvent::DataChanged {
        domain: "extension-data".to_string(),
        method: "POST".to_string(),
        path,
        timestamp: chrono::Utc::now().timestamp_millis(),
    };
    tokio::spawn(async move {
        bus.publish(event).await;
    });
}

/// Resolve persisted AI toggles from the **shared** extension store.
///
/// Fail closed:
/// - storage/`load` errors → [`ErrorResponse::service_unavailable`] (deny execute)
/// - missing record → forbidden (never default to allow)
/// - `uninstalled` → forbidden (never default to allow)
///
/// Only consulted when [`ExtensionCallerKind::ai_policy_applies`] is true
/// (AiChat / AgentRuntime). HumanAdmin skips this gate (NM-241).
fn ai_policy_from_store(
    store: &neomind_storage::ExtensionStore,
    instance_id: &str,
) -> Result<(bool, Vec<String>), ErrorResponse> {
    let loaded = store.load(instance_id).map_err(|e| {
        ErrorResponse::service_unavailable(format!(
            "extension AI policy store unavailable for '{instance_id}': {e}"
        ))
    })?;
    ai_policy_from_loaded_record(instance_id, loaded)
}

/// Interpret an already-loaded policy record (or absence). Pure for tests.
fn ai_policy_from_loaded_record(
    instance_id: &str,
    loaded: Option<neomind_storage::ExtensionRecord>,
) -> Result<(bool, Vec<String>), ErrorResponse> {
    match loaded {
        None => Err(ErrorResponse::forbidden(format!(
            "no persisted AI policy record for extension '{instance_id}'; refuse invoke"
        ))),
        Some(r) if r.uninstalled => Err(ErrorResponse::forbidden(format!(
            "extension '{instance_id}' is marked uninstalled; refuse invoke"
        ))),
        Some(r) => Ok((r.ai_enabled, r.disabled_commands)),
    }
}

/// Resolve `/api/images/...` (and image-field data-URIs) inside a prepared
/// invoke's canonical params to raw base64 for extension IPC (NM-314).
///
/// Must run **after** claim/fingerprint (mint keeps the short reference) and
/// **before** [`ExtensionRuntime::execute_prepared`].
async fn materialize_prepared_image_params(
    prepared: &mut neomind_core::extension::PreparedInvoke,
) -> Result<(), ErrorResponse> {
    let data_dir = neomind_core::paths::data_dir();
    let params = std::mem::take(&mut prepared.canonical_params);
    prepared.canonical_params = tokio::task::spawn_blocking(move || {
        neomind_devices::image_storage::materialize_internal_image_refs_in_value(&params, &data_dir)
    })
    .await
    .map_err(|e| ErrorResponse::internal(format!("image materialization task failed: {e}")))?
    .map_err(ErrorResponse::bad_request)?;
    Ok(())
}

/// Shared prepare for HTTP execute + invoke (same path as CLI / tools).
///
/// Enforces AI access policy (`ai_enabled` / `disabled_commands` / `ai_exposed`)
/// when [`ExtensionCallerKind::ai_policy_applies`] (AiChat / AgentRuntime) so
/// Chat shell → `extension invoke` cannot bypass the toggles that already hide
/// direct tools from the LLM. HumanAdmin (JWT admin) skips the AI gate and
/// relies on normal RBAC; `ai_exposed=false` still blocks AI kinds only.
///
/// Caller kind is **server-derived** ([`derive_extension_caller_kind`]) — never
/// a request-body claim.
///
/// When `prepared_operation_id` is set (Chat path / AiChat), consumes that exact
/// Chat-authorized [`PreparedInvoke`] (NM-240). Otherwise mints a fresh
/// prepare for same-request human/direct execute.
#[cfg(test)]
async fn prepare_or_consume_extension_invoke(
    state: &ServerState,
    instance_id: &str,
    command_name: &str,
    raw_params: &serde_json::Value,
    prepared_operation_id: Option<&str>,
    caller: ExtensionCallerKind,
) -> Result<neomind_core::extension::PreparedInvoke, ErrorResponse> {
    prepare_or_consume_extension_invoke_inner(
        state,
        instance_id,
        command_name,
        raw_params,
        prepared_operation_id,
        caller,
        false,
    )
    .await
}

async fn prepare_or_consume_extension_invoke_inner(
    state: &ServerState,
    instance_id: &str,
    command_name: &str,
    raw_params: &serde_json::Value,
    prepared_operation_id: Option<&str>,
    caller: ExtensionCallerKind,
    allow_share_proxy_readonly: bool,
) -> Result<neomind_core::extension::PreparedInvoke, ErrorResponse> {
    // Descriptor + generation from the proxy registry load snapshot (same
    // entry execute binds). Do not require isolated liveness here — the
    // outer handler already checked presence; policy/prepare must work from
    // the registered snapshot alone.
    let info = state
        .extensions
        .registry
        .get_info(instance_id)
        .await
        .ok_or_else(|| ErrorResponse::not_found(format!("Extension '{instance_id}'")))?;

    let cmd = info
        .commands
        .iter()
        .find(|c| c.name == command_name)
        .ok_or_else(|| {
            let available: Vec<&str> = info.commands.iter().map(|c| c.name.as_str()).collect();
            ErrorResponse::bad_request(format!(
                "command '{command_name}' not found on extension '{instance_id}'. \
                 Available: [{}]. Next: neomind extension commands {instance_id}",
                available.join(", ")
            ))
        })?;

    // Verified share-proxy sessions (already gated by share_proxy_handler on
    // token validity, dashboard binding, and CommandEffect::ReadOnly) may run
    // explicitly read-only UI commands such as `get_record` without tripping
    // AI-only visibility gates (`ai_exposed=false`, `ai_enabled=false`,
    // `disabled_commands`).
    let share_proxy_readonly = allow_share_proxy_readonly
        && cmd.effect == Some(neomind_core::extension::CommandEffect::ReadOnly);
    if share_proxy_readonly
        && let Ok(Some(r)) = state.extensions.store.load(instance_id)
        && r.uninstalled
    {
        return Err(ErrorResponse::forbidden(format!(
            "extension '{instance_id}' is marked uninstalled; refuse invoke"
        )));
    }
    if caller.ai_policy_applies() && !share_proxy_readonly {
        // Shared pre-opened store — never reopen via global path (and never
        // default-allow on open/load failure).
        let (ext_ai_enabled, disabled_cmds) =
            ai_policy_from_store(state.extensions.store.as_ref(), instance_id)?;
        if let Some(reason) = neomind_core::extension::ai_command_access_denied(
            ext_ai_enabled,
            &disabled_cmds,
            command_name,
            cmd.ai_exposed,
        ) {
            return Err(ErrorResponse::forbidden(reason));
        }
    }

    if let Some(op_id) = prepared_operation_id {
        return neomind_core::extension::consume_chat_prepared_for_execute(
            op_id,
            instance_id,
            command_name,
            raw_params,
        )
        .map_err(ErrorResponse::bad_request);
    }

    let version = Some(info.metadata.version.as_str());
    // Token comes from the same load snapshot as `cmd` / `info` — never "current".
    neomind_core::extension::prepare_invoke(neomind_core::extension::PrepareInvokeRequest {
        instance_id,
        command: cmd,
        raw_params,
        extension_version: version,
        package_digest: None,
        capability_generation: &info.capability_generation,
    })
    .map_err(ErrorResponse::bad_request)
}

/// Test/compat alias — AgentRuntime fresh prepare (AI policy applies).
#[cfg(test)]
async fn prepare_extension_invoke(
    state: &ServerState,
    instance_id: &str,
    command_name: &str,
    raw_params: &serde_json::Value,
) -> Result<neomind_core::extension::PreparedInvoke, ErrorResponse> {
    prepare_or_consume_extension_invoke(
        state,
        instance_id,
        command_name,
        raw_params,
        None,
        ExtensionCallerKind::AgentRuntime,
    )
    .await
}

/// GET /api/extensions/:id/stream
/// Get streaming output from an extension.
///
/// Returns information about the extension's stream capability.
/// For actual streaming, clients should use WebSocket or SSE endpoints.
///
/// V2: Streaming capability not declared in command config.
/// This endpoint always returns false for streaming support.
pub async fn stream_extension_handler(
    State(state): State<ServerState>,
    Path(id): Path<String>,
) -> HandlerResult<serde_json::Value> {
    // Check if extension exists and get its info
    let info = state.extensions.runtime.get_info(&id).await;
    let Some(info) = info else {
        return Err(ErrorResponse::not_found(format!("Extension {}", id)));
    };

    // Isolated extensions support streaming via WebSocket
    let has_streaming = info.is_isolated && info.is_running;
    let stream_url = if has_streaming {
        format!("/api/extensions/{}/stream", id)
    } else {
        String::new()
    };

    ok(serde_json::json!({
        "extension_id": id,
        "supports_streaming": has_streaming,
        "stream_url": stream_url,
        "output_mode": if has_streaming { "stream" } else { "once" },
    }))
}

// ============================================================================
// Command-Based Extension DTOs and Handlers
// ============================================================================

/// Command descriptor DTO
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CommandDescriptorDto {
    pub id: String,
    /// Type-level contract id: `extension.type/{type_base}/{command}`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command_id: Option<String>,
    /// Contract schema version.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub contract_version: Option<String>,
    /// Capability provenance after host resolve.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub capability_source: Option<neomind_core::extension::CapabilitySource>,
    pub display_name: String,
    pub description: String,
    pub input_schema: serde_json::Value,
    pub output_fields: Vec<OutputFieldDto>,
    pub config: CommandConfigDto,
    /// True when this command is excluded from the LLM tool registry — either
    /// named in the parent extension's `disabled_commands` list, the parent
    /// extension's master `ai_enabled` flag is off, or the extension declared
    /// `ai_exposed=false` for it.
    #[serde(default)]
    pub disabled: bool,
    /// The extension author's declaration: false means UI/automation-only,
    /// never sent to the LLM. When false the toggle is locked.
    #[serde(default = "default_true")]
    pub ai_exposed: bool,
    /// Side-effect class after host resolve (`read_only` | `mutating`).
    #[serde(default)]
    pub effect: neomind_core::extension::CommandEffect,
    /// Replay safety after host resolve (`safe` | `unsafe`).
    #[serde(default)]
    pub replay_safety: neomind_core::extension::CommandReplaySafety,
    /// Immediate vs async track (`immediate` | `async`).
    #[serde(default)]
    pub execution: neomind_core::extension::CommandExecutionKind,
    /// Validated params example for invoke (NM-247). Omitted when unreliable.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub params_example: Option<serde_json::Value>,
}

fn default_true() -> bool {
    true
}

/// Output field DTO
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OutputFieldDto {
    pub name: String,
    pub data_type: String,
    pub unit: Option<String>,
    pub description: String,
    pub is_primary: bool,
    pub aggregatable: bool,
    pub default_agg_func: String,
}

/// Command configuration DTO
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CommandConfigDto {
    pub requires_auth: bool,
    pub timeout_ms: u64,
    pub is_stream: bool,
    pub expected_duration_ms: Option<u64>,
}

/// Data source info DTO
/// Matches frontend ExtensionDataSourceInfo interface
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DataSourceInfoDto {
    pub id: String, // Format: "extension:{extension_id}:{command}:{field}"
    pub extension_id: String,
    pub command: String,
    pub field: String,
    pub display_name: String,
    pub data_type: String,
    pub unit: Option<String>,
    pub description: String,
    pub aggregatable: bool,
    pub default_agg_func: String,
}

/// Query params for AI-visible command search (NM-252).
#[derive(Debug, Deserialize)]
pub struct SearchExtensionCommandsQuery {
    /// Task / capability phrase to match against installed commands.
    pub q: String,
    /// Optional: scope search to one extension id (@-mention).
    #[serde(default)]
    pub extension: Option<String>,
}

/// GET /api/extensions/commands/search
///
/// Host-rank AI-visible commands from the current registry snapshot
/// (`ai_enabled` / `disabled_commands` / `ai_exposed`). Caps ≤3 hits /
/// ~500 tokens (purpose + required params). Zero hits are valid.
#[utoipa::path(
    get,
    path = "/api/extensions/commands/search",
    tag = "extensions",
    params(
        ("q" = String, Query, description = "Task phrase to search"),
        ("extension" = Option<String>, Query, description = "Optional extension id scope"),
    ),
    responses(
        (status = 200, description = "Ranked AI-visible command hits (may be empty)"),
    )
)]
pub async fn search_extension_commands_handler(
    axum::extract::Query(query): axum::extract::Query<SearchExtensionCommandsQuery>,
) -> HandlerResult<neomind_core::extension::AiCommandSearchResult> {
    let result = neomind_core::extension::search_ai_extension_commands(
        &query.q,
        query.extension.as_deref(),
        neomind_core::extension::AI_COMMAND_SEARCH_MAX_HITS,
        neomind_core::extension::AI_COMMAND_SEARCH_MAX_CHARS,
    );
    ok(result)
}

/// GET /api/extensions/:id/commands
///
/// List all commands for an extension (V2 format)
#[utoipa::path(
    get,
    path = "/api/extensions/{id}/commands",
    tag = "extensions",
    params(
        ("id" = String, Path, description = "Extension id"),
    ),
    responses(
        (status = 200, description = "Toolbox commands exposed by an extension"),
        (status = 404, description = "Not found"),
    )
)]
pub async fn list_extension_commands_handler(
    State(state): State<ServerState>,
    Path(id): Path<String>,
) -> HandlerResult<Vec<CommandDescriptorDto>> {
    let info = state
        .extensions
        .runtime
        .get(&id)
        .await
        .ok_or_else(|| ErrorResponse::not_found(format!("Extension {}", id)))?;

    // Same fail-closed policy source as invoke/execute (shared store).
    let (ext_enabled, disabled_cmds_vec) =
        ai_policy_from_store(state.extensions.store.as_ref(), &id)?;
    let disabled_cmds: std::collections::HashSet<String> = disabled_cmds_vec.into_iter().collect();

    let version = Some(info.metadata.version.as_str());
    let result: Vec<CommandDescriptorDto> = info
        .commands
        .iter()
        .map(|cmd| {
            let def = neomind_core::extension::from_extension_command(&id, cmd, version, None);
            CommandDescriptorDto {
                id: cmd.name.clone(),
                command_id: Some(def.id.clone()),
                contract_version: Some(def.contract_version.clone()),
                capability_source: Some(def.capability_source.clone()),
                display_name: cmd.display_name.clone(),
                description: def.description.clone(),
                input_schema: def.input_schema.clone(),
                output_fields: vec![], // V2: Commands don't declare output fields
                config: CommandConfigDto {
                    requires_auth: false,
                    timeout_ms: 300000,
                    is_stream: false,
                    expected_duration_ms: None,
                },
                disabled: !ext_enabled || !cmd.ai_exposed || disabled_cmds.contains(&cmd.name),
                ai_exposed: cmd.ai_exposed,
                effect: def.effect,
                replay_safety: def.replay_safety,
                execution: def.execution,
                params_example: neomind_core::extension::validated_params_example_for_command(cmd),
            }
        })
        .collect();

    ok(result)
}

/// Request body for run/load and per-command tool-enable toggles.
#[derive(utoipa::ToSchema, Debug, Deserialize)]
pub struct SetToolEnabledRequest {
    pub enabled: bool,
}

/// Request body for the AI master switch.
#[derive(utoipa::ToSchema, Debug, Deserialize)]
pub struct SetAiEnabledRequest {
    pub ai_enabled: bool,
}

/// Rebuild the ToolRegistry disabled set from the on-disk state of all
/// extensions and push it live. Called from AI / per-command PATCH handlers
/// so the LLM picks up the change on the next tool-calling round without a
/// server restart. Cheap: O(n_extensions × n_commands) string formatting.
pub(crate) async fn refresh_tool_registry_disabled(state: &ServerState) {
    let Some(registry) = state.agents.session_manager.get_tool_registry().await else {
        return;
    };

    let mut disabled: std::collections::HashSet<String> = std::collections::HashSet::new();
    let store = state.extensions.store.clone();
    {
        if let Ok(records) = store.load_all() {
            for r in records {
                // Keep AI catalog visibility in sync with the same policy
                // `extension commands` / invoke enforce (NM-247).
                neomind_core::extension::set_instance_ai_visibility(
                    &r.id,
                    r.ai_enabled,
                    r.disabled_commands.clone(),
                );
                if !r.ai_enabled {
                    // AI master off: every command of this extension is hidden
                    // from the LLM. Run/load `enabled` is intentionally ignored
                    // here — AI-off must not be conflated with unload.
                    if let Some(info) = state.extensions.runtime.get(&r.id).await {
                        for cmd in &info.commands {
                            disabled.insert(format!("{}:{}", r.id, cmd.name));
                        }
                    }
                    continue;
                }
                for cmd_name in &r.disabled_commands {
                    disabled.insert(format!("{}:{}", r.id, cmd_name));
                }
                // Author-declared hidden commands (ai_exposed=false) are
                // always hidden — admin toggles cannot override.
                if let Some(info) = state.extensions.runtime.get(&r.id).await {
                    for cmd in &info.commands {
                        if !cmd.ai_exposed {
                            disabled.insert(format!("{}:{}", r.id, cmd.name));
                        }
                    }
                }
            }
        }
    }
    registry.set_disabled(disabled);
}

/// PATCH /api/extensions/:id/commands/:cmd/enabled
///
/// Per-command tool-toggle. `enabled=false` adds the command to
/// `disabled_commands`; `enabled=true` removes it. Master `ai_enabled` flag
/// is untouched. Storage is the source of truth; the live ToolRegistry is
/// refreshed from storage after the write.
#[utoipa::path(
    patch,
    path = "/api/extensions/{id}/commands/{cmd}/enabled",
    tag = "extensions",
    params(
        ("id" = String, Path, description = "Extension id"),
        ("cmd" = String, Path, description = "Command name"),
    ),
    request_body = SetToolEnabledRequest,
    responses(
        (status = 200, description = "Per-command enable flag updated"),
        (status = 404, description = "Not found"),
    )
)]
pub async fn set_extension_command_enabled_handler(
    State(state): State<ServerState>,
    Path((id, cmd)): Path<(String, String)>,
    Json(req): Json<SetToolEnabledRequest>,
) -> HandlerResult<serde_json::Value> {
    validate_extension_id(&id)?;
    if cmd.is_empty() {
        return Err(ErrorResponse::bad_request(
            "Command name required".to_string(),
        ));
    }

    // Shared pre-opened store from ServerState (was: per-request
    // ExtensionStore::open, whose failure swallowed into a 500).
    let store = state.extensions.store.clone();
    let mut record = store
        .load(&id)
        .map_err(|e| ErrorResponse::internal(format!("Load extension: {e}")))?
        .ok_or_else(|| ErrorResponse::not_found(format!("Extension {id}")))?;

    if req.enabled {
        record.disabled_commands.retain(|c| c != &cmd);
    } else if !record.disabled_commands.iter().any(|c| c == &cmd) {
        record.disabled_commands.push(cmd.clone());
    }
    record.touch();
    store
        .save(&record)
        .map_err(|e| ErrorResponse::internal(format!("Save extension: {e}")))?;

    refresh_tool_registry_disabled(&state).await;
    state.sync_extension_skills(&id).await;

    tracing::info!(
        extension = %id,
        command = %cmd,
        enabled = req.enabled,
        "extension command tool-toggle updated"
    );
    ok(json!({ "id": id, "command": cmd, "enabled": req.enabled }))
}

/// Module tests for AI policy fail-closed on `prepare_extension_invoke` +
/// registry execute — **not** full Axum route or desktop acceptance.
///
/// Corrupt-store seams need `--features testing` (pulls
/// `neomind-storage/test-utils`).
#[cfg(test)]
mod ai_policy_fail_closed_tests {
    use super::*;
    use axum::http::StatusCode;
    use neomind_core::extension::system::{
        DynExtension, Extension, ExtensionCommand, ExtensionMetadata, MetricDefinition,
    };
    use neomind_storage::ExtensionRecord;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, OnceLock};

    fn ping_cmd() -> ExtensionCommand {
        ExtensionCommand {
            name: "ping".into(),
            display_name: "Ping".into(),
            description: "test".into(),
            payload_template: String::new(),
            parameters: Vec::new(),
            fixed_values: std::collections::HashMap::new(),
            samples: Vec::new(),
            parameter_groups: Vec::new(),
            ai_exposed: true,
            effect: Some(neomind_core::extension::system::CommandEffect::ReadOnly),
            replay_safety: Some(neomind_core::extension::system::CommandReplaySafety::Safe),
            execution: Some(neomind_core::extension::system::CommandExecutionKind::Immediate),
        }
    }

    struct CountingExt {
        calls: Arc<AtomicUsize>,
    }

    #[async_trait::async_trait]
    impl Extension for CountingExt {
        fn metadata(&self) -> &ExtensionMetadata {
            static M: OnceLock<ExtensionMetadata> = OnceLock::new();
            M.get_or_init(|| ExtensionMetadata::new("ai-policy-ext", "AI Policy Ext", "1.0.0"))
        }
        fn metrics(&self) -> Vec<MetricDefinition> {
            Vec::new()
        }
        fn commands(&self) -> Vec<ExtensionCommand> {
            vec![ping_cmd()]
        }
        async fn execute_command(
            &self,
            _command: &str,
            _args: &serde_json::Value,
        ) -> neomind_core::extension::system::Result<serde_json::Value> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            Ok(json!({"ok": true}))
        }
        fn as_any(&self) -> &dyn std::any::Any {
            self
        }
    }

    fn base_record(id: &str) -> ExtensionRecord {
        ExtensionRecord::new(
            id.into(),
            "AI Policy Ext".into(),
            "/tmp/ai-policy-ext".into(),
            "native".into(),
            "1.0.0".into(),
        )
    }

    /// Direct call to shared prepare then registry execute (same sequence as
    /// HTTP handlers use after routing). Not an Axum route test.
    async fn prepare_then_registry_execute(
        state: &ServerState,
        id: &str,
        command: &str,
        calls: &AtomicUsize,
    ) -> Result<serde_json::Value, ErrorResponse> {
        let before = calls.load(Ordering::SeqCst);
        let prepared = prepare_extension_invoke(state, id, command, &json!({})).await?;
        let out = state
            .extensions
            .registry
            .execute_prepared(&prepared)
            .await
            .map_err(|e| ErrorResponse::internal(e.to_string()))?;
        assert!(
            calls.load(Ordering::SeqCst) > before,
            "successful prepare must reach extension execute"
        );
        Ok(out)
    }

    #[test]
    fn loaded_record_none_and_uninstalled_never_default_allow() {
        let err = ai_policy_from_loaded_record("x", None).unwrap_err();
        assert_eq!(err.status, StatusCode::FORBIDDEN);
        assert!(err.message.contains("no persisted AI policy"));

        let mut r = base_record("x");
        r.uninstalled = true;
        let err = ai_policy_from_loaded_record("x", Some(r)).unwrap_err();
        assert_eq!(err.status, StatusCode::FORBIDDEN);
        assert!(err.message.contains("uninstalled"));
    }

    /// Needs `neomind-storage/test-utils` via `--features testing`.
    #[cfg(feature = "testing")]
    #[test]
    fn store_load_error_is_service_unavailable() {
        let store = neomind_storage::ExtensionStore::open(":memory:").unwrap();
        store
            .insert_unreadable_bytes_for_test("broken", b"{not-json")
            .unwrap();
        let err = ai_policy_from_store(store.as_ref(), "broken").unwrap_err();
        assert_eq!(err.status, StatusCode::SERVICE_UNAVAILABLE);
        assert!(err.message.contains("policy store unavailable"));
    }

    #[tokio::test]
    async fn persisted_disable_blocks_prepare_before_execute() {
        let state = ServerState::new_for_testing().await;
        let id = "ai-policy-ext";
        let calls = Arc::new(AtomicUsize::new(0));
        let ext: DynExtension = Arc::new(tokio::sync::RwLock::new(Box::new(CountingExt {
            calls: calls.clone(),
        })));
        state
            .extensions
            .registry
            .register(id.into(), ext)
            .await
            .unwrap();

        let mut rec = base_record(id);
        rec.disabled_commands = vec!["ping".into()];
        state.extensions.store.save(&rec).unwrap();

        let err = prepare_then_registry_execute(&state, id, "ping", calls.as_ref())
            .await
            .unwrap_err();
        assert_eq!(err.status, StatusCode::FORBIDDEN, "msg={}", err.message);
        assert!(
            err.message.contains("disabled_commands") || err.message.contains("disabled"),
            "got: {}",
            err.message
        );
        assert_eq!(
            calls.load(Ordering::SeqCst),
            0,
            "disabled command must not reach extension execute"
        );
    }

    /// Needs `neomind-storage/test-utils` via `--features testing`.
    #[cfg(feature = "testing")]
    #[tokio::test]
    async fn store_read_failure_after_disable_never_reaches_execute() {
        let state = ServerState::new_for_testing().await;
        let id = "ai-policy-readfail";
        let calls = Arc::new(AtomicUsize::new(0));

        // Distinct metadata id must match register id for snapshot lookup.
        struct CountingExt2 {
            id: String,
            calls: Arc<AtomicUsize>,
        }
        #[async_trait::async_trait]
        impl Extension for CountingExt2 {
            fn metadata(&self) -> &ExtensionMetadata {
                // Leak one metadata per test id — fine in unit tests.
                Box::leak(Box::new(ExtensionMetadata::new(
                    self.id.clone(),
                    "RF",
                    "1.0.0",
                )))
            }
            fn metrics(&self) -> Vec<MetricDefinition> {
                Vec::new()
            }
            fn commands(&self) -> Vec<ExtensionCommand> {
                vec![ping_cmd()]
            }
            async fn execute_command(
                &self,
                _command: &str,
                _args: &serde_json::Value,
            ) -> neomind_core::extension::system::Result<serde_json::Value> {
                self.calls.fetch_add(1, Ordering::SeqCst);
                Ok(json!({"ok": true}))
            }
            fn as_any(&self) -> &dyn std::any::Any {
                self
            }
        }

        let ext: DynExtension = Arc::new(tokio::sync::RwLock::new(Box::new(CountingExt2 {
            id: id.into(),
            calls: calls.clone(),
        })));
        state
            .extensions
            .registry
            .register(id.into(), ext)
            .await
            .unwrap();

        // Persist a real disable first (policy intent), then corrupt the row so
        // the next load errors — must stay deny, never fall open to execute.
        let mut rec = base_record(id);
        rec.disabled_commands = vec!["ping".into()];
        state.extensions.store.save(&rec).unwrap();
        state
            .extensions
            .store
            .insert_unreadable_bytes_for_test(id, b"{\"enabled\":true,\"disabled_commands\":[]")
            .unwrap();

        let err = prepare_then_registry_execute(&state, id, "ping", calls.as_ref())
            .await
            .unwrap_err();
        assert_eq!(
            err.status,
            StatusCode::SERVICE_UNAVAILABLE,
            "msg={}",
            err.message
        );
        assert_eq!(
            calls.load(Ordering::SeqCst),
            0,
            "store read failure must not reach extension execute"
        );
    }

    #[tokio::test]
    async fn ai_enabled_false_blocks_prepare_while_run_enabled() {
        let state = ServerState::new_for_testing().await;
        let id = "ai-policy-ai-off";
        let calls = Arc::new(AtomicUsize::new(0));

        struct CountingExtAiOff {
            calls: Arc<AtomicUsize>,
        }
        #[async_trait::async_trait]
        impl Extension for CountingExtAiOff {
            fn metadata(&self) -> &ExtensionMetadata {
                static M: OnceLock<ExtensionMetadata> = OnceLock::new();
                M.get_or_init(|| ExtensionMetadata::new("ai-policy-ai-off", "AI Off", "1.0.0"))
            }
            fn metrics(&self) -> Vec<MetricDefinition> {
                Vec::new()
            }
            fn commands(&self) -> Vec<ExtensionCommand> {
                vec![ping_cmd()]
            }
            async fn execute_command(
                &self,
                _command: &str,
                _args: &serde_json::Value,
            ) -> neomind_core::extension::system::Result<serde_json::Value> {
                self.calls.fetch_add(1, Ordering::SeqCst);
                Ok(json!({"ok": true}))
            }
            fn as_any(&self) -> &dyn std::any::Any {
                self
            }
        }

        let ext: DynExtension = Arc::new(tokio::sync::RwLock::new(Box::new(CountingExtAiOff {
            calls: calls.clone(),
        })));
        state
            .extensions
            .registry
            .register(id.into(), ext)
            .await
            .unwrap();

        let mut rec = base_record(id);
        rec.enabled = true;
        rec.ai_enabled = false;
        state.extensions.store.save(&rec).unwrap();

        let err = prepare_then_registry_execute(&state, id, "ping", calls.as_ref())
            .await
            .unwrap_err();
        assert_eq!(err.status, StatusCode::FORBIDDEN, "msg={}", err.message);
        assert!(
            err.message.contains("ai_enabled=false") || err.message.contains("AI is disabled"),
            "got: {}",
            err.message
        );
        assert_eq!(calls.load(Ordering::SeqCst), 0);

        // Run-state remains loadable independently of the AI gate.
        let loaded = state.extensions.store.load(id).unwrap().unwrap();
        assert!(loaded.enabled);
        assert!(!loaded.ai_enabled);
        // auto_start defaults false on base_record — flip and confirm filter.
        let mut rec2 = loaded;
        rec2.auto_start = true;
        state.extensions.store.save(&rec2).unwrap();
        let auto = state.extensions.store.load_auto_start().unwrap();
        assert!(
            auto.iter().any(|r| r.id == id),
            "enabled=true + ai_enabled=false must still auto-start"
        );
    }

    #[tokio::test]
    async fn enabled_policy_allows_prepare_and_execute() {
        let state = ServerState::new_for_testing().await;
        let id = "ai-policy-ok";
        let calls = Arc::new(AtomicUsize::new(0));

        struct CountingExt3 {
            calls: Arc<AtomicUsize>,
        }
        #[async_trait::async_trait]
        impl Extension for CountingExt3 {
            fn metadata(&self) -> &ExtensionMetadata {
                static M: OnceLock<ExtensionMetadata> = OnceLock::new();
                M.get_or_init(|| ExtensionMetadata::new("ai-policy-ok", "OK", "1.0.0"))
            }
            fn metrics(&self) -> Vec<MetricDefinition> {
                Vec::new()
            }
            fn commands(&self) -> Vec<ExtensionCommand> {
                vec![ping_cmd()]
            }
            async fn execute_command(
                &self,
                _command: &str,
                _args: &serde_json::Value,
            ) -> neomind_core::extension::system::Result<serde_json::Value> {
                self.calls.fetch_add(1, Ordering::SeqCst);
                Ok(json!({"ok": true}))
            }
            fn as_any(&self) -> &dyn std::any::Any {
                self
            }
        }

        let ext: DynExtension = Arc::new(tokio::sync::RwLock::new(Box::new(CountingExt3 {
            calls: calls.clone(),
        })));
        state
            .extensions
            .registry
            .register(id.into(), ext)
            .await
            .unwrap();
        state.extensions.store.save(&base_record(id)).unwrap();

        prepare_then_registry_execute(&state, id, "ping", calls.as_ref())
            .await
            .expect("enabled policy must allow");
        assert_eq!(calls.load(Ordering::SeqCst), 1);
    }

    fn admin_session() -> SessionInfo {
        SessionInfo {
            user_id: "user-admin-1".into(),
            username: "admin".into(),
            role: crate::auth_users::UserRole::Admin,
            created_at: 0,
            expires_at: i64::MAX,
        }
    }

    fn apikey_session() -> SessionInfo {
        SessionInfo {
            user_id: "apikey:key-1".into(),
            username: "cli".into(),
            role: crate::auth_users::UserRole::Admin,
            created_at: 0,
            expires_at: i64::MAX,
        }
    }

    #[test]
    fn derive_caller_kind_is_server_side_not_body_claim() {
        // Chat prepare token wins over any session → AiChat.
        assert_eq!(
            derive_extension_caller_kind(Some(&admin_session()), Some("op-1")),
            ExtensionCallerKind::AiChat
        );
        // JWT admin, no Chat token → HumanAdmin.
        assert_eq!(
            derive_extension_caller_kind(Some(&admin_session()), None),
            ExtensionCallerKind::HumanAdmin
        );
        // API-key service account stays AgentRuntime even with Admin role.
        assert_eq!(
            derive_extension_caller_kind(Some(&apikey_session()), None),
            ExtensionCallerKind::AgentRuntime
        );
        // Missing session → AgentRuntime (fail closed to AI policy).
        assert_eq!(
            derive_extension_caller_kind(None, None),
            ExtensionCallerKind::AgentRuntime
        );
        // Non-admin JWT is not HumanAdmin (RBAC, not AI bypass).
        let user = SessionInfo {
            user_id: "user-2".into(),
            username: "alice".into(),
            role: crate::auth_users::UserRole::User,
            created_at: 0,
            expires_at: i64::MAX,
        };
        assert_eq!(
            derive_extension_caller_kind(Some(&user), None),
            ExtensionCallerKind::AgentRuntime
        );
        // share-proxy must not become HumanAdmin.
        let proxy = SessionInfo {
            user_id: "share-proxy".into(),
            username: "share-proxy".into(),
            role: crate::auth_users::UserRole::User,
            created_at: 0,
            expires_at: i64::MAX,
        };
        assert_eq!(
            derive_extension_caller_kind(Some(&proxy), None),
            ExtensionCallerKind::AgentRuntime
        );
    }

    #[tokio::test]
    async fn human_admin_bypasses_ai_enabled_false() {
        let state = ServerState::new_for_testing().await;
        let id = "nm241-human-bypass";
        let calls = Arc::new(AtomicUsize::new(0));

        struct Ext {
            calls: Arc<AtomicUsize>,
        }
        #[async_trait::async_trait]
        impl Extension for Ext {
            fn metadata(&self) -> &ExtensionMetadata {
                static M: OnceLock<ExtensionMetadata> = OnceLock::new();
                M.get_or_init(|| ExtensionMetadata::new("nm241-human-bypass", "HB", "1.0.0"))
            }
            fn metrics(&self) -> Vec<MetricDefinition> {
                Vec::new()
            }
            fn commands(&self) -> Vec<ExtensionCommand> {
                vec![ping_cmd()]
            }
            async fn execute_command(
                &self,
                _command: &str,
                _args: &serde_json::Value,
            ) -> neomind_core::extension::system::Result<serde_json::Value> {
                self.calls.fetch_add(1, Ordering::SeqCst);
                Ok(json!({"ok": true}))
            }
            fn as_any(&self) -> &dyn std::any::Any {
                self
            }
        }

        let ext: DynExtension = Arc::new(tokio::sync::RwLock::new(Box::new(Ext {
            calls: calls.clone(),
        })));
        state
            .extensions
            .registry
            .register(id.into(), ext)
            .await
            .unwrap();
        let mut rec = base_record(id);
        rec.enabled = true;
        rec.ai_enabled = false;
        state.extensions.store.save(&rec).unwrap();

        // AgentRuntime still blocked.
        let err = prepare_or_consume_extension_invoke(
            &state,
            id,
            "ping",
            &json!({}),
            None,
            ExtensionCallerKind::AgentRuntime,
        )
        .await
        .unwrap_err();
        assert_eq!(err.status, StatusCode::FORBIDDEN);
        assert_eq!(calls.load(Ordering::SeqCst), 0);

        // HumanAdmin prepares + executes despite ai_enabled=false.
        let prepared = prepare_or_consume_extension_invoke(
            &state,
            id,
            "ping",
            &json!({}),
            None,
            ExtensionCallerKind::HumanAdmin,
        )
        .await
        .expect("HumanAdmin must bypass AI gate");
        state
            .extensions
            .registry
            .execute_prepared(&prepared)
            .await
            .unwrap();
        assert_eq!(calls.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn human_admin_can_run_ai_exposed_false_command() {
        let state = ServerState::new_for_testing().await;
        let id = "nm241-hidden-cmd";
        let calls = Arc::new(AtomicUsize::new(0));

        fn hidden_cmd() -> ExtensionCommand {
            let mut c = ping_cmd();
            c.name = "secret".into();
            c.ai_exposed = false;
            c
        }

        struct Ext {
            calls: Arc<AtomicUsize>,
        }
        #[async_trait::async_trait]
        impl Extension for Ext {
            fn metadata(&self) -> &ExtensionMetadata {
                static M: OnceLock<ExtensionMetadata> = OnceLock::new();
                M.get_or_init(|| ExtensionMetadata::new("nm241-hidden-cmd", "H", "1.0.0"))
            }
            fn metrics(&self) -> Vec<MetricDefinition> {
                Vec::new()
            }
            fn commands(&self) -> Vec<ExtensionCommand> {
                vec![hidden_cmd()]
            }
            async fn execute_command(
                &self,
                _command: &str,
                _args: &serde_json::Value,
            ) -> neomind_core::extension::system::Result<serde_json::Value> {
                self.calls.fetch_add(1, Ordering::SeqCst);
                Ok(json!({"ok": true}))
            }
            fn as_any(&self) -> &dyn std::any::Any {
                self
            }
        }

        let ext: DynExtension = Arc::new(tokio::sync::RwLock::new(Box::new(Ext {
            calls: calls.clone(),
        })));
        state
            .extensions
            .registry
            .register(id.into(), ext)
            .await
            .unwrap();
        state.extensions.store.save(&base_record(id)).unwrap();

        let err = prepare_or_consume_extension_invoke(
            &state,
            id,
            "secret",
            &json!({}),
            None,
            ExtensionCallerKind::AiChat,
        )
        .await
        .unwrap_err();
        assert!(err.message.contains("ai_exposed=false"), "{}", err.message);

        let prepared = prepare_or_consume_extension_invoke(
            &state,
            id,
            "secret",
            &json!({}),
            None,
            ExtensionCallerKind::HumanAdmin,
        )
        .await
        .expect("HumanAdmin may run author-hidden commands");
        state
            .extensions
            .registry
            .execute_prepared(&prepared)
            .await
            .unwrap();
        assert_eq!(calls.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn aichat_prepared_token_still_ai_gated_before_consume() {
        // NM-241 must not regress NM-240: AiChat still hits AI policy before
        // consume_chat_prepared_for_execute. With ai_enabled=false the call
        // refuses without attempting consume (so a missing token is fine).
        let state = ServerState::new_for_testing().await;
        let id = "nm241-aichat-gate";
        let calls = Arc::new(AtomicUsize::new(0));

        struct Ext {
            calls: Arc<AtomicUsize>,
        }
        #[async_trait::async_trait]
        impl Extension for Ext {
            fn metadata(&self) -> &ExtensionMetadata {
                static M: OnceLock<ExtensionMetadata> = OnceLock::new();
                M.get_or_init(|| ExtensionMetadata::new("nm241-aichat-gate", "A", "1.0.0"))
            }
            fn metrics(&self) -> Vec<MetricDefinition> {
                Vec::new()
            }
            fn commands(&self) -> Vec<ExtensionCommand> {
                vec![ping_cmd()]
            }
            async fn execute_command(
                &self,
                _command: &str,
                _args: &serde_json::Value,
            ) -> neomind_core::extension::system::Result<serde_json::Value> {
                self.calls.fetch_add(1, Ordering::SeqCst);
                Ok(json!({"ok": true}))
            }
            fn as_any(&self) -> &dyn std::any::Any {
                self
            }
        }

        let ext: DynExtension = Arc::new(tokio::sync::RwLock::new(Box::new(Ext {
            calls: calls.clone(),
        })));
        state
            .extensions
            .registry
            .register(id.into(), ext)
            .await
            .unwrap();
        let mut rec = base_record(id);
        rec.ai_enabled = false;
        state.extensions.store.save(&rec).unwrap();

        // prepared_operation_id present → derive AiChat; policy still forbids
        // before NM-240 consume (token never looked up).
        let err = prepare_or_consume_extension_invoke(
            &state,
            id,
            "ping",
            &json!({}),
            Some("would-be-chat-token"),
            ExtensionCallerKind::AiChat,
        )
        .await
        .unwrap_err();
        assert_eq!(err.status, StatusCode::FORBIDDEN);
        assert!(
            err.message.contains("ai_enabled=false") || err.message.contains("AI is disabled"),
            "got: {}",
            err.message
        );
        assert_eq!(calls.load(Ordering::SeqCst), 0);
    }

    /// NM-240 path: when AI policy allows, prepared_operation_id still
    /// consumes the Chat-authorized prepare (not a fresh mint).
    #[tokio::test]
    async fn nm240_prepared_consume_still_used_for_aichat_when_ai_allows() {
        let state = ServerState::new_for_testing().await;
        let id = "nm241-nm240-consume";
        let calls = Arc::new(AtomicUsize::new(0));

        struct Ext {
            calls: Arc<AtomicUsize>,
        }
        #[async_trait::async_trait]
        impl Extension for Ext {
            fn metadata(&self) -> &ExtensionMetadata {
                static M: OnceLock<ExtensionMetadata> = OnceLock::new();
                M.get_or_init(|| ExtensionMetadata::new("nm241-nm240-consume", "C", "1.0.0"))
            }
            fn metrics(&self) -> Vec<MetricDefinition> {
                Vec::new()
            }
            fn commands(&self) -> Vec<ExtensionCommand> {
                vec![ping_cmd()]
            }
            async fn execute_command(
                &self,
                _command: &str,
                _args: &serde_json::Value,
            ) -> neomind_core::extension::system::Result<serde_json::Value> {
                self.calls.fetch_add(1, Ordering::SeqCst);
                Ok(json!({"ok": true}))
            }
            fn as_any(&self) -> &dyn std::any::Any {
                self
            }
        }

        let ext: DynExtension = Arc::new(tokio::sync::RwLock::new(Box::new(Ext {
            calls: calls.clone(),
        })));
        state
            .extensions
            .registry
            .register(id.into(), ext)
            .await
            .unwrap();
        state.extensions.store.save(&base_record(id)).unwrap();

        let params = json!({});
        let issued =
            neomind_core::extension::prepare_and_issue_for_chat(id, "ping", &params).unwrap();
        neomind_core::extension::authorize_prepared_for_chat(
            &issued.operation_id,
            &issued.capability_generation,
            &issued.param_fingerprint,
        )
        .unwrap();

        let prepared = prepare_or_consume_extension_invoke(
            &state,
            id,
            "ping",
            &params,
            Some(&issued.operation_id),
            ExtensionCallerKind::AiChat,
        )
        .await
        .expect("AiChat with valid token must consume");
        assert_eq!(prepared.operation_id, issued.operation_id);

        // Single-consume: second attempt fails at consume (token gone).
        let err = prepare_or_consume_extension_invoke(
            &state,
            id,
            "ping",
            &params,
            Some(&issued.operation_id),
            ExtensionCallerKind::AiChat,
        )
        .await
        .unwrap_err();
        assert_eq!(err.status, StatusCode::BAD_REQUEST);
        assert_eq!(calls.load(Ordering::SeqCst), 0);
    }

    #[tokio::test]
    async fn share_proxy_allows_readonly_ai_hidden_command_even_when_ai_disabled() {
        let state = ServerState::new_for_testing().await;
        let id = "nm-share-ro-hidden";
        let calls = Arc::new(AtomicUsize::new(0));

        fn ro_hidden_cmd() -> ExtensionCommand {
            let mut c = ping_cmd();
            c.name = "get_record".into();
            c.ai_exposed = false;
            c.effect = Some(neomind_core::extension::CommandEffect::ReadOnly);
            c
        }

        struct Ext {
            calls: Arc<AtomicUsize>,
        }
        #[async_trait::async_trait]
        impl Extension for Ext {
            fn metadata(&self) -> &ExtensionMetadata {
                static M: OnceLock<ExtensionMetadata> = OnceLock::new();
                M.get_or_init(|| ExtensionMetadata::new("nm-share-ro-hidden", "SRO", "1.0.0"))
            }
            fn metrics(&self) -> Vec<MetricDefinition> {
                Vec::new()
            }
            fn commands(&self) -> Vec<ExtensionCommand> {
                vec![ro_hidden_cmd()]
            }
            async fn execute_command(
                &self,
                _command: &str,
                _args: &serde_json::Value,
            ) -> neomind_core::extension::system::Result<serde_json::Value> {
                self.calls.fetch_add(1, Ordering::SeqCst);
                Ok(json!({"ok": true}))
            }
            fn as_any(&self) -> &dyn std::any::Any {
                self
            }
        }

        let ext: DynExtension = Arc::new(tokio::sync::RwLock::new(Box::new(Ext {
            calls: calls.clone(),
        })));
        state
            .extensions
            .registry
            .register(id.into(), ext)
            .await
            .unwrap();
        let mut rec = base_record(id);
        rec.ai_enabled = false;
        state.extensions.store.save(&rec).unwrap();

        // Standard AgentRuntime caller is still blocked by AI policy.
        let err = prepare_or_consume_extension_invoke_inner(
            &state,
            id,
            "get_record",
            &json!({}),
            None,
            ExtensionCallerKind::AgentRuntime,
            false,
        )
        .await
        .unwrap_err();
        assert_eq!(err.status, StatusCode::FORBIDDEN);
        assert_eq!(calls.load(Ordering::SeqCst), 0);

        // Verified share-proxy caller may execute explicitly ReadOnly command.
        let prepared = prepare_or_consume_extension_invoke_inner(
            &state,
            id,
            "get_record",
            &json!({}),
            None,
            ExtensionCallerKind::AgentRuntime,
            true,
        )
        .await
        .expect("share-proxy may run ReadOnly ai_exposed=false command");
        state
            .extensions
            .registry
            .execute_prepared(&prepared)
            .await
            .unwrap();
        assert_eq!(calls.load(Ordering::SeqCst), 1);

        // Uninstalled extension must still be refused for share-proxy.
        rec.uninstalled = true;
        state.extensions.store.save(&rec).unwrap();
        let err = prepare_or_consume_extension_invoke_inner(
            &state,
            id,
            "get_record",
            &json!({}),
            None,
            ExtensionCallerKind::AgentRuntime,
            true,
        )
        .await
        .unwrap_err();
        assert_eq!(err.status, StatusCode::FORBIDDEN);
        assert_eq!(calls.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn share_proxy_still_blocks_mutating_ai_hidden_command() {
        let state = ServerState::new_for_testing().await;
        let id = "nm-share-mut-hidden";
        let calls = Arc::new(AtomicUsize::new(0));

        fn mut_hidden_cmd() -> ExtensionCommand {
            let mut c = ping_cmd();
            c.name = "delete_records".into();
            c.ai_exposed = false;
            c.effect = Some(neomind_core::extension::CommandEffect::Mutating);
            c
        }

        fn undeclared_hidden_cmd() -> ExtensionCommand {
            let mut c = ping_cmd();
            c.name = "legacy_cmd".into();
            c.ai_exposed = false;
            c.effect = None;
            c
        }

        struct Ext {
            calls: Arc<AtomicUsize>,
        }
        #[async_trait::async_trait]
        impl Extension for Ext {
            fn metadata(&self) -> &ExtensionMetadata {
                static M: OnceLock<ExtensionMetadata> = OnceLock::new();
                M.get_or_init(|| ExtensionMetadata::new("nm-share-mut-hidden", "SMUT", "1.0.0"))
            }
            fn metrics(&self) -> Vec<MetricDefinition> {
                Vec::new()
            }
            fn commands(&self) -> Vec<ExtensionCommand> {
                vec![mut_hidden_cmd(), undeclared_hidden_cmd()]
            }
            async fn execute_command(
                &self,
                _command: &str,
                _args: &serde_json::Value,
            ) -> neomind_core::extension::system::Result<serde_json::Value> {
                self.calls.fetch_add(1, Ordering::SeqCst);
                Ok(json!({"ok": true}))
            }
            fn as_any(&self) -> &dyn std::any::Any {
                self
            }
        }

        let ext: DynExtension = Arc::new(tokio::sync::RwLock::new(Box::new(Ext {
            calls: calls.clone(),
        })));
        state
            .extensions
            .registry
            .register(id.into(), ext)
            .await
            .unwrap();
        state.extensions.store.save(&base_record(id)).unwrap();

        for cmd_name in ["delete_records", "legacy_cmd"] {
            let err = prepare_or_consume_extension_invoke_inner(
                &state,
                id,
                cmd_name,
                &json!({}),
                None,
                ExtensionCallerKind::AgentRuntime,
                true,
            )
            .await
            .unwrap_err();
            assert_eq!(err.status, StatusCode::FORBIDDEN, "cmd={cmd_name}");
        }
        assert_eq!(calls.load(Ordering::SeqCst), 0);
    }
}

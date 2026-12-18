//! System Memory API handlers
//!
//! Provides endpoints for managing the Markdown-based system memory.

use axum::{
    Json,
    extract::{Path, State},
    http::StatusCode,
    response::{IntoResponse, Response},
};
use serde::Deserialize;

use neomind_storage::{MarkdownMemoryStore, MemoryConfig};

use super::{
    ServerState,
    common::{HandlerResult, ok},
};
use crate::models::ErrorResponse;

// ============================================================================
// Request / Response Types
// ============================================================================

/// Request to update file content
#[derive(utoipa::ToSchema, Debug, Deserialize)]
pub struct UpdateMemoryRequest {
    pub content: String,
}

/// Request to update config
#[derive(utoipa::ToSchema, Debug, Deserialize)]
pub struct UpdateConfigRequest {
    pub config: MemoryConfig,
}

// ============================================================================
// Helper Functions
// ============================================================================

/// Get the memory store pinned to the server's canonical memory base path
/// (never trusting a user-modified `storage_path`).
fn get_memory_store(state: &ServerState) -> MarkdownMemoryStore {
    let mut config = neomind_storage::MemoryConfig::load();
    let base_path = state.agents.system_memory_store.base_path().to_path_buf();
    config.storage_path = base_path.to_string_lossy().to_string();
    config.clamp_bounds();
    MarkdownMemoryStore::with_config(base_path, config)
}

/// Create error response
fn error_response(status: StatusCode, message: impl Into<String>) -> Response {
    (
        status,
        Json(serde_json::json!({
            "error": message.into()
        })),
    )
        .into_response()
}

/// GET /api/memory/stats - Get all file statistics (unified response)
#[utoipa::path(
    get,
    path = "/api/memory/stats",
    tag = "memory",
    responses(
        (status = 200, description = "Memory size/entry counters"),
    )
)]
pub async fn get_stats(State(state): State<ServerState>) -> Response {
    let store = get_memory_store(&state);
    if let Err(e) = store.init() {
        return error_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("Failed to initialize store: {}", e),
        );
    }

    match store.stats().await {
        Ok(mem_stats) => {
            use std::collections::HashMap as Map;
            let mut files: Map<String, serde_json::Value> = Map::new();
            files.insert(
                "user".to_string(),
                serde_json::json!({
                    "chars": mem_stats.user.chars,
                    "modified_at": 0,
                }),
            );
            files.insert(
                "knowledge".to_string(),
                serde_json::json!({
                    "chars": mem_stats.knowledge.chars,
                    "modified_at": 0,
                }),
            );
            files.insert(
                "procedures".to_string(),
                serde_json::json!({
                    "chars": mem_stats.procedures.chars,
                    "modified_at": 0,
                }),
            );

            let custom_files: Vec<serde_json::Value> = mem_stats
                .custom_files
                .into_iter()
                .map(|cf| {
                    serde_json::json!({
                        "name": cf.name,
                        "chars": cf.chars,
                    })
                })
                .collect();

            Json(serde_json::json!({
                "files": files,
                "custom_files": custom_files,
            }))
            .into_response()
        }
        Err(e) => error_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("Failed to get stats: {}", e),
        ),
    }
}

/// GET /api/memory/config - Get memory configuration
#[utoipa::path(
    get,
    path = "/api/memory/config",
    tag = "memory",
    responses(
        (status = 200, description = "Memory subsystem configuration"),
    )
)]
pub async fn get_config(State(state): State<ServerState>) -> Response {
    let mut config = MemoryConfig::load();
    config.storage_path = state
        .agents
        .system_memory_store
        .base_path()
        .to_string_lossy()
        .to_string();
    config.clamp_bounds();
    Json(config).into_response()
}

/// PUT /api/memory/config - Update memory configuration
#[utoipa::path(
    put,
    path = "/api/memory/config",
    tag = "memory",
    request_body = UpdateConfigRequest,
    responses(
        (status = 200, description = "Memory configuration saved"),
    )
)]
pub async fn update_config(
    State(state): State<ServerState>,
    Json(mut req): Json<UpdateConfigRequest>,
) -> HandlerResult<serde_json::Value> {
    // Always pin storage_path to the server's canonical memory store path so
    // callers cannot redirect reads/writes to arbitrary filesystem directories.
    req.config.storage_path = state
        .agents
        .system_memory_store
        .base_path()
        .to_string_lossy()
        .to_string();
    // Clamp numeric bounds to prevent memory exhaustion, chrono overflow, or tight loops.
    req.config.clamp_bounds();
    req.config.normalize_legacy_ids();

    req.config
        .save()
        .map_err(|e| ErrorResponse::internal(format!("Failed to save config: {}", e)))?;

    ok(serde_json::json!({
        "config": req.config
    }))
}

/// POST /api/memory/compress - Trigger manual eviction
#[utoipa::path(
    post,
    path = "/api/memory/compress",
    tag = "memory",
    responses(
        (status = 200, description = "Memory compression triggered"),
    )
)]
pub async fn trigger_compress(
    State(state): State<ServerState>,
) -> HandlerResult<serde_json::Value> {
    use neomind_agent::memory::compressor::evict_to_limit;

    tracing::info!("Starting memory eviction request");

    let config = neomind_storage::MemoryConfig::load();
    // Clone the Arc handle, keeping identity with the canonical store the
    // background jobs write through (store clones share the locks since the
    // manual Clone, but the Arc leaves no room for future drift).
    let store = state.agents.system_memory_store.clone();

    let mut total_evicted = 0usize;
    for (target, limit) in [
        ("user", config.user_char_limit),
        ("knowledge", config.knowledge_char_limit),
        ("procedures", config.procedures_char_limit),
    ] {
        // Atomic read-evict-write under the shared write lock — a plain
        // read_file→write_file pair could revert a concurrent background
        // marker write landing between its two halves.
        let mut lines_removed = 0usize;
        let result = store
            .modify_file(target, |current| {
                let r = evict_to_limit(current, limit);
                lines_removed = r.lines_removed;
                r.content
            })
            .await;
        match result {
            Ok(true) => total_evicted += lines_removed,
            Ok(false) => {} // within limit, nothing evicted
            Err(e) => {
                tracing::warn!(target, error = %e, "Failed to evict memory file");
            }
        }
    }

    let message = if total_evicted == 0 {
        "No eviction needed — all files within char limits.".to_string()
    } else {
        format!(
            "Eviction completed: {} lines removed from files exceeding limits",
            total_evicted
        )
    };

    ok(serde_json::json!({
        "lines_evicted": total_evicted,
        "message": message
    }))
}

/// GET /api/memory/export - Export all persistent and custom memory files as Markdown
#[utoipa::path(
    get,
    path = "/api/memory/export",
    tag = "memory",
    responses(
        (status = 200, description = "Full memory export (Markdown)"),
    )
)]
pub async fn export_all(State(state): State<ServerState>) -> Response {
    let store = get_memory_store(&state);
    if let Err(e) = store.init() {
        return error_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("Failed to initialize store: {}", e),
        );
    }

    match store.export_all() {
        Ok(markdown) => (
            StatusCode::OK,
            [("Content-Type", "text/markdown; charset=utf-8")],
            markdown,
        )
            .into_response(),
        Err(e) => error_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("Failed to export: {}", e),
        ),
    }
}

/// GET /api/memory/file/:target - Get memory file content (user, knowledge, or procedures)
#[utoipa::path(
    get,
    path = "/api/memory/file/{target}",
    tag = "memory",
    params(
        ("target" = String, Path, description = "Memory file target"),
    ),
    responses(
        (status = 200, description = "One memory file (2-file layout)"),
        (status = 404, description = "Not found"),
    )
)]
pub async fn get_memory_file(
    State(state): State<ServerState>,
    Path(target): Path<String>,
) -> HandlerResult<serde_json::Value> {
    if !matches!(target.as_str(), "user" | "knowledge" | "procedures") {
        return Err(
            ErrorResponse::bad_request(format!("Invalid target: {}", target))
                .with_hint("Target must be 'user', 'knowledge', or 'procedures'."),
        );
    }

    let store = get_memory_store(&state);
    store
        .init()
        .map_err(|e| ErrorResponse::internal(format!("Failed to initialize store: {}", e)))?;

    let content = store
        .read_file(&target)
        .await
        .map_err(|e| ErrorResponse::internal(format!("Failed to read {}: {}", target, e)))?;

    ok(serde_json::json!({
        "target": target,
        "content": content,
        "chars": content.chars().count(),
    }))
}

/// PUT /api/memory/file/:target - Update memory file content (user, knowledge, or procedures)
#[utoipa::path(
    put,
    path = "/api/memory/file/{target}",
    tag = "memory",
    params(
        ("target" = String, Path, description = "Memory file target"),
    ),
    request_body = UpdateMemoryRequest,
    responses(
        (status = 200, description = "Memory file saved"),
        (status = 404, description = "Not found"),
    )
)]
pub async fn update_memory_file(
    State(state): State<ServerState>,
    Path(target): Path<String>,
    Json(req): Json<UpdateMemoryRequest>,
) -> HandlerResult<serde_json::Value> {
    if !matches!(target.as_str(), "user" | "knowledge" | "procedures") {
        return Err(
            ErrorResponse::bad_request(format!("Invalid target: {}", target))
                .with_hint("Target must be 'user', 'knowledge', or 'procedures'."),
        );
    }

    let store = get_memory_store(&state);
    store
        .init()
        .map_err(|e| ErrorResponse::internal(format!("Failed to initialize store: {}", e)))?;

    store
        .write_file(&target, &req.content)
        .await
        .map_err(|e| ErrorResponse::bad_request(format!("Failed to write {}: {}", target, e)))?;

    tracing::info!(target = %target, chars = req.content.chars().count(), "Memory file updated via API");
    ok(serde_json::json!({
        "message": format!("{} updated", target),
        "chars": req.content.chars().count(),
    }))
}

// ============================================================================
// Custom Files API
// ============================================================================

/// GET /api/memory/custom - List all custom files
#[utoipa::path(
    get,
    path = "/api/memory/custom",
    tag = "memory",
    responses(
        (status = 200, description = "Custom memory files"),
    )
)]
pub async fn list_custom_files(
    State(state): State<ServerState>,
) -> HandlerResult<serde_json::Value> {
    let store = get_memory_store(&state);
    store
        .init()
        .map_err(|e| ErrorResponse::internal(format!("Failed to initialize store: {}", e)))?;

    let files = store
        .list_custom_files()
        .map_err(|e| ErrorResponse::internal(format!("Failed to list custom files: {}", e)))?;

    let files_json: Vec<serde_json::Value> = files
        .into_iter()
        .map(|(name, chars)| {
            serde_json::json!({
                "name": name,
                "chars": chars,
            })
        })
        .collect();
    ok(serde_json::json!({
        "files": files_json,
    }))
}

/// GET /api/memory/custom/:name - Read a custom file
#[utoipa::path(
    get,
    path = "/api/memory/custom/{name}",
    tag = "memory",
    params(
        ("name" = String, Path, description = "Custom memory file name"),
    ),
    responses(
        (status = 200, description = "One custom memory file"),
        (status = 404, description = "Not found"),
    )
)]
pub async fn get_custom_file(
    State(state): State<ServerState>,
    Path(name): Path<String>,
) -> HandlerResult<serde_json::Value> {
    let store = get_memory_store(&state);

    let content = store
        .read_custom_file(&name)
        .map_err(|e| ErrorResponse::not_found(format!("Custom file '{}' ({})", name, e)))?;

    ok(serde_json::json!({
        "name": name,
        "content": content,
        "chars": content.chars().count(),
    }))
}

/// PUT /api/memory/custom/:name - Create or update a custom file
#[utoipa::path(
    put,
    path = "/api/memory/custom/{name}",
    tag = "memory",
    params(
        ("name" = String, Path, description = "Custom memory file name"),
    ),
    request_body = UpdateMemoryRequest,
    responses(
        (status = 200, description = "Custom memory file saved"),
        (status = 404, description = "Not found"),
    )
)]
pub async fn update_custom_file(
    State(state): State<ServerState>,
    Path(name): Path<String>,
    Json(req): Json<UpdateMemoryRequest>,
) -> HandlerResult<serde_json::Value> {
    let store = get_memory_store(&state);

    store
        .write_custom_file(&name, &req.content)
        .await
        .map_err(|e| {
            ErrorResponse::bad_request(format!("Failed to write custom file '{}': {}", name, e))
        })?;

    tracing::info!(name = %name, chars = req.content.chars().count(), "Custom memory file updated via API");
    ok(serde_json::json!({
        "message": format!("Custom file '{}' updated", name),
        "chars": req.content.chars().count(),
    }))
}

/// DELETE /api/memory/custom/:name - Delete a custom file
#[utoipa::path(
    delete,
    path = "/api/memory/custom/{name}",
    tag = "memory",
    params(
        ("name" = String, Path, description = "Custom memory file name"),
    ),
    responses(
        (status = 200, description = "Custom memory file deleted"),
        (status = 404, description = "Not found"),
    )
)]
pub async fn delete_custom_file(
    State(state): State<ServerState>,
    Path(name): Path<String>,
) -> HandlerResult<serde_json::Value> {
    let store = get_memory_store(&state);

    store.delete_custom_file(&name).map_err(|e| {
        ErrorResponse::internal(format!("Failed to delete custom file '{}': {}", name, e))
    })?;

    ok(serde_json::json!({
        "message": format!("Custom file '{}' deleted", name),
    }))
}

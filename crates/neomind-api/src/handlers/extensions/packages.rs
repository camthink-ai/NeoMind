//! `packages` handlers — split from the former extensions.rs monolith.

use axum::{
    Json,
    extract::{Path, State},
};
use serde::Deserialize;
use std::path::PathBuf;

use base64::engine::general_purpose::STANDARD;
use serde_json::json;

use crate::handlers::common::{HandlerResult, ok};
use crate::models::error::ErrorResponse;
use crate::server::ServerState;
use neomind_storage::ExtensionRecord;

use super::*;

/// POST /api/extensions/upload
/// Upload and install an extension package (.nep file).
/// Note: This endpoint requires the .nep file to be manually uploaded to the data directory first.
/// POST body: { "file_path": "/path/to/package.nep" }
pub async fn upload_extension_package_handler(
    State(state): State<ServerState>,
    Json(req): Json<UploadPackageRequest>,
) -> HandlerResult<serde_json::Value> {
    use neomind_core::extension::package::ExtensionPackage;

    let file_path = resolve_confined_package_path(&req.file_path)?;

    // Load the package
    let package = ExtensionPackage::load(&file_path)
        .await
        .map_err(|e| ErrorResponse::bad_request(format!("Invalid package: {}", e)))?;

    let ext_id = package.manifest.id.clone();
    let version = package.manifest.version.clone();
    let name = package.manifest.name.clone();

    tracing::info!(
        extension_id = %ext_id,
        version = %version,
        name = %name,
        checksum = %package.checksum,
        size = package.size,
        "Processing extension package upload"
    );

    // Validate platform binary BEFORE unloading an already-running v1 extension.
    if package.get_binary_path().is_none() {
        return Err(ErrorResponse::bad_request(format!(
            "Package '{}' has no compatible binary for this platform",
            ext_id
        )));
    }

    // Check if extension is already registered
    let runtime = &state.extensions.runtime;
    let prev_path = runtime.get_info(&ext_id).await.and_then(|i| i.path);
    let is_registered = runtime.contains(&ext_id).await;

    if is_registered {
        tracing::info!("Extension {} already registered, will replace", ext_id);
        runtime.unregister(&ext_id).await.map_err(|e| {
            ErrorResponse::internal(format!("Failed to unregister existing: {}", e))
        })?;
    }

    // Install the package
    let data_dir = neomind_core::paths::data_dir()
        .to_string_lossy()
        .to_string();
    let target_dir = PathBuf::from(data_dir).join("extensions");

    let install_result = match package.install(&target_dir).await {
        Ok(res) => res,
        Err(e) => {
            if let Some(old_path) = prev_path
                && old_path.exists()
                && runtime.load(&old_path).await.is_ok()
                && let Ok(Some(record)) = state.extensions.store.load(&ext_id)
                && let Some(cfg) = record.user_config()
            {
                let _ = runtime.send_config_update(&ext_id, &cfg).await;
            }
            state.refresh_extension_tools().await;
            return Err(ErrorResponse::internal(format!(
                "Installation failed: {}",
                e
            )));
        }
    };

    tracing::info!(
        extension_id = %install_result.extension_id,
        binary_path = %install_result.binary_path.display(),
        manifest_path = %install_result.manifest_path.display(),
        frontend_dir = ?install_result.frontend_dir,
        components_count = install_result.components.len(),
        "Package installed successfully"
    );

    // Load and register the extension binary (handles both isolated and in-process)
    let loaded_meta = match runtime
        .load_with_expected_id(&install_result.binary_path, Some(&ext_id))
        .await
    {
        Ok(meta) => meta,
        Err(e) => {
            let msg = format!("Failed to load extension binary: {}", e);
            let _ = state.extensions.store.update_error_status(&ext_id, &msg);
            state.refresh_extension_tools().await;
            return Err(ErrorResponse::internal(msg));
        }
    };
    if loaded_meta.id != ext_id {
        let _ = runtime.unload(&loaded_meta.id).await;
        let msg = format!(
            "Loaded extension binary id '{}' does not match manifest id '{}'",
            loaded_meta.id, ext_id
        );
        let _ = state.extensions.store.update_error_status(&ext_id, &msg);
        state.refresh_extension_tools().await;
        return Err(ErrorResponse::bad_request(msg));
    }

    // Save to storage preserving user config, enabled, ai_enabled, and disabled_commands.
    {
        let record = ExtensionRecord::new(
            ext_id.clone(),
            name.clone(),
            install_result.binary_path.to_string_lossy().to_string(),
            package.manifest.extension_type.clone(),
            version.clone(),
        )
        .with_description(package.manifest.description.clone())
        .with_author(package.manifest.author.clone())
        .with_checksum(Some(install_result.checksum.clone()))
        .with_auto_start(true)
        .with_frontend_path(
            install_result
                .frontend_dir
                .as_ref()
                .map(|p| p.to_string_lossy().to_string()),
        );

        upsert_installed_extension_record(&state, record).await;
    }

    // Rebuild tool registry so the new extension's tools are visible to the LLM
    state.refresh_extension_tools().await;

    // Build response
    ok(serde_json::json!({
        "message": "Extension package installed successfully",
        "extension_id": ext_id,
        "name": name,
        "version": version,
        "description": package.manifest.description,
        "author": package.manifest.author,
        "checksum": install_result.checksum,
        "binary_path": install_result.binary_path.to_string_lossy(),
        "manifest_path": install_result.manifest_path.to_string_lossy(),
        "frontend_dir": install_result.frontend_dir.as_ref()
            .map(|p| p.to_string_lossy().to_string()),
        "components_count": install_result.components.len(),
        "components": install_result.components.iter().map(|c| json!({
            "type": c.component_type,
            "name": c.name,
            "description": c.description,
            "category": c.category
        })).collect::<Vec<_>>(),
        "replaced": is_registered
    }))
}

/// POST /api/extensions/package/validate
/// Validate an extension package without installing.
pub async fn validate_extension_package_handler(
    Json(req): Json<ValidatePackageRequest>,
) -> HandlerResult<serde_json::Value> {
    use neomind_core::extension::package::ExtensionPackage;

    let file_path = resolve_confined_package_path(&req.file_path)?;

    let package = ExtensionPackage::load(&file_path)
        .await
        .map_err(|e| ErrorResponse::bad_request(format!("Invalid package: {}", e)))?;

    let platform = detect_platform();
    let has_binary = package.get_binary_path().is_some();
    let has_frontend = package.manifest.frontend.is_some();
    let components_count = package
        .manifest
        .frontend
        .as_ref()
        .map(|f| f.components.len())
        .unwrap_or(0);

    ok(serde_json::json!({
        "valid": true,
        "format": package.manifest.format,
        "format_version": package.manifest.format_version,
        "extension_id": package.manifest.id,
        "name": package.manifest.name,
        "version": package.manifest.version,
        "description": package.manifest.description,
        "author": package.manifest.author,
        "license": package.manifest.license,
        "current_platform": platform,
        "has_binary_for_platform": has_binary,
        "has_frontend": has_frontend,
        "components_count": components_count,
        "capabilities": package.manifest.capabilities,
        "permissions": package.manifest.permissions,
        "checksum": package.checksum,
        "size": package.size
    }))
}

/// Upload package request
#[derive(Debug, Deserialize)]
pub struct UploadPackageRequest {
    pub file_path: String,
}

/// Validate package request
#[derive(Debug, Deserialize)]
pub struct ValidatePackageRequest {
    pub file_path: String,
}

/// DELETE /api/extensions/:id/uninstall
/// Completely uninstall an extension (remove all files).
#[utoipa::path(
    delete,
    path = "/api/extensions/{id}/uninstall",
    tag = "extensions",
    params(
        ("id" = String, Path, description = "Extension id"),
    ),
    responses(
        (status = 200, description = "Extension uninstalled and files removed"),
        (status = 404, description = "Not found"),
    )
)]
pub async fn uninstall_extension_handler(
    State(state): State<ServerState>,
    Path(id): Path<String>,
) -> HandlerResult<serde_json::Value> {
    // Prevent path traversal via id (used in remove_dir_all below)
    validate_extension_id(&id)?;

    let runtime = &state.extensions.runtime;

    // Check if extension exists
    let exists = runtime.contains(&id).await;
    let ext_info = if exists { runtime.get(&id).await } else { None };

    // Unregister from memory
    if exists {
        runtime
            .unregister(&id)
            .await
            .map_err(|e| ErrorResponse::internal(format!("Failed to unregister: {}", e)))?;
    }

    // Mark as uninstalled in storage
    let store = state.extensions.store.clone();
    {
        if let Err(e) = store.mark_uninstalled(&id) {
            tracing::warn!("Failed to mark extension as uninstalled: {}", e);
        }
    }

    // Clean up extension directory
    let data_dir = neomind_core::paths::data_dir()
        .to_string_lossy()
        .to_string();
    let extensions_dir = PathBuf::from(data_dir).join("extensions");
    let ext_dir = extensions_dir.join(&id);

    let mut removed_files = Vec::new();
    if std::fs::symlink_metadata(&ext_dir).is_ok() {
        tracing::info!(
            "Removing extension directory (data/ preserved): {}",
            ext_dir.display()
        );
        neomind_core::extension::package::ExtensionPackage::uninstall(&extensions_dir, &id)
            .await
            .map_err(|e| {
                ErrorResponse::internal(format!("Failed to remove extension directory: {}", e))
            })?;
        removed_files.push(ext_dir.to_string_lossy().to_string());
    }

    // Clean up extension metrics
    cleanup_extension_metrics(&state, &id).await;

    // Rebuild tool registry to remove the uninstalled extension's tools
    state.refresh_extension_tools().await;

    ok(serde_json::json!({
        "message": "Extension uninstalled completely",
        "extension_id": id,
        "name": ext_info.map(|info| info.metadata.name),
        "removed_files": removed_files,
        "note": "All extension files, including frontend components, have been removed"
    }))
}

/// POST /api/extensions/upload/file
/// Upload an extension package file directly (.nep format).
///
/// This endpoint accepts a JSON body with base64-encoded file data.
///
/// Request body:
/// ```json
/// {
///   "data": "<base64-encoded .nep file>",
///   "filename": "extension.nep"
/// }
/// ```
///
/// Example with curl:
/// ```bash
/// # First encode the file to base64
/// BASE64_DATA=$(base64 -w 0 extension.nep)
/// curl -X POST http://localhost:9375/api/extensions/upload/file \
///   -H "Content-Type: application/json" \
///   -d "{\"data\": \"$BASE64_DATA\"}"
/// ```
#[derive(utoipa::ToSchema, Debug, serde::Deserialize)]
pub struct UploadExtensionFileRequest {
    /// Base64-encoded .nep file data
    pub data: String,
    /// Optional filename
    pub filename: Option<String>,
}

#[axum::debug_handler]
#[utoipa::path(
    post,
    path = "/api/extensions/upload/file",
    tag = "extensions",
    request_body = UploadExtensionFileRequest,
    responses(
        (status = 200, description = "Package file accepted for staging (100MB limit)"),
    )
)]
pub async fn upload_extension_file_handler(
    State(state): State<ServerState>,
    req: axum::extract::Request,
) -> HandlerResult<serde_json::Value> {
    use axum::extract::FromRequest;
    use tokio::io::AsyncWriteExt;

    struct TempFileGuard(PathBuf);
    impl Drop for TempFileGuard {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.0);
        }
    }

    let tmp_dir = neomind_core::paths::data_dir().join("tmp");
    tokio::fs::create_dir_all(&tmp_dir)
        .await
        .map_err(|e| ErrorResponse::internal(format!("Failed to create temp dir: {e}")))?;
    let temp_path = tmp_dir.join(format!("ext-upload-{}.nep", uuid::Uuid::new_v4()));
    let temp_guard = std::sync::Arc::new(TempFileGuard(temp_path.clone()));

    let content_type = req
        .headers()
        .get(axum::http::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_ascii_lowercase();

    let mut total_bytes: u64 = 0;
    let mut magic = [0u8; 4];
    let mut magic_len: usize = 0;
    let max_size = crate::server::types::MAX_EXTENSION_UPLOAD_SIZE as u64;

    if content_type.starts_with("multipart/form-data") {
        let mut multipart = axum::extract::Multipart::from_request(req, &state)
            .await
            .map_err(|e| ErrorResponse::bad_request(format!("Invalid multipart body: {e}")))?;

        let mut file = tokio::fs::File::create(&temp_path)
            .await
            .map_err(|e| ErrorResponse::internal(format!("Failed to create temp file: {e}")))?;
        let mut found_field = false;

        while let Some(mut field) = multipart
            .next_field()
            .await
            .map_err(|e| ErrorResponse::bad_request(format!("Multipart read error: {e}")))?
        {
            let name = field.name().unwrap_or("");
            if !found_field && (name == "file" || name == "package" || field.file_name().is_some())
            {
                found_field = true;
                while let Some(chunk) = field
                    .chunk()
                    .await
                    .map_err(|e| ErrorResponse::bad_request(format!("Chunk read error: {e}")))?
                {
                    total_bytes = total_bytes.saturating_add(chunk.len() as u64);
                    if total_bytes > max_size {
                        return Err(ErrorResponse::bad_request(format!(
                            "Package exceeds upload limit ({} bytes)",
                            max_size
                        )));
                    }
                    if magic_len < 4 {
                        let copy = (4 - magic_len).min(chunk.len());
                        magic[magic_len..magic_len + copy].copy_from_slice(&chunk[..copy]);
                        magic_len += copy;
                    }
                    file.write_all(&chunk)
                        .await
                        .map_err(|e| ErrorResponse::internal(format!("Temp write error: {e}")))?;
                }
                break;
            }
        }
        file.flush()
            .await
            .map_err(|e| ErrorResponse::internal(format!("Temp flush error: {e}")))?;
        if !found_field {
            return Err(ErrorResponse::bad_request(
                "Multipart upload missing 'file' field",
            ));
        }
    } else {
        // Cap JSON base64 uploads at 32 MiB to prevent ~1.4 GiB peak RAM OOM on
        // edge devices; large packages must use streaming `multipart/form-data`.
        const MAX_JSON_UPLOAD_BYTES: usize = 32 * 1024 * 1024;
        let raw_bytes = axum::body::to_bytes(req.into_body(), MAX_JSON_UPLOAD_BYTES)
            .await
            .map_err(|e| {
                ErrorResponse::new(
                    "PAYLOAD_TOO_LARGE",
                    format!("JSON base64 upload exceeds 32 MiB limit ({e}); use multipart/form-data for large .nep packages"),
                    axum::http::StatusCode::PAYLOAD_TOO_LARGE,
                )
            })?;
        let payload: UploadExtensionFileRequest = serde_json::from_slice(&raw_bytes)
            .map_err(|e| ErrorResponse::bad_request(format!("Invalid upload JSON: {e}")))?;
        drop(raw_bytes);
        let decoded = STANDARD
            .decode(&payload.data)
            .map_err(|e| ErrorResponse::bad_request(format!("Invalid base64 data: {}", e)))?;
        drop(payload);

        total_bytes = decoded.len() as u64;
        if decoded.len() >= 4 {
            magic.copy_from_slice(&decoded[..4]);
            magic_len = 4;
        }
        let mut file = tokio::fs::File::create(&temp_path)
            .await
            .map_err(|e| ErrorResponse::internal(format!("Failed to create temp file: {e}")))?;
        file.write_all(&decoded)
            .await
            .map_err(|e| ErrorResponse::internal(format!("Temp write error: {e}")))?;
        file.flush()
            .await
            .map_err(|e| ErrorResponse::internal(format!("Temp flush error: {e}")))?;
        drop(decoded);
    }

    if total_bytes < 4 || magic_len < 4 {
        return Err(ErrorResponse::bad_request(
            "File too small to be a valid package",
        ));
    }

    let is_zip = magic == [0x50, 0x4B, 0x03, 0x04]
        || magic == [0x50, 0x4B, 0x05, 0x06]
        || magic == [0x50, 0x4B, 0x07, 0x08];
    if !is_zip {
        return Err(ErrorResponse::bad_request(
            "File is not a valid ZIP archive",
        ));
    }

    // Prepare target directory
    let target_dir = neomind_core::paths::data_dir().join("extensions");

    // Step 1: Parse manifest from temp file (streaming, no full buffer in RAM).
    let package = neomind_core::extension::package::ExtensionPackage::load(&temp_path)
        .await
        .map_err(|e| ErrorResponse::bad_request(format!("Package validation failed: {}", e)))?;
    let ext_id = package.manifest.id.clone();
    let version = package.manifest.version.clone();
    let precomputed_checksum = package.checksum.clone();

    if package.get_binary_path().is_none() {
        return Err(ErrorResponse::bad_request(format!(
            "Package '{}' has no compatible binary for this platform",
            ext_id
        )));
    }

    // Step 2: Unload existing instance before swapping on macOS/Windows.
    let runtime = state.extensions.runtime.clone();
    let prev_path = runtime.get_info(&ext_id).await.and_then(|i| i.path);
    let is_registered = runtime.contains(&ext_id).await;
    if is_registered {
        tracing::info!(
            "Extension {} already registered, unloading before update",
            ext_id
        );
        runtime.unload(&ext_id).await.map_err(|e| {
            ErrorResponse::internal(format!("Failed to unload existing extension: {}", e))
        })?;
        tokio::time::sleep(tokio::time::Duration::from_millis(200)).await;
    }

    // Step 3: Stream-install atomically from temp file (reusing computed checksum).
    // Move `temp_guard` into `spawn_blocking` so the temp file cannot be deleted
    // mid-install if the HTTP client disconnects.
    let temp_for_install = temp_path.clone();
    let target_dir_clone = target_dir.clone();
    let guard_for_install = temp_guard.clone();
    let install_result = match tokio::task::spawn_blocking(move || {
        let _keep_alive = guard_for_install;
        neomind_core::extension::package::ExtensionPackage::install_from_file_with_checksum(
            &temp_for_install,
            &target_dir_clone,
            Some(precomputed_checksum),
        )
    })
    .await
    {
        Ok(Ok(res)) => res,
        Ok(Err(e)) => {
            tracing::error!("install_from_file failed for {}: {}", ext_id, e);
            if let Some(old_path) = prev_path
                && old_path.exists()
                && runtime.load(&old_path).await.is_ok()
                && let Ok(Some(record)) = state.extensions.store.load(&ext_id)
                && let Some(cfg) = record.user_config()
            {
                let _ = runtime.send_config_update(&ext_id, &cfg).await;
            }
            state.refresh_extension_tools().await;
            return Err(ErrorResponse::internal(format!(
                "Installation failed: {}",
                e
            )));
        }
        Err(e) => {
            tracing::error!("install_from_file task join error for {}: {}", ext_id, e);
            if let Some(old_path) = prev_path
                && old_path.exists()
                && runtime.load(&old_path).await.is_ok()
                && let Ok(Some(record)) = state.extensions.store.load(&ext_id)
                && let Some(cfg) = record.user_config()
            {
                let _ = runtime.send_config_update(&ext_id, &cfg).await;
            }
            state.refresh_extension_tools().await;
            return Err(ErrorResponse::internal(format!("Task join error: {}", e)));
        }
    };

    // Step 4: Load and register the extension binary with process isolation.
    let metadata = match runtime
        .load_with_expected_id(&install_result.binary_path, Some(&ext_id))
        .await
    {
        Ok(meta) => meta,
        Err(e) => {
            let msg = format!("Failed to load extension binary: {}", e);
            let _ = state.extensions.store.update_error_status(&ext_id, &msg);
            state.refresh_extension_tools().await;
            return Err(ErrorResponse::internal(msg));
        }
    };
    if metadata.id != ext_id {
        let _ = runtime.unload(&metadata.id).await;
        let msg = format!(
            "Loaded extension binary id '{}' does not match manifest id '{}'",
            metadata.id, ext_id
        );
        let _ = state.extensions.store.update_error_status(&ext_id, &msg);
        state.refresh_extension_tools().await;
        return Err(ErrorResponse::bad_request(msg));
    }

    let record = ExtensionRecord::new(
        ext_id.clone(),
        metadata.name.clone(),
        install_result.binary_path.to_string_lossy().to_string(),
        "native".to_string(),
        version.clone(),
    )
    .with_description(metadata.description.clone())
    .with_author(metadata.author.clone())
    .with_checksum(Some(install_result.checksum.clone()))
    .with_auto_start(true)
    .with_frontend_path(
        install_result
            .frontend_dir
            .as_ref()
            .map(|p| p.to_string_lossy().to_string()),
    );
    upsert_installed_extension_record(&state, record).await;

    // Rebuild tool registry so the new extension's tools are visible to the LLM
    state.refresh_extension_tools().await;

    ok(serde_json::json!({
        "message": "Extension package installed successfully",
        "extension_id": ext_id,
        "name": metadata.name,
        "version": version,
        "description": metadata.description,
        "author": metadata.author,
        "checksum": install_result.checksum,
        "binary_path": install_result.binary_path.to_string_lossy(),
        "manifest_path": install_result.manifest_path.to_string_lossy(),
        "frontend_dir": install_result.frontend_dir.as_ref()
            .map(|p| p.to_string_lossy().to_string()),
        "components_count": install_result.components.len(),
        "components": install_result.components.iter().map(|c| json!({
            "type": c.component_type,
            "name": c.name,
            "description": c.description,
            "category": c.category
        })).collect::<Vec<_>>(),
        "replaced": is_registered
    }))
}

/// Shared helper to upsert an installed/upgraded `ExtensionRecord` while
/// preserving user `config`, `enabled`, `ai_enabled`, and `disabled_commands`
/// (only from live non-tombstone records) and hot-applying the preserved config
/// to the running process. Returns an optional warning if hot-applying config failed.
pub(crate) async fn upsert_installed_extension_record(
    state: &ServerState,
    mut record: ExtensionRecord,
) -> Option<String> {
    let store = state.extensions.store.clone();
    let old_opt = store
        .load(&record.id)
        .ok()
        .flatten()
        .filter(|old| !old.uninstalled);
    let preserved_config = old_opt.as_ref().and_then(|old| old.user_config());
    if let Some(old) = old_opt {
        record.enabled = old.enabled;
        record.ai_enabled = old.ai_enabled;
        record.disabled_commands = old.disabled_commands;
    }
    record.health_status = "ok".to_string();
    record.last_error = None;
    record.last_error_at = None;
    record.touch();
    if record.config.is_none()
        && let Some(cfg) = preserved_config.clone()
    {
        record = record.with_config(cfg);
    }
    if let Err(e) = store.save(&record) {
        tracing::warn!(
            extension_id = %record.id,
            error = %e,
            "Failed to save extension record"
        );
    }
    if !record.enabled {
        // Respect preserved disabled state — unload if a handler started it for inspection.
        if state.extensions.runtime.contains(&record.id).await {
            let _ = state.extensions.runtime.unload(&record.id).await;
        }
        return None;
    }
    if let Some(cfg) = preserved_config
        && let Err(e) = state
            .extensions
            .runtime
            .send_config_update(&record.id, &cfg)
            .await
    {
        let msg = format!("Failed to apply preserved config after install/upgrade: {e}");
        tracing::warn!(extension_id = %record.id, error = %e, "{}", msg);
        return Some(msg);
    }
    None
}

/// POST /api/extensions/sync
///
/// Manually trigger extension synchronization from /extensions/ directory.
/// Register an on-disk-installed extension with the runtime: unregister the
/// old instance if any, load the binary, and upsert the ExtensionRecord
/// carrying the previous user config forward (same contract as the
/// marketplace install path). Shared by the sync handler and the startup
/// cache scan so they can't drift apart again.
pub(crate) async fn register_installed_package(
    state: &ServerState,
    pkg: &crate::server::install_service::InstalledPackage,
) -> Result<(), String> {
    let runtime = state.extensions.runtime.clone();

    // Replace a registered instance (mirrors the marketplace flow). An
    // unregister failure is fatal there; here we propagate the error too —
    // a half-replaced extension is worse than a reported failure.
    if runtime.contains(&pkg.extension_id).await {
        runtime
            .unregister(&pkg.extension_id)
            .await
            .map_err(|e| format!("failed to unregister old instance: {e}"))?;
    }

    let metadata = runtime
        .load_with_expected_id(&pkg.binary_path, Some(&pkg.extension_id))
        .await
        .map_err(|e| format!("failed to load extension: {e}"))?;
    if metadata.id != pkg.extension_id {
        let _ = runtime.unload(&metadata.id).await;
        return Err(format!(
            "loaded extension binary id '{}' does not match manifest id '{}'",
            metadata.id, pkg.extension_id
        ));
    }

    let extension_type = "native".to_string();

    let record = ExtensionRecord::new(
        pkg.extension_id.clone(),
        metadata.name.clone(),
        pkg.binary_path.to_string_lossy().to_string(),
        extension_type,
        pkg.version.clone(),
    )
    .with_description(metadata.description.clone())
    .with_author(metadata.author.clone())
    .with_checksum(Some(pkg.checksum.clone()))
    .with_auto_start(true)
    .with_frontend_path(
        pkg.frontend_dir
            .as_ref()
            .map(|p| p.to_string_lossy().to_string()),
    );
    upsert_installed_extension_record(state, record).await;

    state.refresh_extension_tools().await;

    Ok(())
}

#[utoipa::path(
    post,
    path = "/api/extensions/sync",
    tag = "extensions",
    responses(
        (status = 200, description = "Extensions directory re-scanned"),
    )
)]
pub async fn sync_extensions_handler(
    State(state): State<ServerState>,
) -> HandlerResult<serde_json::Value> {
    use crate::server::ExtensionInstallService;

    let data_dir = neomind_core::paths::data_dir()
        .to_string_lossy()
        .to_string();
    let extensions_dir = std::path::PathBuf::from(&data_dir).join("extensions");
    // The cache IS the extensions dir: the marketplace download path already
    // drops .nep files there. (This used to scan a CWD-relative "extensions/"
    // that had nothing to do with the data dir.)
    let install_service = ExtensionInstallService::new(&extensions_dir, &extensions_dir);

    let report = install_service
        .sync_nep_cache()
        .await
        .map_err(|e| ErrorResponse::internal(format!("Sync failed: {}", e)))?;

    // Disk install is only half the job — register what changed. This sync
    // used to report "installed: N" while doing neither half.
    let mut registered = 0usize;
    let mut errors: Vec<serde_json::Value> = Vec::new();
    for pkg in &report.installed_packages {
        match register_installed_package(&state, pkg).await {
            Ok(()) => registered += 1,
            Err(e) => errors.push(serde_json::json!({
                "extension_id": pkg.extension_id,
                "error": e,
            })),
        }
    }

    ok(serde_json::json!({
        "message": "Extensions synchronized",
        "scanned": report.scanned,
        "installed": report.installed,
        "upgraded": report.upgraded,
        "skipped": report.skipped,
        "failed": report.failed,
        "registered": registered,
        "errors": errors,
    }))
}

/// GET /api/extensions/sync-status
#[utoipa::path(
    get,
    path = "/api/extensions/sync-status",
    tag = "extensions",
    responses(
        (status = 200, description = "Last sync result"),
    )
)]
pub async fn get_sync_status_handler(
    State(_state): State<ServerState>,
) -> HandlerResult<serde_json::Value> {
    use neomind_core::extension::package::ExtensionPackage;

    let nep_cache_dir = std::path::PathBuf::from("extensions");
    let data_dir = neomind_core::paths::data_dir()
        .to_string_lossy()
        .to_string();
    let install_dir = std::path::PathBuf::from(data_dir).join("extensions");

    let mut nep_packages = Vec::new();

    if nep_cache_dir.exists()
        && let Ok(mut entries) = std::fs::read_dir(&nep_cache_dir)
    {
        while let Some(Ok(entry)) = entries.next() {
            let path = entry.path();
            if path.extension().and_then(|s| s.to_str()) != Some("nep") {
                continue;
            }

            let package_info = match ExtensionPackage::load(&path).await {
                Ok(package) => {
                    let ext_id = package.manifest.id.clone();
                    serde_json::json!({
                        "filename": path.file_name().and_then(|n| n.to_str()).unwrap_or("unknown"),
                        "extension_id": ext_id,
                        "version": package.manifest.version,
                        "name": package.manifest.name,
                        "installed": install_dir.join(&ext_id).exists(),
                        "size": path.metadata().map(|m| m.len()).unwrap_or(0),
                    })
                }
                Err(_) => {
                    serde_json::json!({
                        "filename": path.file_name().and_then(|n| n.to_str()).unwrap_or("unknown"),
                        "error": "Failed to load package",
                    })
                }
            };
            nep_packages.push(package_info);
        }
    }

    ok(serde_json::json!({
        "nep_packages": nep_packages,
        "nep_cache_dir": nep_cache_dir.to_string_lossy().to_string(),
        "install_dir": install_dir.to_string_lossy().to_string(),
    }))
}

//! Frontend Component API handlers.
//!
//! Provides endpoints for:
//! - Browsing the community component marketplace (GitHub-hosted index)
//! - Installing components from the marketplace
//! - Manual component installation (multipart upload)
//! - Listing, serving, and deleting installed components

use axum::Json;
use axum::extract::{Multipart, Path, State};
use axum::response::Response;
use serde::Deserialize;
use serde_json::json;
use std::io::Read;

use crate::handlers::common::{HandlerResult, ok};
use crate::models::error::ErrorResponse;
use crate::server::ServerState;

use neomind_storage::frontend_components::{ComponentManifest, MarketIndex};

// ---------------------------------------------------------------------------
// Constants
// ---------------------------------------------------------------------------

/// Base URL for marketplace content.
/// Override via `NEOMIND_MARKET_URL` env var to use a mirror (e.g. GitHub proxy).
/// Examples:
///   - Default: https://raw.githubusercontent.com/camthink-ai/NeoMind-Dashboard-Components
///   - Mirror:  https://ghfast.top/https://raw.githubusercontent.com/camthink-ai/NeoMind-Dashboard-Components
fn market_base_url() -> String {
    std::env::var("NEOMIND_MARKET_URL").unwrap_or_else(|_| {
        "https://raw.githubusercontent.com/camthink-ai/NeoMind-Dashboard-Components".to_string()
    })
}
const MARKET_BRANCH: &str = "main";

/// Component IDs reserved for built-in components — cannot be overwritten
/// by installs. Derived directly from `BUILTIN_WIDGET_TYPES` (the single
/// source of truth shared with `builtin_component_list()` and the frontend
/// registry) so a new built-in can never be forgotten here.
fn reserved_component_ids() -> Vec<&'static str> {
    neomind_core::dashboard::builtin_type_ids()
}

// ---------------------------------------------------------------------------
// Helper functions
// ---------------------------------------------------------------------------

/// Validate a component ID:
/// - Must be 1-128 ASCII alphanumeric, '-' or '_' characters
/// - Must not be a reserved built-in ID
fn validate_component_id(id: &str) -> Result<(), ErrorResponse> {
    if id.is_empty() || id.len() > 128 {
        return Err(ErrorResponse::bad_request(
            "Component ID must be 1-128 characters",
        ));
    }
    if !id
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    {
        return Err(ErrorResponse::bad_request(
            "Component ID contains invalid characters (only ASCII letters, digits, '-' and '_' allowed)",
        ));
    }
    if reserved_component_ids().contains(&id) {
        return Err(ErrorResponse::bad_request(format!(
            "Component ID '{}' is reserved for built-in components",
            id
        )));
    }
    Ok(())
}

/// Publish a lifecycle event for a frontend component.
async fn publish_lifecycle_event(state: &ServerState, component_id: &str, lifecycle_state: &str) {
    if let Some(bus) = &state.core.event_bus {
        let _ = bus
            .publish(neomind_core::event::NeoMindEvent::Custom {
                event_type: "FrontendComponentLifecycle".to_string(),
                data: serde_json::json!({
                    "component_id": component_id,
                    "state": lifecycle_state,
                }),
            })
            .await;
    }
}

/// Build a reqwest client pinned to validated public IPs with redirects disabled
/// to prevent SSRF and DNS-rebinding attacks when downloading marketplace entries.
async fn build_pinned_public_http_client(url: &str) -> Result<reqwest::Client, ErrorResponse> {
    let addrs = neomind_core::net::resolve_and_validate_public_url(url)
        .await
        .map_err(|e| {
            ErrorResponse::bad_request(format!("Invalid or disallowed marketplace URL: {}", e))
        })?;
    let parsed = reqwest::Url::parse(url)
        .map_err(|e| ErrorResponse::bad_request(format!("Invalid marketplace URL: {}", e)))?;
    let host = parsed
        .host_str()
        .ok_or_else(|| ErrorResponse::bad_request("Marketplace URL has no host"))?;
    let host_unbracketed = host.trim_start_matches('[').trim_end_matches(']');

    let mut builder = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(15))
        .redirect(reqwest::redirect::Policy::none());
    if host_unbracketed.parse::<std::net::IpAddr>().is_err() {
        builder = builder.resolve_to_addrs(host_unbracketed, &addrs);
    }
    builder
        .build()
        .map_err(|e| ErrorResponse::internal(format!("Failed to build HTTP client: {}", e)))
}

/// Verify optional SHA-256 hex digest of a downloaded component bundle.
fn verify_optional_bundle_sha256(
    component_id: &str,
    expected_sha256: Option<&str>,
    bundle_bytes: &[u8],
) -> Result<(), ErrorResponse> {
    let Some(expected) = expected_sha256.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(());
    };
    use sha2::{Digest, Sha256};
    let actual: String = Sha256::digest(bundle_bytes)
        .iter()
        .map(|b| format!("{:02x}", b))
        .collect();
    if !crate::auth::constant_time_eq_str(&actual, &expected.to_ascii_lowercase()) {
        return Err(ErrorResponse::bad_request(format!(
            "Bundle SHA-256 digest mismatch for component '{}'",
            component_id
        )));
    }
    Ok(())
}

/// Build a reqwest client with sensible defaults.
fn http_client() -> Result<reqwest::Client, ErrorResponse> {
    reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(15))
        .build()
        .map_err(|e| ErrorResponse::internal(format!("Failed to build HTTP client: {}", e)))
}

/// Upper bound on a marketplace download. The manual-upload path is gated by
/// `MAX_REQUEST_BODY_SIZE` (10 MB), so we mirror that here — without a cap,
/// `resp.bytes().await` buffers the entire response into memory and a
/// compromised marketplace URL (or `NEOMIND_MARKET_URL` env override) could
/// OOM the server or fill `data/frontend-components/` within the 15s timeout.
const MARKETPLACE_DOWNLOAD_CAP_BYTES: usize = 10 * 1024 * 1024;

/// Read a response body into a `Vec<u8>` with a hard byte cap.
///
/// Pre-checks `Content-Length` (when the server advertises one) for a fast
/// rejection, then streams the body chunk-by-chunk so a server that omits
/// `Content-Length` (or under-reports it) is still caught mid-stream rather
/// than after buffering gigabytes. Returns the bytes accumulated so far are
/// discarded on cap-overflow so we don't hold a giant allocation while
/// constructing the error response.
async fn collect_capped(resp: reqwest::Response, label: &str) -> Result<Vec<u8>, ErrorResponse> {
    // Fast path: trust server-advertised length when present.
    if let Some(len) = resp.content_length()
        && len as usize > MARKETPLACE_DOWNLOAD_CAP_BYTES
    {
        return Err(ErrorResponse::bad_request(format!(
            "{} is too large ({} bytes); marketplace download cap is {} bytes",
            label, len, MARKETPLACE_DOWNLOAD_CAP_BYTES
        )));
    }

    use futures::StreamExt;
    let mut stream = resp.bytes_stream();
    let mut buf: Vec<u8> = Vec::new();
    while let Some(chunk_result) = stream.next().await {
        let chunk = chunk_result
            .map_err(|e| ErrorResponse::internal(format!("Failed to read {}: {}", label, e)))?;
        // Check before extending so we never exceed the cap in memory.
        if buf.len().saturating_add(chunk.len()) > MARKETPLACE_DOWNLOAD_CAP_BYTES {
            return Err(ErrorResponse::bad_request(format!(
                "{} exceeded the {} byte download cap during streaming",
                label, MARKETPLACE_DOWNLOAD_CAP_BYTES
            )));
        }
        buf.extend_from_slice(&chunk);
    }
    Ok(buf)
}

/// Fetch the marketplace index from GitHub.
async fn fetch_market_index(client: &reqwest::Client) -> Result<MarketIndex, ErrorResponse> {
    let cache_buster = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);

    let index_url = format!(
        "{}/{}/index.json?t={}",
        market_base_url(),
        MARKET_BRANCH,
        cache_buster
    );

    let response = client
        .get(&index_url)
        .header("User-Agent", "NeoMind-Component-Marketplace")
        .header("Cache-Control", "no-cache")
        .send()
        .await
        .map_err(|e| {
            tracing::error!("Failed to fetch marketplace index: {}", e);
            ErrorResponse::internal(format!("Network error: {}", e))
        })?;

    if !response.status().is_success() {
        let status = response.status();
        tracing::error!("Marketplace index returned status {}", status);
        return Err(ErrorResponse::internal(format!(
            "Marketplace returned HTTP {}",
            status
        )));
    }

    response.json::<MarketIndex>().await.map_err(|e| {
        tracing::error!("Failed to parse marketplace index: {}", e);
        ErrorResponse::internal(format!("Invalid marketplace index: {}", e))
    })
}

// ---------------------------------------------------------------------------
// Request / Response types
// ---------------------------------------------------------------------------

#[derive(utoipa::ToSchema, Debug, Deserialize)]
pub struct MarketInstallRequest {
    pub component_id: String,
}

// ---------------------------------------------------------------------------
// Handlers
// ---------------------------------------------------------------------------

/// GET `/api/frontend-components/market/list`
///
/// Fetch the community component index from GitHub.
/// Public endpoint — no authentication required.
#[utoipa::path(
    get,
    path = "/api/frontend-components/market/list",
    tag = "frontend-components",
    responses(
        (status = 200, description = "Marketplace component catalog"),
    )
)]
pub async fn market_list_handler(
    State(_state): State<ServerState>,
) -> HandlerResult<serde_json::Value> {
    let client = match http_client() {
        Ok(c) => c,
        Err(e) => {
            tracing::error!("Failed to create HTTP client: {:?}", e);
            return Err(ErrorResponse::new(
                "BAD_GATEWAY",
                "Unable to create HTTP client for component marketplace",
                axum::http::StatusCode::BAD_GATEWAY,
            ));
        }
    };

    match fetch_market_index(&client).await {
        Ok(index) => ok(json!({
            "components": index.components,
            "total": index.components.len(),
            "market_version": index.version,
        })),
        Err(e) => {
            tracing::warn!("Marketplace network error: {e}");
            Err(ErrorResponse::new(
                "BAD_GATEWAY",
                "Unable to connect to component marketplace. Please check your internet connection.",
                axum::http::StatusCode::BAD_GATEWAY,
            ))
        }
    }
}

/// GET `/api/frontend-components/updates`
///
/// Compare installed community components against the latest marketplace index
/// and return those with a newer version available.
///
/// Protected endpoint — requires authentication.
/// Unlike `/market/list` (which returns HTTP 502 on marketplace failures),
/// `/updates` intentionally returns HTTP 200 `{ updates: [], count: 0, error: "network_error" }`
/// so background update-badge checks degrade silently in the UI.
#[utoipa::path(
    get,
    path = "/api/frontend-components/updates",
    tag = "frontend-components",
    responses(
        (status = 200, description = "Available component updates"),
    )
)]
pub async fn check_updates_handler(
    State(state): State<ServerState>,
) -> HandlerResult<serde_json::Value> {
    let store = state.frontend_component_store.clone();
    let installed = match tokio::task::spawn_blocking(move || store.list_all())
        .await
        .map_err(|e| ErrorResponse::internal(format!("List task failed: {}", e)))?
    {
        Ok(v) => v,
        Err(e) => {
            tracing::error!("Failed to list installed components: {}", e);
            return ok(json!({
                "updates": [],
                "count": 0,
                "error": "internal_error",
                "message": "Failed to read installed components"
            }));
        }
    };

    // Fast path: nothing installed → no updates possible.
    if installed.is_empty() {
        return ok(json!({ "updates": [], "count": 0 }));
    }

    let client = match http_client() {
        Ok(c) => c,
        Err(e) => {
            tracing::error!("Failed to create HTTP client: {:?}", e);
            return ok(json!({
                "updates": [],
                "count": 0,
                "error": "network_error"
            }));
        }
    };

    let index = match fetch_market_index(&client).await {
        Ok(idx) => idx,
        Err(e) => {
            tracing::warn!("Failed to fetch marketplace index for update check: {}", e);
            return ok(json!({
                "updates": [],
                "count": 0,
                "error": "network_error"
            }));
        }
    };

    let mut updates: Vec<serde_json::Value> = Vec::new();
    for manifest in &installed {
        if let Some(entry) = index.components.iter().find(|c| c.id == manifest.id)
            && manifest.version != entry.version
        {
            updates.push(json!({
                "id": manifest.id,
                "name": manifest.name,
                "current_version": manifest.version,
                "latest_version": entry.version,
            }));
        }
    }

    let count = updates.len();
    ok(json!({ "updates": updates, "count": count }))
}

/// POST `/api/frontend-components/market/install`
///
/// Download and install a component from the community marketplace.
/// Protected endpoint — requires authentication.
#[utoipa::path(
    post,
    path = "/api/frontend-components/market/install",
    tag = "frontend-components",
    request_body = MarketInstallRequest,
    responses(
        (status = 200, description = "Marketplace component installed"),
    )
)]
pub async fn market_install_handler(
    State(state): State<ServerState>,
    Json(req): Json<MarketInstallRequest>,
) -> HandlerResult<serde_json::Value> {
    let component_id = req.component_id.trim().to_string();
    validate_component_id(&component_id)?;

    let client = match http_client() {
        Ok(c) => c,
        Err(e) => {
            return Err(ErrorResponse::internal(format!(
                "Failed to create HTTP client: {}",
                e
            )));
        }
    };

    // Fetch marketplace index
    let index = match fetch_market_index(&client).await {
        Ok(idx) => idx,
        Err(e) => {
            tracing::error!("Failed to fetch marketplace index: {}", e);
            return Err(ErrorResponse::internal(format!(
                "Network error: Unable to connect to component marketplace. {}",
                e
            )));
        }
    };

    // Find the component entry
    let entry = match index.components.iter().find(|c| c.id == component_id) {
        Some(e) => e,
        None => {
            return Err(ErrorResponse::bad_request(format!(
                "Component '{}' not found in marketplace",
                component_id
            )));
        }
    };

    // Validate manifest_url and bundle_url against SSRF (public IPs only, no redirects)
    let manifest_url = entry.manifest_url.clone();
    let bundle_url = entry.bundle_url.clone();
    let expected_sha256 = entry.bundle_sha256.clone();

    let (manifest_client, bundle_client) = tokio::try_join!(
        build_pinned_public_http_client(&manifest_url),
        build_pinned_public_http_client(&bundle_url),
    )?;

    // Download manifest and bundle in parallel
    let (manifest_result, bundle_result) = tokio::join!(
        manifest_client
            .get(&manifest_url)
            .header("User-Agent", "NeoMind-Component-Marketplace")
            .send(),
        bundle_client
            .get(&bundle_url)
            .header("User-Agent", "NeoMind-Component-Marketplace")
            .send()
    );

    let manifest_resp = match manifest_result {
        Ok(r) if r.status().is_success() => r,
        Ok(r) => {
            return Err(ErrorResponse::internal(format!(
                "Failed to download manifest: HTTP {}",
                r.status()
            )));
        }
        Err(e) => {
            tracing::error!("Failed to download manifest: {}", e);
            return Err(ErrorResponse::internal(
                "Network error: Unable to download component manifest. Please check your internet connection.",
            ));
        }
    };

    let bundle_resp = match bundle_result {
        Ok(r) if r.status().is_success() => r,
        Ok(r) => {
            return Err(ErrorResponse::internal(format!(
                "Failed to download bundle: HTTP {}",
                r.status()
            )));
        }
        Err(e) => {
            tracing::error!("Failed to download bundle: {}", e);
            return Err(ErrorResponse::internal(
                "Network error: Unable to download component bundle. Please check your internet connection.",
            ));
        }
    };

    let manifest_text = match collect_capped(manifest_resp, "manifest").await {
        Ok(bytes) => match String::from_utf8(bytes) {
            Ok(s) => s,
            Err(e) => {
                return Err(ErrorResponse::bad_request(format!(
                    "Manifest is not valid UTF-8: {}",
                    e
                )));
            }
        },
        Err(e) => {
            return Err(ErrorResponse::internal(e.to_string()));
        }
    };

    let bundle_bytes = match collect_capped(bundle_resp, "bundle").await {
        Ok(b) => b,
        Err(e) => {
            return Err(ErrorResponse::internal(e.to_string()));
        }
    };

    // Parse manifest
    let mut manifest: ComponentManifest = match serde_json::from_str(&manifest_text) {
        Ok(m) => m,
        Err(e) => {
            return Err(ErrorResponse::bad_request(format!(
                "Invalid manifest JSON: {}",
                e
            )));
        }
    };

    // Validate manifest ID matches requested ID
    if manifest.id != component_id {
        return Err(ErrorResponse::bad_request(format!(
            "Manifest ID '{}' does not match requested component ID '{}'",
            manifest.id, component_id
        )));
    }

    // Verify optional bundle SHA-256 digest and static bundle/manifest coherence
    verify_optional_bundle_sha256(&component_id, expected_sha256.as_deref(), &bundle_bytes)?;
    validate_component_bundle(&manifest, &bundle_bytes)?;

    // Set install timestamp
    manifest.installed_at = chrono::Utc::now().timestamp();
    manifest.source = Some("marketplace".to_string());

    // Install via store (blocking filesystem operation)
    let store = state.frontend_component_store.clone();
    let id_for_event = manifest.id.clone();
    let manifest_for_response = manifest.clone();
    let install_result =
        tokio::task::spawn_blocking(move || store.install(&manifest, &bundle_bytes)).await;

    match install_result {
        Ok(Ok(())) => {}
        Ok(Err(e)) => {
            return Err(ErrorResponse::internal(format!(
                "Failed to install component: {}",
                e
            )));
        }
        Err(e) => {
            return Err(ErrorResponse::internal(format!(
                "Install task failed: {}",
                e
            )));
        }
    }

    // Publish lifecycle event
    publish_lifecycle_event(&state, &id_for_event, "installed").await;

    tracing::info!(
        component_id = %id_for_event,
        "Community component installed from marketplace"
    );

    ok(json!({
        "component": manifest_for_response
    }))
}

/// POST `/api/frontend-components` (multipart)
///
/// Manual component installation via multipart upload.
///
/// Supports two modes:
/// 1. **ZIP package**: single `package` field containing a `.zip` with `manifest.json` + `bundle.js`
/// 2. **Separate files**: `manifest` (JSON text) + `bundle` (JS bytes) fields
///
/// Protected endpoint with 5 MB body limit.
#[utoipa::path(
    post,
    path = "/api/frontend-components",
    tag = "frontend-components",
    responses(
        (status = 200, description = "Multipart bundle upload installed (5MB limit)"),
    )
)]
pub async fn install_component_handler(
    State(state): State<ServerState>,
    mut multipart: Multipart,
) -> HandlerResult<serde_json::Value> {
    let mut manifest_text: Option<String> = None;
    let mut bundle_bytes: Option<Vec<u8>> = None;
    let mut package_bytes: Option<Vec<u8>> = None;

    while let Some(field) = multipart
        .next_field()
        .await
        .map_err(|e| ErrorResponse::bad_request(format!("Multipart error: {}", e)))?
    {
        let name = field.name().unwrap_or("").to_string();

        match name.as_str() {
            "package" => {
                package_bytes = Some(
                    field
                        .bytes()
                        .await
                        .map_err(|e| {
                            ErrorResponse::bad_request(format!(
                                "Failed to read package field: {}",
                                e
                            ))
                        })?
                        .to_vec(),
                );
            }
            "manifest" => {
                manifest_text = Some(field.text().await.map_err(|e| {
                    ErrorResponse::bad_request(format!("Failed to read manifest field: {}", e))
                })?);
            }
            "bundle" => {
                bundle_bytes = Some(
                    field
                        .bytes()
                        .await
                        .map_err(|e| {
                            ErrorResponse::bad_request(format!(
                                "Failed to read bundle field: {}",
                                e
                            ))
                        })?
                        .to_vec(),
                );
            }
            _ => {}
        }
    }

    // Mode 1: ZIP package
    if let Some(zip_data) = package_bytes {
        let (m_text, b_bytes) =
            tokio::task::spawn_blocking(move || extract_zip_contents(&zip_data))
                .await
                .map_err(|e| {
                    ErrorResponse::internal(format!("ZIP extraction task failed: {}", e))
                })??;

        manifest_text = Some(m_text);
        bundle_bytes = Some(b_bytes);
    }

    let manifest_text = manifest_text
        .ok_or_else(|| ErrorResponse::bad_request("Missing 'manifest' or 'package' field"))?;
    let bundle_bytes = bundle_bytes
        .ok_or_else(|| ErrorResponse::bad_request("Missing 'bundle' or 'package' field"))?;

    install_from_parts(&state, manifest_text, bundle_bytes, "manual upload").await
}

#[derive(utoipa::ToSchema, serde::Deserialize)]
pub struct InstallFromPathRequest {
    pub file_path: String,
}

/// POST `/api/frontend-components/from-path`
///
/// Install a community component from a `.zip` package that already sits
/// on the server, inside the data directory. Mirrors the extensions
/// upload API's `file_path` pattern: edge deployments often receive
/// packages via scp/USB, and a phone browser has no way to pick a file
/// that lives on the box.
#[utoipa::path(
    post,
    path = "/api/frontend-components/from-path",
    tag = "frontend-components",
    request_body = InstallFromPathRequest,
    responses(
        (status = 200, description = "Component installed from a local path"),
    )
)]
pub async fn install_component_from_path_handler(
    State(state): State<ServerState>,
    Json(req): Json<InstallFromPathRequest>,
) -> HandlerResult<serde_json::Value> {
    let path = crate::handlers::extensions::resolve_confined_package_path(&req.file_path)?;

    if path.extension().and_then(|e| e.to_str()) != Some("zip") {
        return Err(ErrorResponse::bad_request(
            "file_path must point to a .zip package",
        ));
    }

    // Reject oversized packages BEFORE reading them into memory — the
    // data directory also hosts large stores, and buffering a multi-GB
    // file just to fail the cap check would be a free memory DoS.
    let metadata = tokio::fs::metadata(&path)
        .await
        .map_err(|e| ErrorResponse::bad_request(format!("Failed to stat package file: {}", e)))?;
    if metadata.len() as usize > MARKETPLACE_DOWNLOAD_CAP_BYTES {
        return Err(ErrorResponse::bad_request(format!(
            "Package too large ({} bytes); local install cap is {} bytes",
            metadata.len(),
            MARKETPLACE_DOWNLOAD_CAP_BYTES
        )));
    }

    let zip_data = tokio::fs::read(&path)
        .await
        .map_err(|e| ErrorResponse::bad_request(format!("Failed to read package file: {}", e)))?;

    if zip_data.len() > MARKETPLACE_DOWNLOAD_CAP_BYTES {
        return Err(ErrorResponse::bad_request(format!(
            "Package too large ({} bytes); local install cap is {} bytes",
            zip_data.len(),
            MARKETPLACE_DOWNLOAD_CAP_BYTES
        )));
    }

    let (manifest_text, bundle_bytes) =
        tokio::task::spawn_blocking(move || extract_zip_contents(&zip_data))
            .await
            .map_err(|e| ErrorResponse::internal(format!("ZIP extraction task failed: {}", e)))??;

    install_from_parts(&state, manifest_text, bundle_bytes, "server path").await
}

/// Shared install tail for every manual install entry point (multipart
/// upload, server path): parse + validate the manifest, persist via the
/// store, publish the lifecycle event.
/// Static bundle/manifest coherence check at install time.
///
/// Neither install nor `dashboard add-components` executes JavaScript, so a
/// malformed IIFE sailed through every gate and only exploded in the
/// browser as "component unavailable" (live rounds 9-11: a bundle whose
/// IIFE took `(function(global){...})` but was invoked WITHOUT `(window)`
/// and only `return`ed its exports — the return value is discarded and
/// the manifest's global never exists; another manifest carried a
/// display title `"Tomato Clock"` as `global_name` — a space is not a
/// legal JS identifier). The check is textual and conservative: it
/// verifies the global NAME is a legal identifier and that the bundle
/// ASSIGNS it somewhere (any of the documented formats count).
fn validate_component_bundle(
    manifest: &ComponentManifest,
    bundle_bytes: &[u8],
) -> Result<(), ErrorResponse> {
    let name = manifest.global_name.trim();
    let legal = !name.is_empty()
        && name
            .chars()
            .next()
            .is_some_and(|c| c.is_ascii_alphabetic() || c == '_' || c == '$')
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '$');
    if !legal {
        return Err(ErrorResponse::bad_request(format!(
            "manifest global_name {:?} is not a legal JavaScript identifier — it is the \
             VARIABLE the bundle registers on window, not a display title (no spaces; \
             e.g. \"TomatoClock\")",
            manifest.global_name
        ))
        .with_hint("Fix manifest.json's global_name to match the variable the bundle assigns."));
    }

    let bundle = String::from_utf8_lossy(bundle_bytes);
    let exposes = [
        format!("global['{name}']"),
        format!("global[\"{name}\"]"),
        format!("global.{name}"),
        format!("window['{name}']"),
        format!("window[\"{name}\"]"),
        format!("window.{name}"),
        format!("var {name}"),
        format!("let {name}"),
        format!("const {name}"),
    ];
    if !exposes.iter().any(|p| bundle.contains(p.as_str())) {
        return Err(ErrorResponse::bad_request(format!(
            "bundle.js never assigns the manifest's global_name '{name}' — after the script \
             loads, window.{name} must exist. A bare `return` from the IIFE is DISCARDED. Use \
             Format A: `var {name} = (function() {{ ...; return {{ default: Component }}; }})();` \
             or Format B: `(function(global) {{ ...; global['{name}'] = {{ default: Component }}; }})(window);` \
             — note the (window) argument and the global assignment.",
        ))
        .with_hint(
            "Assign the global; do not just return exports from an anonymous IIFE.",
        ));
    }
    Ok(())
}

async fn install_from_parts(
    state: &ServerState,
    manifest_text: String,
    bundle_bytes: Vec<u8>,
    via: &str,
) -> HandlerResult<serde_json::Value> {
    // Parse manifest
    let mut manifest: ComponentManifest = serde_json::from_str(&manifest_text)
        .map_err(|e| ErrorResponse::bad_request(format!("Invalid manifest JSON: {}", e)))?;

    validate_component_id(&manifest.id)?;
    validate_component_bundle(&manifest, &bundle_bytes)?;

    // Set install timestamp
    manifest.installed_at = chrono::Utc::now().timestamp();
    manifest.source = Some("local".to_string());

    // Install via store (blocking filesystem operation)
    let store = state.frontend_component_store.clone();
    let id_for_event = manifest.id.clone();
    let manifest_for_response = manifest.clone();
    tokio::task::spawn_blocking(move || store.install(&manifest, &bundle_bytes))
        .await
        .map_err(|e| ErrorResponse::internal(format!("Install task failed: {}", e)))?
        .map_err(|e| ErrorResponse::internal(format!("Failed to install component: {}", e)))?;

    // Publish lifecycle event
    publish_lifecycle_event(state, &id_for_event, "installed").await;

    tracing::info!(
        component_id = %id_for_event,
        via = %via,
        "Community component installed"
    );

    ok(json!({
        "component": manifest_for_response
    }))
}

/// Maximum number of entries allowed in an uploaded component ZIP archive.
const MAX_ZIP_ENTRIES: usize = 1_000;

/// Extract `manifest.json` and `bundle.js` from a ZIP archive.
fn extract_zip_contents(zip_data: &[u8]) -> Result<(String, Vec<u8>), ErrorResponse> {
    let reader = std::io::Cursor::new(zip_data);
    let mut archive = zip::ZipArchive::new(reader)
        .map_err(|e| ErrorResponse::bad_request(format!("Invalid ZIP file: {}", e)))?;

    if archive.len() > MAX_ZIP_ENTRIES {
        return Err(ErrorResponse::bad_request(format!(
            "ZIP archive contains too many entries ({} > {})",
            archive.len(),
            MAX_ZIP_ENTRIES
        )));
    }

    let mut manifest_text: Option<String> = None;
    let mut bundle_bytes: Option<Vec<u8>> = None;

    for i in 0..archive.len() {
        let mut file = archive
            .by_index(i)
            .map_err(|e| ErrorResponse::bad_request(format!("Failed to read ZIP entry: {}", e)))?;

        // Normalize path: strip directory prefixes.
        // zip 9: name() validates UTF-8 — an invalid name matches no
        // expected component file, so it degrades to "".
        let name = file.name().map(|n| n.to_string()).unwrap_or_default();
        let filename = name.rsplit('/').next().unwrap_or(&name).to_string();

        match filename.as_str() {
            "manifest.json" => {
                let mut text = String::new();
                // Manifests are tiny JSON documents; anything large is
                // malformed or malicious.
                let mut limited = file.take(1024 * 1024);
                limited.read_to_string(&mut text).map_err(|e| {
                    ErrorResponse::bad_request(format!("Failed to read manifest.json: {}", e))
                })?;
                manifest_text = Some(text);
            }
            "bundle.js" => {
                let mut bytes = Vec::new();
                // Bound the decompressed size: a small zip can inflate to
                // gigabytes (zip bomb), and whatever we buffer here gets
                // persisted to disk by store.install.
                let mut remaining = MARKETPLACE_DOWNLOAD_CAP_BYTES;
                let mut chunk = [0u8; 64 * 1024];
                loop {
                    let n = file.read(&mut chunk).map_err(|e| {
                        ErrorResponse::bad_request(format!("Failed to read bundle.js: {}", e))
                    })?;
                    if n == 0 {
                        break;
                    }
                    if remaining < n {
                        return Err(ErrorResponse::bad_request(format!(
                            "bundle.js decompresses beyond the {} byte cap",
                            MARKETPLACE_DOWNLOAD_CAP_BYTES
                        )));
                    }
                    remaining -= n;
                    bytes.extend_from_slice(&chunk[..n]);
                }
                bundle_bytes = Some(bytes);
            }
            _ => {}
        }
    }

    let manifest_text = manifest_text
        .ok_or_else(|| ErrorResponse::bad_request("ZIP must contain manifest.json"))?;
    let bundle_bytes =
        bundle_bytes.ok_or_else(|| ErrorResponse::bad_request("ZIP must contain bundle.js"))?;

    Ok((manifest_text, bundle_bytes))
}

/// GET `/api/frontend-components`
///
/// List all installed community components.
/// Protected endpoint — requires authentication.
#[utoipa::path(
    get,
    path = "/api/frontend-components",
    tag = "frontend-components",
    responses(
        (status = 200, description = "Installed frontend components"),
    )
)]
pub async fn list_components_handler(
    State(state): State<ServerState>,
) -> HandlerResult<serde_json::Value> {
    let store = state.frontend_component_store.clone();
    let components = tokio::task::spawn_blocking(move || store.list_all())
        .await
        .map_err(|e| ErrorResponse::internal(format!("List task failed: {}", e)))?
        .map_err(|e| ErrorResponse::internal(format!("Failed to list components: {}", e)))?;

    // Surface the static catalogue of built-in widget types (mirror of
    // `builtInTypes` in `Renderers.tsx`) so CLI callers and agents can
    // enumerate every available dashboard component without guessing.
    let builtin_types: Vec<serde_json::Value> = neomind_core::dashboard::BUILTIN_WIDGET_TYPES
        .iter()
        .map(|t| {
            json!({
                "type_id": t.type_id,
                "display_name": t.display_name,
                "category": t.category,
            })
        })
        .collect();

    ok(json!({
        "components": components,
        "total": components.len(),
        "builtin_types": builtin_types,
        "builtin_count": builtin_types.len(),
    }))
}

/// GET `/api/frontend-components/:id`
///
/// Get a single component manifest by ID.
/// Checks built-in components first, then installed community components.
/// Protected endpoint — requires authentication.
#[utoipa::path(
    get,
    path = "/api/frontend-components/{id}",
    tag = "frontend-components",
    params(
        ("id" = String, Path, description = "Component id"),
    ),
    responses(
        (status = 200, description = "One installed component"),
        (status = 404, description = "Not found"),
    )
)]
pub async fn get_component_handler(
    State(state): State<ServerState>,
    Path(id): Path<String>,
) -> HandlerResult<serde_json::Value> {
    // Check built-in components first
    if let Some(builtin) = builtin_component_list().into_iter().find(|c| c.id == id) {
        return ok(json!({ "component": builtin, "builtin": true, "registered": true }));
    }

    validate_component_id(&id)?;

    // Check installed community components
    let store = state.frontend_component_store.clone();
    let id_clone = id.clone();
    let manifest = tokio::task::spawn_blocking(move || store.load_manifest(&id_clone))
        .await
        .map_err(|e| ErrorResponse::internal(format!("Task failed: {}", e)))?
        .map_err(|e| ErrorResponse::internal(format!("Failed to load component: {}", e)))?;

    match manifest {
        // `registered` tells the store-manifest provenance apart: scaffolds
        // written directly into the store directory (e.g. `widget create`
        // without --install) answer `get` like installed ones but carry no
        // install stamp (installed_at is a unix timestamp, 0 = never
        // installed) — callers used that to conclude "created ==
        // installed" and skip the install step.
        Some(m) => ok(json!({ "component": m, "registered": m.installed_at != 0 })),
        None => Err(ErrorResponse::not_found(format!(
            "Component '{}' not found",
            id
        ))),
    }
}

/// Return metadata for all built-in (static) dashboard components.
/// These are hardcoded in the frontend and never stored in the database.
pub(crate) fn builtin_component_list() -> Vec<ComponentManifest> {
    use neomind_storage::frontend_components::SizeConstraints;

    let sc = |min_w, min_h, def_w, def_h, max_w, max_h| SizeConstraints {
        min_w,
        min_h,
        default_w: def_w,
        default_h: def_h,
        max_w,
        max_h,
    };

    // -- Indicators --
    let value_card = ComponentManifest {
        id: "value-card".into(),
        name: json!("Value Card"),
        description: json!("Display a single value with optional unit and trend"),
        icon: "box".into(),
        category: "indicators".into(),
        version: "1.0.0".into(),
        author: Some("NeoMind".into()),
        size_constraints: sc(2, 1, 2, 1, 6, 4),
        has_data_source: true,
        max_data_sources: Some(1),
        has_display_config: true,
        has_actions: false,
        has_device_binding: false,
        device_type_filter: vec![],
        config_schema: Some(json!({
            "display": {"type": "object", "properties": {}},
            "config": {
                "type": "object",
                "properties": {
                    "variant": {"type": "string", "enum": ["default", "icon", "vertical", "compact", "minimal", "hero", "sparkline-bg"], "default": "default", "description": "Card variant style"},
                    "size": {"type": "string", "enum": ["sm", "md", "lg"], "default": "md"},
                    "unit": {"type": "string", "description": "Display unit (e.g. °C, %, V)"},
                    "prefix": {"type": "string", "description": "Optional value prefix"},
                    "decimals": {"type": "integer", "description": "Number of decimal places"},
                    "valueFormat": {"type": "string", "enum": ["auto", "number", "percent", "bytes", "duration", "compact"], "default": "auto", "description": "Value formatter"},
                    "valueColor": {"type": "string", "description": "Value text color (hex/CSS, e.g. #22c55e)"},
                    "iconColor": {"type": "string", "description": "Icon tint color (hex/CSS)"},
                    "color": {"type": "string", "description": "Primary color alias for valueColor (hex/CSS)"},
                    "showTrend": {"type": "boolean", "description": "Show trend indicator"},
                    "warningThreshold": {"type": "number", "description": "Warning threshold value"},
                    "dangerThreshold": {"type": "number", "description": "Danger threshold value"},
                    "icon": {"type": "string", "description": "Lucide icon name"},
                    "iconType": {"type": "string", "enum": ["auto", "entity", "emoji", "class"], "description": "Icon rendering mode"},
                    "description": {"type": "string", "description": "Optional subtitle/description"}
                }
            }
        })),
        default_config: Some(json!({"config": {"showTrend": true}})),
        variants: None,
        global_name: "value_card".into(),
        export_name: None,
        installed_at: 0,
        source: None,
    };

    let counter = ComponentManifest {
        id: "counter".into(),
        name: json!("Counter"),
        description: json!("Single numeric counter card (Value Card alias)"),
        global_name: "counter".into(),
        ..value_card.clone()
    };

    let metric_card = ComponentManifest {
        id: "metric-card".into(),
        name: json!("Metric Card"),
        description: json!("Single telemetry metric card (Value Card alias)"),
        global_name: "metric_card".into(),
        ..value_card.clone()
    };

    let led_indicator = ComponentManifest {
        id: "led-indicator".into(),
        name: json!("LED Indicator"),
        description: json!("Status indicator with threshold/value/pattern state rules"),
        icon: "box".into(),
        category: "indicators".into(),
        version: "1.0.0".into(),
        author: Some("NeoMind".into()),
        size_constraints: sc(1, 1, 2, 1, 4, 2),
        has_data_source: true,
        max_data_sources: Some(1),
        has_display_config: true,
        has_actions: false,
        has_device_binding: false,
        device_type_filter: vec![],
        config_schema: Some(json!({
            "display": {"type": "object", "properties": {}},
            "config": {
                "type": "object",
                "properties": {
                    "rules": {
                        "type": "array",
                        "description": "Ordered state-mapping rules (first match wins); set custom LED colors per rule via rules[].color",
                        "items": {
                            "type": "object",
                            "properties": {
                                "threshold": {
                                    "type": "object",
                                    "properties": {
                                        "operator": {"type": "string", "enum": [">", "<", ">=", "<=", "==", "!="]},
                                        "value": {"type": "number"}
                                    },
                                    "required": ["operator", "value"]
                                },
                                "values": {"type": "string", "description": "Comma-separated string values to match (e.g. 'on,true,1')"},
                                "pattern": {"type": "string", "description": "Regex pattern to match string values"},
                                "state": {"type": "string", "enum": ["on", "off", "error", "warning", "unknown"]},
                                "label": {"type": "string", "description": "Optional status label (supports {{value}} placeholder for dynamic values such as SSID)"},
                                "color": {"type": "string", "description": "Optional custom hex/CSS color"}
                            },
                            "required": ["state"]
                        }
                    },
                    "variant": {"type": "string", "enum": ["default", "pill", "badge-card"], "default": "default", "description": "Visual presentation style"},
                    "defaultState": {"type": "string", "enum": ["on", "off", "error", "warning", "unknown"], "default": "unknown"},
                    "size": {"type": "string", "enum": ["sm", "md", "lg"], "default": "md"},
                    "showCard": {"type": "boolean", "default": true},
                    "showGlow": {"type": "boolean", "default": true},
                    "showAnimation": {"type": "boolean", "default": true}
                }
            }
        })),
        default_config: Some(json!({
            "config": {
                "defaultState": "unknown",
                "size": "md",
                "showCard": true,
                "showGlow": true,
                "showAnimation": true
            }
        })),
        variants: None,
        global_name: "led_indicator".into(),
        export_name: None,
        installed_at: 0,
        source: None,
    };

    let sparkline = ComponentManifest {
        id: "sparkline".into(),
        name: json!("Sparkline"),
        description: json!("Mini trend chart showing recent data history"),
        icon: "box".into(),
        category: "indicators".into(),
        version: "1.0.0".into(),
        author: Some("NeoMind".into()),
        size_constraints: sc(2, 1, 4, 2, 8, 4),
        has_data_source: true,
        max_data_sources: Some(1),
        has_display_config: true,
        has_actions: false,
        has_device_binding: false,
        device_type_filter: vec![],
        config_schema: Some(json!({
            "display": {"type": "object", "properties": {}},
            "config": {
                "type": "object",
                "properties": {
                    "color": {"type": "string", "description": "Line color (hex/CSS, e.g. #22c55e)"},
                    "colorMode": {"type": "string", "enum": ["auto", "primary", "fixed", "value"], "default": "fixed", "description": "Line coloring mode"},
                    "fill": {"type": "boolean", "description": "Fill area under the line"},
                    "curved": {"type": "boolean", "description": "Use curved line"},
                    "strokeWidth": {"type": "number", "description": "Line stroke width in px"},
                    "showThreshold": {"type": "boolean", "description": "Show threshold line"},
                    "threshold": {"type": "number", "description": "Threshold value"},
                    "thresholdColor": {"type": "string", "description": "Threshold line color (hex/CSS)"},
                    "maxValue": {"type": "number", "description": "Reference maximum value for colorMode='value'"},
                    "showValue": {"type": "boolean", "description": "Show latest numeric value"},
                    "showCard": {"type": "boolean", "description": "Render card wrapper"},
                    "size": {"type": "string", "enum": ["sm", "md", "lg"], "default": "md"},
                    "timeWindow": {"type": "string", "description": "Default time window for data"},
                    "aggregate": {"type": "string", "description": "Aggregation method"}
                }
            }
        })),
        default_config: Some(json!({"config": {"fill": true, "curved": true}})),
        variants: None,
        global_name: "sparkline".into(),
        export_name: None,
        installed_at: 0,
        source: None,
    };

    let progress_bar = ComponentManifest {
        id: "progress-bar".into(),
        name: json!("Progress Bar"),
        description: json!("Progress indicator with min/max range"),
        icon: "box".into(),
        category: "indicators".into(),
        version: "1.0.0".into(),
        author: Some("NeoMind".into()),
        size_constraints: sc(2, 1, 4, 1, 12, 2),
        has_data_source: true,
        max_data_sources: Some(1),
        has_display_config: true,
        has_actions: false,
        has_device_binding: false,
        device_type_filter: vec![],
        config_schema: Some(json!({
            "display": {"type": "object", "properties": {}},
            "config": {
                "type": "object",
                "properties": {
                    "variant": {"type": "string", "enum": ["default", "segmented", "icon", "circular"], "default": "default", "description": "Bar variant style"},
                    "color": {"type": "string", "description": "Bar color (hex/CSS, e.g. #22c55e)"},
                    "icon": {"type": "string", "description": "Lucide icon name for variant='icon'"},
                    "iconColor": {"type": "string", "description": "Icon fill color for variant='icon'"},
                    "backgroundColor": {"type": "string", "description": "Track/background color"},
                    "size": {"type": "string", "enum": ["sm", "md", "lg"], "default": "md"},
                    "max": {"type": "number", "default": 100, "description": "Maximum value (default 100)"},
                    "target": {"type": "number", "description": "Optional target threshold marker"},
                    "warningThreshold": {"type": "number", "description": "Warning threshold percentage"},
                    "dangerThreshold": {"type": "number", "description": "Danger threshold percentage"},
                    "showCard": {"type": "boolean", "default": true}
                }
            }
        })),
        default_config: Some(json!({"config": {"max": 100, "variant": "default"}})),
        variants: None,
        global_name: "progress_bar".into(),
        export_name: None,
        installed_at: 0,
        source: None,
    };

    // -- Charts --
    let line_chart = ComponentManifest {
        id: "line-chart".into(),
        name: json!("Line Chart"),
        description: json!("Time-series line chart for telemetry data"),
        icon: "box".into(),
        category: "charts".into(),
        version: "1.0.0".into(),
        author: Some("NeoMind".into()),
        size_constraints: sc(3, 2, 6, 4, 12, 8),
        has_data_source: true,
        max_data_sources: Some(5),
        has_display_config: true,
        has_actions: false,
        has_device_binding: false,
        device_type_filter: vec![],
        config_schema: Some(json!({
            "display": {"type": "object", "properties": {}},
            "config": {
                "type": "object",
                "properties": {
                    "color": {"type": "string", "description": "Primary line/series color (hex/CSS, e.g. #22c55e)"},
                    "smooth": {"type": "boolean", "default": true, "description": "Use smooth (curved) lines"},
                    "fillArea": {"type": "boolean", "default": false, "description": "Fill area under lines"},
                    "showLegend": {"type": "boolean", "description": "Show legend"},
                    "showGrid": {"type": "boolean", "description": "Show grid lines"},
                    "showTooltip": {"type": "boolean", "description": "Show tooltip on hover"},
                    "showPoints": {"type": "boolean", "description": "Show data point markers"},
                    "showSummary": {"type": "boolean", "description": "Show latest/max/min/avg summary strip"},
                    "unit": {"type": "string", "description": "Axis unit label"},
                    "yMin": {"type": "number", "description": "Fixed Y-axis minimum"},
                    "yMax": {"type": "number", "description": "Fixed Y-axis maximum"},
                    "warningThreshold": {"type": "number", "description": "Warning reference line value"},
                    "dangerThreshold": {"type": "number", "description": "Danger reference line value"},
                    "cardStyle": {"type": "string", "enum": ["default", "minimal", "accent"], "default": "default"},
                    "size": {"type": "string", "enum": ["sm", "md", "lg"], "default": "md"},
                    "limit": {"type": "integer", "description": "Max telemetry points"},
                    "timeRange": {"type": "number", "description": "Time range in hours"},
                    "timeWindow": {"type": "string", "description": "Default time window for data"},
                    "aggregate": {"type": "string", "enum": ["raw", "avg", "min", "max", "sum", "count"], "description": "Aggregation method"}
                }
            }
        })),
        default_config: Some(
            json!({"config": {"showLegend": true, "showGrid": true, "smooth": true}}),
        ),
        variants: None,
        global_name: "line_chart".into(),
        export_name: None,
        installed_at: 0,
        source: None,
    };

    let area_chart = ComponentManifest {
        id: "area-chart".into(),
        name: json!("Area Chart"),
        description: json!("Filled area chart for trend visualization"),
        icon: "box".into(),
        category: "charts".into(),
        version: "1.0.0".into(),
        author: Some("NeoMind".into()),
        size_constraints: sc(3, 2, 6, 4, 12, 8),
        has_data_source: true,
        max_data_sources: Some(5),
        has_display_config: true,
        has_actions: false,
        has_device_binding: false,
        device_type_filter: vec![],
        config_schema: Some(json!({
            "display": {"type": "object", "properties": {}},
            "config": {
                "type": "object",
                "properties": {
                    "color": {"type": "string", "description": "Primary area/series color (hex/CSS, e.g. #22c55e)"},
                    "smooth": {"type": "boolean", "default": true, "description": "Use smooth (curved) lines"},
                    "showLegend": {"type": "boolean", "description": "Show legend"},
                    "showGrid": {"type": "boolean", "description": "Show grid lines"},
                    "showTooltip": {"type": "boolean", "description": "Show tooltip on hover"},
                    "showPoints": {"type": "boolean", "description": "Show data point markers"},
                    "showSummary": {"type": "boolean", "description": "Show latest/max/min/avg summary strip"},
                    "unit": {"type": "string", "description": "Axis unit label"},
                    "yMin": {"type": "number", "description": "Fixed Y-axis minimum"},
                    "yMax": {"type": "number", "description": "Fixed Y-axis maximum"},
                    "warningThreshold": {"type": "number", "description": "Warning reference line value"},
                    "dangerThreshold": {"type": "number", "description": "Danger reference line value"},
                    "cardStyle": {"type": "string", "enum": ["default", "minimal", "accent"], "default": "default"},
                    "size": {"type": "string", "enum": ["sm", "md", "lg"], "default": "md"},
                    "limit": {"type": "integer", "description": "Max telemetry points"},
                    "timeRange": {"type": "number", "description": "Time range in hours"},
                    "timeWindow": {"type": "string", "description": "Default time window for data"},
                    "aggregate": {"type": "string", "enum": ["raw", "avg", "min", "max", "sum", "count"], "description": "Aggregation method"}
                }
            }
        })),
        default_config: Some(
            json!({"config": {"showLegend": true, "showGrid": true, "smooth": true}}),
        ),
        variants: None,
        global_name: "area_chart".into(),
        export_name: None,
        installed_at: 0,
        source: None,
    };

    let bar_chart = ComponentManifest {
        id: "bar-chart".into(),
        name: json!("Bar Chart"),
        description: json!("Bar chart for categorical or time-series data"),
        icon: "box".into(),
        category: "charts".into(),
        version: "1.0.0".into(),
        author: Some("NeoMind".into()),
        size_constraints: sc(3, 2, 6, 4, 12, 8),
        has_data_source: true,
        max_data_sources: Some(5),
        has_display_config: true,
        has_actions: false,
        has_device_binding: false,
        device_type_filter: vec![],
        config_schema: Some(json!({
            "display": {"type": "object", "properties": {}},
            "config": {
                "type": "object",
                "properties": {
                    "color": {"type": "string", "description": "Primary series color (hex/CSS, e.g. #22c55e)"},
                    "layout": {"type": "string", "enum": ["vertical", "horizontal"], "default": "vertical", "description": "Bar orientation"},
                    "stacked": {"type": "boolean", "default": false, "description": "Stack multiple series"},
                    "unit": {"type": "string", "description": "Axis unit label"},
                    "showLegend": {"type": "boolean", "description": "Show legend"},
                    "showGrid": {"type": "boolean", "description": "Show grid lines"},
                    "showTooltip": {"type": "boolean", "description": "Show tooltip on hover"},
                    "size": {"type": "string", "enum": ["sm", "md", "lg"], "default": "md"},
                    "limit": {"type": "integer", "description": "Max telemetry points"},
                    "timeRange": {"type": "number", "description": "Time range in hours"},
                    "timeWindow": {"type": "string", "description": "Default time window for data"},
                    "aggregate": {"type": "string", "description": "Aggregation method"}
                }
            }
        })),
        default_config: Some(json!({
            "config": {"showLegend": true, "showGrid": true, "layout": "vertical", "stacked": false}
        })),
        variants: None,
        global_name: "bar_chart".into(),
        export_name: None,
        installed_at: 0,
        source: None,
    };

    let pie_chart = ComponentManifest {
        id: "pie-chart".into(),
        name: json!("Pie Chart"),
        description: json!("Pie/donut chart for distribution/proportion data"),
        icon: "box".into(),
        category: "charts".into(),
        version: "1.0.0".into(),
        author: Some("NeoMind".into()),
        size_constraints: sc(2, 3, 4, 3, 12, 8),
        has_data_source: true,
        max_data_sources: Some(5),
        has_display_config: true,
        has_actions: false,
        has_device_binding: false,
        device_type_filter: vec![],
        config_schema: Some(json!({
            "display": {"type": "object", "properties": {}},
            "config": {
                "type": "object",
                "properties": {
                    "colors": {"type": "array", "items": {"type": "string"}, "description": "Slice color palette (hex/CSS strings, e.g. [\"#22c55e\", \"#3b82f6\"])"},
                    "variant": {"type": "string", "enum": ["pie", "donut"], "default": "donut"},
                    "innerRadius": {"type": "number", "description": "Inner radius in px (0 = pie, >0 = donut)"},
                    "outerRadius": {"type": "number", "description": "Outer radius in px"},
                    "showLabels": {"type": "boolean", "description": "Show labels on slices"},
                    "showLegend": {"type": "boolean", "description": "Show legend"},
                    "showTooltip": {"type": "boolean", "description": "Show tooltip on hover"},
                    "size": {"type": "string", "enum": ["sm", "md", "lg"], "default": "md"},
                    "limit": {"type": "integer", "description": "Max telemetry points"},
                    "timeRange": {"type": "number", "description": "Time range in hours"},
                    "timeWindow": {"type": "string", "description": "Default time window for data"},
                    "aggregate": {"type": "string", "description": "Aggregation method"}
                }
            }
        })),
        default_config: Some(json!({
            "config": {"showLabels": true, "showLegend": true, "variant": "donut"}
        })),
        variants: None,
        global_name: "pie_chart".into(),
        export_name: None,
        installed_at: 0,
        source: None,
    };

    // -- Controls --
    let toggle_switch = ComponentManifest {
        id: "toggle-switch".into(),
        name: json!("Toggle Switch"),
        description: json!("Command button / switch for executing device or extension commands"),
        icon: "box".into(),
        category: "controls".into(),
        version: "1.0.0".into(),
        author: Some("NeoMind".into()),
        size_constraints: sc(1, 1, 2, 1, 4, 2),
        has_data_source: true,
        max_data_sources: Some(1),
        has_display_config: true,
        has_actions: true,
        has_device_binding: false,
        device_type_filter: vec![],
        config_schema: Some(json!({
            "data_source": {
                "type": "object",
                "description": "Bind a device or extension command (type='command')",
                "properties": {
                    "type": {"type": "string", "enum": ["command", "extension-command"]},
                    "source": {"type": "string", "enum": ["device", "extension"]},
                    "id": {"type": "string", "description": "Device ID or extension ID"},
                    "field": {"type": "string", "description": "Command name"},
                    "deviceId": {"type": "string", "description": "Device ID (for device commands)"},
                    "command": {"type": "string", "description": "Command name"}
                },
                "required": ["type", "id", "field"]
            },
            "display": {"type": "object", "properties": {}},
            "config": {
                "type": "object",
                "properties": {
                    "label": {"type": "string", "description": "Button/switch label text"},
                    "size": {"type": "string", "enum": ["sm", "md", "lg"], "default": "md"},
                    "controlMode": {"type": "string", "enum": ["dialog", "switch", "slider", "segmented"], "default": "dialog", "description": "Interaction mode (dialog form or direct inline control)"},
                    "paramName": {"type": "string", "description": "Parameter name for direct switch/slider/segmented control"},
                    "onValue": {"description": "Payload value sent when switch turns on"},
                    "offValue": {"description": "Payload value sent when switch turns off"},
                    "min": {"type": "number", "description": "Slider minimum"},
                    "max": {"type": "number", "description": "Slider maximum"},
                    "step": {"type": "number", "description": "Slider step"},
                    "unit": {"type": "string", "description": "Slider value unit"},
                    "presets": {"type": "array", "description": "Preset choices [{label, value}] for segmented mode"},
                    "disabled": {"type": "boolean", "default": false},
                    "stateDataSource": {"type": "object", "description": "Optional live state readback DataSource for switch/slider/segmented"}
                }
            }
        })),
        default_config: Some(json!({"config": {"size": "md"}})),
        variants: None,
        global_name: "toggle_switch".into(),
        export_name: None,
        installed_at: 0,
        source: None,
    };

    // -- Display --
    let markdown_display = ComponentManifest {
        id: "markdown-display".into(),
        name: json!("Markdown Display"),
        description: json!("Render static markdown text or live system/device markdown summaries"),
        icon: "box".into(),
        category: "display".into(),
        version: "1.0.0".into(),
        author: Some("NeoMind".into()),
        size_constraints: sc(2, 2, 4, 3, 12, 12),
        has_data_source: true,
        max_data_sources: Some(1),
        has_display_config: true,
        has_actions: false,
        has_device_binding: false,
        device_type_filter: vec![],
        config_schema: Some(json!({
            "display": {"type": "object", "properties": {}},
            "config": {
                "type": "object",
                "properties": {
                    "content": {"type": "string", "description": "Static markdown content (used when data_source is omitted)"},
                    "variant": {"type": "string", "enum": ["default", "compact", "callout", "minimal"], "default": "default"},
                    "cardStyle": {"type": "string", "enum": ["default", "minimal", "accent"], "default": "default"},
                    "size": {"type": "string", "enum": ["sm", "md", "lg"], "default": "md"},
                    "allowHtml": {"type": "boolean", "default": false, "description": "Allow sanitized raw HTML inside markdown"},
                    "maxLines": {"type": "integer", "description": "Optional max lines clamp"}
                }
            }
        })),
        default_config: Some(json!({"config": {"content": "# Title\n\nContent here"}})),
        variants: None,
        global_name: "markdown_display".into(),
        export_name: None,
        installed_at: 0,
        source: None,
    };

    let image_display = ComponentManifest {
        id: "image-display".into(),
        name: json!("Image Display"),
        description: json!("Display static image URL or live image telemetry"),
        icon: "box".into(),
        category: "display".into(),
        version: "1.0.0".into(),
        author: Some("NeoMind".into()),
        size_constraints: sc(2, 2, 4, 3, 12, 8),
        has_data_source: true,
        max_data_sources: Some(1),
        has_display_config: true,
        has_actions: false,
        has_device_binding: false,
        device_type_filter: vec![],
        config_schema: Some(json!({
            "display": {"type": "object", "properties": {}},
            "config": {
                "type": "object",
                "properties": {
                    "src": {"type": "string", "description": "Static image URL (optional if data_source provides image telemetry)"},
                    "fit": {"type": "string", "enum": ["contain", "cover", "fill", "none", "scale-down"], "default": "cover"},
                    "alt": {"type": "string", "description": "Image alt text"},
                    "caption": {"type": "string", "description": "Optional caption text"},
                    "objectPosition": {"type": "string", "description": "CSS object-position"},
                    "zoomable": {"type": "boolean", "default": true},
                    "rounded": {"type": "boolean", "default": true},
                    "showShadow": {"type": "boolean", "default": false},
                    "showTitle": {"type": "boolean", "default": true},
                    "downloadable": {"type": "boolean", "default": false},
                    "openInNewTab": {"type": "boolean", "default": false},
                    "size": {"type": "string", "enum": ["sm", "md", "lg"], "default": "md"}
                }
            }
        })),
        default_config: Some(
            json!({"config": {"fit": "cover", "zoomable": true, "rounded": true}}),
        ),
        variants: None,
        global_name: "image_display".into(),
        export_name: None,
        installed_at: 0,
        source: None,
    };

    let image_history = ComponentManifest {
        id: "image-history".into(),
        name: json!("Image History"),
        description: json!("Browse historical images with timeline"),
        icon: "box".into(),
        category: "display".into(),
        version: "1.0.0".into(),
        author: Some("NeoMind".into()),
        size_constraints: sc(3, 3, 6, 5, 12, 8),
        has_data_source: true,
        max_data_sources: Some(1),
        has_display_config: true,
        has_actions: false,
        has_device_binding: false,
        device_type_filter: vec![],
        config_schema: Some(json!({
            "display": {"type": "object", "properties": {}},
            "config": {
                "type": "object",
                "properties": {
                    "fit": {"type": "string", "enum": ["contain", "cover", "fill", "none", "scale-down"], "default": "contain"},
                    "rounded": {"type": "boolean", "default": false},
                    "showTitle": {"type": "boolean", "default": true},
                    "limit": {"type": "integer", "description": "Max images to display", "default": 50},
                    "timeRange": {"type": "number", "description": "Time range in hours"},
                    "size": {"type": "string", "enum": ["sm", "md", "lg"], "default": "md"}
                }
            }
        })),
        default_config: Some(json!({"config": {"fit": "contain", "limit": 50}})),
        variants: None,
        global_name: "image_history".into(),
        export_name: None,
        installed_at: 0,
        source: None,
    };

    let web_display = ComponentManifest {
        id: "web-display".into(),
        name: json!("Web Display"),
        description: json!("Embed external web pages via iframe in dashboard"),
        icon: "box".into(),
        category: "display".into(),
        version: "1.0.0".into(),
        author: Some("NeoMind".into()),
        size_constraints: sc(3, 2, 6, 4, 12, 8),
        has_data_source: false,
        max_data_sources: Some(0),
        has_display_config: true,
        has_actions: false,
        has_device_binding: false,
        device_type_filter: vec![],
        config_schema: Some(json!({
            "display": {"type": "object", "properties": {}},
            "config": {
                "type": "object",
                "properties": {
                    "src": {"type": "string", "description": "URL of web page to embed"},
                    "sandbox": {"type": "boolean", "default": true, "description": "Enable iframe sandbox isolation"},
                    "allowFullscreen": {"type": "boolean", "default": true},
                    "allowScripts": {"type": "boolean", "default": true},
                    "allowSameOrigin": {"type": "boolean", "default": false},
                    "allowForms": {"type": "boolean", "default": true},
                    "allowPopups": {"type": "boolean", "default": false},
                    "showHeader": {"type": "boolean", "default": true},
                    "showUrlBar": {"type": "boolean", "default": false},
                    "transparent": {"type": "boolean", "default": false},
                    "borderless": {"type": "boolean", "default": false},
                    "size": {"type": "string", "enum": ["sm", "md", "lg"], "default": "md"}
                },
                "required": ["src"]
            }
        })),
        default_config: Some(json!({"config": {"allowFullscreen": true, "showHeader": true}})),
        variants: None,
        global_name: "web_display".into(),
        export_name: None,
        installed_at: 0,
        source: None,
    };

    // -- Spatial --
    let map_display = ComponentManifest {
        id: "map-display".into(),
        name: json!("Map Display"),
        description: json!("Interactive map with geo-positioned device/metric/command markers"),
        icon: "box".into(),
        category: "spatial".into(),
        version: "1.0.0".into(),
        author: Some("NeoMind".into()),
        size_constraints: sc(4, 3, 6, 4, 12, 12),
        has_data_source: false,
        max_data_sources: Some(10),
        has_display_config: true,
        has_actions: false,
        has_device_binding: false,
        device_type_filter: vec![],
        config_schema: Some(json!({
            "display": {"type": "object", "properties": {}},
            "config": {
                "type": "object",
                "properties": {
                    "center": {
                        "type": "object",
                        "description": "Optional map center coordinates (omit to auto-center to client timezone/locale region offline)",
                        "properties": {
                            "lat": {"type": "number"},
                            "lng": {"type": "number"}
                        },
                        "required": ["lat", "lng"]
                    },
                    "autoRegionMarker": {"type": "boolean", "default": true, "description": "Show default region marker automatically when no explicit bindings/center are provided"},
                    "zoom": {"type": "number", "default": 10, "description": "Initial zoom level (1-18)"},
                    "minZoom": {"type": "number", "default": 2},
                    "maxZoom": {"type": "number", "default": 18},
                    "tileLayer": {"type": "string", "enum": ["osm", "satellite", "dark"], "default": "osm"},
                    "markerColor": {"type": "string", "description": "Default marker color (hex/CSS)"},
                    "showControls": {"type": "boolean", "default": true},
                    "showFullscreen": {"type": "boolean", "default": true},
                    "interactive": {"type": "boolean", "default": true},
                    "size": {"type": "string", "enum": ["sm", "md", "lg"], "default": "md"},
                    "deviceBinding": {"type": "object", "description": "Optional field mapping for geo device data"},
                    "markers": {"type": "array", "description": "Optional static/legacy map markers"},
                    "bindings": {
                        "type": "array",
                        "description": "Markers pinned to the map",
                        "items": {
                            "type": "object",
                            "properties": {
                                "id": {"type": "string"},
                                "type": {"type": "string", "enum": ["device", "metric", "command", "marker"]},
                                "name": {"type": "string"},
                                "dataSource": {"type": "object", "description": "Unified DataSource object (type='device'|'telemetry'|'command')"},
                                "position": {
                                    "description": "{lat, lng} object or 'auto'",
                                    "type": "object",
                                    "properties": {
                                        "lat": {"type": "number"},
                                        "lng": {"type": "number"}
                                    }
                                },
                                "icon": {"type": "string", "enum": ["device", "metric", "command", "marker"]}
                            },
                            "required": ["id", "type", "name", "dataSource"]
                        }
                    }
                }
            }
        })),
        default_config: Some(json!({
            "config": {
                "zoom": 10,
                "tileLayer": "osm",
                "showControls": true,
                "showFullscreen": true,
                "interactive": true,
                "autoRegionMarker": true,
                "bindings": []
            }
        })),
        variants: None,
        global_name: "map_display".into(),
        export_name: None,
        installed_at: 0,
        source: None,
    };

    let video_display = ComponentManifest {
        id: "video-display".into(),
        name: json!("Video Display"),
        description: json!("Display live video stream (RTSP/HLS/WebRTC/MP4)"),
        icon: "box".into(),
        category: "spatial".into(),
        version: "1.0.0".into(),
        author: Some("NeoMind".into()),
        size_constraints: sc(3, 2, 6, 4, 12, 8),
        has_data_source: false,
        max_data_sources: Some(1),
        has_display_config: true,
        has_actions: false,
        has_device_binding: false,
        device_type_filter: vec![],
        config_schema: Some(json!({
            "display": {"type": "object", "properties": {}},
            "config": {
                "type": "object",
                "properties": {
                    "src": {"type": "string", "description": "Video stream URL (https://.../index.m3u8, mp4, etc.)"},
                    "type": {"type": "string", "enum": ["file", "hls", "device-camera"], "default": "hls"},
                    "autoplay": {"type": "boolean", "default": true},
                    "muted": {"type": "boolean", "default": true},
                    "controls": {"type": "boolean", "default": true},
                    "loop": {"type": "boolean", "default": false},
                    "poster": {"type": "string", "description": "Poster thumbnail URL"},
                    "fit": {"type": "string", "enum": ["contain", "cover", "fill"], "default": "contain"},
                    "rounded": {"type": "boolean", "default": true},
                    "showFullscreen": {"type": "boolean", "default": true},
                    "size": {"type": "string", "enum": ["sm", "md", "lg"], "default": "md"}
                },
                "required": ["src"]
            }
        })),
        default_config: Some(json!({
            "config": {
                "type": "hls",
                "autoplay": true,
                "muted": true,
                "controls": true,
                "fit": "contain",
                "showFullscreen": true
            }
        })),
        variants: None,
        global_name: "video_display".into(),
        export_name: None,
        installed_at: 0,
        source: None,
    };

    let custom_layer = ComponentManifest {
        id: "custom-layer".into(),
        name: json!("Custom Layer"),
        description: json!(
            "Floorplan / canvas overlay with positioned device, metric, command, text, and icon bindings"
        ),
        icon: "box".into(),
        category: "spatial".into(),
        version: "1.0.0".into(),
        author: Some("NeoMind".into()),
        size_constraints: sc(3, 3, 6, 4, 12, 8),
        has_data_source: false,
        max_data_sources: Some(20),
        has_display_config: true,
        has_actions: false,
        has_device_binding: false,
        device_type_filter: vec![],
        config_schema: Some(json!({
            "display": {"type": "object", "properties": {}},
            "config": {
                "type": "object",
                "properties": {
                    "backgroundType": {"type": "string", "enum": ["grid", "color", "image", "transparent"], "default": "grid"},
                    "backgroundColor": {"type": "string", "default": "#1e293b", "description": "Canvas background color"},
                    "backgroundImage": {"type": "string", "description": "Floorplan / background image URL (when backgroundType='image')"},
                    "gridSize": {"type": "number", "default": 20, "description": "Snap grid size in pixels"},
                    "interactive": {"type": "boolean", "default": true},
                    "editable": {"type": "boolean", "default": false},
                    "showControls": {"type": "boolean", "default": true},
                    "showFullscreen": {"type": "boolean", "default": true},
                    "size": {"type": "string", "enum": ["sm", "md", "lg"], "default": "md"},
                    "items": {"type": "array", "description": "Optional static/legacy canvas items"},
                    "bindings": {
                        "type": "array",
                        "description": "Positioned items rendered on the canvas (x/y are 0-100 percentage coordinates)",
                        "items": {
                            "type": "object",
                            "properties": {
                                "id": {"type": "string"},
                                "type": {"type": "string", "enum": ["device", "metric", "command", "text", "icon"]},
                                "name": {"type": "string"},
                                "dataSource": {"type": "object", "description": "Unified DataSource object"},
                                "position": {
                                    "description": "{x, y} percentage coordinates (0-100) or 'auto'",
                                    "type": "object",
                                    "properties": {
                                        "x": {"type": "number"},
                                        "y": {"type": "number"}
                                    }
                                },
                                "color": {"type": "string"},
                                "backgroundColor": {"type": "string"},
                                "fontSize": {"type": "string", "enum": ["xs", "sm", "md", "lg"], "default": "sm"}
                            },
                            "required": ["id", "type", "name", "dataSource"]
                        }
                    }
                }
            }
        })),
        default_config: Some(json!({
            "config": {
                "backgroundType": "color",
                "backgroundColor": "#1e293b",
                "gridSize": 20,
                "showControls": true,
                "showFullscreen": true,
                "bindings": []
            }
        })),
        variants: None,
        global_name: "custom_layer".into(),
        export_name: None,
        installed_at: 0,
        source: None,
    };

    // -- Business --
    let agent_monitor_widget = ComponentManifest {
        id: "agent-monitor-widget".into(),
        name: json!("Agent Monitor"),
        description: json!("Live AI Agent status, execution flow, and detail inspector"),
        icon: "box".into(),
        category: "business".into(),
        version: "1.0.0".into(),
        author: Some("NeoMind".into()),
        size_constraints: sc(3, 3, 6, 5, 12, 8),
        has_data_source: true,
        max_data_sources: Some(1),
        has_display_config: false,
        has_actions: false,
        has_device_binding: false,
        device_type_filter: vec![],
        config_schema: Some(json!({
            "data_source": {
                "type": "object",
                "description": "Bind target AI Agent via data_source (NOT config). Discover agent IDs with `neomind agent list`.",
                "properties": {
                    "type": {"type": "string", "enum": ["agent"]},
                    "agentId": {"type": "string", "description": "ID of the AI Agent to monitor"}
                },
                "required": ["type", "agentId"]
            },
            "display": {"type": "object", "properties": {}},
            "config": {"type": "object", "properties": {}}
        })),
        default_config: None,
        variants: None,
        global_name: "agent_monitor_widget".into(),
        export_name: None,
        installed_at: 0,
        source: None,
    };

    let ai_analyst = ComponentManifest {
        id: "ai-analyst".into(),
        name: json!("AI Analyst"),
        description: json!(
            "Interactive AI analyst chat grounded in bound telemetry and extension metrics"
        ),
        icon: "box".into(),
        category: "business".into(),
        version: "1.0.0".into(),
        author: Some("NeoMind".into()),
        size_constraints: sc(3, 3, 4, 5, 12, 8),
        has_data_source: true,
        max_data_sources: Some(10),
        has_display_config: false,
        has_actions: false,
        has_device_binding: false,
        device_type_filter: vec![],
        config_schema: Some(json!({
            "data_source": {
                "type": "array",
                "description": "Optional telemetry / extension-metric DataSource(s) injected as analysis context"
            },
            "display": {"type": "object", "properties": {}},
            "config": {
                "type": "object",
                "properties": {
                    "agentId": {"type": "string", "description": "Bound analyst agent ID"},
                    "modelId": {"type": "string", "description": "Optional LLM backend/model ID (defaults to active backend)"},
                    "modelName": {"type": "string", "description": "Optional display name for the selected model"},
                    "systemPrompt": {"type": "string", "description": "Custom analysis instructions for this analyst widget"},
                    "contextWindowSize": {"type": "integer", "minimum": 1, "maximum": 100, "default": 10, "description": "Number of recent chat turns kept in context"}
                }
            }
        })),
        default_config: Some(json!({
            "config": {
                "contextWindowSize": 10
            }
        })),
        variants: None,
        global_name: "ai_analyst".into(),
        export_name: None,
        installed_at: 0,
        source: None,
    };

    let gauge = ComponentManifest {
        id: "gauge".into(),
        name: json!("Gauge"),
        description: json!("Responsive SVG arc, semi-circle, or ring gauge with threshold zones"),
        icon: "gauge".into(),
        category: "indicators".into(),
        version: "1.0.0".into(),
        author: Some("NeoMind".into()),
        size_constraints: sc(2, 2, 4, 3, 8, 6),
        has_data_source: true,
        max_data_sources: Some(1),
        has_display_config: true,
        has_actions: false,
        has_device_binding: false,
        device_type_filter: vec![],
        config_schema: Some(json!({
            "display": {"type": "object", "properties": {}},
            "config": {
                "type": "object",
                "properties": {
                    "variant": {"type": "string", "enum": ["arc", "semi", "ring"], "default": "arc"},
                    "unit": {"type": "string", "description": "Display unit"},
                    "decimals": {"type": "integer", "description": "Decimal places"},
                    "color": {"type": "string", "description": "Accent color (hex/CSS, e.g. #22c55e)"},
                    "min": {"type": "number", "default": 0},
                    "max": {"type": "number", "default": 100},
                    "warningThreshold": {"type": "number", "default": 70},
                    "dangerThreshold": {"type": "number", "default": 90},
                    "showNeedle": {"type": "boolean", "default": false},
                    "cardStyle": {"type": "string", "enum": ["default", "minimal", "accent"], "default": "default"},
                    "size": {"type": "string", "enum": ["sm", "md", "lg"], "default": "md"}
                }
            }
        })),
        default_config: Some(json!({
            "config": { "variant": "arc", "min": 0, "max": 100, "warningThreshold": 70, "dangerThreshold": 90 }
        })),
        variants: Some(vec!["arc".into(), "semi".into(), "ring".into()]),
        global_name: "gauge".into(),
        export_name: None,
        installed_at: 0,
        source: None,
    };

    let kpi_group = ComponentManifest {
        id: "kpi-group".into(),
        name: json!("KPI Group"),
        description: json!(
            "Multi-metric KPI summary grid displaying 2 to 6 metrics in one aligned card"
        ),
        icon: "layout-grid".into(),
        category: "indicators".into(),
        version: "1.0.0".into(),
        author: Some("NeoMind".into()),
        size_constraints: sc(2, 2, 6, 2, 12, 8),
        has_data_source: true,
        max_data_sources: Some(6),
        has_display_config: true,
        has_actions: false,
        has_device_binding: false,
        device_type_filter: vec![],
        config_schema: Some(json!({
            "display": {"type": "object", "properties": {}},
            "config": {
                "type": "object",
                "properties": {
                    "variant": {"type": "string", "enum": ["default", "divided", "list", "icon", "featured"], "default": "default"},
                    "size": {"type": "string", "enum": ["sm", "md", "lg"], "default": "md"},
                    "columns": {"type": "string", "enum": ["auto", "1", "2", "3", "4"], "default": "auto"},
                    "showTrend": {"type": "boolean", "default": true},
                    "cardStyle": {"type": "string", "enum": ["default", "minimal", "accent"], "default": "default"},
                    "items": {"type": "array", "description": "Optional per-item label/unit/icon/threshold overrides"}
                }
            }
        })),
        default_config: Some(json!({
            "config": { "showTrend": true, "columns": "auto", "variant": "default", "cardStyle": "default" }
        })),
        variants: None,
        global_name: "kpi_group".into(),
        export_name: None,
        installed_at: 0,
        source: None,
    };

    let section_header = ComponentManifest {
        id: "section-header".into(),
        name: json!("Section Header"),
        description: json!("Visual section divider and group heading for organizing dashboards"),
        icon: "heading".into(),
        category: "display".into(),
        version: "1.0.0".into(),
        author: Some("NeoMind".into()),
        size_constraints: sc(2, 1, 12, 1, 12, 2),
        has_data_source: false,
        max_data_sources: Some(1),
        has_display_config: true,
        has_actions: false,
        has_device_binding: false,
        device_type_filter: vec![],
        config_schema: Some(json!({
            "display": {"type": "object", "properties": {}},
            "config": {
                "type": "object",
                "properties": {
                    "variant": {"type": "string", "enum": ["bar", "divider", "banner"], "default": "bar"},
                    "subtitle": {"type": "string"},
                    "icon": {"type": "string"},
                    "accentColor": {"type": "string"},
                    "badgeText": {"type": "string"},
                    "size": {"type": "string", "enum": ["sm", "md", "lg"], "default": "md"}
                }
            }
        })),
        default_config: Some(json!({
            "config": { "variant": "bar" }
        })),
        variants: Some(vec!["bar".into(), "divider".into(), "banner".into()]),
        global_name: "section_header".into(),
        export_name: None,
        installed_at: 0,
        source: None,
    };

    let status_table = ComponentManifest {
        id: "status-table".into(),
        name: json!("Status Table"),
        description: json!(
            "Dense status table for multi-metric monitoring or device fleet overview"
        ),
        icon: "table".into(),
        category: "display".into(),
        version: "1.0.0".into(),
        author: Some("NeoMind".into()),
        size_constraints: sc(3, 2, 6, 4, 12, 8),
        has_data_source: true,
        max_data_sources: Some(20),
        has_display_config: true,
        has_actions: false,
        has_device_binding: false,
        device_type_filter: vec![],
        config_schema: Some(json!({
            "display": {"type": "object", "properties": {}},
            "config": {
                "type": "object",
                "properties": {
                    "tableMode": {"type": "string", "enum": ["metrics", "devices"], "default": "metrics"},
                    "showSparkline": {"type": "boolean", "default": true},
                    "warningThreshold": {"type": "number"},
                    "dangerThreshold": {"type": "number"},
                    "cardStyle": {"type": "string", "enum": ["default", "minimal", "accent"], "default": "default"},
                    "size": {"type": "string", "enum": ["sm", "md", "lg"], "default": "md"}
                }
            }
        })),
        default_config: Some(json!({
            "config": { "tableMode": "metrics", "showSparkline": true }
        })),
        variants: None,
        global_name: "status_table".into(),
        export_name: None,
        installed_at: 0,
        source: None,
    };

    let clock_banner = ComponentManifest {
        id: "clock-banner".into(),
        name: json!("Clock Banner"),
        description: json!(
            "Live digital clock and date banner with optional system/device summary pills"
        ),
        icon: "clock".into(),
        category: "display".into(),
        version: "1.0.0".into(),
        author: Some("NeoMind".into()),
        size_constraints: sc(2, 1, 12, 1, 12, 3),
        has_data_source: false,
        max_data_sources: Some(0),
        has_display_config: true,
        has_actions: false,
        has_device_binding: false,
        device_type_filter: vec![],
        config_schema: Some(json!({
            "display": {"type": "object", "properties": {}},
            "config": {
                "type": "object",
                "properties": {
                    "variant": {"type": "string", "enum": ["default", "centered", "split", "minimal"], "default": "default"},
                    "hourFormat": {"type": "string", "enum": ["24h", "12h"], "default": "24h"},
                    "showSeconds": {"type": "boolean", "default": true},
                    "showDate": {"type": "boolean", "default": true},
                    "showSystemSummary": {"type": "boolean", "default": true},
                    "subtitle": {"type": "string"},
                    "cardStyle": {"type": "string", "enum": ["default", "minimal", "accent"], "default": "default"},
                    "size": {"type": "string", "enum": ["sm", "md", "lg"], "default": "md"}
                }
            }
        })),
        default_config: Some(json!({
            "config": { "hourFormat": "24h", "showSeconds": true, "showDate": true, "showSystemSummary": true }
        })),
        variants: None,
        global_name: "clock_banner".into(),
        export_name: None,
        installed_at: 0,
        source: None,
    };

    let device_card = ComponentManifest {
        id: "device-card".into(),
        name: json!("Device Card"),
        description: json!(
            "All-in-one device card showing online status, key metrics, and quick commands"
        ),
        icon: "cpu".into(),
        category: "business".into(),
        version: "1.0.0".into(),
        author: Some("NeoMind".into()),
        size_constraints: sc(3, 2, 4, 3, 8, 6),
        has_data_source: true,
        max_data_sources: Some(1),
        has_display_config: true,
        has_actions: true,
        has_device_binding: true,
        device_type_filter: vec![],
        config_schema: Some(json!({
            "data_source": {
                "type": "object",
                "description": "Bind a whole device via type='device', id='<device-id>'",
                "properties": {
                    "type": {"type": "string", "enum": ["device"]},
                    "id": {"type": "string", "description": "Device ID"},
                    "sourceId": {"type": "string", "description": "Device ID"}
                },
                "required": ["type", "id"]
            },
            "display": {"type": "object", "properties": {}},
            "config": {
                "type": "object",
                "properties": {
                    "selectedMetrics": {"type": "array", "items": {"type": "string"}, "description": "Subset of metric names to display"},
                    "quickCommands": {"type": "array", "items": {"type": "string"}, "description": "Quick command button names"},
                    "showLastSeen": {"type": "boolean", "default": true},
                    "showMedia": {"type": "boolean", "default": true},
                    "cardStyle": {"type": "string", "enum": ["default", "minimal", "accent"], "default": "default"},
                    "size": {"type": "string", "enum": ["sm", "md", "lg"], "default": "md"}
                }
            }
        })),
        default_config: Some(json!({
            "config": { "showLastSeen": true, "cardStyle": "default" }
        })),
        variants: None,
        global_name: "device_card".into(),
        export_name: None,
        installed_at: 0,
        source: None,
    };

    let alert_feed = ComponentManifest {
        id: "alert-feed".into(),
        name: json!("Alert Feed"),
        description: json!(
            "Live operations feed of system alerts and rule notifications with acknowledge action"
        ),
        icon: "bell".into(),
        category: "business".into(),
        version: "1.0.0".into(),
        author: Some("NeoMind".into()),
        size_constraints: sc(3, 3, 6, 4, 12, 8),
        has_data_source: false,
        max_data_sources: Some(0),
        has_display_config: true,
        has_actions: true,
        has_device_binding: false,
        device_type_filter: vec![],
        config_schema: Some(json!({
            "display": {"type": "object", "properties": {}},
            "config": {
                "type": "object",
                "properties": {
                    "maxItems": {"type": "integer", "default": 10},
                    "severityFilter": {"type": "string", "enum": ["all", "info", "warning", "critical", "emergency"], "default": "all"},
                    "deviceId": {"type": "string"},
                    "activeOnly": {"type": "boolean", "default": true},
                    "cardStyle": {"type": "string", "enum": ["default", "minimal", "accent"], "default": "default"},
                    "size": {"type": "string", "enum": ["sm", "md", "lg"], "default": "md"}
                }
            }
        })),
        default_config: Some(json!({
            "config": { "maxItems": 10, "severityFilter": "all", "activeOnly": true }
        })),
        variants: None,
        global_name: "alert_feed".into(),
        export_name: None,
        installed_at: 0,
        source: None,
    };

    vec![
        value_card,
        counter,
        metric_card,
        led_indicator,
        sparkline,
        progress_bar,
        gauge,
        kpi_group,
        line_chart,
        area_chart,
        bar_chart,
        pie_chart,
        toggle_switch,
        markdown_display,
        image_display,
        image_history,
        web_display,
        section_header,
        status_table,
        clock_banner,
        map_display,
        video_display,
        custom_layer,
        agent_monitor_widget,
        ai_analyst,
        device_card,
        alert_feed,
    ]
}

/// GET `/api/frontend-components/:id/bundle`
///
/// Serve a component's bundle.js file.
/// Public endpoint — allows unauthenticated loading of component bundles.
#[utoipa::path(
    get,
    path = "/api/frontend-components/{id}/bundle",
    tag = "frontend-components",
    params(
        ("id" = String, Path, description = "Component id"),
    ),
    responses(
        (status = 200, description = "Component JS bundle (public so <script> can load it)"),
        (status = 404, description = "Not found"),
    )
)]
pub async fn get_bundle_handler(
    State(state): State<ServerState>,
    Path(id): Path<String>,
) -> Result<Response, ErrorResponse> {
    validate_component_id(&id)?;

    let store = state.frontend_component_store.clone();
    let id_for_path = id.clone();
    let bundle_path = tokio::task::spawn_blocking(move || store.get_bundle_path(&id_for_path))
        .await
        .map_err(|e| ErrorResponse::internal(format!("Task failed: {}", e)))?;

    let bundle_path = bundle_path.ok_or_else(|| {
        ErrorResponse::not_found(format!("Bundle not found for component '{}'", id))
    })?;

    let bytes = tokio::task::spawn_blocking(move || std::fs::read(&bundle_path))
        .await
        .map_err(|e| ErrorResponse::internal(format!("Read task failed: {}", e)))?
        .map_err(|e| ErrorResponse::internal(format!("Failed to read bundle: {}", e)))?;

    Ok(Response::builder()
        .status(200)
        .header("content-type", "application/javascript")
        .header("cache-control", "no-cache")
        .header("x-content-type-options", "nosniff")
        .body(axum::body::Body::from(bytes))
        .unwrap())
}

/// DELETE `/api/frontend-components/:id`
///
/// Uninstall (delete) a community component.
/// Protected endpoint — requires authentication.
#[utoipa::path(
    delete,
    path = "/api/frontend-components/{id}",
    tag = "frontend-components",
    params(
        ("id" = String, Path, description = "Component id"),
    ),
    responses(
        (status = 200, description = "Component uninstalled"),
        (status = 404, description = "Not found"),
    )
)]
pub async fn uninstall_component_handler(
    State(state): State<ServerState>,
    Path(id): Path<String>,
) -> HandlerResult<serde_json::Value> {
    validate_component_id(&id)?;

    // Check component exists
    let store = state.frontend_component_store.clone();
    let exists = tokio::task::spawn_blocking({
        let store = store.clone();
        let id = id.clone();
        move || store.exists(&id)
    })
    .await
    .map_err(|e| ErrorResponse::internal(format!("Task failed: {}", e)))?;

    if !exists {
        return Err(ErrorResponse::not_found(format!(
            "Component '{}' is not installed",
            id
        )));
    }

    // Delete via store
    let id_for_event = id.clone();
    tokio::task::spawn_blocking(move || store.delete(&id))
        .await
        .map_err(|e| ErrorResponse::internal(format!("Delete task failed: {}", e)))?
        .map_err(|e| ErrorResponse::internal(format!("Failed to delete component: {}", e)))?;

    // Publish lifecycle event
    publish_lifecycle_event(&state, &id_for_event, "uninstalled").await;

    tracing::info!(
        component_id = %id_for_event,
        "Component uninstalled"
    );

    ok(json!({
        "component_id": id_for_event,
        "state": "uninstalled"
    }))
}

#[cfg(test)]
mod bundle_validation_tests {
    use super::*;

    fn manifest(global_name: &str) -> ComponentManifest {
        serde_json::from_str(&format!(
            r#"{{"id":"w","name":"W","description":"w","global_name":"{global_name}"}}"#
        ))
        .expect("minimal manifest parses")
    }

    /// The live round-9/11 failure shapes must be REJECTED at install:
    /// a space in global_name, and a bundle whose IIFE only `return`s
    /// (discarded) without assigning the manifest's global.
    #[test]
    fn rejects_illegal_global_name() {
        let err = validate_component_bundle(&manifest("Tomato Clock"), b"var x = 1;")
            .expect_err("space is not a legal identifier");
        assert!(
            err.message.contains("legal JavaScript identifier"),
            "{err:?}"
        );
    }

    #[test]
    fn rejects_discarded_return_bundle() {
        // Round-11 shape: (function(global){ ... return {...}; })() — the
        // return value is discarded and (window) was never passed.
        let bundle = b"(function(global) { return { default: X }; })();";
        let err = validate_component_bundle(&manifest("NeoMindChart"), bundle)
            .expect_err("no global assignment");
        assert!(err.message.contains("never assigns"), "{err:?}");
        assert!(err.message.contains("DISCARDED"), "{err:?}");
    }

    #[test]
    fn accepts_both_documented_formats() {
        // Format A: top-level var (becomes window.Name in a classic script).
        let a = b"var TomatoClock = (function() { return { default: F }; })();";
        assert!(validate_component_bundle(&manifest("TomatoClock"), a).is_ok());
        // Format B: global['Name'] assignment with (window) passed.
        let b = b"(function(global) { global['NeoMindChart'] = { default: F }; })(window);";
        assert!(validate_component_bundle(&manifest("NeoMindChart"), b).is_ok());
        // window.Name direct assignment also counts.
        let c = b"window.Custom = { default: F };";
        assert!(validate_component_bundle(&manifest("Custom"), c).is_ok());
    }

    #[tokio::test]
    async fn market_list_handler_returns_502_on_upstream_error() {
        use tokio::io::AsyncWriteExt;
        use tokio::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            if let Ok((mut sock, _)) = listener.accept().await {
                let _ = sock
                    .write_all(b"HTTP/1.1 500 Internal Server Error\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                    .await;
            }
        });

        struct EnvRestore(Option<String>);
        impl Drop for EnvRestore {
            fn drop(&mut self) {
                match &self.0 {
                    // SAFETY: Test-scoped environment override serialized within the test harness.
                    Some(v) => unsafe { std::env::set_var("NEOMIND_MARKET_URL", v) },
                    // SAFETY: Test-scoped environment override serialized within the test harness.
                    None => unsafe { std::env::remove_var("NEOMIND_MARKET_URL") },
                }
            }
        }
        let _restore = EnvRestore(std::env::var("NEOMIND_MARKET_URL").ok());
        // SAFETY: Test-scoped environment override serialized within the test harness.
        unsafe { std::env::set_var("NEOMIND_MARKET_URL", format!("http://{}", addr)) };

        let state = ServerState::new_for_testing().await;
        let err = market_list_handler(State(state))
            .await
            .expect_err("upstream marketplace failure must return HTTP 502");
        assert_eq!(err.status, axum::http::StatusCode::BAD_GATEWAY);
        assert_eq!(err.code, "BAD_GATEWAY");

        let _ = server.await;
    }

    #[test]
    fn validate_component_id_enforces_strict_charset_and_length() {
        assert!(validate_component_id("my-widget_1").is_ok());
        assert!(validate_component_id("").is_err());
        assert!(validate_component_id(".").is_err());
        assert!(validate_component_id("..").is_err());
        assert!(validate_component_id("../secret").is_err());
        assert!(validate_component_id("foo/bar").is_err());
        assert!(validate_component_id("foo\\bar").is_err());
        assert!(validate_component_id("foo.bar").is_err());
        assert!(validate_component_id("foo bar").is_err());
        assert!(validate_component_id(&"a".repeat(129)).is_err());
        assert!(validate_component_id(&"a".repeat(128)).is_ok());
    }

    #[test]
    fn verify_optional_bundle_sha256_accepts_matching_and_rejects_mismatch() {
        let bytes = b"var Demo = { default: () => null };";
        use sha2::{Digest, Sha256};
        let digest: String = Sha256::digest(bytes)
            .iter()
            .map(|b| format!("{:02x}", b))
            .collect();
        assert!(verify_optional_bundle_sha256("demo", None, bytes).is_ok());
        assert!(verify_optional_bundle_sha256("demo", Some(&digest), bytes).is_ok());
        assert!(verify_optional_bundle_sha256("demo", Some(&digest.to_uppercase()), bytes).is_ok());
        assert!(
            verify_optional_bundle_sha256("demo", Some("0".repeat(64).as_str()), bytes).is_err()
        );
    }

    #[test]
    fn extract_zip_contents_rejects_archives_over_entry_cap() {
        let mut cursor = std::io::Cursor::new(Vec::new());
        {
            let mut zip = zip::ZipWriter::new(&mut cursor);
            let options = zip::write::SimpleFileOptions::default()
                .compression_method(zip::CompressionMethod::Stored);
            for i in 0..=MAX_ZIP_ENTRIES {
                zip.start_file(format!("f{i}.txt"), options).unwrap();
            }
            zip.finish().unwrap();
        }
        let err = extract_zip_contents(cursor.get_ref())
            .expect_err("ZIP with > MAX_ZIP_ENTRIES must be rejected");
        assert!(err.message.contains("too many entries"), "{err:?}");
    }

    #[test]
    fn builtin_component_list_matches_core_catalog_one_to_one() {
        use std::collections::HashSet;

        let core_ids: HashSet<&str> = neomind_core::dashboard::builtin_type_ids()
            .into_iter()
            .collect();
        let list = builtin_component_list();
        let handler_ids: HashSet<&str> = list.iter().map(|c| c.id.as_str()).collect();

        assert_eq!(
            core_ids, handler_ids,
            "BUILTIN_WIDGET_TYPES in neomind-core and builtin_component_list() in neomind-api must stay 1-to-1"
        );
        assert_eq!(
            list.len(),
            core_ids.len(),
            "duplicate built-in component IDs"
        );

        // Spot-check critical complex widget schemas match frontend keys
        let by_id = |id: &str| list.iter().find(|c| c.id == id).unwrap();
        assert!(
            by_id("agent-monitor-widget")
                .config_schema
                .as_ref()
                .unwrap()["data_source"]["properties"]["agentId"]
                .is_object()
        );
        assert!(
            by_id("ai-analyst").config_schema.as_ref().unwrap()["config"]["properties"]
                ["contextWindowSize"]
                .is_object()
        );
        assert!(
            by_id("led-indicator").config_schema.as_ref().unwrap()["config"]["properties"]["rules"]
                .is_object()
        );
        assert!(
            by_id("video-display").config_schema.as_ref().unwrap()["config"]["properties"]["src"]
                .is_object()
        );
        assert!(
            by_id("map-display").config_schema.as_ref().unwrap()["config"]["properties"]
                ["bindings"]
                .is_object()
        );
        assert!(
            by_id("custom-layer").config_schema.as_ref().unwrap()["config"]["properties"]
                ["bindings"]
                .is_object()
        );
    }

    #[test]
    fn builtin_widget_schemas_match_frontend_contracts() {
        let list = builtin_component_list();
        let by_id = |id: &str| list.iter().find(|c| c.id == id).unwrap();
        let cfg_props = |id: &str| {
            by_id(id).config_schema.as_ref().unwrap()["config"]["properties"]
                .as_object()
                .unwrap()
        };
        fn enum_strs(schema: &serde_json::Value) -> Vec<&str> {
            schema["enum"]
                .as_array()
                .unwrap()
                .iter()
                .map(|v| v.as_str().unwrap())
                .collect()
        }

        // No built-in default_config may seed keys into `display` (which historically shadowed `config`).
        for comp in &list {
            if let Some(def) = comp.default_config.as_ref() {
                assert!(
                    def.get("display").is_none(),
                    "built-in '{}' default_config must not populate display: {}",
                    comp.id,
                    def
                );
            }
            let disp_props =
                by_id(&comp.id).config_schema.as_ref().unwrap()["display"]["properties"]
                    .as_object()
                    .unwrap();
            assert!(
                disp_props.is_empty(),
                "built-in '{}' schema should declare properties under config, not display: {:?}",
                comp.id,
                disp_props.keys().collect::<Vec<_>>()
            );
        }

        // Charts: color / colors / TimeSeriesChartCore fields
        assert!(cfg_props("line-chart").contains_key("color"));
        assert!(cfg_props("line-chart").contains_key("yMin"));
        assert!(cfg_props("line-chart").contains_key("showPoints"));
        assert!(cfg_props("line-chart").contains_key("showSummary"));
        assert!(cfg_props("area-chart").contains_key("color"));
        assert!(!cfg_props("area-chart").contains_key("fillArea"));
        assert!(cfg_props("pie-chart").contains_key("colors"));
        assert_eq!(cfg_props("pie-chart")["colors"]["type"], "array");
        assert!(cfg_props("bar-chart").contains_key("unit"));

        // value-card (and aliases)
        let vc = cfg_props("value-card");
        assert!(vc.contains_key("valueColor"));
        assert!(vc.contains_key("iconColor"));
        assert!(vc.contains_key("color"));
        assert!(!vc.contains_key("format"));
        assert!(!vc.contains_key("label"));
        assert!(!enum_strs(&vc["variant"]).contains(&"accent"));
        assert!(enum_strs(&vc["variant"]).contains(&"icon"));
        assert!(enum_strs(&vc["variant"]).contains(&"hero"));

        // led-indicator
        let led = cfg_props("led-indicator");
        assert!(!led.contains_key("color"));
        assert!(!led.contains_key("icon"));
        assert!(!enum_strs(&led["variant"]).contains(&"dot"));

        // progress-bar
        let pb = cfg_props("progress-bar");
        assert_eq!(
            enum_strs(&pb["variant"]),
            vec!["default", "segmented", "icon", "circular"]
        );
        assert!(!pb.contains_key("segments"));
        assert!(!pb.contains_key("showPercentage"));

        // kpi-group
        assert_eq!(
            enum_strs(&cfg_props("kpi-group")["variant"]),
            vec!["default", "divided", "list", "icon", "featured"]
        );
        assert_eq!(
            enum_strs(&cfg_props("kpi-group")["columns"]),
            vec!["auto", "1", "2", "3", "4"]
        );

        // clock-banner
        assert_eq!(
            enum_strs(&cfg_props("clock-banner")["variant"]),
            vec!["default", "centered", "split", "minimal"]
        );

        // web-display, image-history, video-display, map-display, custom-layer, markdown-display
        assert_eq!(cfg_props("web-display")["sandbox"]["type"], "boolean");
        assert_eq!(cfg_props("image-history")["timeRange"]["type"], "number");
        assert!(!cfg_props("image-history").contains_key("showTimestamp"));
        assert_eq!(
            enum_strs(&cfg_props("video-display")["type"]),
            vec!["file", "hls", "device-camera"]
        );
        assert!(!cfg_props("map-display").contains_key("showLayers"));
        assert!(cfg_props("map-display").contains_key("markers"));
        assert!(cfg_props("custom-layer").contains_key("items"));
        assert!(enum_strs(&cfg_props("custom-layer")["backgroundType"]).contains(&"grid"));
        assert!(enum_strs(&cfg_props("markdown-display")["variant"]).contains(&"compact"));
    }
}

//! Remote Instance Management API Handlers
//!
//! REST API endpoints for managing remote NeoMind backend instances.

use axum::{
    extract::{Path, State},
    Json,
};
use serde::Deserialize;
use serde_json::json;

use super::{
    common::{ok, HandlerResult},
    ServerState,
};
use crate::models::ErrorResponse;
use neomind_storage::InstanceRecord;

/// Request to create a remote instance
#[derive(utoipa::ToSchema, Debug, Deserialize)]
pub struct CreateInstanceRequest {
    /// Display name
    pub name: String,
    /// Backend URL (e.g., "http://192.168.1.50:9375")
    pub url: String,
    /// API key for the remote instance
    pub api_key: Option<String>,
}

/// Request to update a remote instance
#[derive(utoipa::ToSchema, Debug, Deserialize)]
pub struct UpdateInstanceRequest {
    /// Display name
    pub name: Option<String>,
    /// Backend URL
    pub url: Option<String>,
    /// API key
    pub api_key: Option<String>,
}

/// List all instances (API keys masked, encrypted keys included)
#[utoipa::path(
    get,
    path = "/api/instances",
    tag = "instances",
    responses(
        (status = 200, description = "Remote NeoMind instances"),
    )
)]
pub async fn list_instances_handler(
    State(state): State<ServerState>,
) -> HandlerResult<serde_json::Value> {
    let instances: Vec<_> = state
        .instance_store
        .load_all()?
        .iter()
        .map(|i| i.for_response())
        .collect();

    ok(json!({
        "instances": instances,
    }))
}

/// Get a single instance by ID (API key masked, encrypted key included)
#[utoipa::path(
    get,
    path = "/api/instances/{id}",
    tag = "instances",
    params(
        ("id" = String, Path, description = "Instance id"),
    ),
    responses(
        (status = 200, description = "One remote instance"),
        (status = 404, description = "Not found"),
    )
)]
pub async fn get_instance_handler(
    State(state): State<ServerState>,
    Path(id): Path<String>,
) -> HandlerResult<serde_json::Value> {
    let instance = state
        .instance_store
        .load_instance(&id)?
        .ok_or_else(|| ErrorResponse::not_found(format!("Instance {}", id)))?;

    ok(json!(instance.for_response()))
}

/// Create a new remote instance
#[utoipa::path(
    post,
    path = "/api/instances",
    tag = "instances",
    request_body = CreateInstanceRequest,
    responses(
        (status = 200, description = "Remote instance registered"),
    )
)]
pub async fn create_instance_handler(
    State(state): State<ServerState>,
    Json(req): Json<CreateInstanceRequest>,
) -> HandlerResult<serde_json::Value> {
    let instance = InstanceRecord::new(req.name, req.url, req.api_key);
    instance.validate().map_err(ErrorResponse::bad_request)?;

    let id = instance.id.clone();
    state.instance_store.save_instance(&instance)?;

    // Load back to get consistent state
    let saved = state
        .instance_store
        .load_instance(&id)?
        .ok_or_else(|| ErrorResponse::internal("Failed to load saved instance"))?;

    ok(json!(saved.for_response()))
}

/// Update an existing instance
#[utoipa::path(
    put,
    path = "/api/instances/{id}",
    tag = "instances",
    params(
        ("id" = String, Path, description = "Instance id"),
    ),
    request_body = UpdateInstanceRequest,
    responses(
        (status = 200, description = "Remote instance updated"),
        (status = 404, description = "Not found"),
    )
)]
pub async fn update_instance_handler(
    State(state): State<ServerState>,
    Path(id): Path<String>,
    Json(req): Json<UpdateInstanceRequest>,
) -> HandlerResult<serde_json::Value> {
    let mut instance = state
        .instance_store
        .load_instance(&id)?
        .ok_or_else(|| ErrorResponse::not_found(format!("Instance {}", id)))?;

    if let Some(name) = req.name {
        instance.name = name;
    }
    let url_changed = if let Some(url) = req.url {
        let changed = url != instance.url;
        instance.url = url;
        changed
    } else {
        false
    };
    if let Some(api_key) = req.api_key {
        if api_key.is_empty() {
            instance.api_key = None;
        } else {
            instance.api_key = Some(api_key);
        }
    } else if url_changed {
        // Never retain a previously stored remote API key when the target URL changes
        // (prevents redirecting stored credentials to an attacker-controlled host).
        instance.api_key = None;
    }

    instance.validate().map_err(ErrorResponse::bad_request)?;

    state.instance_store.save_instance(&instance)?;

    ok(json!(instance.for_response()))
}

/// Delete an instance
#[utoipa::path(
    delete,
    path = "/api/instances/{id}",
    tag = "instances",
    params(
        ("id" = String, Path, description = "Instance id"),
    ),
    responses(
        (status = 200, description = "Remote instance deleted"),
        (status = 404, description = "Not found"),
    )
)]
pub async fn delete_instance_handler(
    State(state): State<ServerState>,
    Path(id): Path<String>,
) -> HandlerResult<serde_json::Value> {
    state.instance_store.delete_instance(&id).map_err(|e| {
        if e.to_string().contains("Cannot delete") {
            ErrorResponse::bad_request(e.to_string())
        } else {
            ErrorResponse::from(e)
        }
    })?;

    ok(json!({"deleted": true}))
}

/// Test connectivity to a remote instance (health check proxy)
#[utoipa::path(
    post,
    path = "/api/instances/{id}/test",
    tag = "instances",
    params(
        ("id" = String, Path, description = "Instance id"),
    ),
    responses(
        (status = 200, description = "Reachability test of a remote instance"),
        (status = 404, description = "Not found"),
    )
)]
pub async fn test_instance_handler(
    State(state): State<ServerState>,
    Path(id): Path<String>,
) -> HandlerResult<serde_json::Value> {
    let instance = state
        .instance_store
        .load_instance(&id)?
        .ok_or_else(|| ErrorResponse::not_found(format!("Instance {}", id)))?;

    let health_url = format!("{}/api/health", instance.url.trim_end_matches('/'));

    // SSRF protection: parse URL, enforce http(s) scheme, resolve host IPs, and reject
    // loopback / link-local / cloud-metadata / unspecified / multicast destinations
    // (cannot be bypassed by 127.0.0.2, [::ffff:127.0.0.1], DNS rebinding, or 302 redirects).
    let parsed_url = reqwest::Url::parse(&health_url)
        .map_err(|e| ErrorResponse::bad_request(format!("Invalid instance URL: {e}")))?;
    if !matches!(parsed_url.scheme(), "http" | "https") {
        return Err(ErrorResponse::bad_request(
            "Instance URL must use http:// or https://",
        ));
    }
    let host = parsed_url
        .host_str()
        .ok_or_else(|| ErrorResponse::bad_request("Instance URL missing host"))?;
    let host_unbracketed = host.trim_start_matches('[').trim_end_matches(']');
    let port = parsed_url.port_or_known_default().unwrap_or(80);
    let resolved_addrs: Vec<std::net::SocketAddr> =
        tokio::net::lookup_host((host_unbracketed, port))
            .await
            .map_err(|e| {
                ErrorResponse::bad_request(format!(
                    "Failed to resolve instance host '{host_unbracketed}': {e}"
                ))
            })?
            .collect();
    if resolved_addrs.is_empty() {
        return Err(ErrorResponse::bad_request(format!(
            "Instance host '{host_unbracketed}' resolved to no addresses"
        )));
    }
    let is_blocked_ip = |ip: std::net::IpAddr| -> bool {
        match ip {
            std::net::IpAddr::V4(v4) => {
                v4.is_loopback()
                    || v4.is_link_local()
                    || v4.is_unspecified()
                    || v4.is_multicast()
                    || v4.is_broadcast()
            }
            std::net::IpAddr::V6(v6) => {
                if let Some(v4) = v6.to_ipv4_mapped() {
                    v4.is_loopback()
                        || v4.is_link_local()
                        || v4.is_unspecified()
                        || v4.is_multicast()
                        || v4.is_broadcast()
                } else {
                    v6.is_loopback()
                        || v6.is_unspecified()
                        || v6.is_multicast()
                        || (v6.segments()[0] & 0xffc0) == 0xfe80
                }
            }
        }
    };
    for addr in &resolved_addrs {
        if is_blocked_ip(addr.ip()) {
            return Err(ErrorResponse::bad_request(format!(
                "Instance URL resolves to a blocked address ({}). Use the local API for localhost instances.",
                addr.ip()
            )));
        }
    }

    let start = std::time::Instant::now();
    let mut client_builder = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(10))
        .redirect(reqwest::redirect::Policy::none());
    if host_unbracketed.parse::<std::net::IpAddr>().is_err() {
        client_builder = client_builder.resolve_to_addrs(host_unbracketed, &resolved_addrs);
    }
    let client = client_builder
        .build()
        .map_err(|e| ErrorResponse::internal(format!("HTTP client error: {}", e)))?;

    let mut request = client.get(&health_url);
    if let Some(ref api_key) = instance.api_key {
        request = request.header("X-API-Key", api_key);
    }

    let result = request.send().await;
    let latency_ms = start.elapsed().as_millis() as u64;

    match result {
        Ok(resp) if resp.status().is_success() => {
            let _ = state.instance_store.update_status(&id, "online");
            ok(json!({
                "latency_ms": latency_ms,
                "status": "online",
            }))
        }
        Ok(resp) => {
            let status = resp.status().as_u16();
            let _ = state.instance_store.update_status(&id, "offline");
            Err(ErrorResponse::new(
                "INSTANCE_UNREACHABLE",
                format!("Instance health check failed: HTTP {}", status),
                axum::http::StatusCode::BAD_GATEWAY,
            )
            .with_hint("Verify the instance URL, API key, and remote server health."))
        }
        Err(e) => {
            let _ = state.instance_store.update_status(&id, "offline");
            Err(ErrorResponse::new(
                "INSTANCE_UNREACHABLE",
                format!("Instance connection failed: {}", e),
                axum::http::StatusCode::BAD_GATEWAY,
            )
            .with_hint("Verify the instance URL and that the remote NeoMind server is reachable."))
        }
    }
}

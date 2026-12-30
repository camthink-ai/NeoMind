//! Application router configuration.

use axum::{
    Router,
    extract::DefaultBodyLimit,
    http::{HeaderValue, header},
    middleware,
    routing::{any, delete, get, post, put},
};

use super::assets;
use super::middleware::rate_limit_middleware;
use super::types::MAX_EXTENSION_UPLOAD_SIZE;
use super::types::MAX_REQUEST_BODY_SIZE;
use super::types::ServerState;
use crate::auth::hybrid_auth_middleware;
use crate::auth_users::jwt_auth_middleware;

/// Read-only `POST` endpoints that remain permitted for `UserRole::Viewer` accounts.
fn is_viewer_read_only_post(path: &str) -> bool {
    matches!(
        path,
        "/api/rules/validate"
            | "/api/rules/explain"
            | "/api/telemetry/query"
            | "/api/devices/current-batch"
            | "/api/auth/logout"
            | "/api/auth/refresh"
            | "/api/agents/plan-preview"
            | "/api/agents/validate-cron"
            | "/api/agents/validate-llm"
            | "/api/skills/match"
            | "/api/skills/validate"
            | "/api/mentions/resolve"
            | "/api/config/validate"
    ) || (path.starts_with("/api/agents/") && path.ends_with("/executions/details"))
}

/// Block `UserRole::Viewer` from mutating or actuating resources across `protected_routes`
/// (`POST`/`PUT`/`PATCH`/`DELETE`), while still allowing explicitly read-only `POST` query
/// and validation endpoints.
async fn reject_viewer_mutations(
    req: axum::extract::Request,
    next: middleware::Next,
) -> axum::response::Response {
    use axum::response::IntoResponse;
    let is_viewer = req
        .extensions()
        .get::<crate::auth_users::SessionInfo>()
        .is_some_and(|u| u.role == crate::auth_users::UserRole::Viewer);
    if is_viewer {
        let method = req.method();
        let path = req.uri().path();
        let is_read_only_post =
            *method == axum::http::Method::POST && is_viewer_read_only_post(path);
        let is_mutation = matches!(
            *method,
            axum::http::Method::PUT | axum::http::Method::DELETE | axum::http::Method::PATCH
        ) || (*method == axum::http::Method::POST && !is_read_only_post);
        if is_mutation {
            return crate::models::ErrorResponse::forbidden(
                "Viewer accounts have read-only access",
            )
            .into_response();
        }
    }
    next.run(req).await
}

/// Require `UserRole::Admin` on high-privilege routes.
/// Must run AFTER `hybrid_auth_middleware` (or `jwt_auth_middleware`) so `SessionInfo`
/// is present in request extensions. Fails closed with 403 Forbidden if absent or non-Admin.
async fn require_admin_middleware(
    req: axum::extract::Request,
    next: middleware::Next,
) -> axum::response::Response {
    use axum::response::IntoResponse;
    let is_admin = req
        .extensions()
        .get::<crate::auth_users::SessionInfo>()
        .is_some_and(|u| u.role == crate::auth_users::UserRole::Admin);
    if !is_admin {
        return crate::models::ErrorResponse::forbidden(
            "Administrator privileges are required for this operation",
        )
        .into_response();
    }
    next.run(req).await
}

/// Create the application router.
pub async fn create_router() -> Router {
    create_router_with_state(ServerState::new().await)
}

/// Create the application router with a specific state.
pub fn create_router_with_state(state: ServerState) -> Router {
    use crate::handlers::{
        agents, auth as auth_handlers, auth_users, automations, basic, capabilities, chat_files,
        config, dashboards, data, data_push, devices, events, extension_stream, extensions,
        frontend_components, im_bridges, images, instances, llm_backends, logs, memory,
        message_channels, messages, mqtt, onboarding, operations, rules, sessions, settings, setup,
        skills, stats, suggestions, system, tools,
    };

    // Public routes (no authentication required)
    // SECURITY: Only truly safe endpoints belong here.
    // - Health checks, auth, setup, and static metadata are safe.
    // - Device telemetry, data sources, and write operations MUST be in protected_routes.
    let public_routes = Router::new()
        // API reference index — the route table the CLI help promises.
        // Hand-maintained table lives in handlers/api_docs.rs; a drift test
        // fails CI when the router and the table disagree.
        .route("/api/docs", get(crate::handlers::api_docs::docs_handler))
        .route(
            "/api/docs/routes.json",
            get(crate::handlers::api_docs::routes_json_handler),
        )
        .route(
            "/api/docs/openapi.json",
            get(crate::handlers::openapi::openapi_json_handler),
        )
        .route("/api/docs/*rest", get(crate::handlers::api_docs::docs_404))
        // Health check endpoints
        .route("/api/health", get(basic::health_handler))
        .route("/api/health/status", get(basic::health_status_handler))
        .route("/api/health/live", get(basic::liveness_handler))
        .route("/api/health/ready", get(basic::readiness_handler))
        .route("/api/system/network-info", get(basic::network_info_handler))
        // Auth status (public - shows if auth is enabled)
        .route("/api/auth/status", get(auth_handlers::auth_status_handler))
        // Auth verification (public route - validates credentials internally)
        .route("/api/auth/verify", get(auth_users::get_auth_status_handler))
        // User authentication (public - login and register)
        .route("/api/auth/login", post(auth_users::login_handler))
        .route("/api/auth/register", post(auth_users::register_handler))
        // Setup endpoints (public - only available when no users exist)
        .route("/api/setup/status", get(setup::setup_status_handler))
        // Prometheus-format process metrics: counters only, no secrets —
        // same exposure class as the health checks so scrapers need no auth.
        .route("/api/metrics", get(basic::metrics_handler))
        .route(
            "/api/setup/initialize",
            post(setup::initialize_admin_handler),
        )
        .route("/api/setup/complete", post(setup::complete_setup_handler))
        .route(
            "/api/setup/llm-config",
            post(setup::save_llm_config_handler),
        )
        // LLM Backend Types API (public - static metadata schemas only)
        .route(
            "/api/llm-backends/types",
            get(llm_backends::list_backend_types_handler),
        )
        .route(
            "/api/llm-backends/types/:type/schema",
            get(llm_backends::get_backend_schema_handler),
        )
        // Messages Channel Types API (public - static metadata schemas only)
        .route(
            "/api/messages/channels/types",
            get(message_channels::list_channel_types_handler),
        )
        .route(
            "/api/messages/channels/types/:type/schema",
            get(message_channels::get_channel_type_schema_handler),
        )
        // Extensions API (public - static metadata only)
        .route("/api/extensions", get(extensions::list_extensions_handler))
        .route(
            "/api/extensions/types",
            get(extensions::list_extension_types_handler),
        )
        // Dashboard Components API (must come before :id routes to avoid route conflicts)
        .route(
            "/api/extensions/dashboard-components",
            get(extensions::get_all_dashboard_components_handler),
        )
        .route(
            "/api/extensions/pages",
            get(extensions::get_extension_pages_handler),
        )
        .route(
            "/api/extensions/capabilities",
            get(extensions::list_extension_capabilities_handler),
        )
        // Must precede `/api/extensions/:id` so `commands` is not an id.
        .route(
            "/api/extensions/commands/search",
            get(extensions::search_extension_commands_handler),
        )
        // Capability API (public - static metadata)
        .route(
            "/api/capabilities",
            get(capabilities::list_capabilities_handler),
        )
        .route(
            "/api/capabilities/:name",
            get(capabilities::get_capability_handler),
        )
        // Image static files (public — URLs contain device_id + timestamp, effectively
        // unguessable; dashboard itself requires login; <img> can't authenticate cross-origin)
        .route("/api/images/*path", get(images::get_image_handler))
        // Tools API (public - static metadata)
        .route("/api/tools", get(tools::list_tools_handler))
        .route("/api/tools/:name", get(tools::get_tool_handler))
        // Extension read-only routes (metadata, health, assets)
        .route(
            "/api/extensions/:id",
            get(extensions::get_extension_handler),
        )
        .route(
            "/api/extensions/:id/health",
            get(extensions::extension_health_handler),
        )
        .route(
            "/api/extensions/:id/commands",
            get(extensions::list_extension_commands_handler),
        )
        .route(
            "/api/extensions/:id/components",
            get(extensions::get_extension_components_handler),
        )
        .route(
            "/api/extensions/:id/assets/*asset_path",
            get(extensions::serve_extension_asset_handler),
        )
        .route(
            "/api/extensions/:id/event-subscriptions",
            get(extensions::get_event_subscriptions_handler),
        )
        .route(
            "/api/extensions/:id/stream/capability",
            get(extension_stream::get_stream_capability_handler),
        )
        .route(
            "/api/extensions/:id/stream/sessions",
            get(extension_stream::list_stream_sessions_handler),
        )
        // Suggestions API (public - input hints for UI)
        .route(
            "/api/suggestions",
            get(suggestions::get_suggestions_handler),
        )
        .route(
            "/api/suggestions/categories",
            get(suggestions::get_suggestions_categories_handler),
        )
        // Device Types Cloud API (public - read-only for browsing cloud repository)
        .route(
            "/api/device-types/cloud/list",
            get(devices::list_cloud_device_types_handler),
        )
        // Extension Marketplace API (public - read-only for browsing marketplace)
        .route(
            "/api/extensions/market/list",
            get(extensions::list_marketplace_extensions_handler),
        )
        .route(
            "/api/extensions/market/:id",
            get(extensions::get_marketplace_extension_handler),
        )
        .route(
            "/api/extensions/market/:id/readme",
            get(extensions::get_marketplace_extension_readme_handler),
        )
        .route(
            "/api/extensions/market/updates",
            get(extensions::check_marketplace_updates_handler),
        )
        // Share API (public - access shared dashboards without auth)
        .route(
            "/api/share/:token",
            get(dashboards::get_shared_dashboard_handler),
        )
        .route(
            "/api/share/:token/snapshot",
            get(crate::handlers::dashboard_snapshot::get_shared_dashboard_snapshot_handler),
        )
        .route(
            "/api/share/:token/proxy/*path",
            any(dashboards::share_proxy_handler),
        )
        // Frontend Component Marketplace API (public - read-only for browsing marketplace)
        .route(
            "/api/frontend-components/market/list",
            get(frontend_components::market_list_handler),
        )
        // Frontend Component Bundle Serving (public - allows unauthenticated loading)
        .route(
            "/api/frontend-components/:id/bundle",
            get(frontend_components::get_bundle_handler),
        )
        // Webhook POST endpoints — moved to a rate-limited block below (out of
        // public_routes). Reason: these accept untrusted payloads from arbitrary
        // devices (JWT isn't viable for MCUs), so they MUST sit behind
        // `rate_limit_middleware` to prevent flooding. Per-device tokens, adapter
        // API keys, and IP allowlists are enforced inside the handler/adapter.
        // The read-only `webhook-url` GET lives in protected_routes (admin lookup).
        // Onboarding API (public - read-only setup status; dismiss/reset require auth)
        .route(
            "/api/onboarding/status",
            get(onboarding::get_onboarding_status_handler),
        );

    // JWT protected routes (require JWT token authentication)
    let jwt_routes = Router::new()
        // User info and session management
        .route("/api/auth/me", get(auth_users::get_current_user_handler))
        .route("/api/auth/logout", post(auth_users::logout_handler))
        .route(
            "/api/auth/change-password",
            post(auth_users::change_password_handler),
        )
        // Apply hybrid authentication middleware (supports both JWT tokens and API keys)
        .route_layer(axum::middleware::from_fn_with_state(
            state.clone(),
            hybrid_auth_middleware,
        ));

    // WebSocket routes - authentication handled in handler
    // Event WebSocket uses message-based auth (more secure than URL parameter)
    // Chat WebSocket and SSE use ?token= parameter for compatibility
    let websocket_routes = Router::new()
        // Event streaming WebSocket/SSE
        .route("/api/events/ws", get(events::event_websocket_handler))
        .route("/api/events/stream", get(events::event_stream_handler))
        // Chat WebSocket (JWT via ?token= parameter)
        .route("/api/chat", get(sessions::ws_chat_handler))
        // Extension streaming WebSocket (generic streaming support)
        .route(
            "/api/extensions/:id/stream",
            get(extension_stream::extension_stream_ws),
        )
        // Apply only rate limiting (no auth middleware - handled in handlers)
        .route_layer(axum::middleware::from_fn_with_state(
            state.clone(),
            rate_limit_middleware,
        ));

    // Webhook POST routes — devices can't carry JWT, so these stay unauthenticated
    // at the middleware level, but MUST sit behind `rate_limit_middleware` to
    // prevent flooding. Stronger controls (per-device token, adapter API key, IP
    // allowlist, per-IP discovery throttle) are enforced inside the handler.
    // Auth model: when user auth is disabled (closed LAN edge deployments), this
    // rate limit is the only top-level defense — tune `RateLimiter` accordingly.
    let webhook_routes = Router::new()
        .route("/api/devices/:id/webhook", post(devices::webhook_handler))
        .route(
            "/api/devices/webhook",
            post(devices::webhook_generic_handler),
        )
        // Webhook body limit: 8MB accommodates a 1080p JPEG frame (typical
        // 300KB-1MB) plus JSON envelope and multipart framing overhead. 4K
        // single-frame raw uploads exceed this — devices shooting 4K should
        // downscale first or use chunked upload (not yet implemented). The
        // previous 16MB limit caused excessive memory amplification under
        // concurrent uploads (~80MB peak per request, see webhook handler).
        .layer(DefaultBodyLimit::max(8 * 1024 * 1024))
        .route_layer(axum::middleware::from_fn_with_state(
            state.clone(),
            crate::server::middleware::webhook_rate_limit_middleware,
        ));

    // Protected routes (require API key or JWT via Authorization header)
    // SECURITY: Sensitive data and all write operations require authentication.
    let protected_routes = Router::new()
        // === Telemetry & Data (moved from public for security) ===
        .route("/api/telemetry", get(data::query_telemetry_handler))
        .route(
            "/api/telemetry/stats",
            get(devices::get_telemetry_stats_handler),
        )
        .route(
            "/api/data/sources",
            get(data::list_all_data_sources_handler),
        )
        .route("/api/stats/system", get(stats::get_system_stats_handler))
        .route(
            "/api/stats/systemone",
            get(stats::get_systemone_stats_handler),
        )
        // Data-directory footprint — recomputed only on explicit request
        // (the walk is too expensive for the polling path).
        .route(
            "/api/stats/data-dir/refresh",
            post(stats::refresh_data_dir_usage_handler),
        )
        // Onboarding mutations (moved from public - require auth + non-Viewer)
        .route(
            "/api/onboarding/dismiss",
            post(onboarding::dismiss_onboarding_handler),
        )
        .route(
            "/api/onboarding/reset",
            post(onboarding::reset_onboarding_handler),
        )
        // Webhook URL lookup — admin/UI helper, not for devices. Moved here from
        // public_routes to stop leaking device existence (404 vs 200) and the
        // configured NEOMIND_SERVER_URL to unauthenticated callers.
        .route(
            "/api/devices/:id/webhook-url",
            get(devices::get_webhook_url_handler),
        )
        // === LLM Backends (moved from public - expose config/keys) ===
        .route(
            "/api/llm-backends",
            get(llm_backends::list_backends_handler),
        )
        .route(
            "/api/llm-backends/:id",
            get(llm_backends::get_backend_handler),
        )
        .route(
            "/api/llm-backends/stats",
            get(llm_backends::get_backend_stats_handler),
        )
        .route(
            "/api/llm-backends/model-capabilities",
            get(llm_backends::lookup_model_capabilities_handler),
        )
        // === Messages Channels (moved from public - expose config) ===
        .route(
            "/api/messages/channels",
            get(message_channels::list_channels_handler),
        )
        .route(
            "/api/messages/channels/:name",
            get(message_channels::get_channel_handler),
        )
        .route(
            "/api/messages/channels/stats",
            get(message_channels::get_channel_stats_handler),
        )
        // === Skills (moved from public - expose skill configs) ===
        .route("/api/skills", get(skills::list_skills_handler))
        .route("/api/skills/match", post(skills::match_skills_handler))
        .route("/api/skills/validate", post(skills::validate_skill_handler))
        .route("/api/skills/:id", get(skills::get_skill_handler))
        // === Extension runtime read & invocation operations ===
        .route(
            "/api/extensions/:id/descriptor",
            get(extensions::get_extension_descriptor_handler),
        )
        .route(
            "/api/extensions/:id/data-sources",
            get(extensions::list_extension_data_sources_handler),
        )
        .route(
            "/api/extensions/:id/metrics/:metric/data",
            get(extensions::query_extension_metric_data_handler),
        )
        .route(
            "/api/extensions/:id/push-metrics",
            post(extensions::push_extension_metrics_handler),
        )
        .route(
            "/api/extensions/:id/command",
            post(extensions::execute_extension_command_handler),
        )
        .route(
            "/api/extensions/:id/invoke",
            post(extensions::invoke_extension_handler),
        )
        // === Event publishing (requires auth) ===
        .route("/api/events", post(events::publish_event_handler))
        // Session management
        .route("/api/sessions", post(sessions::create_session_handler))
        .route("/api/sessions", get(sessions::list_sessions_handler))
        .route(
            "/api/sessions/pending",
            get(sessions::list_pending_sessions_handler),
        )
        .route(
            "/api/sessions/cleanup",
            post(sessions::cleanup_sessions_handler),
        )
        .route("/api/sessions/:id", get(sessions::get_session_handler))
        .route(
            "/api/sessions/:id/history",
            get(sessions::get_session_history_handler),
        )
        .route("/api/sessions/:id", put(sessions::update_session_handler))
        .route(
            "/api/sessions/:id/memory-toggle",
            put(sessions::toggle_memory_handler),
        )
        .route(
            "/api/sessions/:id",
            delete(sessions::delete_session_handler),
        )
        .route(
            "/api/sessions/:id/compact",
            post(sessions::compact_session_handler),
        )
        .route(
            "/api/sessions/:id/clear",
            post(sessions::clear_session_history_handler),
        )
        .route("/api/sessions/:id/chat", post(sessions::chat_handler))
        // @-mention search + reference preflight (1.3 iter C)
        .route(
            "/api/mentions/search",
            get(crate::handlers::mentions::search_mentions_handler),
        )
        .route(
            "/api/mentions/resolve",
            post(crate::handlers::mentions::resolve_mentions_handler),
        )
        // P0.3: Pending stream state management (for recovery after disconnection)
        .route(
            "/api/sessions/:id/pending",
            get(sessions::get_pending_stream_handler),
        )
        .route(
            "/api/sessions/:id/pending",
            delete(sessions::clear_pending_stream_handler),
        )
        // P2-2: Persistent operation ledger query endpoints
        .route(
            "/api/v1/operations",
            get(operations::list_operations_handler),
        )
        .route(
            "/api/v1/operations/:id",
            get(operations::get_operation_handler),
        )
        .route("/api/operations", get(operations::list_operations_handler))
        .route(
            "/api/operations/:id",
            get(operations::get_operation_handler),
        )
        // Devices API (BLE provisioning requires Admin below)
        .route("/api/devices", get(devices::list_devices_handler))
        .route("/api/devices", post(devices::add_device_handler))
        .route("/api/devices/:id", get(devices::get_device_handler))
        .route("/api/devices/:id", put(devices::update_device_handler))
        .route("/api/devices/:id", delete(devices::delete_device_handler))
        .route(
            "/api/devices/:id/current",
            get(devices::get_device_current_handler),
        )
        .route(
            "/api/devices/current-batch",
            post(devices::get_devices_current_batch_handler),
        )
        .route(
            "/api/devices/:id/command/:command",
            post(devices::send_command_handler),
        )
        .route(
            "/api/devices/:id/telemetry",
            get(devices::get_device_telemetry_handler),
        )
        .route(
            "/api/devices/:id/metrics",
            post(devices::write_metric_handler),
        )
        .route(
            "/api/devices/:id/telemetry/summary",
            get(devices::get_device_telemetry_summary_handler),
        )
        .route(
            "/api/devices/:id/commands",
            get(devices::get_device_command_history_handler),
        )
        // Device Types API
        .route("/api/device-types", get(devices::list_device_types_handler))
        .route(
            "/api/device-types/:id",
            get(devices::get_device_type_handler),
        )
        .route(
            "/api/device-types",
            post(devices::register_device_type_handler),
        )
        .route(
            "/api/device-types",
            put(devices::validate_device_type_handler),
        )
        .route(
            "/api/device-types/:id",
            delete(devices::delete_device_type_handler),
        )
        // MDL Generation API (cloud device-type import requires Admin below)
        .route(
            "/api/devices/generate-mdl",
            post(devices::generate_mdl_handler),
        )
        // Draft Devices API - auto-onboarding
        .route("/api/devices/drafts", get(devices::list_draft_devices))
        .route(
            "/api/devices/drafts/:device_id",
            get(devices::get_draft_device),
        )
        .route(
            "/api/devices/drafts/:device_id",
            put(devices::update_draft_device),
        )
        .route(
            "/api/devices/drafts/:device_id/approve",
            post(devices::approve_draft_device),
        )
        .route(
            "/api/devices/drafts/:device_id/confirm-association",
            post(devices::confirm_association_draft),
        )
        .route(
            "/api/devices/drafts/:device_id/reject",
            post(devices::reject_draft_device),
        )
        .route(
            "/api/devices/drafts/:device_id/analyze",
            post(devices::trigger_draft_analysis),
        )
        .route(
            "/api/devices/drafts/:device_id/enhance",
            post(devices::enhance_draft_with_llm),
        )
        .route(
            "/api/devices/drafts/:device_id/suggest-types",
            get(devices::suggest_device_types),
        )
        .route(
            "/api/devices/drafts/cleanup",
            post(devices::cleanup_draft_devices),
        )
        .route(
            "/api/devices/drafts/type-signatures",
            get(devices::get_type_signatures),
        )
        .route(
            "/api/devices/drafts/config",
            get(devices::get_onboard_config),
        )
        .route(
            "/api/devices/drafts/config",
            put(devices::update_onboard_config),
        )
        .route(
            "/api/devices/drafts/upload",
            post(devices::upload_device_data),
        )
        // Rules API - specific routes first, then parameterized routes
        .route("/api/rules", get(rules::list_rules_handler))
        .route("/api/rules", post(rules::create_rule_handler))
        .route("/api/rules/export", get(rules::export_rules_handler))
        .route("/api/rules/import", post(rules::import_rules_handler))
        .route("/api/rules/resources", get(rules::get_resources_handler))
        .route("/api/rules/validate", post(rules::validate_rule_handler))
        .route("/api/rules/:id", get(rules::get_rule_handler))
        .route("/api/rules/:id", put(rules::update_rule_handler))
        .route("/api/rules/:id", delete(rules::delete_rule_handler))
        .route(
            "/api/rules/:id/enable",
            post(rules::set_rule_status_handler),
        )
        .route("/api/rules/:id/test", post(rules::test_rule_handler))
        .route("/api/rules/:id/trigger", post(rules::trigger_rule_handler))
        .route(
            "/api/rules/:id/history",
            get(rules::get_rule_history_handler),
        )
        .route(
            "/api/rules/:id/explain",
            get(rules::get_rule_explain_handler),
        )
        // Messages API
        .route("/api/messages", get(messages::list_messages_handler))
        .route("/api/messages", post(messages::create_message_handler))
        .route("/api/messages/stats", get(messages::message_stats_handler))
        .route("/api/messages/cleanup", post(messages::cleanup_handler))
        .route(
            "/api/messages/acknowledge",
            post(messages::bulk_acknowledge_handler),
        )
        .route(
            "/api/messages/resolve",
            post(messages::bulk_resolve_handler),
        )
        .route("/api/messages/delete", post(messages::bulk_delete_handler))
        .route("/api/messages/:id", get(messages::get_message_handler))
        .route(
            "/api/messages/:id",
            delete(messages::delete_message_handler),
        )
        .route(
            "/api/messages/:id/chain",
            get(messages::get_message_chain_handler),
        )
        .route(
            "/api/messages/:id/false-positive",
            post(messages::mark_message_false_positive_handler),
        )
        .route(
            "/api/messages/:id/acknowledge",
            post(messages::acknowledge_message_handler),
        )
        .route(
            "/api/messages/:id/resolve",
            post(messages::resolve_message_handler),
        )
        .route(
            "/api/messages/:id/archive",
            post(messages::archive_message_handler),
        )
        // Messages Channels API (write operations - protected)
        .route(
            "/api/messages/channels",
            post(message_channels::create_channel_handler),
        )
        .route(
            "/api/messages/channels/:name",
            delete(message_channels::delete_channel_handler),
        )
        .route(
            "/api/messages/channels/:name",
            put(message_channels::update_channel_handler),
        )
        .route(
            "/api/messages/channels/:name/test",
            post(message_channels::test_channel_handler),
        )
        // Data Push API (read-only; mutations & test require Admin below)
        .route("/api/data-push", get(data_push::list_push_targets_handler))
        .route(
            "/api/data-push/stats",
            get(data_push::get_push_stats_handler),
        )
        .route(
            "/api/data-push/:id",
            get(data_push::get_push_target_handler),
        )
        .route(
            "/api/data-push/:id/logs",
            get(data_push::list_delivery_logs_handler),
        )
        // Message Channel Recipients API
        .route(
            "/api/messages/channels/:name/recipients",
            get(message_channels::list_recipients_handler),
        )
        .route(
            "/api/messages/channels/:name/recipients",
            post(message_channels::add_recipient_handler),
        )
        .route(
            "/api/messages/channels/:name/recipients/:email",
            delete(message_channels::remove_recipient_handler),
        )
        // Message Channel Filter API
        .route(
            "/api/messages/channels/:name/filter",
            get(message_channels::get_channel_filter_handler),
        )
        .route(
            "/api/messages/channels/:name/filter",
            put(message_channels::update_channel_filter_handler),
        )
        // Message Channel Toggle Enabled
        .route(
            "/api/messages/channels/:name/enabled",
            put(message_channels::toggle_enabled_handler),
        )
        // LLM Generation & System One Decision status API (one-shot, no session).
        // POST /api/llm/decision and /api/llm/decision/batch live in `decision_post_routes`
        // below with larger body limits matching their multi-image caps.
        .route("/api/llm/generate", post(settings::llm_generate_handler))
        .route(
            "/api/llm/decision/status",
            get(llm_backends::decision_status_handler),
        )
        // Global Timezone Settings API (read-only; mutations require Admin below)
        .route("/api/settings/timezone", get(settings::get_timezone))
        .route("/api/settings/timezones", get(settings::list_timezones))
        // Retention Configuration API (read-only; mutations require Admin below)
        .route(
            "/api/settings/retention",
            get(settings::get_retention_config),
        )
        // Backup schedule (read-only; mutations require Admin below)
        .route(
            "/api/settings/backup-config",
            get(settings::get_backup_config),
        )
        .route("/api/settings/agent", get(settings::get_agent_defaults))
        .route("/api/settings/device", get(settings::get_device_defaults))
        // Unified Automations API
        .route(
            "/api/automations",
            get(automations::list_automations_handler),
        )
        .route(
            "/api/automations",
            post(automations::create_automation_handler),
        )
        .route(
            "/api/automations/export",
            get(automations::export_automations_handler),
        )
        .route(
            "/api/automations/import",
            post(automations::import_automations_handler),
        )
        .route(
            "/api/automations/analyze-intent",
            post(automations::analyze_intent_handler),
        )
        .route(
            "/api/automations/templates",
            get(automations::list_templates_handler),
        )
        .route(
            "/api/automations/:id",
            get(automations::get_automation_handler),
        )
        .route(
            "/api/automations/:id",
            put(automations::update_automation_handler),
        )
        .route(
            "/api/automations/:id",
            delete(automations::delete_automation_handler),
        )
        .route(
            "/api/automations/:id/enable",
            post(automations::set_automation_status_handler),
        )
        .route(
            "/api/automations/:id/executions",
            get(automations::get_automations_executions_handler),
        )
        // Transform API (data processing)
        .route(
            "/api/automations/transforms/process",
            post(automations::process_data_handler),
        )
        .route(
            "/api/automations/transforms/:id/test",
            post(automations::test_transform_handler),
        )
        .route(
            "/api/automations/transforms/test-code",
            post(automations::test_transform_code_handler),
        )
        .route(
            "/api/automations/transforms",
            get(automations::list_transforms_handler),
        )
        .route(
            "/api/automations/transforms/metrics",
            get(automations::list_virtual_metrics_handler),
        )
        // Transform Output Data Source API (auto-registered outputs)
        .route(
            "/api/automations/transforms/data-sources",
            get(automations::list_transform_data_sources_handler),
        )
        .route(
            "/api/automations/transforms/:id/data-sources",
            get(automations::get_transform_data_sources_handler),
        )
        .route(
            "/api/automations/transforms/data-sources/:data_source_id",
            get(automations::get_transform_data_source_handler),
        )
        // AI Agents API - User-defined automation agents
        .merge(
            Router::new()
                .route("/api/agents", get(agents::list_agents))
                .route("/api/agents", post(agents::create_agent))
                // Static routes MUST be declared before `/api/agents/:id` so Axum does
                // not treat `tools`, `schema`, `plan-preview`, or `test-preview` as an id.
                .route("/api/agents/tools", get(agents::list_agent_tools))
                .route("/api/agents/schema", get(agents::agent_schema))
                .route("/api/agents/plan-preview", post(agents::plan_preview))
                .route("/api/agents/test-preview", post(agents::test_agent_preview))
                .route("/api/agents/:id", get(agents::get_agent))
                .route("/api/agents/:id", put(agents::update_agent))
                .route("/api/agents/:id", delete(agents::delete_agent))
                .route("/api/agents/:id/execute", post(agents::execute_agent))
                .route("/api/agents/:id/invoke", post(agents::invoke_agent))
                .route("/api/agents/:id/dry-run", post(agents::dry_run_agent))
                .route(
                    "/api/agents/:id/explain-last",
                    get(agents::explain_last_agent),
                )
                .route(
                    "/api/agents/:id/latest-execution",
                    get(agents::latest_execution_agent),
                )
                .route("/api/agents/:id/test", post(agents::test_agent))
                .route("/api/agents/:id/status", post(agents::set_agent_status))
                .route(
                    "/api/agents/:id/executions",
                    get(agents::get_agent_executions),
                )
                .route(
                    "/api/agents/:id/executions/:execution_id",
                    get(agents::get_execution),
                )
                .route(
                    "/api/agents/:id/executions/details",
                    post(agents::batch_get_executions),
                )
                .route("/api/agents/:id/memory", get(agents::get_agent_memory))
                .route("/api/agents/:id/memory", delete(agents::clear_agent_memory))
                .route("/api/agents/:id/stats", get(agents::get_agent_stats))
                .route(
                    "/api/agents/:id/available-resources",
                    get(agents::get_available_resources),
                )
                .route(
                    "/api/agents/validate-cron",
                    post(agents::validate_cron_expression),
                )
                .route(
                    "/api/agents/validate-llm",
                    post(agents::validate_llm_backend),
                )
                // User messages API
                .route("/api/agents/:id/messages", get(agents::get_user_messages))
                .route("/api/agents/:id/messages", post(agents::add_user_message))
                .route(
                    "/api/agents/:id/messages",
                    delete(agents::clear_user_messages),
                )
                .route(
                    "/api/agents/:id/messages/:message_id",
                    delete(agents::delete_user_message),
                ),
        )
        // System Memory API (read-only; mutations require Admin below)
        .route("/api/memory/export", get(memory::export_all))
        .route("/api/memory/stats", get(memory::get_stats))
        .route("/api/memory/config", get(memory::get_config))
        // File-based memory API (read-only)
        .route("/api/memory/file/:target", get(memory::get_memory_file))
        // Custom memory files API (read-only)
        .route("/api/memory/custom", get(memory::list_custom_files))
        .route("/api/memory/custom/:name", get(memory::get_custom_file))
        // MQTT Management API
        .route("/api/mqtt/status", get(mqtt::get_mqtt_status_handler))
        .route(
            "/api/mqtt/subscriptions",
            get(mqtt::list_subscriptions_handler),
        )
        .route("/api/mqtt/subscribe", post(mqtt::subscribe_handler))
        .route("/api/mqtt/unsubscribe", post(mqtt::unsubscribe_handler))
        .route(
            "/api/mqtt/subscribe/:device_id",
            post(mqtt::subscribe_device_handler),
        )
        .route(
            "/api/mqtt/unsubscribe/:device_id",
            post(mqtt::unsubscribe_device_handler),
        )
        // External Brokers API (read-only; mutations & test require Admin below)
        .route("/api/brokers", get(mqtt::list_brokers_handler))
        .route("/api/brokers/:id", get(mqtt::get_broker_handler))
        // Embedded Broker Config API (read-only; mutations require Admin below)
        .route(
            "/api/mqtt/broker-config",
            get(mqtt::get_broker_config_handler),
        )
        .route(
            "/api/mqtt/broker-config/tls/ca-cert",
            get(mqtt::download_ca_cert_handler),
        )
        // Stats API (devices and rules require auth, system info is public)
        .route("/api/stats/devices", get(stats::get_device_stats_handler))
        .route("/api/stats/rules", get(stats::get_rule_stats_handler))
        // Config Export/Validate API (import requires Admin below)
        .route("/api/config/export", get(config::export_config_handler))
        .route(
            "/api/config/validate",
            post(config::validate_config_handler),
        )
        // Dashboards API
        .route("/api/dashboards", get(dashboards::list_dashboards_handler))
        .route(
            "/api/dashboards",
            post(dashboards::create_dashboard_handler),
        )
        // Reorder MUST precede /:id to avoid shadowing (literal segments win
        // over dynamic, but explicit ordering is safer & self-documenting).
        .route(
            "/api/dashboards/reorder",
            put(dashboards::reorder_dashboards_handler),
        )
        .route(
            "/api/dashboards/:id",
            get(dashboards::get_dashboard_handler),
        )
        .route(
            "/api/dashboards/:id",
            put(dashboards::update_dashboard_handler),
        )
        .route(
            "/api/dashboards/:id",
            delete(dashboards::delete_dashboard_handler),
        )
        .route(
            "/api/dashboards/:id/components",
            post(dashboards::add_components_handler),
        )
        .route(
            "/api/dashboards/:id/components/:component_id",
            axum::routing::patch(dashboards::update_component_handler),
        )
        .route(
            "/api/dashboards/:id/components",
            delete(dashboards::remove_components_handler),
        )
        .route(
            "/api/dashboards/:id/default",
            post(dashboards::set_default_dashboard_handler),
        )
        .route(
            "/api/dashboards/:id/duplicate",
            post(dashboards::duplicate_dashboard_handler),
        )
        .route(
            "/api/dashboards/templates",
            get(dashboards::list_templates_handler),
        )
        .route(
            "/api/dashboards/templates/:id",
            get(dashboards::get_template_handler),
        )
        // Dashboard share management (protected - require auth)
        .route(
            "/api/dashboards/:id/share",
            post(dashboards::create_share_handler),
        )
        .route(
            "/api/dashboards/:id/share",
            get(dashboards::list_shares_handler),
        )
        .route(
            "/api/dashboards/:id/share/:token",
            delete(dashboards::revoke_share_handler),
        )
        // Authenticated dashboard snapshot image (PNG/JPEG, E-ink dithering)
        .route(
            "/api/dashboards/:id/snapshot",
            get(crate::handlers::dashboard_snapshot::get_dashboard_snapshot_handler),
        )
        // Extension sync status (read-only)
        .route(
            "/api/extensions/sync-status",
            get(extensions::get_sync_status_handler),
        )
        // Builtin LLM read-only endpoints (status, catalog, runtime badge)
        .route(
            "/api/builtin-llm/status",
            get(crate::builtin_llm::handlers::status_handler),
        )
        .route(
            "/api/builtin-llm/models",
            get(crate::builtin_llm::handlers::models_handler),
        )
        .route(
            "/api/builtin-llm/runtime",
            get(crate::builtin_llm::handlers::runtime_status_handler),
        )
        // Instances API (read-only list/get here; mutations and connectivity probes require Admin below)
        .route("/api/instances", get(instances::list_instances_handler))
        .route("/api/instances/:id", get(instances::get_instance_handler))
        // Frontend Component read-only endpoints (install/uninstall require Admin below)
        .route(
            "/api/frontend-components/updates",
            get(frontend_components::check_updates_handler),
        )
        .route(
            "/api/frontend-components",
            get(frontend_components::list_components_handler),
        )
        .route(
            "/api/frontend-components/:id",
            get(frontend_components::get_component_handler),
        )
        // High-privilege routes requiring UserRole::Admin (JWT Admin or wildcard `*` API key)
        .merge(
            Router::new()
                // Diagnostic log archive download (admin-only)
                .route("/api/logs/download", get(logs::download_logs_handler))
                // Chat workspace files (admin-only: exposes host data_dir / allowed dirs)
                .route(
                    "/api/chat-files/preview",
                    get(chat_files::preview_chat_file_handler),
                )
                .route(
                    "/api/chat-files/download",
                    get(chat_files::download_chat_file_handler),
                )
                // Auth API key management (admin-only)
                .route("/api/auth/keys", get(auth_handlers::list_keys_handler))
                .route("/api/auth/keys", post(auth_handlers::create_key_handler))
                .route(
                    "/api/auth/keys/:id",
                    delete(auth_handlers::delete_key_handler),
                )
                // Extensions management, config & logs (admin-only)
                .route(
                    "/api/extensions",
                    post(extensions::register_extension_handler),
                )
                .route(
                    "/api/extensions/:id",
                    delete(extensions::unregister_extension_handler),
                )
                .route(
                    "/api/extensions/:id/uninstall",
                    delete(extensions::uninstall_extension_handler),
                )
                .route(
                    "/api/extensions/:id/start",
                    post(extensions::start_extension_handler),
                )
                .route(
                    "/api/extensions/:id/stop",
                    post(extensions::stop_extension_handler),
                )
                .route(
                    "/api/extensions/:id/reload",
                    post(extensions::reload_extension_handler),
                )
                .route(
                    "/api/extensions/:id/enabled",
                    axum::routing::patch(extensions::set_extension_enabled_handler),
                )
                .route(
                    "/api/extensions/:id/ai-enabled",
                    axum::routing::patch(extensions::set_extension_ai_enabled_handler),
                )
                .route(
                    "/api/extensions/:id/commands/:cmd/enabled",
                    axum::routing::patch(extensions::set_extension_command_enabled_handler),
                )
                .route(
                    "/api/extensions/:id/config",
                    get(extensions::get_extension_config_handler),
                )
                .route(
                    "/api/extensions/:id/config",
                    put(extensions::update_extension_config_handler),
                )
                .route(
                    "/api/extensions/:id/logs",
                    get(extensions::get_extension_logs_handler)
                        .delete(extensions::clear_extension_logs_handler),
                )
                .route(
                    "/api/extensions/market/install",
                    post(extensions::install_marketplace_extension_handler),
                )
                .route(
                    "/api/extensions/sync",
                    post(extensions::sync_extensions_handler),
                )
                // Frontend Component install/uninstall (admin-only)
                .route(
                    "/api/frontend-components/from-path",
                    post(frontend_components::install_component_from_path_handler),
                )
                .route(
                    "/api/frontend-components/market/install",
                    post(frontend_components::market_install_handler),
                )
                .route(
                    "/api/frontend-components/:id",
                    delete(frontend_components::uninstall_component_handler),
                )
                // Remote instances mutations & outbound connectivity probes (admin-only)
                .route("/api/instances", post(instances::create_instance_handler))
                .route(
                    "/api/instances/:id",
                    put(instances::update_instance_handler)
                        .delete(instances::delete_instance_handler),
                )
                .route(
                    "/api/instances/:id/test",
                    post(instances::test_instance_handler),
                )
                // Outbound LLM endpoint discovery probes (admin-only; SSRF-sensitive)
                .route(
                    "/api/llm-backends/ollama/models",
                    get(llm_backends::list_ollama_models_handler),
                )
                .route(
                    "/api/llm-backends/llamacpp/server-info",
                    get(llm_backends::list_llamacpp_server_info_handler),
                )
                // IM Bridges API (all routes admin-only)
                .route("/api/im-bridges", get(im_bridges::list_bridges_handler))
                .route("/api/im-bridges", post(im_bridges::create_bridge_handler))
                .route(
                    "/api/im-bridges/:id",
                    delete(im_bridges::delete_bridge_handler),
                )
                .route(
                    "/api/im-bridges/:id/invites",
                    get(im_bridges::list_invites_handler),
                )
                .route(
                    "/api/im-bridges/:id/invites",
                    post(im_bridges::create_invite_handler),
                )
                .route(
                    "/api/im-bridges/:id/invites/:token",
                    delete(im_bridges::revoke_invite_handler),
                )
                .route(
                    "/api/im-bridges/:id/allowlist",
                    get(im_bridges::list_allowlist_handler),
                )
                .route(
                    "/api/im-bridges/:id/allowlist/:chat_id",
                    delete(im_bridges::remove_allowlist_handler),
                )
                .route(
                    "/api/im-bridges/:id/sessions",
                    get(im_bridges::list_sessions_handler),
                )
                .route(
                    "/api/im-bridges/:id/sessions/:chat_id/reset",
                    post(im_bridges::reset_session_handler),
                )
                // Builtin LLM mutating operations (admin-only; upload-model lives in extension_upload_routes outside limited_routes)
                .route(
                    "/api/builtin-llm/download",
                    post(crate::builtin_llm::handlers::download_handler),
                )
                .route(
                    "/api/builtin-llm/download/cancel",
                    post(crate::builtin_llm::handlers::download_cancel_handler),
                )
                .route(
                    "/api/builtin-llm/import-local",
                    post(crate::builtin_llm::handlers::import_local_handler),
                )
                .route(
                    "/api/builtin-llm/model",
                    delete(crate::builtin_llm::handlers::delete_model_handler),
                )
                .route(
                    "/api/builtin-llm/restart",
                    post(crate::builtin_llm::handlers::restart_handler),
                )
                .route(
                    "/api/builtin-llm/stop",
                    post(crate::builtin_llm::handlers::stop_handler),
                )
                .route(
                    "/api/builtin-llm/activate",
                    post(crate::builtin_llm::handlers::activate_handler),
                )
                // Data Push mutating/test operations (admin-only)
                .route(
                    "/api/data-push",
                    post(data_push::create_push_target_handler),
                )
                .route(
                    "/api/data-push/:id",
                    put(data_push::update_push_target_handler),
                )
                .route(
                    "/api/data-push/:id",
                    delete(data_push::delete_push_target_handler),
                )
                .route(
                    "/api/data-push/:id/test",
                    post(data_push::test_push_target_handler),
                )
                .route(
                    "/api/data-push/:id/start",
                    post(data_push::start_push_target_handler),
                )
                .route(
                    "/api/data-push/:id/stop",
                    post(data_push::stop_push_target_handler),
                )
                // LLM Backends mutating/test operations (admin-only)
                .route(
                    "/api/llm-backends",
                    post(llm_backends::create_backend_handler),
                )
                .route(
                    "/api/llm-backends/:id",
                    put(llm_backends::update_backend_handler),
                )
                .route(
                    "/api/llm-backends/:id",
                    delete(llm_backends::delete_backend_handler),
                )
                .route(
                    "/api/llm-backends/:id/activate",
                    post(llm_backends::activate_backend_handler),
                )
                .route(
                    "/api/llm-backends/:id/test",
                    post(llm_backends::test_backend_handler),
                )
                .route(
                    "/api/llm-backends/:id/capabilities",
                    axum::routing::patch(llm_backends::update_capabilities_override_handler),
                )
                // External Brokers & Embedded MQTT Broker Config mutating operations (admin-only)
                .route("/api/brokers", post(mqtt::create_broker_handler))
                .route("/api/brokers/:id", put(mqtt::update_broker_handler))
                .route("/api/brokers/:id", delete(mqtt::delete_broker_handler))
                .route("/api/brokers/:id/test", post(mqtt::test_broker_handler))
                .route(
                    "/api/mqtt/broker-config",
                    put(mqtt::update_broker_config_handler),
                )
                .route(
                    "/api/mqtt/broker-config/credentials",
                    post(mqtt::add_credential_handler),
                )
                .route(
                    "/api/mqtt/broker-config/credentials/delete",
                    post(mqtt::delete_credential_handler),
                )
                .route("/api/mqtt/broker-config/tls", put(mqtt::upload_tls_handler))
                .route(
                    "/api/mqtt/broker-config/tls/generate",
                    post(mqtt::generate_tls_handler),
                )
                // Config import (admin-only)
                .route("/api/config/import", post(config::import_config_handler))
                // BLE provisioning & cloud device-type import (admin-only)
                .route(
                    "/api/devices/ble-provision",
                    post(devices::ble_provision_handler),
                )
                .route(
                    "/api/device-types/cloud/import",
                    post(devices::import_cloud_device_types_handler),
                )
                // Skills mutating operations (admin-only; GET & /match remain accessible)
                .route("/api/skills", post(skills::create_skill_handler))
                .route("/api/skills/reload", post(skills::reload_skills_handler))
                .route(
                    "/api/skills/:id",
                    put(skills::update_skill_handler).delete(skills::delete_skill_handler),
                )
                // System Memory mutating operations (admin-only; GET endpoints remain accessible)
                .route("/api/memory/config", put(memory::update_config))
                .route("/api/memory/compress", post(memory::trigger_compress))
                .route("/api/memory/file/:target", put(memory::update_memory_file))
                .route(
                    "/api/memory/custom/:name",
                    put(memory::update_custom_file).delete(memory::delete_custom_file),
                )
                // System Settings mutating operations (admin-only)
                .route("/api/settings/timezone", put(settings::update_timezone))
                .route(
                    "/api/settings/retention",
                    put(settings::update_retention_config),
                )
                .route(
                    "/api/settings/backup-config",
                    put(settings::update_backup_config),
                )
                .route(
                    "/api/settings/retention/cleanup",
                    post(settings::trigger_retention_cleanup),
                )
                .route("/api/settings/agent", put(settings::update_agent_defaults))
                .route(
                    "/api/settings/device",
                    put(settings::update_device_defaults),
                )
                // System One runtime policy mutations (admin-only; GET /api/stats/systemone remains accessible)
                .route(
                    "/api/stats/systemone",
                    put(stats::update_systemone_policy_handler),
                )
                .route_layer(middleware::from_fn(require_admin_middleware)),
        )
        // Enforce read-only access for UserRole::Viewer across all protected routes
        .route_layer(middleware::from_fn(reject_viewer_mutations))
        // Apply rate limiting middleware to all protected routes
        .route_layer(axum::middleware::from_fn_with_state(
            state.clone(),
            rate_limit_middleware,
        ))
        // Apply hybrid authentication middleware (supports both JWT tokens and API keys)
        .route_layer(axum::middleware::from_fn_with_state(
            state.clone(),
            hybrid_auth_middleware,
        ));

    // Admin routes (require JWT + Admin role)
    let admin_routes = Router::new()
        // User management (admin only)
        .route("/api/users", get(auth_users::list_users_handler))
        .route("/api/users", post(auth_users::create_user_handler))
        .route(
            "/api/users/:username",
            delete(auth_users::delete_user_handler),
        )
        // Registration settings (admin only): gate for the public
        // POST /api/auth/register endpoint. Default is closed — see
        // register_handler.
        .route(
            "/api/settings/registration",
            get(auth_users::get_registration_settings_handler),
        )
        .route(
            "/api/settings/registration",
            put(auth_users::update_registration_settings_handler),
        )
        // Data-directory backup (admin only): manual trigger + listing.
        // The periodic scheduler runs the same create_backup path.
        .route(
            "/api/settings/backup",
            post(settings::create_backup_handler),
        )
        .route("/api/settings/backups", get(settings::list_backups_handler))
        // Extension marketplace source (admin): default host is unreachable
        // from some networks; admins can point it at a mirror.
        .route(
            "/api/settings/market",
            get(settings::get_market_source_handler),
        )
        .route(
            "/api/settings/market",
            put(settings::update_market_source_handler),
        )
        .route(
            "/api/settings/market/test",
            post(settings::test_market_source_handler),
        )
        // Builtin LLM download sources (admin): HF/catalog/runtime-channel
        // mirror configuration for restricted networks.
        .route(
            "/api/settings/llm-sources",
            get(settings::get_llm_sources_handler),
        )
        .route(
            "/api/settings/llm-sources",
            put(settings::update_llm_sources_handler),
        )
        // Web search provider configuration & connectivity probe (admin only).
        .route(
            "/api/settings/web-search",
            get(settings::get_web_search_config),
        )
        .route(
            "/api/settings/web-search",
            put(settings::update_web_search_config),
        )
        .route(
            "/api/settings/web-search/test",
            post(settings::test_web_search_config),
        )
        // S3-compatible image offloading configuration & connectivity test (admin only).
        .route(
            "/api/settings/image-storage",
            get(settings::get_image_storage_config),
        )
        .route(
            "/api/settings/image-storage",
            put(settings::update_image_storage_config),
        )
        .route(
            "/api/settings/image-storage/test",
            post(settings::test_image_storage_config),
        )
        // Standalone llama.cpp runtime management (admin only for the
        // mutating endpoints — they download and swap executables, the same
        // sensitivity class as the self-upgrade above; the read-only
        // GET /runtime lives in protected_routes for the settings badge).
        .route(
            "/api/builtin-llm/runtime/check",
            post(crate::builtin_llm::handlers::runtime_check_handler),
        )
        .route(
            "/api/builtin-llm/runtime/variant",
            post(crate::builtin_llm::handlers::runtime_variant_handler),
        )
        .route(
            "/api/builtin-llm/runtime/upgrade",
            post(crate::builtin_llm::handlers::runtime_upgrade_handler),
        )
        .route(
            "/api/builtin-llm/runtime/revert",
            post(crate::builtin_llm::handlers::runtime_revert_handler),
        )
        // Server self-upgrade (admin only): release check + staged trigger +
        // progress. Replaces the running binary — the most sensitive write
        // the API offers, hence JWT-only (no API keys), like backup above.
        .route(
            "/api/system/upgrade/check",
            get(system::upgrade_check_handler),
        )
        .route("/api/system/upgrade", post(system::start_upgrade_handler))
        .route(
            "/api/system/upgrade/status",
            get(system::upgrade_status_handler),
        )
        // Enforce Admin role on all admin_routes (runs after jwt_auth_middleware)
        .route_layer(middleware::from_fn(require_admin_middleware))
        // Apply JWT authentication middleware
        .route_layer(axum::middleware::from_fn_with_state(
            state.clone(),
            jwt_auth_middleware,
        ));

    // Large upload routes merged OUTSIDE `limited_routes` so the global 10 MB
    // `RequestBodyLimitLayer` does not cap extension packages (100 MB) or
    // GGUF model uploads (12 GB). Admin-only via `require_admin_middleware`.
    let extension_upload_routes = Router::new()
        .route(
            "/api/extensions/upload/file",
            post(extensions::upload_extension_file_handler)
                .layer(DefaultBodyLimit::max(MAX_EXTENSION_UPLOAD_SIZE)),
        )
        // Multipart GGUF upload — streamed to disk; GGUFs run to ~5 GB so
        // this route lives outside `limited_routes` with a 12 GB limit.
        .route(
            "/api/builtin-llm/upload-model",
            post(crate::builtin_llm::handlers::upload_model_handler)
                .layer(DefaultBodyLimit::max(12 * 1024 * 1024 * 1024)),
        )
        // Enforce Admin role (runs after hybrid_auth_middleware)
        .route_layer(middleware::from_fn(require_admin_middleware))
        // Apply hybrid authentication middleware
        .route_layer(axum::middleware::from_fn_with_state(
            state.clone(),
            hybrid_auth_middleware,
        ))
        // Apply rate limiting middleware
        .route_layer(axum::middleware::from_fn_with_state(
            state.clone(),
            rate_limit_middleware,
        ));

    // Frontend component upload routes with 5MB body limit (admin-only)
    // Separate router for multipart upload with custom body limit
    let component_upload_routes = Router::new()
        .route(
            "/api/frontend-components",
            post(frontend_components::install_component_handler)
                .layer(DefaultBodyLimit::max(5 * 1024 * 1024)),
        )
        // Enforce Admin role (runs after hybrid_auth_middleware)
        .route_layer(middleware::from_fn(require_admin_middleware))
        // Apply hybrid authentication middleware
        .route_layer(axum::middleware::from_fn_with_state(
            state.clone(),
            hybrid_auth_middleware,
        ))
        // Apply rate limiting middleware
        .route_layer(axum::middleware::from_fn_with_state(
            state.clone(),
            rate_limit_middleware,
        ));

    // Combine all routes
    // IMPORTANT: More specific routes must come before catch-all routes.
    // Also, routes with their own middleware must be merged BEFORE routes
    // with wildcard middleware to avoid route masking.

    // Add debug-only routes (no body limit here - limits are applied per-router)
    #[cfg(debug_assertions)]
    let debug_routes = Router::new()
        .layer(tower_http::compression::CompressionLayer::new())
        .layer(
            tower_http::cors::CorsLayer::new()
                .allow_origin(tower_http::cors::Any)
                .allow_methods(tower_http::cors::Any)
                .allow_headers(tower_http::cors::Any),
        );

    let router = public_routes
        .merge(websocket_routes) // WebSocket routes with custom auth
        .merge(webhook_routes); // Device webhook POSTs (rate-limited, no auth)

    #[cfg(debug_assertions)]
    let router = router.merge(debug_routes);

    // Apply global body limit to routes that need it (NOT extension upload)
    let limited_routes = Router::new()
        .merge(jwt_routes)
        .merge(admin_routes)
        .merge(protected_routes)
        // Apply global body limit to these routes
        .layer(tower_http::limit::RequestBodyLimitLayer::new(
            MAX_REQUEST_BODY_SIZE,
        ))
        // Match DefaultBodyLimit to RequestBodyLimitLayer so the Json/Bytes
        // extractors accept the same payload size. Without this, axum's
        // default 2MB DefaultBodyLimit silently rejects large POST bodies
        // (e.g. base64 images sent to extension command endpoints) with 413,
        // even though RequestBodyLimitLayer allows 10MB.
        .layer(DefaultBodyLimit::max(MAX_REQUEST_BODY_SIZE));

    // System One decision POST routes carry larger body limits matching
    // `MAX_DECISION_IMAGES` (4 × 4 MiB ≈ 21.3 MiB base64) and `MAX_BATCH_TOTAL_IMAGES`
    // (16 × 4 MiB ≈ 85 MiB base64). Auth/rate-limit/viewer guards match `protected_routes`.
    let decision_post_routes = Router::new()
        .merge(
            Router::new()
                .route("/api/llm/decision", post(llm_backends::decision_handler))
                .layer(tower_http::limit::RequestBodyLimitLayer::new(
                    24 * 1024 * 1024,
                ))
                .layer(DefaultBodyLimit::max(24 * 1024 * 1024)),
        )
        .merge(
            Router::new()
                .route(
                    "/api/llm/decision/batch",
                    post(llm_backends::decision_batch_handler),
                )
                .layer(tower_http::limit::RequestBodyLimitLayer::new(
                    96 * 1024 * 1024,
                ))
                .layer(DefaultBodyLimit::max(96 * 1024 * 1024)),
        )
        .route_layer(middleware::from_fn(reject_viewer_mutations))
        .route_layer(axum::middleware::from_fn_with_state(
            state.clone(),
            rate_limit_middleware,
        ))
        .route_layer(axum::middleware::from_fn_with_state(
            state.clone(),
            hybrid_auth_middleware,
        ));

    // Combine all routes - extension_upload_routes has its own larger limit
    let router = router
        .merge(limited_routes)
        .merge(decision_post_routes)
        .merge(extension_upload_routes)
        .merge(component_upload_routes);

    // Static file routes
    let router = assets::configure_static_file_serving(router);

    router
        // Global HTTP counter for /api/metrics — mounted outermost so it
        // observes every route (public, protected, webhooks, assets).
        .layer(middleware::from_fn(crate::metrics::http_metrics_middleware))
        // Data-change events: publish DataChanged after successful mutating
        // requests on data domains (AI/CLI/any actor) so clients refresh.
        .layer(middleware::from_fn_with_state(
            state.clone(),
            crate::server::middleware::data_change_publisher,
        ))
        // Cache-Control for static assets: immutable for hashed files, no-cache for HTML.
        // Only adds headers when not already set (API responses keep their own headers).
        .layer(middleware::from_fn(cache_headers_middleware))
        // Apply middleware layers (compression, CORS) but NOT body limit - that's applied per-router
        .layer(tower_http::compression::CompressionLayer::new().br(true))
        // CORS layer
        .layer(
            tower_http::cors::CorsLayer::new()
                .allow_origin(tower_http::cors::Any)
                .allow_methods(tower_http::cors::Any)
                .allow_headers(tower_http::cors::Any),
        )
        .with_state(state)
}

/// Middleware that adds Cache-Control headers to static file responses.
///
/// - `index.html` → `no-cache` (users get latest version after upgrades)
/// - `/assets/*`  → `immutable, 1 year` (Vite outputs content-hashed filenames)
/// - Other files  → `1 hour` (reasonable default)
/// - API responses → unchanged (already have their own headers or don't need caching)
async fn cache_headers_middleware(
    request: axum::extract::Request,
    next: middleware::Next,
) -> axum::response::Response {
    let path = request.uri().path().to_owned();
    let mut response = next.run(request).await;

    // Only set Cache-Control on success responses that don't already have it
    if response.status().is_success() && !response.headers().contains_key(header::CACHE_CONTROL) {
        let cc = if path == "/" || path == "/index.html" || path.ends_with(".html") {
            "no-cache, no-store, must-revalidate"
        } else if path.starts_with("/assets/") {
            "public, max-age=31536000, immutable"
        } else if path.starts_with("/api/") {
            // API responses — don't add caching headers
            return response;
        } else {
            "public, max-age=3600"
        };
        response
            .headers_mut()
            .insert(header::CACHE_CONTROL, HeaderValue::from_static(cc));
    }

    response
}

#[cfg(test)]
mod rbac_tests {
    use super::*;
    use crate::auth_users::UserRole;
    use axum::body::Body;
    use axum::http::{Method, Request, StatusCode};
    use tower::ServiceExt;

    async fn send_req(app: &Router, method: Method, uri: &str, bearer: Option<&str>) -> StatusCode {
        let mut builder = Request::builder().method(method).uri(uri);
        if let Some(tok) = bearer {
            builder = builder.header("authorization", format!("Bearer {tok}"));
        }
        let req = builder
            .header("content-type", "application/json")
            .body(Body::from("{}"))
            .unwrap();
        app.clone().oneshot(req).await.unwrap().status()
    }

    #[tokio::test]
    async fn router_enforces_global_rbac_and_onboarding_auth() {
        let state = ServerState::new_for_testing().await;
        let (_, viewer_tok) = state
            .auth
            .user_state
            .register("rbac_viewer", "ViewerPass123", UserRole::Viewer)
            .await
            .unwrap();
        let (_, user_tok) = state
            .auth
            .user_state
            .register("rbac_user", "UserPass123", UserRole::User)
            .await
            .unwrap();
        let (_, admin_tok) = state
            .auth
            .user_state
            .register("rbac_admin", "AdminPass123", UserRole::Admin)
            .await
            .unwrap();
        let (wildcard_key, _) = state
            .auth
            .api_key_state
            .create_key("admin-key".to_string(), vec!["*".to_string()])
            .await;
        let (scoped_key, _) = state
            .auth
            .api_key_state
            .create_key("scoped-key".to_string(), vec!["read".to_string()])
            .await;

        let app = create_router_with_state(state);

        // 1. P2-6: Onboarding mutations require authentication (not public).
        assert_eq!(
            send_req(&app, Method::POST, "/api/onboarding/dismiss", None).await,
            StatusCode::UNAUTHORIZED
        );
        assert_eq!(
            send_req(&app, Method::POST, "/api/onboarding/reset", None).await,
            StatusCode::UNAUTHORIZED
        );

        // 2. Viewer: read-only GET and safe read-only POST allowed; mutations blocked with 403.
        assert_eq!(
            send_req(&app, Method::GET, "/api/devices", Some(&viewer_tok)).await,
            StatusCode::OK
        );
        assert_ne!(
            send_req(&app, Method::POST, "/api/rules/validate", Some(&viewer_tok)).await,
            StatusCode::FORBIDDEN
        );
        assert_ne!(
            send_req(
                &app,
                Method::POST,
                "/api/devices/current-batch",
                Some(&viewer_tok)
            )
            .await,
            StatusCode::FORBIDDEN
        );
        for (method, path) in [
            (Method::POST, "/api/dashboards"),
            (Method::POST, "/api/devices"),
            (Method::DELETE, "/api/rules/nonexistent"),
            (Method::POST, "/api/onboarding/dismiss"),
            (Method::POST, "/api/onboarding/reset"),
            (Method::POST, "/api/agents"),
        ] {
            assert_eq!(
                send_req(&app, method.clone(), path, Some(&viewer_tok)).await,
                StatusCode::FORBIDDEN,
                "Viewer must be forbidden from {method} {path}"
            );
        }

        // 3. Regular User (and non-wildcard API key): read-only status allowed, admin routes 403.
        assert_eq!(
            send_req(&app, Method::GET, "/api/llm-backends", Some(&user_tok)).await,
            StatusCode::OK
        );
        assert_eq!(
            send_req(&app, Method::GET, "/api/data-push", Some(&user_tok)).await,
            StatusCode::OK
        );
        assert_eq!(
            send_req(
                &app,
                Method::GET,
                "/api/builtin-llm/status",
                Some(&user_tok)
            )
            .await,
            StatusCode::OK
        );
        for (method, path) in [
            (Method::GET, "/api/im-bridges"),
            (Method::POST, "/api/im-bridges"),
            (Method::POST, "/api/extensions"),
            (Method::POST, "/api/extensions/market/install"),
            (Method::DELETE, "/api/extensions/ext1"),
            (Method::GET, "/api/extensions/ext1/config"),
            (Method::PUT, "/api/extensions/ext1/config"),
            (Method::POST, "/api/extensions/ext1/reload"),
            (Method::POST, "/api/extensions/upload/file"),
            (Method::POST, "/api/builtin-llm/upload-model"),
            (Method::POST, "/api/builtin-llm/restart"),
            (Method::POST, "/api/builtin-llm/stop"),
            (Method::POST, "/api/data-push"),
            (Method::POST, "/api/data-push/t1/test"),
            (Method::POST, "/api/llm-backends"),
            (Method::POST, "/api/brokers"),
            (Method::PUT, "/api/mqtt/broker-config"),
            (Method::GET, "/api/logs/download"),
            (Method::POST, "/api/config/import"),
            (Method::PUT, "/api/settings/timezone"),
            (Method::POST, "/api/frontend-components"),
            (Method::DELETE, "/api/frontend-components/c1"),
            (Method::GET, "/api/auth/keys"),
            (Method::POST, "/api/auth/keys"),
            (Method::PUT, "/api/memory/config"),
            (Method::POST, "/api/memory/compress"),
            (Method::PUT, "/api/memory/file/user"),
            (Method::PUT, "/api/memory/custom/notes"),
            (Method::DELETE, "/api/memory/custom/notes"),
            (Method::POST, "/api/skills"),
            (Method::POST, "/api/skills/reload"),
            (Method::PUT, "/api/skills/custom-1"),
            (Method::DELETE, "/api/skills/custom-1"),
            (Method::POST, "/api/devices/ble-provision"),
            (Method::POST, "/api/device-types/cloud/import"),
        ] {
            assert_eq!(
                send_req(&app, method.clone(), path, Some(&user_tok)).await,
                StatusCode::FORBIDDEN,
                "User must be forbidden from {method} {path}"
            );
            assert_eq!(
                send_req(&app, method.clone(), path, Some(&scoped_key)).await,
                StatusCode::FORBIDDEN,
                "Non-wildcard API key must be forbidden from {method} {path}"
            );
        }

        // Read-only memory & skills endpoints remain accessible to non-admin users.
        assert_eq!(
            send_req(&app, Method::GET, "/api/skills", Some(&user_tok)).await,
            StatusCode::OK
        );
        assert_ne!(
            send_req(&app, Method::POST, "/api/skills/match", Some(&user_tok)).await,
            StatusCode::FORBIDDEN
        );
        assert_ne!(
            send_req(&app, Method::POST, "/api/skills/validate", Some(&user_tok)).await,
            StatusCode::FORBIDDEN
        );
        assert_eq!(
            send_req(&app, Method::GET, "/api/memory/config", Some(&user_tok)).await,
            StatusCode::OK
        );
        assert_eq!(
            send_req(&app, Method::GET, "/api/memory/stats", Some(&user_tok)).await,
            StatusCode::OK
        );

        // Chat workspace file endpoints require Admin role and enforce internal denylist.
        assert_eq!(
            send_req(
                &app,
                Method::GET,
                "/api/chat-files/preview?path=a.txt",
                None
            )
            .await,
            StatusCode::UNAUTHORIZED
        );
        assert_eq!(
            send_req(
                &app,
                Method::GET,
                "/api/chat-files/download?path=a.txt",
                None
            )
            .await,
            StatusCode::UNAUTHORIZED
        );
        for non_admin_tok in [&user_tok, &viewer_tok] {
            for path in [
                "/api/chat-files/preview?path=a.txt",
                "/api/chat-files/download?path=a.txt",
                "/api/chat-files/preview?path=logs/neomind.log",
                "/api/chat-files/download?path=logs/neomind.log",
            ] {
                assert_eq!(
                    send_req(&app, Method::GET, path, Some(non_admin_tok)).await,
                    StatusCode::FORBIDDEN,
                    "Non-admin token must be forbidden from {path}"
                );
            }
        }
        for blocked in [
            "/api/chat-files/preview?path=encryption_key",
            "/api/chat-files/preview?path=.jwt_secret",
            "/api/chat-files/preview?path=users.redb",
            "/api/chat-files/preview?path=logs/neomind.log",
            "/api/chat-files/preview?path=./tls/missing.crt",
            "/api/chat-files/preview?path=../outside.txt",
        ] {
            assert_eq!(
                send_req(&app, Method::GET, blocked, Some(&admin_tok)).await,
                StatusCode::FORBIDDEN,
                "Admin must still be forbidden from internal/secret {blocked}"
            );
        }
        assert_ne!(
            send_req(
                &app,
                Method::GET,
                "/api/chat-files/preview?path=a.txt",
                Some(&admin_tok)
            )
            .await,
            StatusCode::FORBIDDEN
        );

        // 4. Admin JWT & wildcard API key pass admin middleware.
        // (`GET /api/im-bridges` returns 503 in test state because IM router isn't started,
        // proving auth + admin RBAC succeeded rather than returning 401/403.)
        let im_admin_status =
            send_req(&app, Method::GET, "/api/im-bridges", Some(&admin_tok)).await;
        assert_ne!(im_admin_status, StatusCode::UNAUTHORIZED);
        assert_ne!(im_admin_status, StatusCode::FORBIDDEN);
        assert_eq!(
            send_req(&app, Method::GET, "/api/auth/keys", Some(&admin_tok)).await,
            StatusCode::OK
        );
        assert_eq!(
            send_req(&app, Method::GET, "/api/auth/keys", Some(&wildcard_key)).await,
            StatusCode::OK
        );
    }
}

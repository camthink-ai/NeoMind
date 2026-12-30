//! Message API handlers.
//!
//! GET    /api/messages              - List messages
//! POST   /api/messages              - Create message
//! GET    /api/messages/:id          - Get message
//! DELETE /api/messages/:id          - Delete message
//! POST   /api/messages/:id/acknowledge - Acknowledge message
//! POST   /api/messages/:id/resolve  - Resolve message
//! GET    /api/messages/stats        - Message statistics

use axum::{
    Json,
    extract::{Path, Query, State},
};
use serde::Deserialize;

use neomind_messages::{Message, MessageId, MessageSeverity};

use super::{
    ServerState,
    common::{HandlerResult, ok},
};

// Import json macro for handler responses
use crate::models::ErrorResponse;
use serde_json::json;

/// Query parameters for listing messages.
#[derive(Debug, Deserialize)]
pub struct ListMessagesQuery {
    pub limit: Option<usize>,
    pub offset: Option<usize>,
    pub severity: Option<String>,
    pub status: Option<String>,
    pub category: Option<String>,
}

/// List messages with pagination and filters.
/// GET /api/messages?limit=10&offset=0&severity=warning&status=active
#[utoipa::path(
    get,
    path = "/api/messages",
    tag = "messages",
    params(
        ("limit" = Option<usize>, Query, description = "Max items"),
        ("offset" = Option<usize>, Query, description = "Skip items"),
        ("severity" = Option<String>, Query, description = "Filter by severity"),
        ("status" = Option<String>, Query, description = "Filter by status"),
        ("category" = Option<String>, Query, description = "Filter by category"),
    ),
    responses(
        (status = 200, description = "Notification feed"),
    )
)]
pub async fn list_messages_handler(
    State(state): State<ServerState>,
    Query(params): Query<ListMessagesQuery>,
) -> HandlerResult<serde_json::Value> {
    let limit = params.limit.unwrap_or(50).min(200);
    let offset = params.offset.unwrap_or(0);

    let status_filter = params
        .status
        .as_deref()
        .map(neomind_messages::MessageStatus::from_string);
    let severity_filter = params.severity.as_deref().map(MessageSeverity::from_string);

    // Use targeted queries when only a single filter is specified
    // to avoid loading all messages into memory
    let messages = if matches!(severity_filter, Some(None)) || matches!(status_filter, Some(None)) {
        Vec::new()
    } else if severity_filter.is_none() {
        match (status_filter, &params.category) {
            // Status filter (alone or with category) → use indexed status query
            (Some(Some(s)), _) => state.core.message_manager.list_messages_by_status(s).await,
            // Single category filter → use indexed query
            (None, Some(cat)) => {
                state
                    .core
                    .message_manager
                    .list_messages_by_category(cat)
                    .await
            }
            // No filters → list all
            (None, None) => state.core.message_manager.list_messages().await,
            (Some(None), _) => Vec::new(),
        }
    } else {
        state.core.message_manager.list_messages().await
    };

    // Apply remaining filters that couldn't be pushed down
    let filtered: Vec<&Message> = messages
        .iter()
        .filter(|m| {
            if let Some(target_sev) = severity_filter
                && Some(m.severity) != target_sev
            {
                return false;
            }
            if let Some(target_st) = status_filter
                && Some(m.status) != target_st
            {
                return false;
            }
            if let Some(ref cat) = params.category
                && &m.category != cat
            {
                return false;
            }
            true
        })
        .collect();

    let total = filtered.len();

    // Sort by timestamp descending (newest first)
    let mut sorted = filtered;
    sorted.sort_by_key(|m| std::cmp::Reverse(m.timestamp));

    // Apply pagination
    let paginated: Vec<&Message> = sorted.into_iter().skip(offset).take(limit).collect();

    ok(json!({
        "messages": paginated,
        "total": total,
        "limit": limit,
        "offset": offset,
    }))
}

/// Create message request.
#[derive(utoipa::ToSchema, Debug, Deserialize)]
pub struct CreateMessageRequest {
    pub category: String, // alert | system | business
    pub severity: String, // info | warning | critical | emergency
    pub title: String,
    pub message: String,
    pub source: Option<String>,
    pub source_type: Option<String>,
    pub metadata: Option<serde_json::Value>,
    pub tags: Option<Vec<String>>,
}

/// Create a message.
/// POST /api/messages
#[utoipa::path(
    post,
    path = "/api/messages",
    tag = "messages",
    request_body = CreateMessageRequest,
    responses(
        (status = 200, description = "Message created and fanned out to channels"),
    )
)]
pub async fn create_message_handler(
    State(state): State<ServerState>,
    Json(req): Json<CreateMessageRequest>,
) -> HandlerResult<serde_json::Value> {
    // Unknown severities are REJECTED, not coerced to Info — a typo like
    // "severe" used to store Info silently, dropping the alert from
    // critical-tier channel filters with no signal to the caller.
    let severity = match req.severity.to_lowercase().as_str() {
        "info" => MessageSeverity::Info,
        "warning" => MessageSeverity::Warning,
        "critical" => MessageSeverity::Critical,
        "emergency" => MessageSeverity::Emergency,
        other => {
            return Err(ErrorResponse::bad_request(format!(
                "Invalid severity '{}' — expected info | warning | critical | emergency",
                other
            )));
        }
    };

    let source = req.source.unwrap_or_else(|| "api".to_string());

    tracing::info!("Creating message: {} - {}", req.title, req.severity);

    let mut msg = Message::new(req.category, severity, req.title, req.message, source);

    if let Some(source_type) = req.source_type {
        msg.source_type = source_type;
    }

    if let Some(mut metadata) = req.metadata {
        // Explicit `POST /api/messages` (including `neomind message send`) must
        // deliver directly unless the caller explicitly opted into outreach gating.
        if let Some(obj) = metadata.as_object_mut() {
            obj.entry("bypass_outreach_gate".to_string())
                .or_insert_with(|| serde_json::Value::Bool(true));
        }
        msg.metadata = Some(metadata);
    } else {
        msg.metadata = Some(serde_json::json!({
            "bypass_outreach_gate": true,
        }));
    }

    if let Some(tags) = req.tags {
        msg.tags = tags;
    }

    let created = state
        .core
        .message_manager
        .create_message(msg)
        .await
        .map_err(|e| ErrorResponse::internal(e.to_string()))?;

    ok(json!({
        "id": created.id.to_string(),
        "message": "Message created successfully",
        "message_zh": "消息创建成功",
    }))
}

/// Get a message.
/// GET /api/messages/:id
#[utoipa::path(
    get,
    path = "/api/messages/{id}",
    tag = "messages",
    params(
        ("id" = String, Path, description = "Message id"),
    ),
    responses(
        (status = 200, description = "One message"),
        (status = 404, description = "Not found"),
    )
)]
pub async fn get_message_handler(
    State(state): State<ServerState>,
    Path(id): Path<String>,
) -> HandlerResult<serde_json::Value> {
    let msg_id = MessageId(
        uuid::Uuid::parse_str(&id).map_err(|_| ErrorResponse::bad_request("Invalid message ID"))?,
    );

    let message = state
        .core
        .message_manager
        .get_message(&msg_id)
        .await
        .ok_or_else(|| ErrorResponse::not_found("Message not found"))?;

    ok(json!(message))
}

/// The judgment chain behind one alert (M2-5, first hop).
///
/// GET /api/messages/:id/chain
///
/// A rule-generated alert records, in its own metadata, the execution that
/// produced it — `(rule_id, triggered_at)`, the pair the history row is keyed
/// by. This walks that one hop and returns the rule, the execution and the
/// evidence that tripped the condition, so the alert page can answer "why did
/// this fire" without the user guessing which agent to open.
///
/// A missing link is reported as `resolved: false` with a reason rather than an
/// error: most messages are not rule alerts at all, and rule history is pruned
/// after 30 days, so an alert can legitimately outlive its execution.
#[utoipa::path(
    get,
    path = "/api/messages/{id}/chain",
    tag = "messages",
    params(
        ("id" = String, Path, description = "Message id"),
    ),
    responses(
        (status = 200, description = "The chain, resolved or with a reason it is not"),
        (status = 400, description = "Invalid message id"),
        (status = 404, description = "Message not found"),
    )
)]
pub async fn get_message_chain_handler(
    State(state): State<ServerState>,
    Path(id): Path<String>,
) -> HandlerResult<serde_json::Value> {
    let msg_id = MessageId(
        uuid::Uuid::parse_str(&id).map_err(|_| ErrorResponse::bad_request("Invalid message ID"))?,
    );

    let message = state
        .core
        .message_manager
        .get_message(&msg_id)
        .await
        .ok_or_else(|| ErrorResponse::not_found("Message not found"))?;

    let Some(reference) = neomind_rules::chain::execution_reference(message.metadata.as_ref())
    else {
        return ok(json!({
            "message_id": id,
            "resolved": false,
            "reason": "no_rule_reference",
        }));
    };

    let rule = state
        .automation
        .rule_engine
        .get_rule(&reference.rule_id)
        .await;

    // Persistent history first, in-memory as the fallback — the same order the
    // rule-history endpoint uses.
    let history = match state.automation.rule_store.as_ref() {
        Some(store) => match store.load_history(&reference.rule_id) {
            Ok(h) if !h.is_empty() => h,
            _ => {
                state
                    .automation
                    .rule_engine
                    .get_rule_history(&reference.rule_id)
                    .await
            }
        },
        None => {
            state
                .automation
                .rule_engine
                .get_rule_history(&reference.rule_id)
                .await
        }
    };

    let execution = neomind_rules::chain::find_execution(&history, reference.execution_ms);

    // The other half of the loop (002 §3.4): how this rule's alerts have been
    // received, and whether that is enough to suggest the condition is too
    // tight. Derived from the messages themselves — the verdict is already
    // stored on each alert, so a separate sample store could only drift from
    // it. This scans the message set; when that set is large it wants an index
    // rather than a second source of truth.
    let rule_quality = if rule.is_some() {
        let all = state.core.message_manager.list_messages().await;
        let quality = neomind_rules::chain::rule_quality(&all, &reference.rule_id);
        Some(json!({
            "alerts": quality.alerts,
            "false_positives": quality.false_positives,
            "suggest_threshold_review":
                neomind_rules::chain::suggest_threshold_review(quality.false_positives),
        }))
    } else {
        None
    };

    ok(json!({
        "message_id": id,
        "resolved": execution.is_some(),
        "reason": if execution.is_some() { serde_json::Value::Null } else { json!("execution_not_found") },
        "rule": rule.as_ref().map(|r| json!({
            "id": r.id.to_string(),
            "name": r.name,
            "enabled": r.enabled,
        })),
        "trigger": {
            "source": reference.trigger_source,
            "value": reference.trigger_value,
        },
        "execution": execution.map(|e| json!({
            "triggered_at": e.triggered_at.to_rfc3339(),
            "success": e.success,
            "duration_ms": e.duration_ms,
            "actions_executed": e.actions_executed,
            "error": e.error,
        })),
        "rule_quality": rule_quality,
    }))
}

/// Dismiss an alert as a false positive (002 §3.4).
///
/// Map `neomind_messages::Error` variants to accurate HTTP status codes
/// (`404` for `NotFound`, `400` for `Validation`/`InvalidConfiguration`, `500` otherwise).
fn map_message_error(err: neomind_messages::Error) -> ErrorResponse {
    match err {
        neomind_messages::Error::NotFound(msg) => ErrorResponse::not_found(msg),
        neomind_messages::Error::Validation(msg)
        | neomind_messages::Error::InvalidConfiguration(msg) => ErrorResponse::bad_request(msg),
        other => ErrorResponse::internal(other.to_string()),
    }
}

/// POST /api/messages/:id/false-positive
///
/// The human half of the feedback loop: the operator says "this should not have
/// fired". The verdict is stored on the alert itself, and the chain endpoint
/// counts them per rule so the platform can suggest the condition is too tight.
/// A verdict, never an automatic change — nothing here edits the rule.
#[utoipa::path(
    post,
    path = "/api/messages/{id}/false-positive",
    tag = "messages",
    params(
        ("id" = String, Path, description = "Message id"),
    ),
    responses(
        (status = 200, description = "Marked as a false positive"),
        (status = 400, description = "Invalid message id"),
        (status = 404, description = "Message not found"),
    )
)]
pub async fn mark_message_false_positive_handler(
    State(state): State<ServerState>,
    Path(id): Path<String>,
) -> HandlerResult<serde_json::Value> {
    let msg_id = MessageId(
        uuid::Uuid::parse_str(&id).map_err(|_| ErrorResponse::bad_request("Invalid message ID"))?,
    );

    state
        .core
        .message_manager
        .mark_false_positive(&msg_id)
        .await
        .map_err(map_message_error)?;

    ok(json!({
        "message_id": id,
        "status": "false_positive",
    }))
}

/// Delete a message.
/// DELETE /api/messages/:id
#[utoipa::path(
    delete,
    path = "/api/messages/{id}",
    tag = "messages",
    params(
        ("id" = String, Path, description = "Message id"),
    ),
    responses(
        (status = 200, description = "Message deleted"),
        (status = 404, description = "Not found"),
    )
)]
pub async fn delete_message_handler(
    State(state): State<ServerState>,
    Path(id): Path<String>,
) -> HandlerResult<serde_json::Value> {
    let msg_id = MessageId(
        uuid::Uuid::parse_str(&id).map_err(|_| ErrorResponse::bad_request("Invalid message ID"))?,
    );

    state
        .core
        .message_manager
        .delete(&msg_id)
        .await
        .map_err(map_message_error)?;

    ok(json!({
        "message": "Message deleted",
        "message_zh": "消息已删除",
    }))
}

/// Acknowledge a message.
/// POST /api/messages/:id/acknowledge
#[utoipa::path(
    post,
    path = "/api/messages/{id}/acknowledge",
    tag = "messages",
    params(
        ("id" = String, Path, description = "Message id"),
    ),
    responses(
        (status = 200, description = "Message acknowledged"),
        (status = 404, description = "Not found"),
    )
)]
pub async fn acknowledge_message_handler(
    State(state): State<ServerState>,
    Path(id): Path<String>,
) -> HandlerResult<serde_json::Value> {
    let msg_id = MessageId(
        uuid::Uuid::parse_str(&id).map_err(|_| ErrorResponse::bad_request("Invalid message ID"))?,
    );

    state
        .core
        .message_manager
        .acknowledge(&msg_id)
        .await
        .map_err(map_message_error)?;

    ok(json!({
        "acknowledged": true,
        "message_id": id,
    }))
}

/// Resolve a message.
/// POST /api/messages/:id/resolve
#[utoipa::path(
    post,
    path = "/api/messages/{id}/resolve",
    tag = "messages",
    params(
        ("id" = String, Path, description = "Message id"),
    ),
    responses(
        (status = 200, description = "Message resolved"),
        (status = 404, description = "Not found"),
    )
)]
pub async fn resolve_message_handler(
    State(state): State<ServerState>,
    Path(id): Path<String>,
) -> HandlerResult<serde_json::Value> {
    let msg_id = MessageId(
        uuid::Uuid::parse_str(&id).map_err(|_| ErrorResponse::bad_request("Invalid message ID"))?,
    );

    state
        .core
        .message_manager
        .resolve(&msg_id)
        .await
        .map_err(map_message_error)?;

    ok(json!({
        "resolved": true,
        "message_id": id,
    }))
}

/// Archive a message.
/// POST /api/messages/:id/archive
#[utoipa::path(
    post,
    path = "/api/messages/{id}/archive",
    tag = "messages",
    params(
        ("id" = String, Path, description = "Message id"),
    ),
    responses(
        (status = 200, description = "Message archived"),
        (status = 404, description = "Not found"),
    )
)]
pub async fn archive_message_handler(
    State(state): State<ServerState>,
    Path(id): Path<String>,
) -> HandlerResult<serde_json::Value> {
    let msg_id = MessageId(
        uuid::Uuid::parse_str(&id).map_err(|_| ErrorResponse::bad_request("Invalid message ID"))?,
    );

    state
        .core
        .message_manager
        .archive(&msg_id)
        .await
        .map_err(map_message_error)?;

    ok(json!({
        "archived": true,
        "message_id": id,
    }))
}

/// Message statistics.
/// GET /api/messages/stats
#[utoipa::path(
    get,
    path = "/api/messages/stats",
    tag = "messages",
    responses(
        (status = 200, description = "Counts by severity/status"),
    )
)]
pub async fn message_stats_handler(
    State(state): State<ServerState>,
) -> HandlerResult<serde_json::Value> {
    let stats = state.core.message_manager.get_stats().await;
    ok(json!(stats))
}

/// Bulk acknowledge messages.
/// POST /api/messages/acknowledge
#[derive(utoipa::ToSchema, Debug, Deserialize)]
pub struct BulkAcknowledgeRequest {
    pub message_ids: Vec<String>,
}

/// Parse a bulk-request's message id strings into MessageIds. Shared by the
/// bulk acknowledge/resolve/delete handlers (was triplicated verbatim).
fn parse_message_ids(raw: &[String]) -> Result<Vec<MessageId>, ErrorResponse> {
    raw.iter()
        .map(|id_str| {
            Ok(MessageId(uuid::Uuid::parse_str(id_str).map_err(|_| {
                ErrorResponse::bad_request(format!("Invalid message ID: {}", id_str))
            })?))
        })
        .collect()
}

#[utoipa::path(
    post,
    path = "/api/messages/acknowledge",
    tag = "messages",
    request_body = BulkAcknowledgeRequest,
    responses(
        (status = 200, description = "Matching messages acknowledged"),
    )
)]
pub async fn bulk_acknowledge_handler(
    State(state): State<ServerState>,
    Json(req): Json<BulkAcknowledgeRequest>,
) -> HandlerResult<serde_json::Value> {
    let ids = parse_message_ids(&req.message_ids)?;

    let count = state
        .core
        .message_manager
        .acknowledge_multiple(&ids)
        .await
        .map_err(|e| ErrorResponse::internal(e.to_string()))?;

    ok(json!({
        "acknowledged": count,
    }))
}

/// Bulk resolve messages.
/// POST /api/messages/resolve
#[utoipa::path(
    post,
    path = "/api/messages/resolve",
    tag = "messages",
    request_body = BulkAcknowledgeRequest,
    responses(
        (status = 200, description = "Matching messages resolved"),
    )
)]
pub async fn bulk_resolve_handler(
    State(state): State<ServerState>,
    Json(req): Json<BulkAcknowledgeRequest>,
) -> HandlerResult<serde_json::Value> {
    let ids = parse_message_ids(&req.message_ids)?;

    let count = state
        .core
        .message_manager
        .resolve_multiple(&ids)
        .await
        .map_err(|e| ErrorResponse::internal(e.to_string()))?;

    ok(json!({
        "resolved": count,
    }))
}

/// Bulk delete messages.
/// POST /api/messages/delete
#[utoipa::path(
    post,
    path = "/api/messages/delete",
    tag = "messages",
    request_body = BulkAcknowledgeRequest,
    responses(
        (status = 200, description = "Matching messages deleted"),
    )
)]
pub async fn bulk_delete_handler(
    State(state): State<ServerState>,
    Json(req): Json<BulkAcknowledgeRequest>,
) -> HandlerResult<serde_json::Value> {
    let ids = parse_message_ids(&req.message_ids)?;

    let count = state
        .core
        .message_manager
        .delete_multiple(&ids)
        .await
        .map_err(|e| ErrorResponse::internal(e.to_string()))?;

    ok(json!({
        "deleted": count,
    }))
}

/// Cleanup old messages.
/// POST /api/messages/cleanup
#[derive(utoipa::ToSchema, Debug, Deserialize)]
pub struct CleanupRequest {
    pub older_than_days: u32,
}

#[utoipa::path(
    post,
    path = "/api/messages/cleanup",
    tag = "messages",
    request_body = CleanupRequest,
    responses(
        (status = 200, description = "Old messages purged"),
    )
)]
pub async fn cleanup_handler(
    State(state): State<ServerState>,
    admin: axum::extract::Extension<crate::auth_users::SessionInfo>,
    Json(req): Json<CleanupRequest>,
) -> HandlerResult<serde_json::Value> {
    if admin.0.role != crate::auth_users::UserRole::Admin {
        return Err(ErrorResponse::new(
            "FORBIDDEN",
            "Admin access required to cleanup messages",
            axum::http::StatusCode::FORBIDDEN,
        ));
    }

    if req.older_than_days < 1 {
        return Err(ErrorResponse::bad_request(
            "older_than_days must be at least 1",
        ));
    }

    let count = state
        .core
        .message_manager
        .cleanup_old(req.older_than_days as i64)
        .await
        .map_err(|e| ErrorResponse::internal(e.to_string()))?;

    ok(json!({
        "cleaned": count,
        "message": format!("Cleaned up {} old messages", count),
        "message_zh": format!("清理了 {} 条旧消息", count),
    }))
}

/// Router for message endpoints.
pub fn messages_router() -> axum::Router<ServerState> {
    use axum::routing::{delete, get, post};

    axum::Router::new()
        .route(
            "/messages",
            get(list_messages_handler).post(create_message_handler),
        )
        .route("/messages/stats", get(message_stats_handler))
        .route("/messages/cleanup", post(cleanup_handler))
        .route("/messages/acknowledge", post(bulk_acknowledge_handler))
        .route("/messages/resolve", post(bulk_resolve_handler))
        .route("/messages/delete", post(bulk_delete_handler))
        .route("/messages/:id", get(get_message_handler))
        .route("/messages/:id", delete(delete_message_handler))
        .route(
            "/messages/:id/acknowledge",
            post(acknowledge_message_handler),
        )
        .route("/messages/:id/resolve", post(resolve_message_handler))
        .route("/messages/:id/archive", post(archive_message_handler))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::auth_users::{SessionInfo, UserRole};
    use axum::extract::Extension;
    use axum::http::StatusCode;

    fn test_session(role: UserRole) -> SessionInfo {
        SessionInfo {
            user_id: "u-test".to_string(),
            username: "tester".to_string(),
            role,
            created_at: 0,
            expires_at: i64::MAX,
        }
    }

    #[tokio::test]
    async fn list_messages_filters_false_positive_in_indexed_and_scan_paths() {
        let state = ServerState::new_for_testing().await;

        let active_msg = Message::new(
            "alert".to_string(),
            MessageSeverity::Warning,
            "Active alert".to_string(),
            "still active".to_string(),
            "rule".to_string(),
        );
        let active_created = state
            .core
            .message_manager
            .create_message(active_msg)
            .await
            .expect("create active message");

        let fp_msg = Message::new(
            "alert".to_string(),
            MessageSeverity::Critical,
            "False positive alert".to_string(),
            "dismissed".to_string(),
            "rule".to_string(),
        );
        let fp_created = state
            .core
            .message_manager
            .create_message(fp_msg)
            .await
            .expect("create fp message");

        let _ = mark_message_false_positive_handler(
            State(state.clone()),
            Path(fp_created.id.to_string()),
        )
        .await
        .expect("mark false positive");

        // Indexed single-status query path
        let indexed_res = list_messages_handler(
            State(state.clone()),
            Query(ListMessagesQuery {
                limit: None,
                offset: None,
                severity: None,
                status: Some("false_positive".to_string()),
                category: None,
            }),
        )
        .await
        .expect("list false_positive");
        let indexed_data = indexed_res.0.data.expect("data");
        assert_eq!(indexed_data["total"], 1);
        let indexed_msgs = indexed_data["messages"].as_array().expect("messages array");
        assert_eq!(indexed_msgs.len(), 1);
        assert_eq!(indexed_msgs[0]["id"], fp_created.id.to_string());
        assert_eq!(indexed_msgs[0]["status"], "false_positive");

        // Indexed status + category path
        let cat_res = list_messages_handler(
            State(state.clone()),
            Query(ListMessagesQuery {
                limit: None,
                offset: None,
                severity: None,
                status: Some("false_positive".to_string()),
                category: Some("alert".to_string()),
            }),
        )
        .await
        .expect("list false_positive with category");
        assert_eq!(cat_res.0.data.expect("data")["total"], 1);

        // Fallback scan path when severity is also specified
        let scan_res = list_messages_handler(
            State(state.clone()),
            Query(ListMessagesQuery {
                limit: None,
                offset: None,
                severity: Some("critical".to_string()),
                status: Some("false_positive".to_string()),
                category: None,
            }),
        )
        .await
        .expect("list false_positive with severity");
        let scan_data = scan_res.0.data.expect("data");
        assert_eq!(scan_data["total"], 1);
        assert_eq!(scan_data["messages"][0]["id"], fp_created.id.to_string());

        // Active filter does not include false_positive
        let active_res = list_messages_handler(
            State(state.clone()),
            Query(ListMessagesQuery {
                limit: None,
                offset: None,
                severity: None,
                status: Some("active".to_string()),
                category: None,
            }),
        )
        .await
        .expect("list active");
        let active_data = active_res.0.data.expect("data");
        assert_eq!(active_data["total"], 1);
        assert_eq!(
            active_data["messages"][0]["id"],
            active_created.id.to_string()
        );

        // Unknown status returns empty
        let unknown_res = list_messages_handler(
            State(state),
            Query(ListMessagesQuery {
                limit: None,
                offset: None,
                severity: None,
                status: Some("not_a_status".to_string()),
                category: None,
            }),
        )
        .await
        .expect("unknown status returns empty");
        assert_eq!(unknown_res.0.data.expect("data")["total"], 0);
    }

    #[tokio::test]
    async fn cleanup_handler_enforces_admin_and_validates_days() {
        let state = ServerState::new_for_testing().await;

        // Non-admin is rejected with 403 FORBIDDEN
        let err = cleanup_handler(
            State(state.clone()),
            Extension(test_session(UserRole::User)),
            Json(CleanupRequest { older_than_days: 7 }),
        )
        .await
        .unwrap_err();
        assert_eq!(err.status, StatusCode::FORBIDDEN);
        assert_eq!(err.code, "FORBIDDEN");

        // older_than_days == 0 is rejected with 400 BAD_REQUEST
        let err = cleanup_handler(
            State(state.clone()),
            Extension(test_session(UserRole::Admin)),
            Json(CleanupRequest { older_than_days: 0 }),
        )
        .await
        .unwrap_err();
        assert_eq!(err.status, StatusCode::BAD_REQUEST);
        assert!(
            err.message.contains("older_than_days must be at least 1"),
            "{err:?}"
        );

        // Admin with older_than_days >= 1 succeeds
        let res = cleanup_handler(
            State(state),
            Extension(test_session(UserRole::Admin)),
            Json(CleanupRequest { older_than_days: 1 }),
        )
        .await
        .expect("admin cleanup should succeed");
        assert!(res.0.success);
        assert_eq!(res.0.data.expect("data")["cleaned"], 0);
    }
}

//! Notification-channel access control.
//!
//! A channel's config carries live credentials — the SMTP password, the bot
//! token, the webhook key — and its recipients are real mail addresses. The
//! auth middleware only *authenticates* (it does not authorize), so these
//! tests pin the handler-level role check: a non-admin must not read or
//! change a channel, while still being able to see *which* channels exist,
//! which is all the agent editor's notify picker needs.

use axum::Json;
use axum::extract::{Extension, Path, State};
use axum::response::{IntoResponse, Response};
use serde_json::json;

use neomind_api::auth_users::{SessionInfo, UserRole};
use neomind_api::handlers::ServerState;
use neomind_api::handlers::message_channels::{
    AddRecipientRequest, CreateChannelRequest, UpdateChannelRequest, UpdateFilterRequest,
    add_recipient_handler, create_channel_handler, get_channel_handler, list_channels_handler,
    remove_recipient_handler, update_channel_filter_handler, update_channel_handler,
};

async fn create_test_server_state() -> ServerState {
    crate::common::create_test_server_state().await
}

fn session(role: UserRole) -> SessionInfo {
    SessionInfo {
        user_id: "u-1".to_string(),
        username: "someone".to_string(),
        role,
        created_at: 0,
        expires_at: i64::MAX,
    }
}

const WEBHOOK_SECRET: &str = "Bearer tok_live_supersecret";

/// Create a channel the way the UI does, and return its name.
async fn create_channel_with_secret(state: &ServerState) -> String {
    let name = "ops-webhook".to_string();
    let created = create_channel_handler(
        State(state.clone()),
        Extension(session(UserRole::Admin)),
        Json(CreateChannelRequest {
            name: name.clone(),
            channel_type: "webhook".to_string(),
            config: json!({
                "url": "https://example.com/hook",
                "headers": { "Authorization": WEBHOOK_SECRET },
            }),
        }),
    )
    .await
    .expect("an admin must be able to create a channel");
    assert!(created.0.success);
    name
}

async fn status_of(result: Result<Response, neomind_api::models::ErrorResponse>) -> u16 {
    match result {
        Ok(_) => 200,
        Err(e) => e.into_response().status().as_u16(),
    }
}

/// The channel list is reachable from pages that are not channel management,
/// so a non-admin still gets names/types/enabled — but the config (credentials)
/// and the recipient list must not be in the payload at all.
#[tokio::test]
async fn a_non_admin_lists_channels_without_their_credentials() {
    let state = create_test_server_state().await;
    let name = create_channel_with_secret(&state).await;

    let listed = list_channels_handler(State(state.clone()), Extension(session(UserRole::User)))
        .await
        .expect("a non-admin may still see which channels exist");
    let body = listed.0.data.expect("the envelope carries data");
    let entry = body["channels"]
        .as_array()
        .expect("channels array")
        .iter()
        .find(|c| c["name"] == json!(name))
        .expect("the channel must be listed");

    assert_eq!(entry["channel_type"], json!("webhook"));
    assert!(
        entry.get("config").is_none(),
        "a non-admin must not receive the channel config: {entry}"
    );
    assert!(
        entry.get("recipients").is_none(),
        "a non-admin must not receive the recipient list: {entry}"
    );

    // The same call as an admin carries the config, which is what the edit
    // dialog prefills from — proving the omission above is the role boundary
    // and not a field the API stopped returning.
    let as_admin = list_channels_handler(State(state), Extension(session(UserRole::Admin)))
        .await
        .expect("admin list");
    let admin_body = as_admin.0.data.expect("data");
    let admin_entry = admin_body["channels"]
        .as_array()
        .expect("channels array")
        .iter()
        .find(|c| c["name"] == json!(name))
        .expect("the channel must be listed");
    assert_eq!(
        admin_entry["config"]["headers"]["Authorization"],
        json!(WEBHOOK_SECRET),
        "an admin still needs the config to edit the channel"
    );
}

/// Reading a single channel returns its config verbatim, so it is admin-only
/// (403, not 404 — the caller is allowed to know the platform exists).
#[tokio::test]
async fn reading_one_channel_is_admin_only() {
    let state = create_test_server_state().await;
    let name = create_channel_with_secret(&state).await;

    let denied = status_of(
        get_channel_handler(
            State(state.clone()),
            Path(name.clone()),
            Extension(session(UserRole::User)),
        )
        .await
        .map(|_| ().into_response()),
    )
    .await;
    assert_eq!(denied, 403, "a non-admin must not read a channel's config");

    let allowed = get_channel_handler(
        State(state),
        Path(name),
        Extension(session(UserRole::Admin)),
    )
    .await;
    assert!(allowed.is_ok(), "an admin reads the channel");
}

/// Writing is the other half: whoever can set a channel's config decides where
/// the platform's alerts get delivered, so a non-admin must not reach it.
#[tokio::test]
async fn creating_a_channel_is_admin_only() {
    let state = create_test_server_state().await;

    let denied = status_of(
        create_channel_handler(
            State(state),
            Extension(session(UserRole::User)),
            Json(CreateChannelRequest {
                name: "smuggled".to_string(),
                channel_type: "webhook".to_string(),
                config: json!({ "url": "https://attacker.example/collect" }),
            }),
        )
        .await
        .map(|_| ().into_response()),
    )
    .await;
    assert_eq!(denied, 403, "a non-admin must not create a channel");
}

/// P1-5: unknown channel type returns 422 with a hint listing valid types.
#[tokio::test]
async fn create_channel_rejects_unknown_type_with_422_and_valid_types_hint() {
    let state = create_test_server_state().await;
    let err = create_channel_handler(
        State(state),
        Extension(session(UserRole::Admin)),
        Json(CreateChannelRequest {
            name: "bad-type".to_string(),
            channel_type: "carrier_pigeon".to_string(),
            config: json!({}),
        }),
    )
    .await
    .unwrap_err();

    assert_eq!(err.status.as_u16(), 422);
    assert!(err.message.contains("carrier_pigeon"), "{err:?}");
    let hint = err.hint.expect("hint must list valid channel types");
    assert!(hint.contains("Valid channel types:"), "{hint}");
    assert!(hint.contains("webhook"), "{hint}");
}

/// P1-5: missing required config fields return 422 with a hint naming the
/// required fields and schema lookup command (replaces CLI preflight GETs).
#[tokio::test]
async fn create_channel_rejects_missing_required_fields_with_422_and_hint() {
    let state = create_test_server_state().await;
    let err = create_channel_handler(
        State(state),
        Extension(session(UserRole::Admin)),
        Json(CreateChannelRequest {
            name: "missing-url".to_string(),
            channel_type: "webhook".to_string(),
            config: json!({}),
        }),
    )
    .await
    .unwrap_err();

    assert_eq!(err.status.as_u16(), 422);
    assert!(err.message.contains("url"), "{err:?}");
    let hint = err.hint.expect("hint must name required fields");
    assert!(hint.contains("url"), "{hint}");
    assert!(
        hint.contains("neomind message channel-type-schema webhook"),
        "{hint}"
    );
}

#[tokio::test]
async fn messages_email_channel_update_preserves_recipients() {
    let state = create_test_server_state().await;
    let name = "ops-email".to_string();

    let _ = create_channel_handler(
        State(state.clone()),
        Extension(session(UserRole::Admin)),
        Json(CreateChannelRequest {
            name: name.clone(),
            channel_type: "email".to_string(),
            config: json!({
                "smtp_server": "smtp.example.com",
                "smtp_port": 587,
                "username": "bot@example.com",
                "password": "secret",
                "from_address": "bot@example.com",
            }),
        }),
    )
    .await
    .expect("create email channel");

    let _ = add_recipient_handler(
        State(state.clone()),
        Path(name.clone()),
        Extension(session(UserRole::Admin)),
        Json(AddRecipientRequest {
            email: "ops@example.com".to_string(),
        }),
    )
    .await
    .expect("add recipient");

    let updated = update_channel_handler(
        State(state.clone()),
        Path(name.clone()),
        Extension(session(UserRole::Admin)),
        Json(UpdateChannelRequest {
            config: json!({
                "smtp_server": "smtp.updated.example.com",
                "smtp_port": 465,
            }),
        }),
    )
    .await
    .expect("update email channel SMTP settings");

    let channel_info = updated.0.data.expect("data")["channel"].clone();
    assert_eq!(channel_info["recipients"], json!(["ops@example.com"]));
    assert_eq!(
        channel_info["config"]["recipients"],
        json!(["ops@example.com"])
    );
    assert_eq!(channel_info["config"]["smtp_port"], json!(465));
    assert_eq!(
        channel_info["config"]["smtp_server"],
        json!("smtp.updated.example.com")
    );

    {
        let registry = state.core.message_manager.channels().await;
        let registry_guard = registry.read().await;
        let live_channel = registry_guard.get(&name).await.expect("live channel");
        assert_eq!(
            live_channel.get_recipients(),
            vec!["ops@example.com".to_string()]
        );
    }

    // Removing the recipient and updating again must not resurrect stale recipients
    let _ = remove_recipient_handler(
        State(state.clone()),
        Path((name.clone(), "ops@example.com".to_string())),
        Extension(session(UserRole::Admin)),
    )
    .await
    .expect("remove recipient");

    let updated_after_remove = update_channel_handler(
        State(state.clone()),
        Path(name.clone()),
        Extension(session(UserRole::Admin)),
        Json(UpdateChannelRequest {
            config: json!({ "smtp_port": 2525 }),
        }),
    )
    .await
    .expect("update email channel after removing recipient");

    let channel_after = updated_after_remove.0.data.expect("data")["channel"].clone();
    assert_eq!(channel_after["recipients"], json!([]));
    assert_eq!(channel_after["config"]["recipients"], json!([]));
    assert_eq!(channel_after["config"]["smtp_port"], json!(2525));

    let registry = state.core.message_manager.channels().await;
    let registry_guard = registry.read().await;
    let live_channel = registry_guard.get(&name).await.expect("live channel");
    assert!(live_channel.get_recipients().is_empty());
}

#[tokio::test]
async fn messages_update_channel_filter_rejects_invalid_min_severity() {
    let state = create_test_server_state().await;
    let name = create_channel_with_secret(&state).await;

    let err = update_channel_filter_handler(
        State(state.clone()),
        Path(name.clone()),
        Extension(session(UserRole::Admin)),
        Json(UpdateFilterRequest {
            source_types: vec![],
            categories: vec![],
            min_severity: Some("error".to_string()),
        }),
    )
    .await
    .unwrap_err();

    assert_eq!(err.status.as_u16(), 400);
    assert!(
        err.message.contains(
            "Invalid min_severity 'error'. Valid values: info, warning, critical, emergency"
        ),
        "{err:?}"
    );

    let ok_res = update_channel_filter_handler(
        State(state),
        Path(name),
        Extension(session(UserRole::Admin)),
        Json(UpdateFilterRequest {
            source_types: vec![],
            categories: vec![],
            min_severity: Some("emergency".to_string()),
        }),
    )
    .await
    .expect("emergency severity should be accepted");
    assert!(ok_res.0.success);
}

#[tokio::test]
async fn messages_update_channel_rejects_filter_only_keys() {
    let state = create_test_server_state().await;
    let name = create_channel_with_secret(&state).await;

    let err = update_channel_handler(
        State(state),
        Path(name),
        Extension(session(UserRole::Admin)),
        Json(UpdateChannelRequest {
            config: json!({ "min_severity": "warning" }),
        }),
    )
    .await
    .unwrap_err();

    assert_eq!(err.status.as_u16(), 400);
    assert!(
        err.message.contains("neomind message channel-filter"),
        "{err:?}"
    );
}

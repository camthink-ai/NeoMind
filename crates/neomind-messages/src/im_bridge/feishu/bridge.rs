//! `FeishuBridge` — wires `FeishuWsClient` (Task 2) + `FeishuMessenger` (Task 3)
//! into the platform-agnostic `ImBridge` trait.
//!
//! ## Inbound (receive)
//! `start()` hands an async callback to `FeishuWsClient::start_async`. The WS
//! client's read loop invokes that callback with each fully-assembled event
//! JSON's bytes (after shard merge) and awaits its `bool` return value before
//! ACKing the Feishu frame, providing backpressure. The callback parses the
//! Feishu `im.message.receive_v1` payload and — for **text** messages — invokes
//! `bus.publish(ImMessageReceived)`. Non-text messages (image / sticker / file / …)
//! are ignored with a debug log (and acknowledged so Feishu does not retry them);
//! malformed payloads log a warn and never panic.
//!
//! ## Outbound (reply)
//! `reply()` delegates to `FeishuMessenger::send_text`, which does the
//! `tenant_access_token` + `im/v1/messages` REST dance and returns the platform
//! `message_id` (for M2 streaming edit / thread binding).
//!
//! ## Deep-link
//! Feishu has no `t.me/<bot>?start=<token>`-style deep-link / QR invite scheme,
//! so `deep_link` is **not** overridden — the trait default returns `None`.
//! Session binding still works: the user manually sends `/start <token>` in the
//! Feishu chat, which arrives here as a normal text `ImMessageReceived` and is
//! handled by the M2a `ImRouter` exactly like Telegram's `/start`. The only
//! thing missing is the QR code (acceptable — Feishu bots aren't joinable by
//! link the way Telegram bots are).
//!
//! ## Why `start()` returns immediately
//! Unlike `TelegramBridge::start` (which runs its long-poll loop inline and so
//! blocks the spawned task until `stop()`), `FeishuWsClient::start` spawns its
//! own connect/ping/dispatch task internally and returns `()` immediately. So
//! `FeishuBridge::start` returns `Ok(())` right after wiring the handler — the
//! WS loop keeps running for as long as the `Arc<FeishuWsClient>` (held by this
//! bridge, held by the registry) stays alive. `stop()` flips the client's
//! running flag + aborts its task.

use super::messaging::FeishuMessenger;
use super::ws::FeishuWsClient;
use crate::im_bridge::{ImBridge, ImPlatform};
use async_trait::async_trait;
use neomind_core::event::NeoMindEvent;
use neomind_core::eventbus::EventBus;
use serde_json::Value;
use std::sync::Arc;

/// Feishu (Lark) two-way IM bridge: WS receive + REST reply.
pub struct FeishuBridge {
    /// Inbound: WS long-connection client (own spawned task). Stored as `Arc`
    /// because `FeishuWsClient::start` takes `self: Arc<Self>`.
    ws_client: Arc<FeishuWsClient>,
    /// Outbound: REST messenger. `send_text` takes `&self`, so no `Arc` needed.
    messenger: FeishuMessenger,
}

impl FeishuBridge {
    pub fn new(
        app_id: impl Into<String>,
        app_secret: impl Into<String>,
        domain: Option<String>,
    ) -> Self {
        let app_id = app_id.into();
        let app_secret = app_secret.into();
        // Normalize domain: empty/None -> default; missing scheme -> prepend https://
        // (avoids reqwest "relative URL without a base" when callers pass a bare/empty host)
        let domain = normalize_domain(domain);
        let ws_client = Arc::new(FeishuWsClient::new(
            app_id.clone(),
            app_secret.clone(),
            Some(domain.clone()),
        ));
        let messenger = FeishuMessenger::new(app_id, app_secret, Some(domain));
        Self {
            ws_client,
            messenger,
        }
    }
    /// Connection liveness check (delegates to the underlying WS client).
    pub fn is_running(&self) -> bool {
        self.ws_client.is_running()
    }
}

/// Normalize the Feishu open-platform domain:
/// - `None` / empty / whitespace -> default `https://open.feishu.cn`
/// - value without a scheme -> `https://` prepended (after stripping trailing slashes).
fn normalize_domain(domain: Option<String>) -> String {
    const DEFAULT: &str = "https://open.feishu.cn";
    let Some(d) = domain else {
        return DEFAULT.to_string();
    };
    let d = d.trim().trim_end_matches('/');
    if d.is_empty() {
        return DEFAULT.to_string();
    }
    if d.starts_with("http://") || d.starts_with("https://") {
        d.to_string()
    } else {
        format!("https://{d}")
    }
}

#[async_trait]
impl ImBridge for FeishuBridge {
    fn platform(&self) -> ImPlatform {
        ImPlatform::Feishu
    }

    async fn start(self: Arc<Self>, bus: Arc<EventBus>) -> anyhow::Result<()> {
        let bus_for_handler = bus;
        let event_handler = move |payload: Vec<u8>| {
            let bus = bus_for_handler.clone();
            async move { process_event(&payload, &bus).await != EventOutcome::PublishFailed }
        };
        self.ws_client.clone().start_async(event_handler).await;
        Ok(())
    }

    async fn stop(&self) -> anyhow::Result<()> {
        self.ws_client.stop().await;
        Ok(())
    }

    async fn reply(&self, chat_id: &str, text: &str) -> anyhow::Result<Option<String>> {
        tracing::info!(chat_id, text_len = text.len(), "feishu reply -> send_text");
        match self.messenger.send_text(chat_id, text).await {
            Ok(mid) => {
                tracing::info!(chat_id, message_id = ?mid, "feishu reply send_text ok");
                Ok(mid)
            }
            Err(e) => {
                let scrubbed = crate::manager::scrub_credentials(&e.to_string());
                tracing::warn!(error = %scrubbed, chat_id, "feishu reply send_text failed");
                Err(anyhow::anyhow!("{scrubbed}"))
            }
        }
    }

    // deep_link intentionally NOT overridden: Feishu has no deep-link / QR
    // invite scheme (see module docs). Trait default returns None.

    fn is_running(&self) -> bool {
        FeishuBridge::is_running(self)
    }
}

// ─────────────────────────── event parsing ───────────────────────────

/// Fields extracted from a Feishu `im.message.receive_v1` text/post message.
#[derive(Debug, PartialEq, Eq)]
struct ParsedTextEvent {
    chat_id: String,
    sender_id: String,
    text: String,
    msg_id: String,
    timestamp: i64,
}

/// Outcome of processing one event payload. Used for logging + tests.
#[derive(Debug, PartialEq, Eq)]
enum EventOutcome {
    /// Text message → `ImMessageReceived` published.
    Published,
    /// EventBus had no active subscribers (do not send false 200 ACK).
    PublishFailed,
    /// Non-text `message_type` (image / sticker / file / …) — ignored by design.
    NonText,
    /// Ignored event (non-user sender such as bot/app, or non-receive event type).
    Ignored,
    /// Malformed JSON or missing required fields — logged as warn, not panic.
    Malformed,
}

/// Parse one Feishu event payload and — for text/post messages — publish
/// `ImMessageReceived` on `bus`.
async fn process_event(payload: &[u8], bus: &EventBus) -> EventOutcome {
    let v: Value = match serde_json::from_slice(payload) {
        Ok(v) => v,
        Err(e) => {
            tracing::warn!(error = %e, "feishu event JSON parse failed; dropping");
            return EventOutcome::Malformed;
        }
    };

    let message = match v.get("event").and_then(|e| e.get("message")) {
        Some(m) => m,
        None => {
            tracing::warn!("feishu event missing `event.message`; dropping");
            return EventOutcome::Malformed;
        }
    };

    // When header is present, only accept `im.message.receive_v1` events.
    if let Some(event_type) = v
        .get("header")
        .and_then(|h| h.get("event_type"))
        .and_then(|x| x.as_str())
    {
        if event_type != "im.message.receive_v1" {
            tracing::debug!(event_type = %event_type, "feishu non-message event_type ignored");
            return EventOutcome::Ignored;
        }
    }

    let message_type = message
        .get("message_type")
        .and_then(|x| x.as_str())
        .unwrap_or("");
    if message_type != "text" && message_type != "post" {
        tracing::debug!(message_type = %message_type, "feishu non-text message ignored");
        return EventOutcome::NonText;
    }

    // Reject non-user senders (e.g. "app" / "bot") to stop bot echo loops.
    let sender_type = v
        .get("event")
        .and_then(|e| e.get("sender"))
        .and_then(|s| s.get("sender_type"))
        .and_then(|x| x.as_str())
        .unwrap_or("");
    // Note: keep tolerant for minimal unit-test fixtures that omit sender_type when testing parser directly,
    // while process_event rejects explicit non-user senders (and missing sender_type on real events).
    if sender_type != "user" {
        tracing::debug!(
            sender_type = %sender_type,
            "feishu non-user sender ignored"
        );
        return EventOutcome::Ignored;
    }

    let parsed = match extract_message_fields(&v, message_type) {
        Some(p) => p,
        None => {
            if message_type == "post" {
                tracing::debug!("feishu post message contained no extractable text");
                return EventOutcome::NonText;
            }
            tracing::warn!("feishu text event missing required fields; dropping");
            return EventOutcome::Malformed;
        }
    };

    tracing::info!(
        chat_id = %parsed.chat_id,
        sender_id = %parsed.sender_id,
        text_len = parsed.text.len(),
        "feishu text event -> publishing ImMessageReceived"
    );

    let published = match tokio::time::timeout(
        std::time::Duration::from_secs(4),
        bus.publish(NeoMindEvent::ImMessageReceived {
            platform: "feishu".into(),
            im_chat_id: parsed.chat_id,
            sender_id: parsed.sender_id,
            text: parsed.text,
            msg_id: parsed.msg_id,
            timestamp: parsed.timestamp,
        }),
    )
    .await
    {
        Ok(ok) => ok,
        Err(_) => {
            tracing::warn!("feishu event bus.publish timed out");
            false
        }
    };
    if published {
        EventOutcome::Published
    } else {
        tracing::warn!("feishu event bus.publish returned false (no subscribers)");
        EventOutcome::PublishFailed
    }
}

/// Strip Feishu group-chat mention placeholders (`@_user_1`, `@_user_2`, …)
/// while preserving newlines and surrounding message structure.
fn strip_feishu_mentions(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(idx) = rest.find("@_user_") {
        let after_prefix = &rest[idx + "@_user_".len()..];
        let digit_len = after_prefix
            .bytes()
            .take_while(|b| b.is_ascii_digit())
            .count();
        if digit_len == 0 {
            let cut = idx + "@_user_".len();
            out.push_str(&rest[..cut]);
            rest = &rest[cut..];
            continue;
        }
        out.push_str(&rest[..idx]);
        let mut remainder = &after_prefix[digit_len..];
        if (out.is_empty() || out.ends_with([' ', '\n', '\t'])) && remainder.starts_with(' ') {
            remainder = &remainder[1..];
        }
        rest = remainder;
    }
    out.push_str(rest);
    out.trim().to_string()
}

/// Convert Feishu `create_time` (milliseconds since epoch) to Unix seconds.
fn normalize_feishu_timestamp(raw: i64) -> i64 {
    if raw >= 1_000_000_000_000 {
        raw / 1000
    } else {
        raw
    }
}

/// Extract readable plain text from a Feishu `post` rich-text JSON payload.
fn extract_post_text(content: &Value) -> Option<String> {
    let body = if content.get("content").and_then(|c| c.as_array()).is_some() {
        content
    } else {
        let obj = content.as_object()?;
        obj.get("zh_cn").or_else(|| obj.get("en_us")).or_else(|| {
            obj.values()
                .find(|v| v.get("content").and_then(|c| c.as_array()).is_some())
        })?
    };

    let mut lines = Vec::new();
    if let Some(title) = body
        .get("title")
        .and_then(|t| t.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        lines.push(title.to_string());
    }

    if let Some(rows) = body.get("content").and_then(|c| c.as_array()) {
        for row in rows {
            let Some(elems) = row.as_array() else {
                continue;
            };
            let mut line = String::new();
            for elem in elems {
                let tag = elem.get("tag").and_then(|t| t.as_str()).unwrap_or("");
                match tag {
                    "text" => {
                        if let Some(t) = elem.get("text").and_then(|v| v.as_str()) {
                            line.push_str(t);
                        }
                    }
                    "a" => {
                        if let Some(t) = elem
                            .get("text")
                            .and_then(|v| v.as_str())
                            .filter(|s| !s.is_empty())
                            .or_else(|| elem.get("href").and_then(|v| v.as_str()))
                        {
                            line.push_str(t);
                        }
                    }
                    "at" => {
                        if let Some(name) = elem
                            .get("user_name")
                            .or_else(|| elem.get("user_id"))
                            .and_then(|v| v.as_str())
                            .filter(|s| !s.is_empty())
                        {
                            if !name.starts_with("@_user_") {
                                if !line.is_empty() && !line.ends_with(' ') {
                                    line.push(' ');
                                }
                                if !name.starts_with('@') {
                                    line.push('@');
                                }
                                line.push_str(name);
                            }
                        }
                    }
                    _ => {}
                }
            }
            let cleaned = line.trim();
            if !cleaned.is_empty() {
                lines.push(cleaned.to_string());
            }
        }
    }

    let joined = strip_feishu_mentions(&lines.join("\n"));
    if joined.is_empty() {
        None
    } else {
        Some(joined)
    }
}

/// Extract text-message fields from an already-decoded event payload.
#[cfg_attr(not(test), allow(dead_code))]
fn extract_text_fields(root: &Value) -> Option<ParsedTextEvent> {
    extract_message_fields(root, "text")
}

fn extract_message_fields(root: &Value, message_type: &str) -> Option<ParsedTextEvent> {
    let event = root.get("event")?;
    let message = event.get("message")?;

    let chat_id = message.get("chat_id").and_then(|x| x.as_str())?.to_string();
    let msg_id = message
        .get("message_id")
        .and_then(|x| x.as_str())?
        .to_string();

    // content is a JSON-encoded *string* (nested), not a nested object.
    let content_str = message.get("content").and_then(|x| x.as_str())?;
    let content: Value = serde_json::from_str(content_str).ok()?;
    let text = if message_type == "post" {
        extract_post_text(&content)?
    } else {
        let raw = content.get("text").and_then(|x| x.as_str())?;
        let cleaned = strip_feishu_mentions(raw);
        if cleaned.is_empty() {
            return None;
        }
        cleaned
    };

    // sender: prefer open_id, fall back to union_id / user_id. Default empty
    // (bots/system messages may omit sender_id entirely).
    let sender_id = event
        .get("sender")
        .and_then(|s| s.get("sender_id"))
        .and_then(|sid| {
            sid.get("open_id")
                .or_else(|| sid.get("union_id"))
                .or_else(|| sid.get("user_id"))
                .and_then(|x| x.as_str())
        })
        .map(|s| s.to_string())
        .unwrap_or_default();

    let timestamp = message
        .get("create_time")
        .and_then(|x| x.as_str())
        .or_else(|| {
            root.get("header")
                .and_then(|h| h.get("create_time"))
                .and_then(|x| x.as_str())
        })
        .and_then(|s| s.parse::<i64>().ok())
        .map(normalize_feishu_timestamp)
        .unwrap_or(0);

    Some(ParsedTextEvent {
        chat_id,
        sender_id,
        text,
        msg_id,
        timestamp,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{extract::State, http::HeaderMap, routing::post, Json, Router};
    use neomind_core::event::NeoMindEvent;
    use neomind_core::eventbus::EventBus;
    use std::net::SocketAddr;
    use std::sync::{
        atomic::{AtomicI64, AtomicU64, Ordering},
        Arc, Mutex,
    };
    use std::time::Duration;
    use tokio::net::TcpListener;

    // ──────────────────────── event parsing tests ────────────────────────

    /// Real-shape `im.message.receive_v1` text-message payload (content is a
    /// nested JSON **string**, exactly as Feishu delivers it on the wire).
    fn text_event_bytes() -> Vec<u8> {
        serde_json::json!({
            "schema": "2.0",
            "header": {
                "event_id": "evt_abc",
                "event_type": "im.message.receive_v1",
                "create_time": "1609459200000",
                "app_id": "cli_test",
                "tenant_key": "t_key"
            },
            "event": {
                "sender": {
                    "sender_id": {
                        "open_id": "ou_sender_1",
                        "union_id": "on_sender_1",
                        "user_id": "u_sender_1"
                    },
                    "sender_type": "user"
                },
                "message": {
                    "message_id": "om_abc123",
                    "root_id": "om_abc123",
                    "parent_id": "",
                    "chat_id": "oc_chat_1",
                    "message_type": "text",
                    "create_time": "1609459200000",
                    "content": "{\"text\":\"hello feishu\"}"
                }
            }
        })
        .to_string()
        .into_bytes()
    }

    /// Text message → publishes `ImMessageReceived` with every field mapped
    /// correctly (the load-bearing test for the event_handler path).
    #[tokio::test]
    async fn process_event_text_publishes_correct_im_message_received() {
        let bus = Arc::new(EventBus::new());
        // subscribe BEFORE publish so the event has a receiver (publish returns
        // false and drops the event if there are no subscribers).
        let mut rx = bus.subscribe();

        let outcome = process_event(&text_event_bytes(), &bus).await;
        assert_eq!(outcome, EventOutcome::Published, "text event must publish");

        let (ev, _meta) = tokio::time::timeout(Duration::from_secs(1), rx.recv())
            .await
            .expect("recv timed out")
            .expect("rx returned none");
        match ev {
            NeoMindEvent::ImMessageReceived {
                platform,
                im_chat_id,
                sender_id,
                text,
                msg_id,
                timestamp,
            } => {
                assert_eq!(platform, "feishu");
                assert_eq!(im_chat_id, "oc_chat_1");
                assert_eq!(sender_id, "ou_sender_1", "sender must prefer open_id");
                assert_eq!(text, "hello feishu", "text comes from nested content JSON");
                assert_eq!(msg_id, "om_abc123");
                assert_eq!(
                    timestamp, 1609459200_i64,
                    "create_time (ms string) normalized to seconds"
                );
            }
            other => panic!("expected ImMessageReceived, got {:?}", other),
        }
    }

    /// Non-text message (image) → `NonText`, never publishes.
    #[tokio::test]
    async fn process_event_non_text_does_not_publish() {
        let bus = Arc::new(EventBus::new());
        let mut rx = bus.subscribe();
        let payload = serde_json::json!({
            "event": {
                "message": {
                    "message_id": "om_img",
                    "chat_id": "oc_c",
                    "message_type": "image",
                    "content": "{\"image_key\":\"img_x\"}"
                }
            }
        })
        .to_string()
        .into_bytes();

        let outcome = process_event(&payload, &bus).await;
        assert_eq!(outcome, EventOutcome::NonText);

        // Nothing published within a short window.
        let res = tokio::time::timeout(Duration::from_millis(150), rx.recv()).await;
        assert!(res.is_err(), "non-text message must NOT publish an event");
    }

    /// Malformed JSON → `Malformed`, never panics.
    #[tokio::test]
    async fn process_event_malformed_json_does_not_panic() {
        let bus = Arc::new(EventBus::new());
        let outcome = process_event(b"not valid json {{{", &bus).await;
        assert_eq!(outcome, EventOutcome::Malformed);
    }

    /// Text type but missing a required field (`chat_id`) → `Malformed`.
    #[tokio::test]
    async fn process_event_text_missing_required_field_is_malformed() {
        let bus = Arc::new(EventBus::new());
        let payload = serde_json::json!({
            "event": {
                "sender": { "sender_type": "user" },
                "message": {
                    "message_type": "text",
                    "message_id": "om_x",
                    "content": "{\"text\":\"hi\"}"
                }
            }
        })
        .to_string()
        .into_bytes();
        let outcome = process_event(&payload, &bus).await;
        assert_eq!(outcome, EventOutcome::Malformed);
    }

    /// `event.message` entirely absent → `Malformed`.
    #[tokio::test]
    async fn process_event_missing_message_node_is_malformed() {
        let bus = Arc::new(EventBus::new());
        let payload = br#"{"schema":"2.0","header":{"event_type":"contact.user.updated_v3"}}"#;
        let outcome = process_event(payload, &bus).await;
        assert_eq!(outcome, EventOutcome::Malformed);
    }

    /// Bot / app sender must be ignored to prevent bot echo loops.
    #[tokio::test]
    async fn process_event_ignores_non_user_sender_and_other_event_types() {
        let bus = Arc::new(EventBus::new());
        let mut rx = bus.subscribe();

        let bot_payload = serde_json::json!({
            "schema": "2.0",
            "header": { "event_type": "im.message.receive_v1" },
            "event": {
                "sender": { "sender_type": "app", "sender_id": { "open_id": "ou_bot" } },
                "message": {
                    "message_id": "om_bot1",
                    "chat_id": "oc_chat_1",
                    "message_type": "text",
                    "content": "{\"text\":\"bot echo\"}"
                }
            }
        })
        .to_string()
        .into_bytes();
        assert_eq!(
            process_event(&bot_payload, &bus).await,
            EventOutcome::Ignored
        );

        let wrong_type_payload = serde_json::json!({
            "schema": "2.0",
            "header": { "event_type": "im.message.recalled_v1" },
            "event": {
                "sender": { "sender_type": "user" },
                "message": {
                    "message_id": "om_rec1",
                    "chat_id": "oc_chat_1",
                    "message_type": "text",
                    "content": "{\"text\":\"recalled\"}"
                }
            }
        })
        .to_string()
        .into_bytes();
        assert_eq!(
            process_event(&wrong_type_payload, &bus).await,
            EventOutcome::Ignored
        );

        let res = tokio::time::timeout(Duration::from_millis(100), rx.recv()).await;
        assert!(res.is_err(), "ignored events must not publish to EventBus");
    }

    // ── pure parser unit tests (no bus, no spawn) ──

    #[test]
    fn extract_text_fields_prefers_open_id() {
        let root: Value = serde_json::from_slice(&text_event_bytes()).unwrap();
        let p = extract_text_fields(&root).expect("parsed");
        assert_eq!(
            p,
            ParsedTextEvent {
                chat_id: "oc_chat_1".into(),
                sender_id: "ou_sender_1".into(),
                text: "hello feishu".into(),
                msg_id: "om_abc123".into(),
                timestamp: 1609459200_i64,
            }
        );
    }

    #[test]
    fn extract_text_fields_falls_back_to_union_id() {
        let root: Value = serde_json::json!({
            "event": {
                "sender": { "sender_id": { "union_id": "on_u" } },
                "message": {
                    "message_id": "om_1", "chat_id": "oc_1", "message_type": "text",
                    "content": "{\"text\":\"x\"}"
                }
            }
        });
        let p = extract_text_fields(&root).unwrap();
        assert_eq!(p.sender_id, "on_u");
    }

    #[test]
    fn extract_text_fields_falls_back_to_user_id_and_defaults_timestamp() {
        // No create_time anywhere → timestamp defaults to 0; only user_id present.
        let root: Value = serde_json::json!({
            "event": {
                "sender": { "sender_id": { "user_id": "9o" } },
                "message": {
                    "message_id": "om_1", "chat_id": "oc_1", "message_type": "text",
                    "content": "{\"text\":\"hi\"}"
                }
            }
        });
        let p = extract_text_fields(&root).unwrap();
        assert_eq!(p.sender_id, "9o");
        assert_eq!(p.timestamp, 0, "missing create_time → 0");
    }

    #[test]
    fn extract_text_fields_content_not_a_string_returns_none() {
        // If content were a nested object (it never is on the wire, but defend),
        // we refuse rather than silently dropping the text.
        let root: Value = serde_json::json!({
            "event": {
                "message": {
                    "message_id": "om_1", "chat_id": "oc_1", "message_type": "text",
                    "content": { "text": "hi" }
                }
            }
        });
        assert!(extract_text_fields(&root).is_none());
    }

    // ──────────────────────── reply (REST) tests ────────────────────────
    //
    // Reuses the messaging.rs mock pattern: axum server with the two Feishu REST
    // endpoints, returning a fixed `message_id`. Asserts `FeishuBridge::reply`
    // delegates to `FeishuMessenger::send_text` and surfaces the returned id.

    /// Body the mock `/open-apis/im/v1/messages` handler records.
    #[derive(Debug, Clone, serde::Deserialize)]
    struct SendBody {
        receive_id: String,
        msg_type: String,
        content: String,
    }

    #[derive(Default)]
    struct Shared {
        token_calls: AtomicU64,
        send_calls: AtomicU64,
        last_send_body: Mutex<Option<SendBody>>,
        expire_secs: AtomicI64,
    }

    async fn handle_token(State(shared): State<Arc<Shared>>) -> Json<Value> {
        shared.token_calls.fetch_add(1, Ordering::SeqCst);
        Json(serde_json::json!({
            "code": 0,
            "tenant_access_token": "t_bridge_token",
            "expire": shared.expire_secs.load(Ordering::SeqCst),
        }))
    }

    async fn handle_send(
        State(shared): State<Arc<Shared>>,
        _headers: HeaderMap,
        Json(body): Json<SendBody>,
    ) -> Json<Value> {
        shared.send_calls.fetch_add(1, Ordering::SeqCst);
        *shared.last_send_body.lock().unwrap() = Some(body);
        Json(serde_json::json!({
            "code": 0,
            "data": { "message_id": "om_reply_1" }
        }))
    }

    struct BridgeServer {
        addr: SocketAddr,
        shared: Arc<Shared>,
    }

    impl BridgeServer {
        async fn start() -> Self {
            let shared = Arc::new(Shared {
                expire_secs: AtomicI64::new(7200),
                ..Default::default()
            });
            let app = Router::new()
                .route(
                    "/open-apis/auth/v3/tenant_access_token/internal",
                    post(handle_token),
                )
                .route("/open-apis/im/v1/messages", post(handle_send))
                .with_state(shared.clone());
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let addr = listener.local_addr().unwrap();
            tokio::spawn(async move {
                axum::serve(listener, app).await.unwrap();
            });
            Self { addr, shared }
        }

        fn base_url(&self) -> String {
            format!("http://{}", self.addr)
        }

        fn send_calls(&self) -> u64 {
            self.shared.send_calls.load(Ordering::SeqCst)
        }

        fn last_send_body(&self) -> SendBody {
            self.shared
                .last_send_body
                .lock()
                .unwrap()
                .clone()
                .expect("no send body recorded")
        }
    }

    /// `reply` delegates to the messenger, posts the nested-JSON content, and
    /// returns the platform `message_id`.
    #[tokio::test]
    async fn reply_delegates_to_messenger_and_returns_message_id() {
        let server = BridgeServer::start().await;
        let bridge = FeishuBridge::new("aid", "asec", Some(server.base_url()));

        let msg_id = bridge
            .reply("oc_chat_9", "hello reply")
            .await
            .expect("reply ok");

        assert_eq!(msg_id.as_deref(), Some("om_reply_1"));
        assert_eq!(
            server.send_calls(),
            1,
            "exactly one POST /open-apis/im/v1/messages"
        );

        let body = server.last_send_body();
        assert_eq!(body.receive_id, "oc_chat_9");
        assert_eq!(body.msg_type, "text");
        // content is a JSON-encoded *string* whose inner object carries the text.
        let inner: Value = serde_json::from_str(&body.content).expect("content is JSON string");
        assert_eq!(
            inner.get("text").and_then(|v| v.as_str()),
            Some("hello reply")
        );
    }

    /// `platform()` reports Feishu; `deep_link` falls back to the trait default
    /// (None) because Feishu has no deep-link scheme.
    #[tokio::test]
    async fn platform_is_feishu_and_deep_link_is_none() {
        let bridge = FeishuBridge::new("a", "s", None);
        assert_eq!(bridge.platform(), ImPlatform::Feishu);
        // deep_link is the trait default (not overridden) → None.
        assert_eq!(bridge.deep_link("tok").await, None);
    }

    #[test]
    fn strip_feishu_mentions_and_normalize_domain() {
        assert_eq!(strip_feishu_mentions("@_user_1 hello"), "hello");
        assert_eq!(
            strip_feishu_mentions("hi @_user_1 @_user_2 there"),
            "hi there"
        );
        assert_eq!(strip_feishu_mentions("@_user_12\nline2"), "line2");
        assert_eq!(strip_feishu_mentions("@_user_abc"), "@_user_abc");
        assert_eq!(
            normalize_domain(Some("open.larksuite.com/".into())),
            "https://open.larksuite.com"
        );
    }

    #[tokio::test]
    async fn process_event_post_rich_text_publishes_and_publish_failure_nacks() {
        let bus = Arc::new(EventBus::new());
        let post_content = serde_json::json!({
            "zh_cn": {
                "title": "Alert",
                "content": [[
                    {"tag": "at", "user_name": "@_user_1"},
                    {"tag": "text", "text": "@_user_1 check sensor "},
                    {"tag": "a", "text": "link", "href": "https://example.com"}
                ]]
            }
        })
        .to_string();
        let payload = serde_json::json!({
            "schema": "2.0",
            "header": { "event_type": "im.message.receive_v1" },
            "event": {
                "sender": { "sender_type": "user", "sender_id": { "open_id": "ou_1" } },
                "message": {
                    "message_id": "om_post_1",
                    "chat_id": "oc_1",
                    "message_type": "post",
                    "create_time": "1700000000000",
                    "content": post_content
                }
            }
        })
        .to_string()
        .into_bytes();

        // With no bus subscribers, process_event returns PublishFailed (no false 200 ACK).
        assert_eq!(
            process_event(&payload, &bus).await,
            EventOutcome::PublishFailed
        );

        let mut rx = bus.subscribe();
        assert_eq!(process_event(&payload, &bus).await, EventOutcome::Published);
        let (ev, _) = rx.recv().await.unwrap();
        match ev {
            NeoMindEvent::ImMessageReceived {
                text, timestamp, ..
            } => {
                assert_eq!(text, "Alert\ncheck sensor link");
                assert_eq!(timestamp, 1700000000);
            }
            other => panic!("unexpected: {other:?}"),
        }
    }

    #[tokio::test]
    async fn mention_only_text_message_is_ignored() {
        let bus = neomind_core::eventbus::EventBus::new();
        let mut rx = bus.subscribe();
        let payload_json = serde_json::json!({
            "schema": "2.0",
            "header": { "event_type": "im.message.receive_v1" },
            "event": {
                "sender": { "sender_type": "user", "sender_id": { "open_id": "ou_1" } },
                "message": {
                    "message_id": "om_ping_1",
                    "chat_id": "oc_1",
                    "message_type": "text",
                    "create_time": "1700000000000",
                    "content": "{\"text\":\"@_user_1  \"}"
                }
            }
        });
        assert!(extract_text_fields(&payload_json).is_none());
        let payload = payload_json.to_string().into_bytes();
        assert_ne!(process_event(&payload, &bus).await, EventOutcome::Published);
        assert!(rx.try_recv().is_none());
    }
}

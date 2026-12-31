//! IM as an outbound `MessageChannel` — the piece that lets a run's outcome
//! reach the chat that started it.
//!
//! Until now the IM bridge could only *reply*: `ImBridge::push` sat on the trait
//! with no callers, and nothing linked a bridge to a `MessageChannel`. A bound
//! chat could start a run and then never hear how it ended.
//!
//! Registering IM as a channel deliberately reuses the existing notification
//! path — the `dispatch_agent_notifications` fan-out, `ChannelFilter`, and the
//! in-app `Message` record that the false-positive feedback hangs off — rather
//! than adding a second delivery mechanism beside it. That is also what makes
//! it reachable: an agent's `notify.channels` is a list of channel *names*, so
//! the only way to be selectable there is to be a channel.

use super::ImPlatform;
use crate::channels::MessageChannel;
use crate::im_bridge::router::ImRouter;
use crate::{Error, Message, MessageSeverity, Result};
use async_trait::async_trait;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

/// The name an agent's `notify.channels` must contain to reach IM.
///
/// Stable by contract: it is persisted inside agent configs.
pub const IM_CHANNEL_NAME: &str = "IM";

/// Resolved IM outbound target ready for delivery check / push.
#[derive(Debug, Clone)]
pub struct ImOutboundTarget {
    pub platform: ImPlatform,
    pub chat_id: String,
    pub bound_agent_id: Option<String>,
}

/// Format a UTC timestamp in the host's local timezone with numeric offset.
pub fn format_local_timestamp(ts: &chrono::DateTime<chrono::Utc>) -> String {
    ts.with_timezone(&chrono::Local)
        .format("%Y-%m-%d %H:%M:%S %:z")
        .to_string()
}

/// Format a human-readable source label, stripping internal `agent-exec:...` prefixes.
pub fn format_display_source(message: &Message) -> String {
    if message.source.starts_with("agent-exec:") {
        if let Some(name) = message
            .metadata
            .as_ref()
            .and_then(|m| m.get("agent_name"))
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            return name.to_string();
        }
        return "Agent".to_string();
    }
    message.source.clone()
}

/// Collect live, allowlisted IM outbound targets from `allowlist ∪ sessions`,
/// deduplicated by `(platform, chat_id)` and filtered by live bridge presence.
pub async fn collect_active_targets(router: &ImRouter) -> Result<Vec<ImOutboundTarget>> {
    let allow_entries = router
        .store()
        .allow_list_entries()
        .map_err(|e| Error::Storage(format!("Failed to list IM allowlist: {e}")))?;
    let sessions = router
        .store()
        .list_sessions()
        .map_err(|e| Error::Storage(format!("Failed to list IM sessions: {e}")))?;

    let registered_platforms: HashSet<ImPlatform> =
        router.registry.list().await.into_iter().collect();
    if registered_platforms.is_empty() {
        return Ok(Vec::new());
    }

    let mut merged: HashMap<(ImPlatform, String), Option<String>> = HashMap::new();

    for (opt_platform, chat_id) in allow_entries {
        match opt_platform {
            Some(p_str) => {
                let Some(platform) = ImPlatform::parse(&p_str) else {
                    tracing::warn!(platform = %p_str, "Unknown IM platform in allowlist, skipping");
                    continue;
                };
                merged.entry((platform, chat_id)).or_insert(None);
            }
            None => {
                // Legacy bare allowlist entry without platform prefix: expand across active platforms.
                for platform in &registered_platforms {
                    merged
                        .entry((platform.clone(), chat_id.clone()))
                        .or_insert(None);
                }
            }
        }
    }

    for (key, record) in sessions {
        let Some((platform_str, chat_id)) = key.split_once(':') else {
            tracing::warn!(key = %key, "IM session key is malformed, skipping");
            continue;
        };
        let Some(platform) = ImPlatform::parse(platform_str) else {
            tracing::warn!(platform = %platform_str, "Unknown IM platform, skipping");
            continue;
        };
        let slot = merged
            .entry((platform, chat_id.to_string()))
            .or_insert(None);
        *slot = (!record.bound_agent_id.trim().is_empty()).then_some(record.bound_agent_id);
    }

    let mut targets = Vec::new();
    for ((platform, chat_id), bound_agent_id) in merged {
        if !registered_platforms.contains(&platform) {
            tracing::debug!(platform = ?platform, "No live bridge for bound chat");
            continue;
        }
        if !router
            .is_chat_allowed_for(platform.as_str(), &chat_id)
            .await
        {
            tracing::debug!(
                chat_id = %chat_id,
                platform = ?platform,
                "IM channel: skipping outbound push to chat not in allowlist"
            );
            continue;
        }
        targets.push(ImOutboundTarget {
            platform,
            chat_id,
            bound_agent_id,
        });
    }

    Ok(targets)
}

/// Fans a `Message` out to every IM chat the operator has bound.
pub struct ImChannel {
    router: Arc<ImRouter>,
}

impl ImChannel {
    pub fn new(router: Arc<ImRouter>) -> Self {
        Self { router }
    }

    /// Plain text, deliberately.
    ///
    /// The IM bridges send with no `parse_mode` (see the module docs on
    /// `im_bridge/telegram.rs`) because their inbound text is user- and
    /// LLM-authored and would trip Telegram's HTML parser. Our text here is
    /// backend-formatted and *could* safely be HTML — but the bridge is what
    /// calls `sendMessage`, and it does not enable parsing, so `<b>` would
    /// arrive literally. `channels/telegram.rs` uses HTML only because it owns
    /// its own send call, which this does not.
    fn format(message: &Message) -> String {
        let (icon, label) = match message.severity {
            MessageSeverity::Info => ("ℹ️", "INFO"),
            MessageSeverity::Warning => ("⚠️", "WARNING"),
            MessageSeverity::Critical => ("🔴", "CRITICAL"),
            MessageSeverity::Emergency => ("🚨", "EMERGENCY"),
        };
        let source = format_display_source(message);
        let ts = format_local_timestamp(&message.timestamp);
        format!(
            "{icon} {}\n\n{}\n\n{label} · {source} · {ts}",
            message.title, message.message,
        )
    }
}

#[async_trait]
impl MessageChannel for ImChannel {
    fn name(&self) -> &str {
        IM_CHANNEL_NAME
    }

    fn channel_type(&self) -> &str {
        "im"
    }

    /// Always "enabled" — there is no persisted toggle for a channel that is
    /// created at boot rather than configured. Whether anyone is actually
    /// listening is answered by the bound-session list, not by this flag.
    fn is_enabled(&self) -> bool {
        true
    }

    async fn send(&self, message: &Message) -> Result<()> {
        const MAX_CONCURRENT_PUSHES: usize = 8;
        // Aligned for chunked sends + 429 Retry-After backoff on long replies.
        const PER_CHAT_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(60);

        let mut candidates = collect_active_targets(&self.router).await?;
        if candidates.is_empty() {
            tracing::debug!("IM channel: no active bound targets, nothing to push");
            return Ok(());
        }

        // Optional metadata scoping:
        // 1) `im_platform` + `im_chat_id` → deliver ONLY to that chat.
        // 2) `agent_id` → prefer sessions explicitly bound to that agent.
        if let Some(meta) = message.metadata.as_ref() {
            if let Some(raw_platform) = meta.get("im_platform").and_then(|v| v.as_str()) {
                let Some(target_platform) = ImPlatform::parse(raw_platform) else {
                    tracing::debug!(platform = %raw_platform, "IM channel: unknown scoped im_platform, skipping");
                    return Ok(());
                };
                candidates.retain(|c| c.platform == target_platform);
            }
            if let Some(target_chat) = meta.get("im_chat_id").and_then(|v| v.as_str()) {
                candidates.retain(|c| c.chat_id == target_chat);
            } else if let Some(target_agent) = meta.get("agent_id").and_then(|v| v.as_str()) {
                let has_exact_match = candidates
                    .iter()
                    .any(|c| c.bound_agent_id.as_deref() == Some(target_agent));
                if has_exact_match {
                    candidates.retain(|c| c.bound_agent_id.as_deref() == Some(target_agent));
                } else {
                    candidates.retain(|c| {
                        c.bound_agent_id
                            .as_deref()
                            .is_none_or(|s| s.trim().is_empty())
                    });
                }
            }
        }

        let mut targets = Vec::new();
        for c in candidates {
            if let Some(bridge) = self.router.registry.get(&c.platform).await {
                targets.push((c.platform, c.chat_id, bridge));
            }
        }

        if targets.is_empty() {
            return Ok(());
        }

        let attempted = targets.len();
        let text = Arc::new(Self::format(message));
        let sem = Arc::new(tokio::sync::Semaphore::new(MAX_CONCURRENT_PUSHES));
        let mut join_set = tokio::task::JoinSet::new();

        for (platform, chat_id, bridge) in targets {
            let sem = sem.clone();
            let text = text.clone();
            join_set.spawn(async move {
                let _permit = sem.acquire_owned().await;
                let label = format!("{}:{}", platform.as_str(), chat_id);
                match tokio::time::timeout(PER_CHAT_TIMEOUT, bridge.push(&chat_id, &text)).await {
                    Ok(Ok(_)) => {
                        tracing::debug!(target = %label, "IM notification delivered");
                        Ok(())
                    }
                    Ok(Err(e)) => {
                        let scrubbed = crate::manager::scrub_credentials(&e.to_string());
                        tracing::warn!(
                            target = %label,
                            error = %scrubbed,
                            "IM notification failed for this chat"
                        );
                        Err(format!("{label}: {scrubbed}"))
                    }
                    Err(_) => {
                        tracing::warn!(
                            target = %label,
                            "IM notification timed out after {}s",
                            PER_CHAT_TIMEOUT.as_secs()
                        );
                        Err(format!("{label}: push timed out"))
                    }
                }
            });
        }

        let mut succeeded = 0usize;
        let mut failures = Vec::new();
        while let Some(res) = join_set.join_next().await {
            match res {
                Ok(Ok(())) => succeeded += 1,
                Ok(Err(err)) => failures.push(err),
                Err(join_err) => failures.push(format!("task failed: {join_err}")),
            }
        }

        if attempted > 0 && succeeded == 0 {
            return Err(Error::SendFailed(format!(
                "All {} IM push attempts failed: {}",
                attempted,
                failures.join("; ")
            )));
        }

        if !failures.is_empty() {
            tracing::warn!(
                succeeded,
                failed = failures.len(),
                attempted,
                failures = %failures.join("; "),
                "IM notification partially failed"
            );
        }

        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::im_bridge::AgentRunner;
    use crate::im_bridge::mock::MockBridge;
    use crate::im_bridge::session_store::{ImSessionStore, SessionKey};
    use async_trait::async_trait;

    /// The outbound channel never drives a session, but `ImRouter` requires a
    /// runner to be constructed.
    struct NoopRunner;

    #[async_trait]
    impl AgentRunner for NoopRunner {
        async fn create_session(&self) -> anyhow::Result<String> {
            Ok("unused".into())
        }
        async fn run(&self, _sid: &str, _text: &str) -> anyhow::Result<String> {
            Ok(String::new())
        }
    }

    fn make_router(store: Arc<ImSessionStore>) -> ImRouter {
        ImRouter::new(
            store,
            Arc::new(NoopRunner),
            Arc::new(|| Box::pin(async { Some("agent-1".to_string()) })),
            None,
        )
    }

    fn notification() -> Message {
        Message::new(
            "agent",
            MessageSeverity::Warning,
            "Agent 'cold room' failed".to_string(),
            "Device error: nothing came back from its bound sources.".to_string(),
            "agent:agent-1".to_string(),
        )
    }

    fn bind(store: &ImSessionStore, platform: &str, chat_id: &str) {
        store
            .get_or_create(
                &SessionKey {
                    platform: platform.to_string(),
                    chat_id: chat_id.to_string(),
                },
                "sess-1",
                "agent-1",
            )
            .unwrap();
    }

    /// The whole point: a run's outcome lands in the chat that can read it.
    #[tokio::test]
    async fn a_message_reaches_every_bound_chat() {
        let tmp = tempfile::tempdir().unwrap();
        let store = Arc::new(ImSessionStore::open(tmp.path()).unwrap());
        bind(&store, "telegram", "111");
        bind(&store, "telegram", "222");

        let router = Arc::new(make_router(store));
        let bridge = MockBridge::new(ImPlatform::Telegram);
        router.registry.register(bridge.clone()).await;

        ImChannel::new(router)
            .send(&notification())
            .await
            .expect("send succeeds");

        let mut chats: Vec<String> = bridge
            .replies_snapshot()
            .into_iter()
            .map(|(chat_id, _)| chat_id)
            .collect();
        chats.sort();
        assert_eq!(chats, vec!["111", "222"], "every bound chat gets it");
    }

    /// A fresh install has nobody bound. That is the normal state, not a
    /// delivery failure — the in-app record already exists.
    #[tokio::test]
    async fn no_bound_sessions_is_a_silent_no_op() {
        let tmp = tempfile::tempdir().unwrap();
        let store = Arc::new(ImSessionStore::open(tmp.path()).unwrap());
        let router = Arc::new(make_router(store));
        let bridge = MockBridge::new(ImPlatform::Telegram);
        router.registry.register(bridge.clone()).await;

        ImChannel::new(router)
            .send(&notification())
            .await
            .expect("empty session list is not an error");

        assert!(bridge.replies_snapshot().is_empty());
    }

    /// The IM bridges send without a `parse_mode`, so HTML would arrive as
    /// literal angle brackets. Guard the formatting choice, not just its output.
    #[tokio::test]
    async fn the_text_is_plain_not_html() {
        let tmp = tempfile::tempdir().unwrap();
        let store = Arc::new(ImSessionStore::open(tmp.path()).unwrap());
        bind(&store, "telegram", "111");

        let router = Arc::new(make_router(store));
        let bridge = MockBridge::new(ImPlatform::Telegram);
        router.registry.register(bridge.clone()).await;

        ImChannel::new(router)
            .send(&notification())
            .await
            .expect("send succeeds");

        let (_, text) = bridge.replies_snapshot().pop().expect("one delivery");
        assert!(
            !text.contains('<') && !text.contains('>'),
            "bridge does not parse markup, so tags would show literally: {text}"
        );
        assert!(
            text.contains("Agent 'cold room' failed"),
            "the title has to survive formatting: {text}"
        );
        assert!(
            text.contains("WARNING"),
            "severity is what tells a failure from a routine completion: {text}"
        );
    }

    /// A bound chat for a bridge the operator has since deleted must not cost
    /// the live chats their notification.
    #[tokio::test]
    async fn a_chat_with_no_live_bridge_does_not_block_the_others() {
        let tmp = tempfile::tempdir().unwrap();
        let store = Arc::new(ImSessionStore::open(tmp.path()).unwrap());
        bind(&store, "telegram", "111");
        bind(&store, "feishu", "999"); // no bridge registered for feishu

        let router = Arc::new(make_router(store));
        let bridge = MockBridge::new(ImPlatform::Telegram);
        router.registry.register(bridge.clone()).await;

        ImChannel::new(router)
            .send(&notification())
            .await
            .expect("a stale session is skipped, not fatal");

        let replies = bridge.replies_snapshot();
        assert_eq!(replies.len(), 1, "the live chat still hears about it");
        assert_eq!(replies[0].0, "111");
    }

    /// End-to-end through the real `MessageManager` fan-out.
    ///
    /// The unit tests above prove `send()` works when called. This proves it
    /// gets *called*: that registering under `IM_CHANNEL_NAME` makes an agent's
    /// `notify.channels: ["IM"]` resolve, that no enabled-override and no
    /// filter stand in the way, and that `target_channels` matching finds it.
    /// Reading the fan-out code suggests all of that; only this shows it.
    #[tokio::test]
    async fn an_agent_notification_routed_to_im_arrives_in_the_chat() {
        use crate::manager::MessageManager;

        let tmp = tempfile::tempdir().unwrap();
        let store = Arc::new(ImSessionStore::open(tmp.path()).unwrap());
        bind(&store, "telegram", "111");

        let router = Arc::new(make_router(store));
        let bridge = MockBridge::new(ImPlatform::Telegram);
        router.registry.register(bridge.clone()).await;

        let manager = MessageManager::new();
        let registry = manager.channels().await;
        registry
            .read()
            .await
            .register(Arc::new(ImChannel::new(router)))
            .await;

        // Exactly what `dispatch_agent_notifications` builds for an agent
        // configured with `--notify '{"channels":["IM"],"on":"always"}'`.
        let mut msg = notification();
        msg.target_channels = Some(vec![IM_CHANNEL_NAME.to_string()]);
        manager.create_message(msg).await.expect("message created");

        let replies = bridge.replies_snapshot();
        assert_eq!(
            replies.len(),
            1,
            "a run routed to the IM channel must reach the bound chat"
        );
        assert_eq!(replies[0].0, "111");

        // Negative control: without it, the assertion above would also pass if
        // the fan-out ignored `target_channels` and hit every channel. An agent
        // that names some *other* channel must leave this one alone.
        let mut other = notification();
        other.title = "Agent 'other' completed".to_string();
        other.target_channels = Some(vec!["some-other-channel".to_string()]);
        manager
            .create_message(other)
            .await
            .expect("message created");

        assert_eq!(
            bridge.replies_snapshot().len(),
            1,
            "a message addressed elsewhere must not reach the IM chat"
        );
    }

    #[tokio::test]
    async fn returns_err_when_all_attempted_pushes_fail() {
        use crate::im_bridge::ImBridge;

        struct FailingBridge;

        #[async_trait]
        impl ImBridge for FailingBridge {
            fn platform(&self) -> ImPlatform {
                ImPlatform::Telegram
            }
            async fn start(
                self: Arc<Self>,
                _bus: Arc<neomind_core::eventbus::EventBus>,
            ) -> anyhow::Result<()> {
                Ok(())
            }
            async fn stop(&self) -> anyhow::Result<()> {
                Ok(())
            }
            async fn reply(&self, _chat_id: &str, _text: &str) -> anyhow::Result<Option<String>> {
                anyhow::bail!("simulated delivery failure")
            }
        }

        let tmp = tempfile::tempdir().unwrap();
        let store = Arc::new(ImSessionStore::open(tmp.path()).unwrap());
        bind(&store, "telegram", "111");
        bind(&store, "telegram", "222");

        let router = Arc::new(make_router(store));
        router.registry.register(Arc::new(FailingBridge)).await;

        let err = ImChannel::new(router)
            .send(&notification())
            .await
            .expect_err("all pushes failing must return Err");
        assert!(err.to_string().contains("All 2 IM push attempts failed"));
    }

    #[tokio::test]
    async fn allowlist_bound_user_receives_push_before_first_session() {
        let tmp = tempfile::tempdir().unwrap();
        let store = Arc::new(ImSessionStore::open(tmp.path()).unwrap());
        // Bound via /start into allowlist, no session created yet.
        store.allow_add_for("telegram", "new-user-1").unwrap();

        let mut allow = HashSet::new();
        allow.insert("telegram:new-user-1".to_string());
        let router = Arc::new(ImRouter::new(
            store,
            Arc::new(NoopRunner),
            Arc::new(|| Box::pin(async { Some("agent-1".to_string()) })),
            Some(allow),
        ));
        let bridge = MockBridge::new(ImPlatform::Telegram);
        router.registry.register(bridge.clone()).await;

        ImChannel::new(router)
            .send(&notification())
            .await
            .expect("send succeeds");

        let replies = bridge.replies_snapshot();
        assert_eq!(replies.len(), 1);
        assert_eq!(replies[0].0, "new-user-1");
    }

    #[tokio::test]
    async fn metadata_im_chat_id_and_agent_id_scope_delivery() {
        let tmp = tempfile::tempdir().unwrap();
        let store = Arc::new(ImSessionStore::open(tmp.path()).unwrap());
        store
            .get_or_create(
                &SessionKey {
                    platform: "telegram".into(),
                    chat_id: "111".into(),
                },
                "s1",
                "agent-1",
            )
            .unwrap();
        store
            .get_or_create(
                &SessionKey {
                    platform: "telegram".into(),
                    chat_id: "222".into(),
                },
                "s2",
                "agent-2",
            )
            .unwrap();

        let router = Arc::new(make_router(store));
        let bridge = MockBridge::new(ImPlatform::Telegram);
        router.registry.register(bridge.clone()).await;
        let ch = ImChannel::new(router);

        // 1) agent_id scoping prefers matching bound_agent_id.
        let mut msg_agent = notification();
        msg_agent.metadata = Some(serde_json::json!({ "agent_id": "agent-2" }));
        ch.send(&msg_agent).await.unwrap();
        assert_eq!(
            bridge
                .replies_snapshot()
                .iter()
                .map(|(c, _)| c.as_str())
                .collect::<Vec<_>>(),
            vec!["222"]
        );

        // 2) im_chat_id scoping overrides to exact chat.
        let mut msg_chat = notification();
        msg_chat.metadata =
            Some(serde_json::json!({ "im_platform": "telegram", "im_chat_id": "111" }));
        ch.send(&msg_chat).await.unwrap();
        assert_eq!(
            bridge
                .replies_snapshot()
                .iter()
                .map(|(c, _)| c.as_str())
                .collect::<Vec<_>>(),
            vec!["222", "111"]
        );
    }

    #[tokio::test]
    async fn agent_scoped_push_falls_back_to_general_chat_with_empty_bound_agent_id() {
        // Without System One (or on general_default fallback), inbound chats
        // persist `bound_agent_id = ""`. Proactive agent_id-scoped pushes must
        // still fall back to those general-chat sessions rather than silently
        // dropping all targets.
        let tmp = tempfile::tempdir().unwrap();
        let store = Arc::new(ImSessionStore::open(tmp.path()).unwrap());
        store
            .get_or_create(
                &SessionKey {
                    platform: "telegram".into(),
                    chat_id: "333".into(),
                },
                "s-general",
                "",
            )
            .unwrap();

        let router = Arc::new(make_router(store));
        let bridge = MockBridge::new(ImPlatform::Telegram);
        router.registry.register(bridge.clone()).await;
        let ch = ImChannel::new(router);

        let mut msg = notification();
        msg.metadata = Some(serde_json::json!({ "agent_id": "agent-coldroom" }));
        ch.send(&msg).await.unwrap();
        assert_eq!(
            bridge
                .replies_snapshot()
                .iter()
                .map(|(c, _)| c.as_str())
                .collect::<Vec<_>>(),
            vec!["333"]
        );
    }

    #[test]
    fn format_strips_agent_exec_prefix_and_uses_agent_name() {
        let mut msg = notification();
        msg.source = "agent-exec:exec-99:IM".into();
        msg.metadata = Some(serde_json::json!({ "agent_name": "Cold Room Monitor" }));
        let formatted = ImChannel::format(&msg);
        assert!(formatted.contains("Cold Room Monitor"), "{formatted}");
        assert!(!formatted.contains("agent-exec:"), "{formatted}");

        msg.metadata = None;
        let fallback = ImChannel::format(&msg);
        assert!(fallback.contains("· Agent ·"), "{fallback}");
        assert!(!fallback.contains("agent-exec:"), "{fallback}");
    }
}

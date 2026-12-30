//! Message manager with persistent storage.
//!
//! Provides a unified interface for creating, tracking, and managing messages
//! with persistent storage using redb.

use std::collections::{BTreeSet, HashMap, VecDeque};
use std::path::Path;
use std::sync::Arc;
use tokio::sync::RwLock;

#[cfg(any(
    feature = "webhook",
    feature = "email",
    feature = "telegram",
    feature = "wecom",
    feature = "dingtalk",
    feature = "slack",
    feature = "feishu"
))]
use super::channels::ChannelFactory;
use super::channels::{ChannelFilter, ChannelRegistry};
use super::error::{Error, Result};
use super::{Message, MessageId, MessageSeverity, MessageStatus};

/// Minimum interval (in seconds) between duplicate messages with the same
/// title + source + severity key. Prevents message bombing from rules engine.
const DEDUP_INTERVAL_SECS: i64 = 60;
/// Maximum deferred Pillar M digest entries held in memory (oldest evicted on overflow).
const MAX_DIGEST_QUEUE: usize = 256;
/// Maximum body length per flushed digest message (safe under Telegram's 4096-char limit).
const MAX_DIGEST_BODY_CHARS: usize = 3400;

/// Resolver callback injected by host layer to provide a shared System One `DecisionRuntime`.
pub type MessageDecisionResolver =
    Arc<dyn Fn() -> Option<Arc<dyn neomind_core::decision::DecisionRuntime>> + Send + Sync>;

/// Persistent message manager with storage backend.
#[derive(Clone)]
pub struct MessageManager {
    /// In-memory cache for fast access
    messages: Arc<RwLock<HashMap<MessageId, Message>>>,
    /// Persistent storage backend
    storage: Arc<RwLock<Option<Arc<neomind_storage::MessageStore>>>>,
    /// Notification channels
    channels: Arc<RwLock<ChannelRegistry>>,
    /// Optional event bus for publishing message events
    event_bus: Arc<RwLock<Option<Arc<neomind_core::EventBus>>>>,
    /// Deduplication cache: (title, source, severity) -> last send timestamp
    dedup_cache: Arc<RwLock<HashMap<String, chrono::DateTime<chrono::Utc>>>>,
    /// Optional System One resolver for Pillar M (`im_outreach_gate`).
    decision_resolver: Arc<RwLock<Option<MessageDecisionResolver>>>,
    /// Bounded ring of recently delivered external messages for redundancy suppression.
    recent_pushed: Arc<RwLock<crate::im_outreach_sysone::RecentPushedRing>>,
    /// Bounded queue of low-priority/quiet-hours deferred messages awaiting digest flush.
    digest_queue: Arc<RwLock<VecDeque<crate::im_outreach_sysone::DigestEntry>>>,
}

impl Default for MessageManager {
    fn default() -> Self {
        Self::new()
    }
}

/// Delivery outcome of [`MessageManager::try_create_message`].
///
/// `create_message` returns `Ok` even when every channel failed (the
/// message is stored; only the push was lost) — callers that keep their own
/// audit records, like the rule engine's history rows, need this report to
/// distinguish "alert delivered" from "alert accepted, delivery lost".
#[derive(Debug, Clone)]
pub struct DeliveryReport {
    /// At least one channel attempted delivery (enabled, passed filter,
    /// routed). False = deduped or no channel was tried.
    pub attempted: bool,
    /// At least one channel acknowledged the send.
    pub delivered_any: bool,
    /// Per-channel failure reasons, "name: error" — empty on success.
    pub failures: Vec<String>,
    /// Set when Pillar M (`im_outreach_gate`) intentionally deferred/suppressed
    /// external channel push (`"in_app_only"`, `"batch_digest"`, `"suppress_redundant"`).
    pub suppressed_by_policy: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum MessagePersistMode {
    Always,
    OnlyIfDelivered,
    Never,
}

impl MessageManager {
    /// Create a new in-memory message manager (no persistence).
    pub fn new() -> Self {
        Self {
            messages: Arc::new(RwLock::new(HashMap::new())),
            storage: Arc::new(RwLock::new(None)),
            channels: Arc::new(RwLock::new(ChannelRegistry::new())),
            event_bus: Arc::new(RwLock::new(None)),
            dedup_cache: Arc::new(RwLock::new(HashMap::new())),
            decision_resolver: Arc::new(RwLock::new(None)),
            recent_pushed: Arc::new(RwLock::new(
                crate::im_outreach_sysone::RecentPushedRing::default(),
            )),
            digest_queue: Arc::new(RwLock::new(VecDeque::new())),
        }
    }

    /// Create a new message manager with persistent storage.
    ///
    /// # Arguments
    /// * `data_dir` - Directory path where the database file will be stored.
    ///   The actual database file will be `{data_dir}/messages.redb`
    pub fn with_storage<P: AsRef<Path>>(data_dir: P) -> Result<Self> {
        let data_dir = data_dir.as_ref();
        std::fs::create_dir_all(data_dir)
            .map_err(|e| Error::Storage(format!("Failed to create data directory: {}", e)))?;

        // Construct the database file path
        let db_path = data_dir.join("messages.redb");

        let store = Arc::new(neomind_storage::MessageStore::open(&db_path).map_err(|e| {
            Error::Storage(format!(
                "Failed to open message store at {:?}: {}",
                db_path, e
            ))
        })?);

        // Load existing messages into memory
        let mut messages = HashMap::new();
        match store.list() {
            Ok(stored_msgs) => {
                tracing::info!("Loading {} messages from storage", stored_msgs.len());
                for stored_msg in stored_msgs {
                    match MessageId::from_string(&stored_msg.id) {
                        Ok(id) => {
                            let msg = Self::stored_to_message(stored_msg);
                            messages.insert(id, msg);
                        }
                        Err(e) => {
                            tracing::warn!("Failed to parse message ID '{}': {}", stored_msg.id, e);
                        }
                    }
                }
                tracing::info!(
                    "Successfully loaded {} messages into memory",
                    messages.len()
                );
            }
            Err(e) => {
                tracing::error!("Failed to load messages from storage: {}", e);
            }
        }

        // Rebuild pending Pillar M digest queue from persisted messages tagged
        // `sysone:batch_digest` without `sysone:digest_flushed` (within 24h) so
        // overnight quiet-hours deferrals survive restarts without widening scope.
        let cutoff = chrono::Utc::now() - chrono::Duration::hours(24);
        let mut rebuilt: Vec<crate::im_outreach_sysone::DigestEntry> = messages
            .values()
            .filter(|m| {
                m.timestamp >= cutoff
                    && matches!(
                        m.status,
                        MessageStatus::Active | MessageStatus::Acknowledged
                    )
                    && m.tags.iter().any(|t| t == "sysone:batch_digest")
                    && !m.tags.iter().any(|t| t == "sysone:digest_flushed")
            })
            .filter_map(|m| {
                let pending_from_meta: Option<Vec<String>> = m
                    .metadata
                    .as_ref()
                    .and_then(|meta| meta.get("pending_digest_channels"))
                    .and_then(|v| v.as_array())
                    .map(|arr| {
                        arr.iter()
                            .filter_map(|s| s.as_str().map(ToOwned::to_owned))
                            .collect()
                    });
                let target_channels = match pending_from_meta {
                    // Explicit empty array means every pending channel was already flushed.
                    Some(chs) if chs.is_empty() => return None,
                    Some(chs) => chs,
                    None => m.target_channels.clone().unwrap_or_default(),
                };
                Some(crate::im_outreach_sysone::DigestEntry {
                    timestamp: m.timestamp,
                    severity: m.severity.as_str().to_string(),
                    source: m.source.clone(),
                    title: m.title.clone(),
                    summary: m.message.chars().take(160).collect(),
                    target_channels,
                    message_id: Some(m.id.to_string()),
                })
            })
            .collect();
        rebuilt.sort_by_key(|e| e.timestamp);
        if rebuilt.len() > MAX_DIGEST_QUEUE {
            let excess = rebuilt.len() - MAX_DIGEST_QUEUE;
            rebuilt.drain(0..excess);
        }

        // Create persistent channel registry
        let channels = ChannelRegistry::with_storage(data_dir)
            .map_err(|e| Error::Storage(format!("Failed to create channel registry: {}", e)))?;

        Ok(Self {
            messages: Arc::new(RwLock::new(messages)),
            storage: Arc::new(RwLock::new(Some(store))),
            channels: Arc::new(RwLock::new(channels)),
            event_bus: Arc::new(RwLock::new(None)),
            dedup_cache: Arc::new(RwLock::new(HashMap::new())),
            decision_resolver: Arc::new(RwLock::new(None)),
            recent_pushed: Arc::new(RwLock::new(
                crate::im_outreach_sysone::RecentPushedRing::default(),
            )),
            digest_queue: Arc::new(RwLock::new(rebuilt.into())),
        })
    }

    /// Inject a System One decision resolver for Pillar M (`im_outreach_gate`).
    pub async fn set_decision_resolver(&self, resolver: MessageDecisionResolver) {
        *self.decision_resolver.write().await = Some(resolver);
    }

    /// Number of low-priority/quiet-hours deferred messages awaiting digest flush.
    pub async fn pending_digest_count(&self) -> usize {
        self.digest_queue.read().await.len()
    }

    fn parse_severity_label(raw: &str) -> MessageSeverity {
        match raw.trim().to_ascii_lowercase().as_str() {
            "emergency" => MessageSeverity::Emergency,
            "critical" => MessageSeverity::Critical,
            "warning" => MessageSeverity::Warning,
            _ => MessageSeverity::Info,
        }
    }

    async fn mark_digest_entries_resolved(
        &self,
        group_entries: &[crate::im_outreach_sysone::DigestEntry],
        flushed_channel: Option<&str>,
    ) {
        for entry in group_entries {
            if let Some(ref mid_str) = entry.message_id
                && let Ok(mid) = MessageId::from_string(mid_str)
            {
                let flushed_msg = {
                    let mut msgs = self.messages.write().await;
                    if let Some(existing) = msgs.get_mut(&mid) {
                        let mut all_channels_flushed = true;
                        if let Some(ch) = flushed_channel
                            && let Some(meta_obj) =
                                existing.metadata.as_mut().and_then(|v| v.as_object_mut())
                            && let Some(arr) = meta_obj
                                .get_mut("pending_digest_channels")
                                .and_then(|v| v.as_array_mut())
                        {
                            arr.retain(|v| v.as_str() != Some(ch));
                            all_channels_flushed = arr.is_empty();
                        } else if flushed_channel.is_none()
                            && let Some(meta_obj) =
                                existing.metadata.as_mut().and_then(|v| v.as_object_mut())
                            && let Some(arr) = meta_obj
                                .get_mut("pending_digest_channels")
                                .and_then(|v| v.as_array_mut())
                        {
                            arr.clear();
                        }
                        if all_channels_flushed
                            && !existing.tags.iter().any(|t| t == "sysone:digest_flushed")
                        {
                            existing.tags.push("sysone:digest_flushed".to_string());
                        }
                        Some(existing.clone())
                    } else {
                        None
                    }
                };
                if let Some(m) = flushed_msg
                    && let Some(store) = self.storage.read().await.clone()
                {
                    let _ = store.insert_async(Self::message_to_stored(&m)).await;
                }
            }
        }
    }

    /// Remove any pending digest entries belonging to `ids` (called when an alert
    /// is dismissed as false_positive, resolved, archived, or deleted).
    async fn prune_digest_queue_for_ids(&self, ids: &[MessageId]) {
        if ids.is_empty() {
            return;
        }
        let id_strs: std::collections::HashSet<String> =
            ids.iter().map(ToString::to_string).collect();
        let mut q = self.digest_queue.write().await;
        q.retain(|e| {
            e.message_id
                .as_ref()
                .is_none_or(|mid| !id_strs.contains(mid))
        });
    }

    /// Flush all queued Pillar M digest entries as consolidated outbound notification(s),
    /// grouping strictly by originating IM channel (never broadcasting one channel's
    /// deferred alerts to another), preserving the highest severity per group,
    /// truncating safely under IM message limits, pruning expired (>24h), terminal/deleted,
    /// or deleted-channel entries, avoiding duplicate in-app spam on disabled/rejected/failing
    /// channels, and re-queueing only temporarily undeliverable groups.
    pub async fn flush_outreach_digest(&self) -> Result<Option<(Message, DeliveryReport)>> {
        let entries: Vec<_> = {
            let mut q = self.digest_queue.write().await;
            if q.is_empty() {
                return Ok(None);
            }
            q.drain(..).collect()
        };

        let cutoff = chrono::Utc::now() - chrono::Duration::hours(24);
        let (within_ttl, expired_entries): (Vec<_>, Vec<_>) =
            entries.into_iter().partition(|e| e.timestamp >= cutoff);
        if !expired_entries.is_empty() {
            self.mark_digest_entries_resolved(&expired_entries, None)
                .await;
        }
        // Drop entries whose underlying stored message was deleted or transitioned
        // to FalsePositive / Resolved / Archived in-app before the digest flushed.
        let (live_entries, dismissed_entries): (Vec<_>, Vec<_>) = {
            let msgs = self.messages.read().await;
            within_ttl.into_iter().partition(|e| {
                let Some(ref mid_str) = e.message_id else {
                    return true;
                };
                let Ok(mid) = MessageId::from_string(mid_str) else {
                    // Synthetic non-UUID test entry: keep untouched.
                    return true;
                };
                msgs.get(&mid).is_some_and(|m| {
                    matches!(
                        m.status,
                        MessageStatus::Active | MessageStatus::Acknowledged
                    )
                })
            })
        };
        if !dismissed_entries.is_empty() {
            self.mark_digest_entries_resolved(&dismissed_entries, None)
                .await;
        }
        if live_entries.is_empty() {
            return Ok(None);
        }

        let mut per_channel: std::collections::BTreeMap<
            String,
            Vec<crate::im_outreach_sysone::DigestEntry>,
        > = std::collections::BTreeMap::new();
        let mut unscoped: Vec<crate::im_outreach_sysone::DigestEntry> = Vec::new();
        for entry in live_entries {
            if entry.target_channels.is_empty() {
                unscoped.push(entry);
            } else {
                let unique: BTreeSet<String> = entry.target_channels.iter().cloned().collect();
                for ch in unique {
                    let mut scoped = entry.clone();
                    scoped.target_channels = vec![ch.clone()];
                    per_channel.entry(ch).or_default().push(scoped);
                }
            }
        }

        let mut groups: Vec<(
            Option<Vec<String>>,
            Vec<crate::im_outreach_sysone::DigestEntry>,
        )> = per_channel
            .into_iter()
            .map(|(ch, list)| (Some(vec![ch]), list))
            .collect();
        if !unscoped.is_empty() {
            groups.push((None, unscoped));
        }

        let mut last_msg: Option<Message> = None;
        let mut combined_report = DeliveryReport {
            attempted: false,
            delivered_any: false,
            failures: Vec::new(),
            suppressed_by_policy: None,
        };
        let mut last_err: Option<crate::error::Error> = None;
        let mut failed_entries: Vec<crate::im_outreach_sysone::DigestEntry> = Vec::new();

        for (target_channels, group_entries) in groups {
            let count = group_entries.len();
            let max_severity = group_entries
                .iter()
                .map(|e| Self::parse_severity_label(&e.severity))
                .max()
                .unwrap_or(MessageSeverity::Info);

            let mut body = format!("Consolidated {count} deferred alert(s)/update(s):");
            let mut omitted = 0usize;
            for (idx, e) in group_entries.iter().enumerate() {
                let line = format!(
                    "\n{}. [{}] {} ({}) — {}",
                    idx + 1,
                    e.severity.to_ascii_uppercase(),
                    e.title,
                    e.source,
                    e.summary
                );
                if body.chars().count() + line.chars().count() > MAX_DIGEST_BODY_CHARS {
                    omitted = count - idx;
                    break;
                }
                body.push_str(&line);
            }
            if omitted > 0 {
                body.push_str(&format!("\n… (+{omitted} more items in dashboard)"));
            }

            let mut digest = Message::rule(
                max_severity,
                format!("[运维摘要 / Digest] {count} 条合并消息"),
                body,
                "system:digest".to_string(),
            );
            let flushed_channel = target_channels
                .as_ref()
                .and_then(|chs| (chs.len() == 1).then(|| chs[0].clone()));
            digest.target_channels = target_channels;
            digest.tags.push("sysone:digest_flush".to_string());
            let unique_dedup = format!(
                "digest:{}:{}",
                chrono::Utc::now().timestamp_millis(),
                uuid::Uuid::new_v4()
            );
            digest.metadata = Some(serde_json::json!({
                "direct_reply": true,
                "digest_count": count,
                "dedup_key": unique_dedup,
            }));

            // Pre-flight target channel check before persisting a new in-app digest row:
            // - Deleted channels are pruned permanently (including `pending_digest_channels`).
            // - Disabled or filter-rejected channels re-queue silently without spamming messages.redb.
            // - Unscoped (`target_channels: None`) digests target human-facing IM channels ONLY
            //   (never duplicating onto machine-to-machine `webhook`/`console`/`memory` channels).
            enum ChannelPreflight {
                Deliver(Option<Vec<String>>),
                DropDeleted,
                RequeueSilently,
            }
            let preflight = {
                let channels = self.channels.read().await;
                if let Some(ref ch) = flushed_channel {
                    if channels.get(ch).await.is_none() {
                        ChannelPreflight::DropDeleted
                    } else if !channels.is_enabled_effective(ch).await
                        || !channels.get_filter(ch).await.matches(&digest)
                    {
                        ChannelPreflight::RequeueSilently
                    } else {
                        ChannelPreflight::Deliver(None)
                    }
                } else {
                    let names = channels.list_names().await;
                    let mut total_im_channels = 0usize;
                    let mut deliverable_im: Vec<String> = Vec::new();
                    for name in &names {
                        let Some(ch) = channels.get(name).await else {
                            continue;
                        };
                        if matches!(ch.channel_type(), "webhook" | "console" | "memory") {
                            continue;
                        }
                        total_im_channels += 1;
                        if channels.is_enabled_effective(name).await
                            && channels.get_filter(name).await.matches(&digest)
                        {
                            deliverable_im.push(name.clone());
                        }
                    }
                    if total_im_channels == 0 {
                        ChannelPreflight::DropDeleted
                    } else if deliverable_im.is_empty() {
                        ChannelPreflight::RequeueSilently
                    } else {
                        ChannelPreflight::Deliver(Some(deliverable_im))
                    }
                }
            };
            match preflight {
                ChannelPreflight::DropDeleted => {
                    self.mark_digest_entries_resolved(&group_entries, flushed_channel.as_deref())
                        .await;
                    continue;
                }
                ChannelPreflight::RequeueSilently => {
                    failed_entries.extend(group_entries);
                    continue;
                }
                ChannelPreflight::Deliver(override_targets) => {
                    if let Some(im_targets) = override_targets {
                        digest.target_channels = Some(im_targets);
                    }
                }
            }

            // Deliver first and persist/broadcast `MessageCreated` ONLY when at least one
            // target channel accepted the digest — prevents phantom EventBus broadcasts
            // and transient `GET /api/messages` exposure during channel outages.
            match self
                .try_create_message_inner(digest, MessagePersistMode::OnlyIfDelivered)
                .await
            {
                Ok((msg, report)) => {
                    combined_report.attempted |= report.attempted;
                    combined_report.delivered_any |= report.delivered_any;
                    combined_report.failures.extend(report.failures);
                    if !report.delivered_any {
                        failed_entries.extend(group_entries);
                    } else {
                        self.mark_digest_entries_resolved(
                            &group_entries,
                            flushed_channel.as_deref(),
                        )
                        .await;
                        last_msg = Some(msg);
                    }
                }
                Err(e) => {
                    failed_entries.extend(group_entries);
                    last_err = Some(e);
                }
            }
        }

        if !failed_entries.is_empty() {
            // Re-coalesce multi-channel entries that failed across >1 channel back into a
            // single `DigestEntry` so `pending_digest_count()` does not inflate K-fold.
            let mut coalesced: Vec<crate::im_outreach_sysone::DigestEntry> = Vec::new();
            for entry in failed_entries {
                if let Some(existing) = coalesced.iter_mut().find(|e| {
                    e.message_id == entry.message_id
                        && e.timestamp == entry.timestamp
                        && e.title == entry.title
                        && e.source == entry.source
                }) {
                    for ch in entry.target_channels {
                        if !existing.target_channels.contains(&ch) {
                            existing.target_channels.push(ch);
                        }
                    }
                } else {
                    coalesced.push(entry);
                }
            }
            let mut q = self.digest_queue.write().await;
            for entry in coalesced.into_iter().rev() {
                if q.len() < MAX_DIGEST_QUEUE {
                    q.push_front(entry);
                }
            }
        }

        match last_msg {
            Some(msg) => Ok(Some((msg, combined_report))),
            None => match last_err {
                Some(e) => Err(e),
                None => Ok(None),
            },
        }
    }

    /// Load persisted channel configurations.
    /// This should be called after creating the MessageManager to restore
    /// previously saved channels.
    pub async fn load_persisted_channels(&self) {
        let channels = self.channels.read().await;
        let configs = channels.load_persisted().await;
        // Need to drop the read lock before acquiring write lock
        drop(channels);

        // First, load all recipients from storage
        {
            let registry = self.channels.read().await;
            registry.load_all_recipients().await;
        }

        // Recreate and register channels from persisted configs
        let mut loaded_count = 0;
        for stored in configs {
            // Add enabled state to config for factory
            let mut config = stored.config.clone();
            if let Some(obj) = config.as_object_mut() {
                obj.insert("enabled".to_string(), serde_json::json!(stored.enabled));
                obj.insert("name".to_string(), serde_json::json!(stored.name));
            }

            // Sync authoritative recipients from recipients table for email channels
            // (including empty `[]` after all recipients are removed).
            if stored.channel_type == "email" {
                let registry = self.channels.read().await;
                let channel_recipients = registry.get_persisted_recipients(&stored.name).await;
                drop(registry);
                if let Some(recips) = channel_recipients
                    && let Some(obj) = config.as_object_mut()
                {
                    obj.insert("recipients".to_string(), serde_json::json!(recips));
                }
            }

            // Create channel using factory based on type
            let channel_result = match stored.channel_type.as_str() {
                #[cfg(feature = "webhook")]
                "webhook" => {
                    let factory = crate::WebhookChannelFactory;
                    factory.create(&config).map(Some)
                }
                #[cfg(feature = "email")]
                "email" => {
                    let factory = crate::EmailChannelFactory;
                    factory.create(&config).map(Some)
                }
                #[cfg(feature = "telegram")]
                "telegram" => {
                    let factory = crate::TelegramChannelFactory;
                    factory.create(&config).map(Some)
                }
                #[cfg(feature = "wecom")]
                "wecom" => {
                    let factory = crate::WeComChannelFactory;
                    factory.create(&config).map(Some)
                }
                #[cfg(feature = "dingtalk")]
                "dingtalk" => {
                    let factory = crate::DingTalkChannelFactory;
                    factory.create(&config).map(Some)
                }
                #[cfg(feature = "slack")]
                "slack" => {
                    let factory = crate::SlackChannelFactory;
                    factory.create(&config).map(Some)
                }
                #[cfg(feature = "feishu")]
                "feishu" => {
                    let factory = crate::FeishuChannelFactory;
                    factory.create(&config).map(Some)
                }
                _ => {
                    tracing::warn!("Unknown channel type: {}, skipping", stored.channel_type);
                    // Type pinned here so a build with every channel feature
                    // disabled (only this arm survives) still infers.
                    Ok::<_, Error>(None)
                }
            };

            match channel_result {
                Ok(Some(channel)) => {
                    let registry = self.channels.write().await;
                    registry
                        .register_with_config(stored.name.clone(), channel, stored.config)
                        .await;
                    // Set enabled state if different from default
                    if !stored.enabled {
                        let _ = registry.set_enabled(&stored.name, false).await;
                    }
                    // Restore filter configuration if not default
                    if stored.filter != ChannelFilter::default()
                        && let Err(e) = registry
                            .set_filter(&stored.name, stored.filter.clone())
                            .await
                    {
                        tracing::warn!(
                            "Failed to restore filter for channel '{}': {}",
                            stored.name,
                            e
                        );
                    }
                    loaded_count += 1;
                    tracing::info!(
                        "Restored channel: {} (type: {}, enabled: {})",
                        stored.name,
                        stored.channel_type,
                        stored.enabled
                    );
                }
                Ok(None) => {
                    // Unknown channel type, already logged
                }
                Err(e) => {
                    tracing::warn!("Failed to recreate channel '{}': {}", stored.name, e);
                }
            }
        }

        if loaded_count > 0 {
            tracing::info!("Successfully restored {} persisted channels", loaded_count);
        }
    }

    /// Convert StoredMessage to Message.
    fn stored_to_message(stored: neomind_storage::StoredMessage) -> Message {
        Message {
            id: MessageId::from_string(&stored.id).unwrap_or_else(|_| MessageId::new()),
            category: stored.category,
            severity: MessageSeverity::from_string(&stored.severity)
                .unwrap_or(MessageSeverity::Info),
            title: stored.title,
            message: stored.message,
            source: stored.source,
            source_type: stored.source_type.unwrap_or_else(|| "system".to_string()),
            timestamp: chrono::DateTime::from_timestamp(stored.timestamp, 0)
                .unwrap_or_else(chrono::Utc::now),
            status: MessageStatus::from_string(&stored.status).unwrap_or(MessageStatus::Active),
            // Hydrate the audit trail back from storage.
            acknowledged_at: stored.acknowledged_at,
            acknowledged_by: stored.acknowledged_by,
            resolved_at: stored.resolved_at,
            metadata: stored.metadata,
            tags: stored.tags.unwrap_or_default(),
            target_channels: None,
        }
    }

    /// Convert Message to StoredMessage.
    fn message_to_stored(msg: &Message) -> neomind_storage::StoredMessage {
        neomind_storage::StoredMessage {
            id: msg.id.to_string(),
            category: msg.category.clone(),
            severity: msg.severity.as_str().to_string(),
            title: msg.title.clone(),
            message: msg.message.clone(),
            source: msg.source.clone(),
            source_type: Some(msg.source_type.clone()),
            status: msg.status.as_str().to_string(),
            tags: if msg.tags.is_empty() {
                None
            } else {
                Some(msg.tags.clone())
            },
            metadata: msg.metadata.clone(),
            timestamp: msg.timestamp.timestamp(),
            // Audit trail: these used to be nulled on EVERY store round-trip,
            // so "who acknowledged this and when" never survived persistence.
            acknowledged_at: msg.acknowledged_at,
            resolved_at: msg.resolved_at,
            acknowledged_by: msg.acknowledged_by.clone(),
        }
    }

    /// Set the event bus for publishing message events.
    pub async fn set_event_bus(&self, event_bus: Arc<neomind_core::EventBus>) {
        *self.event_bus.write().await = Some(event_bus);
    }

    /// Get the channel registry.
    pub async fn channels(&self) -> Arc<RwLock<ChannelRegistry>> {
        self.channels.clone()
    }

    /// Register default channels (currently none - users should create webhook/email channels manually).
    pub async fn register_default_channels(&self) {
        // No default channels registered.
        // Users should create webhook/email channels through the API or UI.
        tracing::info!("MessageManager initialized with no default channels");
    }

    /// Create and send a message.
    ///
    /// Returns `Ok` even when every channel failed — the message IS stored;
    /// only the push was lost (that distinction used to live solely in
    /// logs). Callers that need the delivery outcome to keep their own
    /// records honest (the rule engine's history rows) use
    /// [`MessageManager::try_create_message`].
    pub async fn create_message(&self, message: Message) -> Result<Message> {
        self.try_create_message(message).await.map(|(m, _)| m)
    }

    /// Create and send a message, reporting the delivery outcome.
    pub async fn try_create_message(&self, message: Message) -> Result<(Message, DeliveryReport)> {
        self.try_create_message_inner(message, MessagePersistMode::Always)
            .await
    }

    /// Deliver `message` to its target external channel(s) without persisting an
    /// additional in-app `Message` row or emitting `MessageCreated` (used for
    /// secondary channels `1..N` in a multi-channel fan-out where channel `0`
    /// already persisted the canonical in-app message).
    pub async fn try_deliver_channel_only(&self, message: Message) -> Result<DeliveryReport> {
        let (_, report) = self
            .try_create_message_inner(message, MessagePersistMode::Never)
            .await?;
        Ok(report)
    }

    async fn try_create_message_inner(
        &self,
        message: Message,
        persist_mode: MessagePersistMode,
    ) -> Result<(Message, DeliveryReport)> {
        let id = message.id.clone();
        let _is_active = message.is_active();
        let severity = message.severity;

        // Deduplication: skip if the same alert was sent recently.
        //
        // The fallback key is title+source+severity, but that is not enough
        // for rule alerts: every one of them is titled "Rule Triggered" with
        // source "rule_engine", so two different rules firing seconds apart
        // collapsed into a single key and the second one's push was silently
        // dropped. When the message carries the triggering rule's identity,
        // that identity — not the boilerplate title — is what gets deduped.
        let targets_suffix = match &message.target_channels {
            Some(targets) if !targets.is_empty() => {
                let mut sorted = targets.clone();
                sorted.sort();
                sorted.dedup();
                format!("|targets:{}", sorted.join(","))
            }
            _ => String::new(),
        };
        let dedup_key = if let Some(explicit) = message
            .metadata
            .as_ref()
            .and_then(|m| m.get("dedup_key"))
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            explicit.to_string()
        } else {
            match alert_identity(&message) {
                Some(identity) => {
                    format!(
                        "{}|{}{}",
                        identity,
                        message.severity.as_str(),
                        targets_suffix
                    )
                }
                None => format!(
                    "{}|{}|{}{}",
                    message.title,
                    message.source,
                    message.severity.as_str(),
                    targets_suffix
                ),
            }
        };
        let is_duplicate = {
            // Atomic check-and-mark in ONE write lock scope to prevent TOCTOU
            // races where two concurrent same-key alerts both pass dedup and
            // both fan out to channels.
            let mut cache = self.dedup_cache.write().await;
            let now = chrono::Utc::now();
            if let Some(last_sent) = cache.get(&dedup_key) {
                let elapsed = (now - *last_sent).num_seconds();
                if elapsed < DEDUP_INTERVAL_SECS {
                    tracing::debug!(
                        "Skipping duplicate message '{}' (same key sent {}s ago)",
                        message.title,
                        elapsed
                    );
                    true
                } else {
                    cache.insert(dedup_key.clone(), now);
                    false
                }
            } else {
                cache.insert(dedup_key.clone(), now);
                false
            }
        };

        if is_duplicate {
            if persist_mode == MessagePersistMode::Always {
                // Still store the message, just don't send to channels
                self.messages
                    .write()
                    .await
                    .insert(id.clone(), message.clone());
                if let Some(store) = self.storage.read().await.as_ref() {
                    let stored = Self::message_to_stored(&message);
                    let _ = store.insert_async(stored).await;
                }
            }
            return Ok((
                message,
                DeliveryReport {
                    attempted: false,
                    delivered_any: false,
                    failures: Vec::new(),
                    suppressed_by_policy: None,
                },
            ));
        }

        let mut message = message;
        if persist_mode == MessagePersistMode::Always {
            // Store in memory for all message types (Notification and DataPush)
            self.messages
                .write()
                .await
                .insert(id.clone(), message.clone());

            // Persist to storage if available (for all message types)
            if let Some(store) = self.storage.read().await.as_ref() {
                let stored = Self::message_to_stored(&message);
                store
                    .insert_async(stored)
                    .await
                    .map_err(|e| Error::Storage(format!("Failed to persist message: {}", e)))?;
            }
        }

        // System One triage (or explicit caller) marked this alert as a false
        // positive: keep it persisted in-app for audit/feedback, release dedup so
        // a genuine alert on the same key is not blocked, and notify UI subscribers.
        if message.status == MessageStatus::FalsePositive {
            self.dedup_cache.write().await.remove(&dedup_key);
            if persist_mode != MessagePersistMode::Never
                && let Some(event_bus) = self.event_bus.read().await.as_ref()
            {
                use neomind_core::NeoMindEvent;
                let _ = event_bus
                    .publish(NeoMindEvent::MessageCreated {
                        message_id: id.to_string(),
                        title: message.title.clone(),
                        severity: format!("{:?}", severity).to_lowercase(),
                        message: message.message.clone(),
                        timestamp: message.timestamp.timestamp(),
                    })
                    .await;
            }
            tracing::info!(
                id = %message.id,
                title = %message.title,
                "Persisted false-positive message in-app only; skipping external channel push"
            );
            return Ok((
                message,
                DeliveryReport {
                    attempted: false,
                    delivered_any: false,
                    failures: Vec::new(),
                    suppressed_by_policy: Some("false_positive".to_string()),
                },
            ));
        }

        // Collect matching enabled channels before running Pillar M so in-app-only
        // installs pay 0ms overhead and the channels lock is never held across HTTP `.await`.
        let (channel_names, matching_channels) = {
            let channels = self.channels.read().await;
            let channel_names = channels.list_names().await;
            let mut matched = Vec::new();
            for channel_name in &channel_names {
                let Some(channel) = channels.get(channel_name).await else {
                    continue;
                };
                if !channels.is_enabled_effective(channel_name).await {
                    continue;
                }
                if let Some(targets) = &message.target_channels
                    && !targets.iter().any(|t| t == channel_name)
                {
                    tracing::debug!(
                        "Channel '{}' not in target_channels, skipping",
                        channel_name
                    );
                    continue;
                }
                let filter = channels.get_filter(channel_name).await;
                if !filter.matches(&message) {
                    tracing::debug!(
                        "Channel '{}' filter rejected message '{}'",
                        channel_name,
                        message.title
                    );
                    continue;
                }
                matched.push((channel_name.clone(), channel));
            }
            (channel_names, matched)
        };

        // Surface misconfigured explicit target_channels instead of silently dropping delivery.
        if let Some(targets) = &message.target_channels
            && !targets.is_empty()
            && matching_channels.is_empty()
            && !channel_names.is_empty()
        {
            tracing::warn!(
                targets = ?targets,
                available = ?channel_names,
                title = %message.title,
                "Message target_channels matched no enabled channel; persisted in-app only"
            );
        }

        // Pillar M (`im_outreach_gate`): gate human-facing IM/messaging channel push ONLY;
        // machine-to-machine channels (`webhook`, `console`, `memory`) always deliver immediately
        // so explicit automation webhooks and ops hooks are never silently swallowed.
        let (im_channels, mut delivery_channels): (Vec<_>, Vec<_>) = matching_channels
            .into_iter()
            .partition(|(_, ch)| !matches!(ch.channel_type(), "webhook" | "console" | "memory"));

        let mut im_suppressed_policy: Option<String> = None;
        let mut im_delivery_names: BTreeSet<String> = BTreeSet::new();
        if !im_channels.is_empty() {
            let im_target_names: Vec<String> = im_channels.iter().map(|(n, _)| n.clone()).collect();
            let resolver = self.decision_resolver.read().await.clone();
            let runtime = resolver.and_then(|f| f());
            let mut allow_im_push = true;
            {
                let outreach_cfg = crate::im_outreach_sysone::ImOutreachConfig::from_env_for_model(
                    runtime.as_ref().map(|r| r.model_name()),
                );
                let recent_similar = self
                    .recent_pushed
                    .read()
                    .await
                    .recent_similar_count_for_severity(
                        &message.source,
                        &message.title,
                        message.severity,
                        1800,
                    );
                let verdict = crate::im_outreach_sysone::evaluate_im_outreach(
                    &message,
                    recent_similar,
                    runtime,
                    &outreach_cfg,
                )
                .await;
                if verdict.action != crate::im_outreach_sysone::OutreachAction::PushNow {
                    allow_im_push = false;
                    im_suppressed_policy = Some(verdict.action.as_str().to_string());
                    let tag = format!("sysone:{}", verdict.action.as_str());
                    if !message.tags.contains(&tag) {
                        message.tags.push(tag.clone());
                    }
                    if verdict.action == crate::im_outreach_sysone::OutreachAction::BatchDigest {
                        let mut q = self.digest_queue.write().await;
                        if q.len() >= MAX_DIGEST_QUEUE {
                            // Evict the oldest lowest-severity entry so Info chatter
                            // never drops a queued Critical alert.
                            if let Some((evict_idx, _)) = q
                                .iter()
                                .enumerate()
                                .min_by_key(|(_, e)| Self::parse_severity_label(&e.severity))
                            {
                                q.remove(evict_idx);
                            }
                        }
                        q.push_back(crate::im_outreach_sysone::DigestEntry {
                            timestamp: message.timestamp,
                            severity: message.severity.as_str().to_string(),
                            source: message.source.clone(),
                            title: message.title.clone(),
                            summary: message.message.chars().take(160).collect(),
                            target_channels: im_target_names.clone(),
                            message_id: (persist_mode != MessagePersistMode::Never)
                                .then(|| id.to_string()),
                        });
                    }
                    // Update tags & exact pending IM channel list in place so concurrent
                    // acknowledge/resolve/delete transitions during the HTTP await are
                    // never clobbered AND restarts never widen deferred IM entries to
                    // unscoped broadcast (which would duplicate webhooks or leak across channels).
                    let persist_channels = verdict.action
                        == crate::im_outreach_sysone::OutreachAction::BatchDigest
                        && !im_target_names.is_empty();
                    let updated_msg = {
                        let mut msgs = self.messages.write().await;
                        if let Some(existing) = msgs.get_mut(&id) {
                            if !existing.tags.contains(&tag) {
                                existing.tags.push(tag);
                            }
                            if persist_channels {
                                if !existing
                                    .metadata
                                    .as_ref()
                                    .is_some_and(serde_json::Value::is_object)
                                {
                                    existing.metadata = Some(serde_json::json!({}));
                                }
                                if let Some(obj) = existing
                                    .metadata
                                    .as_mut()
                                    .and_then(serde_json::Value::as_object_mut)
                                {
                                    obj.insert(
                                        "pending_digest_channels".to_string(),
                                        serde_json::json!(im_target_names),
                                    );
                                }
                            }
                            Some(existing.clone())
                        } else {
                            None
                        }
                    };
                    if let Some(ref persisted) = updated_msg
                        && let Some(store) = self.storage.read().await.as_ref()
                    {
                        let stored = Self::message_to_stored(persisted);
                        let _ = store.insert_async(stored).await;
                    }
                    tracing::info!(
                        id = %message.id,
                        action = verdict.action.as_str(),
                        reason = %verdict.reason,
                        fused_reused = verdict.fused_reused,
                        bypass_channels = delivery_channels.len(),
                        "Pillar M handled IM channel message in-app/digest; skipping immediate IM push"
                    );
                }
            }
            if allow_im_push {
                for (name, _) in &im_channels {
                    im_delivery_names.insert(name.clone());
                }
                delivery_channels.extend(im_channels);
            }
        }

        if delivery_channels.is_empty()
            && let Some(policy) = im_suppressed_policy
        {
            // Release dedup key so a later escalation is never blocked by this deferred copy.
            self.dedup_cache.write().await.remove(&dedup_key);
            if persist_mode != MessagePersistMode::Never
                && let Some(event_bus) = self.event_bus.read().await.as_ref()
            {
                use neomind_core::NeoMindEvent;
                let _ = event_bus
                    .publish(NeoMindEvent::MessageCreated {
                        message_id: id.to_string(),
                        title: message.title.clone(),
                        severity: format!("{:?}", severity).to_lowercase(),
                        message: message.message.clone(),
                        timestamp: message.timestamp.timestamp(),
                    })
                    .await;
            }
            return Ok((
                message,
                DeliveryReport {
                    attempted: false,
                    delivered_any: false,
                    failures: Vec::new(),
                    suppressed_by_policy: Some(policy),
                },
            ));
        }

        // Send through channels (don't fail if channels fail - message is already stored)
        let mut send_results: Vec<(String, std::result::Result<(), String>)> = Vec::new();
        let mut tasks: Vec<(String, tokio::task::JoinHandle<Result<()>>)> = Vec::new();
        for (channel_name, channel) in delivery_channels {
            tracing::info!(
                "Sending message through channel '{}' (type: {})",
                channel_name,
                channel.channel_type()
            );

            let msg = message.clone();
            tasks.push((
                channel_name.clone(),
                tokio::spawn(async move {
                    let mut last_err = None;
                    for attempt in 1..=3 {
                        match channel.send(&msg).await {
                            Ok(()) => return Ok(()),
                            Err(e) => {
                                let retryable = is_retryable_error(&e);
                                tracing::warn!(
                                    attempt,
                                    retryable,
                                    error = %crate::manager::scrub_credentials(&e.to_string()),
                                    "channel send attempt failed"
                                );
                                last_err = Some(e);
                                if !retryable || attempt >= 3 {
                                    break;
                                }
                                tokio::time::sleep(std::time::Duration::from_secs(attempt as u64))
                                    .await;
                            }
                        }
                    }
                    Err(last_err.unwrap_or_else(|| {
                        Error::Other(anyhow::anyhow!("send failed without error"))
                    }))
                }),
            ));
        }

        for (channel_name, handle) in tasks {
            match handle.await {
                Ok(Ok(())) => {
                    tracing::info!(
                        "Successfully sent message through channel '{}'",
                        channel_name
                    );
                    send_results.push((channel_name, Ok(())));
                }
                Ok(Err(e)) => {
                    let scrubbed = scrub_credentials(&e.to_string());
                    tracing::warn!(
                        "Failed to send message through channel '{}': {}",
                        channel_name,
                        scrubbed
                    );
                    send_results.push((channel_name, Err(scrubbed)));
                }
                Err(join_err) => {
                    let scrubbed = scrub_credentials(&join_err.to_string());
                    tracing::warn!(
                        "Channel '{}' send task panicked: {}",
                        channel_name,
                        scrubbed
                    );
                    send_results.push((channel_name, Err(scrubbed)));
                }
            }
        }

        // Delivery outcome for the caller (see DeliveryReport): computed
        // once here, reused by the all-failed log below and the return.
        let delivered_im = send_results
            .iter()
            .any(|(name, r)| r.is_ok() && im_delivery_names.contains(name));
        let report = DeliveryReport {
            attempted: !send_results.is_empty(),
            delivered_any: send_results.iter().any(|r| r.1.is_ok()),
            failures: send_results
                .iter()
                .filter_map(|(name, r)| r.as_ref().err().map(|e| format!("{name}: {e}")))
                .collect(),
            suppressed_by_policy: im_suppressed_policy,
        };
        if delivered_im {
            self.recent_pushed.write().await.record(&message);
        }

        // Release the dedup key when nothing was attempted (e.g. no enabled
        // channel matched) or when every attempted channel failed.
        if !report.attempted {
            let mut cache = self.dedup_cache.write().await;
            cache.remove(&dedup_key);
        } else if !report.delivered_any {
            // Release the dedup key: it was marked BEFORE the fan-out to
            // close the concurrent-duplicate window, but with EVERY channel
            // dead the mark now only suppresses the NEXT legitimate alert
            // for the whole DEDUP_INTERVAL — the outage goes quiet exactly
            // when it should be loudest. The in-flight-send window already
            // passed; concurrent duplicates at this point are far less
            // costly than a 60s black hole.
            {
                let mut cache = self.dedup_cache.write().await;
                cache.remove(&dedup_key);
                tracing::warn!(
                    key = %dedup_key,
                    "All channels failed — dedup key released so the next occurrence can retry"
                );
            }
            // Escalated to error with the per-channel reasons: "all channels
            // failed" used to be a single anonymous warn line — the operator
            // could not tell a dead webhook from a revoked token.
            tracing::error!(
                channels = %report.failures.join("; "),
                "ALL notification channels failed for message '{}' (after retries) — message stored, delivery lost",
                message.title
            );
        }

        match persist_mode {
            MessagePersistMode::Never => {
                return Ok((message, report));
            }
            MessagePersistMode::OnlyIfDelivered => {
                if !report.delivered_any {
                    return Ok((message, report));
                }
                self.messages
                    .write()
                    .await
                    .insert(id.clone(), message.clone());
                if let Some(store) = self.storage.read().await.as_ref() {
                    let stored = Self::message_to_stored(&message);
                    store
                        .insert_async(stored)
                        .await
                        .map_err(|e| Error::Storage(format!("Failed to persist message: {}", e)))?;
                }
            }
            MessagePersistMode::Always => {}
        }

        // Publish MessageCreated event to EventBus if configured
        if let Some(event_bus) = self.event_bus.read().await.as_ref() {
            use neomind_core::NeoMindEvent;
            let severity_str = format!("{:?}", severity).to_lowercase();
            let _ = event_bus
                .publish(NeoMindEvent::MessageCreated {
                    message_id: id.to_string(),
                    title: message.title.clone(),
                    severity: severity_str,
                    message: message.message.clone(),
                    timestamp: message.timestamp.timestamp(),
                })
                .await;
            tracing::debug!("Published MessageCreated event for message {}", id);
        }

        // Update dedup cache: ONLY insert when at least one channel delivered
        // (never suppress future alerts when !report.attempted or all failed).
        {
            let mut cache = self.dedup_cache.write().await;
            if report.delivered_any {
                cache.insert(dedup_key, chrono::Utc::now());
            }
            // Prune old entries (keep only last 5 minutes)
            let cutoff = chrono::Utc::now() - chrono::Duration::seconds(DEDUP_INTERVAL_SECS * 5);
            cache.retain(|_, ts| *ts > cutoff);
        }

        tracing::info!(
            "Message created successfully: id={}, title={}, severity={:?}, category={}",
            id,
            message.title,
            severity,
            message.category
        );

        Ok((message, report))
    }

    /// Create a simple alert message.
    pub async fn alert(
        &self,
        severity: MessageSeverity,
        title: String,
        message: String,
        source: String,
    ) -> Result<Message> {
        let msg = Message::alert(severity, title, message, source);
        self.create_message(msg).await
    }

    /// Create a device alert.
    pub async fn device_alert(
        &self,
        severity: MessageSeverity,
        title: String,
        message: String,
        device_id: String,
    ) -> Result<Message> {
        let msg = Message::device(severity, title, message, device_id);
        self.create_message(msg).await
    }

    /// Create a rule alert.
    pub async fn rule_alert(
        &self,
        severity: MessageSeverity,
        title: String,
        message: String,
        rule_id: String,
    ) -> Result<Message> {
        let msg = Message::rule(severity, title, message, rule_id);
        self.create_message(msg).await
    }

    /// Create a system message.
    pub async fn system_message(&self, title: String, message: String) -> Result<Message> {
        let msg = Message::system(title, message);
        self.create_message(msg).await
    }

    /// Get a message by ID.
    pub async fn get_message(&self, id: &MessageId) -> Option<Message> {
        self.messages.read().await.get(id).cloned()
    }

    /// List all messages.
    pub async fn list_messages(&self) -> Vec<Message> {
        let msgs: Vec<Message> = self.messages.read().await.values().cloned().collect();
        msgs
    }

    /// List messages filtered by category.
    pub async fn list_messages_by_category(&self, category: &str) -> Vec<Message> {
        self.messages
            .read()
            .await
            .values()
            .filter(|m| m.category == category)
            .cloned()
            .collect()
    }

    /// List messages filtered by status.
    pub async fn list_messages_by_status(&self, status: MessageStatus) -> Vec<Message> {
        self.messages
            .read()
            .await
            .values()
            .filter(|m| m.status == status)
            .cloned()
            .collect()
    }

    /// List active messages.
    pub async fn list_active_messages(&self) -> Vec<Message> {
        self.list_messages_by_status(MessageStatus::Active).await
    }

    /// Acknowledge a message.
    /// Dismiss an alert as a false positive (002 §3.4).
    pub async fn mark_false_positive(&self, id: &MessageId) -> Result<()> {
        let stored_msg = {
            let mut messages = self.messages.write().await;
            let message = messages
                .get_mut(id)
                .ok_or_else(|| Error::NotFound(format!("Message not found: {}", id)))?;
            if !message.mark_false_positive() {
                return Err(Error::Validation(format!(
                    "cannot mark message {} as false positive in status {:?}",
                    id, message.status
                )));
            }
            Self::message_to_stored(message)
        };

        if let Some(store) = self.storage.read().await.as_ref() {
            store
                .update_async(stored_msg)
                .await
                .map_err(|e| Error::Storage(format!("Failed to update message: {}", e)))?;
        }
        self.prune_digest_queue_for_ids(std::slice::from_ref(id))
            .await;

        Ok(())
    }

    pub async fn acknowledge(&self, id: &MessageId) -> Result<()> {
        // Mutate in-memory, then drop write lock before I/O
        let stored_msg = {
            let mut messages = self.messages.write().await;
            let message = messages
                .get_mut(id)
                .ok_or_else(|| Error::NotFound(format!("Message not found: {}", id)))?;
            if !message.acknowledge() {
                // Illegal transition (e.g. already Resolved/FalsePositive) —
                // refuse instead of silently overwriting the status.
                return Err(Error::Validation(format!(
                    "cannot acknowledge message {} in status {:?}",
                    id, message.status
                )));
            }
            message.acknowledged_by = Some("api".to_string());
            Self::message_to_stored(message)
        };

        // Persist outside lock
        if let Some(store) = self.storage.read().await.as_ref() {
            store
                .update_async(stored_msg)
                .await
                .map_err(|e| Error::Storage(format!("Failed to update message: {}", e)))?;
        }

        // Publish event outside lock
        if let Some(event_bus) = self.event_bus.read().await.as_ref() {
            use neomind_core::NeoMindEvent;
            let _ = event_bus
                .publish(NeoMindEvent::MessageAcknowledged {
                    message_id: id.to_string(),
                    acknowledged_by: "api".to_string(),
                    timestamp: chrono::Utc::now().timestamp(),
                })
                .await;
        }

        Ok(())
    }

    /// Resolve a message.
    pub async fn resolve(&self, id: &MessageId) -> Result<()> {
        let stored_msg = {
            let mut messages = self.messages.write().await;
            let message = messages
                .get_mut(id)
                .ok_or_else(|| Error::NotFound(format!("Message not found: {}", id)))?;
            if !message.resolve() {
                return Err(Error::Validation(format!(
                    "cannot resolve message {} in status {:?}",
                    id, message.status
                )));
            }
            Self::message_to_stored(message)
        };

        if let Some(store) = self.storage.read().await.as_ref() {
            store
                .update_async(stored_msg)
                .await
                .map_err(|e| Error::Storage(format!("Failed to update message: {}", e)))?;
        }
        self.prune_digest_queue_for_ids(std::slice::from_ref(id))
            .await;

        if let Some(event_bus) = self.event_bus.read().await.as_ref() {
            use neomind_core::NeoMindEvent;
            let _ = event_bus
                .publish(NeoMindEvent::MessageResolved {
                    message_id: id.to_string(),
                    timestamp: chrono::Utc::now().timestamp(),
                })
                .await;
        }

        Ok(())
    }

    /// Archive a message.
    pub async fn archive(&self, id: &MessageId) -> Result<()> {
        let stored_msg = {
            let mut messages = self.messages.write().await;
            let message = messages
                .get_mut(id)
                .ok_or_else(|| Error::NotFound(format!("Message not found: {}", id)))?;
            if !message.archive() {
                return Err(Error::Validation(format!(
                    "cannot archive message {} in status {:?}",
                    id, message.status
                )));
            }
            Self::message_to_stored(message)
        };

        if let Some(store) = self.storage.read().await.as_ref() {
            store
                .update_async(stored_msg)
                .await
                .map_err(|e| Error::Storage(format!("Failed to update message: {}", e)))?;
        }
        self.prune_digest_queue_for_ids(std::slice::from_ref(id))
            .await;

        Ok(())
    }

    /// Delete a message.
    pub async fn delete(&self, id: &MessageId) -> Result<()> {
        // Remove from in-memory map first, drop lock, then persist
        self.messages
            .write()
            .await
            .remove(id)
            .ok_or_else(|| Error::NotFound(format!("Message not found: {}", id)))?;
        self.prune_digest_queue_for_ids(std::slice::from_ref(id))
            .await;

        // Delete from storage outside write lock
        if let Some(store) = self.storage.read().await.as_ref() {
            store
                .delete_async(id.to_string())
                .await
                .map_err(|e| Error::Storage(format!("Failed to delete message: {}", e)))?;
        }

        Ok(())
    }

    /// Delete multiple messages.
    pub async fn delete_multiple(&self, ids: &[MessageId]) -> Result<usize> {
        // Remove from in-memory, drop lock, then persist
        let (count, id_strings): (usize, Vec<String>) = {
            let mut messages = self.messages.write().await;
            let mut count = 0;
            let id_strings: Vec<String> = ids
                .iter()
                .map(|id| {
                    if messages.remove(id).is_some() {
                        count += 1;
                    }
                    id.to_string()
                })
                .collect();
            (count, id_strings)
        };
        self.prune_digest_queue_for_ids(ids).await;

        // Delete from storage outside lock
        if let Some(store) = self.storage.read().await.as_ref() {
            for id in id_strings {
                let _ = store.delete_async(id).await;
            }
        }

        Ok(count)
    }

    /// Acknowledge multiple messages.
    pub async fn acknowledge_multiple(&self, ids: &[MessageId]) -> Result<usize> {
        let (count, to_persist): (usize, Vec<neomind_storage::StoredMessage>) = {
            let mut messages = self.messages.write().await;
            let mut count = 0;
            let mut to_persist = Vec::new();

            for id in ids {
                if let Some(message) = messages.get_mut(id) {
                    // Guarded transition (review catch: the single-action
                    // paths got guards, this bulk path was missed) — an
                    // already-Resolved/FalsePositive entry is skipped, not
                    // counted.
                    if message.acknowledge() {
                        message.acknowledged_by = Some("api".to_string());
                        count += 1;
                        to_persist.push(Self::message_to_stored(message));
                    }
                }
            }
            (count, to_persist)
        };

        // Persist outside lock
        if let Some(store) = self.storage.read().await.as_ref() {
            for stored in to_persist {
                let _ = store.update_async(stored).await;
            }
        }

        Ok(count)
    }

    /// Resolve multiple messages.
    pub async fn resolve_multiple(&self, ids: &[MessageId]) -> Result<usize> {
        let (count, to_persist): (usize, Vec<neomind_storage::StoredMessage>) = {
            let mut messages = self.messages.write().await;
            let mut count = 0;
            let mut to_persist = Vec::new();

            for id in ids {
                if let Some(message) = messages.get_mut(id) {
                    // Guarded transition: an already-Resolved/FalsePositive
                    // entry is skipped, not counted as resolved.
                    if message.resolve() {
                        count += 1;
                        to_persist.push(Self::message_to_stored(message));
                    }
                }
            }
            (count, to_persist)
        };

        // Persist outside lock
        if let Some(store) = self.storage.read().await.as_ref() {
            for stored in to_persist {
                let _ = store.update_async(stored).await;
            }
        }
        self.prune_digest_queue_for_ids(ids).await;

        Ok(count)
    }

    /// Get message statistics.
    pub async fn get_stats(&self) -> MessageStats {
        let messages = self.messages.read().await;
        let total = messages.len();
        let active = messages.values().filter(|m| m.is_active()).count();

        let mut by_category = HashMap::new();
        let mut by_severity = HashMap::new();
        let mut by_status = HashMap::new();

        for message in messages.values() {
            *by_category.entry(message.category.clone()).or_insert(0) += 1;
            *by_severity
                .entry(message.severity.as_str().to_string())
                .or_insert(0) += 1;
            *by_status
                .entry(message.status.as_str().to_string())
                .or_insert(0) += 1;
        }

        MessageStats {
            total,
            active,
            by_category,
            by_severity,
            by_status,
        }
    }

    /// Clear all messages (use with caution).
    pub async fn clear(&self) -> Result<()> {
        self.messages.write().await.clear();
        self.digest_queue.write().await.clear();

        // Clear storage
        if let Some(store) = self.storage.read().await.as_ref() {
            store
                .clear()
                .map_err(|e| Error::Storage(format!("Failed to clear messages: {}", e)))?;
        }

        Ok(())
    }

    /// Cleanup old messages.
    pub async fn cleanup_old(&self, older_than_days: i64) -> Result<usize> {
        let cutoff = chrono::Utc::now() - chrono::Duration::days(older_than_days);
        let removed_ids: Vec<MessageId> = {
            let mut messages = self.messages.write().await;
            let mut removed = Vec::new();
            messages.retain(|id, msg| {
                if msg.timestamp < cutoff {
                    removed.push(id.clone());
                    false
                } else {
                    true
                }
            });
            removed
        };
        let count = removed_ids.len();
        self.prune_digest_queue_for_ids(&removed_ids).await;

        // Cleanup from storage
        if let Some(store) = self.storage.read().await.as_ref() {
            store
                .cleanup_old(older_than_days)
                .map_err(|e| Error::Storage(format!("Failed to cleanup messages: {}", e)))?;
        }

        Ok(count)
    }
}

/// Message statistics.
#[derive(Debug, Clone, serde::Serialize)]
pub struct MessageStats {
    pub total: usize,
    pub active: usize,
    pub by_category: HashMap<String, usize>,
    pub by_severity: HashMap<String, usize>,
    pub by_status: HashMap<String, usize>,
}

/// The identity of the *event* behind a message, when its producer supplies
/// one. Rule alerts are the case that needs it: they all share the title
/// "Rule Triggered" and the source "rule_engine", so a title+source dedup key
/// cannot tell two rules apart and drops the second rule's push.
///
/// The `rule_id` / `trigger_source` keys are written by
/// `neomind_rules::chain` (`RULE_ID_KEY`, `TRIGGER_SOURCE_KEY`) and cannot be
/// imported here — neomind-rules depends on this crate, not the other way
/// round. The pair is what makes two alerts distinct: the rule that fired and
/// the source that satisfied its condition, so one rule flapping across ten
/// devices still reports each device while a single device's repeats are
/// suppressed.
/// Determine whether a channel delivery failure is transient and worth retrying.
fn is_retryable_error(err: &Error) -> bool {
    match err {
        Error::ChannelDisabled(_)
        | Error::InvalidConfiguration(_)
        | Error::Validation(_)
        | Error::NotFound(_) => false,
        _ => {
            let msg = err.to_string().to_ascii_lowercase();
            ![
                "error 400",
                "error 401",
                "error 403",
                "error 404",
                "error 422",
                "invalid_blocks",
                "invalid_payload",
                "channel_not_found",
                "can't parse entities",
                "invalid token",
                "invalid signature",
                "invalid sign",
            ]
            .iter()
            .any(|pattern| msg.contains(pattern))
        }
    }
}

fn alert_identity(message: &Message) -> Option<String> {
    let metadata = message.metadata.as_ref()?;
    if let Some(custom) = metadata
        .get("dedup_key")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return Some(format!("custom:{custom}"));
    }
    let rule_id = metadata.get("rule_id")?.as_str()?;
    let trigger_source = metadata
        .get("trigger_source")
        .and_then(|v| v.as_str())
        .unwrap_or("");
    let action_suffix = metadata
        .get("action_index")
        .and_then(|v| {
            v.as_u64()
                .map(|n| n.to_string())
                .or_else(|| v.as_str().map(str::to_string))
        })
        .map(|idx| format!("|act:{idx}"))
        .unwrap_or_default();
    Some(format!("rule:{rule_id}|{trigger_source}{action_suffix}"))
}

/// Scrub credential-looking substrings from a channel error text before it
/// is logged or returned to an API client. reqwest error Display embeds the
/// full request URL, and the notification channels carry their tokens in
/// URLs (telegram bot tokens, dingtalk access_token+sign, wecom/slack/feishu
/// webhook keys) — an upstream failure used to leak the working credential
/// into logs, TestResult responses, and rule-engine output verbatim.
pub(crate) fn scrub_credentials(text: &str) -> String {
    // Credential-bearing query parameters (value runs to the next & or quote).
    let mut out = text.to_string();

    // PATH-embedded tokens first: Telegram puts the bot credential in the
    // URL path (`.../bot<id>:<secret>/...` or `/bot<token>`), scrubbing
    // tokens with or without `:` up to `/`, `?`, whitespace, or quotes.
    {
        let mut cursor = 0usize;
        while cursor < out.len() {
            let Some(rel) = out[cursor..].find("/bot") else {
                break;
            };
            let start = cursor + rel + "/bot".len();
            let end = out[start..]
                .find(|c: char| {
                    c == '/' || c == '?' || c == ')' || c == '\'' || c == '"' || c.is_whitespace()
                })
                .map(|e| start + e)
                .unwrap_or(out.len());
            if start < end && &out[start..end] != "***" {
                out.replace_range(start..end, "***");
                cursor = start + 3;
            } else {
                cursor = start;
            }
        }
    }
    for key in [
        "token",
        "key",
        "sign",
        "access_token",
        "api_key",
        "apikey",
        "secret",
        "password",
        "passwd",
        "pwd",
        "hook_id",
        "client_secret",
        "session_key",
    ] {
        // Replace every key=<value> occurrence with key=*** (case-insensitive
        // on the key). Two guards against the livelock the first version had:
        // (1) a word boundary before the key — "token" must NOT match inside
        //     "access_token=" (the substring hit re-found an already-masked
        //     "***" value, replaced it with itself, and spun forever);
        // (2) a scan cursor that strictly advances past every occurrence.
        let needle = format!("{}=", key);
        let lowered_needle = needle.to_ascii_lowercase();
        let mut cursor = 0usize;
        while cursor < out.len() {
            // Use `to_ascii_lowercase` (1:1 byte-offset preserving) instead of Unicode
            // `to_lowercase` (where chars like `İ` change byte length and shift offsets).
            let pos = match out[cursor..].to_ascii_lowercase().find(&lowered_needle) {
                Some(p) => cursor + p,
                None => break,
            };
            let boundary_ok = pos == 0 || {
                let prev = out[..pos].chars().next_back().unwrap();
                !(prev.is_ascii_alphanumeric() || prev == '_')
            };
            let start = pos + needle.len();
            let end = out[start..]
                .find(|c: char| c == '&' || c == '\'' || c == '"' || c == ')' || c.is_whitespace())
                .map(|e| start + e)
                .unwrap_or(out.len());
            if !boundary_ok || start >= end {
                // Substring false-positive, bare key=, or a mask already
                // running to the end of the string — skip past it.
                cursor = start;
                continue;
            }
            out.replace_range(start..end, "***");
            cursor = start + 3;
        }
    }
    // URL basic-auth userinfo: scheme://user:pass@host → scheme://***:***@host (ALL occurrences)
    {
        let mut cursor = 0usize;
        while cursor < out.len() {
            let Some(rel) = out[cursor..].find("://") else {
                break;
            };
            let rest_start = cursor + rel + 3;
            let authority_end = out[rest_start..]
                .find(|c: char| {
                    c == '/' || c == '?' || c == ')' || c.is_whitespace() || c == '\'' || c == '"'
                })
                .map(|e| rest_start + e)
                .unwrap_or(out.len());
            if let Some(at_rel) = out[rest_start..authority_end].find('@') {
                let userinfo = &out[rest_start..rest_start + at_rel];
                if userinfo.contains(':') && userinfo != "***:***" {
                    out.replace_range(rest_start..rest_start + at_rel, "***:***");
                    cursor = rest_start + "***:***@".len();
                    continue;
                }
            }
            cursor = rest_start;
        }
    }
    // Feishu webhook: the secret is the path segment after /hook/ (ALL occurrences).
    {
        let mut cursor = 0usize;
        while cursor < out.len() {
            let Some(rel) = out[cursor..].find("/hook/") else {
                break;
            };
            let start = cursor + rel + "/hook/".len();
            let end = out[start..]
                .find(|c: char| {
                    c == '/' || c == '?' || c == ')' || c.is_whitespace() || c == '\'' || c == '"'
                })
                .map(|e| start + e)
                .unwrap_or(out.len());
            if start < end && &out[start..end] != "***" {
                out.replace_range(start..end, "***");
                cursor = start + 3;
            } else {
                cursor = start;
            }
        }
    }
    // Slack webhook: hooks.slack.com/services/T/B/X (ALL occurrences).
    {
        const SLACK_MARKER: &str = "hooks.slack.com/services/";
        let mut cursor = 0usize;
        while cursor < out.len() {
            let Some(rel) = out[cursor..].find(SLACK_MARKER) else {
                break;
            };
            let start = cursor + rel + SLACK_MARKER.len();
            let end = out[start..]
                .find(|c: char| c == '?' || c == ')' || c.is_whitespace() || c == '\'' || c == '"')
                .map(|e| start + e)
                .unwrap_or(out.len());
            if start < end && &out[start..end] != "***" {
                out.replace_range(start..end, "***");
                cursor = start + 3;
            } else {
                cursor = start;
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Regression (0.9.20): channels persisted via the create/update API must
    /// come back on restart. `load_persisted_channels` used to only restore
    /// webhook/email — telegram/wecom/dingtalk/slack/feishu configs sat in
    /// storage while the registry came up empty, silently disabling alerts.
    #[cfg(all(feature = "telegram", feature = "feishu", feature = "webhook"))]
    #[tokio::test]
    async fn test_persisted_channels_restored_across_restart() {
        let dir = tempfile::tempdir().unwrap();
        let data_dir = dir.path().join("data");

        {
            let manager = MessageManager::with_storage(&data_dir).unwrap();
            let registry = manager.channels.read().await;
            let cases: Vec<(
                &str,
                serde_json::Value,
                Box<dyn crate::channels::ChannelFactory>,
            )> = vec![
                (
                    "telegram",
                    serde_json::json!({"token": "t", "chat_id": "c"}),
                    Box::new(crate::TelegramChannelFactory),
                ),
                (
                    "feishu",
                    serde_json::json!({"hook_id": "h", "secret": "s"}),
                    Box::new(crate::FeishuChannelFactory),
                ),
                (
                    "webhook",
                    serde_json::json!({"url": "https://example.com/wh"}),
                    Box::new(crate::WebhookChannelFactory),
                ),
            ];
            for (i, (ty, cfg, factory)) in cases.into_iter().enumerate() {
                let _ = ty;
                let mut with_name = cfg.clone();
                with_name["name"] = serde_json::json!(format!("ch{i}"));
                let channel = factory
                    .create(&with_name)
                    .expect("factory must accept the same config the create handler does");
                registry
                    .register_with_config(format!("ch{i}"), channel, cfg.clone())
                    .await;
            }
        }

        // Fresh manager over the same storage == process restart.
        let manager = MessageManager::with_storage(&data_dir).unwrap();
        manager.load_persisted_channels().await;
        let registry = manager.channels.read().await;
        for i in 0..3 {
            assert!(
                registry.get(&format!("ch{i}")).await.is_some(),
                "persisted channel ch{i} must be restored after restart"
            );
        }
    }

    #[tokio::test]
    async fn test_manager_creation() {
        let manager = MessageManager::new();
        assert_eq!(manager.list_messages().await.len(), 0);
        let stats = manager.get_stats().await;
        assert_eq!(stats.total, 0);
    }

    /// Two different rules firing within the dedup window must both be pushed;
    /// repeats of the SAME rule on the same source must still be suppressed.
    /// The rule engine titles every alert "Rule Triggered" from "rule_engine",
    /// so keying on title+source dropped the second rule's notification —
    /// an alarm that exists in the list but never reaches anyone.
    #[tokio::test]
    async fn distinct_rules_are_not_deduped_against_each_other() {
        use crate::channels::MessageChannel;
        use std::sync::atomic::{AtomicUsize, Ordering};

        struct CountingChannel {
            name: String,
            sends: Arc<AtomicUsize>,
        }

        #[async_trait::async_trait]
        impl MessageChannel for CountingChannel {
            fn name(&self) -> &str {
                &self.name
            }
            fn channel_type(&self) -> &str {
                "counting"
            }
            fn is_enabled(&self) -> bool {
                true
            }
            async fn send(&self, _message: &Message) -> Result<()> {
                self.sends.fetch_add(1, Ordering::SeqCst);
                Ok(())
            }
        }

        /// A rule alert exactly as `RuleEngine::execute_action` builds one.
        fn rule_alert(rule_id: &str, trigger_source: &str) -> Message {
            let mut msg = Message::alert(
                MessageSeverity::Warning,
                "Rule Triggered".to_string(),
                format!("{rule_id} fired on {trigger_source}"),
                "rule_engine".to_string(),
            );
            msg.metadata = Some(serde_json::json!({
                "rule_id": rule_id,
                "trigger_source": trigger_source,
            }));
            msg
        }

        let manager = MessageManager::new();
        let sends = Arc::new(AtomicUsize::new(0));
        {
            let registry = manager.channels.read().await;
            registry
                .register(Arc::new(CountingChannel {
                    name: "counter".to_string(),
                    sends: sends.clone(),
                }))
                .await;
        }

        // Two different rules, same severity, seconds apart.
        manager
            .create_message(rule_alert("rule-a", "sensor_1"))
            .await
            .unwrap();
        manager
            .create_message(rule_alert("rule-b", "sensor_1"))
            .await
            .unwrap();
        assert_eq!(
            sends.load(Ordering::SeqCst),
            2,
            "the second rule's alert was swallowed by the first rule's dedup key"
        );

        // The same rule on the same source right after: still suppressed.
        manager
            .create_message(rule_alert("rule-a", "sensor_1"))
            .await
            .unwrap();
        assert_eq!(
            sends.load(Ordering::SeqCst),
            2,
            "a repeating alert from one rule/source must stay suppressed"
        );

        // The same rule on a different device is a different alarm.
        manager
            .create_message(rule_alert("rule-a", "sensor_2"))
            .await
            .unwrap();
        assert_eq!(
            sends.load(Ordering::SeqCst),
            3,
            "a second device satisfying the same rule is its own alarm"
        );

        // All four are recorded regardless of what was pushed.
        assert_eq!(manager.list_messages().await.len(), 4);
    }

    use crate::channels::MessageChannel;
    use std::sync::atomic::{AtomicUsize, Ordering};

    /// A channel that ALWAYS fails — the retry loop must make exactly
    /// 3 attempts (one transient 429 no longer drops the alert
    /// permanently, and the retries themselves stay bounded).
    struct AlwaysFailingChannel {
        sends: Arc<AtomicUsize>,
    }

    #[async_trait::async_trait]
    impl MessageChannel for AlwaysFailingChannel {
        fn name(&self) -> &str {
            "always-fail"
        }
        fn channel_type(&self) -> &str {
            "fail"
        }
        fn is_enabled(&self) -> bool {
            true
        }
        async fn send(&self, _message: &Message) -> Result<()> {
            self.sends.fetch_add(1, Ordering::SeqCst);
            Err(Error::Other(anyhow::anyhow!("simulated 429")))
        }
    }

    /// A channel that fails TWICE then succeeds — the retry loop must
    /// recover the delivery on the third attempt.
    struct FlakyChannel {
        sends: Arc<AtomicUsize>,
    }

    #[async_trait::async_trait]
    impl MessageChannel for FlakyChannel {
        fn name(&self) -> &str {
            "flaky"
        }
        fn channel_type(&self) -> &str {
            "flaky"
        }
        fn is_enabled(&self) -> bool {
            true
        }
        async fn send(&self, _message: &Message) -> Result<()> {
            let n = self.sends.fetch_add(1, Ordering::SeqCst);
            if n < 2 {
                Err(Error::Other(anyhow::anyhow!("transient blip")))
            } else {
                Ok(())
            }
        }
    }

    /// Audit fields survive the FULL manager→storage→manager round trip:
    /// acknowledged_at/by were nulled on every store write before the fix.
    #[tokio::test]
    async fn audit_fields_survive_storage_round_trip() {
        let dir = tempfile::tempdir().unwrap();
        let manager = MessageManager::with_storage(dir.path()).unwrap();

        let msg = Message::alert(
            MessageSeverity::Warning,
            "audit".into(),
            "body".into(),
            "rule_engine".into(),
        );
        let id = msg.id.clone();
        manager.create_message(msg).await.unwrap();
        manager.acknowledge(&id).await.unwrap();

        // Same store, read via the SAME manager (redb is single-writer per
        // process: a second open of the same file fails on the lock — the
        // round-trip proof is that stored_to_message rehydrates the fields,
        // which load_messages exercises on construction).
        drop(manager);
        let reloaded = MessageManager::with_storage(dir.path()).unwrap();
        let all = reloaded.list_messages().await;
        let stored = all.iter().find(|m| m.id == id).expect("message persisted");
        assert_eq!(stored.status, MessageStatus::Acknowledged);
        assert!(
            stored.acknowledged_at.is_some(),
            "acknowledged_at must survive the round trip"
        );
        assert_eq!(
            stored.acknowledged_by.as_deref(),
            Some("api"),
            "acknowledged_by must survive the round trip"
        );
    }

    #[tokio::test]
    async fn channel_send_retries_three_times_then_gives_up() {
        let manager = MessageManager::new();
        let sends = Arc::new(AtomicUsize::new(0));
        {
            let registry = manager.channels.read().await;
            registry
                .register(Arc::new(AlwaysFailingChannel {
                    sends: sends.clone(),
                }))
                .await;
        }

        let created = manager
            .create_message(Message::alert(
                MessageSeverity::Warning,
                "Retry test".to_string(),
                "body".to_string(),
                "test".to_string(),
            ))
            .await;

        // The message is stored and returned even when delivery fails.
        assert!(
            created.is_ok(),
            "storage success must not fail with delivery"
        );
        // Backoff sleeps: 1s + 2s = 3s of waits between 3 attempts.
        assert_eq!(
            sends.load(Ordering::SeqCst),
            3,
            "exactly 3 attempts — bounded, not forever, not 1"
        );
    }

    #[tokio::test]
    async fn channel_send_recovers_after_transient_failures() {
        let manager = MessageManager::new();
        let sends = Arc::new(AtomicUsize::new(0));
        {
            let registry = manager.channels.read().await;
            registry
                .register(Arc::new(FlakyChannel {
                    sends: sends.clone(),
                }))
                .await;
        }

        manager
            .create_message(Message::alert(
                MessageSeverity::Warning,
                "Flaky test".to_string(),
                "body".to_string(),
                "test".to_string(),
            ))
            .await
            .expect("create succeeds");

        assert_eq!(
            sends.load(Ordering::SeqCst),
            3,
            "two failures then success on attempt 3 — recovered, not dropped"
        );
    }

    /// Delivery must fan out concurrently. Both channels here block until the
    /// other one has entered `send()`, so a sequential loop deadlocks and the
    /// timeout fires — which is exactly what one slow channel used to do to
    /// every channel behind it (and to the rule engine's notify action).
    #[tokio::test]
    async fn test_channel_sends_run_concurrently() {
        use crate::channels::MessageChannel;

        struct BarrierChannel {
            name: String,
            barrier: Arc<tokio::sync::Barrier>,
        }

        #[async_trait::async_trait]
        impl MessageChannel for BarrierChannel {
            fn name(&self) -> &str {
                &self.name
            }
            fn channel_type(&self) -> &str {
                "barrier"
            }
            fn is_enabled(&self) -> bool {
                true
            }
            async fn send(&self, _message: &Message) -> Result<()> {
                self.barrier.wait().await;
                Ok(())
            }
        }

        let manager = MessageManager::new();
        let barrier = Arc::new(tokio::sync::Barrier::new(2));
        {
            let registry = manager.channels.read().await;
            for name in ["a", "b"] {
                registry
                    .register(Arc::new(BarrierChannel {
                        name: name.to_string(),
                        barrier: barrier.clone(),
                    }))
                    .await;
            }
        }

        let sent = tokio::time::timeout(
            std::time::Duration::from_secs(5),
            manager.create_message(Message::system(
                "Concurrent".to_string(),
                "Both channels must be in flight".to_string(),
            )),
        )
        .await;

        assert!(
            sent.is_ok(),
            "channel sends did not overlap — delivery is sequential again"
        );
        assert!(sent.unwrap().is_ok());
    }

    #[tokio::test]
    async fn test_create_message() {
        let manager = MessageManager::new();
        let msg = Message::system("Test".to_string(), "Test message".to_string());

        let created = manager.create_message(msg).await.unwrap();
        assert_eq!(created.title, "Test");

        let retrieved = manager.get_message(&created.id).await;
        assert!(retrieved.is_some());
        assert_eq!(retrieved.unwrap().title, "Test");
    }

    #[tokio::test]
    async fn test_alert_message() {
        let manager = MessageManager::new();

        let created = manager
            .alert(
                MessageSeverity::Warning,
                "Test Alert".to_string(),
                "This is a test".to_string(),
                "test_source".to_string(),
            )
            .await
            .unwrap();

        assert_eq!(created.title, "Test Alert");
        assert_eq!(created.category, "alert");
    }

    #[tokio::test]
    async fn test_acknowledge_message() {
        let manager = MessageManager::new();
        let msg = Message::system("Test".to_string(), "Test message".to_string());

        let created = manager.create_message(msg).await.unwrap();
        assert!(created.is_active());

        manager.acknowledge(&created.id).await.unwrap();

        let retrieved = manager.get_message(&created.id).await.unwrap();
        assert_eq!(retrieved.status, MessageStatus::Acknowledged);
    }

    #[tokio::test]
    async fn test_resolve_message() {
        let manager = MessageManager::new();
        let msg = Message::system("Test".to_string(), "Test message".to_string());

        let created = manager.create_message(msg).await.unwrap();
        manager.resolve(&created.id).await.unwrap();

        let retrieved = manager.get_message(&created.id).await.unwrap();
        assert_eq!(retrieved.status, MessageStatus::Resolved);
    }

    /// The verdict has to survive the manager round trip, not just the
    /// in-memory object: the feedback loop counts these by reading messages
    /// back (`list_messages_by_status`), so a status that only lives in RAM
    /// would lose every sample on restart.
    #[tokio::test]
    async fn test_mark_false_positive() {
        let manager = MessageManager::new();
        let msg = Message::system("Test".to_string(), "Test message".to_string());

        let created = manager.create_message(msg).await.unwrap();
        assert!(created.is_active());

        manager.mark_false_positive(&created.id).await.unwrap();

        let retrieved = manager.get_message(&created.id).await.unwrap();
        assert_eq!(retrieved.status, MessageStatus::FalsePositive);
    }

    #[tokio::test]
    async fn test_delete_message() {
        let manager = MessageManager::new();
        let msg = Message::system("Test".to_string(), "Test message".to_string());

        let created = manager.create_message(msg).await.unwrap();
        assert!(manager.get_message(&created.id).await.is_some());

        manager.delete(&created.id).await.unwrap();
        assert!(manager.get_message(&created.id).await.is_none());
    }

    #[tokio::test]
    async fn test_multiple_operations() {
        let manager = MessageManager::new();

        let msg1 = manager
            .create_message(Message::system("Test1".to_string(), "Message1".to_string()))
            .await
            .unwrap();
        let msg2 = manager
            .create_message(Message::system("Test2".to_string(), "Message2".to_string()))
            .await
            .unwrap();

        let count = manager
            .acknowledge_multiple(&[msg1.id.clone(), msg2.id.clone()])
            .await
            .unwrap();
        assert_eq!(count, 2);

        let stats = manager.get_stats().await;
        assert_eq!(stats.total, 2);
        assert_eq!(stats.active, 0);
    }

    #[tokio::test]
    async fn test_stats() {
        let manager = MessageManager::new();

        manager
            .create_message(Message::alert(
                MessageSeverity::Critical,
                "Alert1".to_string(),
                "Alert message".to_string(),
                "sensor1".to_string(),
            ))
            .await
            .unwrap();

        manager
            .create_message(Message::system(
                "System1".to_string(),
                "System message".to_string(),
            ))
            .await
            .unwrap();

        let stats = manager.get_stats().await;
        assert_eq!(stats.total, 2);
        assert_eq!(stats.active, 2);
        assert_eq!(*stats.by_category.get("alert").unwrap_or(&0), 1);
        assert_eq!(*stats.by_category.get("system").unwrap_or(&0), 1);
    }

    #[tokio::test]
    async fn test_message_filtering_by_source_type() {
        use crate::channels::ChannelFilter;

        let filter = ChannelFilter {
            source_types: vec!["device".to_string()],
            ..Default::default()
        };

        let device_msg = Message::device(
            MessageSeverity::Warning,
            "Device Alert".to_string(),
            "Test".to_string(),
            "sensor_1".to_string(),
        );

        let system_msg = Message::system("System".to_string(), "Test".to_string());

        assert!(filter.matches(&device_msg));
        assert!(!filter.matches(&system_msg));
    }

    // =========================================================================
    // CRUD Tests
    // =========================================================================

    #[tokio::test]
    async fn test_create_and_retrieve_message() {
        let manager = MessageManager::new();
        let msg = Message::alert(
            MessageSeverity::Critical,
            "High Temperature".to_string(),
            "Temperature exceeded 80°C".to_string(),
            "sensor_1".to_string(),
        );

        let created = manager.create_message(msg).await.unwrap();
        assert_eq!(created.title, "High Temperature");
        assert_eq!(created.severity, MessageSeverity::Critical);
        assert!(created.is_active());

        let retrieved = manager.get_message(&created.id).await;
        assert!(retrieved.is_some());
        let retrieved = retrieved.unwrap();
        assert_eq!(retrieved.id, created.id);
        assert_eq!(retrieved.title, "High Temperature");
    }

    #[tokio::test]
    async fn test_create_message_with_tags() {
        let manager = MessageManager::new();
        let msg = Message::alert(
            MessageSeverity::Warning,
            "Test".to_string(),
            "Test message".to_string(),
            "test_source".to_string(),
        )
        .with_tags(vec![
            "tag1".to_string(),
            "tag2".to_string(),
            "tag3".to_string(),
        ]);

        let created = manager.create_message(msg).await.unwrap();
        assert_eq!(created.tags.len(), 3);
        assert!(created.tags.contains(&"tag1".to_string()));
        assert!(created.tags.contains(&"tag2".to_string()));
        assert!(created.tags.contains(&"tag3".to_string()));
    }

    #[tokio::test]
    async fn test_create_message_with_metadata() {
        let manager = MessageManager::new();
        let metadata = serde_json::json!({
            "temperature": 85.5,
            "unit": "celsius",
            "location": "server_room"
        });

        let msg = Message::alert(
            MessageSeverity::Critical,
            "High Temp".to_string(),
            "Temperature alert".to_string(),
            "sensor_1".to_string(),
        )
        .with_metadata(metadata.clone());

        let created = manager.create_message(msg).await.unwrap();
        assert!(created.metadata.is_some());
        assert_eq!(created.metadata.unwrap(), metadata);
    }

    #[tokio::test]
    async fn test_update_message_status() {
        let manager = MessageManager::new();
        let msg = Message::system("Test".to_string(), "Test message".to_string());

        let created = manager.create_message(msg).await.unwrap();
        assert_eq!(created.status, MessageStatus::Active);

        // Acknowledge
        manager.acknowledge(&created.id).await.unwrap();
        let retrieved = manager.get_message(&created.id).await.unwrap();
        assert_eq!(retrieved.status, MessageStatus::Acknowledged);

        // Resolve
        manager.resolve(&created.id).await.unwrap();
        let retrieved = manager.get_message(&created.id).await.unwrap();
        assert_eq!(retrieved.status, MessageStatus::Resolved);

        // Archive
        manager.archive(&created.id).await.unwrap();
        let retrieved = manager.get_message(&created.id).await.unwrap();
        assert_eq!(retrieved.status, MessageStatus::Archived);
    }

    #[tokio::test]
    async fn test_update_nonexistent_message() {
        let manager = MessageManager::new();
        let fake_id = MessageId::new();

        let result = manager.acknowledge(&fake_id).await;
        assert!(result.is_err());
        assert!(matches!(result, Err(Error::NotFound(_))));

        let result = manager.resolve(&fake_id).await;
        assert!(result.is_err());

        let result = manager.archive(&fake_id).await;
        assert!(result.is_err());
    }

    #[tokio::test]
    async fn test_delete_single_message() {
        let manager = MessageManager::new();
        let msg = Message::system("Test".to_string(), "Test message".to_string());

        let created = manager.create_message(msg).await.unwrap();
        assert!(manager.get_message(&created.id).await.is_some());

        manager.delete(&created.id).await.unwrap();
        assert!(manager.get_message(&created.id).await.is_none());
    }

    #[tokio::test]
    async fn test_delete_nonexistent_message() {
        let manager = MessageManager::new();
        let fake_id = MessageId::new();

        let result = manager.delete(&fake_id).await;
        assert!(result.is_err());
        assert!(matches!(result, Err(Error::NotFound(_))));
    }

    #[tokio::test]
    async fn test_delete_multiple_messages() {
        let manager = MessageManager::new();

        let msg1 = manager
            .create_message(Message::system("Test1".to_string(), "Message1".to_string()))
            .await
            .unwrap();
        let msg2 = manager
            .create_message(Message::system("Test2".to_string(), "Message2".to_string()))
            .await
            .unwrap();
        let msg3 = manager
            .create_message(Message::system("Test3".to_string(), "Message3".to_string()))
            .await
            .unwrap();

        assert_eq!(manager.list_messages().await.len(), 3);

        let count = manager
            .delete_multiple(&[msg1.id.clone(), msg2.id.clone()])
            .await
            .unwrap();
        assert_eq!(count, 2);

        assert_eq!(manager.list_messages().await.len(), 1);
        assert!(manager.get_message(&msg1.id).await.is_none());
        assert!(manager.get_message(&msg2.id).await.is_none());
        assert!(manager.get_message(&msg3.id).await.is_some());
    }

    #[tokio::test]
    async fn test_acknowledge_multiple_messages() {
        let manager = MessageManager::new();

        let msg1 = manager
            .create_message(Message::system("Test1".to_string(), "Message1".to_string()))
            .await
            .unwrap();
        let msg2 = manager
            .create_message(Message::system("Test2".to_string(), "Message2".to_string()))
            .await
            .unwrap();
        let msg3 = manager
            .create_message(Message::system("Test3".to_string(), "Message3".to_string()))
            .await
            .unwrap();

        let count = manager
            .acknowledge_multiple(&[msg1.id.clone(), msg2.id.clone(), msg3.id.clone()])
            .await
            .unwrap();
        assert_eq!(count, 3);

        let stats = manager.get_stats().await;
        assert_eq!(stats.active, 0);
        assert_eq!(stats.by_status.get("acknowledged"), Some(&3));
    }

    #[tokio::test]
    async fn test_resolve_multiple_messages() {
        let manager = MessageManager::new();

        let msg1 = manager
            .create_message(Message::system("Test1".to_string(), "Message1".to_string()))
            .await
            .unwrap();
        let msg2 = manager
            .create_message(Message::system("Test2".to_string(), "Message2".to_string()))
            .await
            .unwrap();

        let count = manager
            .resolve_multiple(&[msg1.id.clone(), msg2.id.clone()])
            .await
            .unwrap();
        assert_eq!(count, 2);

        let stats = manager.get_stats().await;
        assert_eq!(stats.by_status.get("resolved"), Some(&2));
    }

    // =========================================================================
    // Message Filtering Tests
    // =========================================================================

    #[tokio::test]
    async fn test_list_messages_by_category() {
        let manager = MessageManager::new();

        manager
            .create_message(Message::alert(
                MessageSeverity::Critical,
                "Alert1".to_string(),
                "Alert message".to_string(),
                "sensor1".to_string(),
            ))
            .await
            .unwrap();

        manager
            .create_message(Message::system(
                "System1".to_string(),
                "System message".to_string(),
            ))
            .await
            .unwrap();

        manager
            .create_message(Message::alert(
                MessageSeverity::Warning,
                "Alert2".to_string(),
                "Another alert".to_string(),
                "sensor2".to_string(),
            ))
            .await
            .unwrap();

        let alerts = manager.list_messages_by_category("alert").await;
        assert_eq!(alerts.len(), 2);

        let system = manager.list_messages_by_category("system").await;
        assert_eq!(system.len(), 1);

        let empty = manager.list_messages_by_category("nonexistent").await;
        assert_eq!(empty.len(), 0);
    }

    #[tokio::test]
    async fn test_list_messages_by_status() {
        let manager = MessageManager::new();

        let msg1 = manager
            .create_message(Message::system("Test1".to_string(), "Message1".to_string()))
            .await
            .unwrap();
        let _msg2 = manager
            .create_message(Message::system("Test2".to_string(), "Message2".to_string()))
            .await
            .unwrap();

        manager.acknowledge(&msg1.id).await.unwrap();

        let active = manager.list_messages_by_status(MessageStatus::Active).await;
        assert_eq!(active.len(), 1);

        let acknowledged = manager
            .list_messages_by_status(MessageStatus::Acknowledged)
            .await;
        assert_eq!(acknowledged.len(), 1);
    }

    #[tokio::test]
    async fn test_list_active_messages() {
        let manager = MessageManager::new();

        let msg1 = manager
            .create_message(Message::system("Test1".to_string(), "Message1".to_string()))
            .await
            .unwrap();
        let msg2 = manager
            .create_message(Message::system("Test2".to_string(), "Message2".to_string()))
            .await
            .unwrap();

        manager.acknowledge(&msg1.id).await.unwrap();

        let active = manager.list_active_messages().await;
        assert_eq!(active.len(), 1);
        assert_eq!(active[0].id, msg2.id);
    }

    #[tokio::test]
    async fn test_message_filtering_by_severity() {
        let manager = MessageManager::new();

        manager
            .create_message(Message::alert(
                MessageSeverity::Emergency,
                "Emergency".to_string(),
                "Emergency message".to_string(),
                "sensor1".to_string(),
            ))
            .await
            .unwrap();

        manager
            .create_message(Message::alert(
                MessageSeverity::Critical,
                "Critical".to_string(),
                "Critical message".to_string(),
                "sensor2".to_string(),
            ))
            .await
            .unwrap();

        manager
            .create_message(Message::alert(
                MessageSeverity::Info,
                "Info".to_string(),
                "Info message".to_string(),
                "sensor3".to_string(),
            ))
            .await
            .unwrap();

        let all_messages = manager.list_messages().await;
        assert_eq!(all_messages.len(), 3);

        let high_severity: Vec<_> = all_messages
            .iter()
            .filter(|m| m.severity >= MessageSeverity::Critical)
            .collect();
        assert_eq!(high_severity.len(), 2);
    }

    #[tokio::test]
    async fn test_message_filtering_by_source() {
        let manager = MessageManager::new();

        manager
            .create_message(Message::device(
                MessageSeverity::Warning,
                "Device1".to_string(),
                "Device message".to_string(),
                "sensor_1".to_string(),
            ))
            .await
            .unwrap();

        manager
            .create_message(Message::device(
                MessageSeverity::Warning,
                "Device2".to_string(),
                "Another device".to_string(),
                "sensor_2".to_string(),
            ))
            .await
            .unwrap();

        manager
            .create_message(Message::rule(
                MessageSeverity::Critical,
                "Rule1".to_string(),
                "Rule message".to_string(),
                "rule_1".to_string(),
            ))
            .await
            .unwrap();

        let all_messages = manager.list_messages().await;

        let device_messages: Vec<_> = all_messages
            .iter()
            .filter(|m| m.source_type == "device")
            .collect();
        assert_eq!(device_messages.len(), 2);

        let rule_messages: Vec<_> = all_messages
            .iter()
            .filter(|m| m.source_type == "rule")
            .collect();
        assert_eq!(rule_messages.len(), 1);
    }

    // =========================================================================
    // Edge Cases and Error Handling
    // =========================================================================

    #[tokio::test]
    async fn test_empty_message_fields() {
        let manager = MessageManager::new();

        // Test with empty strings
        let msg = Message::new(
            "",
            MessageSeverity::Info,
            "".to_string(),
            "".to_string(),
            "".to_string(),
        );

        let created = manager.create_message(msg).await.unwrap();
        assert_eq!(created.category, "");
        assert_eq!(created.title, "");
        assert_eq!(created.message, "");
        assert_eq!(created.source, "");
    }

    #[tokio::test]
    async fn test_message_with_special_characters() {
        let manager = MessageManager::new();

        let msg = Message::alert(
            MessageSeverity::Warning,
            "Temperature: 100°C & Humidity: 90%".to_string(),
            "Test <script>alert('xss')</script> & \"quotes\"".to_string(),
            "sensor-with-dash_1".to_string(),
        );

        let created = manager.create_message(msg).await.unwrap();
        assert!(created.title.contains("°C"));
        assert!(created.title.contains("&"));
        assert!(created.message.contains("<script>"));
    }

    #[tokio::test]
    async fn test_concurrent_message_creation() {
        let manager = MessageManager::new();
        let manager = Arc::new(manager);

        let handles: Vec<_> = (0..10)
            .map(|i| {
                let mgr = manager.clone();
                tokio::spawn(async move {
                    mgr.create_message(Message::system(
                        format!("Concurrent {}", i),
                        format!("Message {}", i),
                    ))
                    .await
                })
            })
            .collect();

        // Wait for all tasks to complete
        for handle in handles {
            let result = handle.await.unwrap();
            assert!(result.is_ok());
        }

        let stats = manager.get_stats().await;
        assert_eq!(stats.total, 10);
    }

    #[tokio::test]
    async fn test_message_persistence_in_memory() {
        let manager = MessageManager::new();

        let msg = Message::system("Test".to_string(), "Test message".to_string());
        let created = manager.create_message(msg).await.unwrap();

        // Retrieve multiple times
        let retrieved1 = manager.get_message(&created.id).await.unwrap();
        let retrieved2 = manager.get_message(&created.id).await.unwrap();

        assert_eq!(retrieved1.id, retrieved2.id);
        assert_eq!(retrieved1.title, retrieved2.title);
    }

    #[tokio::test]
    async fn test_clear_all_messages() {
        let manager = MessageManager::new();

        manager
            .create_message(Message::system("Test1".to_string(), "Message1".to_string()))
            .await
            .unwrap();
        manager
            .create_message(Message::system("Test2".to_string(), "Message2".to_string()))
            .await
            .unwrap();

        assert_eq!(manager.list_messages().await.len(), 2);

        manager.clear().await.unwrap();

        assert_eq!(manager.list_messages().await.len(), 0);
        assert_eq!(manager.get_stats().await.total, 0);
    }

    #[tokio::test]
    async fn test_cleanup_old_messages() {
        let manager = MessageManager::new();

        // Create a message and manually age it
        let mut msg = Message::system(
            "Old Message".to_string(),
            "This should be cleaned up".to_string(),
        );
        msg.timestamp = chrono::Utc::now() - chrono::Duration::days(10);

        let old_msg = manager.create_message(msg).await.unwrap();

        // Create a recent message
        manager
            .create_message(Message::system(
                "Recent".to_string(),
                "This should stay".to_string(),
            ))
            .await
            .unwrap();

        assert_eq!(manager.list_messages().await.len(), 2);

        // Clean up messages older than 5 days
        let cleaned = manager.cleanup_old(5).await.unwrap();
        assert_eq!(cleaned, 1);

        assert_eq!(manager.list_messages().await.len(), 1);
        assert!(manager.get_message(&old_msg.id).await.is_none());
    }

    #[tokio::test]
    async fn test_message_stats_accuracy() {
        let manager = MessageManager::new();

        // Create messages with different properties
        manager
            .create_message(Message::alert(
                MessageSeverity::Emergency,
                "Emergency".to_string(),
                "Emergency".to_string(),
                "sensor1".to_string(),
            ))
            .await
            .unwrap();

        manager
            .create_message(Message::alert(
                MessageSeverity::Critical,
                "Critical".to_string(),
                "Critical".to_string(),
                "sensor2".to_string(),
            ))
            .await
            .unwrap();

        manager
            .create_message(Message::alert(
                MessageSeverity::Warning,
                "Warning".to_string(),
                "Warning".to_string(),
                "sensor3".to_string(),
            ))
            .await
            .unwrap();

        let msg = manager
            .create_message(Message::alert(
                MessageSeverity::Info,
                "Info".to_string(),
                "Info".to_string(),
                "sensor4".to_string(),
            ))
            .await
            .unwrap();

        manager.acknowledge(&msg.id).await.unwrap();

        let stats = manager.get_stats().await;
        assert_eq!(stats.total, 4);
        assert_eq!(stats.active, 3);
        assert_eq!(*stats.by_severity.get("emergency").unwrap_or(&0), 1);
        assert_eq!(*stats.by_severity.get("critical").unwrap_or(&0), 1);
        assert_eq!(*stats.by_severity.get("warning").unwrap_or(&0), 1);
        assert_eq!(*stats.by_severity.get("info").unwrap_or(&0), 1);
        assert_eq!(*stats.by_status.get("active").unwrap_or(&0), 3);
        assert_eq!(*stats.by_status.get("acknowledged").unwrap_or(&0), 1);
    }

    #[tokio::test]
    async fn test_device_alert_creation() {
        let manager = MessageManager::new();

        let msg = manager
            .device_alert(
                MessageSeverity::Critical,
                "Device Offline".to_string(),
                "Sensor stopped responding".to_string(),
                "sensor_123".to_string(),
            )
            .await
            .unwrap();

        assert_eq!(msg.source_type, "device");
        assert_eq!(msg.source, "sensor_123");
        assert!(msg.tags.contains(&"device".to_string()));
        assert_eq!(msg.severity, MessageSeverity::Critical);
    }

    #[tokio::test]
    async fn test_rule_alert_creation() {
        let manager = MessageManager::new();

        let msg = manager
            .rule_alert(
                MessageSeverity::Warning,
                "Rule Triggered".to_string(),
                "Temperature threshold exceeded".to_string(),
                "rule_temp_check".to_string(),
            )
            .await
            .unwrap();

        assert_eq!(msg.source_type, "rule");
        assert_eq!(msg.source, "rule_temp_check");
        assert!(msg.tags.contains(&"rule".to_string()));
        assert_eq!(msg.severity, MessageSeverity::Warning);
    }

    #[tokio::test]
    async fn test_system_message_creation() {
        let manager = MessageManager::new();

        let msg = manager
            .system_message(
                "System Started".to_string(),
                "NeoMind system initialized successfully".to_string(),
            )
            .await
            .unwrap();

        assert_eq!(msg.category, "system");
        assert_eq!(msg.title, "System Started");
        assert_eq!(msg.source_type, "system");
        assert_eq!(msg.severity, MessageSeverity::Info);
    }

    /// Regression test (P1-B4): when ALL attempted channels fail, the dedup key
    /// must stay released (not re-inserted at the end of `try_create_message`)
    /// so an immediate retry is not silently suppressed for 60s.
    #[tokio::test]
    async fn dedup_key_stays_released_when_all_channels_fail() {
        let manager = MessageManager::new();
        let sends = Arc::new(AtomicUsize::new(0));
        {
            let registry = manager.channels.read().await;
            registry
                .register(Arc::new(AlwaysFailingChannel {
                    sends: sends.clone(),
                }))
                .await;
        }

        let (_, report1) = manager
            .try_create_message(Message::alert(
                MessageSeverity::Critical,
                "Outage Alert".to_string(),
                "body".to_string(),
                "sensor_x".to_string(),
            ))
            .await
            .unwrap();
        assert!(report1.attempted);
        assert!(!report1.delivered_any);
        assert_eq!(sends.load(Ordering::SeqCst), 3);

        // Immediate second identical alert MUST attempt delivery again (not deduped).
        let (_, report2) = manager
            .try_create_message(Message::alert(
                MessageSeverity::Critical,
                "Outage Alert".to_string(),
                "body".to_string(),
                "sensor_x".to_string(),
            ))
            .await
            .unwrap();
        assert!(
            report2.attempted,
            "second alert must not be deduped after total delivery failure"
        );
        assert_eq!(sends.load(Ordering::SeqCst), 6);
    }

    /// Regression test (P1-B4): `try_create_message` must drop the `channels`
    /// read lock BEFORE awaiting delivery task handles so concurrent channel
    /// registry writes are not blocked by slow channel sends.
    #[tokio::test]
    async fn channels_write_lock_not_blocked_during_slow_send() {
        struct SlowChannel {
            entered: Arc<tokio::sync::Notify>,
            release: Arc<tokio::sync::Notify>,
        }

        #[async_trait::async_trait]
        impl MessageChannel for SlowChannel {
            fn name(&self) -> &str {
                "slow"
            }
            fn channel_type(&self) -> &str {
                "slow"
            }
            fn is_enabled(&self) -> bool {
                true
            }
            async fn send(&self, _message: &Message) -> Result<()> {
                self.entered.notify_one();
                self.release.notified().await;
                Ok(())
            }
        }

        let manager = Arc::new(MessageManager::new());
        let entered = Arc::new(tokio::sync::Notify::new());
        let release = Arc::new(tokio::sync::Notify::new());
        {
            let registry = manager.channels.read().await;
            registry
                .register(Arc::new(SlowChannel {
                    entered: entered.clone(),
                    release: release.clone(),
                }))
                .await;
        }

        let mgr_send = manager.clone();
        let send_task = tokio::spawn(async move {
            mgr_send
                .create_message(Message::system("Slow".into(), "body".into()))
                .await
        });

        // Wait until the slow channel is actively inside send().
        entered.notified().await;

        // Acquiring a write lock on manager.channels MUST succeed immediately.
        let lock_res = tokio::time::timeout(
            std::time::Duration::from_millis(500),
            manager.channels.write(),
        )
        .await;
        assert!(
            lock_res.is_ok(),
            "channels write lock was held across delivery await!"
        );
        drop(lock_res);

        release.notify_one();
        send_task.await.unwrap().unwrap();
    }
}

#[cfg(test)]
mod credential_scrub_tests {
    use super::*;

    #[test]
    fn scrubs_query_param_credentials() {
        let out = scrub_credentials(
            "error sending request for url (https://oapi.dingtalk.com/robot/send?access_token=abc123def&sign=XYZ987) connection refused",
        );
        assert!(!out.contains("abc123def"), "access_token leaked: {out}");
        assert!(!out.contains("XYZ987"), "sign leaked: {out}");
        assert!(
            out.contains("access_token=***"),
            "mask marker missing: {out}"
        );
    }

    #[test]
    fn scrubs_basic_auth_userinfo() {
        let out = scrub_credentials("url (https://user:sup3rsecret@hooks.example.com/x) timeout");
        assert!(!out.contains("sup3rsecret"), "password leaked: {out}");
        assert!(out.contains("***:***@"), "userinfo mask missing: {out}");
    }

    #[test]
    fn scrubs_telegram_bot_token_path() {
        let out = scrub_credentials(
            "url (https://api.telegram.org/bot6821234567:AAH3xQmTz9_bottomhalf/sendMessage) dns error",
        );
        assert!(!out.contains("AAH3xQmTz9"), "bot token leaked: {out}");
        assert!(out.contains("/bot***"), "bot mask missing: {out}");
    }

    #[test]
    fn leaves_non_credential_text_intact() {
        let msg = "connection refused by 10.0.0.5:443 after 30s (topic=devices)";
        assert_eq!(scrub_credentials(msg), msg);
    }
}

#[cfg(test)]
mod credential_scrub_path_tests {
    use super::*;

    #[test]
    fn scrubs_feishu_hook_path() {
        let out = scrub_credentials(
            "error for url (https://open.feishu.cn/open-apis/bot/v2/hook/a1b2c3d4-e5f6) timeout",
        );
        assert!(!out.contains("a1b2c3d4"), "feishu key leaked: {out}");
        assert!(out.contains("/hook/***"), "feishu mask missing: {out}");
        assert!(
            out.ends_with(") timeout") || out.contains(") timeout"),
            "closing paren mangled: {out}"
        );
    }

    #[test]
    fn scrubs_slack_services_path() {
        let out = scrub_credentials(
            "error for url (https://hooks.slack.com/services/T000AAA/B000BBB/XXXXXXXXXXXXXXXX) dns failure",
        );
        assert!(!out.contains("T000AAA"), "slack token leaked: {out}");
        assert!(out.contains("services/***"), "slack mask missing: {out}");
    }

    #[test]
    fn query_mask_preserves_closing_paren() {
        let out =
            scrub_credentials("(https://oapi.dingtalk.com/robot/send?access_token=abc123) refused");
        assert!(!out.contains("abc123"));
        assert!(out.contains("access_token=***)"), "paren eaten: {out}");
    }

    #[test]
    fn scrubs_multiple_occurrences_and_bot_without_colon() {
        let out = scrub_credentials(
            "first https://u1:p1@a.com/hook/h1 and second https://u2:p2@b.com/hook/h2?x=1 \
             slack1 hooks.slack.com/services/T1/B1/S1 slack2 hooks.slack.com/services/T2/B2/S2 \
             tg1 https://api.telegram.org/bot111:AAA/send tg2 https://api.telegram.org/botNO_COLON?ok=1",
        );
        for leaked in ["p1", "p2", "h1", "h2", "S1", "S2", "AAA", "NO_COLON"] {
            assert!(!out.contains(leaked), "{leaked} leaked in: {out}");
        }
        assert!(out.contains("?x=1") && !out.contains("h2"));
        assert!(out.contains("?ok=1"), "query param after /bot eaten: {out}");
    }
}

#[cfg(test)]
mod retry_and_dedup_regression_tests {
    use super::*;
    use crate::channels::MessageChannel;
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct PermanentErrorChannel {
        sends: Arc<AtomicUsize>,
        err_kind: &'static str,
    }

    #[async_trait::async_trait]
    impl MessageChannel for PermanentErrorChannel {
        fn name(&self) -> &str {
            "perm"
        }
        fn channel_type(&self) -> &str {
            "perm"
        }
        fn is_enabled(&self) -> bool {
            true
        }
        async fn send(&self, _message: &Message) -> Result<()> {
            self.sends.fetch_add(1, Ordering::SeqCst);
            match self.err_kind {
                "config" => Err(Error::InvalidConfiguration("bad config".into())),
                "400" => Err(Error::SendFailed(
                    "Slack error 400 Bad Request: invalid_blocks".into(),
                )),
                "entities" => Err(Error::SendFailed(
                    "Telegram reported error: Bad Request: can't parse entities".into(),
                )),
                _ => Err(Error::SendFailed(
                    "error 401 Unauthorized: invalid token".into(),
                )),
            }
        }
    }

    #[tokio::test]
    async fn permanent_errors_do_not_retry() {
        for err_kind in ["config", "400", "entities", "401"] {
            let manager = MessageManager::new();
            let sends = Arc::new(AtomicUsize::new(0));
            manager
                .channels
                .read()
                .await
                .register(Arc::new(PermanentErrorChannel {
                    sends: sends.clone(),
                    err_kind,
                }))
                .await;

            let (_, report) = manager
                .try_create_message(Message::alert(
                    MessageSeverity::Warning,
                    format!("Perm {err_kind}"),
                    "body".into(),
                    "test".into(),
                ))
                .await
                .unwrap();

            assert!(report.attempted);
            assert!(!report.delivered_any);
            assert_eq!(
                sends.load(Ordering::SeqCst),
                1,
                "permanent error {err_kind} must not be retried"
            );
        }
    }

    #[tokio::test]
    async fn dedup_honors_custom_key_action_index_targets_and_unattempted() {
        struct NamedChannel(String, Arc<AtomicUsize>);

        #[async_trait::async_trait]
        impl MessageChannel for NamedChannel {
            fn name(&self) -> &str {
                &self.0
            }
            fn channel_type(&self) -> &str {
                "named"
            }
            fn is_enabled(&self) -> bool {
                true
            }
            async fn send(&self, _message: &Message) -> Result<()> {
                self.1.fetch_add(1, Ordering::SeqCst);
                Ok(())
            }
        }

        let manager = MessageManager::new();
        let sends = Arc::new(AtomicUsize::new(0));

        // 1. When NO channels exist (!report.attempted), dedup_cache must NOT suppress future sends.
        let base_msg = Message::alert(
            MessageSeverity::Warning,
            "Late Channel".into(),
            "body".into(),
            "sensor_1".into(),
        );
        let (_, r0) = manager.try_create_message(base_msg.clone()).await.unwrap();
        assert!(!r0.attempted);

        {
            let reg = manager.channels.read().await;
            reg.register(Arc::new(NamedChannel("ch_a".into(), sends.clone())))
                .await;
            reg.register(Arc::new(NamedChannel("ch_b".into(), sends.clone())))
                .await;
        }

        let (_, r1) = manager.try_create_message(base_msg).await.unwrap();
        assert!(r1.attempted && r1.delivered_any);
        assert_eq!(sends.load(Ordering::SeqCst), 2);

        // 2. action_index separates two Notify actions on the same rule.
        for idx in [0u64, 1u64] {
            let mut m = Message::alert(
                MessageSeverity::Warning,
                "Rule Triggered".into(),
                "body".into(),
                "rule_engine".into(),
            );
            m.metadata = Some(serde_json::json!({
                "rule_id": "rule-1",
                "trigger_source": "dev-1",
                "action_index": idx,
            }));
            let (_, r) = manager.try_create_message(m).await.unwrap();
            assert!(r.attempted);
        }
        assert_eq!(sends.load(Ordering::SeqCst), 6);

        // 3. custom dedup_key takes precedence and dedups across different titles.
        let mut c1 = Message::alert(
            MessageSeverity::Info,
            "Title A".into(),
            "b".into(),
            "s1".into(),
        );
        c1.metadata = Some(serde_json::json!({ "dedup_key": "custom-123" }));
        let mut c2 = Message::alert(
            MessageSeverity::Info,
            "Title B".into(),
            "b".into(),
            "s2".into(),
        );
        c2.metadata = Some(serde_json::json!({ "dedup_key": "custom-123" }));
        assert!(manager.try_create_message(c1).await.unwrap().1.attempted);
        assert!(!manager.try_create_message(c2).await.unwrap().1.attempted);

        // 4. target_channels sorted in fallback dedup_key: ["ch_a"] vs ["ch_b"] do not collide,
        // while ["ch_b", "ch_a"] collides with ["ch_a", "ch_b"].
        let mut t_a = Message::alert(
            MessageSeverity::Info,
            "Targeted".into(),
            "b".into(),
            "src".into(),
        );
        t_a.target_channels = Some(vec!["ch_a".into()]);
        let mut t_b = Message::alert(
            MessageSeverity::Info,
            "Targeted".into(),
            "b".into(),
            "src".into(),
        );
        t_b.target_channels = Some(vec!["ch_b".into()]);
        assert!(manager.try_create_message(t_a).await.unwrap().1.attempted);
        assert!(manager.try_create_message(t_b).await.unwrap().1.attempted);

        let mut t_ab = Message::alert(
            MessageSeverity::Info,
            "Targeted".into(),
            "b".into(),
            "src".into(),
        );
        t_ab.target_channels = Some(vec!["ch_a".into(), "ch_b".into()]);
        let mut t_ba = Message::alert(
            MessageSeverity::Info,
            "Targeted".into(),
            "b".into(),
            "src".into(),
        );
        t_ba.target_channels = Some(vec!["ch_b".into(), "ch_a".into()]);
        assert!(manager.try_create_message(t_ab).await.unwrap().1.attempted);
        assert!(!manager.try_create_message(t_ba).await.unwrap().1.attempted);
    }

    #[tokio::test]
    async fn false_positive_persists_without_external_channel_send() {
        struct SuppressCheckChannel(Arc<AtomicUsize>);

        #[async_trait::async_trait]
        impl MessageChannel for SuppressCheckChannel {
            fn name(&self) -> &str {
                "ops_push"
            }
            fn channel_type(&self) -> &str {
                "counting"
            }
            fn is_enabled(&self) -> bool {
                true
            }
            async fn send(&self, _message: &Message) -> Result<()> {
                self.0.fetch_add(1, Ordering::SeqCst);
                Ok(())
            }
        }

        let manager = MessageManager::new();
        let sends = Arc::new(AtomicUsize::new(0));
        let registry = manager.channels().await;
        registry
            .write()
            .await
            .register(Arc::new(SuppressCheckChannel(sends.clone())))
            .await;
        drop(registry);

        let mut fp = Message::rule(
            MessageSeverity::Info,
            "Rule: FreezerDefrost".into(),
            "Scheduled defrost spike".into(),
            "device:temp-defrost".into(),
        );
        fp.status = MessageStatus::FalsePositive;
        let fp_id = fp.id.clone();

        let (stored, report) = manager.try_create_message(fp).await.unwrap();
        assert_eq!(stored.status, MessageStatus::FalsePositive);
        assert!(!report.attempted);
        assert!(!report.delivered_any);
        assert_eq!(sends.load(Ordering::SeqCst), 0);
        assert!(manager.get_message(&fp_id).await.is_some());
    }

    #[tokio::test]
    async fn pillar_m_gates_external_channels_and_flushes_digest() {
        use neomind_core::decision::{
            DecisionAnswer, DecisionCapabilities, DecisionError, DecisionRequest, DecisionResponse,
            DecisionRuntime, IndexMap,
        };
        use std::sync::Mutex;

        struct CaptureChannel {
            name: &'static str,
            channel_type: &'static str,
            sends: Arc<AtomicUsize>,
            titles: Arc<Mutex<Vec<String>>>,
        }

        #[async_trait::async_trait]
        impl MessageChannel for CaptureChannel {
            fn name(&self) -> &str {
                self.name
            }
            fn channel_type(&self) -> &str {
                self.channel_type
            }
            fn is_enabled(&self) -> bool {
                true
            }
            async fn send(&self, message: &Message) -> Result<()> {
                self.sends.fetch_add(1, Ordering::SeqCst);
                self.titles.lock().unwrap().push(message.title.clone());
                Ok(())
            }
        }

        struct ScriptedOutreachRt {
            calls: Arc<AtomicUsize>,
            action: &'static str,
        }

        #[async_trait::async_trait]
        impl DecisionRuntime for ScriptedOutreachRt {
            async fn decide(
                &self,
                _req: DecisionRequest,
            ) -> std::result::Result<DecisionResponse, DecisionError> {
                self.calls.fetch_add(1, Ordering::SeqCst);
                let mut probs = IndexMap::new();
                probs.insert(self.action.to_string(), 0.92);
                let mut answers = IndexMap::new();
                answers.insert(
                    "outreach_action".to_string(),
                    DecisionAnswer::Choice {
                        choice: self.action.to_string(),
                        choices: Some(vec![self.action.to_string()]),
                        probabilities: probs,
                        confidence: Some(0.92),
                    },
                );
                answers.insert(
                    "break_quiet_hours".to_string(),
                    DecisionAnswer::Noul { noul: 0.1 },
                );
                answers.insert(
                    "requires_human_ack".to_string(),
                    DecisionAnswer::Noul { noul: 0.2 },
                );
                Ok(DecisionResponse {
                    id: None,
                    model: "d1-2b".into(),
                    answers,
                    latency_ms: 12,
                    usage: None,
                })
            }

            fn capabilities(&self) -> DecisionCapabilities {
                DecisionCapabilities::default()
            }

            fn model_name(&self) -> &str {
                "d1-2b"
            }
        }

        let manager = MessageManager::new();
        let sends = Arc::new(AtomicUsize::new(0));
        let titles = Arc::new(Mutex::new(Vec::new()));
        let webhook_sends = Arc::new(AtomicUsize::new(0));
        let webhook_titles = Arc::new(Mutex::new(Vec::new()));
        let registry = manager.channels().await;
        {
            let w = registry.write().await;
            w.register(Arc::new(CaptureChannel {
                name: "ops_telegram",
                channel_type: "telegram",
                sends: sends.clone(),
                titles: titles.clone(),
            }))
            .await;
            w.register(Arc::new(CaptureChannel {
                name: "ops_webhook",
                channel_type: "webhook",
                sends: webhook_sends.clone(),
                titles: webhook_titles.clone(),
            }))
            .await;
        }
        drop(registry);

        let calls = Arc::new(AtomicUsize::new(0));
        let c1 = calls.clone();
        manager
            .set_decision_resolver(Arc::new(move || {
                Some(Arc::new(ScriptedOutreachRt {
                    calls: c1.clone(),
                    action: "in_app_only",
                }))
            }))
            .await;

        // 1. in_app_only suppresses human IM push when targeting IM channel only.
        let mut routine = Message::alert(
            MessageSeverity::Info,
            "Routine patrol OK".into(),
            "All nominal".into(),
            "agent:patrol-1".into(),
        );
        routine.target_channels = Some(vec!["ops_telegram".to_string()]);
        let routine_id = routine.id.clone();
        let (_, r1) = manager.try_create_message(routine).await.unwrap();
        assert_eq!(r1.suppressed_by_policy.as_deref(), Some("in_app_only"));
        assert!(!r1.delivered_any);
        assert_eq!(sends.load(Ordering::SeqCst), 0);
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        assert!(manager.get_message(&routine_id).await.is_some());

        // 1b. Machine-to-machine webhook channel bypasses Pillar M with 0 extra decide calls.
        let mut wh_msg = Message::alert(
            MessageSeverity::Info,
            "Scheduled daily brief".into(),
            "Coldroom nominal 2.4C".into(),
            "agent:daily-brief".into(),
        );
        wh_msg.target_channels = Some(vec!["ops_webhook".to_string()]);
        let (_, r_wh) = manager.try_create_message(wh_msg).await.unwrap();
        assert!(r_wh.suppressed_by_policy.is_none());
        assert!(r_wh.delivered_any);
        assert_eq!(webhook_sends.load(Ordering::SeqCst), 1);
        assert_eq!(calls.load(Ordering::SeqCst), 1);

        // 1c. Explicit security_alert / bypass_outreach_gate bypass Pillar M even on Telegram.
        let mut sec_msg = Message::alert(
            MessageSeverity::Critical,
            "Agent guard alert".into(),
            "[SECURITY ALERT] injection_guard blocked action".into(),
            "agent:guard".into(),
        );
        sec_msg.target_channels = Some(vec!["ops_telegram".to_string()]);
        sec_msg.metadata = Some(serde_json::json!({"security_alert": true}));
        let (_, r_sec) = manager.try_create_message(sec_msg).await.unwrap();
        assert!(r_sec.suppressed_by_policy.is_none());
        assert!(r_sec.delivered_any);
        assert_eq!(sends.load(Ordering::SeqCst), 1);
        assert_eq!(calls.load(Ordering::SeqCst), 1);

        // 2. Emergency bypasses Pillar M with 0 extra decide calls and pushes immediately.
        let mut emerg = Message::alert(
            MessageSeverity::Emergency,
            "E-Stop triggered".into(),
            "Line 1 halted".into(),
            "sensor:estop-1".into(),
        );
        emerg.target_channels = Some(vec!["ops_telegram".to_string()]);
        let (_, r2) = manager.try_create_message(emerg).await.unwrap();
        assert!(r2.suppressed_by_policy.is_none());
        assert!(r2.delivered_any);
        assert_eq!(sends.load(Ordering::SeqCst), 2);
        assert_eq!(calls.load(Ordering::SeqCst), 1);

        // 3. batch_digest queues without immediate push, then flush_outreach_digest sends 1 consolidated message.
        let c2 = calls.clone();
        manager
            .set_decision_resolver(Arc::new(move || {
                Some(Arc::new(ScriptedOutreachRt {
                    calls: c2.clone(),
                    action: "batch_digest",
                }))
            }))
            .await;
        let mut d1 = Message::alert(
            MessageSeverity::Warning,
            "Battery 22%".into(),
            "Door sensor battery trending low".into(),
            "sensor:door-1".into(),
        );
        d1.target_channels = Some(vec!["ops_telegram".to_string()]);
        let (_, r3) = manager.try_create_message(d1).await.unwrap();
        assert_eq!(r3.suppressed_by_policy.as_deref(), Some("batch_digest"));
        assert_eq!(sends.load(Ordering::SeqCst), 2);
        assert_eq!(manager.pending_digest_count().await, 1);

        let flushed = manager.flush_outreach_digest().await.unwrap();
        assert!(flushed.is_some());
        assert_eq!(manager.pending_digest_count().await, 0);
        assert_eq!(sends.load(Ordering::SeqCst), 3);
        assert!(
            titles
                .lock()
                .unwrap()
                .last()
                .unwrap()
                .to_lowercase()
                .contains("digest")
        );
    }

    #[tokio::test]
    async fn flush_outreach_digest_isolates_channels_and_requeues_only_failed_group() {
        struct CaptureChannel {
            ch_name: String,
            fail: bool,
            bodies: Arc<std::sync::Mutex<Vec<String>>>,
        }
        #[async_trait::async_trait]
        impl MessageChannel for CaptureChannel {
            fn name(&self) -> &str {
                &self.ch_name
            }
            fn channel_type(&self) -> &str {
                "webhook"
            }
            fn is_enabled(&self) -> bool {
                true
            }
            async fn send(&self, msg: &Message) -> Result<()> {
                if self.fail {
                    return Err(anyhow::anyhow!("send failed").into());
                }
                self.bodies.lock().unwrap().push(msg.message.clone());
                Ok(())
            }
        }

        let manager = MessageManager::new();
        let bodies_a = Arc::new(std::sync::Mutex::new(Vec::new()));
        let bodies_b = Arc::new(std::sync::Mutex::new(Vec::new()));
        let registry = manager.channels().await;
        {
            let w = registry.write().await;
            w.register(Arc::new(CaptureChannel {
                ch_name: "team_a".into(),
                fail: false,
                bodies: bodies_a.clone(),
            }))
            .await;
            w.register(Arc::new(CaptureChannel {
                ch_name: "team_b".into(),
                fail: true,
                bodies: bodies_b.clone(),
            }))
            .await;
        }
        drop(registry);
        {
            let mut q = manager.digest_queue.write().await;
            q.push_back(crate::im_outreach_sysone::DigestEntry {
                timestamp: chrono::Utc::now(),
                severity: "warning".into(),
                source: "src-a".into(),
                title: "SecretA".into(),
                summary: "team A only".into(),
                target_channels: vec!["team_a".into()],
                message_id: None,
            });
            q.push_back(crate::im_outreach_sysone::DigestEntry {
                timestamp: chrono::Utc::now(),
                severity: "warning".into(),
                source: "src-b".into(),
                title: "SecretB".into(),
                summary: "team B only".into(),
                target_channels: vec!["team_b".into()],
                message_id: None,
            });
        }

        let _ = manager.flush_outreach_digest().await.unwrap();
        {
            let a_sent = bodies_a.lock().unwrap();
            assert_eq!(a_sent.len(), 1);
            assert!(a_sent[0].contains("SecretA"));
            assert!(
                !a_sent[0].contains("SecretB"),
                "cross-channel leak detected"
            );
        }

        // Only team_b's failed entry must remain queued, and its failed attempt must not
        // leave a duplicate undelivered digest message stored in-app.
        let q = manager.digest_queue.read().await;
        assert_eq!(q.len(), 1);
        assert_eq!(q[0].title, "SecretB");
        assert_eq!(q[0].target_channels, vec!["team_b".to_string()]);
        drop(q);
        assert_eq!(
            manager.messages.read().await.len(),
            1,
            "only the delivered team_a digest should remain persisted in-app"
        );
    }

    #[tokio::test]
    async fn flush_outreach_digest_prunes_deleted_and_expired_and_skips_disabled_without_spam() {
        struct DisabledChannel;
        #[async_trait::async_trait]
        impl MessageChannel for DisabledChannel {
            fn name(&self) -> &str {
                "disabled_ch"
            }
            fn channel_type(&self) -> &str {
                "telegram"
            }
            fn is_enabled(&self) -> bool {
                false
            }
            async fn send(&self, _msg: &Message) -> Result<()> {
                panic!("disabled channel must never be sent to")
            }
        }

        let manager = MessageManager::new();
        {
            let registry = manager.channels().await;
            registry
                .write()
                .await
                .register(Arc::new(DisabledChannel))
                .await;
        }
        {
            let mut q = manager.digest_queue.write().await;
            // Expired entry (> 24h old)
            q.push_back(crate::im_outreach_sysone::DigestEntry {
                timestamp: chrono::Utc::now() - chrono::Duration::hours(30),
                severity: "warning".into(),
                source: "src-old".into(),
                title: "Stale".into(),
                summary: "expired".into(),
                target_channels: vec!["disabled_ch".into()],
                message_id: None,
            });
            // Deleted channel entry
            q.push_back(crate::im_outreach_sysone::DigestEntry {
                timestamp: chrono::Utc::now(),
                severity: "warning".into(),
                source: "src-del".into(),
                title: "Gone".into(),
                summary: "channel deleted".into(),
                target_channels: vec!["deleted_ch".into()],
                message_id: None,
            });
            // Disabled channel entry (should re-queue silently with 0 stored messages)
            q.push_back(crate::im_outreach_sysone::DigestEntry {
                timestamp: chrono::Utc::now(),
                severity: "warning".into(),
                source: "src-dis".into(),
                title: "Paused".into(),
                summary: "channel disabled".into(),
                target_channels: vec!["disabled_ch".into()],
                message_id: None,
            });
        }

        let res = manager.flush_outreach_digest().await.unwrap();
        assert!(res.is_none(), "no digest delivered -> must return None");
        assert_eq!(
            manager.messages.read().await.len(),
            0,
            "disabled/deleted/expired flush must create zero in-app digest messages"
        );
        let q = manager.digest_queue.read().await;
        assert_eq!(q.len(), 1);
        assert_eq!(q[0].title, "Paused");
    }

    #[tokio::test]
    async fn flush_outreach_digest_unscoped_skips_webhooks_no_phantom_events_and_coalesces_multichannel()
     {
        struct MockChannel {
            name: String,
            ch_type: &'static str,
            enabled: bool,
            fail: bool,
            sends: Arc<std::sync::atomic::AtomicUsize>,
        }
        #[async_trait::async_trait]
        impl MessageChannel for MockChannel {
            fn name(&self) -> &str {
                &self.name
            }
            fn channel_type(&self) -> &str {
                self.ch_type
            }
            fn is_enabled(&self) -> bool {
                self.enabled
            }
            async fn send(&self, _msg: &Message) -> Result<()> {
                self.sends.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                if self.fail {
                    return Err(anyhow::anyhow!("outage").into());
                }
                Ok(())
            }
        }

        let manager = MessageManager::new();
        let bus = Arc::new(neomind_core::EventBus::new());
        let mut rx = bus.subscribe();
        manager.set_event_bus(bus).await;

        let webhook_sends = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let tg_sends = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let fs_sends = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        {
            let reg = manager.channels().await;
            let w = reg.write().await;
            w.register(Arc::new(MockChannel {
                name: "ops_webhook".into(),
                ch_type: "webhook",
                enabled: true,
                fail: false,
                sends: webhook_sends.clone(),
            }))
            .await;
            w.register(Arc::new(MockChannel {
                name: "ops_tg".into(),
                ch_type: "telegram",
                enabled: true,
                fail: true,
                sends: tg_sends.clone(),
            }))
            .await;
            w.register(Arc::new(MockChannel {
                name: "ops_fs".into(),
                ch_type: "feishu",
                enabled: true,
                fail: true,
                sends: fs_sends.clone(),
            }))
            .await;
        }

        let ts = chrono::Utc::now();
        {
            let mut q = manager.digest_queue.write().await;
            // 1) Unscoped entry: must only target IM channels (not ops_webhook)
            q.push_back(crate::im_outreach_sysone::DigestEntry {
                timestamp: ts,
                severity: "warning".into(),
                source: "src-unscoped".into(),
                title: "UnscopedAlert".into(),
                summary: "should not duplicate to webhook".into(),
                target_channels: vec![],
                message_id: None,
            });
            // 2) Multi-channel entry targeting both failing IM channels: must re-coalesce to 1 entry
            q.push_back(crate::im_outreach_sysone::DigestEntry {
                timestamp: ts,
                severity: "warning".into(),
                source: "src-multi".into(),
                title: "MultiAlert".into(),
                summary: "two failing IMs".into(),
                target_channels: vec!["ops_tg".into(), "ops_fs".into()],
                message_id: Some("mid-1".into()),
            });
        }

        let res = manager.flush_outreach_digest().await.unwrap();
        assert!(res.is_none());
        assert_eq!(
            webhook_sends.load(std::sync::atomic::Ordering::SeqCst),
            0,
            "unscoped digest must never fan out to webhook channels"
        );
        assert!(
            rx.try_recv().is_none(),
            "failed digest flush must not publish phantom MessageCreated events"
        );
        assert_eq!(manager.messages.read().await.len(), 0);
        // Queue stays at 2 entries (1 unscoped + 1 coalesced multi-channel), NOT 3.
        assert_eq!(manager.pending_digest_count().await, 2);
    }
}

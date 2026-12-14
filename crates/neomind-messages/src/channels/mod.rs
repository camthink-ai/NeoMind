//! Notification channels for sending messages.

pub mod filter;
pub mod format;

#[cfg(feature = "webhook")]
pub mod webhook;

#[cfg(feature = "email")]
pub mod email;

#[cfg(feature = "telegram")]
pub mod telegram;

#[cfg(feature = "wecom")]
pub mod wecom;

#[cfg(feature = "dingtalk")]
pub mod dingtalk;

#[cfg(feature = "slack")]
pub mod slack;

#[cfg(feature = "feishu")]
pub mod feishu;

pub use filter::ChannelFilter;

use async_trait::async_trait;
use redb::ReadableTable;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;
use tokio::sync::RwLock;

use super::{Error, Message, Result};

#[cfg(feature = "webhook")]
pub use webhook::{WebhookChannel, WebhookChannelFactory};

#[cfg(feature = "email")]
pub use email::{EmailChannel, EmailChannelFactory};

#[cfg(feature = "telegram")]
pub use telegram::{TelegramChannel, TelegramChannelFactory};

#[cfg(feature = "wecom")]
pub use wecom::{WeComChannel, WeComChannelFactory};

#[cfg(feature = "dingtalk")]
pub use dingtalk::{DingTalkChannel, DingTalkChannelFactory};

#[cfg(feature = "slack")]
pub use slack::{SlackChannel, SlackChannelFactory};

#[cfg(feature = "feishu")]
pub use feishu::{FeishuChannel, FeishuChannelFactory};

/// Trait for message channels.
#[async_trait]
pub trait MessageChannel: Send + Sync {
    /// Get the channel name.
    fn name(&self) -> &str;

    /// Get the channel type.
    fn channel_type(&self) -> &str;

    /// Check if the channel is enabled.
    fn is_enabled(&self) -> bool;

    /// Send a message through this channel.
    async fn send(&self, message: &Message) -> Result<()>;

    /// Get the channel configuration as JSON.
    fn get_config(&self) -> Option<serde_json::Value> {
        None
    }

    /// Set recipients for email channels (no-op for other channel types).
    fn set_recipients(&mut self, _recipients: Vec<String>) {}

    /// Get recipients for email channels (empty for other channel types).
    fn get_recipients(&self) -> Vec<String> {
        Vec::new()
    }
}

/// Factory trait for creating message channels from configuration.
pub trait ChannelFactory: Send + Sync {
    /// Get the channel type this factory creates.
    fn channel_type(&self) -> &str;

    /// Create a channel from configuration.
    fn create(&self, config: &serde_json::Value) -> Result<std::sync::Arc<dyn MessageChannel>>;
}

/// Persistent channel configuration for storage.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StoredChannelConfig {
    /// Channel name
    pub name: String,
    /// Channel type (webhook, email, etc.)
    pub channel_type: String,
    /// Channel configuration
    pub config: serde_json::Value,
    /// Whether the channel is enabled
    pub enabled: bool,
    /// Filter for message routing
    #[serde(default)]
    pub filter: ChannelFilter,
}

/// Combined in-memory channel state, protected by a single RwLock to avoid
/// lock contention when multiple maps must be accessed together.
struct ChannelState {
    channels: HashMap<String, Arc<dyn MessageChannel>>,
    configs: HashMap<String, serde_json::Value>,
    enabled_states: HashMap<String, bool>,
    recipients: HashMap<String, Vec<String>>,
    filters: HashMap<String, ChannelFilter>,
}

/// Channel registry for managing notification channels.
pub struct ChannelRegistry {
    /// All in-memory channel data behind one lock (B12 fix).
    state: RwLock<ChannelState>,
    /// Persistent storage backend (redb).
    /// Only used to clone out the `Arc<Database>` and then dropped before I/O.
    storage: RwLock<Option<Arc<redb::Database>>>,
}

impl Default for ChannelRegistry {
    fn default() -> Self {
        Self::new()
    }
}

impl ChannelRegistry {
    /// Create a new in-memory channel registry (no persistence).
    pub fn new() -> Self {
        Self {
            state: RwLock::new(ChannelState {
                channels: HashMap::new(),
                configs: HashMap::new(),
                enabled_states: HashMap::new(),
                recipients: HashMap::new(),
                filters: HashMap::new(),
            }),
            storage: RwLock::new(None),
        }
    }

    /// Create a channel registry with persistent storage.
    pub fn with_storage<P: AsRef<Path>>(data_dir: P) -> Result<Self> {
        let data_dir = data_dir.as_ref();
        std::fs::create_dir_all(data_dir)
            .map_err(|e| Error::Storage(format!("Failed to create data directory: {}", e)))?;

        let db_path = data_dir.join("channels.redb");
        let db = redb::Database::create(&db_path)
            .map_err(|e| Error::Storage(format!("Failed to open channels database: {}", e)))?;

        // Create tables
        let write_txn = db
            .begin_write()
            .map_err(|e| Error::Storage(format!("Failed to begin write: {}", e)))?;
        {
            write_txn
                .open_table(redb::TableDefinition::<&str, &str>::new("channels"))
                .map_err(|e| Error::Storage(format!("Failed to open channels table: {}", e)))?;
            write_txn
                .open_table(redb::TableDefinition::<&str, &str>::new("recipients"))
                .map_err(|e| Error::Storage(format!("Failed to open recipients table: {}", e)))?;
        }
        write_txn
            .commit()
            .map_err(|e| Error::Storage(format!("Failed to commit: {}", e)))?;

        // Pre-populate the in-memory filter cache from persisted configs so
        // get_filter never has to open redb on the hot delivery path.
        let mut initial_filters = HashMap::new();
        if let Ok(read_txn) = db.begin_read() {
            if let Ok(table) =
                read_txn.open_table(redb::TableDefinition::<&str, &str>::new("channels"))
            {
                if let Ok(iter) = table.iter() {
                    for (_, value) in iter.flatten() {
                        if let Ok(stored) =
                            serde_json::from_str::<StoredChannelConfig>(value.value())
                        {
                            initial_filters.insert(stored.name, stored.filter);
                        }
                    }
                }
            }
        }

        Ok(Self {
            state: RwLock::new(ChannelState {
                channels: HashMap::new(),
                configs: HashMap::new(),
                enabled_states: HashMap::new(),
                recipients: HashMap::new(),
                filters: initial_filters,
            }),
            storage: RwLock::new(Some(Arc::new(db))),
        })
    }

    /// Load persisted channel configurations.
    /// Returns a list of stored channel configs that need to be recreated.
    pub async fn load_persisted(&self) -> Vec<StoredChannelConfig> {
        let db = {
            let storage = self.storage.read().await;
            storage.as_ref().cloned()
        };
        if let Some(db) = db {
            let read_txn = match db.begin_read() {
                Ok(txn) => txn,
                Err(e) => {
                    tracing::warn!("Failed to read channels from storage: {}", e);
                    return Vec::new();
                }
            };

            let table =
                match read_txn.open_table(redb::TableDefinition::<&str, &str>::new("channels")) {
                    Ok(t) => t,
                    Err(e) => {
                        tracing::warn!("Failed to open channels table: {}", e);
                        return Vec::new();
                    }
                };

            let mut configs = Vec::new();
            let iter = match table.iter() {
                Ok(i) => i,
                Err(e) => {
                    tracing::warn!("Failed to iterate channels: {}", e);
                    return Vec::new();
                }
            };

            for result in iter {
                let (_key, value) = match result {
                    Ok(r) => r,
                    Err(e) => {
                        tracing::warn!("Failed to read channel entry: {}", e);
                        continue;
                    }
                };
                if let Ok(stored) = serde_json::from_str::<StoredChannelConfig>(value.value()) {
                    // Also load into memory
                    let mut state = self.state.write().await;
                    state
                        .configs
                        .insert(stored.name.clone(), stored.config.clone());
                    state
                        .filters
                        .insert(stored.name.clone(), stored.filter.clone());
                    drop(state);
                    configs.push(stored);
                }
            }

            tracing::info!("Loaded {} persisted channel configurations", configs.len());
            return configs;
        }
        Vec::new()
    }

    /// Save a channel configuration to persistent storage.
    /// Clones the `Arc<Database>` and drops the read lock before performing
    /// I/O, so the storage lock is not held across a write transaction (B13 fix).
    async fn save_channel(&self, stored: &StoredChannelConfig) -> Result<()> {
        let db = {
            let storage = self.storage.read().await;
            storage.as_ref().cloned()
        };
        if let Some(db) = db {
            let json = serde_json::to_string(stored).map_err(|e| {
                Error::Storage(format!("Failed to serialize channel config: {}", e))
            })?;

            let write_txn = db
                .begin_write()
                .map_err(|e| Error::Storage(format!("Failed to begin write: {}", e)))?;

            {
                let mut table = write_txn
                    .open_table(redb::TableDefinition::<&str, &str>::new("channels"))
                    .map_err(|e| Error::Storage(format!("Failed to open channels table: {}", e)))?;
                table
                    .insert(stored.name.as_str(), json.as_str())
                    .map_err(|e| Error::Storage(format!("Failed to save channel config: {}", e)))?;
            }

            write_txn
                .commit()
                .map_err(|e| Error::Storage(format!("Failed to commit: {}", e)))?;

            tracing::debug!("Saved channel configuration: {}", stored.name);
        }
        Ok(())
    }

    /// Delete a channel configuration from persistent storage.
    async fn delete_channel(&self, name: &str) -> Result<()> {
        let db = {
            let storage = self.storage.read().await;
            storage.as_ref().cloned()
        };
        if let Some(db) = db {
            let write_txn = db
                .begin_write()
                .map_err(|e| Error::Storage(format!("Failed to begin write: {}", e)))?;

            {
                let mut table = write_txn
                    .open_table(redb::TableDefinition::<&str, &str>::new("channels"))
                    .map_err(|e| Error::Storage(format!("Failed to open channels table: {}", e)))?;
                table.remove(name).map_err(|e| {
                    Error::Storage(format!("Failed to delete channel config: {}", e))
                })?;
            }

            write_txn
                .commit()
                .map_err(|e| Error::Storage(format!("Failed to commit: {}", e)))?;

            tracing::debug!("Deleted channel configuration: {}", name);
        }
        Ok(())
    }

    /// Register a channel instance.
    pub async fn register(&self, channel: Arc<dyn MessageChannel>) {
        let name = channel.name().to_string();
        self.state.write().await.channels.insert(name, channel);
    }

    /// Register a channel with its configuration (persists to storage).
    pub async fn register_with_config(
        &self,
        name: String,
        channel: Arc<dyn MessageChannel>,
        config: serde_json::Value,
    ) {
        let channel_type = channel.channel_type().to_string();
        let enabled = channel.is_enabled();
        let email_recipients: Option<Vec<String>> = if channel_type == "email" {
            config.get("recipients").and_then(|v| {
                v.as_array().map(|arr| {
                    arr.iter()
                        .filter_map(|x| x.as_str().map(str::to_string))
                        .collect()
                })
            })
        } else {
            None
        };

        // Save to memory
        let existing_filter = {
            let mut state = self.state.write().await;
            state.channels.insert(name.clone(), channel);
            state.configs.insert(name.clone(), config.clone());
            if let Some(ref recips) = email_recipients {
                state.recipients.insert(name.clone(), recips.clone());
            }
            state.filters.entry(name.clone()).or_default().clone()
        };

        // Persist to storage. The filter is NOT this function's to manage —
        // overwriting it with the default wiped a user-configured
        // ChannelFilter whenever the channel was re-registered (e.g. via the
        // update handler), silently routing the channel back to accept-all.
        // Preserve the stored filter; only a fresh channel starts at default.
        let stored = StoredChannelConfig {
            name: name.clone(),
            channel_type,
            config,
            enabled,
            filter: existing_filter,
        };
        if let Err(e) = self.save_channel(&stored).await {
            tracing::warn!("Failed to persist channel config: {}", e);
        }
        if email_recipients.is_some() {
            if let Err(e) = self.save_recipients(&name).await {
                tracing::warn!("Failed to persist channel recipients: {}", e);
            }
        }
    }

    /// Unregister a channel by name (also removes from persistent storage).
    pub async fn unregister(&self, name: &str) -> bool {
        let removed = {
            let mut state = self.state.write().await;
            state.channels.remove(name).is_some() || state.configs.remove(name).is_some()
        };

        if removed {
            // Clear per-channel overrides too. The enabled toggle and (email)
            // recipients used to survive a delete — re-creating a channel with
            // the same name silently inherited the deleted channel's state.
            {
                let mut state = self.state.write().await;
                state.enabled_states.remove(name);
                state.recipients.remove(name);
                state.filters.remove(name);
            }

            // Remove from persistent storage
            if let Err(e) = self.delete_channel(name).await {
                tracing::warn!("Failed to delete channel from storage: {}", e);
            }
            if let Err(e) = self.delete_recipients(name).await {
                tracing::warn!("Failed to delete channel recipients from storage: {}", e);
            }
        }

        removed
    }

    /// Get a channel by name.
    pub async fn get(&self, name: &str) -> Option<Arc<dyn MessageChannel>> {
        self.state.read().await.channels.get(name).cloned()
    }

    /// List all channel names.
    pub async fn list_names(&self) -> Vec<String> {
        self.state.read().await.channels.keys().cloned().collect()
    }

    /// Get the number of channels.
    pub async fn len(&self) -> usize {
        self.state.read().await.channels.len()
    }

    /// Check if empty.
    pub async fn is_empty(&self) -> bool {
        self.state.read().await.channels.is_empty()
    }

    /// Get detailed information about a channel.
    pub async fn get_info(&self, name: &str) -> Option<ChannelInfo> {
        let state = self.state.read().await;
        state.channels.get(name).map(|channel| {
            // Check if there's an override in enabled_states, otherwise use channel's internal state
            let enabled = state
                .enabled_states
                .get(name)
                .copied()
                .unwrap_or_else(|| channel.is_enabled());
            let channel_type = channel.channel_type().to_string();
            // Include recipients for email channels
            let channel_recipients = if channel_type == "email" {
                state.recipients.get(name).cloned()
            } else {
                None
            };
            ChannelInfo {
                name: name.to_string(),
                channel_type,
                enabled,
                config: state.configs.get(name).cloned(),
                recipients: channel_recipients,
            }
        })
    }

    /// List all channels with info.
    pub async fn list_info(&self) -> Vec<ChannelInfo> {
        let state = self.state.read().await;
        state
            .channels
            .keys()
            .map(|name| {
                let channel = state.channels.get(name);
                let channel_type = channel
                    .map(|c| c.channel_type().to_string())
                    .unwrap_or_default();
                // Include recipients for email channels
                let channel_recipients = if channel_type == "email" {
                    state.recipients.get(name).cloned()
                } else {
                    None
                };
                ChannelInfo {
                    name: name.clone(),
                    channel_type: channel_type.clone(),
                    enabled: state
                        .enabled_states
                        .get(name)
                        .copied()
                        .unwrap_or_else(|| channel.map(|c| c.is_enabled()).unwrap_or(false)),
                    config: state.configs.get(name).cloned(),
                    recipients: channel_recipients,
                }
            })
            .collect()
    }

    /// Get channel statistics.
    pub async fn get_stats(&self) -> ChannelStats {
        let state = self.state.read().await;
        let mut by_type = HashMap::new();
        let mut enabled_count = 0;

        for (name, channel) in state.channels.iter() {
            let ct = channel.channel_type().to_string();
            *by_type.entry(ct).or_insert(0) += 1;
            // Check override first, then channel's internal state
            let is_enabled = state
                .enabled_states
                .get(name)
                .copied()
                .unwrap_or_else(|| channel.is_enabled());
            if is_enabled {
                enabled_count += 1;
            }
        }

        ChannelStats {
            total: state.channels.len(),
            enabled: enabled_count,
            disabled: state.channels.len() - enabled_count,
            by_type,
        }
    }

    /// Set the enabled state of a channel.
    /// This updates both the in-memory state and persists to storage.
    pub async fn set_enabled(&self, name: &str, enabled: bool) -> Result<()> {
        // Check if channel exists & gather data for persistence in one lock scope
        let persist_data = {
            let state = self.state.read().await;
            if !state.channels.contains_key(name) {
                return Err(Error::NotFound(format!("Channel not found: {}", name)));
            }
            // Collect what we need for persistence, then drop the lock before I/O
            let config = state.configs.get(name).cloned();
            let channel = state.channels.get(name).cloned();
            (config, channel)
        };

        // Update in-memory state
        {
            let mut state = self.state.write().await;
            state.enabled_states.insert(name.to_string(), enabled);
        }

        // Persist the enabled-state change.
        // IMPORTANT: we must preserve the existing filter — reading the
        // current stored config first and only overwriting the `enabled`
        // field. Earlier this constructed a fresh `StoredChannelConfig`
        // with `filter: ChannelFilter::default()`, which silently wiped
        // any user-configured filter every time the operator toggled the
        // channel's enabled flag. Since `get_filter` reads from disk on
        // every send, the loss was immediate and silent.
        if let (Some(config), Some(channel)) = persist_data {
            let existing_filter = self.get_filter(name).await;
            let stored = StoredChannelConfig {
                name: name.to_string(),
                channel_type: channel.channel_type().to_string(),
                config,
                enabled,
                filter: existing_filter,
            };
            self.save_channel(&stored).await?;
        }

        tracing::info!("Channel '{}' enabled state set to: {}", name, enabled);
        Ok(())
    }

    /// Effective enabled state for delivery routing.
    ///
    /// This consults the registry's `enabled_states` override FIRST (set by
    /// `set_enabled` / `PUT /channels/:name/enabled`), falling back to the
    /// channel object's own `is_enabled()` only when no override exists.
    ///
    /// `MessageManager::create_message` MUST route through this method
    /// instead of `channel.is_enabled()`. The channel struct's internal
    /// `enabled` field is set once at factory create time and is never
    /// mutated by `set_enabled`, so consulting it directly bypasses the
    /// operator's disable override — the UI would show "disabled" while
    /// alerts continued to fire.
    pub async fn is_enabled_effective(&self, name: &str) -> bool {
        let state = self.state.read().await;
        if let Some(enabled) = state.enabled_states.get(name) {
            return *enabled;
        }
        // No override registered: fall back to channel's own field.
        // This only happens for channels that were never toggled after
        // server start (e.g. registered without going through set_enabled).
        match state.channels.get(name) {
            Some(channel) => channel.is_enabled(),
            None => false,
        }
    }

    /// Test a channel by sending a test message.
    pub async fn test(&self, name: &str) -> Result<TestResult> {
        let channel = {
            let state = self.state.read().await;
            state
                .channels
                .get(name)
                .cloned()
                .ok_or_else(|| Error::NotFound(format!("Channel not found: {}", name)))?
        };

        if !self.is_enabled_effective(name).await {
            return Ok(TestResult {
                success: false,
                message: format!("Channel '{}' is disabled", name),
                message_zh: format!("通道 '{}' 已禁用", name),
                duration_ms: 0,
            });
        }

        let test_message = Message::system_with_severity(
            crate::MessageSeverity::Info,
            "Test Message".to_string(),
            "This is a test message to verify the channel is working.".to_string(),
        );

        let start = std::time::Instant::now();
        match channel.send(&test_message).await {
            Ok(()) => Ok(TestResult {
                success: true,
                message: "Test message sent successfully".to_string(),
                message_zh: "测试消息发送成功".to_string(),
                duration_ms: start.elapsed().as_millis() as u64,
            }),
            Err(e) => {
                // Scrub BEFORE the response: reqwest's Display embeds the full
                // request URL, and channel tokens live in URLs (telegram bot
                // tokens, dingtalk access_token+sign, webhook keys). The
                // manager's scrub on the create_message path used to be the
                // ONLY scrub — this endpoint handed the working credential
                // straight back to the API client.
                let scrubbed = crate::manager::scrub_credentials(&e.to_string());
                Ok(TestResult {
                    success: false,
                    message: format!("Failed to send test message: {}", scrubbed),
                    message_zh: format!("发送测试消息失败: {}", scrubbed),
                    duration_ms: start.elapsed().as_millis() as u64,
                })
            }
        }
    }

    // ========== Recipient Management (for Email Channels) ==========

    /// Get recipients for a channel (`None` if no recipient list was explicitly stored).
    pub async fn get_persisted_recipients(&self, channel_name: &str) -> Option<Vec<String>> {
        let state = self.state.read().await;
        state.recipients.get(channel_name).cloned()
    }

    /// Get recipients for a channel.
    pub async fn get_recipients(&self, channel_name: &str) -> Vec<String> {
        let state = self.state.read().await;
        state
            .recipients
            .get(channel_name)
            .cloned()
            .unwrap_or_default()
    }

    /// Add a recipient to a channel.
    pub async fn add_recipient(&self, channel_name: &str, email: &str) -> Result<()> {
        // Check if channel exists and get its type
        let channel_type = {
            let state = self.state.read().await;
            let channel = state
                .channels
                .get(channel_name)
                .ok_or_else(|| Error::NotFound(format!("Channel not found: {}", channel_name)))?;
            channel.channel_type().to_string()
        };

        // Validate email format (basic check)
        if !email.contains('@') || email.is_empty() {
            return Err(Error::InvalidConfiguration(
                "Invalid email address".to_string(),
            ));
        }

        // Add to memory
        {
            let mut state = self.state.write().await;
            let channel_recipients = state
                .recipients
                .entry(channel_name.to_string())
                .or_default();
            if channel_recipients.contains(&email.to_string()) {
                return Err(Error::InvalidConfiguration(
                    "Recipient already exists".to_string(),
                ));
            }
            channel_recipients.push(email.to_string());
        }

        // Update the channel with new recipients first (recreate for email channels)
        // Do this before persisting so we can rollback on failure
        if channel_type == "email" {
            if let Err(e) = self.recreate_email_channel(channel_name).await {
                // Rollback: remove from memory
                let mut state = self.state.write().await;
                if let Some(channel_recipients) = state.recipients.get_mut(channel_name) {
                    channel_recipients.retain(|r| r != email);
                }
                return Err(e);
            }
        }

        // Persist to storage only after channel recreation succeeds
        self.save_recipients(channel_name).await?;

        tracing::info!("Added recipient '{}' to channel '{}'", email, channel_name);
        Ok(())
    }

    /// Remove a recipient from a channel.
    pub async fn remove_recipient(&self, channel_name: &str, email: &str) -> Result<()> {
        // Check if channel exists and get its type
        let channel_type = {
            let state = self.state.read().await;
            let channel = state
                .channels
                .get(channel_name)
                .ok_or_else(|| Error::NotFound(format!("Channel not found: {}", channel_name)))?;
            channel.channel_type().to_string()
        };

        // Remove from memory
        let removed = {
            let mut state = self.state.write().await;
            if let Some(channel_recipients) = state.recipients.get_mut(channel_name) {
                let initial_len = channel_recipients.len();
                channel_recipients.retain(|r| r != email);
                channel_recipients.len() < initial_len
            } else {
                false
            }
        };

        if !removed {
            return Err(Error::NotFound(format!("Recipient not found: {}", email)));
        }

        // Update the channel with new recipients first (recreate for email channels)
        if channel_type == "email" {
            if let Err(e) = self.recreate_email_channel(channel_name).await {
                // Rollback: add back to memory
                let mut state = self.state.write().await;
                let channel_recipients = state
                    .recipients
                    .entry(channel_name.to_string())
                    .or_default();
                channel_recipients.push(email.to_string());
                return Err(e);
            }
        }

        // Persist to storage only after channel recreation succeeds
        self.save_recipients(channel_name).await?;

        tracing::info!(
            "Removed recipient '{}' from channel '{}'",
            email,
            channel_name
        );
        Ok(())
    }

    /// Recreate an email channel with updated recipients.
    async fn recreate_email_channel(&self, channel_name: &str) -> Result<()> {
        let (config, enabled, recipients) = {
            let state = self.state.read().await;
            let channel = state
                .channels
                .get(channel_name)
                .ok_or_else(|| Error::NotFound(format!("Channel not found: {}", channel_name)))?;

            let config = state.configs.get(channel_name).cloned().ok_or_else(|| {
                Error::InvalidConfiguration("Channel config not found".to_string())
            })?;

            let enabled = state
                .enabled_states
                .get(channel_name)
                .copied()
                .unwrap_or_else(|| channel.is_enabled());

            let recipients = state
                .recipients
                .get(channel_name)
                .cloned()
                .unwrap_or_default();

            (config, enabled, recipients)
        };

        // Build new config with recipients
        let mut new_config = config.clone();
        if let Some(obj) = new_config.as_object_mut() {
            obj.insert("recipients".to_string(), serde_json::json!(recipients));
            obj.insert("enabled".to_string(), serde_json::json!(enabled));
            obj.insert("name".to_string(), serde_json::json!(channel_name));
        }

        // Create new channel using factory
        #[cfg(feature = "email")]
        {
            let factory = EmailChannelFactory;
            let new_channel = factory.create(&new_config)?;

            // Replace the old channel and keep stored config in sync with recipients/enabled
            let mut state = self.state.write().await;
            state.channels.insert(channel_name.to_string(), new_channel);
            state
                .configs
                .insert(channel_name.to_string(), new_config.clone());
        }

        #[cfg(feature = "email")]
        {
            let existing_filter = self.get_filter(channel_name).await;
            let stored = StoredChannelConfig {
                name: channel_name.to_string(),
                channel_type: "email".to_string(),
                config: new_config,
                enabled,
                filter: existing_filter,
            };
            if let Err(e) = self.save_channel(&stored).await {
                tracing::warn!(
                    "Failed to persist updated email channel config '{}': {}",
                    channel_name,
                    e
                );
            }
        }

        tracing::debug!(
            "Recreated email channel '{}' with {} recipients",
            channel_name,
            recipients.len()
        );
        Ok(())
    }

    /// Save recipients for a channel to persistent storage.
    async fn save_recipients(&self, channel_name: &str) -> Result<()> {
        // Clone out the data we need, then drop all locks before I/O (B13 fix).
        let (db, channel_recipients) = {
            let db = {
                let storage = self.storage.read().await;
                storage.as_ref().cloned()
            };
            let channel_recipients = {
                let state = self.state.read().await;
                state
                    .recipients
                    .get(channel_name)
                    .cloned()
                    .unwrap_or_default()
            };
            (db, channel_recipients)
        };

        if let Some(db) = db {
            let json = serde_json::to_string(&channel_recipients)
                .map_err(|e| Error::Storage(format!("Failed to serialize recipients: {}", e)))?;

            let write_txn = db
                .begin_write()
                .map_err(|e| Error::Storage(format!("Failed to begin write: {}", e)))?;

            {
                let mut table = write_txn
                    .open_table(redb::TableDefinition::<&str, &str>::new("recipients"))
                    .map_err(|e| {
                        Error::Storage(format!("Failed to open recipients table: {}", e))
                    })?;
                table
                    .insert(channel_name, json.as_str())
                    .map_err(|e| Error::Storage(format!("Failed to save recipients: {}", e)))?;
            }

            write_txn
                .commit()
                .map_err(|e| Error::Storage(format!("Failed to commit: {}", e)))?;
        }
        Ok(())
    }

    /// Delete a channel's recipients row from persistent storage (called on
    /// unregister so a future channel with the same name starts clean).
    async fn delete_recipients(&self, channel_name: &str) -> Result<()> {
        let db = {
            let storage = self.storage.read().await;
            storage.as_ref().cloned()
        };
        if let Some(db) = db {
            let write_txn = db
                .begin_write()
                .map_err(|e| Error::Storage(format!("Failed to begin write: {}", e)))?;

            {
                let mut table = write_txn
                    .open_table(redb::TableDefinition::<&str, &str>::new("recipients"))
                    .map_err(|e| {
                        Error::Storage(format!("Failed to open recipients table: {}", e))
                    })?;
                table
                    .remove(channel_name)
                    .map_err(|e| Error::Storage(format!("Failed to delete recipients: {}", e)))?;
            }

            write_txn
                .commit()
                .map_err(|e| Error::Storage(format!("Failed to commit: {}", e)))?;
        }
        Ok(())
    }

    /// Load recipients for a channel from persistent storage.
    pub async fn load_recipients(&self, channel_name: &str) {
        let db = {
            let storage = self.storage.read().await;
            storage.as_ref().cloned()
        };
        if let Some(db) = db {
            let read_txn = match db.begin_read() {
                Ok(txn) => txn,
                Err(e) => {
                    tracing::warn!("Failed to read recipients: {}", e);
                    return;
                }
            };

            let table =
                match read_txn.open_table(redb::TableDefinition::<&str, &str>::new("recipients")) {
                    Ok(t) => t,
                    Err(e) => {
                        tracing::debug!("Recipients table not found or empty: {}", e);
                        return;
                    }
                };

            if let Ok(Some(value)) = table.get(channel_name) {
                if let Ok(loaded) = serde_json::from_str::<Vec<String>>(value.value()) {
                    let mut state = self.state.write().await;
                    state.recipients.insert(channel_name.to_string(), loaded);
                    tracing::debug!("Loaded recipients for channel '{}'", channel_name);
                }
            }
        }
    }

    /// Load all recipients from storage.
    pub async fn load_all_recipients(&self) {
        let db = {
            let storage = self.storage.read().await;
            storage.as_ref().cloned()
        };
        if let Some(db) = db {
            let read_txn = match db.begin_read() {
                Ok(txn) => txn,
                Err(e) => {
                    tracing::warn!("Failed to read recipients: {}", e);
                    return;
                }
            };

            let table =
                match read_txn.open_table(redb::TableDefinition::<&str, &str>::new("recipients")) {
                    Ok(t) => t,
                    Err(e) => {
                        tracing::debug!("Recipients table not found: {}", e);
                        return;
                    }
                };

            let iter = match table.iter() {
                Ok(i) => i,
                Err(e) => {
                    tracing::warn!("Failed to iterate recipients: {}", e);
                    return;
                }
            };

            let mut count = 0;
            let mut state = self.state.write().await;
            for (key, value) in iter.flatten() {
                if let Ok(loaded) = serde_json::from_str::<Vec<String>>(value.value()) {
                    state.recipients.insert(key.value().to_string(), loaded);
                    count += 1;
                }
            }

            tracing::info!("Loaded recipients for {} channels", count);
        }
    }

    // ========== Filter Management ==========

    /// Get the filter for a channel (returns default filter if not found).
    /// Reads directly from the in-memory filter cache without opening redb per message.
    pub async fn get_filter(&self, channel_name: &str) -> ChannelFilter {
        self.state
            .read()
            .await
            .filters
            .get(channel_name)
            .cloned()
            .unwrap_or_default()
    }

    /// Set the filter for a channel.
    pub async fn set_filter(&self, channel_name: &str, filter: ChannelFilter) -> Result<()> {
        let db = {
            let storage = self.storage.read().await;
            storage.as_ref().cloned()
        };
        if let Some(db) = db {
            // Read existing config
            let read_txn = db
                .begin_read()
                .map_err(|e| Error::Storage(format!("Failed to begin read: {}", e)))?;

            let table = read_txn
                .open_table(redb::TableDefinition::<&str, &str>::new("channels"))
                .map_err(|e| Error::Storage(format!("Failed to open channels table: {}", e)))?;

            let existing = table
                .get(channel_name)
                .map_err(|e| Error::Storage(format!("Failed to read channel: {}", e)))?;

            if let Some(value) = existing {
                let mut stored: StoredChannelConfig =
                    serde_json::from_str(value.value()).map_err(|e| {
                        Error::Storage(format!("Failed to deserialize channel config: {}", e))
                    })?;

                // Update filter
                stored.filter = filter.clone();

                // Save updated config
                let json = serde_json::to_string(&stored).map_err(|e| {
                    Error::Storage(format!("Failed to serialize channel config: {}", e))
                })?;

                let write_txn = db
                    .begin_write()
                    .map_err(|e| Error::Storage(format!("Failed to begin write: {}", e)))?;

                {
                    let mut table = write_txn
                        .open_table(redb::TableDefinition::<&str, &str>::new("channels"))
                        .map_err(|e| {
                            Error::Storage(format!("Failed to open channels table: {}", e))
                        })?;
                    table.insert(channel_name, json.as_str()).map_err(|e| {
                        Error::Storage(format!("Failed to save channel filter: {}", e))
                    })?;
                }

                write_txn
                    .commit()
                    .map_err(|e| Error::Storage(format!("Failed to commit: {}", e)))?;

                self.state
                    .write()
                    .await
                    .filters
                    .insert(channel_name.to_string(), filter);
                tracing::info!("Updated filter for channel '{}'", channel_name);
            } else {
                let mut state = self.state.write().await;
                if state.channels.contains_key(channel_name) {
                    state.filters.insert(channel_name.to_string(), filter);
                }
            }
        } else {
            self.state
                .write()
                .await
                .filters
                .insert(channel_name.to_string(), filter);
        }
        Ok(())
    }
}

/// Information about a registered channel.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChannelInfo {
    /// Channel name (unique identifier)
    pub name: String,
    /// Channel type (console, memory, webhook, email)
    pub channel_type: String,
    /// Whether the channel is enabled
    pub enabled: bool,
    /// Channel configuration (optional)
    #[serde(skip_serializing_if = "Option::is_none")]
    pub config: Option<serde_json::Value>,
    /// Recipients for email channels (optional)
    #[serde(skip_serializing_if = "Option::is_none")]
    pub recipients: Option<Vec<String>>,
}

/// Channel statistics.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChannelStats {
    /// Total number of channels
    pub total: usize,
    /// Number of enabled channels
    pub enabled: usize,
    /// Number of disabled channels
    pub disabled: usize,
    /// Channels grouped by type
    pub by_type: HashMap<String, usize>,
}

/// Result of a channel test.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TestResult {
    /// Whether the test was successful
    pub success: bool,
    /// Result message (English)
    pub message: String,
    /// Result message (Chinese)
    pub message_zh: String,
    /// Time taken for the test in milliseconds
    pub duration_ms: u64,
}

/// Channel type information.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChannelTypeInfo {
    pub id: String,
    pub name: String,
    pub name_zh: String,
    pub description: String,
    pub description_zh: String,
    pub icon: String,
    pub category: String,
    /// Official vendor doc explaining how to obtain this channel's
    /// credentials (bot token, webhook key, SMTP authorization code, …).
    /// English where the vendor maintains one; empty when there is nothing
    /// external to obtain.
    #[serde(default)]
    pub docs_url: String,
    /// Chinese variant of `docs_url` where the vendor maintains a separate
    /// zh doc; empty otherwise (fall back to `docs_url`).
    #[serde(default)]
    pub docs_url_zh: String,
}

/// List all available channel types.
pub fn list_channel_types() -> Vec<ChannelTypeInfo> {
    // Doc links point at the page that walks a customer through creating the
    // bot/webhook and copying the values the config form asks for. Verified
    // live 2026-09; Slack's old api.slack.dev URL 302s to docs.slack.dev, so
    // link the target directly.
    vec![
        #[cfg(feature = "webhook")]
        ChannelTypeInfo {
            id: "webhook".to_string(),
            name: "Webhook".to_string(),
            name_zh: "Webhook".to_string(),
            description: "Send messages via HTTP POST to a webhook URL".to_string(),
            description_zh: "通过 HTTP POST 将消息发送到 Webhook URL".to_string(),
            icon: "webhook".to_string(),
            category: "external".to_string(),
            docs_url: "https://wiki.camthink.ai/docs/neomind/user-guide/notifications".to_string(),
            docs_url_zh: "https://wiki.camthink.ai/docs/neomind/user-guide/notifications"
                .to_string(),
        },
        #[cfg(feature = "email")]
        ChannelTypeInfo {
            id: "email".to_string(),
            name: "Email".to_string(),
            name_zh: "邮件".to_string(),
            description: "Send messages via email".to_string(),
            description_zh: "通过邮件发送消息".to_string(),
            icon: "mail".to_string(),
            category: "external".to_string(),
            docs_url: "https://support.google.com/mail/answer/7126229".to_string(),
            docs_url_zh: "https://service.mail.qq.com/detail/0/75".to_string(),
        },
        #[cfg(feature = "telegram")]
        ChannelTypeInfo {
            id: "telegram".to_string(),
            name: "Telegram".to_string(),
            name_zh: "Telegram".to_string(),
            description: "Send messages via Telegram Bot API".to_string(),
            description_zh: "通过 Telegram 机器人发送消息".to_string(),
            icon: "send".to_string(),
            category: "external".to_string(),
            docs_url: "https://core.telegram.org/bots/features".to_string(),
            docs_url_zh: "https://core.telegram.org/bots/features".to_string(),
        },
        #[cfg(feature = "wecom")]
        ChannelTypeInfo {
            id: "wecom".to_string(),
            name: "WeCom".to_string(),
            name_zh: "企业微信".to_string(),
            description: "Send messages via WeCom robot webhook".to_string(),
            description_zh: "通过企业微信机器人发送消息".to_string(),
            icon: "message-square".to_string(),
            category: "external".to_string(),
            docs_url: "https://developer.work.weixin.qq.com/document/path/91745".to_string(),
            docs_url_zh: "https://developer.work.weixin.qq.com/document/path/91745".to_string(),
        },
        #[cfg(feature = "dingtalk")]
        ChannelTypeInfo {
            id: "dingtalk".to_string(),
            name: "DingTalk".to_string(),
            name_zh: "钉钉".to_string(),
            description: "Send messages via DingTalk custom robot".to_string(),
            description_zh: "通过钉钉自定义机器人发送消息".to_string(),
            icon: "message-circle".to_string(),
            category: "external".to_string(),
            docs_url: "https://open.dingtalk.com/document/robots/custom-robot-access".to_string(),
            docs_url_zh: "https://open.dingtalk.com/document/robots/custom-robot-access"
                .to_string(),
        },
        #[cfg(feature = "slack")]
        ChannelTypeInfo {
            id: "slack".to_string(),
            name: "Slack".to_string(),
            name_zh: "Slack".to_string(),
            description: "Send messages via Slack Incoming Webhook".to_string(),
            description_zh: "通过 Slack Incoming Webhook 发送消息".to_string(),
            icon: "hash".to_string(),
            category: "external".to_string(),
            docs_url: "https://docs.slack.dev/messaging/sending-messages-using-incoming-webhooks"
                .to_string(),
            docs_url_zh:
                "https://docs.slack.dev/messaging/sending-messages-using-incoming-webhooks"
                    .to_string(),
        },
        #[cfg(feature = "feishu")]
        ChannelTypeInfo {
            id: "feishu".to_string(),
            name: "Feishu".to_string(),
            name_zh: "飞书".to_string(),
            description: "Send messages via Feishu custom bot".to_string(),
            description_zh: "通过飞书自定义机器人发送消息".to_string(),
            icon: "messages-square".to_string(),
            category: "external".to_string(),
            docs_url: "https://open.feishu.cn/document/client-docs/bot-v3/add-custom-bot"
                .to_string(),
            docs_url_zh:
                "https://open.feishu.cn/document/client-docs/bot-v3/add-custom-bot?lang=zh-CN"
                    .to_string(),
        },
    ]
}

/// Get channel type configuration schema.
pub fn get_channel_schema(channel_type: &str) -> Option<serde_json::Value> {
    match channel_type {
        #[cfg(feature = "webhook")]
        "webhook" => Some(serde_json::json!({
            "type": "object",
            "properties": {
                "name": {"type": "string"},
                "url": {"type": "string"},
                "headers": {"type": "object"},
                "timeout_secs": {"type": "integer", "description": "Request timeout in seconds (default: 30)"}
            },
            "required": ["url"]
        })),
        #[cfg(feature = "email")]
        "email" => Some(serde_json::json!({
            "type": "object",
            "properties": {
                "name": {"type": "string"},
                "smtp_server": {"type": "string"},
                "smtp_port": {"type": "integer"},
                "username": {"type": "string"},
                "password": {"type": "string"},
                "from_address": {"type": "string"},
                "use_tls": {"type": "boolean"}
            },
            "required": ["smtp_server", "smtp_port", "username", "password", "from_address"]
        })),
        #[cfg(feature = "telegram")]
        "telegram" => Some(serde_json::json!({
            "type": "object",
            "properties": {
                "name": {"type": "string"},
                "token": {"type": "string", "description": "Telegram Bot API token"},
                "chat_id": {"type": "string", "description": "Target chat ID"}
            },
            "required": ["token", "chat_id"]
        })),
        #[cfg(feature = "wecom")]
        "wecom" => Some(serde_json::json!({
            "type": "object",
            "properties": {
                "name": {"type": "string"},
                "key": {"type": "string", "description": "The group robot's webhook address (…/webhook/send?key=…) or just the key"}
            },
            "required": ["key"]
        })),
        #[cfg(feature = "dingtalk")]
        "dingtalk" => Some(serde_json::json!({
            "type": "object",
            "properties": {
                "name": {"type": "string"},
                "access_token": {"type": "string", "description": "The robot's webhook address (…/robot/send?access_token=…) or just the token"},
                "secret": {"type": "string", "description": "Secret for sign verification (optional)"}
            },
            "required": ["access_token"]
        })),
        #[cfg(feature = "slack")]
        "slack" => Some(serde_json::json!({
            "type": "object",
            "properties": {
                "name": {"type": "string"},
                "webhook_url": {"type": "string", "description": "Slack Incoming Webhook URL"}
            },
            "required": ["webhook_url"]
        })),
        #[cfg(feature = "feishu")]
        "feishu" => Some(serde_json::json!({
            "type": "object",
            "properties": {
                "name": {"type": "string"},
                "hook_id": {"type": "string", "description": "The custom bot's webhook address (open.feishu.cn/open-apis/bot/v2/hook/…) or just its trailing id"},
                "secret": {"type": "string", "description": "Secret for sign verification (optional)"}
            },
            "required": ["hook_id"]
        })),
        _ => None,
    }
}

/// Detect an error signal in a webhook/channel response body.
///
/// The channel HTTP client: 30s total / 10s connect — one place so a
/// future policy change (proxy, TLS pins, longer streams budget) can't
/// drift across the seven senders.
///
/// Gated on the features that pull in reqwest AND route through it: webhook
/// builds its own client (it has a per-channel timeout_secs), so on a
/// webhook-only build these two helpers are genuinely unused; with `email`
/// alone they used to fail to compile for want of reqwest.
#[cfg(any(
    feature = "telegram",
    feature = "wecom",
    feature = "dingtalk",
    feature = "slack",
    feature = "feishu"
))]
pub(crate) fn channel_http_client() -> reqwest::Client {
    reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(30))
        .connect_timeout(std::time::Duration::from_secs(10))
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap_or_else(|_| reqwest::Client::new())
}

/// Shared JSON POST for the webhook-style channels: send → transport-error
/// map → non-2xx map → 200-with-error-body validation (detect_error_body).
/// The five senders used to carry byte-identical copies of this ladder with
/// only the channel name differing.
#[cfg(any(
    feature = "telegram",
    feature = "wecom",
    feature = "dingtalk",
    feature = "slack",
    feature = "feishu"
))]
pub(crate) async fn post_json(
    channel: &str,
    client: &reqwest::Client,
    url: &str,
    body: &serde_json::Value,
) -> super::Result<()> {
    let response = client.post(url).json(body).send().await.map_err(|e| {
        let scrubbed = crate::manager::scrub_credentials(&e.to_string());
        super::Error::SendFailed(format!("{channel} request failed: {scrubbed}"))
    })?;

    if !response.status().is_success() {
        let status = response.status();
        let raw_text = response.text().await.map_err(|e| {
            let scrubbed = crate::manager::scrub_credentials(&e.to_string());
            super::Error::SendFailed(format!(
                "{channel} error {status} (failed to read response body: {scrubbed})"
            ))
        })?;
        let snippet = format::truncate_chars(&raw_text, 512);
        return Err(super::Error::SendFailed(format!(
            "{channel} error {status}: {snippet}"
        )));
    }

    // IM APIs often answer HTTP 200 with an error body (WeCom errcode,
    // Feishu code, Slack ok:false) — validate the payload, not just 200.
    let text = response.text().await.map_err(|e| {
        let scrubbed = crate::manager::scrub_credentials(&e.to_string());
        super::Error::SendFailed(format!(
            "{channel} failed to read response body: {scrubbed}"
        ))
    })?;
    if let Some(err) = detect_error_body(&text) {
        return Err(super::Error::SendFailed(format!(
            "{channel} reported error: {err}"
        )));
    }
    Ok(())
}

/// Detect an error signal in a webhook/channel response body.
///
/// Many webhook APIs (Feishu, DingTalk, WeCom, …) return HTTP 200 with an error
/// code in the JSON body for semantic errors (invalid payload, disabled bot, bad
/// token). Checking HTTP status alone hides these as false "success" — the
/// channel-test reports success but no message actually arrives. Returns
/// `Some(error description)` when the body signals an error, `None` otherwise.
///
/// Only the HTTP-based channels validate response bodies, so this is gated
/// with them — an email-only build would otherwise warn about dead code.
#[cfg(any(
    feature = "webhook",
    feature = "telegram",
    feature = "wecom",
    feature = "dingtalk",
    feature = "slack",
    feature = "feishu"
))]
pub(crate) fn detect_error_body(body: &str) -> Option<String> {
    let trimmed = body.trim();
    if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("ok") {
        return None;
    }

    // Detect HTML error pages returned behind reverse proxies / captive portals.
    if trimmed.starts_with('<') {
        let lower = trimmed.to_ascii_lowercase();
        if lower.contains("<html")
            || lower.contains("<!doctype")
            || lower.contains("<head")
            || lower.contains("<body")
        {
            return Some("unexpected HTML error response".to_string());
        }
    }

    let v: serde_json::Value = serde_json::from_str(trimmed).ok()?;
    let obj = v.as_object()?;
    // Feishu/DingTalk/WeCom style: {"code": N, "msg": "..."} or {"errcode": N,
    // "errmsg": "..."} — a non-zero code (numeric or string-typed) is an error.
    for key in ["code", "errcode"] {
        let parsed_code = obj.get(key).and_then(|c| {
            c.as_i64()
                .or_else(|| c.as_str().and_then(|s| s.trim().parse::<i64>().ok()))
        });
        if let Some(code) = parsed_code {
            if code != 0 {
                let msg = obj
                    .get("msg")
                    .and_then(|m| m.as_str())
                    .or_else(|| obj.get("errmsg").and_then(|m| m.as_str()))
                    .unwrap_or("");
                return Some(format!("{key} {code}: {msg}"));
            }
        }
    }
    // Telegram/Slack style: {"ok": false} / generic {"success": false}
    if matches!(obj.get("success").and_then(|s| s.as_bool()), Some(false)) {
        let detail = obj
            .get("message")
            .or_else(|| obj.get("msg"))
            .or_else(|| obj.get("error"))
            .and_then(|v| v.as_str());
        return Some(match detail {
            Some(d) => format!("body reports success=false: {d}"),
            None => "body reports success=false".to_string(),
        });
    }
    if matches!(obj.get("ok").and_then(|s| s.as_bool()), Some(false)) {
        let error_code = obj.get("error_code").and_then(|v| v.as_i64());
        let detail = obj
            .get("description")
            .or_else(|| obj.get("error"))
            .or_else(|| obj.get("msg"))
            .or_else(|| obj.get("errmsg"))
            .and_then(|v| v.as_str());
        return Some(match (error_code, detail) {
            (Some(code), Some(d)) => format!("ok=false (error_code {code}): {d}"),
            (Some(code), None) => format!("ok=false (error_code {code})"),
            (None, Some(d)) => format!("ok=false: {d}"),
            (None, None) => "body reports ok=false".to_string(),
        });
    }
    None
}

/// Pull a credential out of the whole webhook address a vendor console shows.
///
/// Feishu, WeCom and DingTalk all hand the customer a complete URL
/// (`…/hook/<id>`, `…/webhook/send?key=<k>`, `…/robot/send?access_token=<t>`)
/// while the config field names only the fragment inside it. Nobody can copy
/// the fragment, because no console displays it separately — so the fields
/// accept both forms and the fragment is read out here. A bare value still
/// works, which keeps every already-saved channel working unchanged.
///
/// `marker` is the path segment the credential follows (Feishu: `"/hook/"`).
#[cfg(feature = "feishu")]
pub(crate) fn credential_after_path(raw: &str, marker: &str) -> Option<String> {
    let raw = raw.trim();
    if raw.is_empty() {
        return None;
    }
    let tail = match raw.split_once(marker) {
        // The vendor's URL shape.
        Some((_, tail)) => tail,
        // Already the bare value the field asks for.
        None if !raw.contains("://") => raw,
        // Some other URL shape — likely pasted from the wrong channel type.
        None => return None,
    };
    let value = tail
        .split(['?', '#'])
        .next()
        .unwrap_or("")
        .trim_end_matches('/');
    (!value.is_empty()).then(|| value.to_string())
}

/// Same idea for the query-parameter vendors: wecom's `?key=`, dingtalk's
/// `?access_token=`. See [`credential_after_path`].
#[cfg(any(feature = "wecom", feature = "dingtalk"))]
pub(crate) fn credential_in_query(raw: &str, param: &str) -> Option<String> {
    let raw = raw.trim();
    if raw.is_empty() {
        return None;
    }
    if let Some((_, query)) = raw.split_once('?') {
        for pair in query.split('&') {
            if let Some((key, value)) = pair.split_once('=') {
                if key == param {
                    let value = value.trim_end_matches('/');
                    return (!value.is_empty()).then(|| value.to_string());
                }
            }
        }
        // A URL that does not carry the parameter we need.
        return None;
    }
    // No query string: the bare value, unless it is some other URL.
    if raw.contains("://") {
        return None;
    }
    Some(raw.to_string())
}

#[cfg(test)]
mod test_endpoint_scrub_tests {
    use super::*;

    /// A channel whose errors embed the full credential URL (the reqwest
    /// Display shape). registry.test() must SCRUB before the TestResult
    /// crosses the API boundary — pre-fix, the working telegram/dingtalk
    /// token went straight back to the client.
    struct LeakyChannel;

    #[async_trait::async_trait]
    impl MessageChannel for LeakyChannel {
        fn name(&self) -> &str {
            "leaky"
        }
        fn channel_type(&self) -> &str {
            "leaky"
        }
        fn is_enabled(&self) -> bool {
            true
        }
        async fn send(&self, _m: &Message) -> Result<()> {
            Err(Error::Other(anyhow::anyhow!(
                // Real Telegram URL shape: /bot<id>:<secret>/method — no slash after /bot.
                "error sending request for url (https://api.telegram.org/bot123456:AAH-SECRET-TOKEN/sendMessage)"
            )))
        }
    }

    #[tokio::test]
    async fn test_endpoint_scrubs_credentials_from_failures() {
        let reg = ChannelRegistry::new();
        reg.register(std::sync::Arc::new(LeakyChannel)).await;

        let result = reg.test("leaky").await.expect("test returns a result");
        assert!(!result.success);
        assert!(
            !result.message.contains("AAH-SECRET-TOKEN"),
            "the token must not survive into the TestResult: {}",
            result.message
        );
        assert!(
            result.message.contains("***"),
            "scrub leaves a visible redaction marker: {}",
            result.message
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The vendor consoles only ever show the whole webhook address, so the
    /// fields have to read the fragment out of it — while still accepting the
    /// bare value that already-saved channels hold.
    #[cfg(feature = "feishu")]
    #[test]
    fn path_credential_accepts_both_the_url_and_the_bare_value() {
        let bare = "a1b2c3d4-e5f6-7890-abcd-ef1234567890";
        assert_eq!(credential_after_path(bare, "/hook/").as_deref(), Some(bare));

        let url = format!("https://open.feishu.cn/open-apis/bot/v2/hook/{bare}");
        assert_eq!(credential_after_path(&url, "/hook/").as_deref(), Some(bare));
        // Padded and/or trailing-slash copies must not smuggle whitespace or a
        // trailing slash into the request path.
        let padded = format!("  {url}/  ");
        assert_eq!(
            credential_after_path(&padded, "/hook/").as_deref(),
            Some(bare)
        );
        // Query strings never belong to the credential.
        let with_query = format!("{url}?from=console");
        assert_eq!(
            credential_after_path(&with_query, "/hook/").as_deref(),
            Some(bare)
        );

        // A URL from a different platform must be rejected rather than turned
        // into a silently-wrong request.
        assert_eq!(
            credential_after_path(
                "https://qyapi.weixin.qq.com/cgi-bin/webhook/send?key=x",
                "/hook/"
            ),
            None
        );
        assert_eq!(credential_after_path("   ", "/hook/"), None);
    }

    #[cfg(any(feature = "wecom", feature = "dingtalk"))]
    #[test]
    fn query_credential_accepts_both_the_url_and_the_bare_value() {
        let bare = "693a91f6-7xxx-4bc4-97a0-0ec2sifa5aaa";
        assert_eq!(credential_in_query(bare, "key").as_deref(), Some(bare));

        let url = format!("https://qyapi.weixin.qq.com/cgi-bin/webhook/send?key={bare}");
        assert_eq!(credential_in_query(&url, "key").as_deref(), Some(bare));
        // Extra parameters around it are fine.
        let url_extra =
            format!("https://oapi.dingtalk.com/robot/send?foo=1&access_token={bare}&bar=2");
        assert_eq!(
            credential_in_query(&url_extra, "access_token").as_deref(),
            Some(bare)
        );

        // A URL without the parameter, or one from another platform, is an
        // error rather than a value we invent.
        assert_eq!(
            credential_in_query("https://open.feishu.cn/open-apis/bot/v2/hook/abc", "key"),
            None
        );
        assert_eq!(
            credential_in_query("https://example.com/send?other=1", "key"),
            None
        );
        assert_eq!(credential_in_query("", "key"), None);
    }

    #[cfg(any(
        feature = "webhook",
        feature = "telegram",
        feature = "wecom",
        feature = "dingtalk",
        feature = "slack",
        feature = "feishu"
    ))]
    #[test]
    fn detect_error_body_flags_feishu_code() {
        assert_eq!(detect_error_body(r#"{"code":0,"msg":"success"}"#), None);
        let e = detect_error_body(r#"{"code":19001,"msg":"invalid msg_type"}"#).unwrap();
        assert!(e.contains("19001") && e.contains("invalid msg_type"), "{e}");
    }

    #[cfg(any(
        feature = "webhook",
        feature = "telegram",
        feature = "wecom",
        feature = "dingtalk",
        feature = "slack",
        feature = "feishu"
    ))]
    #[test]
    fn detect_error_body_flags_errcode_and_ok() {
        // DingTalk/WeCom: errcode != 0
        let e = detect_error_body(r#"{"errcode":93000,"errmsg":"invalid webhook"}"#).unwrap();
        assert!(e.contains("93000") && e.contains("invalid webhook"), "{e}");
        assert_eq!(detect_error_body(r#"{"errcode":0,"errmsg":"ok"}"#), None);
        // Telegram/Slack: ok false
        assert!(detect_error_body(r#"{"ok":false,"description":"chat not found"}"#).is_some());
        assert_eq!(detect_error_body(r#"{"ok":true}"#), None);
    }

    #[cfg(any(
        feature = "webhook",
        feature = "telegram",
        feature = "wecom",
        feature = "dingtalk",
        feature = "slack",
        feature = "feishu"
    ))]
    #[test]
    fn detect_error_body_flags_generic_false() {
        assert!(detect_error_body(r#"{"success":false}"#).is_some());
        assert!(detect_error_body(r#"{"ok":false}"#).is_some());
        assert_eq!(detect_error_body(r#"{"success":true}"#), None);
    }

    #[cfg(any(
        feature = "webhook",
        feature = "telegram",
        feature = "wecom",
        feature = "dingtalk",
        feature = "slack",
        feature = "feishu"
    ))]
    #[test]
    fn detect_error_body_ignores_non_error_bodies() {
        assert_eq!(detect_error_body(""), None);
        assert_eq!(detect_error_body("ok"), None);
        assert_eq!(detect_error_body("not json"), None);
        assert_eq!(detect_error_body(r#"{"data":{"x":1}}"#), None);
    }

    #[cfg(any(
        feature = "webhook",
        feature = "telegram",
        feature = "wecom",
        feature = "dingtalk",
        feature = "slack",
        feature = "feishu"
    ))]
    #[test]
    fn detect_error_body_handles_string_codes_telegram_slack_and_html() {
        assert_eq!(detect_error_body(r#"{"code":"0","msg":"ok"}"#), None);
        let s = detect_error_body(r#"{"errcode":"40001","errmsg":"invalid credential"}"#).unwrap();
        assert!(
            s.contains("40001") && s.contains("invalid credential"),
            "{s}"
        );

        let tg = detect_error_body(
            r#"{"ok":false,"error_code":400,"description":"Bad Request: can't parse entities"}"#,
        )
        .unwrap();
        assert!(
            tg.contains("400") && tg.contains("can't parse entities"),
            "{tg}"
        );

        let sl = detect_error_body(r#"{"ok":false,"error":"invalid_blocks"}"#).unwrap();
        assert!(sl.contains("invalid_blocks"), "{sl}");

        assert!(detect_error_body("<html><body>502 Bad Gateway</body></html>").is_some());
    }

    #[tokio::test]
    async fn test_filter_cache_and_test_disabled_check() {
        let dir = tempfile::tempdir().unwrap();
        let filter = ChannelFilter {
            source_types: vec!["device".to_string()],
            min_severity: Some(crate::MessageSeverity::Warning),
            ..Default::default()
        };

        {
            let reg = ChannelRegistry::with_storage(dir.path()).unwrap();
            let ch = Arc::new(MockChannel::new("cached-ch".to_string()));
            reg.register_with_config(
                "cached-ch".to_string(),
                ch,
                serde_json::json!({"name": "cached-ch"}),
            )
            .await;
            reg.set_filter("cached-ch", filter.clone()).await.unwrap();
            assert_eq!(reg.get_filter("cached-ch").await, filter);

            reg.set_enabled("cached-ch", false).await.unwrap();
            let test_res = reg.test("cached-ch").await.unwrap();
            assert!(!test_res.success);
            assert!(test_res.message.contains("disabled"));
        }

        // Fresh registry over same storage populates filter cache in with_storage.
        let reg2 = ChannelRegistry::with_storage(dir.path()).unwrap();
        assert_eq!(reg2.get_filter("cached-ch").await, filter);
    }

    /// Mock channel for testing purposes only.
    struct MockChannel {
        name: String,
        enabled: bool,
    }

    impl MockChannel {
        fn new(name: String) -> Self {
            Self {
                name,
                enabled: true,
            }
        }
    }

    #[async_trait]
    impl MessageChannel for MockChannel {
        fn name(&self) -> &str {
            &self.name
        }

        fn channel_type(&self) -> &str {
            "mock"
        }

        fn is_enabled(&self) -> bool {
            self.enabled
        }

        async fn send(&self, _message: &Message) -> Result<()> {
            Ok(())
        }
    }

    #[tokio::test]
    async fn test_registry_creation() {
        let registry = ChannelRegistry::new();
        assert!(registry.is_empty().await);
        assert_eq!(registry.len().await, 0);
    }

    #[tokio::test]
    async fn test_register_channel() {
        let registry = ChannelRegistry::new();
        let channel = Arc::new(MockChannel::new("test".to_string()));

        registry.register(channel).await;

        assert_eq!(registry.len().await, 1);
        assert!(registry.get("test").await.is_some());
    }

    #[tokio::test]
    async fn test_unregister_channel() {
        let registry = ChannelRegistry::new();
        let channel = Arc::new(MockChannel::new("test".to_string()));

        registry.register(channel).await;
        assert_eq!(registry.len().await, 1);

        let removed = registry.unregister("test").await;
        assert!(removed);
        assert_eq!(registry.len().await, 0);
    }

    /// Deleting a channel must also drop its enabled override and recipients,
    /// in memory AND in storage — a channel re-created later under the same
    /// name used to silently inherit the deleted channel's toggle and
    /// recipient list.
    #[tokio::test]
    async fn test_unregister_clears_recipients_and_enabled_state() {
        let dir = tempfile::tempdir().unwrap();
        let registry = ChannelRegistry::with_storage(dir.path()).unwrap();

        registry
            .register(Arc::new(MockChannel::new("ch".to_string())))
            .await;
        // Seed a persisted recipients row and a disable override directly —
        // the email-channel plumbing that normally writes them sits above the
        // registry.
        registry
            .state
            .write()
            .await
            .recipients
            .insert("ch".to_string(), vec!["a@example.com".to_string()]);
        registry.save_recipients("ch").await.unwrap();
        registry.set_enabled("ch", false).await.unwrap();

        assert!(registry.unregister("ch").await);

        assert!(registry.get_recipients("ch").await.is_empty());
        assert!(!registry.is_enabled_effective("ch").await);

        // The recipients row must be gone from disk too, not just memory.
        registry.load_all_recipients().await;
        assert!(
            registry.get_recipients("ch").await.is_empty(),
            "recipients resurrected from storage after unregister"
        );
    }

    #[tokio::test]
    async fn test_list_names() {
        let registry = ChannelRegistry::new();

        registry
            .register(Arc::new(MockChannel::new("ch1".to_string())))
            .await;
        registry
            .register(Arc::new(MockChannel::new("ch2".to_string())))
            .await;

        let names = registry.list_names().await;
        assert_eq!(names.len(), 2);
        assert!(names.contains(&"ch1".to_string()));
        assert!(names.contains(&"ch2".to_string()));
    }

    #[tokio::test]
    async fn test_channel_stats() {
        let registry = ChannelRegistry::new();

        registry
            .register(Arc::new(MockChannel::new("ch1".to_string())))
            .await;
        registry
            .register(Arc::new(MockChannel::new("ch2".to_string())))
            .await;

        let stats = registry.get_stats().await;
        assert_eq!(stats.total, 2);
        assert_eq!(stats.enabled, 2);
    }

    #[test]
    fn test_list_channel_types() {
        let types = list_channel_types();
        // Only webhook and email should be available (when features enabled)
        #[cfg(feature = "webhook")]
        assert!(types.iter().any(|t| t.id == "webhook"));
        #[cfg(feature = "email")]
        assert!(types.iter().any(|t| t.id == "email"));
        // console and memory should NOT be available
        assert!(!types.iter().any(|t| t.id == "console"));
        assert!(!types.iter().any(|t| t.id == "memory"));
    }

    #[test]
    fn test_get_channel_schema() {
        #[cfg(feature = "webhook")]
        {
            let schema = get_channel_schema("webhook");
            assert!(schema.is_some());
        }
        #[cfg(feature = "email")]
        {
            let schema = get_channel_schema("email");
            assert!(schema.is_some());
        }

        let schema = get_channel_schema("invalid");
        assert!(schema.is_none());

        // console and memory should NOT have schemas
        let schema = get_channel_schema("console");
        assert!(schema.is_none());
        let schema = get_channel_schema("memory");
        assert!(schema.is_none());
    }

    #[cfg(feature = "email")]
    #[tokio::test]
    async fn test_recreate_email_channel_updates_stored_config() {
        let registry = ChannelRegistry::new();
        let initial_config = serde_json::json!({
            "name": "alerts-email",
            "smtp_server": "smtp.example.com",
            "smtp_port": 587,
            "username": "bot@example.com",
            "password": "secret",
            "from_address": "bot@example.com",
            "recipients": [],
        });

        let factory = EmailChannelFactory;
        let channel = factory.create(&initial_config).unwrap();
        registry
            .register_with_config("alerts-email".to_string(), channel, initial_config)
            .await;

        registry
            .add_recipient("alerts-email", "ops@example.com")
            .await
            .unwrap();

        let info = registry.get_info("alerts-email").await.unwrap();
        assert_eq!(info.recipients, Some(vec!["ops@example.com".to_string()]));
        let stored_config = info.config.unwrap();
        assert_eq!(
            stored_config.get("recipients"),
            Some(&serde_json::json!(["ops@example.com"]))
        );
        assert_eq!(stored_config.get("enabled"), Some(&serde_json::json!(true)));
        assert_eq!(
            registry.get("alerts-email").await.unwrap().get_recipients(),
            vec!["ops@example.com".to_string()]
        );

        registry
            .remove_recipient("alerts-email", "ops@example.com")
            .await
            .unwrap();

        let info_after = registry.get_info("alerts-email").await.unwrap();
        assert_eq!(info_after.recipients, Some(vec![]));
        assert_eq!(
            info_after.config.unwrap().get("recipients"),
            Some(&serde_json::json!([]))
        );
        assert!(registry
            .get("alerts-email")
            .await
            .unwrap()
            .get_recipients()
            .is_empty());
    }
}

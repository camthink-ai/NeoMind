//!
//! Event Dispatcher for Extension Event Distribution
//!
//! This module handles distributing events to subscribed extensions.
//!
//! Simplified Architecture:
//! 1. Extensions declare their event subscriptions via `event_subscriptions()` method
//! 2. EventDispatcher automatically registers these subscriptions when extensions are loaded
//! 3. When events are published, EventDispatcher calls `handle_event()` on subscribed extensions
//! 4. For isolated extensions, events are pushed via IPC to the extension process

use parking_lot::RwLock;
use serde_json::Value;
use tracing::{debug, error, info, trace};

use super::system::DynExtension;

/// Event dispatcher for pushing events to extensions
pub struct EventDispatcher {
    /// Extension event subscriptions: extension_id -> event_types
    subscriptions: RwLock<std::collections::HashMap<String, Vec<String>>>,
    /// Registered in-process extensions: extension_id -> extension
    in_process_extensions: RwLock<std::collections::HashMap<String, DynExtension>>,
    /// Event push channels for isolated extensions: extension_id -> sender
    isolated_event_senders:
        RwLock<std::collections::HashMap<String, tokio::sync::mpsc::Sender<(String, Value)>>>,
    /// Cumulative dropped events per extension when channel is full.
    dropped_counts: RwLock<std::collections::HashMap<String, u64>>,
}

impl Default for EventDispatcher {
    fn default() -> Self {
        Self::new()
    }
}

impl EventDispatcher {
    /// Create a new event dispatcher
    pub fn new() -> Self {
        Self {
            subscriptions: RwLock::new(std::collections::HashMap::new()),
            in_process_extensions: RwLock::new(std::collections::HashMap::new()),
            isolated_event_senders: RwLock::new(std::collections::HashMap::new()),
            dropped_counts: RwLock::new(std::collections::HashMap::new()),
        }
    }

    /// Register an in-process extension and its event subscriptions
    ///
    /// This method is called when an in-process extension is loaded. It automatically
    /// registers the extension's event subscriptions declared via `event_subscriptions()`.
    pub async fn register_in_process_extension(
        &self,
        extension_id: String,
        extension: DynExtension,
    ) {
        // Get the extension's event subscriptions (async)
        let event_types: Vec<String> = {
            let ext_guard = extension.read().await;
            let subscriptions: &[&str] = ext_guard.event_subscriptions();
            subscriptions.iter().map(|s| (*s).to_string()).collect()
        };

        // Store the extension
        self.in_process_extensions
            .write()
            .insert(extension_id.clone(), extension.clone());

        // Store the subscriptions
        if !event_types.is_empty() {
            self.subscriptions
                .write()
                .insert(extension_id.clone(), event_types.clone());
            info!(
                extension_id = %extension_id,
                event_types = ?event_types,
                "Registered in-process extension for event dispatch"
            );
        } else {
            info!(
                extension_id = %extension_id,
                "Registered in-process extension (no event subscriptions)"
            );
        }
    }

    /// Register an isolated extension and its event subscriptions
    ///
    /// This method is called when an isolated extension is loaded. It automatically
    /// registers the extension's event subscriptions and sets up the event push channel.
    pub fn register_isolated_extension(
        &self,
        extension_id: String,
        event_types: Vec<String>,
        event_sender: tokio::sync::mpsc::Sender<(String, Value)>,
    ) {
        // Store the event push channel
        self.isolated_event_senders
            .write()
            .insert(extension_id.clone(), event_sender);

        // Store the subscriptions
        if !event_types.is_empty() {
            self.subscriptions
                .write()
                .insert(extension_id.clone(), event_types.clone());
            info!(
                extension_id = %extension_id,
                event_types = ?event_types,
                "Registered isolated extension for event dispatch"
            );
        } else {
            info!(
                extension_id = %extension_id,
                "Registered isolated extension (no event subscriptions)"
            );
        }
    }

    /// Unregister an extension
    pub fn unregister_extension(&self, extension_id: &str) {
        self.in_process_extensions.write().remove(extension_id);
        self.isolated_event_senders.write().remove(extension_id);
        self.subscriptions.write().remove(extension_id);
        self.dropped_counts.write().remove(extension_id);
        debug!(extension_id = %extension_id, "Unregistered extension from event dispatch");
    }

    /// Return cumulative dropped event count for an extension.
    pub fn dropped_events(&self, extension_id: &str) -> u64 {
        self.dropped_counts
            .read()
            .get(extension_id)
            .copied()
            .unwrap_or(0)
    }

    /// Check whether a subscription pattern list matches `event_type` without allocating.
    /// Rejects empty patterns, supports trailing `*` globs, and requires a word or
    /// separator boundary for prefix matching so `"Agent"` never accidentally matches
    /// `"AgentStreamChunk"` and `"A"` never matches `"AlertCreated"`.
    pub(crate) fn matches_event_type(event_types: &[String], event_type: &str) -> bool {
        event_types
            .iter()
            .any(|et| Self::pattern_matches(et, event_type))
    }

    pub fn pattern_matches(pattern: &str, event_type: &str) -> bool {
        if pattern.is_empty() {
            return false;
        }
        if pattern == "all" || pattern.trim_end_matches('*').is_empty() {
            return true;
        }
        if pattern == event_type {
            return true;
        }
        if let Some(prefix) = pattern.strip_suffix('*') {
            let prefix = prefix.trim_end_matches('*');
            return !prefix.is_empty() && event_type.starts_with(prefix);
        }
        if event_type.len() > pattern.len() && event_type.starts_with(pattern) {
            // Never let plain `"Agent"` implicitly match high-frequency `"AgentStreamChunk"`.
            if pattern == "Agent" && event_type == "AgentStreamChunk" {
                return false;
            }
            let ends_with_sep =
                pattern.ends_with('.') || pattern.ends_with(':') || pattern.ends_with('_');
            if ends_with_sep {
                return true;
            }
            if let Some(next) = event_type.as_bytes().get(pattern.len()) {
                let ends_lower = pattern
                    .as_bytes()
                    .last()
                    .is_some_and(|b| b.is_ascii_lowercase());
                return matches!(*next, b'.' | b':' | b'_')
                    || (pattern.len() >= 3 && ends_lower && next.is_ascii_uppercase());
            }
        }
        false
    }

    /// Fast-path check: returns `true` if ANY registered extension subscribes
    /// to `event_type`. Allows callers to skip serializing `NeoMindEvent` when
    /// no extension cares about it.
    pub fn has_subscribers(&self, event_type: &str) -> bool {
        let subscriptions = self.subscriptions.read();
        subscriptions
            .values()
            .any(|ets| Self::matches_event_type(ets, event_type))
    }

    /// Fast-path check excluding a single source extension.
    pub fn has_subscribers_excluding(&self, event_type: &str, exclude_extension_id: &str) -> bool {
        let subscriptions = self.subscriptions.read();
        subscriptions.iter().any(|(ext_id, ets)| {
            ext_id != exclude_extension_id && Self::matches_event_type(ets, event_type)
        })
    }

    /// Dispatch an event to all subscribed extensions.
    pub async fn dispatch_event(&self, event_type: &str, payload: Value) {
        self.dispatch_event_inner(event_type, std::sync::Arc::new(payload), None)
            .await;
    }

    /// Dispatch an `Arc`-wrapped event payload to all subscribed extensions.
    pub async fn dispatch_event_arc(&self, event_type: &str, payload: std::sync::Arc<Value>) {
        self.dispatch_event_inner(event_type, payload, None).await;
    }

    /// Dispatch an event to all subscribed extensions, excluding one specific extension.
    pub async fn dispatch_event_excluding(
        &self,
        event_type: &str,
        payload: Value,
        exclude_extension_id: &str,
    ) {
        self.dispatch_event_inner(
            event_type,
            std::sync::Arc::new(payload),
            Some(exclude_extension_id),
        )
        .await;
    }

    async fn dispatch_event_inner(
        &self,
        event_type: &str,
        payload: std::sync::Arc<Value>,
        exclude_extension_id: Option<&str>,
    ) {
        // Collect ONLY matching extension IDs under read lock (avoids cloning full HashMaps).
        let matching_ids: Vec<String> = {
            let subscriptions = self.subscriptions.read();
            subscriptions
                .iter()
                .filter(|(ext_id, ets)| {
                    if let Some(excluded) = exclude_extension_id {
                        if ext_id.as_str() == excluded {
                            return false;
                        }
                    }
                    Self::matches_event_type(ets, event_type)
                })
                .map(|(ext_id, _)| ext_id.clone())
                .collect()
        };

        if matching_ids.is_empty() {
            return;
        }

        debug!(
            event_type = %event_type,
            matched_subscribers = matching_ids.len(),
            "EventDispatcher: dispatching event to matching subscribers"
        );

        // Snapshot only matching isolated senders under a brief read lock.
        let mut isolated_targets: Vec<(String, tokio::sync::mpsc::Sender<(String, Value)>)> =
            Vec::new();
        let mut in_process_ids: Vec<String> = Vec::new();
        {
            let senders = self.isolated_event_senders.read();
            for id in &matching_ids {
                if let Some(sender) = senders.get(id) {
                    isolated_targets.push((id.clone(), sender.clone()));
                } else {
                    in_process_ids.push(id.clone());
                }
            }
        }

        // Isolated extensions have priority over in-process proxies.
        for (extension_id, sender) in isolated_targets {
            match sender.try_send((event_type.to_string(), (*payload).clone())) {
                Ok(_) => {
                    debug!(
                        extension_id = %extension_id,
                        event_type = %event_type,
                        "EventDispatcher: delivered to isolated extension"
                    );
                }
                Err(tokio::sync::mpsc::error::TrySendError::Full(_)) => {
                    *self
                        .dropped_counts
                        .write()
                        .entry(extension_id.clone())
                        .or_insert(0) += 1;
                    tracing::warn!(
                        extension_id = %extension_id,
                        event_type = %event_type,
                        "EventDispatcher: isolated extension channel full — \
                         event dropped (subscriber too slow)"
                    );
                }
                Err(e) => {
                    error!(
                        extension_id = %extension_id,
                        error = %e,
                        "Failed to send event to isolated extension"
                    );
                }
            }
        }

        // Snapshot matching in-process extensions only.
        if !in_process_ids.is_empty() {
            let in_process_targets: Vec<(String, DynExtension)> = {
                let in_process = self.in_process_extensions.read();
                in_process_ids
                    .into_iter()
                    .filter_map(|id| in_process.get(&id).cloned().map(|ext| (id, ext)))
                    .collect()
            };

            for (extension_id, extension) in in_process_targets {
                trace!(
                    extension_id = %extension_id,
                    event_type = %event_type,
                    "Dispatching event to in-process extension"
                );
                let ext_guard = extension.read().await;
                if let Err(e) = ext_guard.handle_event(event_type, &payload) {
                    error!(
                        extension_id = %extension_id,
                        event_type = %event_type,
                        error = %e,
                        "Failed to handle event in extension"
                    );
                }
            }
        }
    }

    /// Get all event subscriptions
    ///
    /// Returns a map of extension_id -> event_types
    pub fn get_subscriptions(&self) -> std::collections::HashMap<String, Vec<String>> {
        self.subscriptions.read().clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pattern_matching_rejects_empty_and_checks_boundaries() {
        assert!(!EventDispatcher::pattern_matches("", "DeviceMetric"));
        assert!(EventDispatcher::pattern_matches("*", "DeviceMetric"));
        assert!(EventDispatcher::pattern_matches("all", "DeviceMetric"));
        assert!(EventDispatcher::pattern_matches("Device", "DeviceMetric"));
        assert!(EventDispatcher::pattern_matches("Device*", "DeviceMetric"));
        assert!(EventDispatcher::pattern_matches(
            "device.",
            "device.telemetry"
        ));
        assert!(!EventDispatcher::pattern_matches("A", "AlertCreated"));
        assert!(!EventDispatcher::pattern_matches("Im", "ImageCaptured"));
        assert!(!EventDispatcher::pattern_matches("Dev", "DeviceMetric"));
        assert!(!EventDispatcher::pattern_matches("HTTP", "HTTPS"));
        assert!(!EventDispatcher::pattern_matches("DEV", "DEVICE"));
        assert!(!EventDispatcher::pattern_matches(
            "Agent",
            "AgentStreamChunk"
        ));
        assert!(EventDispatcher::pattern_matches(
            "AgentStreamChunk",
            "AgentStreamChunk"
        ));
        assert!(EventDispatcher::pattern_matches("**", "DeviceMetric"));
    }
}

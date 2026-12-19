//! Embedded MQTT Broker
//!
//! This module provides an embedded MQTT broker using rmqtt.
//! The broker runs in the same process as NeoMind, eliminating the need
//! for an external MQTT broker installation.
//!
//! ## Authentication
//!
//! A `ClientAuthenticate` hook is always registered. The hook reads
//! `auth_enabled` from a shared `Arc<AtomicBool>` that is updated by
//! the broker config API. The hook also validates credentials by reading
//! from a shared credential store (passed in at construction time).
//!
//! Changing `auth_enabled` takes effect immediately without restarting
//! the broker. Only `listen`, `port`, or `tls_enabled` changes require
//! a broker restart.

use std::collections::{HashMap, HashSet};
use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, RwLock};

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use thiserror::Error;

use neomind_core::{EventBus, NeoMindEvent};

/// Topic-to-device-id resolver used by `DevicePresenceHook` to learn which
/// NeoMind `device_id` corresponds to an MQTT `client_id`.
///
/// Devices don't always set their MQTT `client_id` equal to their NeoMind
/// `device_id` (e.g. an NE301 camera may use `NE302-000000` as its MQTT
/// client_id while registered as `2819FD`). The resolver lets the broker
/// learn the mapping by observing PUBLISH topics: when a client publishes
/// to a topic owned by a registered device, we record `client_id → device_id`
/// and reuse it for transport connect/disconnect events.
///
/// The closure is called with the publish topic and returns the owning
/// device_id, if any. Provided by the caller (typically wraps
/// `DeviceRegistry::find_device_by_telemetry_topic`).
pub type TopicResolverFn = Arc<dyn Fn(&str) -> Option<String> + Send + Sync>;

/// Embedded MQTT broker error type
#[derive(Debug, Error)]
pub enum EmbeddedBrokerError {
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),

    #[error("Broker error: {0}")]
    Broker(String),

    #[error("Configuration error: {0}")]
    Config(String),
}

/// Configuration for the embedded broker
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EmbeddedBrokerConfig {
    #[serde(default = "default_listen_addr")]
    pub listen: String,

    #[serde(default = "default_port")]
    pub port: u16,

    #[serde(default = "default_max_connections")]
    pub max_connections: usize,

    #[serde(default = "default_max_payload")]
    pub max_payload_size: usize,

    #[serde(default = "default_dynamic_filters")]
    pub dynamic_filters: bool,

    #[serde(default)]
    pub auth_enabled: bool,

    #[serde(default)]
    pub tls_enabled: bool,

    #[serde(default)]
    pub tls_cert_path: Option<String>,

    #[serde(default)]
    pub tls_key_path: Option<String>,

    #[serde(default)]
    pub tls_ca_path: Option<String>,

    /// Payload field used as the device identity when auto-discovery cannot
    /// uniquely identify a device from the topic (a gateway forwarding many
    /// devices on one topic). None/empty → auto-detect common fields.
    #[serde(default)]
    pub device_id_field: Option<String>,
}

fn default_listen_addr() -> String {
    "0.0.0.0".to_string()
}
fn default_port() -> u16 {
    1883
}
fn default_max_connections() -> usize {
    1000
}
fn default_max_payload() -> usize {
    268435456 // 256 MB
}
fn default_dynamic_filters() -> bool {
    true
}

impl Default for EmbeddedBrokerConfig {
    fn default() -> Self {
        Self {
            listen: default_listen_addr(),
            port: default_port(),
            max_connections: default_max_connections(),
            max_payload_size: default_max_payload(),
            dynamic_filters: default_dynamic_filters(),
            auth_enabled: false,
            tls_enabled: false,
            tls_cert_path: None,
            tls_key_path: None,
            tls_ca_path: None,
            device_id_field: None,
        }
    }
}

impl EmbeddedBrokerConfig {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_listen(mut self, listen: impl Into<String>) -> Self {
        self.listen = listen.into();
        self
    }

    pub fn with_port(mut self, port: u16) -> Self {
        self.port = port;
        self
    }

    pub fn with_max_connections(mut self, max: usize) -> Self {
        self.max_connections = max;
        self
    }

    pub fn socket_addr(&self) -> Result<SocketAddr, EmbeddedBrokerError> {
        format!("{}:{}", self.listen, self.port)
            .parse()
            .map_err(|e| EmbeddedBrokerError::Config(format!("Invalid address: {}", e)))
    }
}

/// Credential validator function type.
/// Takes (username, password) and returns true if valid.
type CredentialValidatorFn = Arc<dyn Fn(&str, &str) -> bool + Send + Sync>;

/// Auth handler for the embedded MQTT broker.
///
/// Reads `auth_enabled` from a shared AtomicBool (updated by the API).
/// When auth is disabled, all connections (including anonymous) are allowed.
/// When auth is enabled, validates credentials via the credential validator.
struct NeoMindAuthHandler {
    auth_enabled: Arc<AtomicBool>,
    credential_validator: CredentialValidatorFn,
}

#[async_trait]
impl rmqtt::hook::Handler for NeoMindAuthHandler {
    async fn hook(
        &self,
        param: &rmqtt::hook::Parameter,
        acc: Option<rmqtt::hook::HookResult>,
    ) -> rmqtt::hook::ReturnType {
        if let rmqtt::hook::Parameter::ClientAuthenticate(connect_info) = param {
            let auth_enabled = self.auth_enabled.load(Ordering::Relaxed);

            if !auth_enabled {
                // Auth disabled — allow all connections (including anonymous)
                return (
                    false,
                    Some(rmqtt::hook::HookResult::AuthResult(
                        rmqtt::types::AuthResult::Allow(false, None),
                    )),
                );
            }

            // Auth enabled — validate credentials
            let username = connect_info.username();
            let password = connect_info.password();

            tracing::debug!(
                "Auth hook: username={:?}, has_password={}",
                username.map(|u| -> &str { u.as_ref() }),
                password.is_some()
            );

            // Must have both username and password
            if let (Some(uname), Some(pwd)) = (username, password) {
                let uname_str: &str = uname.as_ref();
                let pwd_bytes = pwd.as_ref();

                // Convert password bytes to str
                if let Ok(pwd_str) = std::str::from_utf8(pwd_bytes) {
                    tracing::debug!("Auth hook: validating user='{}'", uname_str);
                    if (self.credential_validator)(uname_str, pwd_str) {
                        let is_superuser = uname_str == "__neomind_internal__";
                        tracing::debug!(
                            "Auth hook: user='{}' authenticated (super={})",
                            uname_str,
                            is_superuser
                        );
                        return (
                            false,
                            Some(rmqtt::hook::HookResult::AuthResult(
                                rmqtt::types::AuthResult::Allow(is_superuser, None),
                            )),
                        );
                    }
                    tracing::warn!(
                        "Auth hook: credential validation failed for user='{}'",
                        uname_str
                    );
                } else {
                    tracing::warn!(
                        "Auth hook: password is not valid UTF-8 for user='{}'",
                        uname_str
                    );
                }
            } else {
                tracing::debug!("Auth hook: missing username or password (anonymous connection)");
            }

            // No valid credentials
            return (
                false,
                Some(rmqtt::hook::HookResult::AuthResult(
                    rmqtt::types::AuthResult::BadUsernameOrPassword,
                )),
            );
        }
        (true, acc) // Continue to next handler
    }
}

/// Hook that emits `DeviceTransportOnline` / `DeviceTransportOffline` events
/// to the NeoMind EventBus whenever an MQTT client connects or disconnects
/// at the transport layer.
///
/// This decouples "MQTT session is alive" from "device has recently sent
/// data", which is what `DeviceStatus::last_seen` tracks. Without this hook,
/// a device that's connected to the broker but hasn't published yet shows
/// up as "Never Connected" in the UI — a common customer-reported bug.
///
/// ## client_id → device_id resolution
///
/// Devices don't always set their MQTT `client_id` equal to their NeoMind
/// `device_id` (e.g. an NE301 camera may use `NE302-000000` as its MQTT
/// client_id while registered as `2819FD`). To handle this:
///
/// 1. On every `MessagePublish`, look up the publishing topic via
///    `topic_resolver`. If it matches a registered device's telemetry
///    topic, cache `client_id → device_id` in `client_id_cache`.
/// 2. On `ClientConnected` / `ClientDisconnected`, check the cache first.
///    If a mapping is known, fire the event with the cached `device_id`.
///    Otherwise, fall back to the legacy passthrough (MQTT client_id IS
///    the device_id).
///
/// The cache is shared across all hook instances (connect/disconnect/publish)
/// via `Arc<RwLock<...>>` so a single observed publish teaches the broker
/// the correct device_id for all future transport events from that client.
#[derive(Default)]
struct PresenceState {
    /// Shared cache: MQTT client_id → NeoMind device_id set, learned from
    /// observed PUBLISH topics (supports multi-device gateways). Falls back
    /// to client_id verbatim on miss (unless migrated elsewhere).
    client_id_cache: HashMap<String, HashSet<String>>,
    /// Reverse index: NeoMind device_id → owning MQTT client_id.
    /// Invariant: `device_owner.get(d) == Some(c)` iff `client_id_cache.get(c)` contains `d`.
    /// Enables O(1) read-lock fast paths on steady-state publishes and O(1) migration eviction.
    device_owner: HashMap<String, String>,
    /// Tracks client_ids that were announced online via passthrough (`!cached` on connect)
    /// so self-reporting gateways still emit offline on disconnect and return migrations
    /// re-emit online when returning from another gateway.
    passthrough_online: HashSet<String>,
}

impl PresenceState {
    #[cfg(debug_assertions)]
    fn assert_invariant(&self) {
        for (cid, devs) in &self.client_id_cache {
            debug_assert!(!devs.is_empty(), "empty device set kept for {cid}");
            for d in devs {
                debug_assert_eq!(
                    self.device_owner.get(d).map(String::as_str),
                    Some(cid.as_str()),
                    "reverse index mismatch for device {d}"
                );
            }
        }
        for (d, cid) in &self.device_owner {
            debug_assert!(
                self.client_id_cache.get(cid).is_some_and(|s| s.contains(d)),
                "forward index missing device {d} under client {cid}"
            );
        }
    }

    fn on_connect(&mut self, client_id_str: &str) -> (Vec<String>, bool) {
        let out = if let Some(device_ids) = self.client_id_cache.get(client_id_str)
            && !device_ids.is_empty()
        {
            (device_ids.iter().cloned().collect(), true)
        } else if self.device_owner.contains_key(client_id_str) {
            (Vec::new(), true)
        } else {
            self.passthrough_online.insert(client_id_str.to_string());
            (vec![client_id_str.to_string()], false)
        };
        #[cfg(debug_assertions)]
        self.assert_invariant();
        out
    }

    #[cfg(test)]
    fn resolve_readonly(&self, client_id_str: &str) -> (Vec<String>, bool) {
        if let Some(device_ids) = self.client_id_cache.get(client_id_str)
            && !device_ids.is_empty()
        {
            return (device_ids.iter().cloned().collect(), true);
        }
        if self.device_owner.contains_key(client_id_str) {
            return (Vec::new(), true);
        }
        (vec![client_id_str.to_string()], false)
    }

    fn on_disconnect(&mut self, client_id_str: &str) -> (Vec<String>, bool) {
        let was_passthrough = self.passthrough_online.remove(client_id_str);
        let out = match self.client_id_cache.remove(client_id_str) {
            Some(set) => {
                for dev_id in &set {
                    if self.device_owner.get(dev_id).map(String::as_str) == Some(client_id_str) {
                        self.device_owner.remove(dev_id);
                    }
                }
                let mut ids: Vec<String> = set.into_iter().collect();
                if was_passthrough
                    && !self.device_owner.contains_key(client_id_str)
                    && !ids.iter().any(|id| id == client_id_str)
                {
                    ids.push(client_id_str.to_string());
                }
                (ids, true)
            }
            None => {
                if self.device_owner.contains_key(client_id_str) {
                    (Vec::new(), true)
                } else {
                    (vec![client_id_str.to_string()], false)
                }
            }
        };
        #[cfg(debug_assertions)]
        self.assert_invariant();
        out
    }

    fn is_steady_publish(&self, client_id_str: &str, device_id: &str) -> bool {
        self.device_owner.get(device_id).map(String::as_str) == Some(client_id_str)
            && (device_id != client_id_str || self.passthrough_online.contains(device_id))
    }

    fn on_publish(&mut self, client_id_str: &str, device_id: &str) -> bool {
        // O(1) eviction from the prior client_id set on migration so old
        // gateways disconnecting later cannot mark `device_id` offline.
        if let Some(prev_cid) = self
            .device_owner
            .insert(device_id.to_string(), client_id_str.to_string())
            && prev_cid != client_id_str
        {
            let became_empty = if let Some(prev_set) = self.client_id_cache.get_mut(&prev_cid) {
                prev_set.remove(device_id);
                prev_set.is_empty()
            } else {
                false
            };
            if became_empty {
                self.client_id_cache.remove(&prev_cid);
            }
        }
        let newly_learned = self
            .client_id_cache
            .entry(client_id_str.to_string())
            .or_default()
            .insert(device_id.to_string());
        let should_emit = if device_id != client_id_str {
            self.passthrough_online.remove(device_id);
            newly_learned
        } else {
            let inserted_passthrough = self.passthrough_online.insert(device_id.to_string());
            newly_learned && inserted_passthrough
        };
        #[cfg(debug_assertions)]
        self.assert_invariant();
        should_emit
    }
}

fn is_session_takeover_kick(reason: &rmqtt::types::Reason) -> bool {
    match reason {
        rmqtt::types::Reason::ConnectKicked(false) => true,
        rmqtt::types::Reason::Reasons(list) => list.iter().any(is_session_takeover_kick),
        _ => false,
    }
}

struct DevicePresenceHook {
    event_bus: Arc<EventBus>,
    state: Arc<RwLock<PresenceState>>,
    /// Optional resolver that maps a publish topic to a registered device_id.
    /// If `None`, no caching occurs and passthrough is always used.
    topic_resolver: Option<TopicResolverFn>,
}

impl DevicePresenceHook {
    fn new(
        event_bus: Arc<EventBus>,
        state: Arc<RwLock<PresenceState>>,
        topic_resolver: Option<TopicResolverFn>,
    ) -> Self {
        Self {
            event_bus,
            state,
            topic_resolver,
        }
    }

    /// Resolve an rmqtt client_id to known NeoMind device_ids and record passthrough on miss.
    fn resolve_and_mark_connect(&self, client_id_str: &str) -> (Vec<String>, bool) {
        if let Ok(mut guard) = self.state.write() {
            return guard.on_connect(client_id_str);
        }
        (vec![client_id_str.to_string()], false)
    }

    #[cfg(test)]
    fn resolve_device_ids(&self, client_id: &rmqtt::types::ClientId) -> (Vec<String>, bool) {
        let client_id_str = client_id.to_string();
        if let Ok(guard) = self.state.read() {
            return guard.resolve_readonly(&client_id_str);
        }
        (vec![client_id_str], false)
    }

    /// True if this client_id belongs to a NeoMind-internal MQTT client
    /// (the embedded broker itself, or one of the adapter's broker-bridge
    /// connections to external brokers). Such clients must NOT fire
    /// `DeviceTransportOnline/Offline` events — they would create phantom
    /// devices and pollute the device-status map.
    ///
    /// The `neomind-` prefix is reserved for internal use. User-registered
    /// devices that need a stable client_id should use a different prefix
    /// (typically the device_id itself, which is unconstrained).
    fn is_internal_client(client_id: &rmqtt::types::ClientId) -> bool {
        client_id.to_string().starts_with("neomind-")
    }

    async fn on_client_disconnected(
        &self,
        client_id_str: &str,
        reason: &rmqtt::types::Reason,
        now: i64,
    ) {
        // Session takeover kicks the previous connection while keeping the same
        // logical client online — never clear its cache or mark it offline.
        // Note: rmqtt 0.20 wraps disconnected_reason() in Reason::Reasons([...]).
        if is_session_takeover_kick(reason) {
            tracing::debug!(
                "DevicePresenceHook: ignoring kicked session takeover disconnect for client_id='{}'",
                client_id_str
            );
            return;
        }
        let (device_ids, cached): (Vec<String>, bool) = if let Ok(mut guard) = self.state.write() {
            guard.on_disconnect(client_id_str)
        } else {
            (vec![client_id_str.to_string()], false)
        };
        let reason_str = match reason {
            rmqtt::types::Reason::Unknown => None,
            other => Some(format!("{:?}", other)),
        };
        tracing::debug!(
            "DevicePresenceHook: client_disconnected client_id='{}' -> device_ids={:?} (cached={}) reason={:?}",
            client_id_str,
            device_ids,
            cached,
            reason
        );
        for device_id in device_ids {
            self.event_bus
                .publish(NeoMindEvent::DeviceTransportOffline {
                    device_id,
                    client_id: client_id_str.to_string(),
                    reason: reason_str.clone(),
                    timestamp: now,
                })
                .await;
        }
    }

    async fn on_message_publish(&self, client_id_str: &str, topic: &str, now: i64) {
        if client_id_str.starts_with("neomind-") {
            return;
        }
        // Avoid holding the resolver across the cache write lock.
        let device_id_opt = self
            .topic_resolver
            .as_ref()
            .and_then(|resolver| resolver(topic));
        if let Some(device_id) = device_id_opt {
            // O(1) read-lock fast path for steady-state publishes with unchanged ownership.
            if let Ok(guard) = self.state.read()
                && guard.is_steady_publish(client_id_str, &device_id)
            {
                return;
            }
            let should_emit_online = if let Ok(mut guard) = self.state.write() {
                guard.on_publish(client_id_str, &device_id)
            } else {
                false
            };
            if should_emit_online {
                tracing::debug!(
                    "DevicePresenceHook: learned mapping client_id='{}' -> device_id='{}' from topic='{}'",
                    client_id_str,
                    device_id,
                    topic
                );
                self.event_bus
                    .publish(NeoMindEvent::DeviceTransportOnline {
                        device_id,
                        client_id: client_id_str.to_string(),
                        timestamp: now,
                    })
                    .await;
            }
        }
    }
}

#[async_trait]
impl rmqtt::hook::Handler for DevicePresenceHook {
    async fn hook(
        &self,
        param: &rmqtt::hook::Parameter,
        _acc: Option<rmqtt::hook::HookResult>,
    ) -> rmqtt::hook::ReturnType {
        let now = chrono::Utc::now().timestamp();
        match param {
            rmqtt::hook::Parameter::ClientConnected(session) => {
                // Skip NeoMind-internal clients (embedded broker's own
                // connections, external-broker bridges). Otherwise they'd
                // fire DeviceTransportOnline for phantom devices like
                // "neomind-<broker_id>-<uuid>" and pollute the status map.
                if Self::is_internal_client(&session.id.client_id) {
                    tracing::trace!(
                        "DevicePresenceHook: skipping internal client '{}'",
                        session.id.client_id
                    );
                    return (true, _acc);
                }
                let client_id_str = session.id.client_id.to_string();
                let (device_ids, cached) = self.resolve_and_mark_connect(&client_id_str);
                tracing::debug!(
                    "DevicePresenceHook: client_connected client_id='{}' -> device_ids={:?} (cached={})",
                    client_id_str,
                    device_ids,
                    cached
                );
                for device_id in device_ids {
                    self.event_bus
                        .publish(NeoMindEvent::DeviceTransportOnline {
                            device_id,
                            client_id: client_id_str.clone(),
                            timestamp: now,
                        })
                        .await;
                }
            }
            rmqtt::hook::Parameter::ClientDisconnected(session, reason) => {
                if Self::is_internal_client(&session.id.client_id) {
                    return (true, _acc);
                }
                let client_id_str = session.id.client_id.to_string();
                self.on_client_disconnected(&client_id_str, reason, now)
                    .await;
            }
            rmqtt::hook::Parameter::MessagePublish(_session, from, publish) => {
                // Learn client_id → device_id from observed publish topics.
                // Skip internal clients (broker self-publish, bridge traffic).
                let client_id_str = from.id.client_id.to_string();
                self.on_message_publish(&client_id_str, &publish.topic, now)
                    .await;
            }
            _ => {}
        }
        // Always continue to next handler — presence tracking is observe-only.
        (true, _acc)
    }
}

///
/// Manages the lifecycle of the embedded broker running as a tokio task.
/// The broker can be stopped and restarted with new configuration.
pub struct EmbeddedBroker {
    config: Mutex<EmbeddedBrokerConfig>,
    running: AtomicBool,
    abort_handle: Mutex<Option<tokio::task::AbortHandle>>,
    /// Shared auth_enabled flag — updated by the broker config API.
    /// The auth hook reads this on every connection.
    auth_enabled: Arc<AtomicBool>,
    /// Credential validator function — validates (username, password).
    credential_validator: CredentialValidatorFn,
    /// Optional EventBus for emitting transport-level presence events
    /// (DeviceTransportOnline/Offline). Set via `set_event_bus` before
    /// `start()` is called; if `None`, the broker runs without presence
    /// tracking (legacy behavior).
    event_bus: Mutex<Option<Arc<EventBus>>>,
    /// Optional topic-to-device-id resolver. Set via `set_topic_resolver`
    /// before `start()` is called. When set, the broker observes
    /// `MessagePublish` events to learn the mapping from MQTT client_id
    /// to NeoMind device_id (necessary when devices use a client_id
    /// different from their registered device_id).
    topic_resolver: Mutex<Option<TopicResolverFn>>,
}

impl EmbeddedBroker {
    /// Create a new embedded broker with the given configuration and credential validator.
    ///
    /// The `credential_validator` closure takes (username, password) and returns true
    /// if the credentials are valid. It's called on every MQTT connection when auth is enabled.
    pub fn new(config: EmbeddedBrokerConfig, credential_validator: CredentialValidatorFn) -> Self {
        let auth_enabled = Arc::new(AtomicBool::new(config.auth_enabled));
        Self {
            config: Mutex::new(config),
            running: AtomicBool::new(false),
            abort_handle: Mutex::new(None),
            auth_enabled,
            credential_validator,
            event_bus: Mutex::new(None),
            topic_resolver: Mutex::new(None),
        }
    }

    /// Create with default configuration
    pub fn with_default() -> Self {
        Self::new(EmbeddedBrokerConfig::default(), Arc::new(|_, _| false))
    }

    /// Provide the EventBus used to publish transport-level presence events.
    /// Must be called before `start()`. Has no effect on an already-running
    /// broker — call `stop()` then `start()` again to pick up a new bus.
    pub fn set_event_bus(&self, bus: Arc<EventBus>) {
        *self.event_bus.lock().unwrap_or_else(|e| e.into_inner()) = Some(bus);
    }

    /// Provide a topic-to-device-id resolver. Must be called before `start()`.
    ///
    /// When set, the broker observes `MessagePublish` events to learn the
    /// mapping from MQTT client_id to NeoMind device_id. This is necessary
    /// when devices use an MQTT client_id different from their registered
    /// device_id (common for cameras that ship with a hardcoded client_id).
    /// Without it, transport connect/disconnect events fire for an unknown
    /// device_id (the raw client_id), and the frontend can't correlate them
    /// with registered devices.
    pub fn set_topic_resolver(&self, resolver: TopicResolverFn) {
        *self
            .topic_resolver
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = Some(resolver);
    }

    /// Check if the broker is running
    pub fn is_running(&self) -> bool {
        self.running.load(Ordering::Relaxed)
    }

    /// Get the broker configuration
    pub fn config(&self) -> EmbeddedBrokerConfig {
        self.config
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// Update the auth_enabled flag dynamically.
    /// Takes effect immediately on new connections — no broker restart needed.
    pub fn set_auth_enabled(&self, enabled: bool) {
        let old = self.auth_enabled.swap(enabled, Ordering::Relaxed);
        if old != enabled {
            tracing::info!(
                "Embedded broker auth_enabled changed: {} -> {}",
                old,
                enabled
            );
        }
    }

    /// Stop the broker by aborting the server task.
    ///
    /// rmqtt's server.run() is a pure tokio async future, so aborting
    /// the spawned task immediately cancels it and releases the port.
    pub async fn stop(&self) -> Result<(), EmbeddedBrokerError> {
        if !self.is_running() {
            return Ok(());
        }

        tracing::info!("Stopping embedded MQTT broker...");

        if let Some(handle) = self
            .abort_handle
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
        {
            handle.abort();
        }

        self.running.store(false, Ordering::Relaxed);
        tracing::info!("Embedded MQTT broker stopped");
        Ok(())
    }

    /// Start the embedded broker as a tokio task.
    ///
    /// Registers the auth hook that reads auth_enabled from the shared AtomicBool.
    /// Supports both TCP and TLS listeners based on configuration.
    pub async fn start(&self) -> Result<(), EmbeddedBrokerError> {
        if self.is_running() {
            tracing::warn!("Embedded broker is already running");
            return Ok(());
        }

        let config = self
            .config
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();

        // If port is in use, wait briefly for it to be released
        if check_port_sync(config.port) {
            tracing::info!("Port {} still in use, waiting for release...", config.port);
            let wait_start = std::time::Instant::now();
            let max_wait = std::time::Duration::from_secs(5);
            loop {
                if !check_port_async(config.port).await {
                    break;
                }
                if wait_start.elapsed() >= max_wait {
                    return Err(EmbeddedBrokerError::Broker(format!(
                        "Port {} still in use after 5s",
                        config.port
                    )));
                }
                tokio::time::sleep(std::time::Duration::from_millis(200)).await;
            }
            // Extra delay after port appears free — OS may still be cleaning up the socket
            tokio::time::sleep(std::time::Duration::from_millis(150)).await;
        }

        let addr = config.socket_addr()?;

        // Build rmqtt server
        let scx = rmqtt::context::ServerContext::new().build().await;

        // Register auth hook with shared state
        let auth_handler = NeoMindAuthHandler {
            auth_enabled: self.auth_enabled.clone(),
            credential_validator: self.credential_validator.clone(),
        };
        let reg = scx.extends.hook_mgr().register();
        reg.add(
            rmqtt::hook::Type::ClientAuthenticate,
            Box::new(auth_handler),
        )
        .await;

        // Register presence hook (transport-level connect/disconnect) if an
        // EventBus was provided. This is what makes "device connected to MQTT
        // but hasn't published yet" show up correctly in the UI instead of
        // appearing as "Never Connected".
        let presence_bus = self
            .event_bus
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        if let Some(bus) = presence_bus {
            // Shared cache: MQTT client_id → NeoMind device_id, learned from
            // observed publishes. All three hook instances (connect/disconnect/
            // publish) share this Arc so a single publish teaches the broker
            // the correct device_id for all future transport events.
            let presence_state: Arc<RwLock<PresenceState>> =
                Arc::new(RwLock::new(PresenceState::default()));
            let topic_resolver = self
                .topic_resolver
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clone();

            let presence_handler = DevicePresenceHook::new(
                bus.clone(),
                presence_state.clone(),
                topic_resolver.clone(),
            );
            reg.add(
                rmqtt::hook::Type::ClientConnected,
                Box::new(presence_handler),
            )
            .await;
            // rmqtt shares Handler instances across hook Types registered with
            // the same `reg`, so we register the same handler for the
            // disconnect hook too. We need a second boxed instance because
            // `reg.add` takes ownership of the Box.
            let presence_handler_disc = DevicePresenceHook::new(
                bus.clone(),
                presence_state.clone(),
                topic_resolver.clone(),
            );
            reg.add(
                rmqtt::hook::Type::ClientDisconnected,
                Box::new(presence_handler_disc),
            )
            .await;
            // Register MessagePublish hook to learn client_id → device_id
            // mappings from observed publish topics. Only effective when
            // set_topic_resolver was called with a resolver; otherwise the
            // hook is a no-op (resolver is None).
            if topic_resolver.is_some() {
                let presence_handler_pub = DevicePresenceHook::new(
                    bus.clone(),
                    presence_state.clone(),
                    topic_resolver.clone(),
                );
                reg.add(
                    rmqtt::hook::Type::MessagePublish,
                    Box::new(presence_handler_pub),
                )
                .await;
                tracing::info!(
                    "Embedded broker: DevicePresenceHook registered with topic resolver (transport events + client_id learning)"
                );
            } else {
                tracing::info!(
                    "Embedded broker: DevicePresenceHook registered (transport events only; set_topic_resolver for client_id → device_id mapping)"
                );
            }
        }

        reg.start().await;

        tracing::info!(
            "MQTT Broker Listening on neomind-broker {} (auth_enabled={})",
            addr,
            self.auth_enabled.load(Ordering::Relaxed)
        );

        // Build listener
        // allow_anonymous=false forces rmqtt to always call our auth hook,
        // even for anonymous connections. Our hook dynamically decides
        // whether to allow based on the shared auth_enabled flag.
        let max_packet_size = config.max_payload_size.min(10 * 1024 * 1024) as u32;
        let builder = rmqtt::net::Builder::new()
            .name("neomind-broker")
            .laddr(addr)
            .reuseaddr(Some(true))
            .allow_anonymous(false)
            .max_connections(config.max_connections)
            .max_packet_size(max_packet_size);

        let listener = if config.tls_enabled {
            let cert_path = config.tls_cert_path.as_deref().ok_or_else(|| {
                EmbeddedBrokerError::Config("TLS certificate path required".to_string())
            })?;
            let key_path = config
                .tls_key_path
                .as_deref()
                .ok_or_else(|| EmbeddedBrokerError::Config("TLS key path required".to_string()))?;

            // Verify cert and key files exist and are readable before passing to rmqtt
            if !std::path::Path::new(cert_path).exists() {
                return Err(EmbeddedBrokerError::Config(format!(
                    "TLS certificate file not found: {}",
                    cert_path
                )));
            }
            if !std::path::Path::new(key_path).exists() {
                return Err(EmbeddedBrokerError::Config(format!(
                    "TLS key file not found: {}",
                    key_path
                )));
            }

            tracing::info!("TLS enabled with cert: {}, key: {}", cert_path, key_path);
            builder
                .tls_cert(Some(cert_path.to_string()))
                .tls_key(Some(key_path.to_string()))
                .bind()
                .map_err(|e| EmbeddedBrokerError::Broker(format!("TLS bind failed: {}", e)))?
                .tls()
                .map_err(|e| EmbeddedBrokerError::Broker(format!("TLS setup failed: {}", e)))?
        } else {
            builder
                .bind()
                .map_err(|e| EmbeddedBrokerError::Broker(format!("TCP bind failed: {}", e)))?
                .tcp()
                .map_err(|e| EmbeddedBrokerError::Broker(format!("TCP setup failed: {}", e)))?
        };

        let server = rmqtt::server::MqttServer::new(scx)
            .listener(listener)
            .build();

        self.running.store(true, Ordering::Relaxed);

        // Spawn server.run() as a tokio task and save the abort handle
        let handle = tokio::spawn(async move {
            if let Err(e) = server.run().await {
                tracing::error!("Embedded MQTT broker error: {}", e);
            }
        });

        *self.abort_handle.lock().unwrap_or_else(|e| e.into_inner()) = Some(handle.abort_handle());

        // Wait for the broker to become ready
        let port = config.port;
        let max_wait = std::time::Duration::from_secs(5);
        let start = std::time::Instant::now();
        loop {
            if check_port_async(port).await {
                break;
            }
            if start.elapsed() >= max_wait {
                self.running.store(false, Ordering::Relaxed);
                return Err(EmbeddedBrokerError::Broker(
                    "Broker failed to start within 5s".to_string(),
                ));
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }

        tracing::info!(
            "Embedded broker started on port {} (auth_enabled read dynamically from config)",
            config.port,
        );
        Ok(())
    }
}

/// Check if a broker is listening on the given port.
pub fn is_broker_running(port: u16) -> bool {
    check_port_sync(port)
}

fn check_port_sync(port: u16) -> bool {
    use std::net::{IpAddr, Ipv4Addr, TcpStream};
    let addr = (IpAddr::V4(Ipv4Addr::new(127, 0, 0, 1)), port);
    TcpStream::connect_timeout(&addr.into(), std::time::Duration::from_millis(200)).is_ok()
}

async fn check_port_async(port: u16) -> bool {
    tokio::net::TcpStream::connect(format!("127.0.0.1:{}", port))
        .await
        .is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_default_config() {
        let config = EmbeddedBrokerConfig::default();
        assert_eq!(config.listen, "0.0.0.0");
        assert_eq!(config.port, 1883);
        assert_eq!(config.max_connections, 1000);
        assert!(!config.auth_enabled);
    }

    #[test]
    fn test_config_builder() {
        let config = EmbeddedBrokerConfig::new()
            .with_port(8883)
            .with_listen("127.0.0.1")
            .with_max_connections(500);
        assert_eq!(config.port, 8883);
        assert_eq!(config.listen, "127.0.0.1");
        assert_eq!(config.max_connections, 500);
    }

    #[test]
    fn test_socket_addr() {
        let config = EmbeddedBrokerConfig::new()
            .with_port(1883)
            .with_listen("0.0.0.0");
        let addr = config.socket_addr().expect("Failed to get socket address");
        assert_eq!(addr.port(), 1883);
        assert_eq!(addr.ip(), std::net::Ipv4Addr::new(0, 0, 0, 0));
    }

    #[test]
    fn presence_cache_tracks_multiple_devices_per_client_id() {
        let bus = Arc::new(EventBus::new());
        let state = Arc::new(RwLock::new(PresenceState::default()));
        let hook = DevicePresenceHook::new(bus, state.clone(), None);
        {
            let mut guard = state.write().unwrap();
            let set = guard
                .client_id_cache
                .entry("gw-001".to_string())
                .or_insert_with(HashSet::new);
            set.insert("dev-a".to_string());
            set.insert("dev-b".to_string());
            guard
                .device_owner
                .insert("dev-a".to_string(), "gw-001".to_string());
            guard
                .device_owner
                .insert("dev-b".to_string(), "gw-001".to_string());
        }
        let cid = rmqtt::types::ClientId::from("gw-001");
        let (mut resolved, cached) = hook.resolve_device_ids(&cid);
        resolved.sort();
        assert!(cached);
        assert_eq!(resolved, vec!["dev-a".to_string(), "dev-b".to_string()]);
    }

    #[tokio::test]
    async fn standard_client_skips_duplicate_online_and_migration_evicts_old_client() {
        let bus = Arc::new(EventBus::new());
        let mut rx = bus.subscribe();
        let state = Arc::new(RwLock::new(PresenceState::default()));
        state
            .write()
            .unwrap()
            .passthrough_online
            .insert("cam-1".to_string());
        let hook = DevicePresenceHook::new(
            bus,
            state.clone(),
            Some(Arc::new(|topic| {
                topic.split('/').nth(1).map(|id| id.to_string())
            })),
        );

        hook.on_message_publish("cam-1", "device/cam-1/uplink", 1000)
            .await;
        // No duplicate online event emitted for `client_id == device_id` (`cam-1`).
        assert!(rx.try_recv().is_none());

        // Migrate `cam-1` to gateway `gw-new`: `cam-1` must be evicted from old `cam-1` cache entry
        // and the empty `cam-1` map key must be pruned.
        hook.on_message_publish("gw-new", "device/cam-1/uplink", 1001)
            .await;
        assert!(matches!(
            rx.try_recv(),
            Some((NeoMindEvent::DeviceTransportOnline { ref device_id, ref client_id, .. }, _))
            if device_id == "cam-1" && client_id == "gw-new"
        ));
        {
            let guard = state.read().unwrap();
            assert!(
                !guard.client_id_cache.contains_key("cam-1"),
                "empty cache entry must be pruned"
            );
            assert!(
                guard
                    .client_id_cache
                    .get("gw-new")
                    .is_some_and(|s| s.contains("cam-1"))
            );
        }

        // Old client disconnecting after migration must NOT mark `cam-1` offline.
        hook.on_client_disconnected("cam-1", &rmqtt::types::Reason::Unknown, 1002)
            .await;
        assert!(rx.try_recv().is_none());

        // Return migration: `cam-1` publishes again for itself — must re-emit Online.
        hook.on_message_publish("cam-1", "device/cam-1/uplink", 1003)
            .await;
        assert!(matches!(
            rx.try_recv(),
            Some((NeoMindEvent::DeviceTransportOnline { ref device_id, ref client_id, .. }, _))
            if device_id == "cam-1" && client_id == "cam-1"
        ));

        // Kicked session takeover wrapped in Reason::Reasons (rmqtt 0.20 runtime shape)
        // must NOT clear cache or emit Offline.
        hook.on_client_disconnected(
            "cam-1",
            &rmqtt::types::Reason::Reasons(vec![rmqtt::types::Reason::ConnectKicked(false)]),
            1004,
        )
        .await;
        assert!(rx.try_recv().is_none());
        assert!(
            state
                .read()
                .unwrap()
                .client_id_cache
                .get("cam-1")
                .is_some_and(|s| s.contains("cam-1"))
        );

        // Explicit admin kick ConnectKicked(true) wrapped in Reason::Reasons MUST mark offline.
        hook.on_client_disconnected(
            "cam-1",
            &rmqtt::types::Reason::Reasons(vec![rmqtt::types::Reason::ConnectKicked(true)]),
            1005,
        )
        .await;
        assert!(matches!(
            rx.try_recv(),
            Some((NeoMindEvent::DeviceTransportOffline { ref device_id, .. }, _))
            if device_id == "cam-1"
        ));
    }

    #[tokio::test]
    async fn self_reporting_gateway_disconnect_emits_offline_for_child_and_gateway() {
        let bus = Arc::new(EventBus::new());
        let mut rx = bus.subscribe();
        let state = Arc::new(RwLock::new(PresenceState::default()));
        state
            .write()
            .unwrap()
            .passthrough_online
            .insert("gw-1".to_string());
        let hook = DevicePresenceHook::new(
            bus,
            state.clone(),
            Some(Arc::new(|topic| {
                topic.split('/').nth(1).map(|id| id.to_string())
            })),
        );

        // Self-reporting gateway connected initially as passthrough ("gw-1"), then
        // also relays child device ("child-1").
        hook.on_message_publish("gw-1", "device/child-1/uplink", 1000)
            .await;
        let _ = rx.try_recv();

        hook.on_client_disconnected("gw-1", &rmqtt::types::Reason::Unknown, 1001)
            .await;
        let mut offlines = Vec::new();
        while let Some((ev, _)) = rx.try_recv() {
            if let NeoMindEvent::DeviceTransportOffline { device_id, .. } = ev {
                offlines.push(device_id);
            }
        }
        offlines.sort();
        assert_eq!(offlines, vec!["child-1".to_string(), "gw-1".to_string()]);
    }

    #[tokio::test]
    async fn steady_state_publish_fast_path_and_reverse_index_stay_consistent() {
        let bus = Arc::new(EventBus::new());
        let mut rx = bus.subscribe();
        let state = Arc::new(RwLock::new(PresenceState::default()));
        let hook = DevicePresenceHook::new(
            bus,
            state.clone(),
            Some(Arc::new(|topic| {
                topic.split('/').nth(1).map(|id| id.to_string())
            })),
        );

        // First publish learns mapping and emits Online once.
        hook.on_message_publish("gw-a", "device/dev-1/uplink", 100)
            .await;
        assert!(matches!(
            rx.try_recv(),
            Some((NeoMindEvent::DeviceTransportOnline { ref device_id, ref client_id, .. }, _))
            if device_id == "dev-1" && client_id == "gw-a"
        ));

        // Repeated steady-state publishes hit the read-lock fast path and emit nothing.
        for ts in 101..=105 {
            hook.on_message_publish("gw-a", "device/dev-1/uplink", ts)
                .await;
        }
        assert!(rx.try_recv().is_none());
        {
            let guard = state.read().unwrap();
            assert_eq!(
                guard.device_owner.get("dev-1").map(|s| s.as_str()),
                Some("gw-a")
            );
            assert!(
                guard
                    .client_id_cache
                    .get("gw-a")
                    .is_some_and(|s| s.contains("dev-1"))
            );
        }

        // Migration updates both maps and prunes empty old gateway entry.
        hook.on_message_publish("gw-b", "device/dev-1/uplink", 110)
            .await;
        assert!(matches!(
            rx.try_recv(),
            Some((NeoMindEvent::DeviceTransportOnline { ref device_id, ref client_id, .. }, _))
            if device_id == "dev-1" && client_id == "gw-b"
        ));
        {
            let guard = state.read().unwrap();
            assert_eq!(
                guard.device_owner.get("dev-1").map(|s| s.as_str()),
                Some("gw-b")
            );
            assert!(!guard.client_id_cache.contains_key("gw-a"));
        }

        // Disconnect removes entries from both maps.
        hook.on_client_disconnected("gw-b", &rmqtt::types::Reason::Unknown, 120)
            .await;
        assert!(matches!(
            rx.try_recv(),
            Some((NeoMindEvent::DeviceTransportOffline { ref device_id, .. }, _))
            if device_id == "dev-1"
        ));
        let guard = state.read().unwrap();
        assert!(!guard.device_owner.contains_key("dev-1"));
        assert!(!guard.client_id_cache.contains_key("gw-b"));
    }
}

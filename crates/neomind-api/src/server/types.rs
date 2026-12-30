//! Server state and types.

use futures::Stream;
use std::pin::Pin;
use std::sync::Arc;

pub type CredentialValidator = Arc<dyn Fn(&str, &str) -> bool + Send + Sync>;

/// In-memory cache for MQTT credentials (I5: avoid redb hit on every CONNECT).
///
/// Stores user credentials (username -> bcrypt hash) and the system password
/// so the auth hook can validate without touching redb.
#[cfg(feature = "embedded-broker")]
#[derive(Default)]
pub struct CredentialCache {
    /// User credentials: username -> bcrypt password hash.
    pub users: std::collections::HashMap<String, String>,
    /// System password for `__neomind_internal__` (plaintext, never logged).
    pub system_password: Option<String>,
}

#[cfg(feature = "embedded-broker")]
impl std::fmt::Debug for CredentialCache {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CredentialCache")
            .field("users", &format!("{} entries", self.users.len()))
            .field(
                "system_password",
                &self.system_password.as_ref().map(|_| "***REDACTED***"),
            )
            .finish()
    }
}

#[cfg(feature = "embedded-broker")]
impl CredentialCache {
    /// Load all credentials from redb into the cache.
    pub fn load_from_store(store: &neomind_storage::SettingsStore) -> Result<Self, String> {
        let mut cache = Self::default();

        // Load system credential
        match store.get_system_mqtt_credential() {
            Ok(Some(pass)) => cache.system_password = Some(pass),
            Ok(None) => tracing::warn!("Credential cache: no system credential found"),
            Err(e) => tracing::error!("Credential cache: failed to load system credential: {}", e),
        }

        // Load user credentials
        match store.list_mqtt_credentials() {
            Ok(creds) => {
                for cred in &creds {
                    cache
                        .users
                        .insert(cred.username.clone(), cred.password_hash.clone());
                }
                tracing::info!(
                    "Credential cache: loaded {} user credentials",
                    cache.users.len()
                );
            }
            Err(e) => {
                return Err(format!("Failed to load user credentials: {}", e));
            }
        }

        Ok(cache)
    }
}

use neomind_agent::SessionManager;
use neomind_core::{EventBus, extension::ExtensionRegistry};
use neomind_devices::adapter::AdapterResult;
use neomind_devices::{DeviceRegistry, DeviceService, TimeSeriesStorage};
use neomind_rules::{
    RuleEngine, UnifiedValueProvider, device_integration::DeviceActionExecutor,
    device_status_emitter::DeviceStatusEmitter, extension_integration::ExtensionActionExecutor,
    store::RuleStore,
};
use neomind_storage::dashboards::DashboardStore;
use neomind_storage::frontend_components::FrontendComponentStore;
use neomind_storage::instances::InstanceStore;

use crate::automation::{
    AutoOnboardManager, store::SharedAutomationStore, transform::TransformEngine,
};

use neomind_data_push::PushManager;
use neomind_messages::MessageManager;

use crate::auth::AuthState as ApiKeyAuthState;
use crate::auth_users::AuthUserState;
use crate::config::LlmSettingsRequest;
use crate::rate_limit::{RateLimitConfig, RateLimiter};
use crate::server::state::{
    AgentState, AuthState, AutomationState, CoreState, DeviceState, ExtensionMetricsStorage,
    ExtensionRegistryAdapter, ExtensionState, ExtensionStore,
};

#[cfg(feature = "embedded-broker")]
use neomind_devices::{EmbeddedBroker, TopicResolverFn};

/// Maximum request body size (10 MB)
pub const MAX_REQUEST_BODY_SIZE: usize = 10 * 1024 * 1024;

/// Generate a fresh per-process random secret used to authenticate the
/// internal share-proxy bypass. Returns a 43-char base64-encoded string
/// (32 bytes of entropy). Regenerated on every server startup, so leaked
/// secrets from one process do not transfer to another.
fn generate_internal_proxy_secret() -> String {
    use rand::RngCore;
    let mut bytes = [0u8; 32];
    rand::thread_rng().fill_bytes(&mut bytes);
    // Hex encoding avoids extra base64 dependencies.
    bytes.iter().map(|b| format!("{:02x}", b)).collect()
}

/// Maximum request body size for extension uploads (512 MB - accommodates large
/// ML model bundles, e.g. paddle-ocr-v6 with CUDA ORT libs + multi-tier ONNX models)
pub const MAX_EXTENSION_UPLOAD_SIZE: usize = 512 * 1024 * 1024;

/// Maximum size of an extension package downloaded from the marketplace
/// (1 GB). Higher than the upload limit because the download path streams
/// the body to a temp file (no in-memory buffering), and marketplace
/// packages may bundle large ML models. Enforced via Content-Length (when
/// reported) plus a running byte counter during streaming.
pub const MAX_EXTENSION_DOWNLOAD_SIZE: u64 = 1024 * 1024 * 1024;

/// Open the extension store, DEGRADING to an isolated temp store on any
/// failure instead of panicking.
///
/// The previous `.expect()` here turned one unreadable `extensions.redb`
/// (SD-card bit rot, partial write on power loss, read-only/full data disk)
/// into a boot panic → systemd restart → panic loop: the WHOLE server died,
/// including every subsystem whose stores were fine. Degrading costs
/// extension records not persisting (and installed extensions not loading)
/// until the operator repairs the file — strictly better than a brick, and
/// the original store file is left untouched for manual inspection.
fn open_extension_store_resilient(path: std::path::PathBuf) -> std::sync::Arc<ExtensionStore> {
    match ExtensionStore::open(&path) {
        Ok(store) => store,
        Err(e) => {
            tracing::error!(
                category = "storage",
                error = %e,
                path = %path.display(),
                "Failed to open extension store — falling back to an ISOLATED TEMP store. \
                 Extension records will not persist and installed extensions will not \
                 load until the store file above is inspected/repaired"
            );
            ExtensionStore::open(":memory:").expect("isolated temp extension store cannot fail")
        }
    }
}

/// Open the frontend component store, degrading to a temp dir on failure —
/// same boot-resilience rationale as [`open_extension_store_resilient`].
fn open_frontend_component_store_resilient(dir: std::path::PathBuf) -> FrontendComponentStore {
    match FrontendComponentStore::open(&dir) {
        Ok(store) => store,
        Err(e) => {
            let fallback = std::env::temp_dir().join(format!(
                "neomind-frontend-components-fallback-{}",
                std::process::id()
            ));
            tracing::error!(
                category = "storage",
                error = %e,
                path = %dir.display(),
                fallback = %fallback.display(),
                "Failed to open frontend component store — falling back to a TEMP dir; \
                 installed widgets will not persist until the data dir is repaired"
            );
            FrontendComponentStore::open(&fallback)
                .expect("temp-dir frontend component store cannot fail")
        }
    }
}

/// Server state shared across all handlers.
///
/// Organized into logical sub-states for better maintainability.
#[derive(Clone)]
pub struct ServerState {
    /// Core system services (EventBus, MessageManager)
    pub core: CoreState,

    /// Device management (Registry, Service, Telemetry, Broker)
    pub devices: DeviceState,

    /// Extension management (Registry, Metrics Storage) - Decoupled from devices
    pub extensions: ExtensionState,

    /// Automation and rules (RuleEngine, Stores, IntentAnalyzer, TransformEngine)
    pub automation: AutomationState,

    /// AI Agents and sessions (SessionManager, Memory, Store, Manager)
    pub agents: AgentState,

    /// Authentication (API keys and JWT)
    pub auth: AuthState,

    /// Response cache for API endpoints.
    pub response_cache: Arc<crate::cache::ResponseCache>,

    /// Rate limiter for API request throttling.
    pub rate_limiter: Arc<RateLimiter>,

    /// Data directory for persistent storage (e.g. skills, extensions).
    pub data_dir: std::path::PathBuf,

    /// Data push manager (lazy-initialized).
    pub data_push: Arc<tokio::sync::RwLock<Option<PushManager>>>,

    /// Auto-onboarding manager for zero-config device discovery (lazy-initialized).
    pub auto_onboard_manager: Arc<tokio::sync::RwLock<Option<Arc<AutoOnboardManager>>>>,

    /// Dashboard store for visual dashboard persistence.
    pub dashboard_store: Arc<DashboardStore>,

    /// Instance store for remote backend instance management.
    pub instance_store: Arc<InstanceStore>,

    /// Frontend component store for community dashboard components.
    pub frontend_component_store: FrontendComponentStore,

    /// Server start timestamp.
    pub started_at: i64,

    /// Cached GPU information (detected once at startup).
    pub gpu_info: Arc<std::sync::OnceLock<Vec<crate::handlers::stats::GpuInfo>>>,

    /// Persistent host + NeoMind system metrics sampler & virtual telemetry publisher.
    pub system_metrics: Arc<crate::server::system_metrics::SystemMetricsService>,

    /// Flag to track if agent events have been initialized (prevents duplicate subscribers).
    agent_events_initialized: Arc<std::sync::atomic::AtomicBool>,

    /// Flag to track if rule engine events have been initialized (prevents duplicate subscribers).
    rule_engine_events_initialized: Arc<std::sync::atomic::AtomicBool>,

    /// Suppresses `ExtensionLifecycle` rule-engine triggers while startup background
    /// loading (`init_extensions`) populates initial extension registrations.
    pub(crate) suppress_extension_lifecycle_triggers: Arc<std::sync::atomic::AtomicBool>,

    /// Flag to track if extension event subscription has been initialized (prevents duplicate subscribers).
    extension_event_subscription_initialized: Arc<std::sync::atomic::AtomicBool>,

    /// Cached extension event subscription service instance (prevents duplicate instances).
    extension_event_subscription_service:
        Arc<tokio::sync::Mutex<Option<neomind_core::extension::ExtensionEventSubscriptionService>>>,

    /// Semaphore to limit concurrent telemetry DB queries (max 16).
    pub telemetry_query_semaphore: Arc<tokio::sync::Semaphore>,

    /// Mutex to prevent concurrent broker restarts (C2 race condition fix).
    #[cfg(feature = "embedded-broker")]
    broker_restart_lock: Arc<tokio::sync::Mutex<()>>,

    /// In-memory credential cache for fast auth validation (I5: avoids redb on every CONNECT).
    #[cfg(feature = "embedded-broker")]
    pub credential_cache: Arc<std::sync::RwLock<CredentialCache>>,

    /// Random secret generated at startup, required to use the
    /// `x-internal-proxy: share` auth bypass. Without this check, any network
    /// client (server binds 0.0.0.0 by default) could spoof the header and
    /// bypass authentication as `share-proxy` User. The share dashboard proxy
    /// sets BOTH headers when forwarding via loopback reqwest; external
    /// attackers cannot know this per-process random secret.
    pub internal_proxy_secret: Arc<String>,

    /// IM bridge router (lazy-initialized by `start_im_router` at startup).
    /// Lives on `ServerState` directly because the IM bridge is a
    /// cross-cutting concern (events + agents + messages), not agent-only.
    pub im_router:
        Arc<tokio::sync::RwLock<Option<Arc<neomind_messages::im_bridge::router::ImRouter>>>>,

    /// Web-triggered self-upgrade coordinator (About page →
    /// `/api/system/upgrade*`, see `handlers::system`). Holds the
    /// single-flight lock, task status and the release-check cache.
    pub upgrade: Arc<crate::upgrade::service::UpgradeState>,

    /// Shared live web search provider configuration (hot-updated via `/api/settings/web-search`).
    pub web_search_config: Arc<std::sync::RwLock<neomind_storage::WebSearchConfig>>,

    /// Process-wide graceful shutdown token. Cancelled as soon as SIGTERM,
    /// SIGINT, or the test exit deadline triggers so WS/SSE streams, schedulers,
    /// watchdogs, IM router, and the TLS proxy terminate promptly.
    pub shutdown_token: tokio_util::sync::CancellationToken,
}

// Backward compatibility: Provide direct field access as before
impl ServerState {
    /// Get session manager (backward compatibility).
    pub fn session_manager(&self) -> Arc<SessionManager> {
        self.agents.session_manager.clone()
    }

    /// Get time series storage (backward compatibility).
    pub fn time_series_storage(&self) -> Arc<TimeSeriesStorage> {
        self.devices.telemetry.clone()
    }

    /// Get rule engine (backward compatibility).
    pub fn rule_engine(&self) -> Arc<RuleEngine> {
        self.automation.rule_engine.clone()
    }

    /// Get rule store (backward compatibility).
    pub fn rule_store(&self) -> Option<Arc<RuleStore>> {
        self.automation.rule_store.clone()
    }

    /// Get message manager (backward compatibility).
    pub fn message_manager(&self) -> Arc<MessageManager> {
        self.core.message_manager.clone()
    }

    /// Get automation store (backward compatibility).
    pub fn automation_store(&self) -> Option<Arc<SharedAutomationStore>> {
        self.automation.automation_store.clone()
    }

    /// Get transform engine (backward compatibility).
    pub fn transform_engine(&self) -> Option<Arc<TransformEngine>> {
        self.automation.transform_engine.clone()
    }

    /// Get embedded broker.
    #[cfg(feature = "embedded-broker")]
    pub fn embedded_broker(&self) -> Option<Arc<EmbeddedBroker>> {
        self.devices
            .embedded_broker
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// Restart the embedded MQTT broker and internal adapter with updated config.
    ///
    /// Called by the broker config API after saving new settings to redb.
    /// Stops the running broker (abort), restarts it with the new config, then
    /// recreates the internal-mqtt adapter so it picks up new TLS/auth settings.
    #[cfg(feature = "embedded-broker")]
    pub async fn restart_embedded_broker(&self) -> Result<(), String> {
        use crate::config::{get_embedded_broker_config, open_settings_store};
        use neomind_devices::adapter::DeviceAdapter;
        use neomind_devices::adapters::{create_adapter, mqtt::MqttAdapterConfig};

        // Acquire restart lock to prevent concurrent restarts (C2 race condition fix).
        // If another restart is in progress, this waits until it completes.
        let _guard = self.broker_restart_lock.lock().await;

        let broker_config = get_embedded_broker_config();

        // 1. Stop existing broker — rmqtt abort is instant, port released immediately
        let old_broker_config = {
            let old_broker = self
                .devices
                .embedded_broker
                .read()
                .unwrap_or_else(|e| e.into_inner())
                .clone();
            if let Some(ref broker) = old_broker
                && broker.is_running()
            {
                tracing::info!("Stopping embedded broker for config change...");
                broker
                    .stop()
                    .await
                    .map_err(|e| format!("Broker stop failed: {}", e))?;
            }
            let config = old_broker.as_ref().map(|b| b.config());
            *self
                .devices
                .embedded_broker
                .write()
                .unwrap_or_else(|e| e.into_inner()) = None;
            config
        };

        // 2. Stop existing internal-mqtt adapter
        if let Some(adapter) = self.devices.service.get_adapter("internal-mqtt").await {
            tracing::info!("Stopping internal-mqtt adapter for config change...");
            if let Err(e) = adapter.stop().await {
                tracing::warn!("Adapter stop error: {}", e);
            }
            self.devices
                .service
                .unregister_adapter("internal-mqtt")
                .await;
        }

        // 3. Refresh credential cache and create new broker with cache-backed validator
        if let Ok(store) = crate::config::open_settings_store() {
            match CredentialCache::load_from_store(&store) {
                Ok(cache) => {
                    *self
                        .credential_cache
                        .write()
                        .unwrap_or_else(|e| e.into_inner()) = cache;
                }
                Err(e) => {
                    tracing::error!("Failed to refresh credential cache during restart: {}", e)
                }
            }
        }

        let cache = self.credential_cache.clone();
        let credential_validator: CredentialValidator =
            std::sync::Arc::new(move |username: &str, password: &str| {
                let cache = cache.read().unwrap_or_else(|e| e.into_inner());

                if username == "__neomind_internal__" {
                    if let Some(ref system_pass) = cache.system_password {
                        return password == system_pass;
                    }
                    tracing::warn!("Credential validator: no system credential in cache");
                    return false;
                }

                if let Some(hash) = cache.users.get(username) {
                    return bcrypt::verify(password, hash).unwrap_or(false);
                }

                tracing::debug!(
                    "Credential validator: user '{}' not found in cache",
                    username
                );
                false
            });

        let broker = EmbeddedBroker::new(broker_config.clone(), credential_validator);
        if let Some(bus) = self.core.event_bus.as_ref() {
            broker.set_event_bus(bus.clone());
        }
        if let Some(resolver) = self.build_topic_resolver() {
            broker.set_topic_resolver(resolver);
        }

        if let Err(e) = broker.start().await {
            // Attempt rollback: restart with the old config and rebuild adapter
            if let Some(ref old_cfg) = old_broker_config {
                tracing::warn!(
                    "Broker restart failed ({}), attempting rollback with previous config...",
                    e
                );
                let rollback_cache = self.credential_cache.clone();
                let rollback_validator: CredentialValidator =
                    std::sync::Arc::new(move |username: &str, password: &str| {
                        let cache = rollback_cache.read().unwrap_or_else(|e| e.into_inner());
                        if username == "__neomind_internal__" {
                            return cache.system_password.as_deref() == Some(password);
                        }
                        cache
                            .users
                            .get(username)
                            .is_some_and(|hash| bcrypt::verify(password, hash).unwrap_or(false))
                    });
                let rollback_broker = EmbeddedBroker::new(old_cfg.clone(), rollback_validator);
                if let Some(resolver) = self.build_topic_resolver() {
                    rollback_broker.set_topic_resolver(resolver);
                }
                if let Some(bus) = self.core.event_bus.as_ref() {
                    rollback_broker.set_event_bus(bus.clone());
                }
                if let Ok(()) = rollback_broker.start().await {
                    *self
                        .devices
                        .embedded_broker
                        .write()
                        .unwrap_or_else(|e| e.into_inner()) = Some(Arc::new(rollback_broker));
                    tracing::info!("Rollback successful: broker restarted with previous config");

                    // Also rebuild the internal-mqtt adapter with old config
                    // Extract adapter password before any async operations (store is not Send)
                    let rollback_adapter_pass = crate::config::open_settings_store()
                        .ok()
                        .and_then(|s| s.get_system_mqtt_credential().ok().flatten());
                    {
                        let adapter_pass = rollback_adapter_pass;
                        let rollback_mqtt_config = MqttAdapterConfig {
                            name: "internal-mqtt".to_string(),
                            mqtt: neomind_devices::mqtt::MqttConfig {
                                broker: "127.0.0.1".to_string(),
                                port: old_cfg.port,
                                client_id: Some("neomind-internal".to_string()),
                                username: adapter_pass
                                    .as_ref()
                                    .map(|_| "__neomind_internal__".to_string()),
                                password: adapter_pass,
                                tls: old_cfg.tls_enabled,
                                ca_cert: old_cfg.tls_ca_path.clone(),
                                client_cert: None,
                                client_key: None,
                                keep_alive: 60,
                                clean_session: true,
                                qos: 1,
                                topic_prefix: "device".to_string(),
                                command_topic: "downlink".to_string(),
                            },
                            subscribe_topics: vec!["#".to_string()],
                            discovery_topic: Some("device/+/+/uplink".to_string()),
                            discovery_prefix: "device".to_string(),
                            auto_discovery: true,
                            device_id_field: old_cfg.device_id_field.clone(),
                            storage_dir: Some(
                                neomind_core::paths::data_dir()
                                    .to_string_lossy()
                                    .to_string(),
                            ),
                        };
                        if let Some(event_bus) = self.core.event_bus.as_ref()
                            && let Ok(val) = serde_json::to_value(&rollback_mqtt_config)
                            && let Ok(adapter) = create_adapter("mqtt", &val, event_bus)
                        {
                            adapter.set_telemetry_storage(self.devices.telemetry.clone());
                            self.devices
                                .service
                                .register_adapter("internal-mqtt".to_string(), adapter.clone())
                                .await;
                            match adapter.start().await {
                                Err(e) => {
                                    tracing::warn!("Rollback adapter start failed: {}", e);
                                }
                                _ => {
                                    tracing::info!("Rollback: internal-mqtt adapter restarted");
                                }
                            }
                        }
                    }
                } else {
                    tracing::error!("Rollback also failed — system has no running broker");
                }
            }
            return Err(format!("Failed to start broker: {}", e));
        }
        tracing::info!(
            "Embedded broker restarted: listen={}, port={}, auth={}, tls={}",
            broker_config.listen,
            broker_config.port,
            broker_config.auth_enabled,
            broker_config.tls_enabled
        );

        *self
            .devices
            .embedded_broker
            .write()
            .unwrap_or_else(|e| e.into_inner()) = Some(Arc::new(broker));

        // 4. Create new internal-mqtt adapter with updated config
        let (adapter_username, adapter_password) = {
            match open_settings_store() {
                Ok(store) => match store.get_system_mqtt_credential() {
                    Ok(Some(pass)) => (Some("__neomind_internal__".to_string()), Some(pass)),
                    _ => {
                        tracing::warn!(
                            "No system credential found for adapter, connecting without auth"
                        );
                        (None, None)
                    }
                },
                _ => (None, None),
            }
        };

        let mqtt_config = MqttAdapterConfig {
            name: "internal-mqtt".to_string(),
            mqtt: neomind_devices::mqtt::MqttConfig {
                broker: "127.0.0.1".to_string(),
                port: broker_config.port,
                client_id: Some("neomind-internal".to_string()),
                username: adapter_username,
                password: adapter_password,
                tls: broker_config.tls_enabled,
                ca_cert: broker_config.tls_ca_path.clone(),
                // One-way TLS: client only needs CA to verify server, no client cert/key
                client_cert: None,
                client_key: None,
                keep_alive: 60,
                clean_session: true,
                qos: 1,
                topic_prefix: "device".to_string(),
                command_topic: "downlink".to_string(),
            },
            subscribe_topics: vec!["#".to_string()],
            discovery_topic: Some("device/+/+/uplink".to_string()),
            discovery_prefix: "device".to_string(),
            auto_discovery: true,
            device_id_field: broker_config.device_id_field.clone(),
            storage_dir: Some(
                neomind_core::paths::data_dir()
                    .to_string_lossy()
                    .to_string(),
            ),
        };

        let Some(event_bus) = self.core.event_bus.as_ref() else {
            return Err("EventBus not initialized".to_string());
        };

        let mqtt_config_value = serde_json::to_value(&mqtt_config)
            .map_err(|e| format!("Failed to serialize MQTT config: {}", e))?;

        let mqtt_adapter: Arc<dyn DeviceAdapter> = {
            create_adapter("mqtt", &mqtt_config_value, event_bus)
                .map_err(|e| format!("Failed to create MQTT adapter: {}", e))?
        };

        mqtt_adapter.set_telemetry_storage(self.devices.telemetry.clone());

        if let Some(mqtt) = mqtt_adapter
            .as_any()
            .downcast_ref::<neomind_devices::adapters::mqtt::MqttAdapter>()
        {
            mqtt.set_shared_device_registry(self.devices.service.get_registry())
                .await;
            mqtt.set_data_dir(self.data_dir.clone());
        }

        self.devices
            .service
            .register_adapter("internal-mqtt".to_string(), mqtt_adapter.clone())
            .await;

        match mqtt_adapter.start().await {
            Err(e) => {
                tracing::warn!("Failed to start internal-mqtt adapter: {}", e);
            }
            _ => {
                tracing::info!("Internal-mqtt adapter restarted successfully");
            }
        }

        Ok(())
    }

    /// Get event bus (backward compatibility).
    pub fn event_bus(&self) -> Option<Arc<EventBus>> {
        self.core.event_bus.clone()
    }

    /// Get API key auth state (backward compatibility).
    pub fn auth_state(&self) -> Arc<ApiKeyAuthState> {
        self.auth.api_key_state.clone()
    }

    /// Get user auth state (backward compatibility).
    pub fn auth_user_state(&self) -> Arc<AuthUserState> {
        self.auth.user_state.clone()
    }

    /// Get extension registry (backward compatibility).
    pub fn extension_registry(&self) -> Arc<ExtensionRegistry> {
        self.extensions.registry.clone()
    }

    /// Get device registry (backward compatibility).
    pub fn device_registry(&self) -> Arc<DeviceRegistry> {
        self.devices.registry.clone()
    }

    /// Build a topic-to-device-id resolver suitable for
    /// `EmbeddedBroker::set_topic_resolver`. The resolver does an exact-match
    /// lookup against `DeviceRegistry::find_device_by_telemetry_topic`.
    /// Returns `None` if the registry is the empty in-memory fallback (so
    /// the broker skips the `MessagePublish` hook entirely).
    fn build_topic_resolver(&self) -> Option<TopicResolverFn> {
        let registry = self.devices.registry.clone();
        // Optimization: skip resolver when registry is empty (e.g. tests /
        // first-run before any device is registered) to avoid registering
        // a no-op publish hook.
        if registry.list_devices().is_empty() {
            return None;
        }
        Some(Arc::new(move |topic: &str| {
            registry
                .find_device_by_telemetry_topic(topic)
                .map(|(id, _)| id)
        }))
    }

    /// Get device service (backward compatibility).
    pub fn device_service(&self) -> Arc<DeviceService> {
        self.devices.service.clone()
    }

    /// Get agent store (backward compatibility).
    pub fn agent_store(&self) -> Arc<neomind_storage::AgentStore> {
        self.agents.agent_store.clone()
    }
}

impl ServerState {
    /// Create a new server state.
    /// This is now async to support persistent device registry initialization.
    pub async fn new() -> Self {
        let started_at = chrono::Utc::now().timestamp();

        // ========== Create Unified Value Provider ==========
        // This will be wired up with device and extension storage later
        let value_provider = Arc::new(UnifiedValueProvider::new());

        // Ensure data directory exists
        if let Err(e) = std::fs::create_dir_all(neomind_core::paths::data_dir()) {
            tracing::warn!(category = "storage", error = %e, "Failed to create data directory");
        }

        // ========== Parallel store opens (spawn_blocking for concurrent I/O) ==========
        // Open independent stores concurrently while we build in-memory state.
        // Handles are awaited later when results are needed.
        let t_stores = std::time::Instant::now();

        let rule_store_h = tokio::task::spawn_blocking(|| {
            match RuleStore::open(neomind_core::paths::store_path("rules.redb")) {
                Ok(store) => {
                    tracing::info!("Rule store initialized at data/rules.redb");
                    Some(store)
                }
                Err(e) => {
                    tracing::warn!(category = "storage", error = %e, "Failed to open rule store, rules will not be persisted");
                    None
                }
            }
        });

        let agent_store_h = tokio::task::spawn_blocking(
            || match neomind_storage::AgentStore::open(neomind_core::paths::store_path(
                "agents.redb",
            )) {
                Ok(store) => {
                    tracing::info!("AI Agent store initialized at data/agents.redb");
                    store
                }
                Err(e) => {
                    tracing::warn!(category = "storage", error = %e, "Failed to open agent store, using in-memory");
                    neomind_storage::AgentStore::memory().unwrap_or_else(|e| {
                        tracing::error!(category = "storage", error = %e, "Failed to create in-memory agent store");
                        std::process::exit(1);
                    })
                }
            },
        );

        let dashboard_store_h = tokio::task::spawn_blocking(|| {
            match DashboardStore::open(neomind_core::paths::store_path("dashboards.redb")) {
                Ok(store) => store,
                Err(e) => {
                    tracing::warn!(category = "storage", error = %e, "Failed to open dashboard store, falling back to in-memory");
                    DashboardStore::memory().unwrap_or_else(|e| {
                        tracing::error!(category = "storage", error = %e, "Failed to create in-memory dashboard store");
                        std::process::exit(1);
                    })
                }
            }
        });

        let instance_store_h = tokio::task::spawn_blocking(|| {
            match InstanceStore::open(neomind_core::paths::store_path("instances.redb")) {
                Ok(store) => store,
                Err(e) => {
                    tracing::error!(category = "storage", error = %e, "Failed to open instance store");
                    InstanceStore::memory().unwrap_or_else(|e| {
                        tracing::error!(category = "storage", error = %e, "Failed to create in-memory instance store");
                        std::process::exit(1);
                    })
                }
            }
        });

        let session_manager_h = tokio::task::spawn_blocking(|| {
            SessionManager::new().unwrap_or_else(|e| {
                tracing::warn!(category = "storage", error = %e, "Failed to create persistent SessionManager, using in-memory");
                SessionManager::memory()
            })
        });

        let data_dir = std::path::PathBuf::from(
            neomind_core::paths::data_dir()
                .to_string_lossy()
                .to_string(),
        );
        let frontend_component_store_h = tokio::task::spawn_blocking({
            let dir = data_dir.join("frontend-components");
            move || open_frontend_component_store_resilient(dir)
        });

        // ========== Build CORE STATE ==========
        // Create event bus FIRST (needed for adapters to publish events)
        let event_bus = Some(Arc::new(EventBus::new()));

        // Create message manager with persistent storage
        let message_manager = match MessageManager::with_storage(neomind_core::paths::data_dir()) {
            Ok(manager) => {
                tracing::info!("Message store initialized at data/messages.redb");
                Arc::new(manager)
            }
            Err(e) => {
                tracing::warn!(category = "storage", error = %e, "Failed to open message store, using in-memory");
                Arc::new(MessageManager::new())
            }
        };
        // Load persisted channel configurations
        message_manager.load_persisted_channels().await;
        message_manager.register_default_channels().await;

        let core = CoreState::new(event_bus.clone(), message_manager.clone());

        // ========== Build DEVICE STATE ==========
        // Create device registry with persistent storage
        let device_registry = match DeviceRegistry::with_persistence(
            neomind_core::paths::store_path("devices.redb"),
        )
        .await
        {
            Ok(registry) => {
                tracing::info!(
                    "Device registry initialized with persistent storage at data/devices.redb"
                );
                Arc::new(registry)
            }
            Err(e) => {
                tracing::warn!(category = "storage", error = %e, "Failed to open persistent device registry, using in-memory");
                Arc::new(DeviceRegistry::new())
            }
        };

        // Create time series storage — start with an in-memory placeholder and
        // load the persistent database in the background so that a large
        // telemetry.redb does not block server startup.
        let time_series_storage =
            Arc::new(TimeSeriesStorage::memory_deferred().expect("deferred telemetry placeholder"));
        let telemetry_for_bg = time_series_storage.clone();
        let telemetry_path = neomind_core::paths::store_path("telemetry.redb");
        tokio::spawn(async move {
            let open_path = telemetry_path.clone();
            let t = tokio::task::spawn_blocking(move || {
                let start = std::time::Instant::now();
                match TimeSeriesStorage::open(&open_path) {
                    Ok(s) => {
                        tracing::info!(
                            "Time series storage initialized at {:?} in {:.1}s",
                            open_path,
                            start.elapsed().as_secs_f64()
                        );
                        Some(s)
                    }
                    Err(e) => {
                        tracing::warn!(
                            category = "storage",
                            error = %e,
                            "Failed to open telemetry storage at {:?}, keeping in-memory",
                            open_path
                        );
                        None
                    }
                }
            })
            .await
            .expect("telemetry open task panicked");

            if let Some(persistent) = t {
                // NOTE: the drain inside matters as much as the swap — see
                // swap_store_with_drain.
                let inner = persistent.inner_store();

                // Migrate legacy bare device_id keys to unified "device:" prefix format
                // on a blocking pool thread so Tokio worker threads never stall.
                let inner_for_migrate = inner.clone();
                match tokio::task::spawn_blocking(move || {
                    inner_for_migrate.migrate_device_prefix_with_status()
                })
                .await
                {
                    Ok(Ok((_, true))) => {
                        tracing::info!("Time-series key migration skipped (already migrated)");
                    }
                    Ok(Ok((count, false))) => {
                        tracing::info!(
                            "Time-series key migration completed: {} keys migrated",
                            count
                        );
                    }
                    Ok(Err(e)) => {
                        tracing::warn!("Time-series key migration failed: {}", e);
                    }
                    Err(e) => {
                        tracing::warn!("Time-series key migration task failed: {}", e);
                    }
                }

                let swapped = match telemetry_for_bg.swap_store_with_drain(inner.clone()).await {
                    Ok(migrated) if migrated > 0 => {
                        tracing::info!(
                            migrated_points = migrated,
                            "Persistent telemetry storage swapped in (drained placeholder)"
                        );
                        true
                    }
                    Ok(_) => {
                        tracing::info!("Persistent telemetry storage swapped in");
                        true
                    }
                    Err(e) => {
                        tracing::error!(
                            category = "storage",
                            error = %e,
                            "Drain into persistent telemetry failed — swapping anyway; data written before the swap is lost"
                        );
                        telemetry_for_bg.finalize_memory();
                        false
                    }
                };

                let compact_on_startup = std::env::var("NEOMIND_COMPACT_TELEMETRY_ON_STARTUP")
                    .ok()
                    .map(|v| {
                        let t = v.trim().to_ascii_lowercase();
                        matches!(t.as_str(), "1" | "true" | "yes")
                    })
                    .unwrap_or(false);
                if swapped && compact_on_startup {
                    let before_bytes = std::fs::metadata(&telemetry_path)
                        .map(|m| m.len())
                        .unwrap_or(0);
                    match inner.compact().await {
                        Ok(compacted) => {
                            let after_bytes = std::fs::metadata(&telemetry_path)
                                .map(|m| m.len())
                                .unwrap_or(0);
                            tracing::info!(
                                category = "storage",
                                compacted,
                                before_bytes,
                                after_bytes,
                                "Startup telemetry redb compaction finished"
                            );
                        }
                        Err(e) => {
                            tracing::warn!(
                                category = "storage",
                                error = %e,
                                "Startup telemetry redb compaction failed"
                            );
                        }
                    }
                }
            } else {
                // Open failed and memory is final — release waiters, or the
                // agent manager blocks forever on the deferred load.
                telemetry_for_bg.finalize_memory();
            }
        });

        // Create device service
        let event_bus_for_service = (**event_bus
            .as_ref()
            .expect("event_bus initialized during startup"))
        .clone();
        let device_service = Arc::new(DeviceService::new(
            device_registry.clone(),
            event_bus_for_service,
        ));
        device_service
            .set_telemetry_storage(time_series_storage.clone())
            .await;

        // Create device status broadcast channel
        let device_update_tx: tokio::sync::broadcast::Sender<super::state::DeviceStatusUpdate> =
            tokio::sync::broadcast::channel(100).0;

        let devices = DeviceState::new(
            device_registry,
            device_service,
            time_series_storage.clone(),
            device_update_tx,
        );

        // ========== Build EXTENSION STATE ==========
        // Create extension registry with default directories
        // Use NEOMIND_DATA_DIR if set, otherwise use relative path
        // NOTE: Only use data/extensions for consistent behavior
        // Extensions should be installed via frontend upload (.nep packages)
        // Development builds should also output to data/extensions/
        let extensions_dir = if let Ok(data_dir) = std::env::var("NEOMIND_DATA_DIR") {
            std::path::PathBuf::from(data_dir).join("extensions")
        } else {
            crate::server::paths::data_dir().join("extensions")
        };

        let default_ext_dirs = vec![extensions_dir];

        let mut registry_builder = ExtensionRegistry::new();
        for ext_dir in &default_ext_dirs {
            if ext_dir.exists() {
                registry_builder.add_extension_dir(ext_dir.clone());
                tracing::info!("Added extension discovery directory: {:?}", ext_dir);
            }
        }
        // Set event bus on registry for lifecycle events
        if let Some(ref bus) = event_bus {
            registry_builder.set_event_bus(bus.clone());
        }
        let extension_registry = Arc::new(registry_builder);

        // Create extension metrics storage (shares device telemetry.redb)
        let extension_metrics_storage = Arc::new(ExtensionMetricsStorage::with_shared_storage(
            time_series_storage.clone(),
        ));

        // Open extension store (singleton-cached internally)
        let extension_store =
            open_extension_store_resilient(crate::server::paths::extension_store_path());

        // Create the extension state with registry, storage, and persistent store
        let extensions = ExtensionState::new(
            extension_registry.clone(),
            extension_metrics_storage,
            extension_store,
        );

        tracing::info!("Extension state initialized");

        // Set up extension command router so DeviceService can route commands to extensions
        {
            let ext_registry = extension_registry.clone();
            let router: neomind_devices::ExtensionCommandRouterFn = Arc::new(
                move |extension_id: String,
                      device_id: String,
                      command_name: String,
                      params: std::collections::HashMap<String, serde_json::Value>| {
                    let ext_registry = ext_registry.clone();
                    Box::pin(async move {
                        // Flatten params into top-level args so extension handlers can find them directly
                        let mut args_map = serde_json::Map::new();
                        args_map.insert("device_id".into(), serde_json::json!(device_id));
                        for (k, v) in params {
                            args_map.insert(k, v);
                        }
                        let args = serde_json::Value::Object(args_map);
                        ext_registry
                            .execute_command(&extension_id, &command_name, &args)
                            .await
                            .map_err(|e| format!("Extension command failed: {}", e))?;
                        Ok(())
                    })
                },
            );
            devices.service.set_extension_command_router(router).await;
        }

        // ========== Build AUTOMATION STATE ==========
        let rule_engine =
            Arc::new(RuleEngine::new(value_provider.clone()).with_event_bus(event_bus.clone()));

        // Set up capability provider for isolated extensions
        // This allows isolated extensions to invoke capabilities on the host process
        //
        // The SessionManager isn't built yet at this point in `new()`, so we
        // create a late-binding holder that gets populated after `agents`
        // construction below. ChatStreamCapabilityProvider reads from this
        // holder at invocation time.
        let session_manager_holder: crate::capability_providers::SessionManagerHolder =
            Arc::new(tokio::sync::RwLock::new(None));
        let session_push_tx_holder: crate::capability_providers::SessionPushTxHolder =
            Arc::new(tokio::sync::RwLock::new(None));
        // Late-bound clean-slate runtime — filled after AgentStore opens below.
        let clean_slate_holder: crate::server::state::CleanSlateHolder =
            Arc::new(tokio::sync::RwLock::new(None));
        {
            use crate::capability_providers::CompositeCapabilityProvider;
            use neomind_core::extension::CapabilityServices;

            let services = CapabilityServices::new()
                .with_service(
                    neomind_core::extension::keys::DEVICE_SERVICE,
                    devices.service.clone(),
                )
                .with_service(
                    neomind_core::extension::keys::TELEMETRY_STORAGE,
                    devices.telemetry.clone(),
                )
                .with_service(
                    neomind_core::extension::keys::RULE_ENGINE,
                    rule_engine.clone(),
                )
                .with_service(
                    neomind_core::extension::keys::EXTENSION_REGISTRY,
                    extensions.registry.clone(),
                )
                .with_service(
                    neomind_core::extension::keys::EVENT_BUS,
                    event_bus
                        .clone()
                        .unwrap_or_else(|| Arc::new(neomind_core::EventBus::new())),
                )
                .with_service(
                    neomind_core::extension::keys::DATA_DIR,
                    Arc::new(data_dir.clone()),
                )
                .with_service(
                    neomind_core::extension::keys::MESSAGE_MANAGER,
                    core.message_manager.clone(),
                );

            let event_dispatcher = extensions.get_event_dispatcher();
            let composite_provider =
                Arc::new(CompositeCapabilityProvider::with_all_providers_and_push_tx(
                    services,
                    event_bus
                        .clone()
                        .unwrap_or_else(|| Arc::new(neomind_core::EventBus::new())),
                    event_dispatcher,
                    session_manager_holder.clone(),
                    clean_slate_holder.clone(),
                    Some(session_push_tx_holder.clone()),
                ));

            extensions.set_capability_provider(composite_provider).await;
            tracing::info!("Capability provider set for isolated extensions");
        }

        // Wire rule engine to message manager
        rule_engine
            .set_message_manager(core.message_manager.clone())
            .await;
        rule_engine.set_decision_resolver(Arc::new(
            neomind_agent::llm_backends::resolve_shared_decision_runtime,
        ));
        core.message_manager
            .set_decision_resolver(Arc::new(
                neomind_agent::llm_backends::resolve_shared_decision_runtime,
            ))
            .await;

        // Wire rule engine to device service
        let device_service_for_action = devices.service.clone();
        let device_action_executor = Arc::new(DeviceActionExecutor::with_device_service(
            device_service_for_action,
        ));
        rule_engine
            .set_device_action_executor(device_action_executor)
            .await;

        // Wire rule engine to extension registry for extension command execution
        let extension_registry_adapter =
            Arc::new(ExtensionRegistryAdapter::new(extensions.runtime.clone()));
        let extension_action_executor =
            Arc::new(ExtensionActionExecutor::new(extension_registry_adapter));
        rule_engine
            .set_extension_action_executor(extension_action_executor)
            .await;

        // Wire event bus to message manager
        if let Some(ref bus) = event_bus {
            core.message_manager.set_event_bus(bus.clone()).await;
        }

        // Await parallel-opened rule store
        let rule_store = rule_store_h.await.expect("rule_store task panicked");

        // Load rules from store into rule engine
        if let Some(ref store) = rule_store {
            match store.list_all() {
                Ok(rules) => {
                    let rule_count = rules.len();
                    tracing::info!("Loading {} rules from persistent store", rule_count);
                    for rule in rules {
                        if let Err(e) = rule_engine.add_rule(rule.clone()).await {
                            tracing::warn!("Failed to load rule {}: {}", rule.id, e);
                        } else {
                            tracing::debug!("Loaded rule: {} ({})", rule.name, rule.id);
                        }
                    }
                    tracing::info!(
                        "Successfully loaded {} rules from persistent store",
                        rule_count
                    );
                }
                Err(e) => {
                    tracing::warn!(category = "storage", error = %e, "Failed to load rules from store");
                }
            }

            // Clean up execution history older than 30 days to prevent unbounded growth
            match store.cleanup_history(30) {
                Ok(removed) if removed > 0 => {
                    tracing::info!(removed, "Cleaned up old rule execution history (>30 days)");
                }
                Ok(_) => {}
                Err(e) => {
                    tracing::warn!(category = "storage", error = %e, "Failed to clean up rule history");
                }
            }
        }

        // Create automation store
        let automation_store = match SharedAutomationStore::open(neomind_core::paths::store_path(
            "automations.redb",
        ))
        .await
        {
            Ok(store) => {
                tracing::info!("Automation store initialized at data/automations.redb");
                Some(Arc::new(store))
            }
            Err(e) => {
                tracing::warn!(category = "storage", error = %e, "Failed to open automation store, using in-memory");
                match SharedAutomationStore::memory() {
                    Ok(store) => {
                        tracing::info!("Automation store using in-memory storage");
                        Some(Arc::new(store))
                    }
                    Err(e) => {
                        tracing::error!(category = "storage", error = %e, "Failed to create in-memory automation store");
                        None
                    }
                }
            }
        };

        // Create transform engine with extension registry and automation store support
        let transform_engine = {
            let mut engine = TransformEngine::with_extension_registry(extensions.registry.clone());
            // Persistent telemetry history — enables TimeSeriesAggregation
            // over real data (the old in-RAM cache was never populated).
            engine = engine.with_time_series_storage(time_series_storage.clone());
            if let Some(ref store) = automation_store {
                engine = engine.with_automation_store(store.clone());
            }
            Some(Arc::new(engine))
        };
        tracing::info!("Transform engine initialized with extension registry");

        let automation = AutomationState::new(
            value_provider,
            rule_engine,
            rule_store,
            automation_store,
            transform_engine,
        );

        // ========== Build AGENT STATE ==========
        // Await parallel-opened session manager
        let session_manager = session_manager_h
            .await
            .expect("session_manager task panicked");

        // Await parallel-opened agent store
        let agent_store = agent_store_h.await.expect("agent_store task panicked");

        // Initialize system memory store (Markdown-based persistent memory)
        let memory_config = neomind_storage::MemoryConfig::load();
        let system_memory_store = Arc::new(neomind_storage::MarkdownMemoryStore::with_config(
            &memory_config.storage_path,
            memory_config.clone(),
        ));
        if let Err(e) = system_memory_store.init() {
            tracing::warn!(category = "storage", error = %e, "Failed to initialize system memory store");
        }

        let agents = AgentState::new(
            Arc::new(session_manager),
            agent_store,
            system_memory_store,
            clean_slate_holder.clone(),
        );

        // Late-bind SessionManager into the ChatStream capability holder so
        // ChatStream invocations from isolated extensions can resolve it.
        *session_manager_holder.write().await = Some(agents.session_manager.clone());
        *session_push_tx_holder.write().await = Some(agents.session_push_tx.clone());

        // Build clean-slate HostedAiAgentRuntime on the shared agents.redb
        // with production host ports (LLM / telemetry / notify / side-effects /
        // EventBus / VirtualMetricPublisher for ai:{agent}:{field}).
        let mut host_deps = crate::agent_ports::HostAgentDeps::new(
            core.message_manager.clone(),
            devices.telemetry.clone(),
            devices.service.clone(),
            extensions.registry.clone(),
            extensions.metrics_storage.clone(),
        )
        .with_memory_store(agents.system_memory_store.clone())
        .with_session_manager(agents.session_manager.clone());
        if let Some(ref bus) = core.event_bus {
            host_deps = host_deps
                .with_event_bus(bus.clone())
                .with_metric_publisher(Arc::new(
                    crate::automation::metric_publish::VirtualMetricPublisher {
                        event_bus: bus.clone(),
                        time_series: devices.telemetry.clone(),
                        value_provider: automation.value_provider.clone(),
                        rule_engine: automation.rule_engine.clone(),
                    },
                ));
        }
        match crate::ai_agent_runtime::build_hosted_runtime(agents.agent_store.clone(), host_deps) {
            Ok(runtime) => {
                // Defer starting the 1s Cron/Interval scheduler until
                // `start_agent_manager()` runs in server startup after LLM,
                // tools, extensions, broker, and `init_agent_events()` are ready.
                *clean_slate_holder.write().await = Some(runtime);
                tracing::info!(
                    "Clean-slate HostedAiAgentRuntime built (scheduler deferred until startup)"
                );
            }
            Err(e) => {
                tracing::warn!(
                    category = "agent",
                    error = %e,
                    "Failed to build clean-slate HostedAiAgentRuntime — v2 routes unavailable"
                );
            }
        }

        // ========== Build AUTH STATE ==========
        let auth = AuthState {
            api_key_state: Arc::new(ApiKeyAuthState::new()),
            user_state: Arc::new(AuthUserState::new()),
        };

        // ========== Cross-cutting services ==========
        let rate_limit_config = RateLimitConfig::default();
        let rate_limiter = Arc::new(RateLimiter::with_config(rate_limit_config));
        let response_cache = Arc::new(crate::cache::ResponseCache::with_default_ttl());

        let auto_onboard_manager = Arc::new(tokio::sync::RwLock::new(None));

        // ========== GPU info: lazy — populated on first /api/stats request ==========
        let gpu_info: Arc<std::sync::OnceLock<Vec<crate::handlers::stats::GpuInfo>>> =
            Arc::new(std::sync::OnceLock::new());

        // Await parallel-opened stores
        let dashboard_store = dashboard_store_h
            .await
            .expect("dashboard_store task panicked");
        let instance_store = instance_store_h
            .await
            .expect("instance_store task panicked");
        let frontend_component_store = frontend_component_store_h
            .await
            .expect("frontend_component_store task panicked");

        tracing::info!(
            elapsed_ms = t_stores.elapsed().as_millis() as u64,
            "All parallel store opens completed"
        );

        let data_push_telemetry = devices.telemetry.clone();

        // Spawn periodic old message cleanup (every 6 hours)
        {
            let mm = core.message_manager.clone();
            tokio::spawn(async move {
                let mut cleanup_interval =
                    tokio::time::interval(tokio::time::Duration::from_secs(6 * 60 * 60));
                // Consume the immediate first tick: tokio intervals fire at
                // once, which used to trigger a full messages scan during
                // startup (the agent-execution task below does the same).
                cleanup_interval.tick().await;
                loop {
                    cleanup_interval.tick().await;
                    if let Ok(cleaned_msgs) = mm.cleanup_old(30).await
                        && cleaned_msgs > 0
                    {
                        tracing::info!(
                            "Periodic cleanup: removed {} messages older than 30 days",
                            cleaned_msgs
                        );
                    }
                }
            });
        }

        // Spawn periodic old agent-execution cleanup (every 6 hours, >30 days).
        // cleanup_executions exists on the store but was never wired to a
        // scheduler, so execution history (input/output/journal per run) grew
        // agents.redb without bound.
        {
            let agent_store = agents.agent_store.clone();
            tokio::spawn(async move {
                let mut cleanup_interval =
                    tokio::time::interval(tokio::time::Duration::from_secs(6 * 60 * 60));
                // `interval`'s first tick fires immediately — consume it so the
                // server doesn't do a full AGENT_EXECUTIONS_TABLE scan
                // (deserializing every record) during startup, contending with
                // the just-booted server against the very backlog this cleanup
                // exists to clear. First real cleanup is delayed one interval.
                cleanup_interval.tick().await;
                loop {
                    cleanup_interval.tick().await;
                    let cutoff = chrono::Utc::now().timestamp() - 30 * 24 * 60 * 60;
                    match agent_store.cleanup_executions(cutoff).await {
                        Ok(cleaned) => {
                            if cleaned > 0 {
                                tracing::info!(
                                    "Periodic cleanup: removed {} agent executions older than 30 days",
                                    cleaned
                                );
                            }
                        }
                        Err(e) => {
                            tracing::warn!(
                                error = %e,
                                "Periodic agent-execution cleanup failed — execution history may grow unbounded"
                            );
                        }
                    }
                }
            });
        }

        let system_metrics_retention = neomind_storage::SettingsStore::open_default()
            .map(|s| {
                s.get_retention_config()
                    .to_retention_policy()
                    .system_metrics_retention_hours
            })
            .unwrap_or(Some(336));
        let system_metrics = Arc::new(crate::server::system_metrics::SystemMetricsService::new(
            gpu_info.clone(),
            system_metrics_retention,
        ));
        {
            let publisher = core.event_bus.as_ref().map(|bus| {
                Arc::new(crate::automation::metric_publish::VirtualMetricPublisher {
                    event_bus: bus.clone(),
                    time_series: devices.telemetry.clone(),
                    value_provider: automation.value_provider.clone(),
                    rule_engine: automation.rule_engine.clone(),
                })
            });
            system_metrics.clone().spawn_background_loop(
                crate::server::system_metrics::SystemMetricsPublishDeps {
                    device_service: devices.service.clone(),
                    rule_engine: automation.rule_engine.clone(),
                    rule_store: automation.rule_store.clone(),
                    message_manager: core.message_manager.clone(),
                    gpu_info: gpu_info.clone(),
                    publisher,
                    started_at,
                },
            );
        }

        let web_search_config = {
            let store_opt =
                neomind_storage::SettingsStore::open(data_dir.join("settings.redb")).ok();
            if let Some(ref store) = store_opt
                && let Ok(Some(val)) = store.load_systemone_policy()
            {
                match serde_json::from_value::<neomind_core::decision::PolicyRegistrySnapshot>(val)
                {
                    Ok(snapshot) => {
                        neomind_core::decision::restore_global_policy_from_storage(&snapshot);
                        tracing::info!(
                            global_enabled =
                                neomind_core::decision::is_systemone_globally_enabled(),
                            runtime_detached = snapshot.runtime_detached,
                            pillar_overrides = snapshot.pillars.len(),
                            "Restored persisted System One runtime policy from settings.redb"
                        );
                    }
                    Err(e) => {
                        tracing::warn!(
                            error = %e,
                            "Ignoring invalid persisted System One policy in settings.redb"
                        );
                    }
                }
            }
            let cfg = store_opt
                .and_then(|s| s.load_web_search_config().ok().flatten())
                .unwrap_or_else(neomind_storage::WebSearchConfig::from_env_or_default);
            Arc::new(std::sync::RwLock::new(cfg))
        };

        let state = Self {
            core,
            devices,
            extensions,
            automation,
            agents,
            auth,
            response_cache,
            rate_limiter,
            auto_onboard_manager,
            dashboard_store,
            instance_store,
            frontend_component_store,
            started_at,
            gpu_info,
            system_metrics,
            agent_events_initialized: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            rule_engine_events_initialized: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            suppress_extension_lifecycle_triggers: Arc::new(std::sync::atomic::AtomicBool::new(
                false,
            )),
            extension_event_subscription_initialized: Arc::new(std::sync::atomic::AtomicBool::new(
                false,
            )),
            extension_event_subscription_service: Arc::new(tokio::sync::Mutex::new(None)),
            telemetry_query_semaphore: Arc::new(tokio::sync::Semaphore::new(16)),
            data_dir,
            data_push: {
                let push_manager = match PushManager::new_with_telemetry(
                    neomind_core::paths::data_dir().as_path(),
                    event_bus.clone(),
                    data_push_telemetry,
                ) {
                    Ok(m) => {
                        tracing::info!("Data push manager initialized");
                        Some(m)
                    }
                    Err(e) => {
                        tracing::warn!(category = "storage", error = %e, "Failed to initialize data push manager");
                        None
                    }
                };
                Arc::new(tokio::sync::RwLock::new(push_manager))
            },
            #[cfg(feature = "embedded-broker")]
            broker_restart_lock: Arc::new(tokio::sync::Mutex::new(())),
            #[cfg(feature = "embedded-broker")]
            credential_cache: Arc::new(std::sync::RwLock::new(CredentialCache::default())),
            internal_proxy_secret: Arc::new(generate_internal_proxy_secret()),
            im_router: Arc::new(tokio::sync::RwLock::new(None)),
            upgrade: Arc::new(crate::upgrade::service::UpgradeState::new()),
            web_search_config,
            shutdown_token: tokio_util::sync::CancellationToken::new(),
        };
        if tokio::runtime::Handle::try_current().is_ok() {
            crate::handlers::sessions::spawn_background_task_coordinator(state.clone());
        }
        state
    }

    /// Create a new server state for testing.
    ///
    /// This creates a minimal ServerState with all in-memory storage,
    /// suitable for parallel test execution without shared state.
    ///
    /// # Test Isolation
    /// Each call creates a completely isolated instance with:
    /// - In-memory user storage (no database)
    /// - In-memory device registry
    /// - In-memory time-series storage
    /// - In-memory session manager
    ///
    /// A private, freshly-pruned directory for a test state's markdown memory.
    ///
    /// Unique per call — the states are meant to be isolated, and a fixed path
    /// meant every one of them shared a single directory — and pruned of older
    /// siblings, so a run does not leave one behind for ever.
    #[cfg(any(test, feature = "testing"))]
    fn fresh_test_memory_dir() -> std::path::PathBuf {
        const PREFIX: &str = "neomind-test-memory-";
        // Pruning by age rather than relying on a cleanup that runs at drop:
        // a killed test process never reaches it.
        if let Ok(entries) = std::fs::read_dir(std::env::temp_dir()) {
            let now = std::time::SystemTime::now();
            for entry in entries.flatten() {
                let name = entry.file_name();
                let Some(name) = name.to_str() else { continue };
                if !name.starts_with(PREFIX) {
                    continue;
                }
                let Ok(meta) = entry.metadata() else { continue };
                let Ok(modified) = meta.modified() else {
                    continue;
                };
                if now
                    .duration_since(modified)
                    .map(|age| age > std::time::Duration::from_secs(3600))
                    .unwrap_or(false)
                {
                    let path = entry.path();
                    let _ = if meta.is_dir() {
                        std::fs::remove_dir_all(&path)
                    } else {
                        std::fs::remove_file(&path)
                    };
                }
            }
        }
        std::env::temp_dir().join(format!("{PREFIX}{}", uuid::Uuid::new_v4()))
    }

    /// - Fresh event bus and message manager
    /// - No API key generation
    #[cfg(any(test, feature = "testing"))]
    pub async fn new_for_testing() -> Self {
        Self::new_for_testing_with_task_manager(Arc::new(
            neomind_agent::toolkit::shell::SessionTaskManager::new(),
        ))
        .await
    }

    #[cfg(any(test, feature = "testing"))]
    pub async fn new_for_testing_with_task_manager(
        task_manager: Arc<neomind_agent::toolkit::shell::SessionTaskManager>,
    ) -> Self {
        let started_at = chrono::Utc::now().timestamp();

        // Create unified value provider
        let value_provider = Arc::new(UnifiedValueProvider::new());

        // ========== Build CORE STATE ==========
        let event_bus = Some(Arc::new(EventBus::new()));

        // In-memory message manager
        let message_manager = Arc::new(MessageManager::new());
        message_manager.register_default_channels().await;

        let core = CoreState::new(event_bus.clone(), message_manager.clone());

        // ========== Build DEVICE STATE ==========
        // In-memory device registry
        let device_registry = Arc::new(DeviceRegistry::new());
        let time_series_storage = Arc::new(TimeSeriesStorage::memory().unwrap());

        let event_bus_for_service = (**event_bus.as_ref().unwrap()).clone();
        let device_service = Arc::new(DeviceService::new(
            device_registry.clone(),
            event_bus_for_service,
        ));
        device_service
            .set_telemetry_storage(time_series_storage.clone())
            .await;

        let device_update_tx: tokio::sync::broadcast::Sender<super::state::DeviceStatusUpdate> =
            tokio::sync::broadcast::channel(100).0;

        let devices = DeviceState::new(
            device_registry,
            device_service,
            time_series_storage.clone(),
            device_update_tx,
        );

        // ========== Build EXTENSION STATE ==========
        let mut registry = ExtensionRegistry::new();
        if let Some(ref bus) = event_bus {
            registry.set_event_bus(bus.clone());
        }
        let extension_registry = Arc::new(registry);
        let extension_metrics_storage = Arc::new(ExtensionMetricsStorage::with_shared_storage(
            time_series_storage.clone(),
        ));
        let extension_store = ExtensionStore::open(":memory:")
            .expect("Failed to open in-memory extension store for testing");
        let extensions = ExtensionState::new(
            extension_registry,
            extension_metrics_storage,
            extension_store,
        );

        // ========== Build AUTOMATION STATE ==========
        let rule_engine =
            Arc::new(RuleEngine::new(value_provider.clone()).with_event_bus(event_bus.clone()));
        rule_engine
            .set_message_manager(core.message_manager.clone())
            .await;
        rule_engine.set_decision_resolver(Arc::new(
            neomind_agent::llm_backends::resolve_shared_decision_runtime,
        ));
        core.message_manager
            .set_decision_resolver(Arc::new(
                neomind_agent::llm_backends::resolve_shared_decision_runtime,
            ))
            .await;

        let device_service_for_action = devices.service.clone();
        let device_action_executor = Arc::new(DeviceActionExecutor::with_device_service(
            device_service_for_action,
        ));
        rule_engine
            .set_device_action_executor(device_action_executor)
            .await;

        let extension_registry_adapter =
            Arc::new(ExtensionRegistryAdapter::new(extensions.runtime.clone()));
        let extension_action_executor =
            Arc::new(ExtensionActionExecutor::new(extension_registry_adapter));
        rule_engine
            .set_extension_action_executor(extension_action_executor)
            .await;

        if let Some(ref bus) = event_bus {
            core.message_manager.set_event_bus(bus.clone()).await;
        }

        // In-memory stores
        let automation_store = Some(Arc::new(SharedAutomationStore::memory().unwrap()));
        let transform_engine = Some(Arc::new(TransformEngine::with_extension_registry(
            extensions.registry.clone(),
        )));
        let automation = AutomationState::new(
            value_provider,
            rule_engine,
            None, // rule_store - skip for tests
            automation_store,
            transform_engine,
        );

        // ========== Build AGENT STATE ==========
        let session_manager = Arc::new(SessionManager::memory_with_task_manager(task_manager));
        let agent_store = neomind_storage::AgentStore::memory().unwrap();
        let system_memory_store = Arc::new(neomind_storage::MarkdownMemoryStore::with_config(
            Self::fresh_test_memory_dir(),
            neomind_storage::MemoryConfig::default(),
        ));

        // Same clean-slate host as production: event/invoke/CRUD tests need
        // `require_clean_slate()` after M3 deleted AiAgentManager.
        let clean_slate_holder: crate::server::state::CleanSlateHolder =
            Arc::new(tokio::sync::RwLock::new(None));
        let mut host_deps = crate::agent_ports::HostAgentDeps::new(
            core.message_manager.clone(),
            devices.telemetry.clone(),
            devices.service.clone(),
            extensions.registry.clone(),
            extensions.metrics_storage.clone(),
        )
        .with_memory_store(system_memory_store.clone())
        .with_session_manager(session_manager.clone());
        if let Some(ref bus) = core.event_bus {
            host_deps = host_deps
                .with_event_bus(bus.clone())
                .with_metric_publisher(Arc::new(
                    crate::automation::metric_publish::VirtualMetricPublisher {
                        event_bus: bus.clone(),
                        time_series: devices.telemetry.clone(),
                        value_provider: automation.value_provider.clone(),
                        rule_engine: automation.rule_engine.clone(),
                    },
                ));
        }
        match crate::ai_agent_runtime::build_hosted_runtime(agent_store.clone(), host_deps) {
            Ok(runtime) => {
                *clean_slate_holder.write().await = Some(runtime);
            }
            Err(e) => {
                tracing::warn!(
                    error = %e,
                    "Clean-slate runtime unavailable in test state — event/invoke tests will fail"
                );
            }
        }

        let agents = AgentState::new(
            session_manager,
            agent_store,
            system_memory_store,
            clean_slate_holder,
        );

        // ========== Build AUTH STATE ==========
        // Use in-memory storage for tests - no API key generation
        let auth = AuthState {
            api_key_state: Arc::new(crate::auth::AuthState::new_for_testing()),
            user_state: Arc::new(AuthUserState::new_with_memory_store()),
        };

        // ========== Cross-cutting services ==========
        let rate_limiter = Arc::new(RateLimiter::with_config(RateLimitConfig::default()));
        let response_cache = Arc::new(crate::cache::ResponseCache::with_default_ttl());
        let auto_onboard_manager = Arc::new(tokio::sync::RwLock::new(None));
        let dashboard_store = DashboardStore::memory().unwrap();
        let instance_store = InstanceStore::memory().unwrap();
        let frontend_component_store = FrontendComponentStore::open(
            std::env::temp_dir().join(format!("neomind-test-fc-{}", uuid::Uuid::new_v4())),
        )
        .expect("Failed to create test frontend component store");

        // Empty GPU info for testing
        let gpu_info = Arc::new(std::sync::OnceLock::from(vec![]));
        let system_metrics = Arc::new(crate::server::system_metrics::SystemMetricsService::new(
            gpu_info.clone(),
            Some(0),
        ));
        let data_push_telemetry = time_series_storage.clone();

        Self {
            core,
            devices,
            extensions,
            automation,
            agents,
            auth,
            response_cache,
            rate_limiter,
            auto_onboard_manager,
            dashboard_store,
            instance_store,
            frontend_component_store,
            started_at,
            gpu_info,
            system_metrics,
            agent_events_initialized: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            rule_engine_events_initialized: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            suppress_extension_lifecycle_triggers: Arc::new(std::sync::atomic::AtomicBool::new(
                false,
            )),
            extension_event_subscription_initialized: Arc::new(std::sync::atomic::AtomicBool::new(
                false,
            )),
            extension_event_subscription_service: Arc::new(tokio::sync::Mutex::new(None)),
            telemetry_query_semaphore: Arc::new(tokio::sync::Semaphore::new(16)),
            data_dir: neomind_core::paths::data_dir(),
            data_push: {
                let push_manager = PushManager::memory_with_telemetry(data_push_telemetry).ok();
                Arc::new(tokio::sync::RwLock::new(push_manager))
            },
            #[cfg(feature = "embedded-broker")]
            broker_restart_lock: Arc::new(tokio::sync::Mutex::new(())),
            #[cfg(feature = "embedded-broker")]
            credential_cache: Arc::new(std::sync::RwLock::new(CredentialCache::default())),
            internal_proxy_secret: Arc::new(generate_internal_proxy_secret()),
            im_router: Arc::new(tokio::sync::RwLock::new(None)),
            upgrade: Arc::new(crate::upgrade::service::UpgradeState::new()),
            web_search_config: Arc::new(std::sync::RwLock::new(
                neomind_storage::WebSearchConfig::default(),
            )),
            shutdown_token: tokio_util::sync::CancellationToken::new(),
        }
    }

    /// Initialize device type storage.
    pub async fn init_device_storage(&self) {
        if let Err(e) = tokio::fs::create_dir_all("data").await {
            tracing::error!(category = "storage", error = %e, "Failed to create data directory");
        }

        // Device registry storage is initialized automatically on first use
        tracing::info!(category = "storage", "Data directory created/verified");

        // Seed built-in device type templates via the registry's OWN storage
        // handle (same store the cache reads from), so the subsequent reload
        // is guaranteed to see the seed — no cross-handle visibility race.
        match self.devices.registry.seed_builtin_templates().await {
            Ok(seeded) => {
                if seeded > 0 {
                    tracing::info!(
                        category = "storage",
                        seeded,
                        "Seeded built-in device type templates"
                    );
                }
            }
            Err(e) => {
                tracing::warn!(category = "storage", error = %e, "Failed to seed built-in templates");
            }
        }

        // Reload the in-memory registry cache so freshly-seeded builtin
        // templates (NE101/NE301) become visible. `with_persistence()` loaded
        // the cache at `ServerState::new` before this seed ran; on a fresh
        // boot that cache is empty and without a reload, storage has the
        // templates but the cache stays empty — device registration then
        // fails with "Device type template '...' not found".
        if let Err(e) = self.devices.registry.load_from_storage().await {
            tracing::warn!(
                category = "storage",
                error = %e,
                "Failed to reload device registry cache after builtin seed"
            );
        }
    }

    /// Start enabled data push targets from persistent storage.
    ///
    /// Must be called after the event bus is initialized.
    pub async fn init_data_push_targets(&self) {
        let push_manager = self.data_push.read().await;
        if let Some(manager) = push_manager.as_ref() {
            match manager.start_enabled_targets().await {
                Ok(()) => {
                    tracing::info!(category = "data_push", "Enabled push targets started");
                }
                Err(e) => {
                    tracing::warn!(category = "data_push", error = %e, "Failed to start enabled push targets");
                }
            }
        }
    }

    /// Initialize extensions from persistent storage.
    ///
    /// This loads all extensions marked with `auto_start=true` from the extension store.
    /// Must be called after the server is fully initialized.
    pub async fn init_extensions(&self) {
        match self.extensions.load_from_storage().await {
            Ok(count) => {
                if count > 0 {
                    tracing::info!(
                        category = "extensions",
                        loaded = count,
                        "Loaded extensions from storage"
                    );
                }
            }
            Err(e) => {
                tracing::warn!(
                    category = "extensions",
                    error = %e,
                    "Failed to load extensions from storage (continuing without stored extensions)"
                );
            }
        }

        // Spawn background task to sync extension packages
        // This doesn't block server startup
        //
        // Path strategy:
        // - install_dir: $NEOMIND_DATA_DIR/extensions/ (where extensions are unpacked)
        // - nep_cache_dir: $NEOMIND_DATA_DIR/extensions (sync_nep_cache scans both
        //   this dir and its packages/ subdir, matching the manual trigger)
        //
        // This ensures all extension data is in the app data directory, avoiding
        // path inconsistencies between development and production modes.
        let data_dir = neomind_core::paths::data_dir()
            .to_string_lossy()
            .to_string();
        let install_dir = std::path::PathBuf::from(data_dir.clone()).join("extensions");
        let nep_cache_dir = std::path::PathBuf::from(data_dir).join("extensions");

        tracing::info!(
            install_dir = %install_dir.display(),
            nep_cache_dir = %nep_cache_dir.display(),
            "Extension sync paths configured"
        );

        let state_for_sync = self.clone();
        tokio::spawn(async move {
            use crate::server::ExtensionInstallService;

            let install_service = ExtensionInstallService::new(install_dir, nep_cache_dir);

            match install_service.sync_nep_cache().await {
                Ok(report) => {
                    if report.scanned > 0 {
                        tracing::info!(
                            category = "extensions",
                            scanned = report.scanned,
                            installed = report.installed,
                            upgraded = report.upgraded,
                            skipped = report.skipped,
                            "Extension cache sync completed"
                        );
                    }
                    // Register whatever actually landed on disk (the sync used
                    // to stop here, reporting counts while loading nothing).
                    for pkg in &report.installed_packages {
                        if let Err(e) = crate::handlers::extensions::register_installed_package(
                            &state_for_sync,
                            pkg,
                        )
                        .await
                        {
                            tracing::warn!(
                                category = "extensions",
                                extension_id = %pkg.extension_id,
                                error = %e,
                                "Failed to register synced extension (installed on disk only)"
                            );
                        }
                    }
                }
                Err(e) => {
                    tracing::warn!(
                        category = "extensions",
                        error = %e,
                        "Failed to sync extension packages from cache directory"
                    );
                }
            }
        });
    }

    /// Initialize LLM backend using the unified config loader.
    /// Falls back to LlmBackendInstanceManager if no config file is found.
    /// Only sets the default backend for NEW sessions.
    pub async fn init_llm(&self) {
        // Priority: DB active instance FIRST, config file as fallback. The
        // instance manager reflects the user's latest explicit activation
        // (incl. the builtin model); a config-file entry is a static
        // deployment default. File-over-DB used to resurrect a stale
        // config.toml backend after restart on upgraded installs — the user
        // activates builtin, restarts, and every new session silently routes
        // back to the dead endpoint the TOML names (observed on a real
        // 0.9.4→0.9.19 Jetson upgrade).
        match self
            .agents
            .session_manager
            .configure_llm_from_instance_manager()
            .await
        {
            Ok(_) => {
                tracing::info!(
                    category = "ai",
                    "Configured LLM backend successfully from instance manager (active instance)"
                );
            }
            Err(e) => {
                // No active instance in the DB — fall back to the config file.
                if let Some(backend) = crate::config::load_llm_config() {
                    self.agents
                        .session_manager
                        .set_default_llm_backend(backend)
                        .await;
                    tracing::info!(
                        category = "ai",
                        prior_error = %e,
                        "Configured default LLM backend from config file (no active DB instance)"
                    );
                    return;
                }
                tracing::warn!(category = "ai", error = %e, "No LLM backend configured. Set up via Web UI or create config.toml");
            }
        }
    }

    /// Start the embedded MQTT broker early so it's ready for connections.
    /// Called before extension loading so devices can connect sooner.
    /// The internal MQTT adapter is created later in `init_device_adapters`.
    #[cfg(feature = "embedded-broker")]
    pub async fn start_embedded_broker(&self) {
        use crate::config::{get_embedded_broker_config, open_settings_store};
        use std::sync::Arc;

        let broker_config = get_embedded_broker_config();
        let port = broker_config.port;

        // Always ensure system credential exists.
        if let Ok(store) = open_settings_store()
            && let Ok(None) = store.get_system_mqtt_credential()
        {
            let system_password = uuid::Uuid::new_v4().to_string().replace("-", "");

            if let Err(e) = store.set_system_mqtt_credential(&system_password) {
                tracing::error!("Failed to set system MQTT credential: {}", e);
            } else {
                tracing::info!("Generated system MQTT credential for internal broker");
            }
        }

        // Populate credential cache from redb (one-time load)
        if let Ok(store) = open_settings_store() {
            match CredentialCache::load_from_store(&store) {
                Ok(cache) => {
                    *self
                        .credential_cache
                        .write()
                        .unwrap_or_else(|e| e.into_inner()) = cache;
                }
                Err(e) => tracing::error!("Failed to load credential cache: {}", e),
            }
        }

        // Credential validator closure: validates username/password against in-memory cache.
        // No redb access on the hot path — only bcrypt verification.
        let cache = self.credential_cache.clone();
        let credential_validator: CredentialValidator =
            Arc::new(move |username: &str, password: &str| {
                let cache = cache.read().unwrap_or_else(|e| e.into_inner());

                // System credential check (plaintext comparison)
                if username == "__neomind_internal__" {
                    if let Some(ref system_pass) = cache.system_password {
                        return password == system_pass;
                    }
                    tracing::warn!("Credential validator: no system credential in cache");
                    return false;
                }

                // User credential check (bcrypt, no redb)
                if let Some(hash) = cache.users.get(username) {
                    let result = bcrypt::verify(password, hash).unwrap_or(false);
                    return result;
                }

                tracing::debug!(
                    "Credential validator: user '{}' not found in cache",
                    username
                );
                false
            });

        let broker = EmbeddedBroker::new(broker_config.clone(), credential_validator);
        // Wire up transport-level presence events (DeviceTransportOnline/Offline)
        // so connected-but-idle devices no longer display as "Never Connected".
        if let Some(bus) = self.core.event_bus.as_ref() {
            broker.set_event_bus(bus.clone());
        }
        // Wire up topic resolver so the broker can learn the mapping from
        // MQTT client_id to NeoMind device_id by observing publish topics.
        if let Some(resolver) = self.build_topic_resolver() {
            broker.set_topic_resolver(resolver);
        }

        match broker.start().await {
            Ok(_) => {
                tracing::info!(
                    "Embedded MQTT broker started on :{} (auth_enabled read dynamically)",
                    port,
                );
            }
            Err(e) => {
                tracing::error!("Failed to start embedded broker: {}", e);
                tracing::warn!("Device management may not work properly");
            }
        }

        *self
            .devices
            .embedded_broker
            .write()
            .unwrap_or_else(|e| e.into_inner()) = Some(Arc::new(broker));
    }

    /// Initialize MQTT adapter for device communication.
    /// Creates and starts a real MQTT client that connects to the embedded broker.
    /// Initialize all built-in device adapters (MQTT, Webhook).
    ///
    /// Starts the device service, creates adapter instances, and registers
    /// them with the DeviceService.
    pub async fn init_device_adapters(&self) {
        use crate::config::get_embedded_broker_config;
        use neomind_devices::adapter::DeviceAdapter;
        use neomind_devices::adapters::{create_adapter, mqtt::MqttAdapterConfig};

        // Start device service to listen for EventBus events
        self.devices.service.start().await;

        // Create and register the internal MQTT adapter.
        // When auth is enabled, system credentials are needed for the handler.
        // When auth is disabled, providing credentials is harmless since
        // rumqttd accepts connections with or without login.
        let broker_config = get_embedded_broker_config();
        let (adapter_username, adapter_password) = {
            #[cfg(feature = "embedded-broker")]
            {
                let cache = self
                    .credential_cache
                    .read()
                    .unwrap_or_else(|e| e.into_inner());
                if let Some(ref pass) = cache.system_password {
                    tracing::debug!("Internal MQTT adapter: using system credential from cache");
                    (Some("__neomind_internal__".to_string()), Some(pass.clone()))
                } else {
                    tracing::warn!(
                        "Internal MQTT adapter: no system credential in cache, connecting without auth"
                    );
                    (None, None)
                }
            }
            #[cfg(not(feature = "embedded-broker"))]
            {
                (None, None)
            }
        };

        let mqtt_config = MqttAdapterConfig {
            name: "internal-mqtt".to_string(),
            mqtt: neomind_devices::mqtt::MqttConfig {
                broker: "127.0.0.1".to_string(), // Use IPv4 literal to avoid IPv6 resolution on Windows
                port: broker_config.port,        // Dynamic port from config
                client_id: Some("neomind-internal".to_string()),
                username: adapter_username,
                password: adapter_password,
                tls: broker_config.tls_enabled, // Use TLS setting from config
                ca_cert: broker_config.tls_ca_path.clone(),
                // One-way TLS: client only needs CA to verify server, no client cert/key
                client_cert: None,
                client_key: None,
                keep_alive: 60,
                clean_session: true,
                qos: 1,
                topic_prefix: "device".to_string(),
                command_topic: "downlink".to_string(),
            },
            subscribe_topics: vec!["#".to_string()], // Subscribe to ALL topics for auto-discovery
            discovery_topic: Some("device/+/+/uplink".to_string()),
            discovery_prefix: "device".to_string(),
            auto_discovery: true,
            device_id_field: broker_config.device_id_field.clone(),
            storage_dir: Some(
                neomind_core::paths::data_dir()
                    .to_string_lossy()
                    .to_string(),
            ),
        };

        // Create the MQTT adapter
        let Some(event_bus) = self.core.event_bus.as_ref() else {
            tracing::error!("EventBus not initialized, cannot create MQTT adapter");
            return;
        };

        let mqtt_config_value = match serde_json::to_value(mqtt_config) {
            Ok(v) => v,
            Err(e) => {
                tracing::error!("Failed to serialize MQTT config: {}", e);
                return;
            }
        };

        let mqtt_adapter_result: AdapterResult<Arc<dyn DeviceAdapter>> =
            { create_adapter("mqtt", &mqtt_config_value, event_bus) };

        match mqtt_adapter_result {
            Ok(mqtt_adapter) => {
                // Set telemetry storage for the MQTT adapter so it can write metrics
                mqtt_adapter.set_telemetry_storage(self.devices.telemetry.clone());

                // Try to set the shared device registry on the MQTT adapter
                // This allows the adapter to look up devices by custom telemetry topics
                if let Some(mqtt) = mqtt_adapter
                    .as_any()
                    .downcast_ref::<neomind_devices::adapters::mqtt::MqttAdapter>()
                {
                    mqtt.set_shared_device_registry(self.devices.service.get_registry())
                        .await;
                    mqtt.set_data_dir(self.data_dir.clone());
                }

                // Register adapter with device service
                self.devices
                    .service
                    .register_adapter("internal-mqtt".to_string(), mqtt_adapter.clone())
                    .await;

                // Start the adapter
                match mqtt_adapter.start().await {
                    Err(e) => {
                        tracing::warn!("Failed to start MQTT adapter: {}", e);
                    }
                    _ => {
                        tracing::info!("MQTT adapter started successfully");
                    }
                }
            }
            Err(e) => {
                tracing::error!("Failed to create MQTT adapter: {}", e);
            }
        }

        tracing::info!("Device adapters managed directly via DeviceService");

        // Create and register the webhook adapter
        {
            use neomind_devices::adapters::{create_adapter, webhook::WebhookAdapterConfig};

            let webhook_config = WebhookAdapterConfig::new("internal-webhook");
            let webhook_config_value = serde_json::to_value(&webhook_config)
                .unwrap_or_else(|_| serde_json::json!({ "name": "internal-webhook" }));

            let event_bus = match self.core.event_bus.as_ref() {
                Some(bus) => bus,
                None => {
                    tracing::error!("EventBus not initialized, cannot create webhook adapter");
                    return;
                }
            };

            match create_adapter("webhook", &webhook_config_value, event_bus) {
                Ok(adapter) => {
                    adapter.set_telemetry_storage(self.devices.telemetry.clone());

                    // Set shared device registry so token verification and device lookup work
                    if let Some(whk) = adapter
                        .as_any()
                        .downcast_ref::<neomind_devices::adapters::webhook::WebhookAdapter>(
                    ) {
                        whk.set_shared_device_registry(self.devices.service.get_registry())
                            .await;
                        whk.set_data_dir(self.data_dir.clone());
                    }

                    self.devices
                        .service
                        .register_adapter("internal-webhook".to_string(), adapter.clone())
                        .await;
                    match adapter.start().await {
                        Err(e) => {
                            tracing::warn!("Failed to start webhook adapter: {}", e);
                        }
                        _ => {
                            tracing::info!("Webhook adapter started successfully");
                        }
                    }
                }
                Err(e) => {
                    tracing::error!("Failed to create webhook adapter: {}", e);
                }
            }
        }

        // Load and reconnect external MQTT brokers
        self.reconnect_external_mqtt_brokers().await;
    }

    /// Reconnect to all enabled external MQTT brokers on startup
    async fn reconnect_external_mqtt_brokers(&self) {
        use crate::handlers::mqtt::brokers::{ExternalBrokerContext, create_and_connect_broker};

        let store = match crate::config::open_settings_store() {
            Ok(s) => s,
            Err(e) => {
                tracing::warn!(
                    "Failed to open settings store for external broker reconnection: {}",
                    e
                );
                return;
            }
        };

        let brokers = match store.load_all_external_brokers() {
            Ok(b) => b,
            Err(e) => {
                tracing::warn!("Failed to load external brokers: {}", e);
                return;
            }
        };

        if brokers.is_empty() {
            tracing::info!("No external MQTT brokers configured");
            return;
        }

        tracing::info!(
            "Found {} external MQTT broker(s), attempting to reconnect...",
            brokers.len()
        );

        let Some(event_bus) = self.core.event_bus.as_ref() else {
            tracing::warn!("EventBus not initialized, cannot reconnect external brokers");
            return;
        };

        let context = ExternalBrokerContext {
            device_service: self.devices.service.clone(),
            event_bus: event_bus.clone(),
        };

        for broker in brokers {
            // Skip disabled brokers
            if !broker.enabled {
                tracing::info!("Skipping disabled external broker: {}", broker.id);
                continue;
            }

            tracing::info!(
                "Reconnecting to external broker: {} ({})",
                broker.id,
                broker.name
            );

            // Use the broker connection logic
            match create_and_connect_broker(&broker, &context).await {
                Ok(connected) => {
                    if connected {
                        tracing::info!(
                            "Successfully reconnected to external broker: {}",
                            broker.id
                        );
                    } else {
                        tracing::warn!(
                            "External broker reconnection attempted but failed: {}",
                            broker.id
                        );
                    }
                }
                Err(e) => {
                    tracing::warn!("Failed to reconnect external broker {}: {}", broker.id, e);
                }
            }
        }
    }

    /// Initialize tool registry with CLI-first design.
    /// Domain tools (device, agent, rule, message, etc.) are handled via `neomind` CLI
    /// commands through the shell tool. Built-in skills guide the LLM on CLI usage.
    pub async fn init_tools(&self) {
        use neomind_agent::toolkit::ToolRegistryBuilder;
        use std::sync::Arc;

        let mut registry = ToolRegistryBuilder::new()
            // Extension registry for scanning extension-provided tools
            .with_extension_registry(self.extensions.registry.clone())
            // Shell tool — CLI-first: domain operations via `neomind` commands
            .with_shell_tool(Some(neomind_agent::toolkit::ShellConfig {
                enabled: true,
                timeout_secs: neomind_agent::toolkit::timeouts::shell_default().as_secs(),
                max_output_chars: 10000,
            }))
            // Direct extension tools: gated by NEOMIND_EXTENSION_DIRECT_TOOLS
            // (CLI-only candidate skips registration; invoke stays on CLI).
            .with_extensions_scanned()
            .await
            .build();

        // Register standalone tools that don't map to CLI commands
        // Skill tool — manages skill CRUD (not CLI-replaceable). Skipped in
        // the eval-only no-skill comparison mode (see skills::disabled_by_env).
        if !neomind_agent::skills::disabled_by_env() {
            let skill_registry = self.agents.session_manager.skill_registry();
            {
                let sync_state = self.clone();
                let tool = neomind_agent::toolkit::skill_tool::SkillTool::with_data_dir(
                    skill_registry.clone(),
                    self.data_dir.clone(),
                )
                .with_on_delete(Arc::new(move || {
                    let st = sync_state.clone();
                    Box::pin(async move {
                        st.sync_all_extension_skills().await;
                    })
                }));
                registry.register(Arc::new(tool));
            }
        }

        // Web search tool — configured provider or keyless fallback
        registry.register(Arc::new(
            neomind_agent::toolkit::WebSearchTool::with_shared_config(
                self.web_search_config.clone(),
            ),
        ));
        // Web fetch tool — retrieves URL content
        registry.register(Arc::new(neomind_agent::toolkit::WebFetchTool::new()));
        // File read tool — line-numbered reads + freshness snapshots
        registry.register(Arc::new(neomind_agent::toolkit::FileReadTool::new(
            self.data_dir.clone(),
        )));
        // File write tool — creates/overwrites files in data/
        registry.register(Arc::new(neomind_agent::toolkit::FileWriteTool::new(
            self.data_dir.clone(),
        )));
        // File edit tool — precise string replacement in files
        registry.register(Arc::new(neomind_agent::toolkit::FileEditTool::new(
            self.data_dir.clone(),
        )));

        // Keep the builtin tool registered; candidates are resolved per call so
        // adding/removing a VLM after startup needs no registry rebuild.
        match neomind_agent::llm_backends::get_instance_manager() {
            Ok(llm_manager) => {
                registry.register(Arc::new(neomind_agent::toolkit::VisionTool::new(
                    neomind_agent::toolkit::VisionConfig::default(),
                    llm_manager,
                )));
                tracing::info!(
                    category = "ai",
                    "Vision tool registered (dynamic VLM resolution)"
                );
            }
            _ => {
                tracing::debug!(
                    category = "ai",
                    "Vision tool skipped: LLM instance manager not available"
                );
            }
        }

        // Image edit tool — crop, draw, blur. No VLM capability gate:
        // works on any deployment (pure image manipulation, no model needed).
        registry.register(Arc::new(neomind_agent::toolkit::ImageEditTool::new(
            self.data_dir.clone(),
        )));
        tracing::info!(category = "ai", "Image edit tool registered");

        // Memory tool — persistent memory across sessions
        // Uses per-execution handle swapping for concurrency safety
        {
            let memory_store = tokio::sync::RwLock::new((*self.agents.system_memory_store).clone());
            let memory_tool = neomind_agent::toolkit::MemoryTool::with_session_handle(
                std::sync::Arc::new(memory_store),
                self.agents.memory_session_handle.clone(),
            );
            registry.register(Arc::new(memory_tool));
        }

        let tool_registry = Arc::new(registry);
        self.agents
            .session_manager
            .set_tool_registry(tool_registry.clone())
            .await;

        tracing::info!(
            category = "ai",
            direct_extension_tools =
                neomind_agent::toolkit::extension_tools::extension_direct_tools_for_llm(),
            "Tool registry initialized with {} tools (CLI-first + optional extension tools + meta)",
            tool_registry.len()
        );
    }

    /// Refresh extension tools in the tool registry.
    ///
    /// Should be called after extensions are loaded (`init_extensions`) to ensure
    /// extension-provided tools are available to chat sessions and agents.
    /// The initial `init_tools()` runs before extensions are loaded, so this
    /// rescans the extension registry and updates the cached tool registry.
    pub async fn refresh_extension_tools(&self) {
        use neomind_agent::toolkit::ToolRegistryBuilder;
        use std::sync::Arc;

        // Rebuild the registry with extensions now loaded
        let mut registry = ToolRegistryBuilder::new()
            .with_extension_registry(self.extensions.registry.clone())
            .with_shell_tool(Some(neomind_agent::toolkit::ShellConfig {
                enabled: true,
                timeout_secs: neomind_agent::toolkit::timeouts::shell_default().as_secs(),
                max_output_chars: 10000,
            }))
            .with_extensions_scanned()
            .await
            .build();

        // Re-register standalone tools (guarded by the eval no-skill mode)
        if !neomind_agent::skills::disabled_by_env() {
            let skill_registry = self.agents.session_manager.skill_registry();
            {
                let sync_state = self.clone();
                let tool = neomind_agent::toolkit::skill_tool::SkillTool::with_data_dir(
                    skill_registry.clone(),
                    self.data_dir.clone(),
                )
                .with_on_delete(Arc::new(move || {
                    let st = sync_state.clone();
                    Box::pin(async move {
                        st.sync_all_extension_skills().await;
                    })
                }));
                registry.register(Arc::new(tool));
            }
        }

        // Re-register stateful chat tools (query_conclusion / run_now /
        // device_command) — previously dropped on extension refresh.
        // Re-register web/file tools
        registry.register(Arc::new(
            neomind_agent::toolkit::WebSearchTool::with_shared_config(
                self.web_search_config.clone(),
            ),
        ));
        registry.register(Arc::new(neomind_agent::toolkit::WebFetchTool::new()));

        // Keep Extension-contributed / auto-synthesized skills synchronized with
        // the live extension runtime and enabled/disabled/ai_enabled toggles.
        self.sync_all_extension_skills().await;
        registry.register(Arc::new(neomind_agent::toolkit::FileReadTool::new(
            self.data_dir.clone(),
        )));
        registry.register(Arc::new(neomind_agent::toolkit::FileWriteTool::new(
            self.data_dir.clone(),
        )));
        registry.register(Arc::new(neomind_agent::toolkit::FileEditTool::new(
            self.data_dir.clone(),
        )));

        // Keep the builtin tool registered; candidates are resolved per call so
        // adding/removing a VLM after startup needs no registry rebuild.
        match neomind_agent::llm_backends::get_instance_manager() {
            Ok(llm_manager) => {
                registry.register(Arc::new(neomind_agent::toolkit::VisionTool::new(
                    neomind_agent::toolkit::VisionConfig::default(),
                    llm_manager,
                )));
                tracing::info!(
                    category = "ai",
                    "Vision tool registered (dynamic VLM resolution)"
                );
            }
            _ => {
                tracing::debug!(
                    category = "ai",
                    "Vision tool skipped: LLM instance manager not available"
                );
            }
        }

        // Image edit tool — crop, draw, blur. No VLM capability gate.
        registry.register(Arc::new(neomind_agent::toolkit::ImageEditTool::new(
            self.data_dir.clone(),
        )));

        // Re-register memory tool (per-execution handle swapping for concurrency safety)
        {
            let memory_store = tokio::sync::RwLock::new((*self.agents.system_memory_store).clone());
            let memory_tool = neomind_agent::toolkit::MemoryTool::with_session_handle(
                std::sync::Arc::new(memory_store),
                self.agents.memory_session_handle.clone(),
            );
            registry.register(Arc::new(memory_tool));
        }

        let tool_registry = Arc::new(registry);
        let tool_count = tool_registry.len();
        self.agents
            .session_manager
            .set_tool_registry(tool_registry.clone())
            .await;

        // Apply persisted tool-disable state so previously toggled-off tools
        // stay hidden from the LLM after a server restart. Built-ins are never
        // disabled; only extension tools (and only those listed in storage).
        apply_persisted_tool_disabled_state(&self.extensions.runtime, &tool_registry).await;

        tracing::info!(
            category = "ai",
            direct_extension_tools =
                neomind_agent::toolkit::extension_tools::extension_direct_tools_for_llm(),
            "Tool registry refreshed with {} tools (extensions now loaded)",
            tool_count
        );
    }

    /// Synchronize bundled or auto-synthesized skills for a single extension
    /// with the shared `SkillRegistry`. Respects `enabled`, `ai_enabled`,
    /// `uninstalled`, and `disabled_commands`, and never overwrites `Builtin`
    /// or `User`-overridden skills.
    async fn sync_extension_skills_for_info(
        &self,
        info: neomind_core::extension::ExtensionRuntimeInfo,
    ) -> bool {
        let extension_id = info.metadata.id.clone();
        let skill_registry = self.agents.session_manager.skill_registry();
        let record_opt = self.extensions.store.load(&extension_id).ok().flatten();
        let allowed = match &record_opt {
            Some(rec) => info.is_running && rec.enabled && rec.ai_enabled && !rec.uninstalled,
            None => info.is_running,
        };
        if !allowed {
            skill_registry
                .write()
                .await
                .unregister_extension_skills(&extension_id);
            return false;
        }
        let disabled_commands = record_opt
            .as_ref()
            .map(|r| r.disabled_commands.clone())
            .unwrap_or_default();
        let data_dir = self.data_dir.clone();
        let ext_id_for_scan = extension_id.clone();
        let skills = tokio::task::spawn_blocking(move || {
            let ext_dir = Self::resolve_extension_package_dir_in(
                &data_dir,
                &ext_id_for_scan,
                info.path.as_deref(),
            );
            neomind_agent::skills::build_extension_skills(
                ext_dir.as_deref(),
                &info,
                &disabled_commands,
            )
        })
        .await
        .unwrap_or_default();
        let changed = skill_registry
            .write()
            .await
            .register_extension_skills(&extension_id, skills);
        if !changed.is_empty() {
            tracing::debug!(
                extension_id = %extension_id,
                skills = ?changed,
                "Synchronized extension skills"
            );
        }
        true
    }

    pub async fn sync_extension_skills(&self, extension_id: &str) {
        if let Some(info) = self.extensions.runtime.get_info(extension_id).await {
            self.sync_extension_skills_for_info(info).await;
        } else {
            self.agents
                .session_manager
                .skill_registry()
                .write()
                .await
                .unregister_extension_skills(extension_id);
        }
    }

    /// Synchronize extension-contributed skills for ALL extensions, pruning
    /// entries whose owning extension was stopped, disabled, or uninstalled.
    pub async fn sync_all_extension_skills(&self) {
        let infos = self.extensions.runtime.list().await;
        let skill_registry = self.agents.session_manager.skill_registry();
        let mut active_ids = std::collections::HashSet::new();

        for info in infos {
            let ext_id = info.metadata.id.clone();
            if self.sync_extension_skills_for_info(info).await {
                active_ids.insert(ext_id);
            }
        }

        // Re-snapshot active runtime IDs immediately before pruning so a concurrent
        // background install/load (`sync_nep_cache`) is never evicted mid-sync.
        let latest_active: std::collections::HashSet<String> = self
            .extensions
            .runtime
            .list()
            .await
            .into_iter()
            .filter(|i| i.is_running)
            .map(|i| i.metadata.id)
            .collect();
        active_ids.extend(latest_active);

        // Prune any orphaned extension-origin skills no longer present in runtime.
        let stale_ext_ids: Vec<String> = {
            let guard = skill_registry.read().await;
            guard
                .list()
                .into_iter()
                .filter_map(|s| {
                    if s.metadata.origin == neomind_agent::skills::types::SkillOrigin::Extension {
                        s.metadata
                            .source_extension_id
                            .clone()
                            .filter(|id| !active_ids.contains(id))
                    } else {
                        None
                    }
                })
                .collect()
        };
        if !stale_ext_ids.is_empty() {
            let mut guard = skill_registry.write().await;
            for ext_id in stale_ext_ids {
                guard.unregister_extension_skills(&ext_id);
            }
        }
    }

    /// Resolve the package root directory containing `manifest.json` from an
    /// extension binary path (`<ext_dir>/binaries/<plat>/<lib>` -> `<ext_dir>`),
    /// confined strictly inside `<data_dir>/extensions/<dir>` and verified to
    /// match `expected_ext_id` (prevents ancestor escape for legacy flat binaries).
    fn resolve_extension_package_dir_in(
        data_dir: &std::path::Path,
        expected_ext_id: &str,
        binary_path: Option<&std::path::Path>,
    ) -> Option<std::path::PathBuf> {
        let extensions_root = std::fs::canonicalize(data_dir.join("extensions")).ok()?;
        let mut cur = binary_path?.parent()?;
        for _ in 0..4 {
            let manifest_path = cur.join("manifest.json");
            if manifest_path.is_file() {
                let canon_dir = std::fs::canonicalize(cur).ok()?;
                if canon_dir == extensions_root || !canon_dir.starts_with(&extensions_root) {
                    return None;
                }
                let raw = std::fs::read_to_string(&manifest_path).ok()?;
                let val: serde_json::Value = serde_json::from_str(&raw).ok()?;
                if val.get("id").and_then(|v| v.as_str()) == Some(expected_ext_id) {
                    return Some(canon_dir);
                }
                return None;
            }
            cur = cur.parent()?;
        }
        None
    }

    /// Initialize extension event subscription.
    ///
    /// Starts a background task that subscribes to EventBus events
    /// and forwards them to extensions that have subscribed via EventCapabilityProvider.
    ///
    /// This uses the EventBus as the single source of truth for all events,
    /// eliminating the need for a separate event dispatcher.
    pub async fn init_extension_event_subscription(&self) {
        // Prevent duplicate initialization
        if self
            .extension_event_subscription_initialized
            .compare_exchange(
                false,
                true,
                std::sync::atomic::Ordering::SeqCst,
                std::sync::atomic::Ordering::SeqCst,
            )
            .is_err()
        {
            tracing::debug!("Extension event subscription already initialized, skipping");
            return;
        }

        tracing::info!("Initializing extension event subscription...");

        let event_bus = match &self.core.event_bus {
            Some(bus) => bus,
            None => {
                tracing::warn!("Extension event subscription not started: event_bus not available");
                return;
            }
        };

        // Get the event dispatcher from the extension state
        let event_dispatcher = match self.extensions.get_event_dispatcher() {
            Some(dispatcher) => dispatcher,
            None => {
                tracing::warn!(
                    "Extension event subscription not started: event_dispatcher not available"
                );
                return;
            }
        };

        use neomind_core::extension::ExtensionEventSubscriptionService;

        // Get or create the service instance (cached in ServerState)
        {
            let mut cached_service = self.extension_event_subscription_service.lock().await;
            if cached_service.is_none() {
                let service =
                    ExtensionEventSubscriptionService::new((*event_bus).clone(), event_dispatcher);
                *cached_service = Some(service);
            }
        }

        // Start the service
        let running = {
            let cached_service = self.extension_event_subscription_service.lock().await;
            cached_service
                .as_ref()
                .expect("extension event subscription service should be initialized")
                .start()
        };

        if running.load(std::sync::atomic::Ordering::Relaxed) {
            tracing::info!(
                category = "extensions",
                "Extension event subscription started - events will be forwarded to subscribed extensions"
            );
        } else {
            tracing::warn!("Extension event subscription failed to start");
        }
    }

    /// Initialize rule engine event service.
    ///
    /// Starts a background task that subscribes to device metric events
    /// and automatically evaluates rules when relevant data is received.
    pub async fn init_rule_engine_events(&self) {
        // Prevent duplicate initialization - use compare_exchange for atomic check-and-set
        if self
            .rule_engine_events_initialized
            .compare_exchange(
                false,
                true,
                std::sync::atomic::Ordering::SeqCst,
                std::sync::atomic::Ordering::SeqCst,
            )
            .is_err()
        {
            tracing::debug!("Rule engine event service already initialized, skipping");
            return;
        }

        tracing::info!("Initializing rule engine event service...");
        tracing::info!(
            "event_bus available: {}, rule_engine available: true",
            self.core.event_bus.is_some()
        );

        let (event_bus, rule_engine) = match (&self.core.event_bus, &self.automation.rule_engine) {
            (Some(bus), engine) => (bus, engine),
            _ => {
                tracing::warn!(
                    "Rule engine events not started: event_bus or rule_engine not available"
                );
                return;
            }
        };

        // The rule engine reacts to device metrics via the value-provider update
        // task spawned below (plus the extension-output task). There is no
        // separate "rule engine event service" anymore — it was a dead shell
        // whose start() only flipped an AtomicBool that nothing ever read.
        tracing::info!(
            category = "rule_engine",
            "Rule engine event listener starting - rules will auto-evaluate on device metrics"
        );

        // Spawn DeviceStatusEmitter AFTER `init_device_storage()` has loaded
        // persisted devices, and seed `__last_seen_age_secs` synchronously
        // before spawning so `init_rule_engine_events()` guarantees populated
        // baseline values on return.
        let device_status_emitter = std::sync::Arc::new(DeviceStatusEmitter::new(
            rule_engine.clone(),
            self.automation.value_provider.clone(),
            self.devices.service.clone(),
        ));
        device_status_emitter.seed_initial().await;
        let _device_status_emitter_handle = device_status_emitter.start();
        tracing::info!("DeviceStatusEmitter spawned (60s tick for __last_seen_age_secs)");

        // Subscribe BEFORE startup seeding so transition events arriving during
        // seeding remain buffered in `rx`.
        let mut rx = event_bus.filter().device_events();
        let value_provider = self.automation.value_provider.clone();
        let rule_engine_for_update = rule_engine.clone();
        let device_service = self.devices.service.clone();

        // Seed initial `__online` and `__transport_connected` values into
        // the value provider synchronously before spawning the listener so
        // compound rules evaluate cleanly right after `init_rule_engine_events()`.
        // Do NOT fire `on_data_update` (avoids spurious startup triggers) and
        // leave edge-dedup maps empty so explicit transition events still fire once.
        let all_statuses = device_service.get_all_device_statuses().await;
        for device in device_service.list_devices() {
            let status_entry = all_statuses.get(&device.device_id);
            let connected = status_entry
                .map(|s| matches!(s.status, neomind_devices::ConnectionStatus::Connected))
                .unwrap_or(false);
            value_provider
                .update_value(
                    "device",
                    &device.device_id,
                    neomind_rules::DEVICE_ONLINE_METRIC,
                    if connected { 1.0 } else { 0.0 },
                )
                .await;

            let transport_connected = status_entry.map(|s| s.transport_connected).unwrap_or(false);
            value_provider
                .update_value(
                    "device",
                    &device.device_id,
                    neomind_rules::DEVICE_TRANSPORT_CONNECTED_METRIC,
                    if transport_connected { 1.0 } else { 0.0 },
                )
                .await;
        }

        tokio::spawn(async move {
            use neomind_core::{MetricValue, NeoMindEvent};

            tracing::info!("Starting value provider update task for rule engine");
            let mut last_online_state: std::collections::HashMap<String, bool> =
                std::collections::HashMap::new();
            let mut last_transport_state: std::collections::HashMap<String, bool> =
                std::collections::HashMap::new();

            while let Some((event, _metadata)) = rx.recv().await {
                match event {
                    NeoMindEvent::DeviceOnline { device_id, .. } => {
                        if last_online_state.insert(device_id.clone(), true) != Some(true) {
                            value_provider
                                .update_value(
                                    "device",
                                    &device_id,
                                    neomind_rules::DEVICE_ONLINE_METRIC,
                                    1.0,
                                )
                                .await;
                            let ds = neomind_core::datasource::DataSourceId::device(
                                &device_id,
                                neomind_rules::DEVICE_ONLINE_METRIC,
                            );
                            rule_engine_for_update
                                .on_data_update(&ds, neomind_rules::RuleValue::Number(1.0))
                                .await;
                        }
                    }
                    NeoMindEvent::DeviceOffline { device_id, .. } => {
                        if last_online_state.insert(device_id.clone(), false) != Some(false) {
                            value_provider
                                .update_value(
                                    "device",
                                    &device_id,
                                    neomind_rules::DEVICE_ONLINE_METRIC,
                                    0.0,
                                )
                                .await;
                            let ds = neomind_core::datasource::DataSourceId::device(
                                &device_id,
                                neomind_rules::DEVICE_ONLINE_METRIC,
                            );
                            rule_engine_for_update
                                .on_data_update(&ds, neomind_rules::RuleValue::Number(0.0))
                                .await;
                        }
                    }
                    NeoMindEvent::DeviceTransportOnline { device_id, .. } => {
                        if last_transport_state.insert(device_id.clone(), true) != Some(true) {
                            value_provider
                                .update_value(
                                    "device",
                                    &device_id,
                                    neomind_rules::DEVICE_TRANSPORT_CONNECTED_METRIC,
                                    1.0,
                                )
                                .await;
                            let ds = neomind_core::datasource::DataSourceId::device(
                                &device_id,
                                neomind_rules::DEVICE_TRANSPORT_CONNECTED_METRIC,
                            );
                            rule_engine_for_update
                                .on_data_update(&ds, neomind_rules::RuleValue::Number(1.0))
                                .await;
                        }
                    }
                    NeoMindEvent::DeviceTransportOffline { device_id, .. } => {
                        if last_transport_state.insert(device_id.clone(), false) != Some(false) {
                            value_provider
                                .update_value(
                                    "device",
                                    &device_id,
                                    neomind_rules::DEVICE_TRANSPORT_CONNECTED_METRIC,
                                    0.0,
                                )
                                .await;
                            let ds = neomind_core::datasource::DataSourceId::device(
                                &device_id,
                                neomind_rules::DEVICE_TRANSPORT_CONNECTED_METRIC,
                            );
                            rule_engine_for_update
                                .on_data_update(&ds, neomind_rules::RuleValue::Number(0.0))
                                .await;
                        }
                    }
                    NeoMindEvent::DeviceMetric {
                        device_id,
                        metric,
                        value,
                        ..
                    } => {
                        // Skip pre-namespaced / transform-derived events — VirtualMetricPublisher
                        // already updates UnifiedValueProvider and triggers the rule engine for
                        // canonical `ai:*` / `transform:*` sources directly, while its `device:*`
                        // alias is only for telemetry/DataPush discovery.
                        // Note: do NOT skip `is_virtual: Some(true)` on plain device IDs because
                        // extension-managed devices (`device_metrics_write` capability) set
                        // `is_virtual: Some(true)` solely to stop extension feedback loops and
                        // rely on this listener to update UnifiedValueProvider and fire rules.
                        if device_id.starts_with("ai:")
                            || device_id.starts_with("transform:")
                            || device_id.starts_with("device:")
                            || device_id.starts_with("extension:")
                            || device_id.starts_with("system:")
                            || metric.starts_with("transform.")
                        {
                            continue;
                        }
                        tracing::debug!(
                            "Received device metric: {} {} = {:?}",
                            device_id,
                            metric,
                            value
                        );

                        // Extract value for rule evaluation (numeric or string)
                        let rule_value = match &value {
                            MetricValue::Float(v) => Some(neomind_rules::RuleValue::Number(*v)),
                            MetricValue::Integer(v) => {
                                Some(neomind_rules::RuleValue::Number(*v as f64))
                            }
                            MetricValue::Boolean(v) => {
                                Some(neomind_rules::RuleValue::Number(if *v { 1.0 } else { 0.0 }))
                            }
                            MetricValue::String(s) => {
                                Some(neomind_rules::RuleValue::Text(s.clone()))
                            }
                            MetricValue::Json(v) => {
                                Some(neomind_rules::RuleValue::Text(v.to_string()))
                            }
                        };

                        if let Some(rv) = rule_value {
                            // Update the UnifiedValueProvider with the new value
                            {
                                match &rv {
                                    neomind_rules::RuleValue::Number(num_value) => {
                                        // Store with original metric key
                                        value_provider
                                            .update_value("device", &device_id, &metric, *num_value)
                                            .await;

                                        // Also store with common prefixes stripped for rule matching
                                        let common_prefixes = [
                                            "values.",
                                            "value.",
                                            "data.",
                                            "telemetry.",
                                            "metrics.",
                                            "state.",
                                        ];
                                        for prefix in &common_prefixes {
                                            if let Some(stripped_metric) =
                                                metric.strip_prefix(prefix)
                                            {
                                                value_provider
                                                    .update_value(
                                                        "device",
                                                        &device_id,
                                                        stripped_metric,
                                                        *num_value,
                                                    )
                                                    .await;
                                                break;
                                            }
                                        }
                                    }
                                    neomind_rules::RuleValue::Text(text_value) => {
                                        // Store with original metric key
                                        value_provider
                                            .update_string_value(
                                                "device", &device_id, &metric, text_value,
                                            )
                                            .await;

                                        // Also store with common prefixes stripped for rule matching
                                        let common_prefixes = [
                                            "values.",
                                            "value.",
                                            "data.",
                                            "telemetry.",
                                            "metrics.",
                                            "state.",
                                        ];
                                        for prefix in &common_prefixes {
                                            if let Some(stripped_metric) =
                                                metric.strip_prefix(prefix)
                                            {
                                                value_provider
                                                    .update_string_value(
                                                        "device",
                                                        &device_id,
                                                        stripped_metric,
                                                        text_value,
                                                    )
                                                    .await;
                                                break;
                                            }
                                        }
                                    }
                                }
                            }

                            // Event-driven rule evaluation: notify engine of data change.
                            // Mirror the prefix-stripping logic used for value_provider
                            // above: rules authored against the stripped field name
                            // (e.g. "temperature") must still trigger when the device
                            // publishes with a common prefix (e.g. "values.temperature"),
                            // otherwise the subscription index never matches.
                            let data_source =
                                neomind_core::datasource::DataSourceId::device(&device_id, &metric);
                            rule_engine_for_update
                                .on_data_update(&data_source, rv.clone())
                                .await;

                            let common_prefixes = [
                                "values.",
                                "value.",
                                "data.",
                                "telemetry.",
                                "metrics.",
                                "state.",
                            ];
                            for prefix in &common_prefixes {
                                if let Some(stripped_metric) = metric.strip_prefix(prefix) {
                                    let stripped_source =
                                        neomind_core::datasource::DataSourceId::device(
                                            &device_id,
                                            stripped_metric,
                                        );
                                    rule_engine_for_update
                                        .on_data_update(&stripped_source, rv.clone())
                                        .await;
                                    break;
                                }
                            }
                        }
                    }
                    _ => {}
                }
            }

            tracing::warn!("Value provider update task ended");
        });

        // Extension events (outputs + lifecycle) → rule engine
        let mut ext_rx = event_bus.filter().extension_events();
        let value_provider_ext = self.automation.value_provider.clone();
        let rule_engine_ext = rule_engine.clone();
        let extension_runtime = self.extensions.runtime.clone();
        let suppress_ext_triggers = self.suppress_extension_lifecycle_triggers.clone();

        for ext in extension_runtime.list().await {
            value_provider_ext
                .update_value(
                    "extension",
                    &ext.metadata.id,
                    neomind_rules::EXTENSION_ONLINE_METRIC,
                    if ext.is_running { 1.0 } else { 0.0 },
                )
                .await;
        }

        tokio::spawn(async move {
            use neomind_core::{MetricValue, NeoMindEvent};

            tracing::info!("Starting extension output & lifecycle listener for rule engine");
            let mut last_ext_online: std::collections::HashMap<String, bool> =
                std::collections::HashMap::new();

            while let Some((event, _)) = ext_rx.recv().await {
                match event {
                    NeoMindEvent::ExtensionLifecycle {
                        extension_id,
                        state,
                        ..
                    } => {
                        let online = match state.to_ascii_lowercase().as_str() {
                            "registered" | "started" | "running" | "loaded" => Some(true),
                            "unregistered" | "stopped" | "error" | "crashed" | "unloaded" => {
                                Some(false)
                            }
                            _ => None,
                        };
                        if let Some(is_online) = online
                            && last_ext_online.insert(extension_id.clone(), is_online)
                                != Some(is_online)
                        {
                            let v = if is_online { 1.0 } else { 0.0 };
                            value_provider_ext
                                .update_value(
                                    "extension",
                                    &extension_id,
                                    neomind_rules::EXTENSION_ONLINE_METRIC,
                                    v,
                                )
                                .await;
                            if !suppress_ext_triggers.load(std::sync::atomic::Ordering::Acquire) {
                                let ds = neomind_core::datasource::DataSourceId::extension(
                                    &extension_id,
                                    neomind_rules::EXTENSION_ONLINE_METRIC,
                                );
                                rule_engine_ext
                                    .on_data_update(&ds, neomind_rules::RuleValue::Number(v))
                                    .await;
                            }
                        }
                    }
                    NeoMindEvent::ExtensionOutput {
                        extension_id,
                        output_name,
                        value,
                        ..
                    } => {
                        // output_name has two formats:
                        //   "extension_id:metric_name" (from publish_extension_metrics)
                        //   "metric_name" (from ExtensionMetricsCollector)
                        let metric_name = output_name
                            .strip_prefix(&format!("{}:", extension_id))
                            .unwrap_or(&output_name);

                        let rv = match &value {
                            MetricValue::Float(v) => neomind_rules::RuleValue::Number(*v),
                            MetricValue::Integer(v) => neomind_rules::RuleValue::Number(*v as f64),
                            MetricValue::Boolean(v) => {
                                neomind_rules::RuleValue::Number(if *v { 1.0 } else { 0.0 })
                            }
                            MetricValue::String(s) => neomind_rules::RuleValue::Text(s.clone()),
                            MetricValue::Json(v) => neomind_rules::RuleValue::Text(v.to_string()),
                        };

                        // Update value provider
                        value_provider_ext
                            .update_rule_value("extension", &extension_id, metric_name, rv.clone())
                            .await;

                        // Notify rule engine
                        let data_source = neomind_core::datasource::DataSourceId::extension(
                            &extension_id,
                            metric_name,
                        );
                        rule_engine_ext.on_data_update(&data_source, rv).await;
                    }
                    _ => {}
                }
            }

            tracing::warn!("Extension output listener task ended");
        });

        // Wire agent trigger callback for rule TriggerAgent actions
        {
            let clean_slate = self.agents.clean_slate.clone();
            let rule_engine = self.automation.rule_engine.clone();
            let callback: neomind_rules::AgentTriggerCallback = Arc::new(
                move |agent_id: String, input: Option<String>, data: Option<serde_json::Value>| {
                    let clean_slate = clean_slate.clone();
                    Box::pin(async move {
                        let guard = clean_slate.read().await;
                        let Some(rt) = guard.as_ref() else {
                            return Err("Clean-slate agent runtime not initialized".to_string());
                        };
                        if !rt.has_agent(&agent_id) {
                            return Err(format!(
                                "Agent not found in clean-slate runtime: {agent_id}"
                            ));
                        }
                        let caller = if input.is_some() || data.is_some() {
                            Some(neomind_ai_agent::model::CallerInput {
                                content: input,
                                data,
                                source: Some("rule_engine".into()),
                            })
                        } else {
                            None
                        };
                        match rt
                            .submit_with_caller(
                                &agent_id,
                                neomind_ai_agent::SubmitSource::Rule,
                                caller,
                            )
                            .await
                        {
                            Ok(_) => Ok(()),
                            Err(e) => Err(format!("Failed to trigger agent: {e}")),
                        }
                    })
                },
            );
            rule_engine.set_agent_trigger_callback(callback).await;
        }

        // Start cron scheduler tick for Schedule-type rules
        {
            let rule_engine = self.automation.rule_engine.clone();
            let shutdown_token = self.shutdown_token.clone();
            tokio::spawn(async move {
                use chrono::Utc;
                use cron::Schedule;

                tracing::info!("Starting rule cron scheduler (30s tick)");

                let mut ticker = tokio::time::interval(std::time::Duration::from_secs(30));
                ticker.tick().await; // First tick completes immediately
                let mut last_tick = Utc::now();

                loop {
                    tokio::select! {
                        _ = shutdown_token.cancelled() => {
                            tracing::info!("Rule cron scheduler shutting down");
                            break;
                        }
                        _ = ticker.tick() => {}
                    }
                    let now = Utc::now();
                    let window_start = last_tick;
                    last_tick = now;

                    // Load configured global timezone (falling back to UTC) so
                    // cron expressions evaluate in the operator's timezone.
                    let tz_str = neomind_storage::SettingsStore::open_default()
                        .ok()
                        .map(|s| s.get_global_timezone())
                        .unwrap_or_else(|| "UTC".to_string());
                    let tz: chrono_tz::Tz = tz_str.parse().unwrap_or(chrono_tz::UTC);
                    let window_start_tz = window_start.with_timezone(&tz);
                    let now_tz = now.with_timezone(&tz);

                    let schedule_rules = rule_engine.list_schedule_rules().await;
                    for (rule_id, cron_expr) in schedule_rules {
                        let parsed: Result<Schedule, _> = cron_expr.parse();
                        let parsed = match parsed {
                            Ok(s) => s,
                            Err(_) => continue,
                        };

                        // Evaluate strictly after `last_tick` up to `now` in the
                        // configured timezone so execution latency never skips
                        // windows and timer jitter never double-fires.
                        if let Some(next_time) = parsed.after(&window_start_tz).next()
                            && next_time <= now_tz
                        {
                            let rule_engine_exec = rule_engine.clone();
                            tokio::spawn(async move {
                                tracing::debug!(
                                    rule_id = %rule_id,
                                    cron = %cron_expr,
                                    "Executing scheduled rule"
                                );
                                let result = rule_engine_exec.execute_rule(&rule_id).await;
                                if result.success {
                                    tracing::info!(
                                        rule_id = %rule_id,
                                        rule_name = %result.rule_name,
                                        duration_ms = result.duration_ms,
                                        "Scheduled rule executed successfully"
                                    );
                                } else {
                                    tracing::warn!(
                                        rule_id = %rule_id,
                                        rule_name = %result.rule_name,
                                        error = ?result.error,
                                        "Scheduled rule execution failed"
                                    );
                                }
                            });
                        }
                    }
                }
            });
        }
    }

    /// Initialize auto-onboarding event listener.
    ///
    /// Starts a background task that listens for unknown device data events
    /// and routes them to the auto-onboarding manager for processing.
    pub async fn init_auto_onboarding_events(&self) {
        // Ensure we have event_bus
        let event_bus = match &self.core.event_bus {
            Some(bus) => bus.clone(),
            _ => {
                tracing::warn!("Auto-onboarding events not started: event_bus not available");
                return;
            }
        };

        // Get or create auto-onboard manager
        let auto_onboard_manager = {
            let mgr_guard = self.auto_onboard_manager.read().await;
            if let Some(mgr) = mgr_guard.as_ref() {
                mgr.clone()
            } else {
                drop(mgr_guard); // Release read lock before acquiring write lock
                // Create manager if it doesn't exist
                let mut mgr_guard = self.auto_onboard_manager.write().await;
                if let Some(mgr) = mgr_guard.as_ref() {
                    mgr.clone()
                } else {
                    // Create default LLM runtime
                    use neomind_agent::llm_backends::backends::{OllamaConfig, OllamaRuntime};
                    use neomind_core::llm::backend::LlmRuntime;

                    let config = OllamaConfig::new(neomind_core::config::models::OLLAMA_DEFAULT)
                        .with_endpoint("http://localhost:11434")
                        .with_timeout_secs(120);

                    let llm = match OllamaRuntime::new(config) {
                        Ok(runtime) => Arc::new(runtime) as Arc<dyn LlmRuntime>,
                        Err(_) => {
                            // Fallback: create a dummy runtime
                            struct DummyRuntime;
                            #[async_trait::async_trait]
                            impl LlmRuntime for DummyRuntime {
                                fn backend_id(&self) -> neomind_core::llm::backend::BackendId {
                                    neomind_core::llm::backend::BackendId::new("dummy")
                                }
                                fn model_name(&self) -> &str {
                                    "dummy"
                                }
                                fn capabilities(
                                    &self,
                                ) -> neomind_core::llm::backend::BackendCapabilities
                                {
                                    neomind_core::llm::backend::BackendCapabilities::default()
                                }
                                async fn generate(
                                    &self,
                                    _input: neomind_core::llm::backend::LlmInput,
                                ) -> Result<
                                    neomind_core::llm::backend::LlmOutput,
                                    neomind_core::llm::backend::LlmError,
                                > {
                                    Ok(neomind_core::llm::backend::LlmOutput {
                                        text: String::new(),
                                        thinking: None,
                                        finish_reason:
                                            neomind_core::llm::backend::FinishReason::Stop,
                                        usage: Some(neomind_core::llm::backend::TokenUsage::new(
                                            0, 0,
                                        )),
                                        tool_calls: None,
                                    })
                                }
                                async fn generate_stream(
                                    &self,
                                    _input: neomind_core::llm::backend::LlmInput,
                                ) -> Result<
                                    Pin<
                                        Box<
                                            dyn Stream<
                                                    Item = Result<
                                                        (String, bool),
                                                        neomind_core::llm::backend::LlmError,
                                                    >,
                                                > + Send,
                                        >,
                                    >,
                                    neomind_core::llm::backend::LlmError,
                                > {
                                    Ok(Box::pin(futures::stream::empty()))
                                }
                                fn max_context_length(&self) -> usize {
                                    4096
                                }
                            }
                            Arc::new(DummyRuntime) as Arc<dyn LlmRuntime>
                        }
                    };

                    let manager = Arc::new(crate::automation::AutoOnboardManager::new(
                        llm,
                        event_bus.clone(),
                    ));
                    *mgr_guard = Some(manager.clone());
                    tracing::info!("AutoOnboardManager initialized at startup");
                    manager
                }
            }
        };

        let manager = auto_onboard_manager.clone();
        let event_bus_clone = event_bus.clone();
        let device_service_clone = self.devices.service.clone();

        tokio::spawn(async move {
            let mut rx = event_bus_clone.subscribe();
            tracing::info!("Auto-onboarding event listener started");

            while let Some((event, _metadata)) = rx.recv().await {
                if let neomind_core::NeoMindEvent::DeviceDiscovered {
                    device_id,
                    source,
                    adapter_id,
                    metadata,
                    sample,
                    is_binary,
                    timestamp: _,
                } = event
                {
                    Self::process_device_discovered_for_onboarding(
                        manager.as_ref(),
                        device_service_clone.as_ref(),
                        device_id,
                        source,
                        adapter_id,
                        &metadata,
                        &sample,
                        is_binary,
                    )
                    .await;
                }
            }
        });

        tracing::info!(
            "Auto-onboarding event listener initialized - MQTT unknown devices will trigger auto-onboarding"
        );
    }

    /// Handle one `DeviceDiscovered` for auto-onboarding (listener + tests).
    ///
    /// Ordinary registered ids are skipped. Association-exception events
    /// (Conflict / Unverifiable against a registered identity) stay visible as
    /// pending drafts under a non-colliding candidate id — never silent drop,
    /// never auto-overwrite the blocked device.
    #[allow(clippy::too_many_arguments)]
    pub async fn process_device_discovered_for_onboarding(
        manager: &crate::automation::AutoOnboardManager,
        device_service: &neomind_devices::DeviceService,
        device_id: String,
        source: String,
        adapter_id: Option<String>,
        metadata: &serde_json::Value,
        sample: &serde_json::Value,
        is_binary: bool,
    ) -> bool {
        use neomind_devices::adapters::mqtt::{
            MQTT_ASSOCIATION_EXCEPTION_KEY, MQTT_ASSOCIATION_KIND_KEY, MQTT_BLOCKED_DEVICE_IDS_KEY,
            MQTT_CLAIMED_IDENTITY_KEY, MQTT_PENDING_CANDIDATE_ID_KEY,
            pending_association_candidate_id,
        };

        let payload_data = sample.get("data").unwrap_or(sample);
        let is_exception = metadata
            .get(MQTT_ASSOCIATION_EXCEPTION_KEY)
            .and_then(|v| v.as_bool())
            .unwrap_or(false);

        let original_topic = metadata
            .get("original_topic")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string());
        let mqtt_identity_source = metadata
            .get("mqtt_identity_source")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string());
        let mqtt_identity_field = metadata
            .get("mqtt_identity_field")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string());

        let mut effective_id = device_id.clone();
        let mut exception_draft = None;

        if is_exception {
            let claimed = metadata
                .get(MQTT_CLAIMED_IDENTITY_KEY)
                .and_then(|v| v.as_str())
                .unwrap_or(device_id.as_str())
                .to_string();
            let pending = metadata
                .get(MQTT_PENDING_CANDIDATE_ID_KEY)
                .and_then(|v| v.as_str())
                .map(|s| s.to_string())
                .unwrap_or_else(|| {
                    let topic = original_topic.as_deref().unwrap_or("");
                    pending_association_candidate_id(topic, &claimed)
                });
            // Defense: even if the emitter still sent a registered id, remap.
            if device_service.get_device(&effective_id).is_some() {
                tracing::info!(
                    claimed = %claimed,
                    pending = %pending,
                    "Association exception against registered identity — pending candidate (no overwrite)"
                );
                effective_id = pending;
            } else if effective_id != pending {
                // Prefer the stable pending key from metadata when present.
                if metadata.get(MQTT_PENDING_CANDIDATE_ID_KEY).is_some() {
                    effective_id = pending;
                }
            }

            let blocked: Vec<String> = metadata
                .get(MQTT_BLOCKED_DEVICE_IDS_KEY)
                .and_then(|v| v.as_array())
                .map(|arr| {
                    arr.iter()
                        .filter_map(|x| x.as_str().map(|s| s.to_string()))
                        .collect()
                })
                .unwrap_or_else(|| vec![claimed.clone()]);
            exception_draft = Some(crate::automation::AssociationExceptionDraft {
                kind: metadata
                    .get(MQTT_ASSOCIATION_KIND_KEY)
                    .and_then(|v| v.as_str())
                    .map(|s| s.to_string()),
                blocked_device_ids: blocked,
                claimed_identity: Some(claimed),
            });
        } else if device_service.get_device(&device_id).is_some() {
            tracing::debug!(
                "Device {} already registered, skipping auto-onboarding",
                device_id
            );
            return false;
        }

        tracing::info!(
            "Processing discovered device from {}: device_id={}, is_binary={}, association_exception={}",
            source,
            effective_id,
            is_binary,
            is_exception
        );

        match manager
            .process_unknown_device_with_topic_ex(
                &effective_id,
                &source,
                payload_data,
                is_binary,
                original_topic,
                adapter_id,
                mqtt_identity_source,
                mqtt_identity_field,
                exception_draft,
            )
            .await
        {
            Ok(true) => {
                tracing::info!("Successfully processed discovered device: {}", effective_id);
                true
            }
            Ok(false) => {
                tracing::debug!(
                    "Discovered device not accepted (disabled or at capacity): {}",
                    effective_id
                );
                false
            }
            Err(e) => {
                tracing::warn!(
                    "Failed to process discovered device {}: {}",
                    effective_id,
                    e
                );
                false
            }
        }
    }

    /// Save LLM configuration to database.
    pub async fn save_llm_config(&self, request: &LlmSettingsRequest) -> std::io::Result<()> {
        let settings = request.to_llm_settings();
        crate::config::save_llm_settings(&settings)
            .await
            .map_err(|e| std::io::Error::other(format!("{}", e)))
    }

    /// Initialize transform event service.
    ///
    /// Starts a background task that subscribes to DeviceMetric events on the EventBus
    /// and processes transforms to generate virtual metrics.
    pub async fn init_transform_event_service(&self) {
        use crate::event_services::TransformEventService;

        let (event_bus, transform_engine, automation_store) = match (
            &self.core.event_bus,
            &self.automation.transform_engine,
            &self.automation.automation_store,
        ) {
            (Some(bus), Some(engine), Some(store)) => (bus.clone(), engine.clone(), store.clone()),
            _ => {
                tracing::warn!(
                    "Transform event service not started: required components not available"
                );
                return;
            }
        };

        let service = TransformEventService::new(
            event_bus,
            transform_engine,
            automation_store,
            self.devices.telemetry.clone(),
            self.devices.registry.clone(),
            self.automation.value_provider.clone(),
            self.automation.rule_engine.clone(),
        );

        let running = service.start();
        if running.load(std::sync::atomic::Ordering::Relaxed) {
            tracing::info!(
                category = "transform",
                "Transform event service started - virtual metrics will be generated from transforms"
            );
        } else {
            tracing::warn!("Transform event service failed to start");
        }
    }

    /// Resolve the clean-slate hosted runtime (required for all managed-agent
    /// invoke / schedule / event paths after M3 deleted `AiAgentManager`).
    pub async fn require_clean_slate(
        &self,
    ) -> Result<Arc<crate::ai_agent_runtime::HostedAiAgentRuntime>, crate::models::ErrorResponse>
    {
        self.agents
            .clean_slate
            .read()
            .await
            .as_ref()
            .cloned()
            .ok_or_else(|| {
                crate::models::ErrorResponse::internal(
                    "Clean-slate agent runtime not initialized".to_string(),
                )
            })
    }

    /// Start the clean-slate Cron/Interval scheduler.
    pub async fn start_agent_manager(&self) -> Result<(), crate::models::ErrorResponse> {
        if let Some(rt) = self.agents.clean_slate.read().await.as_ref() {
            rt.start();
            tracing::info!("Clean-slate scheduler owns agent ticks");
            Ok(())
        } else {
            Err(crate::models::ErrorResponse::internal(
                "Clean-slate agent runtime not initialized".to_string(),
            ))
        }
    }

    /// Start the IM bridge router.
    ///
    /// Subscribes to `ImMessageReceived` on the EventBus and dispatches each
    /// event to `ImRouter::handle_inbound`. The router owns per-chat
    /// serialization, msg_id dedup, allowlist gating, and chat↔session reuse.
    /// Outbound replies are delivered through bridges registered on the
    /// router's `ImBridgeRegistry` (Task 10+ wires the Telegram bridge).
    ///
    /// Mirrors `start_agent_manager` (above): a failure here means all inbound
    /// IM messages are silently dropped, so callers in server/mod.rs startup
    /// surface errors via `tracing::error!` — do not swallow with `let _ =`.
    pub async fn start_im_router(&self) -> Result<(), crate::models::ErrorResponse> {
        use neomind_messages::im_bridge::{ImPlatform, router::InboundMessage};
        use std::collections::HashSet;

        // Open the IM session store under data/. A failure here means the
        // bridge cannot persist chat↔session mappings — surface as 500 rather
        // than panicking (the plan's `.unwrap()` would crash the server).
        let store = Arc::new(
            neomind_messages::im_bridge::session_store::ImSessionStore::open(&self.data_dir)
                .map_err(|e| {
                    crate::models::ErrorResponse::internal(format!(
                        "Failed to open IM session store: {}",
                        e
                    ))
                })?,
        );

        // SessionManagerAgentRunner forwards to the real SessionManager (Task 8).
        // Annotate the trait-object type so the unsizing coercion to
        // `Arc<dyn AgentRunner>` (expected by ImRouter::new) is unambiguous.
        let runner: Arc<dyn neomind_messages::im_bridge::AgentRunner> =
            Arc::new(SessionManagerAgentRunner::new(self.session_manager()));

        // Resolve the default IM agent lazily, per inbound message. With no
        // per-channel override mechanism yet (M1), sessions bind to the
        // first Active agent at creation time. Resolving lazily (instead of
        // hard-failing at boot) keeps a fresh system — which by definition
        // has zero agents — from logging a scary "IM router not started"
        // error and 503-ing every /im-bridges call before the user has done
        // anything. An agent created later works without a server restart.
        // V2-only: pick first Active agent from HostedAiAgentRuntime.
        let clean_slate = self.agents.clean_slate.clone();
        let default_agent_resolver: neomind_messages::im_bridge::router::DefaultAgentResolver =
            Arc::new(move || {
                let clean_slate = clean_slate.clone();
                Box::pin(async move {
                    let guard = clean_slate.read().await;
                    let rt = guard.as_ref()?;
                    let agents = rt.list();
                    // Prefer an Active or currently Executing agent; fall back to Completed
                    // (e.g. a V2 Manual agent that completed its last run) so IM routing
                    // doesn't fail while an active agent is mid-execution or when only Manual agents exist.
                    agents
                        .iter()
                        .find_map(|(spec, _)| {
                            matches!(
                                rt.runtime_status(&spec.id),
                                Some(
                                    neomind_ai_agent::AgentStatus::Active
                                        | neomind_ai_agent::AgentStatus::Executing
                                )
                            )
                            .then(|| spec.id.clone())
                        })
                        .or_else(|| {
                            agents.into_iter().find_map(|(spec, _)| {
                                matches!(
                                    rt.runtime_status(&spec.id),
                                    Some(neomind_ai_agent::AgentStatus::Completed)
                                )
                                .then_some(spec.id)
                            })
                        })
                })
            });

        // Clone a handle for the periodic expiry cleanup task (the original
        // `store` is moved into ImRouter below). Same Arc<ImSessionStore>,
        // so the cleanup task evicts from the same backing redb the router
        // reads/writes — no divergence.
        let store_for_cleanup = store.clone();

        // Load the persisted allowlist BEFORE `store` moves into the router.
        // Across restarts this repopulates the runtime gate from `/start`
        // binds the operator already approved — without it the router would
        // boot in allow-all mode (None) and the invite system would be
        // cosmetic: any chat could talk to the agent. A fresh deploy with no
        // approved chats yields an empty set, so Some(empty) rejects all
        // inbound until an operator mints + a user `/start`-binds an invite.
        // That is the intended M2a posture (invite-gated from boot).
        let initial_allowlist: HashSet<String> = store
            .allow_list()
            .map_err(|e| {
                crate::models::ErrorResponse::internal(format!(
                    "Failed to read IM allowlist: {}",
                    e
                ))
            })?
            .into_iter()
            .collect();

        let clean_slate_for_routing = self.agents.clean_slate.clone();
        let specialist_agents_resolver: neomind_messages::im_bridge::router::SpecialistAgentsResolver =
            Arc::new(move || {
                let clean_slate = clean_slate_for_routing.clone();
                Box::pin(async move {
                    let guard = clean_slate.read().await;
                    let Some(rt) = guard.as_ref() else {
                        return Vec::new();
                    };
                    rt.list()
                        .into_iter()
                        .filter(|(spec, _)| {
                            matches!(
                                rt.runtime_status(&spec.id),
                                Some(
                                    neomind_ai_agent::AgentStatus::Active
                                        | neomind_ai_agent::AgentStatus::Executing
                                        | neomind_ai_agent::AgentStatus::Completed
                                )
                            )
                        })
                        .map(|(spec, _)| {
                            let description = spec
                                .description
                                .as_deref()
                                .filter(|s| !s.trim().is_empty())
                                .unwrap_or(&spec.user_prompt)
                                .to_string();
                            neomind_messages::im_bridge::sysone_agent_router::SpecialistAgentCandidate {
                                id: spec.id,
                                name: spec.name,
                                description,
                                role_prompt: spec.user_prompt,
                            }
                        })
                        .collect()
                })
            });
        let decision_runtime_resolver: neomind_messages::im_bridge::router::DecisionRuntimeResolver =
            Arc::new(neomind_agent::llm_backends::resolve_shared_decision_runtime);

        let inbound_semaphore = Arc::new(tokio::sync::Semaphore::new(32));
        let router = Arc::new(
            neomind_messages::im_bridge::router::ImRouter::new(
                store,
                runner,
                default_agent_resolver,
                Some(initial_allowlist),
            )
            .with_specialist_routing(specialist_agents_resolver, decision_runtime_resolver)
            .with_inbound_semaphore(inbound_semaphore),
        );

        // Subscribe to ImMessageReceived events and forward each to the router.
        match self.core.event_bus.clone() {
            Some(bus) => {
                let r = router.clone();
                let shutdown_token = self.shutdown_token.clone();
                let mut rx = bus.subscribe_filtered(move |e| {
                    matches!(e, neomind_core::NeoMindEvent::ImMessageReceived { .. })
                });
                tokio::spawn(async move {
                    tracing::info!(category = "im", "IM router event listener started");
                    loop {
                        let ev = tokio::select! {
                            _ = shutdown_token.cancelled() => {
                                tracing::info!(category = "im", "IM router event listener shutting down");
                                break;
                            }
                            next = rx.recv() => match next {
                                Some((ev, _meta)) => ev,
                                None => {
                                    tracing::warn!(
                                        category = "im",
                                        "IM router event listener exited (EventBus closed)"
                                    );
                                    break;
                                }
                            }
                        };
                        if let neomind_core::NeoMindEvent::ImMessageReceived {
                            platform,
                            im_chat_id,
                            sender_id,
                            text,
                            msg_id,
                            timestamp,
                        } = ev
                        {
                            let Some(p) = ImPlatform::parse(&platform) else {
                                tracing::warn!(
                                    category = "im",
                                    platform = %platform,
                                    "Ignoring ImMessageReceived for unknown platform"
                                );
                                continue;
                            };
                            let msg = InboundMessage {
                                platform: p,
                                chat_id: im_chat_id,
                                sender_id,
                                text,
                                msg_id,
                                timestamp,
                            };
                            let r = r.clone();
                            tokio::spawn(async move {
                                r.handle_inbound(msg).await;
                            });
                        }
                    }
                });
            }
            _ => {
                tracing::warn!(
                    category = "im",
                    "EventBus not available — IM router will not receive inbound messages"
                );
            }
        }

        // Reload persisted bridges: each platform's credential set was saved by
        // `create_bridge_handler` so the bridge auto-starts after a server
        // restart. Reload happens AFTER the router is built + subscribed (so the
        // registry exists to receive the rebuilt bridges) and BEFORE the router
        // is published into `im_router` (so handlers can't observe a half-loaded
        // registry). Single-bridge failure is warned + skipped inside
        // reload_persisted_bridges — it does not block server startup. No bus
        // means no spawn target; the persisted rows remain on disk for next boot.
        match self.core.event_bus.clone() {
            Some(bus) => {
                crate::handlers::im_bridges::reload_persisted_bridges(
                    &router,
                    router.store(),
                    &bus,
                )
                .await;
            }
            _ => {
                tracing::warn!(
                    category = "im",
                    "EventBus not available — persisted IM bridges skipped this boot (rows remain on disk)"
                );
            }
        }

        // Publish IM as a notification channel. Agents route by channel *name*
        // (`notify.channels`), so being a channel is what makes "IM" appear in
        // the editor's notify picker — and it is the only way a run's outcome
        // can reach a bound chat, since the executor has no session concept and
        // cannot address one directly. Registered here, after the persisted
        // bridges reload, so the registry the channel reads from is populated.
        {
            let im_channel: Arc<dyn neomind_messages::channels::MessageChannel> = Arc::new(
                neomind_messages::im_bridge::channel::ImChannel::new(router.clone()),
            );
            let channel_registry = self.message_manager().channels().await;
            channel_registry.read().await.register(im_channel).await;
            tracing::info!(
                category = "im",
                channel = neomind_messages::im_bridge::channel::IM_CHANNEL_NAME,
                "IM registered as a notification channel"
            );
        }

        *self.im_router.write().await = Some(router);
        tracing::info!(category = "im", "IM router started");

        // Periodic IM session & invite expiry cleanup.
        {
            let shutdown_token = self.shutdown_token.clone();
            tokio::spawn(async move {
                let mut interval = tokio::time::interval(std::time::Duration::from_secs(3600));
                // Skip the immediate first tick to avoid contending with startup I/O.
                interval.tick().await;
                let ttl_secs: i64 = 7 * 86400;
                loop {
                    tokio::select! {
                        _ = shutdown_token.cancelled() => {
                            tracing::info!(category = "im", "IM expiry cleanup task shutting down");
                            break;
                        }
                        _ = interval.tick() => {}
                    }
                    let now_secs = std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .map(|d| d.as_secs() as i64)
                        .unwrap_or(0);
                    let cutoff = now_secs - ttl_secs;
                    match store_for_cleanup.evict_expired(cutoff) {
                        Ok(n) if n > 0 => {
                            tracing::info!(
                                category = "im",
                                removed = n,
                                "IM session expiry cleanup removed stale records"
                            );
                        }
                        Ok(_) => {}
                        Err(e) => {
                            tracing::warn!(
                                category = "im",
                                error = %e,
                                "IM session expiry cleanup failed — stale sessions may accumulate"
                            );
                        }
                    }
                    match store_for_cleanup.prune_expired_invites(
                        neomind_messages::im_bridge::session_store::DEFAULT_INVITE_TTL_SECS,
                    ) {
                        Ok(n) if n > 0 => {
                            tracing::info!(
                                category = "im",
                                removed = n,
                                "IM invite expiry cleanup removed expired tokens"
                            );
                        }
                        Ok(_) => {}
                        Err(e) => {
                            tracing::warn!(
                                category = "im",
                                error = %e,
                                "IM invite expiry cleanup failed"
                            );
                        }
                    }
                }
            });
        }

        Ok(())
    }

    /// Initialize AI Agent event listener.
    ///
    /// Starts a background task that listens for device events and triggers
    /// event-scheduled agents via the clean-slate coordinator.
    pub async fn init_agent_events(&self) {
        // Prevent duplicate initialization
        if self
            .agent_events_initialized
            .fetch_or(true, std::sync::atomic::Ordering::Relaxed)
        {
            tracing::debug!("Agent event listener already initialized, skipping");
            return;
        }

        let runtime = match self.require_clean_slate().await {
            Ok(rt) => rt,
            Err(e) => {
                tracing::warn!("Agent event listener not started: {}", e.message);
                return;
            }
        };

        let event_bus = match &self.core.event_bus {
            Some(bus) => bus.clone(),
            _ => {
                tracing::warn!("Agent event listener not started: event_bus not available");
                return;
            }
        };

        // Cleanup agents stuck in Executing status on startup synchronously so
        // they are recovered BEFORE `start_agent_manager()` starts the scheduler.
        for (spec, _) in runtime.list() {
            if !matches!(
                runtime.runtime_status(&spec.id),
                Some(neomind_ai_agent::AgentStatus::Executing)
            ) {
                continue;
            }
            tracing::warn!(
                agent_id = %spec.id,
                agent_name = %spec.name,
                "Agent stuck in Executing status on startup, resetting to Active"
            );
            let _ = runtime.set_agent_status(&spec.id, neomind_ai_agent::AgentStatus::Active);
        }

        let bridge = Arc::new(crate::agent_events::AgentEventBridge::new(runtime));
        let shutdown = self.shutdown_token.clone();

        tokio::spawn(async move {
            let mut rx = event_bus.subscribe();
            tracing::info!("Agent event listener started - monitoring for event-triggered agents");

            loop {
                let maybe_ev = tokio::select! {
                    _ = shutdown.cancelled() => {
                        tracing::info!("Agent event listener stopping on server shutdown");
                        break;
                    }
                    ev = rx.recv() => ev,
                };
                let Some((event, _metadata)) = maybe_ev else {
                    break;
                };
                match event {
                    neomind_core::NeoMindEvent::DeviceMetric {
                        device_id,
                        metric,
                        timestamp,
                        is_virtual,
                        ..
                    } => {
                        // Upstream AI agent published metrics (`ai:{agent_id}:{field}`, always
                        // marked `is_virtual: Some(true)`) route to downstream Event agents
                        // subscribing to `ai` sources. Self-trigger and storm guards are enforced
                        // inside `AgentEventBridge`.
                        if is_virtual.unwrap_or(false) {
                            if let Some(agent_id) = device_id.strip_prefix("ai:") {
                                bridge
                                    .check_and_trigger("ai", agent_id, &metric, timestamp)
                                    .await;
                                continue;
                            }
                            tracing::debug!(
                                device_id = %device_id,
                                metric = %metric,
                                "skipping event-agent trigger for virtual metric (feedback-loop guard)"
                            );
                            continue;
                        }
                        bridge
                            .check_and_trigger("device", &device_id, &metric, timestamp)
                            .await;
                    }
                    neomind_core::NeoMindEvent::ExtensionOutput {
                        extension_id,
                        output_name,
                        timestamp,
                        ..
                    } => {
                        bridge
                            .check_and_trigger("extension", &extension_id, &output_name, timestamp)
                            .await;
                    }
                    _ => {}
                }
            }
        });
    }
}

/// Rebuild the ToolRegistry disabled set from the persisted ExtensionRecord
/// state and push it live. Built-in tools are never disabled; only extension
/// tools whose parent extension is `ai_enabled=false` (AI master off) or whose
/// command name appears in `disabled_commands` (per-command off) are hidden.
/// Run/load `enabled` is not consulted here.
///
/// Called at startup (after extensions load + tool registry finalized) and
/// after every AI / per-command toggle API call. Cheap: O(n_extensions × n_commands).
async fn apply_persisted_tool_disabled_state(
    runtime: &neomind_core::extension::ExtensionRuntime,
    tool_registry: &std::sync::Arc<neomind_agent::toolkit::ToolRegistry>,
) {
    use std::collections::HashSet;

    let records =
        match neomind_storage::ExtensionStore::open(crate::server::paths::extension_store_path()) {
            Ok(store) => store.load_all().unwrap_or_default(),
            Err(e) => {
                tracing::warn!(
                    error = %e,
                    "Failed to open extension store for tool-disable bootstrap; all tools enabled"
                );
                return;
            }
        };

    let mut disabled: HashSet<String> = HashSet::new();
    for r in records {
        if r.uninstalled {
            continue;
        }
        // Same AI visibility the capability catalog uses (NM-247).
        neomind_core::extension::set_instance_ai_visibility(
            &r.id,
            r.ai_enabled,
            r.disabled_commands.clone(),
        );
        if !r.ai_enabled {
            // AI master off: enumerate live commands to materialize tool names.
            if let Some(info) = runtime.get(&r.id).await {
                for cmd in &info.commands {
                    disabled.insert(format!("{}:{}", r.id, cmd.name));
                }
            }
            continue;
        }
        for cmd_name in &r.disabled_commands {
            disabled.insert(format!("{}:{}", r.id, cmd_name));
        }
        // Author-declared hidden commands (ai_exposed=false in the live
        // descriptor) are always hidden — admin toggles cannot override.
        if let Some(info) = runtime.get(&r.id).await {
            for cmd in &info.commands {
                if !cmd.ai_exposed {
                    disabled.insert(format!("{}:{}", r.id, cmd.name));
                }
            }
        }
    }

    if disabled.is_empty() {
        tracing::debug!(
            category = "ai",
            "Tool-disable bootstrap: all extension tools enabled"
        );
    } else {
        tracing::info!(
            category = "ai",
            count = disabled.len(),
            "Tool-disable bootstrap: hiding disabled extension tools from LLM"
        );
    }
    tool_registry.set_disabled(disabled);
}

// Note: Default implementation removed because ServerState::new() is now async
// to support persistent device registry initialization.

/// Production `AgentRunner` adapter that forwards to `SessionManager`.
///
/// Used by `start_im_router` (Task 9) to bind the IM bridge to the real agent
/// backend. The aggregation pattern mirrors the canonical HTTP chat handler in
/// `handlers/sessions.rs:757-781`: append `AgentEvent::Content` chunks, break
/// on `AgentEvent::End`, ignore everything else (Thinking/ToolCall*/Warning).
///
/// Deliberately no unit test — `SessionManager` cannot have its LLM backend
/// injected in-process (by design), so the adapter is exercised end-to-end in
/// Task 11 via an `EchoRunner` mock instead.
pub struct SessionManagerAgentRunner {
    sm: Arc<SessionManager>,
}

impl SessionManagerAgentRunner {
    pub fn new(sm: Arc<SessionManager>) -> Self {
        Self { sm }
    }
}

#[async_trait::async_trait]
impl neomind_messages::im_bridge::AgentRunner for SessionManagerAgentRunner {
    async fn create_session(&self) -> anyhow::Result<String> {
        self.create_session_for_agent(None, None).await
    }

    async fn create_session_for_agent(
        &self,
        agent_id: Option<&str>,
        role_prompt: Option<&str>,
    ) -> anyhow::Result<String> {
        let mut opts = neomind_agent::CreateSessionOptions::default();
        if let Some(suffix) = role_prompt.filter(|s| !s.trim().is_empty()) {
            opts.system_prompt_suffix = Some(suffix.to_string());
        }
        let session_id = self.sm.create_session_with_options(opts).await?;
        let owner = agent_id
            .filter(|id| !id.trim().is_empty())
            .map(|id| format!("system:im:{id}"))
            .unwrap_or_else(|| "system:im".to_string());
        self.sm.set_session_owner(&session_id, &owner);
        Ok(session_id)
    }

    async fn persist(&self, session_id: &str) -> anyhow::Result<()> {
        // Called by the IM router when it abandons a run on the hard
        // timeout — the dropped run future's per-round persist never
        // executes, so the in-memory turn (user message included) is
        // snapshotted here instead.
        self.sm.persist_history(session_id).await?;
        Ok(())
    }

    async fn run(&self, session_id: &str, text: &str) -> anyhow::Result<String> {
        use futures::StreamExt as _;
        // backend_id=None → use the session's currently-active backend.
        // selected_skills=&[] → no pinned skills for this turn.
        let stream = self
            .sm
            .process_message_events_with_backend_and_skills(
                session_id, text, None, None, None, None,
            )
            .await?;
        let mut s = stream;
        let mut out = String::new();
        let mut last_error: Option<String> = None;
        while let Some(ev) = s.next().await {
            match ev {
                neomind_agent::AgentEvent::Content { content } => out.push_str(&content),
                neomind_agent::AgentEvent::TransientIntermediateEnd => out.clear(),
                // gotcha #10: capture the error instead of dropping it — if the
                // stream errors before any Content chunk, `out` would stay empty,
                // the router would reply "" → Telegram 400 → reply() silently
                // swallowed, leaving the user stuck on "思考中…".
                neomind_agent::AgentEvent::Error { message } => last_error = Some(message),
                neomind_agent::AgentEvent::End { .. } => break,
                _ => {}
            }
        }
        // gotcha #10: never return empty silently — surface the error text so
        // the router replies something instead of empty→400→silent. When content
        // was produced we keep it as-is (an error mid-stream after partial output
        // is still useful to the user).
        if out.is_empty()
            && let Some(msg) = last_error
        {
            out = format!("（处理失败：{msg}）");
        }

        // Persist the turn. The session manager keeps a running conversation in
        // memory and writes it only when someone asks — the HTTP chat path does
        // that after its stream, the WS path on disconnect, and this path did
        // neither. So a conversation you had over Telegram lived until the next
        // restart and then showed as an empty one: the session row is written at
        // creation and survives, while its messages never reached sessions.redb.
        //
        // Persisted even when the reply failed: the user's own message is part
        // of the conversation either way, and losing it is what makes a restart
        // look like the chat was wiped.
        if let Err(e) = self.sm.persist_history(session_id).await {
            tracing::warn!(
                category = "im",
                session_id = %session_id,
                error = %e,
                "Failed to persist the IM conversation"
            );
        }

        Ok(out)
    }
}

#[cfg(test)]
mod im_persistence_tests {
    use super::*;
    // create_session and run live on the trait, not on the struct.
    use neomind_messages::im_bridge::AgentRunner as _;

    /// An IM conversation has to survive a restart.
    ///
    /// The session manager holds a running conversation in memory and writes it
    /// only when asked. The HTTP chat path asks after its stream, the WS path on
    /// disconnect — this adapter asked never, so a chat held over Telegram lived
    /// until the next restart and then showed as an empty conversation: the
    /// session row is written at creation and survives, while the messages never
    /// reached `sessions.redb`.
    #[tokio::test]
    async fn an_im_turn_survives_a_restart() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("sessions.redb");

        let session_id = {
            let sm =
                Arc::new(neomind_agent::SessionManager::with_path(&path).expect("session store"));
            let runner = SessionManagerAgentRunner::new(sm);
            let sid = runner.create_session().await.expect("create session");
            // No LLM backend is configured here, so the reply comes back as an
            // error message. That is deliberate: the user's own message has to
            // reach the disk however the answer went, and a run that only
            // persisted on success would still lose the conversation whenever
            // the model was unreachable.
            let _ = runner.run(&sid, "冷库现在怎么样").await;
            sid
        };

        // "Restart": a fresh manager over the same file, with nothing in memory.
        let reopened =
            neomind_agent::SessionManager::with_path(&path).expect("reopen session store");
        let history = reopened.get_history(&session_id).await.expect("history");
        assert!(
            history.iter().any(|m| m.content.contains("冷库现在怎么样")),
            "the user's message must outlive a restart; got {} message(s): {history:?}",
            history.len()
        );
    }
}

#[cfg(test)]
mod boot_resilience_tests {
    use super::*;

    /// A corrupt extensions.redb (SD-card rot, partial write on power loss)
    /// must NOT panic the boot — the pre-fix `.expect()` here turned one bad
    /// file into a systemd restart loop that killed the whole server. The
    /// resilient open degrades to an isolated temp store that still works.
    #[test]
    fn corrupt_extension_store_degrades_instead_of_panicking() {
        let dir = tempfile::tempdir().unwrap();
        let corrupt = dir.path().join("extensions.redb");
        // Garbage that exists but is not a redb file: open() must fail.
        std::fs::write(&corrupt, b"this is definitely not a redb database").unwrap();

        let store = open_extension_store_resilient(corrupt.clone());

        // The fallback store is functional: save + read-back roundtrip.
        let record = neomind_storage::extensions::ExtensionRecord {
            id: "ext-1".into(),
            name: "Test".into(),
            file_path: "/tmp/x.nep".into(),
            extension_type: "native".into(),
            version: "1.0".into(),
            description: None,
            author: None,
            auto_start: false,
            enabled: true,
            ai_enabled: true,
            uninstalled: false,
            disabled_commands: vec![],
            config: None,
            checksum: None,
            frontend_path: None,
            last_error: None,
            last_error_at: None,
            health_status: "healthy".into(),
            updated_at: 0,
            registered_at: 0,
        };
        store.save(&record).unwrap();
        assert!(
            store.load("ext-1").unwrap().is_some(),
            "fallback store must be usable"
        );

        // The corrupt original must be left untouched for manual repair.
        let bytes = std::fs::read(&corrupt).unwrap();
        assert_eq!(bytes, b"this is definitely not a redb database");
    }

    /// Same contract for the frontend component store: an unusable base dir
    /// (here: a FILE where the dir should be) degrades to a temp dir.
    #[test]
    fn unusable_frontend_dir_degrades_to_temp() {
        let dir = tempfile::tempdir().unwrap();
        let not_a_dir = dir.path().join("frontend-components");
        std::fs::write(&not_a_dir, b"i am a file").unwrap();

        let store = open_frontend_component_store_resilient(not_a_dir.clone());
        // Functional check: the fallback answers queries (empty, not broken).
        assert!(store.list_all().unwrap().is_empty());
    }

    /// Happy path must be unchanged: a healthy store opens at the requested
    /// path (no silent temp fallback for good disks).
    #[test]
    fn healthy_extension_store_opens_in_place() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("extensions.redb");
        let store = open_extension_store_resilient(path.clone());
        // The healthy store persists at the requested path: save, then reopen
        // through the same resilient helper and read back.
        let record = neomind_storage::extensions::ExtensionRecord {
            id: "ext-2".into(),
            name: "Healthy".into(),
            file_path: "/tmp/y.nep".into(),
            extension_type: "native".into(),
            version: "1.0".into(),
            description: None,
            author: None,
            auto_start: false,
            enabled: true,
            ai_enabled: true,
            uninstalled: false,
            disabled_commands: vec![],
            config: None,
            checksum: None,
            frontend_path: None,
            last_error: None,
            last_error_at: None,
            health_status: "healthy".into(),
            updated_at: 0,
            registered_at: 0,
        };
        store.save(&record).unwrap();
        drop(store);
        let reopened = open_extension_store_resilient(path.clone());
        assert!(
            reopened.load("ext-2").unwrap().is_some(),
            "record must persist at the requested path, not in a temp fallback"
        );
    }
}

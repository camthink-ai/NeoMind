//! Isolated Extension Manager
//!
//! This module provides a manager for process-isolated extensions that works
//! alongside the standard ExtensionRegistry. It allows extensions to be loaded
//! in isolated mode without modifying the core registry structure.
//!
//! # Architecture
//!
//! ```text
//! ┌─────────────────────────────────────────────────────────────┐
//! │                     API Layer                                │
//! │  (checks IsolatedExtensionManager first, then Registry)     │
//! └─────────────────────────────────────────────────────────────┘
//!           │                              │
//!           ▼                              ▼
//! ┌─────────────────────────┐    ┌─────────────────────────┐
//! │ IsolatedExtensionManager │    │   ExtensionRegistry     │
//! │ - Manages isolated exts  │    │ - Manages in-process    │
//! │ - Process lifecycle      │    │ - Standard loading      │
//! │ - IPC communication      │    │ - Direct calls          │
//! └─────────────────────────┘    └─────────────────────────┘
//! ```

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use parking_lot::RwLock;
use tokio::sync::RwLock as AsyncRwLock;
use tokio::sync::broadcast;

use super::process::{IsolatedExtension, IsolatedExtensionConfig};
use super::{IsolatedExtensionError, IsolatedResult};
use crate::extension::event_dispatcher::EventDispatcher;
use crate::extension::loader::{IsolatedExtensionLoader, IsolatedLoaderConfig};
use crate::extension::system::{ExtensionMetadata, ExtensionMetricValue};

/// Configuration for the isolated extension manager
#[derive(Debug, Clone)]
pub struct IsolatedManagerConfig {
    /// Base configuration for isolated extensions
    pub extension_config: IsolatedExtensionConfig,
    /// Whether to use isolated mode by default
    pub isolated_by_default: bool,
    /// Extensions that should always run in isolated mode
    pub force_isolated: Vec<String>,
}

impl Default for IsolatedManagerConfig {
    fn default() -> Self {
        Self {
            extension_config: IsolatedExtensionConfig::default(),
            isolated_by_default: true,
            force_isolated: Vec::new(),
        }
    }
}

/// Information about a loaded isolated extension
#[derive(Debug, Clone)]
pub struct IsolatedExtensionInfo {
    /// Extension descriptor (unified capabilities)
    pub descriptor: crate::extension::system::ExtensionDescriptor,
    /// Path to extension binary
    pub path: PathBuf,
    /// Runtime state
    pub runtime: crate::extension::system::ExtensionRuntimeState,
}

// Keep backward-compatible accessor fields
impl IsolatedExtensionInfo {
    /// Get extension metadata
    pub fn metadata(&self) -> &ExtensionMetadata {
        &self.descriptor.metadata
    }

    /// Get extension commands
    pub fn commands(&self) -> &[crate::extension::system::ExtensionCommand] {
        &self.descriptor.commands
    }

    /// Get extension metrics
    pub fn metrics(&self) -> &[crate::extension::system::MetricDescriptor] {
        &self.descriptor.metrics
    }

    /// Check if running
    pub fn is_running(&self) -> bool {
        self.runtime.is_running
    }

    /// Get restart count
    pub fn restart_count(&self) -> u64 {
        self.runtime.restart_count
    }
}

/// Manager for process-isolated extensions
///
/// This manager handles extensions that run in separate processes,
/// providing complete isolation from the main NeoMind process.
pub struct IsolatedExtensionManager {
    /// Isolated extensions by ID
    extensions: AsyncRwLock<HashMap<String, Arc<IsolatedExtension>>>,
    /// Extension info cache
    info_cache: RwLock<HashMap<String, IsolatedExtensionInfo>>,
    /// Configuration
    config: IsolatedManagerConfig,
    /// Loader for isolated extensions
    loader: IsolatedExtensionLoader,
    /// Event dispatcher for pushing events to extensions
    event_dispatcher: Arc<EventDispatcher>,
    /// Capability provider for handling capability requests from extensions
    capability_provider:
        AsyncRwLock<Option<Arc<dyn super::super::context::ExtensionCapabilityProvider>>>,
    /// Death notification channel for monitoring extension crashes
    death_channel: (broadcast::Sender<()>, AsyncRwLock<broadcast::Receiver<()>>),
    /// Optional callback invoked after crash recovery restart, to apply saved config etc.
    /// Parameters: (extension_id, extension_path)
    #[allow(clippy::type_complexity)]
    on_crash_recovery_restart: std::sync::RwLock<Option<Arc<dyn Fn(&str, &Path) + Send + Sync>>>,
    /// Optional callback invoked when crash recovery restart fails.
    /// Parameters: (extension_id, error_message)
    #[allow(clippy::type_complexity)]
    on_crash_recovery_failed: std::sync::RwLock<Option<Arc<dyn Fn(&str, &str) + Send + Sync>>>,
    /// Optional callback invoked as soon as death monitoring detects a dead extension process.
    /// Parameters: (extension_id, crash_reason)
    #[allow(clippy::type_complexity)]
    on_extension_died: std::sync::RwLock<Option<Arc<dyn Fn(&str, Option<&str>) + Send + Sync>>>,
    /// Per-extension loading locks to prevent race conditions during concurrent loads
    /// Maps extension ID to a mutex that must be held during loading
    loading_locks: AsyncRwLock<HashMap<String, Arc<tokio::sync::Mutex<()>>>>,
    /// Set when the host runtime begins shutting down so concurrent SIGTERM/EOF
    /// signals on child extensions do not trigger crash logs or auto-restarts.
    shutting_down: std::sync::Arc<std::sync::atomic::AtomicBool>,
}

impl IsolatedExtensionManager {
    /// Create a new isolated extension manager
    pub fn new(config: IsolatedManagerConfig) -> Self {
        let loader_config = IsolatedLoaderConfig {
            isolated_config: config.extension_config.clone(),
            use_isolated_by_default: config.isolated_by_default,
            force_isolated: config.force_isolated.clone(),
        };

        // Create event dispatcher (simplified version)
        let event_dispatcher = Arc::new(EventDispatcher::new());

        // Create death notification channel
        let (death_tx, death_rx) = broadcast::channel(16);
        let death_channel = (death_tx, AsyncRwLock::new(death_rx));

        Self {
            extensions: AsyncRwLock::new(HashMap::new()),
            info_cache: RwLock::new(HashMap::new()),
            config,
            loader: IsolatedExtensionLoader::new(loader_config),
            event_dispatcher,
            capability_provider: AsyncRwLock::new(None),
            death_channel,
            loading_locks: AsyncRwLock::new(HashMap::new()),
            on_crash_recovery_restart: std::sync::RwLock::new(None),
            on_crash_recovery_failed: std::sync::RwLock::new(None),
            on_extension_died: std::sync::RwLock::new(None),
            shutting_down: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
        }
    }

    /// Create with default configuration
    pub fn with_defaults() -> Self {
        Self::new(IsolatedManagerConfig::default())
    }

    /// Set a callback to be invoked after crash recovery restart.
    /// The callback receives (extension_id, extension_path) and can apply saved config, etc.
    #[allow(clippy::type_complexity)]
    pub fn set_on_crash_recovery_restart(&self, callback: Arc<dyn Fn(&str, &Path) + Send + Sync>) {
        if let Ok(mut guard) = self.on_crash_recovery_restart.write() {
            *guard = Some(callback);
        }
    }

    /// Set a callback to be invoked when crash recovery restart fails.
    /// The callback receives (extension_id, error_message).
    #[allow(clippy::type_complexity)]
    pub fn set_on_crash_recovery_failed(&self, callback: Arc<dyn Fn(&str, &str) + Send + Sync>) {
        if let Ok(mut guard) = self.on_crash_recovery_failed.write() {
            *guard = Some(callback);
        }
    }

    /// Set a callback to be invoked when death monitoring detects that an extension process died.
    /// The callback receives (extension_id, crash_reason).
    #[allow(clippy::type_complexity)]
    pub fn set_on_extension_died(&self, callback: Arc<dyn Fn(&str, Option<&str>) + Send + Sync>) {
        if let Ok(mut guard) = self.on_extension_died.write() {
            *guard = Some(callback);
        }
    }

    /// Kill orphaned extension runner processes left over from a previous session.
    ///
    /// When NeoMind crashes or is force-killed, child `neomind-extension-runner`
    /// processes become orphans. They keep dylib files open, which can cause
    /// `dlopen()` hangs in newly spawned runners. This must be called **before**
    /// loading any extensions.
    pub fn cleanup_orphaned_runners() {
        // Find the extension runner binary name to search for
        let runner_name = if cfg!(windows) {
            "neomind-extension-runner.exe"
        } else {
            "neomind-extension-runner"
        };

        #[cfg(unix)]
        {
            use std::process::Command as StdCommand;

            // Locate candidate runner processes via `pgrep -f`.
            let pgrep_output = StdCommand::new("pgrep").arg("-f").arg(runner_name).output();
            let candidate_pids: Vec<u32> = match pgrep_output {
                Ok(o) if o.status.success() => String::from_utf8_lossy(&o.stdout)
                    .lines()
                    .filter_map(|line| line.trim().parse::<u32>().ok())
                    .collect(),
                // pgrep exits 1 when nothing matched — not an error.
                Ok(_) => Vec::new(),
                Err(e) => {
                    tracing::debug!(
                        error = %e,
                        "pgrep not available, skipping orphan cleanup"
                    );
                    return;
                }
            };

            if candidate_pids.is_empty() {
                tracing::debug!("No orphaned extension runner processes found");
                return;
            }

            let current_pid = std::process::id();

            // Edge case: when NeoMind itself runs as PID 1 (container init
            // systems, sidecar images), every live runner we spawn is also
            // reparented to PID 1, so the "PPID == 1 means orphan" heuristic
            // no longer distinguishes our own runners from real orphans. In
            // that deployment the cleanup would murder our own freshly-loaded
            // extensions, so skip and let the caller manage cleanup some other
            // way (e.g. ephemeral container restart).
            if current_pid == 1 {
                tracing::debug!(
                    candidate_count = candidate_pids.len(),
                    "Running as PID 1; cannot distinguish orphaned runners from live ones, skipping cleanup"
                );
                return;
            }

            // Kill only true orphans: processes whose parent is init (PID 1).
            // When a process's parent dies, the kernel reparents it to init,
            // so PPID == 1 is the canonical orphan signature. Live runners of
            // *any* NeoMind instance on this host have their spawning NeoMind
            // process as the parent (not init), so they are untouched — this
            // fixes the previous `pkill -f neomind-extension-runner` behavior
            // that killed every runner system-wide and broke multi-instance
            // deployments (production + staging on the same host,
            // MultiInstanceManager children, etc.).
            let mut killed = 0usize;
            for &pid in &candidate_pids {
                if pid == current_pid {
                    continue;
                }
                let ppid_output = StdCommand::new("ps")
                    .args(["-o", "ppid=", "-p", &pid.to_string()])
                    .output();
                let ppid = match ppid_output {
                    Ok(o) if o.status.success() => String::from_utf8_lossy(&o.stdout)
                        .trim()
                        .parse::<u32>()
                        .ok(),
                    // Process may have exited between pgrep and ps — ignore.
                    _ => None,
                };
                if ppid == Some(1) {
                    let _ = StdCommand::new("kill").arg(pid.to_string()).output();
                    killed += 1;
                }
                // Some(other_pid): not an orphan — owned by a live parent
                // (another NeoMind instance, an interactive shell, etc.).
                // Leave alone.
            }

            if killed > 0 {
                tracing::info!(
                    killed,
                    "Cleaned up orphaned extension runner processes (PPID == 1)"
                );
                // Give processes time to fully exit and release dylib handles.
                std::thread::sleep(std::time::Duration::from_millis(500));
            } else {
                tracing::debug!(
                    candidates = candidate_pids.len(),
                    "No orphaned (PPID == 1) extension runner processes needed cleanup"
                );
            }
        }

        #[cfg(windows)]
        {
            use std::process::Command as StdCommand;

            // Enumerate all runner processes with their parent PIDs via
            // PowerShell CIM. Windows does NOT reparent orphans to PID 1
            // like Unix; instead the dead parent PID stays in the process
            // table. We kill only processes whose parent no longer exists.
            let ps_output = StdCommand::new("powershell")
                .args([
                    "-NoProfile",
                    "-Command",
                    &format!(
                        "Get-CimInstance Win32_Process -Filter \"name='{}'\" | ForEach-Object {{ \"{{}},{{}}\" -f $_.ProcessId,$_.ParentProcessId }}",
                        runner_name
                    ),
                ])
                .output();

            let candidates: Vec<(u32, u32)> = match ps_output {
                Ok(o) if o.status.success() => String::from_utf8_lossy(&o.stdout)
                    .lines()
                    .filter_map(|line| {
                        let parts: Vec<&str> = line.trim().split(',').collect();
                        if parts.len() == 2 {
                            let pid = parts[0].parse::<u32>().ok()?;
                            let ppid = parts[1].parse::<u32>().ok()?;
                            Some((pid, ppid))
                        } else {
                            None
                        }
                    })
                    .collect(),
                _ => {
                    tracing::debug!(
                        "PowerShell not available for orphan detection, skipping cleanup"
                    );
                    return;
                }
            };

            if candidates.is_empty() {
                tracing::debug!("No orphaned extension runner processes found");
                return;
            }

            let current_pid = std::process::id();

            // Kill only true orphans: processes whose parent PID no longer
            // exists. Live runners of ANY NeoMind instance on this host have
            // a live parent, so they are untouched. This prevents the old
            // `taskkill /F /IM` behavior that killed every runner system-wide
            // and broke multi-instance deployments.
            let mut killed = 0usize;
            for &(pid, ppid) in &candidates {
                if pid == current_pid || ppid == current_pid {
                    // Our own process or a runner we spawned — skip
                    continue;
                }
                // Check if parent is still alive
                let parent_alive = StdCommand::new("tasklist")
                    .args(["/FI", &format!("PID eq {}", ppid), "/NH"])
                    .output();
                let is_orphan = match parent_alive {
                    Ok(o) => {
                        let out = String::from_utf8_lossy(&o.stdout);
                        // If tasklist reports "No tasks running" → parent dead → orphan
                        !out.contains(&ppid.to_string())
                    }
                    Err(_) => false, // Can't determine — leave alone
                };
                if is_orphan {
                    let _ = StdCommand::new("taskkill")
                        .args(["/F", "/PID", &pid.to_string()])
                        .output();
                    killed += 1;
                }
            }

            if killed > 0 {
                tracing::info!(
                    killed,
                    "Cleaned up orphaned extension runner processes (parent dead)"
                );
                std::thread::sleep(std::time::Duration::from_millis(500));
            } else {
                tracing::debug!(
                    candidates = candidates.len(),
                    "No orphaned extension runner processes needed cleanup"
                );
            }
        }
    }

    /// Start the background task that monitors extension crashes and auto-restarts them
    ///
    /// This should be called once when the manager is created, in an async context.
    pub fn start_death_monitoring(self: Arc<Self>) {
        tokio::spawn(async move {
            let mut rx = self.death_channel.1.read().await.resubscribe();

            tracing::info!("Extension death monitoring task started");

            loop {
                match rx.recv().await {
                    Ok(_) => {
                        if self
                            .shutting_down
                            .load(std::sync::atomic::Ordering::Acquire)
                        {
                            tracing::debug!(
                                "Ignoring extension death notification during shutdown"
                            );
                            break;
                        }
                        // An extension died - check all extensions and restart dead ones
                        tracing::warn!(
                            "Received extension death notification, checking for dead extensions..."
                        );

                        let extensions = self.extensions.read().await;
                        let dead_extensions: Vec<String> = extensions
                            .iter()
                            .filter(|(_, ext)| !ext.is_alive() && !ext.is_stopping())
                            .map(|(id, _)| id.clone())
                            .collect();
                        drop(extensions);

                        // Snapshot crash counters from the dead process
                        // handles into the info cache before any restart
                        // decision — this is what lets the API report
                        // "Crashed: <reason>" instead of "Stopped".
                        let mut dead_reasons: Vec<(String, Option<String>)> =
                            Vec::with_capacity(dead_extensions.len());
                        for ext_id in &dead_extensions {
                            let ext_opt = self.clone_extension(ext_id).await.ok();
                            let (crashes, reason) = match ext_opt {
                                Some(ext) => ext.crash_info().await,
                                None => (0, None),
                            };
                            dead_reasons.push((ext_id.clone(), reason.clone()));
                            let mut cache = self.info_cache.write();
                            if let Some(info) = cache.get_mut(ext_id) {
                                info.runtime.consecutive_crashes = crashes;
                                info.runtime.last_crash_reason = reason;
                                info.runtime.is_running = false;
                            }
                        }
                        if let Ok(guard) = self.on_extension_died.read() {
                            if let Some(ref callback) = *guard {
                                for (ext_id, reason) in &dead_reasons {
                                    callback(ext_id, reason.as_deref());
                                }
                            }
                        }

                        for ext_id in dead_extensions {
                            if self.is_shutting_down() {
                                tracing::debug!(
                                    extension_id = %ext_id,
                                    "Skipping extension auto-restart during shutdown"
                                );
                                break;
                            }
                            let restart_decision = {
                                let info_cache = self.info_cache.read();
                                info_cache.get(&ext_id).map(|info| {
                                    self.restart_policy_decision(
                                        info,
                                        chrono::Utc::now().timestamp(),
                                    )
                                })
                            };

                            let Some((policy_allows_restart, cooldown_wait_secs)) =
                                restart_decision
                            else {
                                continue;
                            };

                            if !policy_allows_restart {
                                tracing::warn!(
                                    extension_id = %ext_id,
                                    "Auto-restart skipped: policy limit reached (max_attempts={}, cooldown={}s)",
                                    self.config.extension_config.max_restart_attempts,
                                    self.config.extension_config.restart_cooldown_secs
                                );
                                self.notify_extension_unloaded(&ext_id).await;
                                self.notify_crash_recovery_failed(
                                    &ext_id,
                                    "Crash recovery skipped: restart policy limit reached",
                                );
                                continue;
                            }

                            if cooldown_wait_secs > 0 {
                                tracing::info!(
                                    extension_id = %ext_id,
                                    wait_secs = cooldown_wait_secs,
                                    "Extension crashed within restart cooldown, sleeping before auto-restart"
                                );
                                tokio::time::sleep(std::time::Duration::from_secs(
                                    cooldown_wait_secs,
                                ))
                                .await;

                                // Re-verify the extension was not unloaded or already restarted while sleeping
                                if self.is_shutting_down()
                                    || !self.info_cache.read().contains_key(&ext_id)
                                {
                                    tracing::debug!(
                                        extension_id = %ext_id,
                                        "Extension unloaded or shutting down during restart cooldown, cancelling auto-restart"
                                    );
                                    continue;
                                }
                                if self
                                    .extensions
                                    .read()
                                    .await
                                    .get(&ext_id)
                                    .map(|ext| ext.is_alive())
                                    .unwrap_or(false)
                                {
                                    tracing::debug!(
                                        extension_id = %ext_id,
                                        "Extension already alive after restart cooldown, skipping auto-restart"
                                    );
                                    continue;
                                }
                            }

                            tracing::warn!(extension_id = %ext_id, "Extension died, attempting auto-restart...");

                            // Acquire the per-extension loading lock BEFORE re-reading info_cache/extensions
                            // so unload()/load()/try_lazy_restart() cannot race on the same extension ID.
                            let loading_lock = {
                                let mut locks = self.loading_locks.write().await;
                                locks
                                    .entry(ext_id.clone())
                                    .or_insert_with(|| Arc::new(tokio::sync::Mutex::new(())))
                                    .clone()
                            };
                            enum CrashRecoveryOutcome {
                                Skipped,
                                PolicyLimitReached,
                                Restarted(std::path::PathBuf),
                                Failed(String),
                            }
                            let outcome = {
                                let _guard = loading_lock.lock().await;
                                let res = if self.is_shutting_down() {
                                    CrashRecoveryOutcome::Skipped
                                } else {
                                    // Re-verify under loading_lock so concurrent try_lazy_restart / unload
                                    // cannot overflow max_restart_attempts or misreport unloaded extensions.
                                    let locked_decision = {
                                        let info_cache = self.info_cache.read();
                                        info_cache.get(&ext_id).map(|info| {
                                            let (allowed, _) = self.restart_policy_decision(
                                                info,
                                                chrono::Utc::now().timestamp(),
                                            );
                                            (allowed, info.path.clone())
                                        })
                                    };
                                    match locked_decision {
                                        None => {
                                            tracing::debug!(
                                                extension_id = %ext_id,
                                                "Extension unloaded before auto-restart; skipping recovery"
                                            );
                                            CrashRecoveryOutcome::Skipped
                                        }
                                        Some((false, _)) => {
                                            tracing::warn!(
                                                extension_id = %ext_id,
                                                "Auto-restart skipped under lock: policy limit reached"
                                            );
                                            CrashRecoveryOutcome::PolicyLimitReached
                                        }
                                        Some((true, path)) => {
                                            let already_alive = self
                                                .extensions
                                                .read()
                                                .await
                                                .get(&ext_id)
                                                .map(|ext| ext.is_alive())
                                                .unwrap_or(false);
                                            if already_alive {
                                                tracing::debug!(
                                                    extension_id = %ext_id,
                                                    "Extension already alive after acquiring loading lock, skipping auto-restart"
                                                );
                                                CrashRecoveryOutcome::Skipped
                                            } else {
                                                // Remove and stop any old dead/stale handle before spawning the new one
                                                let old_ext_opt =
                                                    self.extensions.write().await.remove(&ext_id);
                                                if let Some(old_ext) = old_ext_opt {
                                                    old_ext.mark_stopping();
                                                    let _ = old_ext.stop().await;
                                                    self.notify_extension_unloaded(&ext_id).await;
                                                }
                                                // Call load_internal directly while holding loading_lock.
                                                match self
                                                    .load_internal(&path, Some(ext_id.as_str()))
                                                    .await
                                                {
                                                    Ok(_) => {
                                                        let ext_opt = self
                                                            .extensions
                                                            .read()
                                                            .await
                                                            .get(&ext_id)
                                                            .cloned();
                                                        if let Some(ext) = ext_opt {
                                                            match ext.health_check().await {
                                                                Ok(true) => {
                                                                    tracing::info!(
                                                                        extension_id = %ext_id,
                                                                        "Post-restart health check passed"
                                                                    );
                                                                }
                                                                Ok(false) | Err(_) => {
                                                                    tracing::warn!(
                                                                        extension_id = %ext_id,
                                                                        "Post-restart health check failed, extension may not be fully ready"
                                                                    );
                                                                }
                                                            }
                                                        }
                                                        let restart_count = {
                                                            let now =
                                                                chrono::Utc::now().timestamp();
                                                            let mut info_cache =
                                                                self.info_cache.write();
                                                            if let Some(info) =
                                                                info_cache.get_mut(&ext_id)
                                                            {
                                                                let decayed =
                                                                    Self::decayed_restart_count(
                                                                        info, now,
                                                                    );
                                                                info.runtime.last_restart_at =
                                                                    Some(now);
                                                                info.runtime.restart_count =
                                                                    decayed + 1;
                                                                info.runtime.restart_count
                                                            } else {
                                                                0
                                                            }
                                                        };
                                                        tracing::info!(
                                                            extension_id = %ext_id,
                                                            restart_count,
                                                            "Successfully restarted extension after crash"
                                                        );
                                                        CrashRecoveryOutcome::Restarted(path)
                                                    }
                                                    Err(e) => {
                                                        tracing::error!(
                                                            extension_id = %ext_id,
                                                            error = %e,
                                                            "Failed to restart extension after crash"
                                                        );
                                                        CrashRecoveryOutcome::Failed(e.to_string())
                                                    }
                                                }
                                            }
                                        }
                                    }
                                };
                                self.release_loading_lock_if_idle(&ext_id, &loading_lock)
                                    .await;
                                res
                            };
                            match outcome {
                                CrashRecoveryOutcome::Skipped => {}
                                CrashRecoveryOutcome::PolicyLimitReached => {
                                    self.notify_extension_unloaded(&ext_id).await;
                                    self.notify_crash_recovery_failed(
                                        &ext_id,
                                        "Crash recovery skipped: restart policy limit reached",
                                    );
                                }
                                CrashRecoveryOutcome::Restarted(path) => {
                                    if let Ok(guard) = self.on_crash_recovery_restart.read()
                                        && let Some(ref callback) = *guard
                                    {
                                        callback(&ext_id, &path);
                                    }
                                }
                                CrashRecoveryOutcome::Failed(msg) => {
                                    self.notify_extension_unloaded(&ext_id).await;
                                    self.notify_crash_recovery_failed(&ext_id, &msg);
                                }
                            }
                        }
                    }
                    Err(e) => {
                        tracing::error!(error = %e, "Death monitoring channel error, restarting task");
                        // Resubscribe and continue
                        rx = self.death_channel.1.read().await.resubscribe();
                    }
                }
            }
        });
    }

    /// Set the capability provider for handling capability requests from extensions
    pub async fn set_capability_provider(
        &self,
        provider: Arc<dyn super::super::context::ExtensionCapabilityProvider>,
    ) {
        *self.capability_provider.write().await = Some(provider.clone());

        // Update all existing extensions
        let extensions = self.extensions.read().await;
        for ext in extensions.values() {
            ext.set_capability_provider(provider.clone());
        }
    }

    /// Notify the installed capability provider that an extension was unloaded
    /// so stateful providers (e.g. dynamic event subscriptions) release resources.
    pub async fn notify_extension_unloaded(&self, extension_id: &str) {
        if let Some(provider) = self.capability_provider.read().await.as_ref() {
            provider.on_extension_unloaded(extension_id);
        }
    }

    /// Get the event dispatcher
    pub fn event_dispatcher(&self) -> Arc<EventDispatcher> {
        self.event_dispatcher.clone()
    }

    /// Check if an extension should use isolated mode
    pub fn should_use_isolated(&self, extension_id: &str) -> bool {
        self.loader.should_use_isolated(extension_id)
    }

    /// Read extension ID from manifest.json without spawning a process
    ///
    /// This is used to acquire a loading lock BEFORE spawning to prevent
    /// race conditions where multiple concurrent loads could spawn duplicate processes.
    fn read_extension_id_from_manifest(path: &Path) -> Option<String> {
        // Walk up to 4 ancestor dirs so both .nep layouts
        // (binaries/<platform>/ext.dylib) and legacy layouts (ext.dylib) are found
        // without aborting early if a shallow path has fewer ancestors.
        let mut dir = path.parent();
        for _ in 0..4 {
            let current = match dir {
                Some(d) => d,
                None => break,
            };
            let manifest_path = current.join("manifest.json");
            if manifest_path.is_file()
                && let Ok(content) = std::fs::read_to_string(&manifest_path)
                && let Ok(manifest) = serde_json::from_str::<serde_json::Value>(&content)
                && let Some(id) = manifest.get("id").and_then(|v| v.as_str())
            {
                tracing::debug!(
                    manifest_path = %manifest_path.display(),
                    extension_id = %id,
                    "Read extension ID from manifest.json for loading lock"
                );
                return Some(id.to_string());
            }
            dir = current.parent();
        }

        None
    }

    /// Load an extension in isolated mode
    ///
    /// This method uses a per-extension loading lock to prevent race conditions
    /// where multiple concurrent requests could spawn duplicate extension processes.
    pub async fn load(&self, path: &Path) -> IsolatedResult<ExtensionMetadata> {
        self.load_with_expected_id(path, None).await
    }

    /// Load an extension in isolated mode, verifying the binary metadata ID
    /// against `expected_id` (falling back to `manifest.json` when `None`).
    pub async fn load_with_expected_id(
        &self,
        path: &Path,
        expected_id: Option<&str>,
    ) -> IsolatedResult<ExtensionMetadata> {
        tracing::debug!(
            path = %path.display(),
            expected_id = ?expected_id,
            "Loading extension in isolated mode"
        );

        // 🔒 CRITICAL: Acquire a per-extension loading lock BEFORE spawning.
        let preloaded_id = expected_id
            .map(str::to_string)
            .or_else(|| Self::read_extension_id_from_manifest(path));

        if let Some(ref id) = preloaded_id {
            // Check if already loaded before acquiring lock (fast path)
            if self.extensions.read().await.contains_key(id) {
                tracing::debug!(
                    extension_id = %id,
                    "Extension already loaded (fast path check), returning existing metadata"
                );
                let info = self.info_cache.read().get(id).cloned();
                if let Some(info) = info {
                    return Ok(info.descriptor.metadata);
                }
            }

            // Get or create a loading lock for this extension ID
            let loading_lock = {
                let mut locks = self.loading_locks.write().await;
                locks
                    .entry(id.clone())
                    .or_insert_with(|| Arc::new(tokio::sync::Mutex::new(())))
                    .clone()
            };

            // Acquire the loading lock - this will wait if another load is in progress
            let _guard = loading_lock.lock().await;

            // Double-check: extension might have been loaded while we waited for the lock
            if self.extensions.read().await.contains_key(id) {
                tracing::debug!(
                    extension_id = %id,
                    "Extension already loaded (loaded by concurrent request while waiting for lock), skipping duplicate load"
                );
                let info = self.info_cache.read().get(id).cloned();
                return info.map(|i| i.descriptor.metadata).ok_or_else(|| {
                    IsolatedExtensionError::IpcError(format!(
                        "Extension {} metadata not found in cache after load",
                        id
                    ))
                });
            }

            // Now safe to spawn - we hold the lock and extension is not loaded
            let effective_expected = expected_id.or(Some(id.as_str()));
            let result = self.load_internal(path, effective_expected).await;
            if result.is_err() {
                // Clean up loading lock on failure only while still holding the guard
                // and only if no concurrent waiter holds a reference to this mutex.
                self.release_loading_lock_if_idle(id, &loading_lock).await;
            }
            return result;
        }

        // Fallback: couldn't read ID from manifest, load directly (legacy behavior)
        // This path doesn't have the same race condition protection but maintains compatibility
        tracing::warn!(
            path = %path.display(),
            "Could not read extension ID from manifest.json, loading without pre-lock (may have race condition)"
        );
        self.load_internal(path, expected_id).await
    }

    /// Internal load implementation - called after lock is acquired
    async fn load_internal(
        &self,
        path: &Path,
        expected_id: Option<&str>,
    ) -> IsolatedResult<ExtensionMetadata> {
        if self
            .shutting_down
            .load(std::sync::atomic::Ordering::Acquire)
        {
            return Err(IsolatedExtensionError::IpcError(
                "Extension manager is shutting down".to_string(),
            ));
        }

        let loaded = self.loader.load_isolated(path).await?;

        if self
            .shutting_down
            .load(std::sync::atomic::Ordering::Acquire)
        {
            loaded.mark_stopping();
            let _ = loaded.stop().await;
            return Err(IsolatedExtensionError::IpcError(
                "Extension manager is shutting down".to_string(),
            ));
        }

        // Get the complete descriptor
        let descriptor = loaded.descriptor().await.ok_or_else(|| {
            IsolatedExtensionError::SpawnFailed("Failed to get extension descriptor".to_string())
        })?;

        let id = descriptor.id().to_string();

        if let Some(expected) = expected_id
            && id != expected
        {
            tracing::error!(
                expected_id = %expected,
                binary_id = %id,
                path = %path.display(),
                "Extension binary metadata ID does not match manifest ID — refusing load"
            );
            loaded.mark_stopping();
            let _ = loaded.stop().await;
            return Err(IsolatedExtensionError::SpawnFailed(format!(
                "Extension binary metadata id '{}' does not match manifest id '{}'",
                id, expected
            )));
        }

        // Get event subscriptions from extension
        tracing::debug!(
            extension_id = %id,
            "Getting event subscriptions from extension"
        );
        let event_types = match loaded.get_event_subscriptions().await {
            Ok(types) => {
                tracing::debug!(
                    extension_id = %id,
                    event_types = ?types,
                    "Got event subscriptions from extension"
                );
                types
            }
            Err(e) => {
                tracing::warn!(
                    extension_id = %id,
                    error = %e,
                    "Failed to get event subscriptions from extension"
                );
                vec![]
            }
        };

        // Get event push channel from extension
        let event_push_channel = loaded.get_event_push_channel().await;

        // Register extension with event dispatcher
        if let Some(channel) = event_push_channel {
            self.event_dispatcher
                .register_isolated_extension(id.clone(), event_types, channel);
        } else {
            tracing::warn!(
                extension_id = %id,
                "No event push channel available for extension"
            );
        }

        // Store extension (re-check shutting_down under the extensions write lock
        // so mark_all_stopping()/stop_all() cannot miss a concurrent insert).
        {
            let mut exts = self.extensions.write().await;
            if self.shutting_down.load(std::sync::atomic::Ordering::SeqCst) {
                drop(exts);
                self.event_dispatcher.unregister_extension(&id);
                loaded.mark_stopping();
                let _ = loaded.stop().await;
                return Err(IsolatedExtensionError::IpcError(
                    "Extension manager is shutting down".to_string(),
                ));
            }
            exts.insert(id.clone(), loaded.clone());
        }

        // Re-check shutting_down before spawning background monitor or populating info_cache.
        if self.shutting_down.load(std::sync::atomic::Ordering::SeqCst) {
            self.extensions.write().await.remove(&id);
            self.event_dispatcher.unregister_extension(&id);
            loaded.mark_stopping();
            let _ = loaded.stop().await;
            return Err(IsolatedExtensionError::IpcError(
                "Extension manager is shutting down".to_string(),
            ));
        }

        // Liveness probe: converts hung-but-alive processes into crashes the
        // death monitor below already knows how to handle.
        loaded.spawn_health_monitor();

        // Set capability provider if configured
        if let Some(provider) = self.capability_provider.read().await.as_ref() {
            loaded.set_capability_provider(provider.clone());
        }

        // Always set up death notification for auto-restart, even when no capability provider is set
        loaded
            .set_death_notification(self.death_channel.0.clone())
            .await;

        // Create runtime state.
        //
        // CRASH-LOOP TRACKING PRESERVATION: when the death monitor restarts an
        // extension it calls `load(&path)` again, which previously built a
        // fresh `ExtensionRuntimeState` and OVERWROTE the info_cache entry —
        // zeroing `restart_count` and `last_restart_at`. As a result
        // `max_restart_attempts` (default 3) could never accumulate past 1
        // and crash-looping extensions restarted forever instead of being
        // disabled. Preserve the existing restart counters when we are
        // reloading the SAME extension at the SAME path (initial install
        // has no prior entry and correctly starts at 0).
        let preserved = self.info_cache.read().get(&id).and_then(|prev| {
            if prev.path == path {
                Some((
                    prev.runtime.restart_count,
                    prev.runtime.last_restart_at,
                    prev.runtime.consecutive_crashes,
                    prev.runtime.last_crash_reason.clone(),
                ))
            } else {
                None
            }
        });
        let mut runtime = crate::extension::system::ExtensionRuntimeState::isolated();
        runtime.is_running = loaded.is_alive();
        runtime.loaded_at = Some(chrono::Utc::now().timestamp());
        if let Some((restart_count, last_restart_at, crashes, crash_reason)) = preserved {
            runtime.restart_count = restart_count;
            runtime.last_restart_at = last_restart_at;
            runtime.consecutive_crashes = crashes;
            runtime.last_crash_reason = crash_reason;
        }

        // Re-check shutting_down under info_cache write lock so stop_all() cannot observe
        // an empty cache and later have load_internal insert a stale entry.
        let aborted_for_shutdown = {
            let mut cache = self.info_cache.write();
            if self.shutting_down.load(std::sync::atomic::Ordering::SeqCst) {
                true
            } else {
                cache.insert(
                    id.clone(),
                    IsolatedExtensionInfo {
                        descriptor,
                        path: path.to_path_buf(),
                        runtime,
                    },
                );
                false
            }
        };
        if aborted_for_shutdown {
            self.extensions.write().await.remove(&id);
            self.event_dispatcher.unregister_extension(&id);
            loaded.mark_stopping();
            let _ = loaded.stop().await;
            return Err(IsolatedExtensionError::IpcError(
                "Extension manager is shutting down".to_string(),
            ));
        }

        tracing::debug!(
            extension_id = %id,
            "Extension loaded in isolated mode"
        );

        // Return metadata from the info cache
        let info = self.info_cache.read().get(&id).cloned();
        info.map(|i| Ok(i.descriptor.metadata)).ok_or_else(|| {
            IsolatedExtensionError::IpcError(format!(
                "Extension {} metadata not found in cache after load",
                id
            ))
        })?
    }

    /// Unload an extension
    pub async fn unload(&self, id: &str) -> IsolatedResult<()> {
        let loading_lock = {
            let mut locks = self.loading_locks.write().await;
            locks
                .entry(id.to_string())
                .or_insert_with(|| Arc::new(tokio::sync::Mutex::new(())))
                .clone()
        };
        let _guard = loading_lock.lock().await;

        let removed = {
            let mut extensions = self.extensions.write().await;
            extensions.remove(id)
        };

        // Always purge metadata & dispatcher registration even if a previous crash/restart
        // already removed the handle from `self.extensions`.
        self.info_cache.write().remove(id);
        self.event_dispatcher.unregister_extension(id);

        if let Some(isolated) = removed {
            isolated.mark_stopping();

            // Stop the extension process outside `self.extensions` write lock
            // Ignore NotRunning error - extension may have failed to start (e.g., missing .dylib)
            if let Err(e) = isolated.stop().await {
                tracing::warn!(
                    extension_id = %id,
                    error = %e,
                    "Error stopping extension during unload (continuing cleanup)"
                );
            }

            tracing::debug!(
                extension_id = %id,
                "Extension unloaded"
            );
        }

        // Notify capability providers AFTER the runner process has stopped so no
        // late EventSubscribe call can leak a dangling EventBus task.
        self.notify_extension_unloaded(id).await;

        // Clean up loading lock while still holding `_guard`, and only if no
        // concurrent waiter references this Mutex (prevents key-eviction races).
        self.release_loading_lock_if_idle(id, &loading_lock).await;

        Ok(())
    }

    fn is_shutting_down(&self) -> bool {
        self.shutting_down
            .load(std::sync::atomic::Ordering::Acquire)
    }

    fn decayed_restart_count(info: &IsolatedExtensionInfo, now: i64) -> u64 {
        match info.runtime.last_restart_at {
            Some(t) if now - t >= 3600 => 0,
            _ => info.runtime.restart_count,
        }
    }

    fn restart_policy_decision(&self, info: &IsolatedExtensionInfo, now: i64) -> (bool, u64) {
        let config = &self.config.extension_config;
        let within_limit =
            Self::decayed_restart_count(info, now) < config.max_restart_attempts as u64;
        let cooldown_wait_secs = if let Some(last_restart) = info.runtime.last_restart_at {
            let elapsed = now.saturating_sub(last_restart);
            let cooldown = config.restart_cooldown_secs as i64;
            if elapsed < cooldown {
                (cooldown - elapsed) as u64
            } else {
                0
            }
        } else {
            0
        };
        (config.restart_on_crash && within_limit, cooldown_wait_secs)
    }

    fn notify_crash_recovery_failed(&self, ext_id: &str, message: &str) {
        if let Ok(guard) = self.on_crash_recovery_failed.read()
            && let Some(ref callback) = *guard
        {
            callback(ext_id, message);
        }
    }

    async fn release_loading_lock_if_idle(&self, id: &str, lock: &Arc<tokio::sync::Mutex<()>>) {
        let mut locks = self.loading_locks.write().await;
        if locks
            .get(id)
            .is_some_and(|l| Arc::ptr_eq(l, lock) && Arc::strong_count(l) == 2)
        {
            locks.remove(id);
        }
    }

    async fn clone_extension(&self, id: &str) -> IsolatedResult<Arc<IsolatedExtension>> {
        let extensions = self.extensions.read().await;
        extensions
            .get(id)
            .cloned()
            .ok_or_else(|| IsolatedExtensionError::IpcError(format!("Extension {} not found", id)))
    }

    /// Execute a command on an isolated extension
    pub async fn execute_command(
        &self,
        id: &str,
        command: &str,
        args: &serde_json::Value,
    ) -> IsolatedResult<serde_json::Value> {
        let isolated = self.clone_extension(id).await?;
        let result = isolated.execute_command(command, args).await;

        // Lazy restart: if the extension is not running, attempt to restart it once
        if let Err(IsolatedExtensionError::NotRunning) = &result {
            tracing::warn!(
                extension_id = %id,
                "Extension not running on command execution, attempting lazy restart..."
            );

            match self.try_lazy_restart(id).await {
                Some(restarted_isolated) => restarted_isolated.execute_command(command, args).await,
                _ => result,
            }
        } else {
            result
        }
    }

    /// Attempt a lazy restart of an extension that is registered but not running.
    /// Returns the isolated extension handle on success, None on failure.
    ///
    /// Uses the same per-extension loading_lock as `load()` to avoid racing
    /// with the death monitoring task.
    async fn try_lazy_restart(&self, id: &str) -> Option<std::sync::Arc<IsolatedExtension>> {
        // Acquire the per-extension loading lock FIRST to serialize cleanly with
        // unload(), death monitor, and concurrent lazy restarts.
        let loading_lock = {
            let mut locks = self.loading_locks.write().await;
            locks
                .entry(id.to_string())
                .or_insert_with(|| Arc::new(tokio::sync::Mutex::new(())))
                .clone()
        };
        let (result, restarted_path) = {
            let _guard = loading_lock.lock().await;
            let res = if self.is_shutting_down() {
                (None, None)
            } else {
                // Double-check under the lock: death monitor or load() may have already
                // restarted/loaded this extension while we waited on the lock.
                let already_alive = {
                    let extensions = self.extensions.read().await;
                    extensions.get(id).filter(|ext| ext.is_alive()).cloned()
                };
                if let Some(ext) = already_alive {
                    tracing::debug!(
                        extension_id = %id,
                        "Extension already alive after acquiring lock, skipping lazy restart"
                    );
                    (Some(ext), None)
                } else {
                    // Check restart policy and re-read path from info_cache UNDER the lock so
                    // an intervening unload() cannot leave a stale path that respawns the extension.
                    let (should_restart, path) = {
                        let info_cache = self.info_cache.read();
                        let now = chrono::Utc::now().timestamp();
                        match info_cache.get(id) {
                            Some(info) => {
                                let (allowed, cooldown_wait_secs) =
                                    self.restart_policy_decision(info, now);
                                (allowed && cooldown_wait_secs == 0, Some(info.path.clone()))
                            }
                            None => (false, None),
                        }
                    };

                    if let Some(path) = path {
                        if !should_restart {
                            tracing::warn!(
                                extension_id = %id,
                                "Lazy restart skipped: policy limit reached or restart disabled"
                            );
                            (None, None)
                        } else {
                            // Remove and stop the old process outside the map lock
                            let old_ext_opt = {
                                let mut extensions = self.extensions.write().await;
                                extensions.remove(id)
                            };
                            if let Some(old_ext) = old_ext_opt {
                                tracing::debug!(
                                    extension_id = %id,
                                    "Stopping old extension process before lazy restart"
                                );
                                old_ext.mark_stopping();
                                let _ = old_ext.stop().await;
                                self.notify_extension_unloaded(id).await;
                            }

                            tracing::info!(
                                extension_id = %id,
                                path = %path.display(),
                                "Lazy restarting extension..."
                            );

                            match self.load_internal(&path, Some(id)).await {
                                Ok(_) => {
                                    // Update restart tracking (applying 1h budget decay)
                                    {
                                        let now = chrono::Utc::now().timestamp();
                                        let mut info_cache = self.info_cache.write();
                                        if let Some(info) = info_cache.get_mut(id) {
                                            let decayed_count =
                                                Self::decayed_restart_count(info, now);
                                            info.runtime.last_restart_at = Some(now);
                                            info.runtime.restart_count = decayed_count + 1;
                                        }
                                    }

                                    let ext = self.extensions.read().await.get(id).cloned();
                                    (ext, Some(path))
                                }
                                Err(e) => {
                                    tracing::error!(
                                        extension_id = %id,
                                        error = %e,
                                        "Lazy restart failed"
                                    );
                                    (None, None)
                                }
                            }
                        }
                    } else {
                        (None, None)
                    }
                }
            };
            self.release_loading_lock_if_idle(id, &loading_lock).await;
            res
        };
        if let Some(path) = restarted_path
            && let Ok(guard) = self.on_crash_recovery_restart.read()
            && let Some(ref callback) = *guard
        {
            callback(id, &path);
        }
        result
    }

    /// Get metrics from an isolated extension
    pub async fn get_metrics(&self, id: &str) -> IsolatedResult<Vec<ExtensionMetricValue>> {
        let isolated = self.clone_extension(id).await?;
        isolated.produce_metrics().await
    }

    /// Check health of an isolated extension
    pub async fn health_check(&self, id: &str) -> IsolatedResult<bool> {
        let isolated = self.clone_extension(id).await?;
        isolated.health_check().await
    }

    /// Refresh the cached descriptor of an isolated extension so that
    /// runtime-discovered dynamic metrics become visible, updating `info_cache`
    /// and returning the fresh descriptor.
    pub async fn refresh_descriptor(
        &self,
        id: &str,
    ) -> IsolatedResult<crate::extension::system::ExtensionDescriptor> {
        let isolated = self.clone_extension(id).await?;
        let descriptor = isolated.refresh_descriptor().await?;
        if let Some(info) = self.info_cache.write().get_mut(id) {
            info.descriptor = descriptor.clone();
        }
        Ok(descriptor)
    }

    /// Snapshot runtime observability metrics (PID, RSS, active requests, dropped events).
    pub async fn runtime_metrics(
        &self,
        id: &str,
    ) -> Option<super::process::IsolatedRuntimeMetrics> {
        let isolated = self.extensions.read().await.get(id).cloned()?;
        Some(isolated.runtime_metrics().await)
    }

    /// Send config hot-reload update to a running extension
    pub async fn send_config_update(
        &self,
        id: &str,
        config: &serde_json::Value,
    ) -> IsolatedResult<()> {
        let isolated = self.clone_extension(id).await?;
        isolated.send_config_update(config).await
    }

    /// Get statistics from an isolated extension
    pub async fn get_stats(
        &self,
        id: &str,
    ) -> IsolatedResult<crate::extension::system::ExtensionStats> {
        let isolated = self.clone_extension(id).await?;
        isolated.get_stats().await
    }

    /// Get log entries from an isolated extension
    pub async fn get_logs(
        &self,
        id: &str,
    ) -> IsolatedResult<Vec<super::process::ExtensionLogEntry>> {
        let isolated = self.clone_extension(id).await?;
        Ok(isolated.get_logs())
    }

    /// Clear log entries for an isolated extension
    pub async fn clear_logs(&self, id: &str) -> IsolatedResult<()> {
        let isolated = self.clone_extension(id).await?;
        isolated.clear_logs();
        Ok(())
    }

    /// Get active stream sessions for an extension
    pub async fn get_active_sessions(&self, id: &str) -> IsolatedResult<Vec<String>> {
        let isolated = self.clone_extension(id).await?;
        Ok(isolated.get_active_sessions().await)
    }

    /// Get event subscriptions for an extension
    pub async fn get_event_subscriptions(&self, id: &str) -> IsolatedResult<Vec<String>> {
        let isolated = self.clone_extension(id).await?;
        isolated.get_event_subscriptions().await
    }

    /// Check if an extension is registered
    pub async fn contains(&self, id: &str) -> bool {
        self.extensions.read().await.contains_key(id)
    }

    /// Get extension info
    pub fn get_info(&self, id: &str) -> Option<IsolatedExtensionInfo> {
        self.info_cache.read().get(id).cloned()
    }

    /// List all isolated extensions
    pub async fn list(&self) -> Vec<IsolatedExtensionInfo> {
        self.info_cache.read().values().cloned().collect()
    }

    /// Get count of isolated extensions
    pub async fn count(&self) -> usize {
        self.extensions.read().await.len()
    }

    /// Check if an extension is running
    pub async fn is_running(&self, id: &str) -> bool {
        let extensions = self.extensions.read().await;
        extensions.get(id).map(|e| e.is_alive()).unwrap_or(false)
    }

    /// Get an isolated extension by ID
    pub async fn get(&self, id: &str) -> Option<Arc<IsolatedExtension>> {
        self.extensions.read().await.get(id).cloned()
    }

    /// Pre-mark all loaded extensions as intentionally stopping before other
    /// shutdown phases wait on external I/O so systemd cgroup SIGTERM cannot
    /// misclassify child exits as crashes or trigger shutdown-time restarts.
    pub async fn mark_all_stopping(&self) {
        self.shutting_down
            .store(true, std::sync::atomic::Ordering::SeqCst);
        let extensions = self.extensions.read().await;
        for isolated in extensions.values() {
            isolated.mark_stopping();
        }
    }

    /// Stop all extensions
    pub async fn stop_all(&self) {
        self.shutting_down
            .store(true, std::sync::atomic::Ordering::SeqCst);
        let drained: Vec<(String, Arc<IsolatedExtension>)> = {
            let mut extensions = self.extensions.write().await;
            extensions.drain().collect()
        };
        self.info_cache.write().clear();

        for (_, isolated) in &drained {
            isolated.mark_stopping();
        }
        let stopped_ids: Vec<String> = drained.iter().map(|(id, _)| id.clone()).collect();
        futures::future::join_all(drained.into_iter().map(|(id, isolated)| async move {
            if let Err(e) = isolated.stop().await {
                tracing::warn!(
                    extension_id = %id,
                    error = %e,
                    "Failed to stop extension"
                );
            }
        }))
        .await;
        for id in &stopped_ids {
            self.notify_extension_unloaded(id).await;
        }

        self.loading_locks.write().await.clear();

        tracing::debug!("All isolated extensions stopped");
    }

    /// Get the loader configuration
    pub fn config(&self) -> &IsolatedManagerConfig {
        &self.config
    }
}

impl Drop for IsolatedExtensionManager {
    fn drop(&mut self) {
        self.shutting_down
            .store(true, std::sync::atomic::Ordering::SeqCst);
        // Attempt to stop all extensions on drop
        // Note: This is a best-effort cleanup
        if let Ok(extensions) = self.extensions.try_read() {
            // Collect the extensions to stop
            let to_stop: Vec<(String, std::sync::Arc<IsolatedExtension>)> = extensions
                .iter()
                .filter(|(_, isolated)| isolated.is_alive())
                .map(|(id, isolated)| (id.clone(), isolated.clone()))
                .collect();

            drop(extensions); // Release read lock

            for (id, isolated) in to_stop {
                tracing::warn!(
                    extension_id = %id,
                    "Extension still running during drop, forcing non-blocking teardown"
                );
                isolated.force_stop_nonblocking();
            }
        }

        // Clear the extensions map
        if let Ok(mut extensions) = self.extensions.try_write() {
            extensions.clear();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_config_default() {
        let config = IsolatedManagerConfig::default();
        assert!(config.isolated_by_default);
        assert!(config.force_isolated.is_empty());
    }

    #[test]
    fn test_manager_creation() {
        let manager = IsolatedExtensionManager::with_defaults();
        let rt = tokio::runtime::Runtime::new().expect("Failed to create tokio runtime for test");
        assert_eq!(rt.block_on(async { manager.count().await }), 0);
    }

    #[tokio::test]
    async fn test_try_lazy_restart_does_not_self_deadlock() {
        // Regression test for P0-7: try_lazy_restart holds `loading_lock` and previously
        // called `self.load(&path)` which read manifest.json and tried to re-acquire the
        // exact same `loading_lock`, causing a guaranteed self-deadlock.
        let tmp_dir = std::env::temp_dir().join(format!(
            "neomind-lazy-restart-deadlock-test-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&tmp_dir);
        std::fs::create_dir_all(&tmp_dir).unwrap();

        let ext_id = "test-deadlock-ext";
        std::fs::write(
            tmp_dir.join("manifest.json"),
            format!(r#"{{"id":"{}","name":"Test","version":"1.0.0"}}"#, ext_id),
        )
        .unwrap();
        let fake_binary = tmp_dir.join("extension.dylib");

        let manager = IsolatedExtensionManager::with_defaults();
        let descriptor = crate::extension::system::ExtensionDescriptor::new(
            ExtensionMetadata::new(ext_id, "Test", "1.0.0"),
        );
        manager.info_cache.write().insert(
            ext_id.to_string(),
            IsolatedExtensionInfo {
                descriptor,
                path: fake_binary,
                runtime: crate::extension::system::ExtensionRuntimeState::isolated(),
            },
        );

        // Must complete promptly (failing on missing runner/binary) instead of deadlocking.
        let res = tokio::time::timeout(
            std::time::Duration::from_secs(3),
            manager.try_lazy_restart(ext_id),
        )
        .await;

        let _ = std::fs::remove_dir_all(&tmp_dir);
        assert!(
            res.is_ok(),
            "try_lazy_restart timed out — self-deadlock on loading_lock!"
        );
        assert!(res.unwrap().is_none());
    }

    #[tokio::test]
    async fn test_mark_all_stopping_suppresses_death_monitor_respawn() {
        let manager = Arc::new(IsolatedExtensionManager::with_defaults());
        manager.clone().start_death_monitoring();
        manager.mark_all_stopping().await;
        assert!(
            manager
                .shutting_down
                .load(std::sync::atomic::Ordering::Acquire)
        );
        manager.stop_all().await;
        assert_eq!(manager.count().await, 0);
    }

    #[tokio::test]
    async fn test_try_lazy_restart_skips_when_shutting_down() {
        let manager = IsolatedExtensionManager::with_defaults();
        manager.info_cache.write().insert(
            "ext-stop".to_string(),
            IsolatedExtensionInfo {
                descriptor: crate::extension::system::ExtensionDescriptor::new(
                    ExtensionMetadata::new("ext-stop", "Stop", "1.0.0"),
                ),
                path: PathBuf::from("/nonexistent/ext.dylib"),
                runtime: crate::extension::system::ExtensionRuntimeState::isolated(),
            },
        );
        manager.mark_all_stopping().await;
        assert!(manager.try_lazy_restart("ext-stop").await.is_none());
    }

    #[tokio::test]
    async fn test_release_loading_lock_if_idle_respects_waiters() {
        let manager = IsolatedExtensionManager::with_defaults();
        let id = "ext-lock-cleanup";
        let lock = {
            let mut locks = manager.loading_locks.write().await;
            locks
                .entry(id.to_string())
                .or_insert_with(|| Arc::new(tokio::sync::Mutex::new(())))
                .clone()
        };

        // Simulate a concurrent waiter holding an extra Arc clone to the mutex.
        let waiter_clone = Arc::clone(&lock);
        manager.release_loading_lock_if_idle(id, &lock).await;
        assert!(
            manager.loading_locks.read().await.contains_key(id),
            "must keep loading_lock when another task still references it"
        );

        // Once the waiter drops its reference, strong_count == 2 (map + caller) and cleanup removes it.
        drop(waiter_clone);
        manager.release_loading_lock_if_idle(id, &lock).await;
        assert!(
            !manager.loading_locks.read().await.contains_key(id),
            "must remove loading_lock once idle"
        );
    }

    #[tokio::test]
    async fn test_try_lazy_restart_returns_none_after_unload() {
        let manager = IsolatedExtensionManager::with_defaults();
        let ext_id = "ext-unloaded";
        manager.info_cache.write().insert(
            ext_id.to_string(),
            IsolatedExtensionInfo {
                descriptor: crate::extension::system::ExtensionDescriptor::new(
                    ExtensionMetadata::new(ext_id, "Unloaded", "1.0.0"),
                ),
                path: PathBuf::from("/nonexistent/ext.dylib"),
                runtime: crate::extension::system::ExtensionRuntimeState::isolated(),
            },
        );
        manager.unload(ext_id).await.unwrap();
        assert!(manager.get_info(ext_id).is_none());
        assert!(manager.try_lazy_restart(ext_id).await.is_none());
        assert!(!manager.loading_locks.read().await.contains_key(ext_id));
    }

    #[test]
    fn test_drop_manager_on_current_thread_runtime_does_not_panic_or_deadlock() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async {
            let manager = IsolatedExtensionManager::with_defaults();
            let ext = Arc::new(IsolatedExtension::new(
                "drop-test",
                "/nonexistent/ext.dylib",
                IsolatedExtensionConfig::default(),
            ));
            manager
                .extensions
                .write()
                .await
                .insert("drop-test".into(), ext);
            drop(manager);
        });
    }
}

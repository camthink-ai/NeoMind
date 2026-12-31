//! Statistics API handlers.

use super::{
    ServerState,
    common::{HandlerResult, ok},
};
use crate::models::error::ErrorResponse;
use axum::Json;
use axum::extract::State;
use serde_json::json;

#[allow(unused_imports)]
use futures::future::join_all;

/// System statistics summary.
#[derive(Debug, Clone, serde::Serialize)]
pub struct SystemStats {
    /// Device statistics
    pub devices: DeviceStats,
    /// Rule statistics
    pub rules: RuleStats,
    /// Alert statistics
    pub alerts: AlertStats,
    /// Hosted AI Agent summary counts
    #[serde(default)]
    pub agents: AgentSummaryStats,
    /// Data transform automation summary counts
    #[serde(default)]
    pub transforms: TransformSummaryStats,
    /// System info
    pub system: SystemInfo,
}

/// Hosted AI Agent summary statistics (safe aggregate counts for shared dashboards).
#[derive(Debug, Clone, Default, serde::Serialize)]
pub struct AgentSummaryStats {
    /// Total agents
    pub total: usize,
    /// Active or currently executing agents
    pub active: usize,
}

/// Transform automation summary statistics.
#[derive(Debug, Clone, Default, serde::Serialize)]
pub struct TransformSummaryStats {
    /// Total transforms
    pub total: usize,
    /// Enabled transforms
    pub enabled: usize,
}

/// Device statistics.
#[derive(Debug, Clone, serde::Serialize)]
pub struct DeviceStats {
    /// Total devices
    pub total_devices: usize,
    /// Online devices
    pub online_devices: usize,
    /// Offline devices
    pub offline_devices: usize,
    /// Devices with metrics
    pub devices_with_metrics: usize,
}

/// Rule statistics.
#[derive(Debug, Clone, serde::Serialize)]
pub struct RuleStats {
    /// Total rules
    pub total_rules: usize,
    /// Enabled rules
    pub enabled_rules: usize,
    /// Disabled rules
    pub disabled_rules: usize,
    /// Rules triggered today
    pub triggered_today: usize,
}

/// Alert statistics.
#[derive(Debug, Clone, serde::Serialize)]
pub struct AlertStats {
    /// Total active alerts
    pub active_alerts: usize,
    /// Alerts by severity
    pub by_severity: serde_json::Value,
    /// Alerts today
    pub alerts_today: usize,
}

/// GPU information.
#[derive(Debug, Clone, serde::Serialize)]
pub struct GpuInfo {
    /// GPU name
    pub name: String,
    /// GPU vendor (nvidia, amd, intel, apple, other)
    pub vendor: String,
    /// Total memory in MB (if available)
    pub total_memory_mb: Option<u64>,
    /// Driver version (if available)
    pub driver_version: Option<String>,
}

/// What this process costs the machine.
///
/// Everything else in `SystemInfo` describes the box; this describes what
/// NeoMind is taking of it. On a small edge device that is the number an
/// operator actually needs, and nothing reported it.
#[derive(Debug, Clone, serde::Serialize)]
pub struct ProcessInfo {
    /// OS process id.
    pub pid: u32,
    /// Resident set size in bytes — what the process is actually holding.
    pub memory_bytes: u64,
    /// Virtual memory in bytes. Large and mostly uninteresting, but it is what
    /// makes a surprising RSS explicable.
    pub virtual_memory_bytes: u64,
    /// CPU usage as a percentage of **one** core, the way `top` reports it — a
    /// process saturating two cores reads 200. `SystemInfo::cpu_usage` is the
    /// machine-wide average across cores and is capped at 100; the two are
    /// deliberately not the same scale, and the UI says which is which.
    ///
    /// `None` on the first call after boot: there is no previous sample to
    /// difference against, and a zero there would read like a measurement.
    pub cpu_usage: Option<f32>,
    /// Threads in this process, when the OS will say.
    ///
    /// `None` on every platform but Linux and Android: `sysinfo::Process::tasks`
    /// is Linux-only and returns `None` elsewhere, so there is nothing to count.
    /// It is optional rather than defaulted because the first version of this
    /// field fell back to `1`, and the About page then reported "Threads: 1" for
    /// a Tokio server on macOS — a fabricated number that reads exactly like a
    /// measurement. Unknown has to look unknown.
    pub threads: Option<usize>,
    /// Seconds since this process started, from the OS — not the same as
    /// `SystemInfo::uptime`, which is when the in-app server started.
    pub uptime_secs: u64,
}

/// Disk footprint of NeoMind's own data directory (databases, telemetry,
/// images, keys). Walking the tree is expensive on big dirs, so the value is
/// computed once, cached, and only recomputed when a client explicitly asks
/// (`POST /api/stats/data-dir/refresh`) — never on the stats polling path.
#[derive(Debug, Clone, serde::Serialize)]
pub struct DataDirInfo {
    /// Path of the data directory (honors `NEOMIND_DATA_DIR`).
    pub path: String,
    /// Sum of regular-file sizes under the data directory.
    pub bytes: u64,
}

/// System information.
#[derive(Debug, Clone, serde::Serialize)]
pub struct SystemInfo {
    /// Version string
    pub version: String,
    /// Uptime in seconds
    pub uptime: i64,
    /// Platform (e.g., "linux", "darwin", "windows")
    pub platform: String,
    /// Architecture (e.g., "x86_64", "aarch64")
    pub arch: String,
    /// CPU core count
    pub cpu_count: usize,
    /// Total memory in bytes
    pub total_memory: u64,
    /// Used memory in bytes
    pub used_memory: u64,
    /// Free memory in bytes
    pub free_memory: u64,
    /// Available memory in bytes
    pub available_memory: u64,
    /// Global CPU usage (0..100), sampled over a short interval
    pub cpu_usage: f32,
    /// SoC / CPU thermal sensor temperature in °C (if reported)
    pub cpu_temp_c: Option<f32>,
    /// Host aggregate non-loopback network download rate (KB/s)
    pub net_rx_kbps: Option<f64>,
    /// Host aggregate non-loopback network upload rate (KB/s)
    pub net_tx_kbps: Option<f64>,
    /// Primary data disk usage percentage (0..100)
    pub disk_usage_percent: Option<f64>,
    /// Primary data disk used capacity in GiB
    pub disk_used_gb: Option<f64>,
    /// Primary data disk free capacity in GiB
    pub disk_free_gb: Option<f64>,
    /// NVIDIA GPU compute utilization percentage (if available)
    pub gpu_usage: Option<f64>,
    /// NVIDIA GPU VRAM utilization percentage (if available)
    pub gpu_memory_percent: Option<f64>,
    /// GPU information (if detected)
    pub gpus: Vec<GpuInfo>,
    /// Mounted filesystems (storage usage)
    pub disks: Vec<DiskInfo>,
    /// Network interfaces (traffic)
    pub networks: Vec<NetInfo>,
    /// What this process itself is using. `None` when the OS will not report it
    /// (a sandbox without process visibility), which is why consumers handle
    /// absence rather than reading zeroes.
    pub process: Option<ProcessInfo>,
    /// Disk footprint of NeoMind's own data directory. `None` until the first
    /// walk completes (it runs in the background, never inline).
    pub data_dir: Option<DataDirInfo>,
}

/// One mounted filesystem.
#[derive(Debug, Clone, serde::Serialize)]
pub struct DiskInfo {
    /// Device / label name (e.g. "Macintosh HD", "/dev/sda1")
    pub name: String,
    /// Mount point (e.g. "/", "/home")
    pub mount: String,
    /// Total bytes
    pub total: u64,
    /// Used bytes (total - available)
    pub used: u64,
    /// Available bytes
    pub available: u64,
}

/// One network interface.
#[derive(Debug, Clone, serde::Serialize)]
pub struct NetInfo {
    /// Interface name (e.g. "en0", "eth0")
    pub name: String,
    /// First IPv4/IPv6 address, if any
    pub ip: String,
    /// MAC address
    pub mac: String,
    /// Total bytes received (cumulative)
    pub rx_bytes: u64,
    /// Total bytes transmitted (cumulative)
    pub tx_bytes: u64,
}

/// Cached data-directory footprint. `Err` poison is treated as "no cache" —
/// the next caller recomputes.
static DATA_DIR_USAGE: std::sync::Mutex<Option<DataDirInfo>> = std::sync::Mutex::new(None);

/// One-shot latch: the stats handler kicks the background walk at most once
/// per process. Without it, every poll before a (slow) walk lands would spawn
/// another concurrent full scan of the tree.
static DATA_DIR_KICKED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

fn cached_data_dir_usage() -> Option<DataDirInfo> {
    DATA_DIR_USAGE.lock().ok()?.clone()
}

/// Kick off at most one background data-directory walk if empty and return the cached value.
pub(crate) fn kick_and_get_data_dir_usage() -> Option<DataDirInfo> {
    if cached_data_dir_usage().is_none()
        && !DATA_DIR_KICKED.swap(true, std::sync::atomic::Ordering::Relaxed)
    {
        tokio::spawn(refresh_data_dir_usage());
    }
    cached_data_dir_usage()
}

/// Sum regular-file sizes under the data directory. Deliberately dumb DFS:
/// `read_dir`'s `file_type` never follows symlinks, so symlinked dirs can't
/// cause cycles or double counting. Runs on the blocking pool (caller's job).
fn compute_data_dir_usage() -> std::io::Result<DataDirInfo> {
    let root = neomind_core::paths::data_dir();
    let mut total = 0u64;
    let mut stack = vec![root.clone()];
    while let Some(dir) = stack.pop() {
        for entry in std::fs::read_dir(&dir)? {
            let entry = entry?;
            let ft = entry.file_type()?;
            if ft.is_dir() {
                stack.push(entry.path());
            } else if ft.is_file() {
                total += entry.metadata()?.len();
            }
        }
    }
    Ok(DataDirInfo {
        path: root.to_string_lossy().to_string(),
        bytes: total,
    })
}

/// Recompute on the blocking pool and store into the cache.
async fn refresh_data_dir_usage() -> std::io::Result<DataDirInfo> {
    let info = tokio::task::spawn_blocking(compute_data_dir_usage)
        .await
        .map_err(|e| std::io::Error::other(format!("walk task panicked: {e}")))??;
    if let Ok(mut guard) = DATA_DIR_USAGE.lock() {
        *guard = Some(info.clone());
    }
    Ok(info)
}

/// Runtime policy update body for `PUT /api/stats/systemone`.
#[derive(Debug, Clone, Default, serde::Deserialize, utoipa::ToSchema)]
pub struct SystemOnePolicyUpdateRequest {
    #[serde(default)]
    pub global_enabled: Option<bool>,
    #[serde(default)]
    pub runtime_detached: Option<bool>,
    #[serde(default)]
    pub reset_circuit_breaker: Option<bool>,
    #[serde(default)]
    pub clear_cache: Option<bool>,
    #[serde(default)]
    pub flush_outreach_digest: Option<bool>,
    #[serde(default)]
    #[schema(value_type = Object)]
    pub pillars: std::collections::BTreeMap<String, neomind_core::decision::PillarRuntimeOverride>,
}

fn round_threshold_f32(v: f32) -> f64 {
    ((v as f64) * 1000.0).round() / 1000.0
}

static SYSTEMONE_POLICY_UPDATE_LOCK: std::sync::LazyLock<tokio::sync::Mutex<()>> =
    std::sync::LazyLock::new(|| tokio::sync::Mutex::new(()));

async fn build_systemone_stats_payload(state: &ServerState) -> serde_json::Value {
    // Use peek_configured_decision_runtime so Bypass All / Detach toggles keep
    // configured model metadata & calibration profile visible in the UI while
    // `runtime.active` and `gateway.{global_enabled,runtime_detached}` reflect
    // whether inference traffic is currently flowing.
    let runtime_opt = neomind_agent::llm_backends::peek_configured_decision_runtime();
    let is_active = runtime_opt.is_some()
        && neomind_core::decision::is_systemone_globally_enabled()
        && !neomind_core::decision::is_decision_runtime_detached();
    let model_hint = runtime_opt.as_ref().map(|r| r.model_name().to_string());
    let runtime_json = match runtime_opt {
        Some(rt) => {
            let caps = rt.capabilities();
            let clean_model =
                neomind_core::decision::sanitize_decision_model_name(rt.model_name(), None);
            json!({
                "configured": true,
                "active": is_active,
                "model": clean_model,
                "supports_vision": caps.supports_vision,
                "decision_only": caps.decision_only,
                "primitives": caps.primitives,
            })
        }
        None => json!({
            "configured": false,
            "active": false,
            "model": serde_json::Value::Null,
            "supports_vision": false,
            "decision_only": false,
            "primitives": [],
        }),
    };
    let telemetry = neomind_core::decision::snapshot_decision_telemetry();
    let gw_stats = neomind_core::decision::global_gateway_stats(model_hint.as_deref());
    let digest_pending_count = state.core.message_manager.pending_digest_count().await;

    let alert_cfg =
        neomind_rules::sysone_triage::AlertTriageConfig::from_env_for_model(model_hint.as_deref());
    let patrol_cfg = neomind_ai_agent::runner::patrol_gate::PatrolGateConfig::from_env_for_model(
        model_hint.as_deref(),
    );
    let injection_cfg =
        neomind_agent::agent::streaming::injection_guard_sysone::InjectionGuardConfig::from_env_for_model(
            model_hint.as_deref(),
        );
    let skill_cfg = neomind_agent::skills::sysone_rerank::SkillRerankConfig::from_env_for_model(
        model_hint.as_deref(),
    );
    let stop_gate_cfg =
        neomind_agent::agent::streaming::stop_gate_sysone::StopGateSysOneConfig::from_env_for_model(
            model_hint.as_deref(),
        );
    let discovery_cfg =
        crate::automation::discovery::sysone_semantic::DiscoverySysOneConfig::from_env_for_model(
            model_hint.as_deref(),
        );
    let memory_cfg =
        neomind_agent::memory::extract_gate_sysone::MemoryGateConfig::from_env_for_model(
            model_hint.as_deref(),
        );
    let confirm_cfg =
        neomind_agent::agent::task_continuity::confirm_sysone::ConfirmIntentConfig::from_env_for_model(
            model_hint.as_deref(),
        );
    let im_routing_cfg =
        neomind_messages::im_bridge::sysone_agent_router::ImAgentRoutingConfig::from_env_for_model(
            model_hint.as_deref(),
        );
    let im_outreach_cfg =
        neomind_messages::im_outreach_sysone::ImOutreachConfig::from_env_for_model(
            model_hint.as_deref(),
        );
    let vision_fastpath_cfg = neomind_agent::toolkit::VisionFastpathConfig::from_env();

    let pillars_config = json!({
        "alert_triage": {
            "mode": alert_cfg.mode.as_str(),
            "threshold": round_threshold_f32(alert_cfg.false_alarm_threshold),
            "timeout_ms": alert_cfg.timeout_ms,
        },
        "patrol_gate": {
            "mode": patrol_cfg.mode.as_str(),
            "threshold": round_threshold_f32(patrol_cfg.anomaly_threshold),
            "timeout_ms": patrol_cfg.timeout_ms,
        },
        "injection_guard": {
            "mode": injection_cfg.mode.as_str(),
            "threshold": round_threshold_f32(injection_cfg.threshold),
            "timeout_ms": injection_cfg.timeout_ms,
        },
        "skill_routing": {
            "mode": skill_cfg.mode.as_str(),
            "threshold": round_threshold_f32(skill_cfg.threshold),
            "timeout_ms": skill_cfg.timeout_ms,
        },
        "stop_gate": {
            "mode": stop_gate_cfg.mode.as_str(),
            "threshold": round_threshold_f32(stop_gate_cfg.threshold),
            "timeout_ms": stop_gate_cfg.timeout_ms,
        },
        "device_discovery": {
            "mode": discovery_cfg.mode.as_str(),
            "threshold": round_threshold_f32(discovery_cfg.threshold),
            "timeout_ms": discovery_cfg.timeout_ms,
        },
        "memory_gate": {
            "mode": memory_cfg.mode.as_str(),
            "threshold": round_threshold_f32(memory_cfg.threshold),
            "timeout_ms": memory_cfg.timeout_ms,
        },
        "confirm_intent": {
            "mode": confirm_cfg.mode.as_str(),
            "threshold": round_threshold_f32(confirm_cfg.threshold),
            "timeout_ms": confirm_cfg.timeout_ms,
        },
        "im_agent_routing": {
            "mode": im_routing_cfg.mode.as_str(),
            "threshold": round_threshold_f32(im_routing_cfg.threshold),
            "timeout_ms": im_routing_cfg.timeout_ms,
        },
        "im_outreach_gate": {
            "mode": im_outreach_cfg.mode.as_str(),
            "threshold": round_threshold_f32(im_outreach_cfg.threshold),
            "timeout_ms": im_outreach_cfg.timeout_ms,
        },
        "vision_fastpath": {
            "mode": vision_fastpath_cfg.mode.as_str(),
            "threshold": round_threshold_f32(vision_fastpath_cfg.threshold),
            "timeout_ms": vision_fastpath_cfg.timeout_ms,
        },
    });

    let mut gateway_json = serde_json::to_value(&gw_stats).unwrap_or_else(|_| json!({}));
    if let Some(obj) = gateway_json.as_object_mut() {
        obj.insert(
            "digest_pending_count".to_string(),
            json!(digest_pending_count),
        );
    }

    json!({
        "runtime": runtime_json,
        "telemetry": telemetry,
        "pillars_config": pillars_config,
        "gateway": gateway_json,
        "digest_pending_count": digest_pending_count,
    })
}

/// Get System One (`/v1/systemone`) decision runtime status and per-pillar telemetry.
#[utoipa::path(
    get,
    path = "/api/stats/systemone",
    tag = "stats",
    responses(
        (status = 200, description = "System One decision runtime status and per-pillar telemetry"),
    )
)]
pub async fn get_systemone_stats_handler(
    State(state): State<ServerState>,
) -> HandlerResult<serde_json::Value> {
    ok(build_systemone_stats_payload(&state).await)
}

/// Hot-update System One global kill-switch, detach flag, pillar policies, circuit breaker, or digest flush.
#[utoipa::path(
    put,
    path = "/api/stats/systemone",
    tag = "stats",
    request_body = SystemOnePolicyUpdateRequest,
    responses(
        (status = 200, description = "Updated System One runtime policy and telemetry snapshot"),
        (status = 400, description = "Invalid pillar name, mode, threshold, or timeout_ms"),
    )
)]
pub async fn update_systemone_policy_handler(
    State(state): State<ServerState>,
    Json(body): Json<SystemOnePolicyUpdateRequest>,
) -> HandlerResult<serde_json::Value> {
    let discovery_mutated =
        body.pillars.contains_key("device_discovery") || body.global_enabled.is_some();
    let policy_mutated = body.global_enabled.is_some()
        || body.runtime_detached.is_some()
        || !body.pillars.is_empty();
    let patch = neomind_core::decision::PolicyRegistryPatch {
        global_enabled: body.global_enabled,
        runtime_detached: body.runtime_detached,
        pillars: body.pillars,
    };
    neomind_core::decision::validate_policy_patch(&patch).map_err(ErrorResponse::bad_request)?;

    if policy_mutated {
        let _policy_guard = SYSTEMONE_POLICY_UPDATE_LOCK.lock().await;
        let prev_snapshot = neomind_core::decision::snapshot_global_policy();
        neomind_core::decision::apply_global_policy_patch(&patch);
        let next_snapshot = neomind_core::decision::snapshot_global_policy();
        let val = serde_json::to_value(&next_snapshot).map_err(|e| {
            neomind_core::decision::restore_global_policy(&prev_snapshot);
            ErrorResponse::internal(format!("Failed to serialize System One policy: {e}"))
        })?;
        let db_path = state.data_dir.join("settings.redb");
        let persist_res = tokio::task::spawn_blocking(move || {
            neomind_storage::SettingsStore::open(db_path)
                .and_then(|s| s.save_systemone_policy(&val))
        })
        .await;
        match persist_res {
            Ok(Ok(())) => {}
            Ok(Err(e)) => {
                neomind_core::decision::restore_global_policy(&prev_snapshot);
                tracing::warn!(
                    error = %e,
                    "Failed to persist System One policy update to settings.redb; rolled back in-memory registry"
                );
                return Err(ErrorResponse::internal(format!(
                    "Failed to persist System One policy: {e}"
                )));
            }
            Err(e) => {
                neomind_core::decision::restore_global_policy(&prev_snapshot);
                return Err(ErrorResponse::internal(format!(
                    "Policy persistence task failed: {e}"
                )));
            }
        }
    }
    if body.reset_circuit_breaker.unwrap_or(false) {
        neomind_core::decision::reset_global_circuit_breaker();
    }
    if body.clear_cache.unwrap_or(false) {
        neomind_core::decision::clear_global_gateway_cache();
        crate::automation::discovery::sysone_semantic::clear_global_discovery_memo();
    } else if discovery_mutated {
        crate::automation::discovery::sysone_semantic::clear_global_discovery_memo();
    }
    let digest_flushed = if body.flush_outreach_digest.unwrap_or(false) {
        state
            .core
            .message_manager
            .flush_outreach_digest()
            .await
            .map_err(|e| ErrorResponse::internal(format!("Failed to flush digest: {e}")))?
            .is_some_and(|(_, report)| report.delivered_any)
    } else {
        false
    };
    let mut payload = build_systemone_stats_payload(&state).await;
    if let Some(obj) = payload.as_object_mut() {
        obj.insert("digest_flushed".to_string(), json!(digest_flushed));
    }
    ok(payload)
}

/// Get overall system statistics.
///
/// GET /api/stats/system
#[utoipa::path(
    get,
    path = "/api/stats/system",
    tag = "stats",
    responses(
        (status = 200, description = "Host/system statistics"),
    )
)]
pub async fn get_system_stats_handler(
    State(state): State<ServerState>,
) -> HandlerResult<serde_json::Value> {
    // Try to get from cache first (5 second TTL)
    let cache_key = "stats:system";
    if let Some(cached) = state.response_cache.get(cache_key) {
        // Return cached response
        let cached_value: serde_json::Value = serde_json::from_str(&cached.body).map_err(|e| {
            crate::models::ErrorResponse::internal(format!(
                "Failed to parse cached response: {}",
                e
            ))
        })?;
        return Ok(Json(crate::models::common::ApiResponse::success(
            cached_value,
        )));
    }

    // Calculate start of today (UTC midnight)
    let now = chrono::Utc::now();
    let start_of_today = now
        .date_naive()
        .and_hms_opt(0, 0, 0)
        .ok_or_else(|| ErrorResponse::internal("Failed to calculate start of day"))?
        .and_utc()
        .timestamp();

    // Fetch all independent data sources in parallel
    let (device_stats_result, rule_stats_result, all_messages, agent_stats, transform_stats) = tokio::join!(
        async {
            // Device stats (use telemetry metric metadata index instead of reading values per device)
            let configs = state.devices.service.list_devices();
            let grouped_metrics = state
                .devices
                .telemetry
                .list_all_metrics_grouped()
                .await
                .unwrap_or_default();
            let devices_with_metrics = configs
                .iter()
                .filter(|c| {
                    let key = format!("device:{}", c.device_id);
                    grouped_metrics.get(&key).is_some_and(|m| !m.is_empty())
                })
                .count();

            let mut online = 0usize;
            for cfg in &configs {
                let status = state
                    .devices
                    .service
                    .get_device_status(&cfg.device_id)
                    .await;
                let timeout = state
                    .devices
                    .service
                    .effective_offline_timeout(&cfg.device_id);
                if status.is_connected_within(timeout) {
                    online += 1;
                }
            }
            let offline = configs.len().saturating_sub(online);

            DeviceStats {
                total_devices: configs.len(),
                online_devices: online,
                offline_devices: offline,
                devices_with_metrics,
            }
        },
        async {
            // Rule stats
            let rules = state.automation.rule_engine.list_rules().await;
            let triggered_today = if let Some(ref store) = state.automation.rule_store {
                store.count_history_since(start_of_today).unwrap_or(0) as usize
            } else {
                0
            };
            RuleStats {
                total_rules: rules.len(),
                enabled_rules: rules.iter().filter(|r| r.enabled).count(),
                disabled_rules: rules.iter().filter(|r| !r.enabled).count(),
                triggered_today,
            }
        },
        // Messages
        state.core.message_manager.list_messages(),
        async {
            if let Some(rt) = state.agents.clean_slate.read().await.as_ref() {
                let rows = rt.list();
                let total = rows.len();
                let active = rows
                    .iter()
                    .filter(|(agent, _)| {
                        matches!(
                            rt.runtime_status(&agent.id),
                            None | Some(
                                neomind_ai_agent::AgentStatus::Active
                                    | neomind_ai_agent::AgentStatus::Executing
                            )
                        )
                    })
                    .count();
                AgentSummaryStats { total, active }
            } else {
                AgentSummaryStats::default()
            }
        },
        async {
            if let Some(ref store) = state.automation.automation_store {
                let list = store.list_automations().await.unwrap_or_default();
                let total = list.len();
                let enabled = list.iter().filter(|a| a.is_enabled()).count();
                TransformSummaryStats { total, enabled }
            } else {
                TransformSummaryStats::default()
            }
        },
    );

    let device_stats = device_stats_result;
    let rule_stats = rule_stats_result;
    let active_messages: Vec<_> = all_messages
        .into_iter()
        .filter(|m| matches!(m.status, neomind_messages::MessageStatus::Active))
        .collect();

    // Get today's messages count
    let start_of_day = chrono::Utc::now()
        .date_naive()
        .and_hms_opt(0, 0, 0)
        .ok_or_else(|| ErrorResponse::internal("Failed to calculate start of day"))?
        .and_utc();
    let messages_today = active_messages
        .iter()
        .filter(|m| m.timestamp >= start_of_day)
        .count();

    let alert_stats = AlertStats {
        active_alerts: active_messages.len(),
        by_severity: json!({
            "info": active_messages.iter().filter(|m| matches!(m.severity, neomind_messages::MessageSeverity::Info)).count(),
            "warning": active_messages.iter().filter(|m| matches!(m.severity, neomind_messages::MessageSeverity::Warning)).count(),
            "critical": active_messages.iter().filter(|m| matches!(m.severity, neomind_messages::MessageSeverity::Critical)).count(),
            "emergency": active_messages.iter().filter(|m| matches!(m.severity, neomind_messages::MessageSeverity::Emergency)).count(),
        }),
        alerts_today: messages_today,
    };

    // System info
    let now = chrono::Utc::now().timestamp();
    let uptime = now - state.started_at;

    // Get system platform info
    let platform = std::env::consts::OS.to_string();
    let arch = std::env::consts::ARCH.to_string();

    // Read persistent sampler's latest snapshot (<15s TTL, zero 200ms sleep)
    let host = state.system_metrics.get_host_snapshot().await;

    // Version from env or default
    let version = env!("CARGO_PKG_VERSION");

    let system_info = SystemInfo {
        version: version.to_string(),
        uptime,
        platform,
        arch,
        cpu_count: host.cpu_count,
        total_memory: host.total_memory,
        used_memory: host.used_memory,
        free_memory: host.free_memory,
        available_memory: host.available_memory,
        cpu_usage: host.cpu_usage,
        cpu_temp_c: host.cpu_temp_c,
        net_rx_kbps: host.net_rx_kbps,
        net_tx_kbps: host.net_tx_kbps,
        disk_usage_percent: host.disk_usage_percent,
        disk_used_gb: host.disk_used_gb,
        disk_free_gb: host.disk_free_gb,
        gpu_usage: host.gpu_usage,
        gpu_memory_percent: host.gpu_memory_percent,
        gpus: host.gpus,
        disks: host.disks,
        networks: host.networks,
        process: host.process,
        data_dir: host.data_dir,
    };

    let stats = SystemStats {
        devices: device_stats,
        rules: rule_stats,
        alerts: alert_stats,
        agents: agent_stats,
        transforms: transform_stats,
        system: system_info.clone(),
    };

    let response = ok(json!({
        "stats": stats,
        "version": system_info.version,
        "uptime": system_info.uptime,
        "platform": system_info.platform,
        "arch": system_info.arch,
        "cpu_count": system_info.cpu_count,
        "total_memory": system_info.total_memory,
        "used_memory": system_info.used_memory,
        "free_memory": system_info.free_memory,
        "available_memory": system_info.available_memory,
        "cpu_usage": system_info.cpu_usage,
        "cpu_temp_c": system_info.cpu_temp_c,
        "net_rx_kbps": system_info.net_rx_kbps,
        "net_tx_kbps": system_info.net_tx_kbps,
        "disk_usage_percent": system_info.disk_usage_percent,
        "disk_used_gb": system_info.disk_used_gb,
        "disk_free_gb": system_info.disk_free_gb,
        "gpu_usage": system_info.gpu_usage,
        "gpu_memory_percent": system_info.gpu_memory_percent,
        "gpus": system_info.gpus,
        "disks": system_info.disks,
        "networks": system_info.networks,
        "process": system_info.process,
        "data_dir": system_info.data_dir,
    }))?;

    // Cache the response for 5 seconds
    state.response_cache.put(
        cache_key.to_string(),
        crate::cache::CachedResponse {
            body: serde_json::to_string(&response.0.data).unwrap_or_default(),
            content_type: "application/json".to_string(),
        },
        Some(std::time::Duration::from_secs(5)),
    );

    Ok(response)
}

/// A `System` kept alive between calls, because a process's CPU usage is a
/// delta and a fresh one has nothing to subtract from.
///
/// Two refreshes inside one call — all the machine-wide figure needs — leave a
/// process reading 0.0% forever. Three happen to work on macOS and not on
/// Linux, which is how the first version of this shipped and then failed on CI
/// the moment it ran anywhere else. Keeping the sampler alive makes the delta
/// span the gap between calls, which is the same on every platform: the first
/// call after boot has no previous sample and says so, every call after that is
/// real, and the About tab polls on a five-second cache so the second call is
/// never far off.
#[cfg(test)]
#[allow(dead_code)]
static PROCESS_SAMPLER: std::sync::LazyLock<std::sync::Mutex<ProcessSampler>> =
    std::sync::LazyLock::new(|| std::sync::Mutex::new(ProcessSampler::new()));

#[cfg(test)]
struct ProcessSampler {
    sys: sysinfo::System,
    me: sysinfo::Pid,
    /// False until one sample has been taken. The first has no previous CPU
    /// time to difference against.
    baseline: bool,
}

#[cfg(test)]
impl ProcessSampler {
    fn new() -> Self {
        let mut sys = sysinfo::System::new();
        let me = sysinfo::Pid::from_u32(std::process::id());
        sys.refresh_memory();
        sys.refresh_cpu_usage();
        sys.refresh_processes(sysinfo::ProcessesToUpdate::Some(&[me]), true);
        Self {
            sys,
            me,
            baseline: false,
        }
    }

    /// One sample. `None` only when the OS will not report the process at all.
    fn sample(&mut self) -> Option<ProcessInfo> {
        self.sys.refresh_cpu_usage();
        self.sys
            .refresh_processes(sysinfo::ProcessesToUpdate::Some(&[self.me]), true);
        let had_baseline = self.baseline;
        self.baseline = true;

        let p = self.sys.process(self.me)?;
        Some(ProcessInfo {
            pid: self.me.as_u32(),
            memory_bytes: p.memory(),
            virtual_memory_bytes: p.virtual_memory(),
            cpu_usage: had_baseline.then(|| p.cpu_usage()),
            // Linux-only in sysinfo; `None` everywhere else rather than a
            // made-up 1.
            threads: p.tasks().map(|t| t.len()),
            uptime_secs: p.run_time(),
        })
    }
}

/// Recompute the data-directory footprint on demand and return it.
///
/// POST /api/stats/data-dir/refresh
///
/// The walk never runs on the polling path — the About tab's manual refresh
/// button is the only caller. A few seconds of blocking walk is acceptable
/// here because the user explicitly asked for a fresh number.
#[utoipa::path(
    post,
    path = "/api/stats/data-dir/refresh",
    tag = "stats",
    responses(
        (status = 200, description = "Recomputed data-directory usage"),
    )
)]
pub async fn refresh_data_dir_usage_handler() -> HandlerResult<serde_json::Value> {
    let info = refresh_data_dir_usage()
        .await
        .map_err(|e| ErrorResponse::internal(format!("Failed to measure data directory: {e}")))?;
    ok(json!({ "data_dir": info }))
}

/// Detect GPUs on the system.
pub fn detect_gpus() -> Vec<GpuInfo> {
    let mut gpus = Vec::new();

    // Try to detect NVIDIA GPUs using nvidia-smi
    if let Ok(output) = std::process::Command::new("nvidia-smi")
        .arg("--query-gpu=name,memory.total,driver_version")
        .arg("--format=csv,noheader,nounits")
        .output()
        && output.status.success()
    {
        let stdout = String::from_utf8_lossy(&output.stdout);
        for line in stdout.lines() {
            let parts: Vec<&str> = line.trim().split(',').collect();
            if parts.len() >= 3 {
                let name = parts[0].trim().to_string();
                let memory_mb = parts[1].trim().parse::<u64>().ok();
                let driver_version = Some(parts[2].trim().to_string());
                gpus.push(GpuInfo {
                    name,
                    vendor: "nvidia".to_string(),
                    total_memory_mb: memory_mb,
                    driver_version,
                });
            }
        }
        return gpus;
    }

    // Try to detect AMD GPUs using rocm-smi or lspci
    if let Ok(output) = std::process::Command::new("rocm-smi")
        .arg("--showproductname")
        .output()
        && output.status.success()
    {
        let stdout = String::from_utf8_lossy(&output.stdout);
        // Parse rocm-smi output for GPU names
        for line in stdout.lines() {
            if line.contains("Card series") || line.contains("GPU") {
                let name = line
                    .split(':')
                    .next_back()
                    .map(|s| s.trim().to_string())
                    .unwrap_or_else(|| "AMD GPU".to_string());
                gpus.push(GpuInfo {
                    name,
                    vendor: "amd".to_string(),
                    total_memory_mb: None,
                    driver_version: None,
                });
            }
        }
        if !gpus.is_empty() {
            return gpus;
        }
    }

    // Try to detect Apple Silicon GPUs
    if std::env::consts::OS == "macos"
        && std::env::consts::ARCH == "aarch64"
        && let Ok(output) = std::process::Command::new("system_profiler")
            .arg("SPDisplaysDataType")
            .arg("-json")
            .output()
        && output.status.success()
    {
        let stdout = String::from_utf8_lossy(&output.stdout);
        // Look for Apple GPU in the output
        if stdout.contains("Apple") && stdout.contains("GPU") {
            gpus.push(GpuInfo {
                name: "Apple Silicon GPU".to_string(),
                vendor: "apple".to_string(),
                total_memory_mb: None,
                driver_version: None,
            });
        }
        return gpus;
    }

    // Check NVIDIA Jetson integrated GPU sysfs node on Linux before lspci fallback
    if std::env::consts::OS == "linux"
        && [
            "/sys/devices/gpu.0/load",
            "/sys/devices/platform/17000000.ga10b/load",
            "/sys/devices/platform/gpu.0/load",
        ]
        .iter()
        .any(|p| std::path::Path::new(p).exists())
    {
        gpus.push(GpuInfo {
            name: "NVIDIA Jetson GPU".to_string(),
            vendor: "nvidia".to_string(),
            total_memory_mb: None,
            driver_version: None,
        });
        return gpus;
    }

    // Fallback: try lspci for basic GPU detection (Linux)
    if std::env::consts::OS == "linux"
        && let Ok(output) = std::process::Command::new("lspci").arg("-nn").output()
        && output.status.success()
    {
        let stdout = String::from_utf8_lossy(&output.stdout);
        for line in stdout.lines() {
            if line.contains("VGA compatible controller")
                || line.contains("3D controller")
                || line.contains("Display")
            {
                // Extract GPU name
                if let Some(colon_pos) = line.find(':') {
                    let name_part = &line[colon_pos + 1..];
                    let name = name_part
                        .split('(')
                        .next()
                        .map(|s| s.trim().to_string())
                        .unwrap_or_else(|| "Unknown GPU".to_string());

                    // Determine vendor
                    let vendor = if line.contains("NVIDIA") || line.contains("10de") {
                        "nvidia"
                    } else if line.contains("AMD") || line.contains("1002") {
                        "amd"
                    } else if line.contains("Intel") || line.contains("8086") {
                        "intel"
                    } else {
                        "other"
                    };

                    gpus.push(GpuInfo {
                        name,
                        vendor: vendor.to_string(),
                        total_memory_mb: None,
                        driver_version: None,
                    });
                }
            }
        }
    }

    gpus
}

/// Get device-specific statistics.
///
/// GET /api/stats/devices
#[utoipa::path(
    get,
    path = "/api/stats/devices",
    tag = "stats",
    responses(
        (status = 200, description = "Device counts by status/type"),
    )
)]
pub async fn get_device_stats_handler(
    State(state): State<ServerState>,
) -> HandlerResult<serde_json::Value> {
    let configs = state.devices.service.list_devices();

    let mut devices_with_stats = Vec::new();
    for config in configs {
        // Get metrics count for this device
        let metrics_count = state
            .devices
            .service
            .get_current_metrics(&config.device_id)
            .await
            .map(|m| m.len())
            .unwrap_or(0);

        // Get actual connection status from DeviceService
        let device_status = state
            .devices
            .service
            .get_device_status(&config.device_id)
            .await;
        let is_online = device_status.is_connected_within(
            state
                .devices
                .service
                .effective_offline_timeout(&config.device_id),
        );

        devices_with_stats.push(json!({
            "device_id": config.device_id,
            "device_type": config.device_type,
            "name": config.name,
            "online": is_online,
            "metrics_count": metrics_count,
            "last_seen": device_status.last_seen,
        }));
    }

    let online_count = devices_with_stats
        .iter()
        .filter(|d| d["online"].as_bool().unwrap_or(false))
        .count();

    ok(json!({
        "stats": {
            "total_devices": devices_with_stats.len(),
            "online_devices": online_count,
            "offline_devices": devices_with_stats.len() - online_count,
            "devices": devices_with_stats,
        }
    }))
}

/// Get rule-specific statistics.
///
/// GET /api/stats/rules
#[utoipa::path(
    get,
    path = "/api/stats/rules",
    tag = "stats",
    responses(
        (status = 200, description = "Rule counts and recent executions"),
    )
)]
pub async fn get_rule_stats_handler(
    State(state): State<ServerState>,
) -> HandlerResult<serde_json::Value> {
    let rules = state.automation.rule_engine.list_rules().await;

    let enabled_count = rules.iter().filter(|r| r.enabled).count();
    let disabled_count = rules.len() - enabled_count;

    // Group by type if available
    let by_type: std::collections::HashMap<String, usize> = std::collections::HashMap::new();

    ok(json!({
        "stats": {
            "total_rules": rules.len(),
            "enabled_rules": enabled_count,
            "disabled_rules": disabled_count,
            "by_type": by_type,
        }
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_system_stats_serialization() {
        let stats = SystemStats {
            devices: DeviceStats {
                total_devices: 10,
                online_devices: 8,
                offline_devices: 2,
                devices_with_metrics: 7,
            },
            rules: RuleStats {
                total_rules: 5,
                enabled_rules: 3,
                disabled_rules: 2,
                triggered_today: 10,
            },
            alerts: AlertStats {
                active_alerts: 1,
                by_severity: json!({"critical": 1}),
                alerts_today: 3,
            },
            agents: AgentSummaryStats {
                total: 4,
                active: 2,
            },
            transforms: TransformSummaryStats {
                total: 3,
                enabled: 2,
            },
            system: SystemInfo {
                version: "0.1.0".to_string(),
                uptime: 3600,
                platform: "linux".to_string(),
                arch: "x86_64".to_string(),
                cpu_count: 8,
                total_memory: 16_000_000_000,
                used_memory: 8_000_000_000,
                free_memory: 4_000_000_000,
                available_memory: 8_000_000_000,
                gpus: vec![],
                cpu_usage: 42.0,
                cpu_temp_c: None,
                net_rx_kbps: None,
                net_tx_kbps: None,
                disk_usage_percent: None,
                disk_used_gb: None,
                disk_free_gb: None,
                gpu_usage: None,
                gpu_memory_percent: None,
                disks: vec![],
                networks: vec![],
                process: None,
                data_dir: None,
            },
        };

        let json_str = serde_json::to_string(&stats).unwrap();
        assert!(json_str.contains("total_devices"));
        assert!(json_str.contains("total_rules"));
    }
}

#[cfg(test)]
mod sampler_tests {
    use super::*;

    /// The property the whole design rests on: the first sample has no previous
    /// CPU time to difference against and says so, and the second — after any
    /// real interval — carries a figure.
    ///
    /// This is what CI caught the hard way. The first version refreshed twice
    /// inside one call and read 0.0% forever on Linux; three refreshes happened
    /// to work on macOS, which is where it was checked. A sampler that outlives
    /// the call makes the delta span the gap between calls, and this asserts
    /// that on whatever platform it runs.
    #[test]
    fn the_first_sample_has_no_baseline_and_the_second_has_a_figure() {
        let mut sampler = ProcessSampler::new();

        let first = sampler.sample().expect("the OS reports this process");
        assert!(
            first.cpu_usage.is_none(),
            "with no previous sample there is nothing to difference against, and a \
             zero here would read like a measurement: {first:?}"
        );
        assert!(first.pid > 0);

        std::thread::sleep(std::time::Duration::from_millis(250));
        let second = sampler.sample().expect("the OS reports this process");
        assert!(
            second.cpu_usage.is_some_and(|v| v.is_finite() && v >= 0.0),
            "the second sample has a delta to report: {second:?}"
        );
        assert_eq!(second.pid, first.pid);
    }
}

#[cfg(test)]
mod s1_3_system_stats_tests {
    use super::*;
    use neomind_devices::{ConnectionConfig, DeviceConfig, DeviceTypeTemplate};

    #[tokio::test]
    async fn ten_offline_webhook_devices_yield_zero_online_in_system_stats() {
        let state = ServerState::new_for_testing().await;
        state
            .devices
            .service
            .register_template(DeviceTypeTemplate::new("webhook_sensor", "Webhook Sensor"))
            .await
            .expect("register template");

        for i in 0..10 {
            let cfg = DeviceConfig {
                device_id: format!("stats-wh-{i}"),
                name: format!("Stats Webhook {i}"),
                device_type: "webhook_sensor".to_string(),
                adapter_type: "webhook".to_string(),
                connection_config: ConnectionConfig::default(),
                adapter_id: None,
                last_seen: 0,
                offline_timeout_secs: None,
            };
            state
                .devices
                .service
                .register_device(cfg)
                .await
                .expect("register webhook device");
        }

        let resp = get_system_stats_handler(State(state))
            .await
            .expect("stats/system succeeds")
            .0
            .data
            .expect("data payload");
        let devices = &resp["stats"]["devices"];
        assert_eq!(devices["total_devices"], json!(10));
        assert_eq!(devices["online_devices"], json!(0));
        assert_eq!(devices["offline_devices"], json!(10));
        assert!(
            resp["stats"].get("alerts").is_some(),
            "SystemStats must serialize `alerts` field"
        );
        assert!(
            resp["stats"].get("agents").is_some(),
            "SystemStats must serialize `agents` summary field"
        );
        assert!(
            resp["stats"].get("transforms").is_some(),
            "SystemStats must serialize `transforms` summary field"
        );
    }

    #[tokio::test]
    async fn systemone_stats_handler_returns_telemetry_snapshot() {
        let state = ServerState::new_for_testing().await;
        let resp = get_systemone_stats_handler(State(state))
            .await
            .expect("stats/systemone succeeds")
            .0
            .data
            .expect("data payload");
        assert!(resp.get("runtime").is_some(), "must include runtime object");
        assert!(
            resp["runtime"].get("configured").is_some(),
            "runtime must include configured flag"
        );
        assert!(
            resp.get("telemetry").is_some(),
            "must include telemetry snapshot"
        );
        assert!(
            resp["telemetry"].get("by_pillar").is_some(),
            "telemetry must include by_pillar map"
        );
        let pcfg = resp
            .get("pillars_config")
            .expect("must include pillars_config");
        for key in [
            "alert_triage",
            "patrol_gate",
            "injection_guard",
            "skill_routing",
            "stop_gate",
            "device_discovery",
            "memory_gate",
            "confirm_intent",
            "im_agent_routing",
            "im_outreach_gate",
            "vision_fastpath",
        ] {
            assert!(
                pcfg.get(key).is_some(),
                "pillars_config must include '{key}'"
            );
        }
        assert!(pcfg.get("pre_turn_intent").is_none());
        assert!(pcfg.get("semantic_suggestions").is_none());
        assert!(
            resp.get("gateway").is_some(),
            "must include gateway snapshot"
        );
    }

    #[tokio::test]
    #[serial_test::serial]
    async fn systemone_policy_persists_and_enforces_admin_rbac() {
        use axum::body::Body;
        use axum::http::{Method, Request, StatusCode};
        use neomind_core::decision::{
            PillarRuntimeOverride, PolicyRegistrySnapshot, restore_global_policy,
            snapshot_global_policy,
        };
        use tower::ServiceExt;

        static POLICY_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
        let _guard = POLICY_LOCK.lock().await;
        struct RestoreGuard(PolicyRegistrySnapshot);
        impl Drop for RestoreGuard {
            fn drop(&mut self) {
                restore_global_policy(&self.0);
            }
        }
        let _restore = RestoreGuard(snapshot_global_policy());
        restore_global_policy(&PolicyRegistrySnapshot::default());

        let state = ServerState::new_for_testing().await;
        // Ensure registration is open in test user_state or register directly.
        state.auth.user_state.set_allow_registration(true);
        state
            .auth
            .user_state
            .register(
                "sys1_user",
                "password123",
                crate::auth_users::UserRole::User,
            )
            .await
            .expect("register user");
        state
            .auth
            .user_state
            .register(
                "sys1_admin",
                "password123",
                crate::auth_users::UserRole::Admin,
            )
            .await
            .expect("register admin");
        let user_token = state
            .auth
            .user_state
            .login("sys1_user", "password123")
            .await
            .expect("login user")
            .token;
        let admin_token = state
            .auth
            .user_state
            .login("sys1_admin", "password123")
            .await
            .expect("login admin")
            .token;

        let app = crate::server::router::create_router_with_state(state.clone());

        // Non-admin GET /api/stats/systemone succeeds.
        let get_resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::GET)
                    .uri("/api/stats/systemone")
                    .header("authorization", format!("Bearer {user_token}"))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(get_resp.status(), StatusCode::OK);

        // Non-admin PUT /api/stats/systemone is forbidden.
        let forbidden_resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::PUT)
                    .uri("/api/stats/systemone")
                    .header("authorization", format!("Bearer {user_token}"))
                    .header("content-type", "application/json")
                    .body(Body::from(r#"{"global_enabled":false}"#))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(forbidden_resp.status(), StatusCode::FORBIDDEN);
        assert!(neomind_core::decision::is_systemone_globally_enabled());

        // Admin PUT /api/stats/systemone updates patrol_gate independently and persists to settings.redb.
        let body = serde_json::json!({
            "pillars": {
                "patrol_gate": {
                    "mode": "shadow",
                    "threshold": 0.13,
                    "timeout_ms": 2200
                }
            }
        });
        let admin_resp = app
            .oneshot(
                Request::builder()
                    .method(Method::PUT)
                    .uri("/api/stats/systemone")
                    .header("authorization", format!("Bearer {admin_token}"))
                    .header("content-type", "application/json")
                    .body(Body::from(body.to_string()))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(admin_resp.status(), StatusCode::OK);

        let updated = get_systemone_stats_handler(State(state.clone()))
            .await
            .unwrap()
            .0
            .data
            .unwrap();
        assert_eq!(updated["pillars_config"]["patrol_gate"]["mode"], "shadow");
        assert_eq!(updated["pillars_config"]["alert_triage"]["mode"], "auto");

        let saved_val = neomind_storage::SettingsStore::open(state.data_dir.join("settings.redb"))
            .unwrap()
            .load_systemone_policy()
            .unwrap()
            .expect("policy persisted in settings.redb");
        let saved: PolicyRegistrySnapshot = serde_json::from_value(saved_val).unwrap();
        assert_eq!(
            saved.pillars.get("patrol_gate"),
            Some(&PillarRuntimeOverride {
                mode: Some("shadow".to_string()),
                threshold: Some(0.13),
                timeout_ms: Some(2200),
            })
        );

        // Simulate restart: wipe in-memory registry and restore from persisted snapshot.
        restore_global_policy(&PolicyRegistrySnapshot::default());
        assert_eq!(
            neomind_core::decision::pillar_policy_override("patrol_gate"),
            None
        );
        restore_global_policy(&saved);
        assert_eq!(
            neomind_core::decision::pillar_policy_override("patrol_gate").and_then(|o| o.mode),
            Some("shadow".to_string())
        );

        // Explicitly overriding patrol_gate to off and resetting to default restores auto.
        neomind_core::decision::apply_global_policy_patch(
            &neomind_core::decision::PolicyRegistryPatch {
                pillars: std::collections::BTreeMap::from([(
                    "patrol_gate".to_string(),
                    PillarRuntimeOverride {
                        mode: Some("off".to_string()),
                        threshold: None,
                        timeout_ms: None,
                    },
                )]),
                ..Default::default()
            },
        );
        let forced_off = get_systemone_stats_handler(State(state.clone()))
            .await
            .unwrap()
            .0
            .data
            .unwrap();
        assert_eq!(forced_off["pillars_config"]["patrol_gate"]["mode"], "off");

        neomind_core::decision::apply_global_policy_patch(
            &neomind_core::decision::PolicyRegistryPatch {
                pillars: std::collections::BTreeMap::from([(
                    "patrol_gate".to_string(),
                    PillarRuntimeOverride {
                        mode: Some("default".to_string()),
                        threshold: None,
                        timeout_ms: None,
                    },
                )]),
                ..Default::default()
            },
        );
        let reset_default = get_systemone_stats_handler(State(state))
            .await
            .unwrap()
            .0
            .data
            .unwrap();
        assert_eq!(
            reset_default["pillars_config"]["patrol_gate"]["mode"],
            "auto"
        );
    }
}

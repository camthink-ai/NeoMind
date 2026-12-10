//! Persistent system metrics sampler and virtual telemetry publisher.
//!
//! Collects host (`system:host`) and NeoMind process/platform (`system:neomind`)
//! metrics via a long-lived `sysinfo` sampler (eliminating per-request 200ms CPU
//! baseline sleeps), caches the latest host snapshot in memory for fast
//! `/api/stats/system` responses, and periodically publishes metrics through
//! [`VirtualMetricPublisher`] into `telemetry.redb` + `EventBus` + `RuleEngine`.

use std::collections::HashSet;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use neomind_core::datasource::DataSourceId;
use neomind_core::MetricValue as CoreMetricValue;
use neomind_devices::DeviceService;
use neomind_messages::{MessageManager, MessageSeverity, MessageStatus};
use neomind_rules::{store::RuleStore, RuleEngine};
use tokio::sync::{Mutex as AsyncMutex, RwLock};

use crate::automation::metric_publish::VirtualMetricPublisher;
use crate::handlers::stats::{
    detect_gpus, kick_and_get_data_dir_usage, DataDirInfo, DiskInfo, GpuInfo, NetInfo, ProcessInfo,
};

const BYTES_PER_MIB: f64 = 1024.0 * 1024.0;
const BYTES_PER_GIB: f64 = 1024.0 * 1024.0 * 1024.0;
const DEFAULT_INTERVAL_SECS: u64 = 30;
const MIN_INTERVAL_SECS: u64 = 5;
const HOST_SNAPSHOT_TTL_SECS: i64 = 15;

/// Static catalog entry for a dynamic system telemetry metric.
#[derive(Debug, Clone, Copy)]
pub struct SystemMetricSpec {
    /// Scope part of `system:<scope>:<metric>` (`"host"` or `"neomind"`).
    pub scope: &'static str,
    /// Human-readable source display name (`"Host System"` or `"NeoMind Server"`).
    pub scope_display_name: &'static str,
    /// Metric identifier.
    pub metric: &'static str,
    /// Human-readable metric label.
    pub display_name: &'static str,
    /// Unit string (`"%"`, `"GB"`, `"KB/s"`, `"°C"`, `"MB"`, `"s"`, `""`).
    pub unit: &'static str,
    /// Data type label (`"float"` or `"integer"`).
    pub data_type: &'static str,
    /// Concise metric description.
    pub description: &'static str,
}

impl SystemMetricSpec {
    /// Full storage key (e.g. `"system:host:cpu_usage"`).
    pub fn storage_key(&self) -> String {
        DataSourceId::system(self.scope, self.metric).storage_key()
    }
}

/// Complete catalog of all 22 dynamic system telemetry metrics.
pub const SYSTEM_METRIC_SPECS: &[SystemMetricSpec] = &[
    // --- system:host (13 metrics) ---
    SystemMetricSpec {
        scope: "host",
        scope_display_name: "Host System",
        metric: "cpu_usage",
        display_name: "CPU Usage",
        unit: "%",
        data_type: "float",
        description: "Host global CPU utilization (0-100%)",
    },
    SystemMetricSpec {
        scope: "host",
        scope_display_name: "Host System",
        metric: "memory_percent",
        display_name: "Memory Usage",
        unit: "%",
        data_type: "float",
        description: "Host memory utilization (used / total * 100%)",
    },
    SystemMetricSpec {
        scope: "host",
        scope_display_name: "Host System",
        metric: "used_memory_gb",
        display_name: "Used Memory",
        unit: "GB",
        data_type: "float",
        description: "Host memory currently used in GiB",
    },
    SystemMetricSpec {
        scope: "host",
        scope_display_name: "Host System",
        metric: "available_memory_gb",
        display_name: "Available Memory",
        unit: "GB",
        data_type: "float",
        description: "Host memory available for allocation in GiB",
    },
    SystemMetricSpec {
        scope: "host",
        scope_display_name: "Host System",
        metric: "free_memory_gb",
        display_name: "Free Memory",
        unit: "GB",
        data_type: "float",
        description: "Host unallocated free memory in GiB",
    },
    SystemMetricSpec {
        scope: "host",
        scope_display_name: "Host System",
        metric: "disk_usage_percent",
        display_name: "Disk Usage",
        unit: "%",
        data_type: "float",
        description: "Primary data disk utilization percentage",
    },
    SystemMetricSpec {
        scope: "host",
        scope_display_name: "Host System",
        metric: "disk_used_gb",
        display_name: "Disk Used",
        unit: "GB",
        data_type: "float",
        description: "Primary data disk used capacity in GiB",
    },
    SystemMetricSpec {
        scope: "host",
        scope_display_name: "Host System",
        metric: "disk_free_gb",
        display_name: "Disk Available",
        unit: "GB",
        data_type: "float",
        description: "Primary data disk available capacity in GiB",
    },
    SystemMetricSpec {
        scope: "host",
        scope_display_name: "Host System",
        metric: "net_rx_kbps",
        display_name: "Network Download Rate",
        unit: "KB/s",
        data_type: "float",
        description: "Host aggregate non-loopback network receive rate",
    },
    SystemMetricSpec {
        scope: "host",
        scope_display_name: "Host System",
        metric: "net_tx_kbps",
        display_name: "Network Upload Rate",
        unit: "KB/s",
        data_type: "float",
        description: "Host aggregate non-loopback network transmit rate",
    },
    SystemMetricSpec {
        scope: "host",
        scope_display_name: "Host System",
        metric: "cpu_temp_c",
        display_name: "CPU Temperature",
        unit: "°C",
        data_type: "float",
        description: "Host SoC/CPU thermal sensor temperature (when reported)",
    },
    SystemMetricSpec {
        scope: "host",
        scope_display_name: "Host System",
        metric: "gpu_usage",
        display_name: "GPU Utilization",
        unit: "%",
        data_type: "float",
        description: "NVIDIA GPU compute utilization (when available)",
    },
    SystemMetricSpec {
        scope: "host",
        scope_display_name: "Host System",
        metric: "gpu_memory_percent",
        display_name: "GPU Memory Usage",
        unit: "%",
        data_type: "float",
        description: "NVIDIA GPU VRAM utilization (when available)",
    },
    // --- system:neomind (9 metrics) ---
    SystemMetricSpec {
        scope: "neomind",
        scope_display_name: "NeoMind Server",
        metric: "process_cpu_percent",
        display_name: "Process CPU Usage",
        unit: "%",
        data_type: "float",
        description: "NeoMind process CPU usage (single-core percentage)",
    },
    SystemMetricSpec {
        scope: "neomind",
        scope_display_name: "NeoMind Server",
        metric: "process_memory_mb",
        display_name: "Process Memory (RSS)",
        unit: "MB",
        data_type: "float",
        description: "NeoMind process resident memory in MiB",
    },
    SystemMetricSpec {
        scope: "neomind",
        scope_display_name: "NeoMind Server",
        metric: "data_dir_mb",
        display_name: "Data Directory Size",
        unit: "MB",
        data_type: "float",
        description: "NeoMind data directory footprint in MiB",
    },
    SystemMetricSpec {
        scope: "neomind",
        scope_display_name: "NeoMind Server",
        metric: "uptime_secs",
        display_name: "Server Uptime",
        unit: "s",
        data_type: "integer",
        description: "Seconds since NeoMind server started",
    },
    SystemMetricSpec {
        scope: "neomind",
        scope_display_name: "NeoMind Server",
        metric: "devices_total",
        display_name: "Total Devices",
        unit: "",
        data_type: "integer",
        description: "Total registered devices",
    },
    SystemMetricSpec {
        scope: "neomind",
        scope_display_name: "NeoMind Server",
        metric: "devices_online",
        display_name: "Online Devices",
        unit: "",
        data_type: "integer",
        description: "Devices currently online",
    },
    SystemMetricSpec {
        scope: "neomind",
        scope_display_name: "NeoMind Server",
        metric: "devices_offline",
        display_name: "Offline Devices",
        unit: "",
        data_type: "integer",
        description: "Devices currently offline",
    },
    SystemMetricSpec {
        scope: "neomind",
        scope_display_name: "NeoMind Server",
        metric: "active_alerts",
        display_name: "Active Alerts",
        unit: "",
        data_type: "integer",
        description: "Active system alerts and messages",
    },
    SystemMetricSpec {
        scope: "neomind",
        scope_display_name: "NeoMind Server",
        metric: "rules_triggered_today",
        display_name: "Rules Triggered Today",
        unit: "",
        data_type: "integer",
        description: "Rule executions since UTC midnight",
    },
];

/// Cached host hardware + process snapshot returned by [`SystemMetricsService`].
#[derive(Debug, Clone)]
pub struct HostMetricsSnapshot {
    pub captured_at: i64,
    pub cpu_count: usize,
    pub total_memory: u64,
    pub used_memory: u64,
    pub free_memory: u64,
    pub available_memory: u64,
    pub cpu_usage: f32,
    pub cpu_temp_c: Option<f32>,
    pub disks: Vec<DiskInfo>,
    pub disk_usage_percent: Option<f64>,
    pub disk_used_gb: Option<f64>,
    pub disk_free_gb: Option<f64>,
    pub networks: Vec<NetInfo>,
    pub net_rx_kbps: Option<f64>,
    pub net_tx_kbps: Option<f64>,
    pub gpus: Vec<GpuInfo>,
    pub gpu_usage: Option<f64>,
    pub gpu_memory_percent: Option<f64>,
    pub process: Option<ProcessInfo>,
    pub data_dir: Option<DataDirInfo>,
}

/// Long-lived sysinfo sampler that keeps CPU and network rate baselines alive across calls.
struct HostSampler {
    sys: sysinfo::System,
    disks: sysinfo::Disks,
    networks: sysinfo::Networks,
    components: sysinfo::Components,
    me: sysinfo::Pid,
    baseline_taken: bool,
    prev_net: Option<(Instant, u64, u64)>,
}

impl HostSampler {
    fn new() -> Self {
        let mut sys = sysinfo::System::new();
        let me = sysinfo::Pid::from_u32(std::process::id());
        sys.refresh_memory();
        sys.refresh_cpu_usage();
        sys.refresh_processes(sysinfo::ProcessesToUpdate::Some(&[me]), true);

        let disks = sysinfo::Disks::new_with_refreshed_list();
        let networks = sysinfo::Networks::new_with_refreshed_list();
        let components = sysinfo::Components::new_with_refreshed_list();

        let (init_rx, init_tx) = sum_non_loopback_bytes(&networks);

        Self {
            sys,
            disks,
            networks,
            components,
            me,
            baseline_taken: false,
            prev_net: Some((Instant::now(), init_rx, init_tx)),
        }
    }

    fn sample(&mut self, gpu_cache: &Arc<OnceLock<Vec<GpuInfo>>>) -> HostMetricsSnapshot {
        self.sys.refresh_memory();
        self.sys.refresh_cpu_usage();
        self.sys
            .refresh_processes(sysinfo::ProcessesToUpdate::Some(&[self.me]), true);
        self.disks.refresh_list();
        self.disks.refresh();
        self.networks.refresh_list();
        self.networks.refresh();
        self.components.refresh_list();
        self.components.refresh();

        let had_baseline = self.baseline_taken;
        self.baseline_taken = true;

        let cpu_count = std::thread::available_parallelism()
            .map(|c| c.get())
            .unwrap_or(1);
        let total_memory = self.sys.total_memory();
        let used_memory = self.sys.used_memory();
        let free_memory = self.sys.free_memory();
        let raw_available_memory = self.sys.available_memory();
        // Workaround for `sysinfo 0.32` on macOS subtracting compressor_page_count
        // from (free + inactive + purgeable), which under-reports available RAM.
        #[cfg(target_os = "macos")]
        let available_memory = raw_available_memory
            .max(total_memory.saturating_sub(used_memory))
            .min(total_memory);
        #[cfg(not(target_os = "macos"))]
        let available_memory = raw_available_memory;
        let cpu_usage = self.sys.global_cpu_usage();
        let cpu_temp_c = extract_cpu_temperature(&self.components);

        // Mounted filesystems (dedup APFS shared volumes by (total, used)).
        let mut seen_disks = HashSet::new();
        let disks: Vec<DiskInfo> = self
            .disks
            .iter()
            .filter_map(|d| {
                let total = d.total_space();
                let available = d.available_space();
                let used = total.saturating_sub(available);
                if !seen_disks.insert((total, used)) {
                    return None;
                }
                Some(DiskInfo {
                    name: d.name().to_string_lossy().to_string(),
                    mount: d.mount_point().to_string_lossy().to_string(),
                    total,
                    used,
                    available,
                })
            })
            .collect();

        let data_dir_path = neomind_core::paths::data_dir();
        let (disk_usage_percent, disk_used_gb, disk_free_gb) =
            match select_primary_disk(&disks, &data_dir_path) {
                Some(primary) => {
                    let pct = if primary.total > 0 {
                        Some(round2((primary.used as f64 / primary.total as f64) * 100.0))
                    } else {
                        None
                    };
                    (
                        pct,
                        Some(round2(primary.used as f64 / BYTES_PER_GIB)),
                        Some(round2(primary.available as f64 / BYTES_PER_GIB)),
                    )
                }
                None => (None, None, None),
            };

        // Network interfaces (skip loopback & virtual IPv6-only interfaces in UI list)
        let networks: Vec<NetInfo> = self
            .networks
            .iter()
            .filter_map(|(name, net)| {
                if name.starts_with("lo") {
                    return None;
                }
                let ip = net
                    .ip_networks()
                    .iter()
                    .find(|n| n.addr.is_ipv4())
                    .map(|n| n.addr.to_string())?;
                Some(NetInfo {
                    name: name.to_string(),
                    ip,
                    mac: net.mac_address().to_string(),
                    rx_bytes: net.total_received(),
                    tx_bytes: net.total_transmitted(),
                })
            })
            .collect();

        let now_inst = Instant::now();
        let (curr_rx, curr_tx) = sum_non_loopback_bytes(&self.networks);
        let (net_rx_kbps, net_tx_kbps) = match self.prev_net {
            Some((prev_inst, prev_rx, prev_tx)) => {
                let elapsed = now_inst.saturating_duration_since(prev_inst).as_secs_f64();
                match compute_net_rates_kbps(Some((prev_rx, prev_tx)), curr_rx, curr_tx, elapsed) {
                    Some((rx, tx)) => (Some(rx), Some(tx)),
                    None => (None, None),
                }
            }
            None => (None, None),
        };
        self.prev_net = Some((now_inst, curr_rx, curr_tx));

        let gpus = match gpu_cache.get() {
            Some(cached) => cached.clone(),
            None => {
                let detected = detect_gpus();
                let _ = gpu_cache.set(detected.clone());
                detected
            }
        };

        let (gpu_usage, gpu_memory_percent) = query_gpu_utilization(&gpus, total_memory);

        let process = self.sys.process(self.me).map(|p| ProcessInfo {
            pid: self.me.as_u32(),
            memory_bytes: p.memory(),
            virtual_memory_bytes: p.virtual_memory(),
            cpu_usage: had_baseline.then(|| p.cpu_usage()),
            threads: p.tasks().map(|t| t.len()),
            uptime_secs: p.run_time(),
        });

        let data_dir = kick_and_get_data_dir_usage();

        HostMetricsSnapshot {
            captured_at: chrono::Utc::now().timestamp(),
            cpu_count,
            total_memory,
            used_memory,
            free_memory,
            available_memory,
            cpu_usage,
            cpu_temp_c,
            disks,
            disk_usage_percent,
            disk_used_gb,
            disk_free_gb,
            networks,
            net_rx_kbps,
            net_tx_kbps,
            gpus,
            gpu_usage,
            gpu_memory_percent,
            process,
            data_dir,
        }
    }
}

/// Dependencies needed by [`SystemMetricsService`] to sample & publish platform metrics.
#[derive(Clone)]
pub struct SystemMetricsPublishDeps {
    pub device_service: Arc<DeviceService>,
    pub rule_engine: Arc<RuleEngine>,
    pub rule_store: Option<Arc<RuleStore>>,
    pub message_manager: Arc<MessageManager>,
    pub gpu_info: Arc<OnceLock<Vec<GpuInfo>>>,
    pub publisher: Option<Arc<VirtualMetricPublisher>>,
    pub started_at: i64,
}

/// Service owning the persistent host sampler and background telemetry collection loop.
pub struct SystemMetricsService {
    snapshot: RwLock<Option<HostMetricsSnapshot>>,
    sample_lock: AsyncMutex<()>,
    sampler: Arc<Mutex<HostSampler>>,
    gpu_info: Arc<OnceLock<Vec<GpuInfo>>>,
    background_enabled: bool,
    persistence_enabled: AtomicBool,
    interval_secs: u64,
}

impl SystemMetricsService {
    /// Create a new [`SystemMetricsService`] configured from environment and retention policy.
    pub fn new(gpu_info: Arc<OnceLock<Vec<GpuInfo>>>, retention_hours: Option<u64>) -> Self {
        let (interval_secs, env_enabled) = parse_interval_from_env();
        let policy_persist = retention_hours != Some(0);
        Self {
            snapshot: RwLock::new(None),
            sample_lock: AsyncMutex::new(()),
            sampler: Arc::new(Mutex::new(HostSampler::new())),
            gpu_info,
            background_enabled: env_enabled,
            persistence_enabled: AtomicBool::new(env_enabled && policy_persist),
            interval_secs,
        }
    }

    /// Runtime toggle called when `RetentionConfig.system_metrics_retention` changes.
    pub fn set_persistence_enabled(&self, enabled: bool) {
        let env_disabled = std::env::var("NEOMIND_SYSTEM_METRICS_INTERVAL_SECS")
            .ok()
            .and_then(|v| v.trim().parse::<u64>().ok())
            == Some(0);
        self.persistence_enabled
            .store(enabled && !env_disabled, Ordering::Relaxed);
    }

    /// Return whether persistence into `telemetry.redb` is currently active.
    pub fn is_persistence_enabled(&self) -> bool {
        self.persistence_enabled.load(Ordering::Relaxed)
    }

    /// Configured sampling interval in seconds.
    pub fn interval_secs(&self) -> u64 {
        self.interval_secs
    }

    /// Return cached host snapshot if fresh (`< 15s`), otherwise perform a single-flight sample.
    pub async fn get_host_snapshot(&self) -> HostMetricsSnapshot {
        let now = chrono::Utc::now().timestamp();
        if let Some(snap) = self.snapshot.read().await.as_ref() {
            if now - snap.captured_at < HOST_SNAPSHOT_TTL_SECS {
                return snap.clone();
            }
        }

        let _guard = self.sample_lock.lock().await;
        let now = chrono::Utc::now().timestamp();
        if let Some(snap) = self.snapshot.read().await.as_ref() {
            if now - snap.captured_at < HOST_SNAPSHOT_TTL_SECS {
                return snap.clone();
            }
        }

        let fresh = self.sample_host_blocking().await;
        *self.snapshot.write().await = Some(fresh.clone());
        fresh
    }

    /// Force a fresh host sample and publish all dynamic system metrics.
    /// When TSDB persistence is disabled (`retention == 0`), storage writes are
    /// skipped while `EventBus` and `RuleEngine` / `UnifiedValueProvider` still
    /// receive live updates.
    pub async fn sample_and_publish(&self, deps: &SystemMetricsPublishDeps) {
        let host_snap = {
            let _guard = self.sample_lock.lock().await;
            let snap = self.sample_host_blocking().await;
            *self.snapshot.write().await = Some(snap.clone());
            snap
        };

        let Some(ref publisher) = deps.publisher else {
            return;
        };
        let persist = self.is_persistence_enabled();

        let timestamp = host_snap.captured_at;

        // Collect business stats for system:neomind
        let (total_devices, online_devices, offline_devices, rules_triggered_today, active_alerts) =
            collect_business_counts(
                &deps.device_service,
                &deps.rule_store,
                &deps.message_manager,
            )
            .await;

        let mut host_points: Vec<(&'static str, CoreMetricValue)> = vec![(
            "cpu_usage",
            CoreMetricValue::Float(round2(host_snap.cpu_usage as f64)),
        )];
        if host_snap.total_memory > 0 {
            let mem_pct = (host_snap.used_memory as f64 / host_snap.total_memory as f64) * 100.0;
            host_points.push(("memory_percent", CoreMetricValue::Float(round2(mem_pct))));
        }
        host_points.push((
            "used_memory_gb",
            CoreMetricValue::Float(round2(host_snap.used_memory as f64 / BYTES_PER_GIB)),
        ));
        host_points.push((
            "available_memory_gb",
            CoreMetricValue::Float(round2(host_snap.available_memory as f64 / BYTES_PER_GIB)),
        ));
        host_points.push((
            "free_memory_gb",
            CoreMetricValue::Float(round2(host_snap.free_memory as f64 / BYTES_PER_GIB)),
        ));
        if let Some(v) = host_snap.disk_usage_percent {
            host_points.push(("disk_usage_percent", CoreMetricValue::Float(v)));
        }
        if let Some(v) = host_snap.disk_used_gb {
            host_points.push(("disk_used_gb", CoreMetricValue::Float(v)));
        }
        if let Some(v) = host_snap.disk_free_gb {
            host_points.push(("disk_free_gb", CoreMetricValue::Float(v)));
        }
        if let Some(v) = host_snap.net_rx_kbps {
            host_points.push(("net_rx_kbps", CoreMetricValue::Float(v)));
        }
        if let Some(v) = host_snap.net_tx_kbps {
            host_points.push(("net_tx_kbps", CoreMetricValue::Float(v)));
        }
        if let Some(v) = host_snap.cpu_temp_c {
            host_points.push(("cpu_temp_c", CoreMetricValue::Float(round2(v as f64))));
        }
        if let Some(v) = host_snap.gpu_usage {
            host_points.push(("gpu_usage", CoreMetricValue::Float(v)));
        }
        if let Some(v) = host_snap.gpu_memory_percent {
            host_points.push(("gpu_memory_percent", CoreMetricValue::Float(v)));
        }

        let mut neomind_points: Vec<(&'static str, CoreMetricValue)> = vec![
            (
                "uptime_secs",
                CoreMetricValue::Integer((timestamp - deps.started_at).max(0)),
            ),
            (
                "devices_total",
                CoreMetricValue::Integer(total_devices as i64),
            ),
            (
                "devices_online",
                CoreMetricValue::Integer(online_devices as i64),
            ),
            (
                "devices_offline",
                CoreMetricValue::Integer(offline_devices as i64),
            ),
            (
                "active_alerts",
                CoreMetricValue::Integer(active_alerts as i64),
            ),
            (
                "rules_triggered_today",
                CoreMetricValue::Integer(rules_triggered_today as i64),
            ),
        ];
        if let Some(ref proc_info) = host_snap.process {
            if let Some(cpu) = proc_info.cpu_usage {
                neomind_points.push((
                    "process_cpu_percent",
                    CoreMetricValue::Float(round2(cpu as f64)),
                ));
            }
            neomind_points.push((
                "process_memory_mb",
                CoreMetricValue::Float(round2(proc_info.memory_bytes as f64 / BYTES_PER_MIB)),
            ));
        }
        if let Some(ref dir) = host_snap.data_dir {
            neomind_points.push((
                "data_dir_mb",
                CoreMetricValue::Float(round2(dir.bytes as f64 / BYTES_PER_MIB)),
            ));
        }

        for (metric, val) in host_points {
            publisher
                .publish_virtual_metric_with_options(
                    "system:host",
                    None,
                    metric,
                    &val,
                    timestamp,
                    Some(1.0),
                    Some(("system", "host")),
                    None,
                    persist,
                )
                .await;
        }
        for (metric, val) in neomind_points {
            publisher
                .publish_virtual_metric_with_options(
                    "system:neomind",
                    None,
                    metric,
                    &val,
                    timestamp,
                    Some(1.0),
                    Some(("system", "neomind")),
                    None,
                    persist,
                )
                .await;
        }
    }

    /// Spawn the background sampling loop (skipped in `new_for_testing` or
    /// when `NEOMIND_SYSTEM_METRICS_INTERVAL_SECS=0`).
    pub fn spawn_background_loop(self: Arc<Self>, deps: SystemMetricsPublishDeps) {
        if !self.background_enabled {
            tracing::info!(
                "SystemMetricsService background loop disabled (NEOMIND_SYSTEM_METRICS_INTERVAL_SECS=0)"
            );
            return;
        }
        let interval = Duration::from_secs(self.interval_secs);
        tokio::spawn(async move {
            // Brief startup delay so CPU/network baseline establishes a clean delta.
            tokio::time::sleep(Duration::from_secs(1)).await;
            let mut ticker = tokio::time::interval(interval);
            loop {
                ticker.tick().await;
                self.sample_and_publish(&deps).await;
            }
        });
    }

    async fn sample_host_blocking(&self) -> HostMetricsSnapshot {
        let sampler = self.sampler.clone();
        let gpu_info = self.gpu_info.clone();
        tokio::task::spawn_blocking(move || {
            let mut guard = sampler
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            guard.sample(&gpu_info)
        })
        .await
        .expect("system metrics sampler task panicked")
    }
}

fn parse_interval_from_env() -> (u64, bool) {
    match std::env::var("NEOMIND_SYSTEM_METRICS_INTERVAL_SECS")
        .ok()
        .and_then(|v| v.trim().parse::<u64>().ok())
    {
        Some(0) => (DEFAULT_INTERVAL_SECS, false),
        Some(n) => (n.max(MIN_INTERVAL_SECS), true),
        None => (DEFAULT_INTERVAL_SECS, true),
    }
}

fn round2(val: f64) -> f64 {
    if val.is_finite() {
        (val * 100.0).round() / 100.0
    } else {
        0.0
    }
}

fn sum_non_loopback_bytes(networks: &sysinfo::Networks) -> (u64, u64) {
    networks
        .iter()
        .filter(|(name, _)| !name.starts_with("lo"))
        .fold((0u64, 0u64), |(rx_acc, tx_acc), (_, net)| {
            (
                rx_acc.saturating_add(net.total_received()),
                tx_acc.saturating_add(net.total_transmitted()),
            )
        })
}

/// Compute `(rx_kbps, tx_kbps)` from two cumulative byte snapshots.
/// Returns `None` without a baseline or zero elapsed interval; handles counter resets safely.
pub(crate) fn compute_net_rates_kbps(
    prev: Option<(u64, u64)>,
    curr_rx: u64,
    curr_tx: u64,
    elapsed_secs: f64,
) -> Option<(f64, f64)> {
    let (prev_rx, prev_tx) = prev?;
    if !elapsed_secs.is_finite() || elapsed_secs <= 0.01 {
        return None;
    }
    let rx_delta = curr_rx.saturating_sub(prev_rx) as f64;
    let tx_delta = curr_tx.saturating_sub(prev_tx) as f64;
    Some((
        round2(rx_delta / elapsed_secs / 1024.0),
        round2(tx_delta / elapsed_secs / 1024.0),
    ))
}

/// Select the primary disk matching `data_dir` by longest mount prefix, falling back to `"/"` or first disk.
pub(crate) fn select_primary_disk<'a>(
    disks: &'a [DiskInfo],
    data_dir: &Path,
) -> Option<&'a DiskInfo> {
    disks
        .iter()
        .filter(|d| !d.mount.is_empty() && data_dir.starts_with(Path::new(&d.mount)))
        .max_by_key(|d| d.mount.len())
        .or_else(|| disks.iter().find(|d| d.mount == "/"))
        .or_else(|| disks.first())
}

fn extract_cpu_temperature(components: &sysinfo::Components) -> Option<f32> {
    let mut cpu_temps: Vec<f32> = Vec::new();
    for comp in components.iter() {
        let temp = comp.temperature();
        if !temp.is_finite() || temp <= 0.0 || temp >= 150.0 {
            continue;
        }
        let label = comp.label().to_lowercase();
        if (label.contains("cpu")
            || label.contains("tctl")
            || label.contains("tdie")
            || label.contains("package")
            || label.contains("core")
            || label.contains("soc"))
            && !label.contains("nvme")
            && !label.contains("gpu")
        {
            cpu_temps.push(temp);
        }
    }
    cpu_temps.into_iter().reduce(f32::max)
}

fn query_gpu_utilization(
    gpus: &[crate::handlers::stats::GpuInfo],
    total_memory: u64,
) -> (Option<f64>, Option<f64>) {
    if gpus.iter().any(|g| g.vendor == "nvidia") {
        let nvidia = query_nvidia_gpu_utilization();
        if nvidia.0.is_some() || nvidia.1.is_some() {
            return nvidia;
        }
        #[cfg(target_os = "linux")]
        {
            if let Some(load) = query_jetson_gpu_load() {
                return (Some(load), None);
            }
        }
    }

    #[cfg(target_os = "macos")]
    if gpus.iter().any(|g| g.vendor == "apple") {
        let apple = query_macos_apple_gpu_utilization(total_memory);
        if apple.0.is_some() || apple.1.is_some() {
            return apple;
        }
    }

    #[cfg(target_os = "linux")]
    if gpus.iter().any(|g| g.vendor == "amd") {
        let amd = query_amd_gpu_utilization();
        if amd.0.is_some() || amd.1.is_some() {
            return amd;
        }
    }

    let _ = total_memory;
    (None, None)
}

#[cfg(any(target_os = "linux", test))]
fn parse_jetson_gpu_load(raw: &str) -> Option<f64> {
    let parsed = raw.trim().parse::<f64>().ok()?;
    if !parsed.is_finite() {
        return None;
    }
    Some(round2((parsed / 10.0).clamp(0.0, 100.0)))
}

#[cfg(target_os = "linux")]
fn query_jetson_gpu_load() -> Option<f64> {
    for path in [
        "/sys/devices/gpu.0/load",
        "/sys/devices/platform/17000000.ga10b/load",
        "/sys/devices/platform/gpu.0/load",
    ] {
        if let Ok(content) = std::fs::read_to_string(path) {
            if let Some(pct) = parse_jetson_gpu_load(&content) {
                return Some(pct);
            }
        }
    }
    None
}

#[cfg(target_os = "linux")]
fn query_amd_gpu_utilization() -> (Option<f64>, Option<f64>) {
    let Ok(entries) = std::fs::read_dir("/sys/class/drm") else {
        return (None, None);
    };
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().to_string();
        if !name.starts_with("card") || name.contains('-') {
            continue;
        }
        let dev = entry.path().join("device");
        let busy_path = dev.join("gpu_busy_percent");
        if let Ok(busy_raw) = std::fs::read_to_string(&busy_path) {
            if let Ok(pct) = busy_raw.trim().parse::<f64>() {
                if !pct.is_finite() {
                    continue;
                }
                let mem_pct = match (
                    std::fs::read_to_string(dev.join("mem_info_vram_used"))
                        .ok()
                        .and_then(|s| s.trim().parse::<f64>().ok())
                        .filter(|v| v.is_finite()),
                    std::fs::read_to_string(dev.join("mem_info_vram_total"))
                        .ok()
                        .and_then(|s| s.trim().parse::<f64>().ok())
                        .filter(|v| v.is_finite()),
                ) {
                    (Some(used), Some(total)) if total > 0.0 => {
                        Some(round2(((used / total) * 100.0).clamp(0.0, 100.0)))
                    }
                    _ => None,
                };
                return (Some(round2(pct.clamp(0.0, 100.0))), mem_pct);
            }
        }
    }
    (None, None)
}

#[cfg(any(target_os = "macos", test))]
fn extract_ioreg_number(line: &str, key: &str) -> Option<u64> {
    let needle = format!("\"{key}\"=");
    let pos = line.find(&needle)?;
    let rest = &line[pos + needle.len()..];
    let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
    if digits.is_empty() {
        return None;
    }
    digits.parse::<u64>().ok()
}

#[cfg(any(target_os = "macos", test))]
fn parse_macos_ioreg_gpu_stats(output: &str, total_memory: u64) -> (Option<f64>, Option<f64>) {
    let mut gpu_usage: Option<f64> = None;
    let mut in_use_bytes: Option<u64> = None;

    for line in output.lines() {
        if gpu_usage.is_none() {
            if let Some(pct) = extract_ioreg_number(line, "Device Utilization %") {
                gpu_usage = Some((pct as f64).clamp(0.0, 100.0));
            }
        }
        if in_use_bytes.is_none() {
            if let Some(bytes) = extract_ioreg_number(line, "In use system memory") {
                in_use_bytes = Some(bytes);
            }
        }
    }

    let gpu_mem_pct = match (in_use_bytes, total_memory > 0) {
        (Some(used), true) => Some(round2(
            ((used as f64 / total_memory as f64) * 100.0).clamp(0.0, 100.0),
        )),
        _ => None,
    };

    (gpu_usage, gpu_mem_pct)
}

#[cfg(target_os = "macos")]
fn query_macos_apple_gpu_utilization(total_memory: u64) -> (Option<f64>, Option<f64>) {
    let Ok(output) = std::process::Command::new("ioreg")
        .args(["-r", "-d", "1", "-w", "0", "-c", "IOAccelerator"])
        .output()
    else {
        return (None, None);
    };
    if !output.status.success() {
        return (None, None);
    }
    parse_macos_ioreg_gpu_stats(&String::from_utf8_lossy(&output.stdout), total_memory)
}

fn query_nvidia_gpu_utilization() -> (Option<f64>, Option<f64>) {
    let Ok(output) = std::process::Command::new("nvidia-smi")
        .arg("--query-gpu=utilization.gpu,memory.used,memory.total")
        .arg("--format=csv,noheader,nounits")
        .output()
    else {
        return (None, None);
    };
    if !output.status.success() {
        return (None, None);
    }
    let stdout = String::from_utf8_lossy(&output.stdout);
    let mut util_sum = 0.0;
    let mut util_count = 0usize;
    let mut mem_used_sum = 0.0;
    let mut mem_total_sum = 0.0;
    for line in stdout.lines() {
        let parts: Vec<&str> = line.trim().split(',').collect();
        if parts.len() >= 3 {
            if let Ok(u) = parts[0].trim().parse::<f64>() {
                util_sum += u;
                util_count += 1;
            }
            if let (Ok(used), Ok(total)) = (
                parts[1].trim().parse::<f64>(),
                parts[2].trim().parse::<f64>(),
            ) {
                mem_used_sum += used;
                mem_total_sum += total;
            }
        }
    }
    let gpu_usage = (util_count > 0).then(|| round2(util_sum / util_count as f64));
    let gpu_mem_pct = (mem_total_sum > 0.0).then(|| round2((mem_used_sum / mem_total_sum) * 100.0));
    (gpu_usage, gpu_mem_pct)
}

async fn collect_business_counts(
    device_service: &DeviceService,
    rule_store: &Option<Arc<RuleStore>>,
    message_manager: &MessageManager,
) -> (usize, usize, usize, usize, usize) {
    let now = chrono::Utc::now();
    let start_of_today = now
        .date_naive()
        .and_hms_opt(0, 0, 0)
        .map(|dt| dt.and_utc().timestamp())
        .unwrap_or(0);

    let (devices_counts, rules_today, all_messages) = tokio::join!(
        async {
            let configs = device_service.list_devices();
            let mut online = 0usize;
            for cfg in &configs {
                let status = device_service.get_device_status(&cfg.device_id).await;
                let timeout = device_service.effective_offline_timeout(&cfg.device_id);
                if status.is_connected_within(timeout) {
                    online += 1;
                }
            }
            let total = configs.len();
            let offline = total.saturating_sub(online);
            (total, online, offline)
        },
        async {
            if let Some(store) = rule_store {
                store.count_history_since(start_of_today).unwrap_or(0) as usize
            } else {
                0
            }
        },
        message_manager.list_messages(),
    );

    let active_alerts = all_messages
        .into_iter()
        .filter(|m| {
            matches!(m.status, MessageStatus::Active)
                && matches!(
                    m.severity,
                    MessageSeverity::Info
                        | MessageSeverity::Warning
                        | MessageSeverity::Critical
                        | MessageSeverity::Emergency
                )
        })
        .count();

    (
        devices_counts.0,
        devices_counts.1,
        devices_counts.2,
        rules_today,
        active_alerts,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_compute_net_rates_kbps_normal_and_reset_safety() {
        assert_eq!(compute_net_rates_kbps(None, 1000, 2000, 30.0), None);
        assert_eq!(
            compute_net_rates_kbps(Some((1000, 2000)), 2000, 4000, 0.0),
            None
        );

        // +30720 bytes over 30s = 1.0 KB/s
        let rates = compute_net_rates_kbps(Some((10_000, 20_000)), 40_720, 81_440, 30.0)
            .expect("rates should be calculated");
        assert!((rates.0 - 1.0).abs() < 0.01);
        assert!((rates.1 - 2.0).abs() < 0.01);

        // Counter reset (curr < prev) saturates to 0.0 instead of panicking or overflowing
        let reset_rates = compute_net_rates_kbps(Some((50_000, 60_000)), 100, 200, 30.0)
            .expect("reset rates should saturate safely");
        assert_eq!(reset_rates, (0.0, 0.0));
    }

    #[test]
    fn test_select_primary_disk_longest_mount_match() {
        let disks = vec![
            DiskInfo {
                name: "root".into(),
                mount: "/".into(),
                total: 100,
                used: 50,
                available: 50,
            },
            DiskInfo {
                name: "data".into(),
                mount: "/var/lib/neomind".into(),
                total: 500,
                used: 100,
                available: 400,
            },
        ];

        let matched = select_primary_disk(&disks, Path::new("/var/lib/neomind/data"))
            .expect("should match /var/lib/neomind");
        assert_eq!(matched.name, "data");

        let root_fallback =
            select_primary_disk(&disks, Path::new("/tmp/other")).expect("should match / fallback");
        assert_eq!(root_fallback.name, "root");
    }

    #[test]
    fn test_system_metric_specs_count_and_uniqueness() {
        assert_eq!(SYSTEM_METRIC_SPECS.len(), 22);
        let keys: HashSet<String> = SYSTEM_METRIC_SPECS
            .iter()
            .map(|s| s.storage_key())
            .collect();
        assert_eq!(keys.len(), 22);
    }

    #[test]
    fn test_parse_macos_ioreg_gpu_stats_and_jetson_load() {
        let sample = r#"
      "PerformanceStatistics" = {"Alloc system memory"=9600000000,"Device Utilization %"=54,"In use system memory"=6442450944}
"#;
        let total_mem = 48u64 * 1024 * 1024 * 1024;
        let (usage, mem_pct) = parse_macos_ioreg_gpu_stats(sample, total_mem);
        assert_eq!(usage, Some(54.0));
        let expected_mem = round2((6442450944.0 / total_mem as f64) * 100.0);
        assert_eq!(mem_pct, Some(expected_mem));

        assert_eq!(parse_jetson_gpu_load("435\n"), Some(43.5));
        assert_eq!(parse_jetson_gpu_load("1000"), Some(100.0));
        assert_eq!(parse_jetson_gpu_load("NaN"), None);
        assert_eq!(parse_jetson_gpu_load("invalid"), None);
    }

    #[tokio::test]
    async fn zero_retention_still_updates_rule_engine_without_tsdb_writes() {
        use neomind_rules::{
            ComparisonOperator, CompiledRule, NotifySeverity, RuleAction, RuleCondition,
            RuleTrigger, ValueProvider,
        };

        let state = crate::server::ServerState::new_for_testing().await;
        let publisher = Arc::new(VirtualMetricPublisher {
            event_bus: state.core.event_bus.clone().expect("event_bus"),
            time_series: state.devices.telemetry.clone(),
            value_provider: state.automation.value_provider.clone(),
            rule_engine: state.automation.rule_engine.clone(),
        });

        let mut rule = CompiledRule::new("System CPU Rule");
        rule.condition = Some(RuleCondition::Comparison {
            source: DataSourceId::system("host", "cpu_usage"),
            operator: ComparisonOperator::GreaterEqual,
            threshold: 0.0,
            threshold_value: None,
        });
        rule.trigger = RuleTrigger::from_condition(&rule.condition);
        rule.actions.push(RuleAction::Notify {
            message: "cpu sampled".into(),
            severity: NotifySeverity::Info,
        });
        rule.cooldown = Duration::from_secs(0);
        rule.finalize();
        let rule_id = rule.id.clone();
        state
            .automation
            .rule_engine
            .add_rule(rule)
            .await
            .expect("add system rule");

        let svc = SystemMetricsService::new(Arc::new(OnceLock::new()), Some(0));
        assert!(!svc.is_persistence_enabled());

        let deps = SystemMetricsPublishDeps {
            device_service: state.devices.service.clone(),
            rule_engine: state.automation.rule_engine.clone(),
            rule_store: state.automation.rule_store.clone(),
            message_manager: state.core.message_manager.clone(),
            gpu_info: Arc::new(OnceLock::new()),
            publisher: Some(publisher),
            started_at: state.started_at,
        };
        svc.sample_and_publish(&deps).await;

        assert!(
            state
                .automation
                .value_provider
                .get_by_source(&DataSourceId::system("host", "cpu_usage"))
                .is_some(),
            "value_provider must receive system:host:cpu_usage even with retention=0"
        );
        let latest_tsdb = state
            .devices
            .telemetry
            .latest("system:host", "cpu_usage")
            .await
            .expect("telemetry query");
        assert!(
            latest_tsdb.is_none(),
            "TSDB persistence must remain skipped when retention=0"
        );
        let stored_rule = state
            .automation
            .rule_engine
            .get_rule(&rule_id)
            .await
            .expect("rule present");
        assert_eq!(
            stored_rule.state.trigger_count, 1,
            "system rule must trigger even with retention=0"
        );
    }
}

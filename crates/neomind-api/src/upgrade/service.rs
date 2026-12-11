//! Staged self-upgrade orchestration (the API side of the two-phase design).
//!
//! Mirrors the builtin-LLM download task skeleton: `try_lock_owned`
//! single-flight, `tokio::spawn` background task, atomics + mutex snapshot
//! for the status endpoint, and throttled `SystemUpgradeProgress` events on
//! the event bus. The task never replaces binaries itself — it stages the
//! release under the data dir and hands off to the root helper unit.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{anyhow, Context, Result};

use neomind_core::brand::APP_VERSION;
use neomind_core::event::NeoMindEvent;
use neomind_core::eventbus::EventBus;

use super::common;
use super::env::{self, DeploymentEnv};

/// How long a release check result stays fresh (GitHub API is rate-limited
/// to 60 req/h per unauthenticated IP).
const CHECK_CACHE_TTL: Duration = Duration::from_secs(5 * 60);

/// Progress-event publish throttle (same value the builtin-LLM downloader
/// uses; per-chunk publishing storms the WS frontend into re-render flicker).
const EVENT_THROTTLE_MS: u64 = 250;

/// How long to wait after writing the apply trigger before considering the
/// hand-off complete. The root path unit normally picks the trigger up within
/// milliseconds and the apply ends by restarting this very process.
const APPLY_HANDOFF_WAIT: Duration = Duration::from_secs(5);

/// How long the server monitors the standalone apply worker before declaring a
/// failure. Normally the worker sends SIGTERM to this process well within 60s.
const STANDALONE_APPLY_WAIT: Duration = Duration::from_secs(60);

/// Leave the WS a moment to flush the `restarting` event before the helper
/// unit tears the process down.
const RESTART_GRACE: Duration = Duration::from_secs(1);

/// Phase names published in events + status. Stable string contract with the
/// frontend (`ServerUpgradeDialog` switches on these).
pub mod phase {
    pub const IDLE: &str = "idle";
    pub const CHECKING: &str = "checking";
    pub const DOWNLOADING: &str = "downloading";
    pub const VERIFYING: &str = "verifying";
    pub const STAGED: &str = "staged";
    pub const APPLYING: &str = "applying";
    pub const RESTARTING: &str = "restarting";
    pub const DONE: &str = "done";
    pub const ERROR: &str = "error";
}

/// Result of `UpgradeState::check` — the payload of
/// `GET /api/system/upgrade/check`.
#[derive(Debug, Clone, serde::Serialize)]
pub struct CheckInfo {
    /// Whether web-triggered upgrade can run here at all.
    pub supported: bool,
    /// "docker" | "systemd" | "unsupported"
    pub deployment: &'static str,
    /// Whether the root helper unit + sudoers drop-in are installed.
    pub helper_available: bool,
    pub current_version: String,
    /// Latest release tag, when the GitHub lookup succeeded.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub latest_version: Option<String>,
    /// Release-notes markdown for `latest_version` (GitHub release body).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub release_notes: Option<String>,
    /// `latest_version` is strictly newer than `current_version`.
    pub available: bool,
    /// Operator-facing hint when upgrade cannot proceed (docker/unsupported/
    /// helper missing). Single-language English fallback; frontend localizes by
    /// `deployment` + `helper_available`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub notes: Option<String>,
}

/// Point-in-time snapshot of the upgrade task — payload of
/// `GET /api/system/upgrade/status`.
#[derive(Debug, Clone, Default, serde::Serialize)]
pub struct UpgradeStatus {
    /// Whether an upgrade task is currently in flight.
    pub running: bool,
    /// Current phase (see the `phase` module; `idle` when never run).
    pub phase: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub target_version: Option<String>,
    pub downloaded: u64,
    pub total: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

struct UpgradeStatusShared {
    phase: Mutex<String>,
    target_version: Mutex<Option<String>>,
    downloaded: AtomicU64,
    total: AtomicU64,
    error: Mutex<Option<String>>,
    /// Flips the phase back to `idle`-ish terminal bookkeeping on task end.
    running: AtomicBool,
}

impl UpgradeStatusShared {
    fn new() -> Self {
        Self {
            phase: Mutex::new(phase::IDLE.to_string()),
            target_version: Mutex::new(None),
            downloaded: AtomicU64::new(0),
            total: AtomicU64::new(0),
            error: Mutex::new(None),
            running: AtomicBool::new(false),
        }
    }

    fn set_phase(&self, p: &str) {
        *self.phase.lock().unwrap_or_else(|e| e.into_inner()) = p.to_string();
    }

    fn set_error(&self, msg: String) {
        self.set_phase(phase::ERROR);
        *self.error.lock().unwrap_or_else(|e| e.into_inner()) = Some(msg);
    }

    fn snapshot(&self) -> UpgradeStatus {
        UpgradeStatus {
            running: self.running.load(Ordering::SeqCst),
            phase: self.phase.lock().unwrap_or_else(|e| e.into_inner()).clone(),
            target_version: self
                .target_version
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clone(),
            downloaded: self.downloaded.load(Ordering::SeqCst),
            total: self.total.load(Ordering::SeqCst),
            error: self.error.lock().unwrap_or_else(|e| e.into_inner()).clone(),
        }
    }
}

struct CheckCacheEntry {
    fetched_at: std::time::Instant,
    info: CheckInfo,
}

/// Per-process upgrade coordinator, held on `ServerState`.
#[derive(Clone)]
pub struct UpgradeState {
    lock: Arc<tokio::sync::Mutex<()>>,
    shared: Arc<UpgradeStatusShared>,
    check_cache: Arc<tokio::sync::Mutex<Option<CheckCacheEntry>>>,
}

impl UpgradeState {
    pub fn new() -> Self {
        Self {
            lock: Arc::new(tokio::sync::Mutex::new(())),
            shared: Arc::new(UpgradeStatusShared::new()),
            check_cache: Arc::new(tokio::sync::Mutex::new(None)),
        }
    }

    /// Current task status (never blocks longer than a mutex guard).
    pub fn status(&self) -> UpgradeStatus {
        self.shared.snapshot()
    }

    /// Release check, cached for [`CHECK_CACHE_TTL`]; `force` bypasses.
    pub async fn check(&self, force: bool) -> CheckInfo {
        if !force {
            if let Some(entry) = self.check_cache.lock().await.as_ref() {
                if entry.fetched_at.elapsed() < CHECK_CACHE_TTL {
                    return entry.info.clone();
                }
            }
        }

        let deployment = env::detect();
        let apply_ok = env::apply_available(deployment);
        let mut notes = deployment.upgrade_hint().map(str::to_string);
        if deployment == DeploymentEnv::Systemd && !apply_ok {
            notes = Some(
                "This install predates the upgrade helper; re-run scripts/install.sh once to enable web upgrade"
                    .to_string(),
            );
        } else if deployment == DeploymentEnv::Standalone && !apply_ok {
            let dir = common::install_dir_from_exe();
            notes = Some(format!(
                "Current process cannot write to install directory ({}); run with write permission or upgrade manually",
                dir.display(),
            ));
        }

        let client = http_client();
        let (latest, release_notes) = common::github_latest_release(&client)
            .await
            .map(|(v, b)| (Some(v), b))
            .unwrap_or((None, None));
        let available = latest
            .as_deref()
            .map(|l| common::is_newer(l, APP_VERSION))
            .unwrap_or(false);

        let info = CheckInfo {
            // Docker/unsupported environments can never web-upgrade; systemd
            // requires the helper units and standalone requires a writable
            // install directory.
            supported: matches!(
                deployment,
                DeploymentEnv::Systemd | DeploymentEnv::Standalone
            ) && apply_ok,
            deployment: deployment.as_str(),
            helper_available: apply_ok,
            current_version: APP_VERSION.to_string(),
            latest_version: latest,
            release_notes,
            available,
            notes,
        };
        *self.check_cache.lock().await = Some(CheckCacheEntry {
            fetched_at: std::time::Instant::now(),
            info: info.clone(),
        });
        info
    }

    /// Kick off a staged upgrade. Returns `(started, reason)`:
    /// - `(true, _)` — background task launched,
    /// - `(false, "already_running")` — single-flight refused a second task,
    /// - `(false, "up_to_date")` — no explicit version and nothing newer,
    /// - `(false, "unsupported…")` — environment/helper missing.
    pub async fn start(
        &self,
        data_dir: PathBuf,
        event_bus: Option<Arc<EventBus>>,
        version: Option<String>,
    ) -> (bool, String) {
        // OwnedMutexGuard: owns a clone of the Arc, so the guard can move
        // into the 'static background task (builtin-LLM downloader pattern).
        let Ok(guard) = self.lock.clone().try_lock_owned() else {
            return (false, "already_running".to_string());
        };

        // Environment gate before spawning (fail fast with an actionable reason).
        let deployment = env::detect();
        match deployment {
            DeploymentEnv::Systemd | DeploymentEnv::Standalone => {}
            _ => {
                return (
                    false,
                    format!(
                        "upgrade not supported in deployment '{}'",
                        deployment.as_str()
                    ),
                );
            }
        }
        if !env::apply_available(deployment) {
            let msg = match deployment {
                DeploymentEnv::Systemd => {
                    "upgrade helper not installed — re-run scripts/install.sh".to_string()
                }
                DeploymentEnv::Standalone => format!(
                    "install directory '{}' is not writable by current user",
                    common::install_dir_from_exe().display()
                ),
                _ => "upgrade apply helper unavailable".to_string(),
            };
            return (false, msg);
        }

        let shared = self.shared.clone();
        shared.running.store(true, Ordering::SeqCst);
        *shared.error.lock().unwrap_or_else(|e| e.into_inner()) = None;
        shared.downloaded.store(0, Ordering::SeqCst);
        shared.total.store(0, Ordering::SeqCst);
        shared.set_phase(phase::CHECKING);

        // `run_staged_upgrade` takes ownership of the bus; keep a clone so
        // the failure branch below can still push the ERROR event to the WS.
        let bus_for_err = event_bus.clone();
        tokio::spawn(async move {
            let _guard = guard;
            match run_staged_upgrade(&data_dir, deployment, event_bus, version, &shared).await {
                Ok(()) => {}
                Err(e) => {
                    tracing::warn!(error = %e, "web-triggered upgrade failed");
                    shared.set_error(e.to_string());
                    let target = shared
                        .target_version
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .clone();
                    publish_progress(
                        &bus_for_err,
                        phase::ERROR,
                        target.as_deref(),
                        None,
                        None,
                        None,
                        Some(&e.to_string()),
                    );
                }
            }
            // `restarting` keeps running=true on purpose: the frontend should
            // treat the restart window as in-flight until the server answers
            // again with the new version. Only terminal non-restart outcomes
            // (done normally only reachable via apply verification, or error)
            // clear the flag — error already set its phase above.
            if shared
                .phase
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .as_str()
                != phase::RESTARTING
            {
                shared.running.store(false, Ordering::SeqCst);
            }
        });

        (true, String::new())
    }
}

impl Default for UpgradeState {
    fn default() -> Self {
        Self::new()
    }
}

/// The background task body: resolve → download → verify → stage → trigger.
async fn run_staged_upgrade(
    data_dir: &std::path::Path,
    deployment: DeploymentEnv,
    event_bus: Option<Arc<EventBus>>,
    version: Option<String>,
    shared: &UpgradeStatusShared,
) -> Result<()> {
    let client = http_client();

    // 1. Resolve and strictly validate target version.
    let raw_target = match version.as_deref() {
        Some(v) => v.to_string(),
        None => common::github_latest_version(&client).await?,
    };
    let target = common::validate_semver_version(&raw_target)
        .map_err(|e| anyhow!("invalid target version: {e}"))?;
    *shared
        .target_version
        .lock()
        .unwrap_or_else(|e| e.into_inner()) = Some(target.clone());
    publish_progress(
        &event_bus,
        phase::CHECKING,
        Some(&target),
        None,
        None,
        None,
        None,
    );

    common::cleanup_stale_staging_dirs(data_dir, &target);

    let staging = common::staging_dir(data_dir, &target)?;
    if staging.exists() {
        tokio::fs::remove_dir_all(&staging)
            .await
            .with_context(|| format!("cannot clear stale staging {}", staging.display()))?;
    }
    tokio::fs::create_dir_all(&staging).await?;

    // Fetch release checksums — fail closed on missing checksums.txt before downloading
    // or executing any binary unless NEOMIND_ALLOW_UNVERIFIED_UPGRADE=1 is explicitly set.
    let release_checksums = common::fetch_release_checksums_optional(&client, &target).await?;
    if release_checksums.is_none() {
        if !common::allow_unverified_upgrade() {
            return Err(anyhow!(
                "release checksums.txt not found for v{target} — refusing unverified upgrade (set NEOMIND_ALLOW_UNVERIFIED_UPGRADE=1 for local unsigned testing)"
            ));
        }
        tracing::warn!(
            version = %target,
            "web upgrade: release checksums.txt not found (NEOMIND_ALLOW_UNVERIFIED_UPGRADE=1)"
        );
    }

    // 2. Download the server tarball (streamed, capped, progress events).
    shared.set_phase(phase::DOWNLOADING);
    let arch = common::host_arch();
    let server_asset = common::server_tarball_filename(arch)?;
    let server_url = common::server_tarball_url(&target, arch)?;
    let tarball = staging.join("neomind.tar.gz");
    {
        let bus = event_bus.clone();
        let target_for_cb = target.clone();
        let mut last_publish_ms: u64 = 0;
        let mut on_progress = move |downloaded: u64, total: Option<u64>| {
            shared.downloaded.store(downloaded, Ordering::SeqCst);
            if let Some(t) = total {
                shared.total.store(t, Ordering::SeqCst);
            }
            let now = now_epoch_ms();
            let throttle =
                now.saturating_sub(last_publish_ms) < EVENT_THROTTLE_MS && last_publish_ms != 0;
            if throttle {
                return;
            }
            last_publish_ms = now;
            publish_progress(
                &bus,
                phase::DOWNLOADING,
                Some(&target_for_cb),
                Some(downloaded),
                total,
                None,
                None,
            );
        };
        common::download_to_file(&client, &server_url, &tarball, Some(&mut on_progress)).await?;
    }

    // 3. Verify SHA-256 (when checksums.txt is published), then extract + verify.
    shared.set_phase(phase::VERIFYING);
    publish_progress(
        &event_bus,
        phase::VERIFYING,
        Some(&target),
        None,
        None,
        None,
        None,
    );
    if let Some(checksums) = release_checksums.as_ref() {
        match checksums.get(&server_asset) {
            Some(expected_sha) => {
                let tarball_check = tarball.clone();
                let expected = expected_sha.clone();
                tokio::task::spawn_blocking(move || {
                    common::verify_file_sha256(&tarball_check, &expected)
                })
                .await
                .context("checksum verify task panicked")??;
                tracing::info!(asset = %server_asset, "web upgrade: server tarball SHA-256 verified");
            }
            None if !common::allow_unverified_upgrade() => {
                return Err(anyhow!(
                    "release checksums.txt does not contain an entry for {server_asset}"
                ));
            }
            None => {
                tracing::warn!(
                    asset = %server_asset,
                    "web upgrade: asset missing from checksums.txt (NEOMIND_ALLOW_UNVERIFIED_UPGRADE=1)"
                );
            }
        }
    }
    let staging_for_block = staging.clone();
    let tarball_for_extract = tarball.clone();
    let extracted = tokio::task::spawn_blocking(move || -> Result<PathBuf> {
        common::extract_tar_gz(&tarball_for_extract, &staging_for_block)?;
        let bin = staging_for_block.join("neomind");
        if !bin.exists() {
            return Err(anyhow!(
                "extracted tarball has no `neomind` binary — aborting (service untouched)"
            ));
        }
        // tar may drop exec bits depending on how the release was packed.
        make_executable(&bin)?;
        Ok(bin)
    })
    .await
    .context("extract task panicked")??;
    let new_bin = extracted;
    let new_runner = {
        let runner = staging.join("neomind-extension-runner");
        if runner.exists() {
            make_executable(&runner)?;
            Some(runner)
        } else {
            None
        }
    };
    let verify_bin = new_bin.clone();
    let verify_target = target.clone();
    let vstr = tokio::task::spawn_blocking(move || {
        common::verify_binary_version(&verify_bin, &verify_target)
    })
    .await
    .context("verify task panicked")??;
    tracing::info!(version = %vstr, "web upgrade: staged binary verified");

    // On standalone embedded hosts (small rootfs/eMMC), drop the server tarball
    // now that its SHA-256 and extracted binary have been verified; systemd keeps
    // it so the root helper can re-verify across the privilege boundary.
    let kept_server_tarball = if deployment == DeploymentEnv::Standalone {
        let _ = tokio::fs::remove_file(&tarball).await;
        None
    } else {
        Some("neomind.tar.gz".to_string())
    };

    // 4. Stage the web tarball too when the server actually serves one.
    let resolved_web_dir = common::web_dir();
    let web_tarball = if resolved_web_dir.is_dir() {
        let web_url = common::web_tarball_url(&target)?;
        let dest = staging.join("neomind-web.tar.gz");
        let bus = event_bus.clone();
        let target_for_cb = target.clone();
        let mut last_publish_ms: u64 = 0;
        let mut on_progress = move |downloaded: u64, total: Option<u64>| {
            shared.downloaded.store(downloaded, Ordering::SeqCst);
            if let Some(t) = total {
                shared.total.store(t, Ordering::SeqCst);
            }
            let now = now_epoch_ms();
            let throttle =
                now.saturating_sub(last_publish_ms) < EVENT_THROTTLE_MS && last_publish_ms != 0;
            if throttle {
                return;
            }
            last_publish_ms = now;
            publish_progress(
                &bus,
                phase::DOWNLOADING,
                Some(&target_for_cb),
                Some(downloaded),
                total,
                Some("frontend"),
                None,
            );
        };
        match common::download_to_file(&client, &web_url, &dest, Some(&mut on_progress)).await {
            Ok(_) => {
                if let Some(checksums) = release_checksums.as_ref() {
                    match checksums.get("neomind-web.tar.gz").cloned() {
                        Some(expected_sha) => {
                            let web_check = dest.clone();
                            tokio::task::spawn_blocking(move || {
                                common::verify_file_sha256(&web_check, &expected_sha)
                            })
                            .await
                            .context("web checksum verify task panicked")??;
                            tracing::info!("web upgrade: frontend tarball SHA-256 verified");
                        }
                        None if !common::allow_unverified_upgrade() => {
                            let _ = tokio::fs::remove_file(&dest).await;
                            return Err(anyhow!(
                                "release checksums.txt for v{target} is missing an entry for neomind-web.tar.gz"
                            ));
                        }
                        None => {
                            tracing::warn!(
                                "web upgrade: neomind-web.tar.gz missing from checksums.txt (NEOMIND_ALLOW_UNVERIFIED_UPGRADE=1)"
                            );
                        }
                    }
                }
                Some(dest)
            }
            // Web tarball is an optional asset — a missing one must not block
            // the (more important) backend binary upgrade.
            Err(e) => {
                tracing::warn!(error = %e, "web upgrade: frontend tarball not staged (continuing)");
                None
            }
        }
    } else {
        None
    };

    // 5. Write the manifest the apply step reads.
    let is_standalone = deployment == DeploymentEnv::Standalone;
    let manifest = common::StagingManifest {
        version: target.clone(),
        arch: arch.to_string(),
        staged_at: chrono_now_millis(),
        server_binary: "neomind".to_string(),
        server_tarball: kept_server_tarball,
        extension_runner: new_runner
            .as_ref()
            .map(|p| p.file_name().unwrap().to_string_lossy().to_string()),
        web_tarball: web_tarball
            .as_ref()
            .map(|p| p.file_name().unwrap().to_string_lossy().to_string()),
        server_pid: is_standalone.then(std::process::id),
        server_args: is_standalone.then(|| std::env::args().skip(1).collect()),
        server_cwd: if is_standalone {
            std::env::current_dir()
                .ok()
                .map(|p| p.to_string_lossy().to_string())
        } else {
            None
        },
        install_dir: is_standalone
            .then(|| common::install_dir_from_exe().to_string_lossy().to_string()),
        web_dir: if is_standalone && resolved_web_dir.is_dir() {
            Some(resolved_web_dir.to_string_lossy().to_string())
        } else {
            None
        },
    };
    let manifest_path = staging.join("manifest.json");
    tokio::fs::write(&manifest_path, serde_json::to_string_pretty(&manifest)?)
        .await
        .with_context(|| format!("cannot write {}", manifest_path.display()))?;

    shared.set_phase(phase::STAGED);
    publish_progress(
        &event_bus,
        phase::STAGED,
        Some(&target),
        None,
        None,
        None,
        None,
    );

    // 6. Hand off to the apply step:
    //    - Systemd: write the trigger file watched by `neomind-upgrade-apply.path`.
    //    - Standalone: write the trigger file AND spawn a detached
    //      `neomind upgrade --apply-staged --yes` worker in its own process group.
    shared.set_phase(phase::APPLYING);
    publish_progress(
        &event_bus,
        phase::APPLYING,
        Some(&target),
        None,
        None,
        None,
        None,
    );
    tokio::time::sleep(RESTART_GRACE).await;
    shared.set_phase(phase::RESTARTING);
    publish_progress(
        &event_bus,
        phase::RESTARTING,
        Some(&target),
        None,
        None,
        Some("applying staged upgrade — service is restarting"),
        None,
    );

    let staging_root = common::staging_root(data_dir);
    tokio::fs::create_dir_all(&staging_root).await?;
    let trigger = staging_root.join(common::APPLY_TRIGGER_FILE);
    tokio::fs::write(&trigger, format!("{} {}", target, chrono_now_millis()))
        .await
        .with_context(|| format!("cannot write apply trigger {}", trigger.display()))?;

    if deployment == DeploymentEnv::Standalone {
        let exe = std::env::current_exe()
            .context("cannot locate current neomind executable for standalone apply")?;
        let logs_dir = data_dir.join("logs");
        tokio::fs::create_dir_all(&logs_dir).await?;
        let apply_log_path = logs_dir.join("upgrade-apply.log");
        let log_offset = std::fs::metadata(&apply_log_path)
            .map(|m| m.len())
            .unwrap_or(0);
        let log_stdout = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&apply_log_path)
            .with_context(|| format!("cannot open {}", apply_log_path.display()))?;
        let log_stderr = log_stdout.try_clone()?;

        let abs_data_dir = data_dir
            .canonicalize()
            .unwrap_or_else(|_| data_dir.to_path_buf());
        let mut cmd = std::process::Command::new(&exe);
        cmd.args(["upgrade", "--apply-staged", "--yes"])
            .env("NEOMIND_DATA_DIR", &abs_data_dir)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::from(log_stdout))
            .stderr(std::process::Stdio::from(log_stderr));
        if resolved_web_dir.is_dir() {
            cmd.env("NEOMIND_WEB_DIR", &resolved_web_dir);
        }
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            // Isolate into a new process group so SIGTERM sent to the server's
            // process group cannot terminate the apply worker mid-restart.
            cmd.process_group(0);
        }
        let mut child = cmd.spawn().with_context(|| {
            format!("failed to spawn standalone apply helper {}", exe.display())
        })?;
        tracing::info!(
            pid = child.id(),
            log = %apply_log_path.display(),
            "web upgrade: spawned standalone apply worker"
        );

        // Monitor the standalone apply worker instead of returning as soon as
        // `apply.trigger` disappears: if binary/web apply fails (e.g. ENOSPC),
        // the worker exits non-zero and never kills this server, so we surface
        // the real error immediately rather than leaving the UI stuck in
        // `restarting`. On success, this process is terminated by SIGTERM.
        let trigger_deadline = std::time::Instant::now() + APPLY_HANDOFF_WAIT;
        let apply_deadline = std::time::Instant::now() + STANDALONE_APPLY_WAIT;
        while std::time::Instant::now() < apply_deadline {
            match child.try_wait() {
                Ok(Some(status)) => {
                    if !status.success() {
                        let _ = tokio::fs::remove_file(&trigger).await;
                        let tail = read_log_tail_from(&apply_log_path, log_offset, 10);
                        return Err(anyhow!(
                            "standalone upgrade helper exited with {status}{}",
                            if tail.is_empty() {
                                String::new()
                            } else {
                                format!(": {tail}")
                            }
                        ));
                    }
                    // Helper exited 0 (e.g. custom restart command ran async
                    // shutdown); give SIGTERM a brief grace window before
                    // reporting an unexpected non-restart.
                    tokio::time::sleep(Duration::from_secs(2)).await;
                    let _ = tokio::fs::remove_file(&trigger).await;
                    let tail = read_log_tail_from(&apply_log_path, log_offset, 10);
                    return Err(anyhow!(
                        "standalone upgrade helper exited without restarting this server (check {}){}",
                        apply_log_path.display(),
                        if tail.is_empty() {
                            String::new()
                        } else {
                            format!(": {tail}")
                        }
                    ));
                }
                Ok(None) => {
                    if trigger.exists() && std::time::Instant::now() >= trigger_deadline {
                        let _ = tokio::fs::remove_file(&trigger).await;
                        let tail = read_log_tail_from(&apply_log_path, log_offset, 10);
                        return Err(anyhow!(
                            "standalone upgrade helper did not consume apply trigger (check {}){}",
                            apply_log_path.display(),
                            if tail.is_empty() {
                                String::new()
                            } else {
                                format!(": {tail}")
                            }
                        ));
                    }
                }
                Err(e) => {
                    tracing::warn!(error = %e, "standalone upgrade helper wait check failed");
                }
            }
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
        let _ = tokio::fs::remove_file(&trigger).await;
        let tail = read_log_tail_from(&apply_log_path, log_offset, 10);
        return Err(anyhow!(
            "standalone upgrade helper timed out after {}s without restarting server (check {}){}",
            STANDALONE_APPLY_WAIT.as_secs(),
            apply_log_path.display(),
            if tail.is_empty() {
                String::new()
            } else {
                format!(": {tail}")
            }
        ));
    }

    tracing::info!(
        trigger = %trigger.display(),
        "web upgrade: apply trigger written — waiting for the root helper"
    );

    // Give the helper a moment to pick the trigger up. The normal outcome is
    // that this process is restarted by the apply step and never gets here;
    // surviving past the wait means the path unit is not running (disabled,
    // broken) — surface that instead of leaving the UI in "restarting".
    tokio::time::sleep(APPLY_HANDOFF_WAIT).await;
    if trigger.exists() {
        // Still there: the apply step removes it first thing, so the path
        // unit never fired. Best-effort cleanup so a later retry can re-arm.
        let _ = tokio::fs::remove_file(&trigger).await;
        return Err(anyhow!(
            "apply trigger was not consumed — is {} enabled? (systemctl status {})",
            common::APPLY_PATH_UNIT_NAME,
            common::APPLY_PATH_UNIT_NAME
        ));
    }
    Ok(())
}

fn read_log_tail_from(path: &std::path::Path, offset: u64, max_lines: usize) -> String {
    use std::io::{Read, Seek, SeekFrom};

    let Ok(mut file) = std::fs::File::open(path) else {
        return String::new();
    };
    let len = file.metadata().map(|m| m.len()).unwrap_or(0);
    let seek_pos = if offset <= len { offset } else { 0 };
    if file.seek(SeekFrom::Start(seek_pos)).is_err() {
        return String::new();
    }
    let mut buf = Vec::new();
    if file.read_to_end(&mut buf).is_err() {
        return String::new();
    }
    let content = String::from_utf8_lossy(&buf);
    let lines: Vec<&str> = content
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect();
    let start = lines.len().saturating_sub(max_lines);
    lines[start..].join(" | ")
}

/// Best-effort `chmod +x`.
fn make_executable(path: &std::path::Path) -> Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut perms = std::fs::metadata(path)?.permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(path, perms)?;
    }
    #[cfg(not(unix))]
    let _ = path;
    Ok(())
}

fn chrono_now_millis() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

fn now_epoch_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn http_client() -> reqwest::Client {
    reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(30))
        .read_timeout(Duration::from_secs(60))
        .user_agent(neomind_core::brand::user_agent())
        .build()
        .expect("reqwest client with connect/read timeouts")
}

/// Publish a progress event (best-effort — no bus means no listener).
#[allow(clippy::too_many_arguments)]
fn publish_progress(
    bus: &Option<Arc<EventBus>>,
    phase: &str,
    target_version: Option<&str>,
    downloaded: Option<u64>,
    total: Option<u64>,
    message: Option<&str>,
    error: Option<&str>,
) {
    let Some(bus) = bus else { return };
    bus.publish_sync(NeoMindEvent::SystemUpgradeProgress {
        phase: phase.to_string(),
        current_version: APP_VERSION.to_string(),
        target_version: target_version.map(str::to_string),
        downloaded,
        total,
        message: message.map(str::to_string),
        error: error.map(str::to_string),
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn status_starts_idle() {
        let s = UpgradeState::new();
        let st = s.status();
        assert!(!st.running);
        assert_eq!(st.phase, phase::IDLE);
        assert!(st.error.is_none());
    }

    #[tokio::test]
    async fn start_refuses_when_helper_missing() {
        // On any dev/test host the helper unit/sudoers do not exist, so the
        // environment gate must refuse to spawn (macOS: unsupported; Linux
        // CI: no /etc/sudoers.d entry). Either way: not started.
        let s = UpgradeState::new();
        let (started, reason) = s.start(PathBuf::from("/tmp"), None, None).await;
        assert!(!started);
        assert!(!reason.is_empty());
        assert_eq!(s.status().phase, phase::IDLE);
    }

    #[tokio::test]
    async fn check_reports_current_version() {
        let s = UpgradeState::new();
        // force=true would hit the network; use the cache path instead.
        // (First call fetches — in CI without network latest_version is
        // None and that's still a valid CheckInfo.)
        let info = s.check(false).await;
        assert_eq!(info.current_version, APP_VERSION);
        assert!(matches!(
            info.deployment,
            "docker" | "systemd" | "standalone" | "unsupported"
        ));
    }
}

//! Web server for Edge AI Agent.
//!
//! This provides a web interface with WebSocket support for chat
//! and REST API for devices, rules, alerts, and session management.

pub mod assets;
pub mod extension_metrics;
pub mod image_cleanup;
pub mod install_service;
pub mod middleware;
pub mod paths;
pub mod router;
pub mod state;
pub mod storage_guard;
pub mod system_context;
pub mod system_metrics;
pub mod types;
pub mod uninstall_service;

// Re-export commonly used types
pub use install_service::ExtensionInstallService;
pub use uninstall_service::{ExtensionUninstallService, UninstallReport};

// Re-export commonly used types
pub use middleware::rate_limit_middleware;
pub use router::{create_router, create_router_with_state};
pub use state::DeviceStatusUpdate;
pub use types::{MAX_REQUEST_BODY_SIZE, ServerState};

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use axum::http::StatusCode;
use tower_http::timeout::RequestBodyTimeoutLayer;

/// Start the web server on a specific address.
/// This is the main entry point for running the server.
/// Recorded at startup so URL resolution can tell whether the server is
/// reachable on the LAN (0.0.0.0) or only locally (127.0.0.1/localhost).
static HTTP_BIND_LOOPBACK: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

/// Whether the HTTP server is bound to loopback only.
pub fn http_bind_is_loopback() -> bool {
    HTTP_BIND_LOOPBACK.load(std::sync::atomic::Ordering::Relaxed)
}

/// The bound HTTP port (0 if not yet bound).
///
/// Delegates to [`neomind_core::advertise::http_listen_port`] so device
/// advertise URLs and the dashboards proxy share one recorded bind port.
pub fn http_bind_port() -> u16 {
    neomind_core::advertise::http_listen_port()
}

/// Handle for triggering graceful shutdown of an embedded server (e.g. Tauri desktop).
///
/// Wraps [`tokio_util::sync::CancellationToken`] so embedding binaries do not need
/// a direct `tokio-util` dependency.
#[derive(Clone, Debug, Default)]
pub struct ShutdownHandle {
    token: tokio_util::sync::CancellationToken,
}

impl ShutdownHandle {
    /// Create a new shutdown handle.
    pub fn new() -> Self {
        Self {
            token: tokio_util::sync::CancellationToken::new(),
        }
    }

    /// Trigger graceful server shutdown. Idempotent.
    pub fn trigger(&self) {
        self.token.cancel();
    }

    /// Returns `true` if shutdown has already been triggered.
    pub fn is_triggered(&self) -> bool {
        self.token.is_cancelled()
    }

    /// Return a clone of the underlying cancellation token.
    pub fn token(&self) -> tokio_util::sync::CancellationToken {
        self.token.clone()
    }

    /// Consume this handle and return the underlying cancellation token.
    pub fn into_token(self) -> tokio_util::sync::CancellationToken {
        self.token
    }
}

impl From<tokio_util::sync::CancellationToken> for ShutdownHandle {
    fn from(token: tokio_util::sync::CancellationToken) -> Self {
        Self { token }
    }
}

/// Create a new [`ShutdownHandle`] for controlling [`start_server_with_shutdown`].
pub fn new_shutdown_handle() -> ShutdownHandle {
    ShutdownHandle::new()
}

fn is_env_truthy(name: &str) -> bool {
    std::env::var(name)
        .ok()
        .map(|v| {
            matches!(
                v.trim().to_ascii_lowercase().as_str(),
                "1" | "true" | "yes" | "on"
            )
        })
        .unwrap_or(false)
}

fn ensure_auto_tls_certs(tls_dir: &std::path::Path) -> anyhow::Result<(String, String)> {
    use rcgen::{
        CertificateParams, DnType, ExtendedKeyUsagePurpose, KeyPair, KeyUsagePurpose, SanType,
    };

    let cert_path = tls_dir.join("https-server.crt");
    let key_path = tls_dir.join("https-server.key");
    let san_path = tls_dir.join("https-server.san");

    let mut dns_sans: Vec<String> = vec!["localhost".to_string()];
    if let Some(host) = hostname::get()
        .ok()
        .and_then(|h| h.into_string().ok())
        .map(|h| h.trim().to_string())
        .filter(|h| {
            !h.is_empty()
                && h.is_ascii()
                && h.chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '.')
        })
    {
        dns_sans.push(host);
    }
    dns_sans.sort();
    dns_sans.dedup();

    let mut ip_sans: Vec<std::net::IpAddr> = vec![
        std::net::IpAddr::V4(std::net::Ipv4Addr::LOCALHOST),
        std::net::IpAddr::V6(std::net::Ipv6Addr::LOCALHOST),
    ];
    if let Ok(ifaces) = get_if_addrs::get_if_addrs() {
        for iface in ifaces {
            if !iface.is_loopback()
                && let get_if_addrs::IfAddr::V4(addr) = iface.addr
            {
                ip_sans.push(std::net::IpAddr::V4(addr.ip));
            }
        }
    }
    ip_sans.sort();
    ip_sans.dedup();

    let mut fp_lines: Vec<String> = Vec::with_capacity(dns_sans.len() + ip_sans.len());
    for d in &dns_sans {
        fp_lines.push(format!("DNS:{d}"));
    }
    for ip in &ip_sans {
        fp_lines.push(format!("IP:{ip}"));
    }
    let fingerprint = fp_lines.join("\n");

    let reusable = cert_path.is_file()
        && key_path.is_file()
        && std::fs::read_to_string(&san_path)
            .ok()
            .is_some_and(|saved| saved.trim() == fingerprint)
        && std::fs::metadata(&cert_path)
            .and_then(|m| m.modified())
            .ok()
            .and_then(|mtime| std::time::SystemTime::now().duration_since(mtime).ok())
            .is_some_and(|age| age < std::time::Duration::from_secs(300 * 86_400));

    if reusable {
        return Ok((
            cert_path.to_string_lossy().to_string(),
            key_path.to_string_lossy().to_string(),
        ));
    }

    std::fs::create_dir_all(tls_dir)?;

    let key_pair = KeyPair::generate()?;
    let mut params = CertificateParams::new(Vec::<String>::new())?;
    params
        .distinguished_name
        .push(DnType::CommonName, "NeoMind HTTPS");
    params
        .distinguished_name
        .push(DnType::OrganizationName, "NeoMind");
    params.key_usages = vec![
        KeyUsagePurpose::DigitalSignature,
        KeyUsagePurpose::KeyEncipherment,
    ];
    params.extended_key_usages = vec![ExtendedKeyUsagePurpose::ServerAuth];

    let now = time::OffsetDateTime::now_utc();
    params.not_before = now - time::Duration::hours(1);
    params.not_after = now + time::Duration::days(365);

    for d in &dns_sans {
        if let Ok(ia5) = d.clone().try_into() {
            params.subject_alt_names.push(SanType::DnsName(ia5));
        }
    }
    for ip in &ip_sans {
        params.subject_alt_names.push(SanType::IpAddress(*ip));
    }

    let cert = params.self_signed(&key_pair)?;
    std::fs::write(&cert_path, cert.pem())?;
    crate::handlers::mqtt::cert_gen::write_private_key_file(
        &key_path,
        key_pair.serialize_pem().as_bytes(),
    )?;
    std::fs::write(&san_path, format!("{fingerprint}\n"))?;

    Ok((
        cert_path.to_string_lossy().to_string(),
        key_path.to_string_lossy().to_string(),
    ))
}

/// Compute the TLS proxy bind address from the bound HTTP listener address.
///
/// Keeps the TLS listener bound to the same IP as the HTTP listener (e.g.
/// `127.0.0.1` when Desktop LAN access is disabled or `NEOMIND_HOST=127.0.0.1`),
/// never widening a loopback-only deployment to `0.0.0.0`.
fn tls_proxy_bind_addr(http_bound: SocketAddr, tls_port: u16) -> SocketAddr {
    SocketAddr::new(http_bound.ip(), tls_port)
}

/// Compute the loopback/local upstream target address for the TLS proxy.
fn tls_proxy_target_addr(http_bound: SocketAddr) -> SocketAddr {
    let target_ip = match http_bound.ip() {
        std::net::IpAddr::V4(ip) if ip.is_unspecified() => {
            std::net::IpAddr::V4(std::net::Ipv4Addr::LOCALHOST)
        }
        std::net::IpAddr::V6(ip) if ip.is_unspecified() => {
            std::net::IpAddr::V6(std::net::Ipv6Addr::LOCALHOST)
        }
        ip => ip,
    };
    SocketAddr::new(target_ip, http_bound.port())
}

pub async fn run(bind: SocketAddr) -> anyhow::Result<()> {
    run_with_shutdown(bind, tokio_util::sync::CancellationToken::new()).await
}

/// Run the web server on `bind` until either an OS shutdown signal / test deadline
/// fires or `external_shutdown` is cancelled.
pub async fn run_with_shutdown(
    bind: SocketAddr,
    external_shutdown: tokio_util::sync::CancellationToken,
) -> anyhow::Result<()> {
    // rustls 0.23 has no auto-selected process CryptoProvider; install ring
    // up front (idempotent) — the CLI `serve` path reaches run() directly and
    // would otherwise panic on first TLS use (e.g. the TLS proxy below).
    let _ = rustls::crypto::ring::default_provider().install_default();

    // Listen port / loopback flags are recorded **after** the socket binds
    // (see below) so port 0 gets the OS-assigned port via local_addr().
    use crate::startup::{ServiceStatus, StartupLogger};

    // Note: V2 extension system doesn't require panic hook installation
    // The V2 system uses safer FFI boundaries directly

    let mut startup = StartupLogger::new();
    startup.banner();

    // ── Phase A: Core init + HTTP listener (fast path to serving) ──

    let t_start = std::time::Instant::now();
    let state = ServerState::new().await;
    tracing::info!(
        elapsed_ms = t_start.elapsed().as_millis() as u64,
        "ServerState::new() completed"
    );

    // Initialization phase
    startup.phase_init();

    // Initialize device type storage (must be before init_device_adapters)
    state.init_device_storage().await;
    startup.service("Device storage", ServiceStatus::Started);

    // Initialize LLM
    state.init_llm().await;

    // Initialize transform event service
    state.init_transform_event_service().await;
    startup.service("Transform event service", ServiceStatus::Started);

    // Initialize tools
    state.init_tools().await;
    startup.service("AI tools", ServiceStatus::Started);

    // Initialize rule engine event service
    state.init_rule_engine_events().await;
    startup.service("Rule engine events", ServiceStatus::Started);

    // Initialize auto-onboarding event listener
    state.init_auto_onboarding_events().await;
    startup.service("Auto-onboarding events", ServiceStatus::Started);

    // Start enabled data push targets (must be after event bus is ready)
    state.init_data_push_targets().await;
    startup.service("Data push targets", ServiceStatus::Started);

    // Bootstrap the agent's platform-command auth: provision an internal
    // wildcard API key if none exists, so the chat agent's HTTP-path CLI
    // commands work out of the box on fresh installs (see
    // AuthState::ensure_internal_api_key).
    state.auth.api_key_state.ensure_internal_api_key().await;

    // Session retention: prune chat sessions older than the configured
    // window (settings → retention → session_retention_hours; default OFF).
    // Hourly cadence, config re-read each cycle so runtime changes apply.
    {
        let state_for_retention = state.clone();
        tokio::spawn(async move {
            let mut interval = tokio::time::interval(Duration::from_secs(3600));
            loop {
                interval.tick().await;
                let hours = neomind_storage::SettingsStore::open_default()
                    .ok()
                    .and_then(|s| s.get_retention_config().session_retention_hours);
                let Some(hours) = hours else { continue };
                let session_store = state_for_retention.agents.session_manager.session_store();
                match session_store.cleanup_old_sessions(hours as i64 * 3600) {
                    Ok(n) if n > 0 => tracing::info!(
                        category = "storage",
                        n,
                        hours,
                        "Session retention pass complete"
                    ),
                    Ok(_) => {}
                    Err(e) => tracing::warn!(
                        category = "storage",
                        error = %e,
                        "Session retention pass failed"
                    ),
                }
            }
        });
    }

    // P2-2: Hourly eviction of inactive chat sessions from in-memory cache
    // (persistent history in sessions.redb is preserved and restored on-demand).
    {
        let evict_state = state.clone();
        let evict_shutdown = state.shutdown_token.clone();
        tokio::spawn(async move {
            let mut interval = tokio::time::interval(Duration::from_secs(3600));
            interval.tick().await; // skip immediate tick at startup
            loop {
                tokio::select! {
                    _ = evict_shutdown.cancelled() => {
                        tracing::info!("Session inactivity eviction task shutting down");
                        break;
                    }
                    _ = interval.tick() => {
                        let removed = evict_state
                            .agents
                            .session_manager
                            .cleanup_inactive(3600)
                            .await;
                        if removed > 0 {
                            tracing::info!(
                                category = "session",
                                removed,
                                "Evicted inactive chat sessions from memory cache"
                            );
                        }
                    }
                }
            }
        });
    }

    // Split-brain guard: with NEOMIND_DATA_DIR set, stores whose file only
    // exists at the legacy cwd-relative data/ get silently redirected there
    // (upgrade compat — see neomind_core::paths). Half-env/half-legacy is a
    // data-loss illusion waiting to happen, so surface it as ONE prominent
    // error-level banner instead of scattered per-file warns. Strict mode
    // (NEOMIND_STRICT_DATA_DIR) never redirects at all.
    // NOTE: placed after ALL init_* phases — stores resolve lazily through
    // init (device/telemetry/llm/rules/automations/data-push among them), so
    // checking earlier under-reports.
    let redirected = neomind_core::paths::legacy_redirected_stores();
    if !redirected.is_empty() {
        tracing::error!(
            files = ?redirected,
            data_dir = %neomind_core::paths::data_dir().display(),
            "DATA-DIR SPLIT: NEOMIND_DATA_DIR is set, but the stores above were \
             found ONLY at the legacy cwd-relative ./data/ and are being used \
             from there. Set NEOMIND_STRICT_DATA_DIR to disable the fallback, \
             or move the files into the data dir to consolidate."
        );
    }

    // Configuration phase
    startup.phase_config();

    // Clone state for cleanup (move into shutdown task)
    let state_for_cleanup = state.clone();

    // Spawn rate limit cleanup task (runs every 5 minutes)
    let rate_limiter = state.rate_limiter.clone();
    tokio::spawn(async move {
        crate::rate_limit::cleanup_task(rate_limiter, Duration::from_secs(300)).await;
    });

    // P0: Spawn pending stream cleanup task (runs every 5 minutes)
    // Cleans up stale pending stream states that weren't properly cleared
    let state_for_cleanup_task = state.clone();
    let cleanup_shutdown = state.shutdown_token.clone();
    tokio::spawn(async move {
        let mut interval = tokio::time::interval(Duration::from_secs(300));
        loop {
            tokio::select! {
                _ = cleanup_shutdown.cancelled() => break,
                _ = interval.tick() => {}
            }
            let session_store = state_for_cleanup_task
                .agents
                .session_manager
                .session_store();
            match tokio::task::spawn_blocking(move || session_store.cleanup_stale_pending_streams())
                .await
            {
                Ok(Ok(count)) => {
                    if count > 0 {
                        tracing::info!("Cleaned up {} stale pending stream states", count);
                    }
                }
                Ok(Err(e)) => {
                    tracing::warn!("Failed to cleanup stale pending streams: {}", e);
                }
                Err(e) => {
                    tracing::warn!("Pending stream cleanup task failed: {}", e);
                }
            }
        }
    });

    let app = create_router_with_state(state.clone());

    let app = app
        .layer(RequestBodyTimeoutLayer::new(Duration::from_secs(20)))
        .layer(axum::middleware::from_fn(selective_request_timeout));

    // TCP_NODELAY on the LISTENING socket: accepted connections inherit it on
    // Linux/macOS. Without it, per-message WebSocket writes on the video push
    // path interlock with the receiver's delayed ACKs (~40-200ms stall per
    // message) — a fast link delivers only ~6fps of 20fps pushed frames.
    let socket = socket2::Socket::new(
        socket2::Domain::for_address(bind),
        socket2::Type::STREAM,
        Some(socket2::Protocol::TCP),
    )?;
    socket.set_reuse_address(true)?;
    socket.set_nodelay(true)?;
    socket.bind(&bind.into())?;
    socket.listen(1024)?;
    // std/socket2 sockets are blocking by default; tokio requires a
    // non-blocking fd or registration panics ("Registering a blocking socket
    // with the tokio runtime is unsupported" — seen on macOS 15+).
    socket.set_nonblocking(true)?;
    let listener = tokio::net::TcpListener::from_std(socket.into())?;
    // Prefer local_addr() over the pre-bind `bind` arg: when port is 0 the OS
    // assigns an ephemeral port that bind.port() still reports as 0.
    let bound_addr = listener.local_addr()?;
    HTTP_BIND_LOOPBACK.store(
        bound_addr.ip().is_loopback(),
        std::sync::atomic::Ordering::Relaxed,
    );
    neomind_core::advertise::set_http_listen_port(bound_addr.port());

    // Ready phase — HTTP listener is bound
    startup.phase_ready();
    startup.ready_info(&bound_addr.to_string());

    tracing::info!(
        elapsed_ms = t_start.elapsed().as_millis() as u64,
        listen = %bound_addr,
        "HTTP listener ready (time to serve)"
    );

    // ── Optional TLS front (secure-context enablement) ─────────────────────
    // Browsers gate getUserMedia (device camera) and the clipboard API on
    // secure contexts. Edge deployments are usually reached over plain HTTP
    // on a LAN IP, so we offer an in-process TLS reverse proxy: TLS on
    // NEOMIND_TLS_PORT (default 9376) → loopback to the plaintext listener.
    // Enable by setting NEOMIND_TLS_CERT + NEOMIND_TLS_KEY (PEM paths), or opt into
    // auto-generated self-signed certs via NEOMIND_TLS_AUTO=1 (default OFF).
    let tls_port: u16 = std::env::var("NEOMIND_TLS_PORT")
        .ok()
        .and_then(|p| p.parse().ok())
        .unwrap_or(9376);
    if let (Ok(cert), Ok(key)) = (
        std::env::var("NEOMIND_TLS_CERT"),
        std::env::var("NEOMIND_TLS_KEY"),
    ) {
        let tls_bind = tls_proxy_bind_addr(bound_addr, tls_port);
        let target = tls_proxy_target_addr(bound_addr).to_string();
        let tls_shutdown = state.shutdown_token.clone();
        tokio::spawn(async move {
            match run_tls_proxy(&cert, &key, tls_bind, &target, tls_shutdown).await {
                Ok(()) => tracing::info!(listen = %tls_bind, "TLS proxy stopped cleanly"),
                Err(e) => tracing::error!(error = %e, listen = %tls_bind, "TLS proxy terminated"),
            }
        });
    } else if is_env_truthy("NEOMIND_TLS_AUTO") {
        let tls_dir = state.data_dir.join("tls");
        match ensure_auto_tls_certs(&tls_dir) {
            Ok((cert, key)) => {
                let tls_bind = tls_proxy_bind_addr(bound_addr, tls_port);
                let target = tls_proxy_target_addr(bound_addr).to_string();
                let tls_shutdown = state.shutdown_token.clone();
                tracing::info!(
                    listen = %tls_bind,
                    cert = %cert,
                    "Auto TLS proxy enabled (NEOMIND_TLS_AUTO=1)"
                );
                tokio::spawn(async move {
                    match run_tls_proxy(&cert, &key, tls_bind, &target, tls_shutdown).await {
                        Ok(()) => tracing::info!(listen = %tls_bind, "TLS proxy stopped cleanly"),
                        Err(e) => {
                            tracing::error!(error = %e, listen = %tls_bind, "TLS proxy terminated")
                        }
                    }
                });
            }
            Err(e) => {
                tracing::error!(error = %e, tls_dir = %tls_dir.display(), "Failed to prepare auto TLS certificates");
            }
        }
    }

    // ── Phase B: Deferred background services (after listener starts serving) ──
    // These run in the background and do not block HTTP serving.

    // Initialize extension metrics collector (decoupled from device system)
    let runtime = state.extensions.runtime.clone();
    let metrics_storage = state.extensions.metrics_storage.clone();
    // Saved extension configs so the collector's self-heal reload restores
    // configuration instead of resetting the extension to defaults.
    let extension_config_store = state.extensions.store.clone();
    let event_bus_for_metrics = state.core.event_bus.clone();
    let metrics_shutdown = state.shutdown_token.clone();
    tokio::spawn(async move {
        use crate::server::extension_metrics::ExtensionMetricsCollector;
        use std::time::Duration;

        let mut collector = ExtensionMetricsCollector::new(runtime, metrics_storage)
            .with_interval(Duration::from_secs(60))
            .with_config_store(extension_config_store)
            .with_shutdown_token(metrics_shutdown);

        if let Some(bus) = event_bus_for_metrics {
            collector = collector.with_event_bus(bus);
        }

        collector.run().await;
    });

    // Start telemetry retention cleanup background task
    {
        let session_store = state.agents.session_manager.session_store();
        let agent_store = state.agents.agent_store.clone();
        let telemetry_storage = state.devices.telemetry.clone();
        let retention_shutdown = state.shutdown_token.clone();
        let data_dir_for_retention = state.data_dir.clone();

        // Configure S3-compatible image offloading runtime (non-blocking; never
        // blocks or fails server startup if misconfigured).
        {
            let img_cfg =
                neomind_storage::SettingsStore::open(data_dir_for_retention.join("settings.redb"))
                    .ok()
                    .and_then(|s| s.load_image_storage_config().ok().flatten())
                    .unwrap_or_else(neomind_storage::ImageStorageConfig::from_env_or_default);
            if img_cfg.enabled {
                match img_cfg.to_s3_client_config() {
                    Ok((client_cfg, policy)) => {
                        let endpoint = client_cfg.endpoint.clone();
                        let bucket = client_cfg.bucket.clone();
                        let images_dir =
                            neomind_core::paths::images_dir_for(&data_dir_for_retention);
                        match neomind_core::s3::configure_runtime(
                            Some((client_cfg, policy)),
                            images_dir,
                        ) {
                            Ok(()) => tracing::info!(
                                category = "storage",
                                endpoint = %endpoint,
                                bucket = %bucket,
                                delete_local = policy.delete_local_after_upload,
                                "S3 image offloading runtime started (write/read only — S3 lifecycle not managed)"
                            ),
                            Err(e) => {
                                neomind_core::s3::shutdown_runtime();
                                tracing::warn!(
                                    category = "storage",
                                    error = %e,
                                    "Failed to start S3 image offloading runtime"
                                );
                            }
                        }
                    }
                    Err(e) => {
                        neomind_core::s3::shutdown_runtime();
                        tracing::warn!(
                            category = "storage",
                            error = %e,
                            "Invalid S3 image storage configuration; offloading disabled"
                        );
                    }
                }
            } else {
                neomind_core::s3::shutdown_runtime();
            }
        }

        tokio::spawn(async move {
            use neomind_storage::SettingsStore;
            const WATERMARK_CHECK_INTERVAL: Duration = Duration::from_secs(600);

            // Wait for server to initialize and for deferred persistent
            // telemetry.redb load to resolve so retention shares the singleton
            // TimeSeriesStore handle instead of racing redb's exclusive lock.
            tokio::select! {
                _ = retention_shutdown.cancelled() => return,
                _ = tokio::time::sleep(Duration::from_secs(10)) => {}
            }
            telemetry_storage.wait_for_storage_load().await;

            let mut last_full_run: Option<std::time::Instant> = None;
            loop {
                if retention_shutdown.is_cancelled() {
                    break;
                }
                // Load config on each cycle so runtime changes take effect.
                // [observability] Both reopen failures used to be silent —
                // retention could no-op forever with no trace of why.
                let config = SettingsStore::open(data_dir_for_retention.join("settings.redb"))
                    .map(|s| s.get_retention_config())
                    .unwrap_or_else(|e| {
                        tracing::warn!(
                            category = "storage",
                            error = %e,
                            "Retention: settings store unavailable — retention disabled this cycle"
                        );
                        Default::default()
                    });

                let full_interval = Duration::from_secs(config.interval_hours.max(1) * 3600);
                let run_time_based = last_full_run
                    .map(|t| t.elapsed() >= full_interval)
                    .unwrap_or(true);

                if config.enabled {
                    let images_dir = neomind_core::paths::images_dir_for(&data_dir_for_retention);
                    let ts_store = telemetry_storage.inner_store();

                    let should_run = if run_time_based {
                        true
                    } else if let Some(min_pct) = config.min_free_disk_percent
                        && min_pct > 0
                    {
                        let d_path = data_dir_for_retention.clone();
                        let i_path = images_dir.clone();
                        tokio::task::spawn_blocking(move || {
                            let d_low =
                                storage_guard::probe_partition_for_path(&d_path, Some(min_pct))
                                    .is_some_and(|i| i.below_watermark);
                            let i_low =
                                storage_guard::probe_partition_for_path(&i_path, Some(min_pct))
                                    .is_some_and(|i| i.below_watermark);
                            d_low || i_low
                        })
                        .await
                        .unwrap_or(false)
                    } else {
                        false
                    };

                    if should_run {
                        let _ = storage_guard::run_storage_cleanup_cycle(
                            &data_dir_for_retention,
                            &images_dir,
                            &config,
                            &ts_store,
                            &session_store,
                            &agent_store,
                            run_time_based,
                        )
                        .await;
                        if run_time_based {
                            last_full_run = Some(std::time::Instant::now());
                        }
                    }
                }

                let sleep_dur = WATERMARK_CHECK_INTERVAL.min(full_interval);
                tokio::select! {
                    _ = retention_shutdown.cancelled() => break,
                    _ = tokio::time::sleep(sleep_dur) => {}
                }
            }
        });
    }

    // Start data-push delivery log cleanup background task.
    // Without this, data-push.redb grows unbounded in high-frequency push
    // scenarios and can fill the disk. Default retention: 30 days. Re-runs
    // every 24h. Failures are logged and retried next cycle — non-fatal.
    {
        let dp_state = state.clone();
        let dp_shutdown = state.shutdown_token.clone();
        tokio::spawn(async move {
            // Wait for server to initialize (matches telemetry retention task)
            tokio::select! {
                _ = dp_shutdown.cancelled() => return,
                _ = tokio::time::sleep(Duration::from_secs(15)) => {}
            }

            const DATA_PUSH_LOG_RETENTION_DAYS: u32 = 30;
            const RUN_INTERVAL_SECS: u64 = 24 * 60 * 60;

            loop {
                if dp_shutdown.is_cancelled() {
                    break;
                }
                let push_manager_guard = dp_state.data_push.read().await;
                if let Some(pm) = push_manager_guard.as_ref() {
                    match pm.cleanup_logs(DATA_PUSH_LOG_RETENTION_DAYS) {
                        Ok(0) => tracing::debug!(
                            days = DATA_PUSH_LOG_RETENTION_DAYS,
                            "DataPush log cleanup: no old entries removed"
                        ),
                        Ok(n) => tracing::info!(
                            removed = n,
                            days = DATA_PUSH_LOG_RETENTION_DAYS,
                            "DataPush log cleanup removed old entries"
                        ),
                        Err(e) => tracing::warn!(
                            category = "data_push",
                            error = %e,
                            "DataPush log cleanup failed (will retry next cycle)"
                        ),
                    }
                }
                drop(push_manager_guard);
                tokio::select! {
                    _ = dp_shutdown.cancelled() => break,
                    _ = tokio::time::sleep(Duration::from_secs(RUN_INTERVAL_SECS)) => {}
                }
            }
        });
    }

    // Start rule execution history cleanup background task.
    // Without this, rule_history.redb grows unbounded for long-running
    // deployments — `cleanup_history` was previously only called once at
    // startup (types.rs), so a server up for months would accumulate
    // months of trigger history. Default retention: 30 days. Re-runs
    // every 24h. Mirrors the data-push log cleanup task above. Failures
    // are logged and retried next cycle — non-fatal.
    {
        let rule_state = state.clone();
        tokio::spawn(async move {
            // Wait for server to initialize (matches data-push retention task).
            tokio::time::sleep(Duration::from_secs(20)).await;

            const RULE_HISTORY_RETENTION_DAYS: u64 = 30;
            const RUN_INTERVAL_SECS: u64 = 24 * 60 * 60;

            loop {
                if let Some(store) = rule_state.rule_store() {
                    match store.cleanup_history(RULE_HISTORY_RETENTION_DAYS) {
                        Ok(0) => tracing::debug!(
                            days = RULE_HISTORY_RETENTION_DAYS,
                            "Rule history cleanup: no old entries removed"
                        ),
                        Ok(n) => tracing::info!(
                            removed = n,
                            days = RULE_HISTORY_RETENTION_DAYS,
                            "Rule history cleanup removed old entries"
                        ),
                        Err(e) => tracing::warn!(
                            category = "rules",
                            error = %e,
                            "Rule history cleanup failed (will retry next cycle)"
                        ),
                    }
                }
                tokio::time::sleep(Duration::from_secs(RUN_INTERVAL_SECS)).await;
            }
        });
    }

    // Automation execution retention — this table was the one unbounded-growth
    // store the 0.9.12 sweep missed (messages/agent-executions/data-push/
    // rule-history all got tasks; automations were forgotten). 30 days,
    // daily, mirroring the rule-history task above.
    {
        let automation_state = state.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_secs(20)).await;

            const AUTOMATION_EXEC_RETENTION_DAYS: u64 = 30;
            const RUN_INTERVAL_SECS: u64 = 24 * 60 * 60;

            loop {
                if let Some(store) = automation_state.automation.automation_store.clone() {
                    match store
                        .cleanup_executions(AUTOMATION_EXEC_RETENTION_DAYS)
                        .await
                    {
                        Ok(0) => {}
                        Ok(n) => tracing::info!(
                            removed = n,
                            days = AUTOMATION_EXEC_RETENTION_DAYS,
                            "Automation execution cleanup removed old records"
                        ),
                        Err(e) => tracing::warn!(
                            category = "automation",
                            error = %e,
                            "Automation execution cleanup failed (will retry next cycle)"
                        ),
                    }
                }
                tokio::time::sleep(Duration::from_secs(RUN_INTERVAL_SECS)).await;
            }
        });
    }

    // Heavy background services — extension loading, agent manager, MQTT
    {
        let bg_state = state.clone();
        tokio::spawn(async move {
            let t_bg = std::time::Instant::now();

            // Start embedded MQTT broker immediately so devices can connect
            // while extensions and other services load in parallel.
            #[cfg(feature = "embedded-broker")]
            {
                bg_state.start_embedded_broker().await;
            }

            // Kill orphaned extension runner processes from a previous session.
            // MUST run before init_extensions() to avoid killing newly spawned runners.
            // Orphaned runners hold dylib files open and cause dlopen() hangs.
            neomind_core::extension::isolated::IsolatedExtensionManager::cleanup_orphaned_runners();
            tracing::info!(
                elapsed_ms = t_bg.elapsed().as_millis() as u64,
                "Extension orphan cleanup done"
            );

            // Initialize extensions from persistent storage, suppressing
            // startup `ExtensionLifecycle` rule triggers until baseline loading settles.
            bg_state
                .suppress_extension_lifecycle_triggers
                .store(true, std::sync::atomic::Ordering::Release);
            bg_state.init_extensions().await;

            // Seed `extension:<id>:__online` after extensions finish loading
            // (`init_rule_engine_events` ran earlier before background loading),
            // without firing `on_data_update`.
            for ext in bg_state.extensions.runtime.list().await {
                bg_state
                    .automation
                    .value_provider
                    .update_value(
                        "extension",
                        &ext.metadata.id,
                        neomind_rules::EXTENSION_ONLINE_METRIC,
                        if ext.is_running { 1.0 } else { 0.0 },
                    )
                    .await;
            }
            tokio::task::yield_now().await;
            bg_state
                .suppress_extension_lifecycle_triggers
                .store(false, std::sync::atomic::Ordering::Release);

            // Refresh tool registry now that extensions are loaded
            bg_state.refresh_extension_tools().await;

            // Publish `ExtensionLifecycle` when death monitoring sees an isolated runner exit.
            {
                let death_bus = bg_state.core.event_bus.clone();
                let death_state = bg_state.clone();
                bg_state.extensions.runtime.set_on_extension_died(Arc::new(
                    move |extension_id: &str, reason: Option<&str>| {
                        let ext_id = extension_id.to_string();
                        let msg = reason.map(|s| s.to_string());
                        let bus_opt = death_bus.clone();
                        let st = death_state.clone();
                        tokio::spawn(async move {
                            st.sync_extension_skills(&ext_id).await;
                            if let Some(bus) = bus_opt {
                                let _ = bus
                                    .publish(neomind_core::NeoMindEvent::ExtensionLifecycle {
                                        extension_id: ext_id,
                                        state: "crashed".to_string(),
                                        message: msg,
                                        timestamp: chrono::Utc::now().timestamp(),
                                    })
                                    .await;
                            }
                        });
                    },
                ));
            }

            // Start extension death monitoring for auto-restart
            {
                let runtime = bg_state.extensions.runtime.clone();
                let restart_bus = bg_state.core.event_bus.clone();
                let restart_store = bg_state.extensions.store.clone();
                let restart_state = bg_state.clone();
                bg_state.extensions.runtime.set_on_crash_recovery_restart(Arc::new(
                    move |extension_id: &str, _path: &std::path::Path| {
                        let ext_id = extension_id.to_string();
                        let rt = runtime.clone();
                        let bus = restart_bus.clone();
                        let store = restart_store.clone();
                        let st = restart_state.clone();
                        tokio::spawn(async move {
                            // The manager's crash-restart rebuilt its own map;
                            // swap the proxy registry to the fresh instance
                            // FIRST — otherwise session/init calls keep
                            // hitting the dead proxy ("Extension not
                            // running") and even send_config_update below
                            // goes through the stale handle.
                            if let Err(e) = rt.refresh_proxy(&ext_id).await {
                                tracing::warn!(
                                    extension_id = %ext_id,
                                    error = %e,
                                    "Failed to refresh proxy after crash recovery"
                                );
                            }
                            if let Some(ref bus) = bus {
                                let _ = bus
                                    .publish(neomind_core::NeoMindEvent::ExtensionLifecycle {
                                        extension_id: ext_id.clone(),
                                        state: "started".to_string(),
                                        message: Some("Extension restarted after crash".to_string()),
                                        timestamp: chrono::Utc::now().timestamp(),
                                    })
                                    .await;
                            }
                            if let Ok(Some(mut record)) = store.load(&ext_id) {
                                // Clear error status after successful crash recovery
                                record.health_status = "ok".to_string();
                                record.last_error = None;
                                record.last_error_at = None;
                                record.touch();
                                let _ = store.save(&record);

                                // Apply saved user config via ConfigUpdate IPC
                                // (strips legacy checksum/frontend_path metadata keys).
                                if let Some(ref config) = record.user_config() {
                                    tracing::info!(
                                        extension_id = %ext_id,
                                        "Applying saved config to extension after crash recovery"
                                    );
                                    if let Err(e) = rt.send_config_update(&ext_id, config).await {
                                        tracing::warn!(
                                            extension_id = %ext_id,
                                            error = %e,
                                            "Failed to apply saved config after crash recovery"
                                        );
                                    }
                                }
                            }
                            st.sync_extension_skills(&ext_id).await;
                        });
                    },
                ));
            }

            // Record error in storage when crash recovery restart fails, and
            // surface it through the notification channels — without the
            // message, a circuit-broken extension just quietly stops working
            // ("feature silently gone" from the extension-system review).
            let crash_notify_state = bg_state.clone();
            bg_state
                .extensions
                .runtime
                .set_on_crash_recovery_failed(Arc::new(
                    move |extension_id: &str, error: &str| {
                        let ext_id = extension_id.to_string();
                        let err_msg = error.to_string();
                        let notify = crash_notify_state.clone();
                        tokio::spawn(async move {
                            if let Some(ref bus) = notify.core.event_bus {
                                let _ = bus
                                    .publish(neomind_core::NeoMindEvent::ExtensionLifecycle {
                                        extension_id: ext_id.clone(),
                                        state: "error".to_string(),
                                        message: Some(err_msg.clone()),
                                        timestamp: chrono::Utc::now().timestamp(),
                                    })
                                    .await;
                            }
                            let _ = notify.extensions.store.update_error_status(&ext_id, &err_msg);
                            notify.sync_extension_skills(&ext_id).await;
                            let title = format!("Extension '{ext_id}' stopped auto-restarting");
                            let body = format!(
                                "Extension '{ext_id}' crashed repeatedly and auto-restart has been \
                                 disabled ({err_msg}). It will not recover on its own — check \
                                 Settings → Extensions to view the crash reason or restart it manually."
                            );
                            if let Err(e) = notify
                                .core
                                .message_manager
                                .system_message(title, body)
                                .await
                            {
                                tracing::warn!(
                                    extension_id = %ext_id,
                                    error = %e,
                                    "Failed to send crash-recovery notification"
                                );
                            }
                        });
                    },
                ));

            bg_state.extensions.runtime.clone().start_death_monitoring();

            // Initialize extension event subscription
            bg_state.init_extension_event_subscription().await;

            // Initialize AI Agent event listener and recover any stuck Executing
            // agents BEFORE starting the 1s Cron/Interval scheduler so no tick
            // fires before event subscriptions and runtime recovery are ready.
            bg_state.init_agent_events().await;

            // Initialize AI Agent manager (starts the 1s Cron/Interval scheduler).
            // A failure here means the scheduler never starts: all scheduled and
            // event-triggered agents silently stop running (HTTP/health stay green).
            // Log at error! so it is visible — do not swallow with `let _ =`.
            if let Err(e) = bg_state.start_agent_manager().await {
                tracing::error!(
                    category = "agent",
                    error = %e,
                    "Failed to start agent manager — scheduled and event-triggered agents will not run"
                );
            }

            // Start the IM bridge router.
            // A failure here means all inbound IM messages (Telegram/Feishu/...)
            // are silently dropped — the EventBus subscription never starts, so
            // inbound events go nowhere. Surface at error! so it is visible;
            // do NOT swallow with `let _ =` (P0 pattern).
            if let Err(e) = bg_state.start_im_router().await {
                tracing::error!(
                    category = "im",
                    error = %e,
                    "Failed to start IM router — inbound IM messages will not be processed"
                );
            }

            // Auto-register a reachable llama.cpp server (if none exists yet),
            // then refresh capabilities from /props for all llama.cpp backends.
            {
                let mut retry_interval = tokio::time::interval(Duration::from_secs(5));
                for _ in 0..12 {
                    retry_interval.tick().await;
                    if let Ok(instance_manager) = neomind_agent::get_instance_manager() {
                        instance_manager.auto_register_llamacpp().await;
                        instance_manager.detect_llamacpp_capabilities().await;
                        break;
                    }
                }
            }

            // Builtin LLM(内置 LFM2.5-2.6B):定位已下载模型 → spawn → 注册实例。
            // 独立 task 运行:不阻塞后续启动(wait_healthy 最多等 60s)。
            {
                let bg_state_for_builtin = bg_state.clone();
                let builtin_shutdown = bg_state.shutdown_token.clone();
                tokio::spawn(async move {
                    // API-owned engine knobs persist here and win over the
                    // systemd env on service restart (2026-10-30: ctx 32768
                    // reverted to 8192 and every turn failed).
                    crate::builtin_llm::config::set_engine_overrides_path(
                        bg_state_for_builtin.data_dir.join("builtin_engine.json"),
                    );
                    let mut cfg = crate::builtin_llm::config::BuiltinConfig::from_env();
                    let data_dir = bg_state_for_builtin.data_dir.clone();
                    // 镜像 auto_register 守卫:get_instance_manager 启动初期可能暂不可用,
                    // 重试到可用(与上面 llama.cpp 块相同的 12×5s 节奏)。
                    let mut retry_interval = tokio::time::interval(Duration::from_secs(5));
                    for _ in 0..12 {
                        tokio::select! {
                            _ = builtin_shutdown.cancelled() => {
                                tracing::info!("Builtin LLM bootstrap cancelled due to shutdown");
                                return;
                            }
                            _ = retry_interval.tick() => {}
                        }
                        let _engine_change =
                            crate::builtin_llm::config::ENGINE_CHANGE_LOCK.lock().await;
                        cfg = crate::builtin_llm::config::BuiltinConfig::from_env();
                        if let Ok(manager) = neomind_agent::get_instance_manager() {
                            match crate::builtin_llm::state::bootstrap(&data_dir, &cfg, &manager)
                                .await
                            {
                                crate::builtin_llm::state::BootstrapOutcome::ServerReady {
                                    endpoint,
                                } => {
                                    tracing::info!(endpoint = %endpoint, "Builtin LLM ready");
                                    let _ = bg_state_for_builtin
                                        .agents
                                        .session_manager
                                        .configure_llm_from_instance_manager()
                                        .await;
                                }
                                crate::builtin_llm::state::BootstrapOutcome::ServerAlreadyRunning => {
                                    let _ = bg_state_for_builtin
                                        .agents
                                        .session_manager
                                        .configure_llm_from_instance_manager()
                                        .await;
                                }
                                crate::builtin_llm::state::BootstrapOutcome::ModelMissing => {
                                    tracing::info!("Builtin LLM model not downloaded yet; UI will guide download");
                                }
                                crate::builtin_llm::state::BootstrapOutcome::Failed(e) => {
                                    tracing::warn!(error = %e, "Builtin LLM bootstrap failed");
                                }
                                crate::builtin_llm::state::BootstrapOutcome::Disabled => {
                                    let mdir = crate::builtin_llm::handlers::models_dir(&data_dir);
                                    if !cfg.stopped
                                        && cfg.vlm_enabled
                                        && crate::builtin_llm::handlers::installed_companion(&mdir)
                                            .is_some()
                                        && !crate::builtin_llm::server::health_check(cfg.vlm_port)
                                            .await
                                        && let Err(reason) =
                                            crate::builtin_llm::handlers::ensure_companion(
                                                &data_dir, &cfg, &manager,
                                            )
                                            .await
                                    {
                                        tracing::warn!(
                                            ?reason,
                                            "builtin llm bootstrap: vision companion spawn skipped/failed"
                                        );
                                    }
                                    if cfg.stopped
                                        || !cfg.decision_enabled
                                        || crate::builtin_llm::handlers::installed_decision_companion(&mdir)
                                            .is_none()
                                    {
                                        // Always prune stale persisted `builtin-decision-*`
                                        // instances when disabled, stopped, or absent on disk.
                                        crate::builtin_llm::handlers::prune_builtin_companion_instances(
                                            &manager, false,
                                        )
                                        .await;
                                    } else if !crate::builtin_llm::server::health_check(cfg.decision_port)
                                        .await
                                        && let Err(reason) =
                                            crate::builtin_llm::handlers::ensure_decision_companion(
                                                &data_dir, &cfg, &manager,
                                            )
                                            .await
                                    {
                                        tracing::warn!(
                                            ?reason,
                                            "builtin llm bootstrap: decision companion spawn skipped/failed"
                                        );
                                    }
                                }
                            }
                            break;
                        }
                    }

                    // [llama watchdog] OOM self-heal (2026-10-15 incident on
                    // NG4520: llama-server maps ~47 GB of CUDA address space,
                    // tops the oom_score ranking, and was killed 5× in 17 h;
                    // each death left chat dead with connection-refused until
                    // a MANUAL service restart). bootstrap() is already
                    // idempotent with exactly the right semantics (healthy →
                    // no-op; instance present but server dead → respawn), so
                    // the watchdog just drives it on a slow cadence. The
                    // health-first check keeps the common case one HTTP GET;
                    // consecutive failures back off to cap log noise, and a
                    // missing model never triggers respawn attempts.
                    let mut poll = Duration::from_secs(30);
                    let mut backoff = Duration::from_secs(30);
                    // Consecutive alive-but-unhealthy cycles. A LIVE process
                    // with a dead port is "loading / box under load", not an
                    // OOM death — respawning it on a probe timeout would
                    // double-spawn two ~47 GB mappings and OOM the box
                    // (2026-10-15 near-miss). Only a genuinely wedged server
                    // (5 min unresponsive) gets the kill-then-respawn
                    // escalation.
                    let mut main_wedged_since: Option<tokio::time::Instant> = None;
                    let mut pinned_failures: u32 = 0;
                    let mut vlm_pinned_failures: u32 = 0;
                    let mut vlm_wedged_since: Option<tokio::time::Instant> = None;
                    let mut vlm_backoff_until: Option<tokio::time::Instant> = None;
                    let mut decision_wedged_since: Option<tokio::time::Instant> = None;
                    let mut decision_backoff_until: Option<tokio::time::Instant> = None;
                    let mut recovery = crate::builtin_llm::config::WatchdogRecovery::new(&cfg);
                    loop {
                        tokio::select! {
                            _ = builtin_shutdown.cancelled() => {
                                tracing::info!("Builtin LLM watchdog shutting down");
                                break;
                            }
                            _ = tokio::time::sleep(poll) => {}
                        }
                        let _engine_change =
                            crate::builtin_llm::config::ENGINE_CHANGE_LOCK.lock().await;
                        let (latest, main_pin_changed, vlm_pin_changed) =
                            recovery.refresh(crate::builtin_llm::config::BuiltinConfig::from_env());
                        cfg = latest;
                        if main_pin_changed {
                            pinned_failures = 0;
                        }
                        if vlm_pin_changed {
                            vlm_pinned_failures = 0;
                        }
                        if cfg.stopped {
                            // `stopped` = deliberate API stop; clear transient wedge/backoff
                            // timers so a later restart starts clean.
                            vlm_wedged_since = None;
                            vlm_backoff_until = None;
                            decision_wedged_since = None;
                            decision_backoff_until = None;
                            main_wedged_since = None;
                            continue;
                        }
                        // Monitor the VLM companion independently on every tick (supports
                        // cloud-LLM + local-VLM deployments as well as dual-local hosts).
                        let mdir = crate::builtin_llm::handlers::models_dir(&data_dir);
                        if cfg.vlm_enabled
                            && crate::builtin_llm::handlers::installed_companion(&mdir).is_some()
                        {
                            if crate::builtin_llm::server::health_check(cfg.vlm_port).await {
                                vlm_wedged_since = None;
                                vlm_backoff_until = None;
                                vlm_pinned_failures = 0;
                            } else {
                                let vlm_alive =
                                    crate::builtin_llm::server::is_llama_server_alive_on_port(
                                        cfg.vlm_port,
                                    );
                                let should_respawn = if vlm_alive {
                                    let since = *vlm_wedged_since
                                        .get_or_insert_with(tokio::time::Instant::now);
                                    if since.elapsed() >= Duration::from_secs(300) {
                                        tracing::warn!(
                                            port = cfg.vlm_port,
                                            "builtin llm watchdog: vision companion unresponsive for >=5min — killing and respawning"
                                        );
                                        crate::builtin_llm::server::stop_llama_server_on_port_and_wait(
                                            cfg.vlm_port,
                                            Duration::from_secs(5),
                                        )
                                        .await;
                                        vlm_wedged_since = None;
                                        true
                                    } else {
                                        false
                                    }
                                } else {
                                    vlm_wedged_since = None;
                                    true
                                };
                                if should_respawn
                                    && vlm_backoff_until
                                        .is_none_or(|t| tokio::time::Instant::now() >= t)
                                    && let Ok(manager) = neomind_agent::get_instance_manager()
                                {
                                    tracing::warn!(
                                        port = cfg.vlm_port,
                                        "builtin llm watchdog: vision companion down — attempting respawn"
                                    );
                                    match crate::builtin_llm::handlers::ensure_companion(
                                        &data_dir, &cfg, &manager,
                                    )
                                    .await
                                    {
                                        Ok(ep) => {
                                            tracing::info!(
                                                endpoint = %ep,
                                                "builtin llm watchdog: vision companion revived"
                                            );
                                            vlm_backoff_until = None;
                                            vlm_pinned_failures = 0;
                                        }
                                        Err(reason) => {
                                            if matches!(
                                                reason,
                                                crate::builtin_llm::handlers::CompanionSkip::Other(
                                                    _
                                                )
                                            ) && cfg.vlm_ngl.is_some()
                                            {
                                                vlm_pinned_failures =
                                                    vlm_pinned_failures.saturating_add(1);
                                                if vlm_pinned_failures >= 2 {
                                                    tracing::error!(
                                                        pinned_vlm_ngl = ?cfg.vlm_ngl,
                                                        failures = vlm_pinned_failures,
                                                        reason = ?reason,
                                                        "builtin llm watchdog: pinned VLM NGL failed repeated starts — \
                                                         clearing companion pin for respawns in THIS process"
                                                    );
                                                    recovery.degrade_vlm();
                                                    cfg.vlm_ngl = None;
                                                    vlm_pinned_failures = 0;
                                                }
                                            }
                                            tracing::warn!(
                                                ?reason,
                                                "builtin llm watchdog: vision companion respawn skipped/failed"
                                            );
                                            vlm_backoff_until = Some(
                                                tokio::time::Instant::now()
                                                    + Duration::from_secs(120),
                                            );
                                        }
                                    }
                                }
                            }
                        } else {
                            vlm_wedged_since = None;
                            vlm_backoff_until = None;
                        }

                        // Monitor the decision companion (`/v1/systemone`) independently.
                        if cfg.decision_enabled
                            && crate::builtin_llm::handlers::installed_decision_companion(&mdir)
                                .is_some()
                        {
                            if crate::builtin_llm::server::health_check(cfg.decision_port).await {
                                decision_wedged_since = None;
                                decision_backoff_until = None;
                            } else {
                                let dec_alive =
                                    crate::builtin_llm::server::is_llama_server_alive_on_port(
                                        cfg.decision_port,
                                    );
                                let should_respawn = if dec_alive {
                                    let since = *decision_wedged_since
                                        .get_or_insert_with(tokio::time::Instant::now);
                                    if since.elapsed() >= Duration::from_secs(300) {
                                        tracing::warn!(
                                            port = cfg.decision_port,
                                            "builtin llm watchdog: decision companion unresponsive for >=5min — killing and respawning"
                                        );
                                        crate::builtin_llm::server::stop_llama_server_on_port_and_wait(
                                            cfg.decision_port,
                                            Duration::from_secs(5),
                                        )
                                        .await;
                                        decision_wedged_since = None;
                                        true
                                    } else {
                                        false
                                    }
                                } else {
                                    decision_wedged_since = None;
                                    true
                                };
                                if should_respawn
                                    && decision_backoff_until
                                        .is_none_or(|t| tokio::time::Instant::now() >= t)
                                    && let Ok(manager) = neomind_agent::get_instance_manager()
                                {
                                    match crate::builtin_llm::handlers::ensure_decision_companion(
                                        &data_dir, &cfg, &manager,
                                    )
                                    .await
                                    {
                                        Ok(ep) => {
                                            tracing::info!(
                                                endpoint = %ep,
                                                "builtin llm watchdog: decision companion revived"
                                            );
                                            decision_backoff_until = None;
                                        }
                                        Err(reason) => {
                                            tracing::warn!(
                                                ?reason,
                                                "builtin llm watchdog: decision companion respawn skipped/failed"
                                            );
                                            decision_backoff_until = Some(
                                                tokio::time::Instant::now()
                                                    + Duration::from_secs(120),
                                            );
                                        }
                                    }
                                }
                            }
                        } else {
                            decision_wedged_since = None;
                            decision_backoff_until = None;
                        }

                        if !cfg.enabled {
                            // Main local LLM disabled (e.g. cloud LLM + local VLM companion).
                            main_wedged_since = None;
                            continue;
                        }

                        if crate::builtin_llm::server::health_check(cfg.port).await {
                            poll = Duration::from_secs(30);
                            backoff = Duration::from_secs(30);
                            main_wedged_since = None;
                            continue;
                        }
                        // Port dead. Only an incident when a model is
                        // actually installed — otherwise "stopped" is the
                        // normal not-configured state.
                        if crate::builtin_llm::handlers::installed_model(&mdir).is_none() {
                            main_wedged_since = None;
                            continue;
                        }
                        if crate::builtin_llm::server::is_llama_server_alive_on_port(cfg.port) {
                            let since =
                                *main_wedged_since.get_or_insert_with(tokio::time::Instant::now);
                            if since.elapsed() < Duration::from_secs(300) {
                                // Alive but not answering yet — wait it out up to 5 min wall-clock.
                                tracing::debug!(
                                    port = cfg.port,
                                    wedged_secs = since.elapsed().as_secs(),
                                    "builtin llm watchdog: llama-server alive but not answering — waiting"
                                );
                                continue;
                            }
                            tracing::warn!(
                                port = cfg.port,
                                "builtin llm watchdog: llama-server alive but unresponsive for >=5min — killing and respawning"
                            );
                            crate::builtin_llm::server::stop_llama_server_on_port_and_wait(
                                cfg.port,
                                Duration::from_secs(5),
                            )
                            .await;
                            main_wedged_since = None;
                        } else {
                            main_wedged_since = None;
                            // Process gone (the OOM case): wait cleanly for handle cleanup.
                            crate::builtin_llm::server::stop_llama_server_on_port_and_wait(
                                cfg.port,
                                Duration::from_secs(2),
                            )
                            .await;
                        }
                        let Ok(manager) = neomind_agent::get_instance_manager() else {
                            continue;
                        };
                        tracing::warn!(
                            port = cfg.port,
                            next_backoff_secs = backoff.as_secs(),
                            "builtin llm watchdog: llama-server not answering — attempting respawn"
                        );
                        match crate::builtin_llm::state::bootstrap(&data_dir, &cfg, &manager).await
                        {
                            crate::builtin_llm::state::BootstrapOutcome::ServerReady {
                                endpoint,
                            } => {
                                tracing::info!(
                                    endpoint = %endpoint,
                                    "builtin llm watchdog: llama-server revived"
                                );
                                pinned_failures = 0;
                                backoff = Duration::from_secs(30);
                            }
                            crate::builtin_llm::state::BootstrapOutcome::ServerAlreadyRunning => {
                                // Someone else (restart API / race) fixed it.
                                pinned_failures = 0;
                                backoff = Duration::from_secs(30);
                            }
                            crate::builtin_llm::state::BootstrapOutcome::Failed(e) => {
                                if cfg.ngl.is_some() {
                                    pinned_failures = pinned_failures.saturating_add(1);
                                    if pinned_failures >= 2 {
                                        tracing::error!(
                                            pinned_ngl = ?cfg.ngl,
                                            failures = pinned_failures,
                                            error = %e,
                                            "builtin llm watchdog: pinned NGL failed repeated starts — \
                                             clearing the pin for respawns in THIS process so the \
                                             auto-sizer can degrade; the systemd config is unchanged \
                                             (remove NEOMIND_BUILTIN_MODEL_NGL to fix it \
                                             permanently)"
                                        );
                                        recovery.degrade();
                                        cfg.ngl = None;
                                        pinned_failures = 0;
                                    }
                                }
                                tracing::warn!(
                                    error = %e,
                                    next_backoff_secs = backoff.as_secs(),
                                    "builtin llm watchdog: respawn failed — backing off"
                                );
                                backoff = std::cmp::min(backoff * 2, Duration::from_secs(300));
                            }
                            // ModelMissing mid-loop: model was uninstalled —
                            // stop attempting, the outer enabled/model checks
                            // handle re-arming.
                            _ => {
                                backoff = Duration::from_secs(30);
                            }
                        }
                        poll = backoff;
                    }
                });
            }

            // Start memory scheduler (temp file cleanup)
            {
                let agents_state = bg_state.agents.clone();
                tokio::spawn(async move {
                    if let Err(e) = agents_state.start_memory_scheduler().await {
                        tracing::warn!(
                            category = "memory",
                            error = %e,
                            "Failed to start memory scheduler"
                        );
                    }
                });
            }

            // Start periodic system context + LLM summarization
            {
                let ctx_state = bg_state.clone();
                tokio::spawn(async move {
                    use neomind_storage::MemoryConfig;

                    // Wait for system to stabilize
                    tokio::time::sleep(Duration::from_secs(30)).await;

                    // Both deadlines start "now", so the first gather and the
                    // first summary run right after stabilization.
                    let mut next_context_at = tokio::time::Instant::now();
                    let mut next_summary_at = tokio::time::Instant::now();

                    tracing::info!(
                        "System context background task started (intervals hot-reload from memory config)"
                    );

                    loop {
                        // Reload the config EVERY iteration so runtime changes
                        // to the intervals take effect on the next tick. The
                        // previous interval()-based timers captured both
                        // intervals once at startup — while a comment inside
                        // the tick claimed reloads worked.
                        let config = MemoryConfig::load();
                        let context_interval =
                            Duration::from_secs(config.system_context_interval_secs.max(60));
                        let summary_interval =
                            Duration::from_secs(config.summary_interval_secs.max(600));

                        tokio::select! {
                            _ = tokio::time::sleep_until(next_context_at) => {
                                next_context_at = tokio::time::Instant::now() + context_interval;
                                let context = crate::server::system_context::gather_system_context(&ctx_state).await;

                                if let Err(e) = ctx_state.agents.system_memory_store
                                    .replace_marker_section("knowledge", "system-context", &context)
                                    .await
                                {
                                    tracing::warn!(error = %e, "Failed to update system context");
                                }
                            }
                            _ = tokio::time::sleep_until(next_summary_at) => {
                                next_summary_at = tokio::time::Instant::now() + summary_interval;

                                let llm_result = async {
                                    let manager = neomind_agent::get_instance_manager().ok()?;
                                    match &config.summary_backend_id {
                                        Some(id) => manager.get_runtime(id).await.ok(),
                                        None => manager.get_active_runtime().await.ok(),
                                    }
                                }.await;

                                let llm = match llm_result {
                                    Some(rt) => rt,
                                    None => {
                                        tracing::debug!("No active LLM runtime, skipping summary");
                                        continue;
                                    }
                                };

                                let is_rknn3 = llm.is_rknn3();
                                let has_active_chat = ctx_state
                                    .agents
                                    .session_manager
                                    .has_active_streaming_sessions()
                                    .await;
                                let has_running_bg_tasks = ctx_state
                                    .agents
                                    .session_manager
                                    .task_manager()
                                    .has_any_running_tasks();
                                let fg_inflight = neomind_agent::llm::FOREGROUND_CHAT_INFLIGHT
                                    .load(std::sync::atomic::Ordering::Relaxed);
                                let fg_idle_ms = neomind_agent::llm::foreground_chat_idle_ms();
                                if let Some(defer_secs) = should_defer_background_summary(
                                    is_rknn3,
                                    has_active_chat,
                                    has_running_bg_tasks,
                                    fg_inflight,
                                    fg_idle_ms,
                                ) {
                                    tracing::info!(
                                        is_rknn3,
                                        has_active_chat,
                                        has_running_bg_tasks,
                                        defer_secs,
                                        "Deferring background system summary while foreground chat or background task is active or cooling down"
                                    );
                                    next_summary_at = tokio::time::Instant::now()
                                        + Duration::from_secs(defer_secs);
                                    continue;
                                }

                                let session_store = ctx_state.agents.session_manager.session_store();
                                let _ = crate::server::system_context::summarize_chat_context(
                                    &session_store,
                                    &llm,
                                    &ctx_state.agents.system_memory_store,
                                ).await;

                                let _ = crate::server::system_context::summarize_agent_context(
                                    &ctx_state.agents.agent_store,
                                    &llm,
                                    &ctx_state.agents.system_memory_store,
                                ).await;
                            }
                        }
                    }
                });
            }

            // Initialize device adapters (MQTT, Webhook, etc.)
            bg_state.init_device_adapters().await;

            tracing::info!(
                elapsed_ms = t_bg.elapsed().as_millis() as u64,
                "Background services init complete"
            );
        });
    }

    // Services phase
    startup.phase_services();

    // Periodic data-dir backup (see neomind_storage::backup). Runs the same
    // create_backup path as POST /api/settings/backup.
    spawn_backup_scheduler(state.data_dir.clone(), state.shutdown_token.clone());

    // Periodic Pillar M outreach digest flush (also flushes on quiet-hours exit).
    spawn_outreach_digest_scheduler(
        state.core.message_manager.clone(),
        state.shutdown_token.clone(),
    );

    // Run with graceful shutdown.
    // `into_make_service_with_connect_info` populates `ConnectInfo<SocketAddr>` for
    // all handlers — required by webhook IP allow/block lists, rate-limit client_id
    // extraction, and per-IP discovery throttling. Without this, Optional
    // `ConnectInfo` extractors silently receive `None` and every IP-based security
    // control degrades to no-op.
    let shutdown_token = state.shutdown_token.clone();
    let ext_runtime_for_shutdown = state.extensions.runtime.clone();
    axum::serve(
        listener,
        app.into_make_service_with_connect_info::<std::net::SocketAddr>(),
    )
    .with_graceful_shutdown(async move {
        tokio::select! {
            _ = crate::shutdown::shutdown_signal_or_test_deadline() => {}
            _ = external_shutdown.cancelled() => {
                tracing::info!("Received external shutdown signal, starting graceful shutdown");
            }
        }
        // Cancel shutdown token and pre-mark isolated extensions as stopping
        // immediately (before axum drains) so systemd group SIGTERM cannot race
        // with ExtensionDeathMonitor and respawn extensions mid-shutdown.
        shutdown_token.cancel();
        ext_runtime_for_shutdown.mark_all_stopping().await;
    })
    .await?;

    // Clean up resources after server shuts down (with bounded timeout)
    crate::shutdown::shutdown_with_timeout(&state_for_cleanup).await;

    tracing::info!("Server shutdown complete");
    Ok(())
}

/// Periodically flushes deferred Pillar M (`im_outreach_gate`) digest notifications
/// and flushes immediately once an active quiet-hours window exits.
fn spawn_outreach_digest_scheduler(
    message_manager: Arc<neomind_messages::MessageManager>,
    shutdown_token: tokio_util::sync::CancellationToken,
) {
    let flush_interval_secs = std::env::var("NEOMIND_IM_DIGEST_FLUSH_INTERVAL_SECS")
        .ok()
        .and_then(|v| v.trim().parse::<u64>().ok())
        .unwrap_or(900)
        .clamp(60, 86_400);
    let flush_interval = std::time::Duration::from_secs(flush_interval_secs);

    tokio::spawn(async move {
        let mut last_flush = tokio::time::Instant::now();
        let mut was_in_quiet_hours = false;

        loop {
            tokio::select! {
                _ = shutdown_token.cancelled() => {
                    tracing::info!(category = "messages", "Outreach digest scheduler shutting down");
                    break;
                }
                _ = tokio::time::sleep(std::time::Duration::from_secs(60)) => {}
            }

            let in_quiet = neomind_messages::im_outreach_sysone::ImOutreachConfig::from_env()
                .quiet_hours
                .is_some_and(|w| w.is_active_now());
            if in_quiet {
                was_in_quiet_hours = true;
                continue;
            }
            let exited_quiet = was_in_quiet_hours;
            was_in_quiet_hours = false;

            if !exited_quiet && last_flush.elapsed() < flush_interval {
                continue;
            }
            let pending = message_manager.pending_digest_count().await;
            if pending == 0 {
                last_flush = tokio::time::Instant::now();
                continue;
            }
            match message_manager.flush_outreach_digest().await {
                Ok(Some((_, report))) => {
                    tracing::info!(
                        category = "messages",
                        pending,
                        attempted = report.attempted,
                        delivered_any = report.delivered_any,
                        exited_quiet,
                        "Flushed deferred IM outreach digest"
                    );
                }
                Ok(None) => {}
                Err(e) => {
                    tracing::warn!(
                        category = "messages",
                        error = %e,
                        "Failed to flush deferred IM outreach digest"
                    );
                }
            }
            last_flush = tokio::time::Instant::now();
        }
    });
}

/// Periodic data-directory backup. The schedule lives in settings.redb
/// (`/api/settings/backup-config`, editable in Settings → Preferences) and
/// is re-read every tick so changes apply within a minute — env vars only
/// seed the default before anything is saved. The first full interval after
/// boot is skipped so a fresh start does not copy databases while services
/// are still warming up.
fn spawn_backup_scheduler(
    data_dir: std::path::PathBuf,
    shutdown_token: tokio_util::sync::CancellationToken,
) {
    tracing::info!(category = "backup", "Periodic backup scheduler started");

    tokio::spawn(async move {
        // Read the schedule off the (blocking) settings store. The settings
        // path derives from the SAME data_dir being backed up — the store
        // path used to be hardcoded "data/settings.redb", so a deployment
        // with NEOMIND_DATA_DIR pointing elsewhere read one directory's
        // config while backing up another (found by the pre-release audit).
        let read_config = move || {
            tokio::task::spawn_blocking(move || {
                use neomind_storage::settings::BackupConfig;
                crate::config::open_settings_store()
                    .ok()
                    .and_then(|s| s.load_backup_config().ok().flatten())
                    .unwrap_or_else(BackupConfig::from_env_or_default)
            })
        };

        let initial = read_config().await.unwrap_or_default();
        // Grace: first backup one full interval after boot, not immediately.
        let mut next_run =
            tokio::time::Instant::now() + std::time::Duration::from_secs(initial.interval_secs);
        let mut last_config = initial;

        loop {
            tokio::select! {
                _ = shutdown_token.cancelled() => {
                    tracing::info!(category = "backup", "Periodic backup scheduler shutting down");
                    break;
                }
                _ = tokio::time::sleep(std::time::Duration::from_secs(60)) => {}
            }

            let config = read_config().await.unwrap_or(last_config.clone());
            if config != last_config {
                // Schedule edit: re-arm the timer off the NEW interval so a
                // shortened interval doesn't wait out the old one.
                next_run = tokio::time::Instant::now()
                    + std::time::Duration::from_secs(config.interval_secs);
                tracing::info!(
                    category = "backup",
                    enabled = config.enabled,
                    interval_secs = config.interval_secs,
                    keep = config.keep,
                    "Backup schedule changed; timer re-armed"
                );
                last_config = config.clone();
            }
            if !config.enabled || tokio::time::Instant::now() < next_run {
                continue;
            }
            next_run =
                tokio::time::Instant::now() + std::time::Duration::from_secs(config.interval_secs);

            let dir = data_dir.clone();
            let keep = config.keep;
            let include_telemetry = config.include_telemetry;
            let result = tokio::task::spawn_blocking(move || {
                match neomind_storage::backup::create_backup_with_options(
                    &dir,
                    env!("CARGO_PKG_VERSION"),
                    neomind_storage::backup::BackupOptions { include_telemetry },
                ) {
                    Ok(manifest) => {
                        let pruned = neomind_storage::backup::prune_backups(&dir, keep);
                        Ok((manifest, pruned))
                    }
                    Err(e) => Err(e),
                }
            })
            .await;
            match result {
                Ok(Ok((manifest, pruned))) => tracing::info!(
                    category = "backup",
                    id = %manifest.id,
                    pruned,
                    "Scheduled backup complete"
                ),
                Ok(Err(e)) => tracing::warn!(
                    category = "backup",
                    error = %e,
                    "Scheduled backup failed"
                ),
                Err(e) => tracing::warn!(
                    category = "backup",
                    error = %e,
                    "Scheduled backup task join error"
                ),
            }
        }
    });
}

/// Start the server with default configuration.
/// This function is designed to be called from Tauri or other embedded contexts.
/// It starts the server in the background and returns immediately.
///
/// Uses port 9375 by default to avoid conflicts with common applications.
/// Binds to 0.0.0.0 to allow LAN access.
/// Port can be configured via config.toml [server] section or NEOMIND_PORT env var.
pub async fn start_server() -> anyhow::Result<()> {
    start_server_with_shutdown(tokio_util::sync::CancellationToken::new()).await
}

/// Start the server with default configuration and an external shutdown trigger.
///
/// Accepts either a [`tokio_util::sync::CancellationToken`] or a [`ShutdownHandle`].
/// Cancelling the trigger drains Axum gracefully and runs full resource cleanup
/// (flushing telemetry, stopping extensions, DataPush, IM bridges, device adapters,
/// and `llama-server`).
pub async fn start_server_with_shutdown(
    external_shutdown: impl Into<ShutdownHandle>,
) -> anyhow::Result<()> {
    // rustls 0.23 (via reqwest's rustls-tls-...-no-provider build) does NOT
    // auto-select a process-level CryptoProvider. Install ring before any TLS
    // use (MQTT adapter, HTTPS LLM calls) or the first TLS op panics:
    // "Could not automatically determine the process-level CryptoProvider".
    let _ = rustls::crypto::ring::default_provider().install_default();
    let (host, port) = crate::config::get_server_config();
    let bind: SocketAddr = format!("{}:{}", host, port).parse()?;
    run_with_shutdown(bind, external_shutdown.into().into_token()).await
}

// ============================================================================
// TLS reverse proxy (secure-context enablement for LAN deployments)
// ============================================================================

/// In-process TLS front: accepts rustls connections on `bind`, forwards them
/// byte-for-byte to the plaintext listener at `target`. Same
/// TCP_NODELAY-on-listener trick as the main listener — WS push latency
/// depends on it.
async fn run_tls_proxy(
    cert_pem: &str,
    key_pem: &str,
    bind: SocketAddr,
    target: &str,
    shutdown_token: tokio_util::sync::CancellationToken,
) -> anyhow::Result<()> {
    let certs: Vec<rustls::pki_types::CertificateDer<'static>> = {
        let f = std::fs::File::open(cert_pem)?;
        let mut r = std::io::BufReader::new(f);
        rustls_pemfile::certs(&mut r).collect::<Result<_, _>>()?
    };
    let key = {
        let f = std::fs::File::open(key_pem)?;
        let mut r = std::io::BufReader::new(f);
        rustls_pemfile::private_key(&mut r)?
            .ok_or_else(|| anyhow::anyhow!("no private key in {key_pem}"))?
    };
    let config = rustls::ServerConfig::builder()
        .with_no_client_auth()
        .with_single_cert(certs, key)?;
    let acceptor = tokio_rustls::TlsAcceptor::from(std::sync::Arc::new(config));

    let addr = bind;
    let socket = socket2::Socket::new(
        socket2::Domain::for_address(addr),
        socket2::Type::STREAM,
        Some(socket2::Protocol::TCP),
    )?;
    socket.set_reuse_address(true)?;
    socket.set_nodelay(true)?;
    socket.bind(&addr.into())?;
    socket.listen(1024)?;
    // std/socket2 sockets are blocking by default; tokio requires a
    // non-blocking fd or registration panics INSIDE the spawned task —
    // the server keeps running, the proxy dies silently with no log. Same
    // bug as the main listener (fixed there in a474ef03); this second
    // call site was missed and left the whole TLS front non-functional.
    socket.set_nonblocking(true)?;
    let listener = tokio::net::TcpListener::from_std(socket.into())?;

    tracing::info!(listen = %addr, %target, "TLS proxy listening (secure-context front)");
    loop {
        let (stream, _peer) = tokio::select! {
            _ = shutdown_token.cancelled() => {
                tracing::info!(listen = %addr, "TLS proxy shutting down");
                return Ok(());
            }
            res = listener.accept() => res?,
        };
        let _ = stream.set_nodelay(true);
        let acceptor = acceptor.clone();
        let target = target.to_string();
        tokio::spawn(async move {
            let tls = match acceptor.accept(stream).await {
                Ok(t) => t,
                Err(_) => return,
            };
            let mut upstream = match tokio::net::TcpStream::connect(&target).await {
                Ok(u) => u,
                Err(_) => return,
            };
            let _ = upstream.set_nodelay(true);
            let mut tls = tls;
            let _ = tokio::io::copy_bidirectional(&mut tls, &mut upstream).await;
        });
    }
}

/// Return `Some(defer_secs)` when periodic background system summarization
/// should defer to protect foreground chat latency and single-slot KV caches.
pub(crate) fn should_defer_background_summary(
    is_rknn3: bool,
    has_active_chat: bool,
    has_running_bg_tasks: bool,
    fg_inflight: usize,
    fg_idle_ms: u64,
) -> Option<u64> {
    let cooldown_ms: u64 = if is_rknn3 { 90_000 } else { 60_000 };
    let busy =
        has_active_chat || has_running_bg_tasks || fg_inflight > 0 || fg_idle_ms < cooldown_ms;
    if busy {
        Some(if is_rknn3 { 90 } else { 60 })
    } else {
        None
    }
}

fn is_long_running_http_route(path: &str) -> bool {
    if matches!(
        path,
        "/api/extensions/upload/file"
            | "/api/extensions/market/install"
            | "/api/frontend-components/market/install"
            | "/api/builtin-llm/upload-model"
            | "/api/builtin-llm/import-local"
            | "/api/builtin-llm/restart"
            | "/api/builtin-llm/stop"
            | "/api/builtin-llm/runtime/revert"
            | "/api/llm/generate"
            | "/api/settings/backup"
            | "/api/chat"
            | "/api/agents/test-preview"
            | "/api/events/ws"
    ) {
        return true;
    }
    let segs: Vec<&str> = path.split('/').collect();
    match segs.as_slice() {
        ["", "api", "extensions", id, "command" | "invoke" | "stream"] => !id.is_empty(),
        [
            "",
            "api",
            "agents",
            id,
            "execute" | "invoke" | "test" | "dry-run",
        ] => !id.is_empty(),
        ["", "api", "sessions", id, "compact" | "chat"] => !id.is_empty(),
        ["", "api", "dashboards", id, "snapshot"] => !id.is_empty(),
        ["", "api", "share", token, "snapshot"] => !token.is_empty(),
        _ => false,
    }
}

async fn selective_request_timeout(
    req: axum::extract::Request,
    next: axum::middleware::Next,
) -> Result<axum::response::Response, StatusCode> {
    if is_long_running_http_route(req.uri().path()) {
        return Ok(next.run(req).await);
    }
    match tokio::time::timeout(Duration::from_secs(120), next.run(req)).await {
        Ok(resp) => Ok(resp),
        Err(_) => Err(StatusCode::REQUEST_TIMEOUT),
    }
}

#[cfg(test)]
mod server_tests {
    use super::*;

    #[test]
    fn tls_proxy_matches_http_bind_ip() {
        let loopback: SocketAddr = "127.0.0.1:9375".parse().unwrap();
        assert_eq!(
            tls_proxy_bind_addr(loopback, 9376),
            "127.0.0.1:9376".parse::<SocketAddr>().unwrap()
        );
        assert_eq!(
            tls_proxy_target_addr(loopback),
            "127.0.0.1:9375".parse::<SocketAddr>().unwrap()
        );

        let all_v4: SocketAddr = "0.0.0.0:9375".parse().unwrap();
        assert_eq!(
            tls_proxy_bind_addr(all_v4, 9376),
            "0.0.0.0:9376".parse::<SocketAddr>().unwrap()
        );
        assert_eq!(
            tls_proxy_target_addr(all_v4),
            "127.0.0.1:9375".parse::<SocketAddr>().unwrap()
        );

        let v6_loopback: SocketAddr = "[::1]:9375".parse().unwrap();
        assert_eq!(
            tls_proxy_bind_addr(v6_loopback, 9376),
            "[::1]:9376".parse::<SocketAddr>().unwrap()
        );
        assert_eq!(
            tls_proxy_target_addr(v6_loopback),
            "[::1]:9375".parse::<SocketAddr>().unwrap()
        );

        let all_v6: SocketAddr = "[::]:9375".parse().unwrap();
        assert_eq!(
            tls_proxy_bind_addr(all_v6, 9376),
            "[::]:9376".parse::<SocketAddr>().unwrap()
        );
        assert_eq!(
            tls_proxy_target_addr(all_v6),
            "[::1]:9375".parse::<SocketAddr>().unwrap()
        );
    }

    #[test]
    fn shutdown_handle_triggers_underlying_token() {
        let handle = new_shutdown_handle();
        let token = handle.token();
        assert!(!handle.is_triggered());
        assert!(!token.is_cancelled());
        handle.trigger();
        assert!(handle.is_triggered());
        assert!(token.is_cancelled());
    }

    #[test]
    fn background_summary_defers_for_active_chat_bg_tasks_and_single_slot_cooldown() {
        // Boot-time idle before any chat runs.
        assert_eq!(
            should_defer_background_summary(false, false, false, 0, u64::MAX),
            None
        );
        assert_eq!(
            should_defer_background_summary(true, false, false, 0, u64::MAX),
            None
        );
        // Tool execution pause between LLM rounds (`fg_inflight == 0`, session still streaming).
        assert_eq!(
            should_defer_background_summary(false, true, false, 0, 120_000),
            Some(60)
        );
        // Active background shell subprocess (prevents evicting 8k session KV prefix).
        assert_eq!(
            should_defer_background_summary(false, false, true, 0, 120_000),
            Some(60)
        );
        // Foreground LLM HTTP stream inflight.
        assert_eq!(
            should_defer_background_summary(false, false, false, 1, 0),
            Some(60)
        );
        // Single-slot llama.cpp 60s cooldown vs RKNN3 90s cooldown.
        assert_eq!(
            should_defer_background_summary(false, false, false, 0, 45_000),
            Some(60)
        );
        assert_eq!(
            should_defer_background_summary(false, false, false, 0, 60_000),
            None
        );
        assert_eq!(
            should_defer_background_summary(true, false, false, 0, 75_000),
            Some(90)
        );
        assert_eq!(
            should_defer_background_summary(true, false, false, 0, 90_000),
            None
        );
    }

    #[test]
    fn selective_request_timeout_exempts_large_uploads_and_long_routes() {
        assert!(is_long_running_http_route("/api/builtin-llm/upload-model"));
        assert!(is_long_running_http_route("/api/builtin-llm/import-local"));
        assert!(is_long_running_http_route("/api/builtin-llm/restart"));
        assert!(is_long_running_http_route("/api/builtin-llm/stop"));
        assert!(is_long_running_http_route("/api/extensions/upload/file"));
        assert!(is_long_running_http_route("/api/extensions/market/install"));
        assert!(is_long_running_http_route(
            "/api/extensions/yolo-video/command"
        ));
        assert!(is_long_running_http_route(
            "/api/extensions/yolo-video/invoke"
        ));
        assert!(is_long_running_http_route(
            "/api/extensions/yolo-video/stream"
        ));
        assert!(!is_long_running_http_route(
            "/api/extensions/yolo-video/assets/js/stream"
        ));
        assert!(is_long_running_http_route("/api/agents/a1/dry-run"));
        assert!(is_long_running_http_route("/api/agents/test-preview"));
        assert!(is_long_running_http_route("/api/settings/backup"));
        assert!(is_long_running_http_route("/api/sessions/abc/compact"));
        assert!(is_long_running_http_route("/api/sessions/abc/chat"));
        assert!(is_long_running_http_route("/api/dashboards/d1/snapshot"));
        assert!(is_long_running_http_route("/api/share/tok1/snapshot"));
        assert!(is_long_running_http_route("/api/chat"));
        assert!(!is_long_running_http_route("/api/devices"));
        assert!(!is_long_running_http_route("/api/health/ready"));
    }

    #[test]
    fn auto_tls_certs_generate_and_reuse_in_temp_dir() {
        let tmp = tempfile::tempdir().unwrap();
        let (cert1, key1) = ensure_auto_tls_certs(tmp.path()).unwrap();
        assert!(std::path::Path::new(&cert1).is_file());
        assert!(std::path::Path::new(&key1).is_file());

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&key1).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600, "private key must be 0600, got {:o}", mode);
        }

        let certs: Vec<_> = {
            let f = std::fs::File::open(&cert1).unwrap();
            let mut r = std::io::BufReader::new(f);
            rustls_pemfile::certs(&mut r)
                .collect::<Result<_, _>>()
                .unwrap()
        };
        assert_eq!(certs.len(), 1);
        let key = {
            let f = std::fs::File::open(&key1).unwrap();
            let mut r = std::io::BufReader::new(f);
            rustls_pemfile::private_key(&mut r).unwrap()
        };
        assert!(key.is_some());

        let mtime1 = std::fs::metadata(&cert1).unwrap().modified().unwrap();
        let (cert2, key2) = ensure_auto_tls_certs(tmp.path()).unwrap();
        let mtime2 = std::fs::metadata(&cert2).unwrap().modified().unwrap();
        assert_eq!(cert1, cert2);
        assert_eq!(key1, key2);
        assert_eq!(mtime1, mtime2, "identical SANs must reuse existing cert");
    }
}

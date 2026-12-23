//! `runner` — split from the former main.rs monolith.

use super::*;

use std::path::Path;

use std::sync::Arc;

use serde_json::json;

use tracing::{debug, error, info, trace, warn};

use neomind_extension_sdk::{
    BatchResult, ErrorKind, ExtensionDescriptor, ExtensionStats, IpcFrame, IpcMessage, IpcResponse,
};

use dylib_validation::validate_library;

use ipc_routing::{
    complete_pending_request, create_control_channel, create_event_channel, is_shutdown_requested,
    shutdown_notify, start_stdin_reader, write_ipc_frame,
};

const RUNNER_MAX_CONCURRENT_RPCS: usize = 32;
const RUNNER_SESSION_QUEUE_CAP: usize = 64;
const RUNNER_SESSION_IDLE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(1800);
static NEXT_SESSION_WORKER_ID: std::sync::atomic::AtomicU64 =
    std::sync::atomic::AtomicU64::new(1);

/// Extract request_id from an `IpcResponse` (used when replacing oversized frames with errors).
fn response_request_id(resp: &IpcResponse) -> Option<u64> {
    resp.request_id()
}

/// Send a serialized `IpcResponse` frame over the shared private IPC channel.
/// If the encoded frame exceeds `max_ipc_message_size()`, sends a compact
/// `IpcResponse::Error` carrying the same `request_id` instead of writing a
/// frame the host will silently drain (which would hang for 300s and kill the runner).
fn send_ipc_response(response: IpcResponse) {
    debug!(response_type = ?std::mem::discriminant(&response), "Sending IPC response");
    let req_id = response_request_id(&response);
    let payload = match response.to_bytes() {
        Ok(p) => p,
        Err(e) => {
            error!(error = %e, "Failed to serialize response");
            return;
        }
    };
    let max_size = ipc_routing::max_ipc_message_size();
    if payload.len() > max_size {
        warn!(
            len = payload.len(),
            max = max_size,
            request_id = ?req_id,
            "IPC response exceeds max frame size; sending compact error instead"
        );
        if let Some(id) = req_id {
            let err_resp = IpcResponse::Error {
                request_id: id,
                error: format!(
                    "Extension response too large ({} bytes > max {} bytes)",
                    payload.len(),
                    max_size
                ),
                kind: ErrorKind::Internal,
            };
            if let Ok(err_payload) = err_resp.to_bytes() {
                let _ = write_ipc_frame(&IpcFrame::new(err_payload).encode());
            }
        }
        return;
    }
    let frame = IpcFrame::new(payload);
    let bytes = frame.encode();
    if let Err(e) = write_ipc_frame(&bytes) {
        error!(error = %e, "Failed to write IPC response");
    }
}

/// Send a raw already-framed segmented response over the shared private IPC channel.
/// Returns `Err` if the frame exceeds `max_ipc_message_size()` so the caller can
/// emit a compact `IpcResponse::Error` with the matching `request_id`.
fn send_raw_ipc_frame(bytes: &[u8]) -> Result<(), String> {
    let max_size = ipc_routing::max_ipc_message_size();
    if bytes.len() > max_size.saturating_add(4) {
        return Err(format!(
            "Raw IPC response frame too large ({} bytes > max {} bytes)",
            bytes.len(),
            max_size
        ));
    }
    write_ipc_frame(bytes).map_err(|e| format!("Failed to write raw IPC frame: {e}"))
}

impl Runner {
    /// Load extension and create runner
    pub(crate) async fn load(extension_path: &Path) -> Result<Self, String> {
        debug!("Runner::load called");
        // WASM extensions were removed 2026-10 (zero usage across every
        // deployment, 37-package wasmtime dependency, recurring audit
        // breakage) — reject the artifact loudly instead of failing later
        // in the loader.
        let is_wasm = extension_path
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| e.eq_ignore_ascii_case("wasm"))
            .unwrap_or(false);
        if is_wasm {
            return Err(
                "WASM extensions are no longer supported — build a native cdylib extension (`neomind extension create`)"
                    .to_string(),
            );
        }
        let (extension, descriptor) = Self::load_native(extension_path).await?;

        debug!(
            commands_count = descriptor.commands.len(),
            "Extension loaded"
        );

        debug!(
            extension_id = %descriptor.metadata.id,
            name = %descriptor.metadata.name,
            version = %descriptor.metadata.version,
            commands_count = descriptor.commands.len(),
            metrics_count = descriptor.metrics.len(),
            "Extension loaded successfully"
        );

        // Install the capability bridge: the native bridge forwards host
        // capability calls over the shared sync IPC client.
        let ipc_client = Arc::new(SyncIpcClient::new());
        extension.install_capability_bridge(ipc_client);

        Ok(Self {
            extension: Some(Arc::new(extension)),
            descriptor: Arc::new(tokio::sync::RwLock::new(descriptor)),
            session_queues: Arc::new(dashmap::DashMap::new()),
            concurrency_limit: Arc::new(tokio::sync::Semaphore::new(RUNNER_MAX_CONCURRENT_RPCS)),
            running: true,
        })
    }

    /// Load a native extension and return its descriptor
    pub(crate) async fn load_native(
        extension_path: &Path,
    ) -> Result<(NativeExtensionBridge, ExtensionDescriptor), String> {
        debug!("load_native called");

        // Pre-load validation: check dylib headers before loading
        // This catches issues like incorrect LC_ID_DYLIB on macOS
        if let Err(e) = validate_library(extension_path) {
            error!(
                path = %extension_path.display(),
                error = %e,
                "Library validation failed - this extension may crash on other machines"
            );
            return Err(format!(
                "Library validation failed: {}. The extension may have been built incorrectly. \
                 On macOS, ensure LC_ID_DYLIB is set to '@rpath/extension.dylib' using: \
                 install_name_tool -id '@rpath/extension.dylib' extension.dylib",
                e
            ));
        }

        // Use catch_unwind to catch panics during library loading
        // This prevents the runner process from crashing abruptly
        let path = extension_path.to_path_buf();
        let load_result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            NativeExtensionBridge::load(&path)
        }));

        match load_result {
            Ok(Ok((bridge, descriptor))) => {
                info!(
                    "Descriptor created: id='{}', commands={}, metrics={}",
                    descriptor.metadata.id,
                    descriptor.commands.len(),
                    descriptor.metrics.len()
                );
                Ok((bridge, descriptor))
            }
            Ok(Err(e)) => {
                // Extension returned an error (not a panic)
                Err(e)
            }
            Err(panic_payload) => {
                // Library loading panicked - extract panic message
                let panic_msg = if let Some(s) = panic_payload.downcast_ref::<&str>() {
                    s.to_string()
                } else if let Some(s) = panic_payload.downcast_ref::<String>() {
                    s.clone()
                } else {
                    "Unknown panic during library loading".to_string()
                };
                error!(
                    path = %extension_path.display(),
                    panic = %panic_msg,
                    "Native library loading panicked - extension is likely corrupted or incompatible"
                );
                Err(format!(
                    "Library loading panicked: {}. The extension binary may be corrupted, \
                     incompatible with this platform, or built with incorrect settings.",
                    panic_msg
                ))
            }
        }
    }

    /// Run the main loop
    pub(crate) async fn run(&mut self) {
        debug!("Starting IPC message loop");

        // Note: We no longer send Ready here - we wait for Init message first
        // This ensures proper handshake sequence: host sends Init, we respond with Ready

        debug!("Waiting for Init message from host");

        // Create dedicated control and event channels BEFORE starting stdin reader
        // to prevent startup race conditions and ensure event floods never drop RPCs.
        let mut control_rx = create_control_channel();
        let mut event_rx = create_event_channel();

        // Start stdin reader thread (reads all stdin messages and routes them)
        let _stdin_reader_handle = start_stdin_reader();

        // Spawn dedicated ordered EventPush consumer task so events never block control RPCs.
        let ext_for_events = self.extension.clone();
        tokio::spawn(async move {
            while let Some(message) = event_rx.recv().await {
                if let IpcMessage::EventPush {
                    event_type,
                    payload,
                    timestamp: _,
                } = message
                {
                    if let Some(ref ext) = ext_for_events {
                        if let Err(e) = ext.handle_event(&event_type, &payload).await {
                            error!(
                                event_type = %event_type,
                                error = %e,
                                "Failed to handle event in extension"
                            );
                        }
                    } else {
                        neomind_extension_sdk::capabilities::event::call_event_handler(
                            &event_type,
                            &payload,
                        );
                    }
                }
            }
        });

        // Start push-output stdout writer thread (drains buffer → IPC stdout)
        let _ = push_buffer();
        std::thread::Builder::new()
            .name("push-stdout-writer".into())
            .spawn(push_stdout_writer_thread)
            .expect("Failed to spawn push stdout writer thread");
        debug!("Push stdout writer thread started");
        debug!("Stdin reader thread started");

        #[cfg(unix)]
        let mut sigterm =
            tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()).ok();

        while self.running {
            let shutdown_fut = shutdown_notify().notified();
            tokio::pin!(shutdown_fut);
            shutdown_fut.as_mut().enable();
            if is_shutdown_requested() {
                debug!("Shutdown already requested, exiting main loop");
                self.running = false;
                break;
            }

            #[cfg(unix)]
            {
                tokio::select! {
                    msg = control_rx.recv() => {
                        match msg {
                            Some(message) => {
                                self.dispatch_control_message(message).await;
                            }
                            None => {
                                debug!("IPC control channel closed, exiting main loop");
                                self.running = false;
                                break;
                            }
                        }
                    }
                    _ = &mut shutdown_fut => {
                        debug!("Shutdown notified (stdin EOF or fatal error), exiting main loop");
                        self.running = false;
                        break;
                    }
                    _ = tokio::signal::ctrl_c() => {
                        debug!("Received SIGINT/Ctrl-C, exiting main loop");
                        self.running = false;
                        break;
                    }
                    _ = async {
                        if let Some(ref mut s) = sigterm {
                            s.recv().await;
                        } else {
                            std::future::pending::<()>().await;
                        }
                    } => {
                        debug!("Received SIGTERM, exiting main loop");
                        self.running = false;
                        break;
                    }
                    _ = tokio::time::sleep(tokio::time::Duration::from_secs(30)) => {
                        trace!("Extension runner keepalive");
                    }
                }
            }

            #[cfg(not(unix))]
            {
                tokio::select! {
                    msg = control_rx.recv() => {
                        match msg {
                            Some(message) => {
                                self.dispatch_control_message(message).await;
                            }
                            None => {
                                debug!("IPC control channel closed, exiting main loop");
                                self.running = false;
                                break;
                            }
                        }
                    }
                    _ = &mut shutdown_fut => {
                        debug!("Shutdown notified (stdin EOF or fatal error), exiting main loop");
                        self.running = false;
                        break;
                    }
                    _ = tokio::signal::ctrl_c() => {
                        debug!("Received Ctrl-C, exiting main loop");
                        self.running = false;
                        break;
                    }
                    _ = tokio::time::sleep(tokio::time::Duration::from_secs(30)) => {
                        trace!("Extension runner keepalive");
                    }
                }
            }
        }

        debug!("Extension runner shutting down");
    }

    /// Dispatch a control RPC: `Init`, `Shutdown`, and `Ping` run inline for
    /// immediate liveness/lifecycle semantics; all other RPCs spawn concurrently
    /// under `concurrency_limit`, with per-`session_id` locks keeping stateful
    /// stream chunks strictly ordered.
    async fn dispatch_control_message(&mut self, message: IpcMessage) {
        match message {
            IpcMessage::Init { config } => {
                debug!("Received Init message from host with config");
                let ext = self.extension.clone();
                let res = match ext {
                    Some(e) => e.configure(&config).await,
                    None => Err("No native extension loaded".to_string()),
                };
                if let Err(error) = res {
                    send_ipc_response(IpcResponse::Error {
                        request_id: 0,
                        error,
                        kind: ErrorKind::Internal,
                    });
                    return;
                }
                let descriptor = self.descriptor.read().await.clone();
                send_ipc_response(IpcResponse::Ready { descriptor });
            }

            IpcMessage::Shutdown => {
                debug!("Received shutdown command");
                send_ipc_response(IpcResponse::ShutdownAck);
                self.running = false;
            }

            IpcMessage::Ping {
                request_id,
                timestamp,
            } => {
                // Always respond inline so slow commands never trigger false hang kills.
                send_ipc_response(IpcResponse::Pong {
                    request_id,
                    timestamp,
                });
            }

            IpcMessage::CapabilityResult {
                request_id,
                result,
                error,
            } => {
                complete_pending_request(
                    request_id,
                    IpcResponse::CapabilityResult {
                        request_id,
                        result,
                        error,
                    },
                );
            }

            IpcMessage::GetMetadata { request_id } => {
                // Reads RwLock only — never queue behind slow data-plane commands.
                let metadata = self.descriptor.read().await.metadata.clone();
                send_ipc_response(IpcResponse::Metadata {
                    request_id,
                    metadata,
                });
            }

            IpcMessage::InitStreamSession {
                request_id,
                ref session_id,
                ..
            } => {
                let sid = session_id.clone();
                if let Some(existing) = self.session_queues.get(&sid) {
                    if existing.value().1.try_send(message).is_err() {
                        send_ipc_response(IpcResponse::StreamSessionInit {
                            request_id,
                            session_id: sid,
                            success: false,
                            error: Some("Session queue full or closed".to_string()),
                        });
                    }
                    return;
                }
                let (tx, mut rx) =
                    tokio::sync::mpsc::channel::<IpcMessage>(RUNNER_SESSION_QUEUE_CAP);
                let worker_id =
                    NEXT_SESSION_WORKER_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                self.session_queues
                    .insert(sid.clone(), (worker_id, tx.clone()));
                let queues = self.session_queues.clone();
                let ext = self.extension.clone();
                let descriptor_lock = self.descriptor.clone();
                let permits = self.concurrency_limit.clone();
                let worker_sid = sid.clone();
                tokio::spawn(async move {
                    let mut push_active = false;
                    let mut idle_expired = false;
                    loop {
                        let next_msg = if push_active {
                            Ok(rx.recv().await)
                        } else {
                            tokio::time::timeout(RUNNER_SESSION_IDLE_TIMEOUT, rx.recv()).await
                        };
                        match next_msg {
                            Ok(Some(msg)) => {
                                let is_close = matches!(msg, IpcMessage::CloseStreamSession { .. });
                                let is_stop_push = matches!(msg, IpcMessage::StopPush { .. });
                                let init_failed = match msg {
                                    IpcMessage::InitStreamSession {
                                        request_id: req_id,
                                        session_id,
                                        config,
                                        ..
                                    } => {
                                        let _permit = permits.clone().acquire_owned().await;
                                        let res = match ext.as_ref() {
                                            Some(e) => e.init_session(&session_id, config).await,
                                            None => Err("No native extension loaded".to_string()),
                                        };
                                        match res {
                                            Ok(()) => {
                                                send_ipc_response(
                                                    IpcResponse::StreamSessionInit {
                                                        request_id: req_id,
                                                        session_id,
                                                        success: true,
                                                        error: None,
                                                    },
                                                );
                                                false
                                            }
                                            Err(e) => {
                                                send_ipc_response(
                                                    IpcResponse::StreamSessionInit {
                                                        request_id: req_id,
                                                        session_id,
                                                        success: false,
                                                        error: Some(e),
                                                    },
                                                );
                                                true
                                            }
                                        }
                                    }
                                    IpcMessage::StartPush {
                                        request_id: req_id,
                                        session_id,
                                    } => {
                                        let _permit = permits.clone().acquire_owned().await;
                                        let res = match ext.as_ref() {
                                            Some(e) => e.start_push(&session_id).await,
                                            None => Err("No native extension loaded".to_string()),
                                        };
                                        // Only disable idle timeout after a successful start_push.
                                        if res.is_ok() {
                                            push_active = true;
                                        }
                                        send_ipc_response(Self::build_start_push_response(
                                            req_id, session_id, res,
                                        ));
                                        false
                                    }
                                    other if is_close || is_stop_push => {
                                        // Control messages on a session must never starve behind
                                        // data-plane permits held by unrelated slow commands.
                                        Self::handle_spawned_rpc(
                                            ext.clone(),
                                            descriptor_lock.clone(),
                                            other,
                                        )
                                        .await;
                                        if is_stop_push {
                                            push_active = false;
                                        }
                                        false
                                    }
                                    other => {
                                        let _permit = permits.clone().acquire_owned().await;
                                        Self::handle_spawned_rpc(
                                            ext.clone(),
                                            descriptor_lock.clone(),
                                            other,
                                        )
                                        .await;
                                        false
                                    }
                                };
                                if init_failed || is_close {
                                    break;
                                }
                            }
                            Ok(None) => {
                                break;
                            }
                            Err(_) => {
                                idle_expired = true;
                                break;
                            }
                        }
                    }

                    // Remove ONLY this worker's entry, then close and drain any messages
                    // enqueued concurrently before `remove_if` completed so no RPC hangs.
                    queues.remove_if(&worker_sid, |_, (id, _)| *id == worker_id);
                    rx.close();
                    if idle_expired
                        && let Some(ref e) = ext
                    {
                        let _ = e.close_session(&worker_sid).await;
                    }
                    while let Ok(leftover) = rx.try_recv() {
                        match leftover {
                            IpcMessage::CloseStreamSession { .. }
                            | IpcMessage::StopPush { .. } => {
                                Self::handle_spawned_rpc(
                                    ext.clone(),
                                    descriptor_lock.clone(),
                                    leftover,
                                )
                                .await;
                            }
                            IpcMessage::InitStreamSession {
                                request_id,
                                session_id,
                                ..
                            } => {
                                send_ipc_response(IpcResponse::StreamSessionInit {
                                    request_id,
                                    session_id,
                                    success: false,
                                    error: Some("Session worker exited".to_string()),
                                });
                            }
                            IpcMessage::StartPush {
                                request_id,
                                session_id,
                            } => {
                                send_ipc_response(Self::build_start_push_response(
                                    request_id,
                                    session_id,
                                    Err(format!("Stream session '{worker_sid}' closed")),
                                ));
                            }
                            IpcMessage::ProcessStreamChunk { request_id, .. } => {
                                send_ipc_response(IpcResponse::Error {
                                    request_id,
                                    error: format!("Stream session '{worker_sid}' closed"),
                                    kind: ErrorKind::NotFound,
                                });
                            }
                            _ => {}
                        }
                    }
                });
                let _ = tx.try_send(message);
                drop(tx);
            }

            IpcMessage::ProcessStreamChunk {
                request_id,
                ref session_id,
                ..
            } => {
                // Do NOT create a new queue for unknown/already-closed sessions (prevents leaks).
                if let Some(entry) = self.session_queues.get(session_id) {
                    if let Err(e) = entry.value().1.try_send(message) {
                        send_ipc_response(IpcResponse::Error {
                            request_id,
                            error: format!("Stream session queue backpressure: {e}"),
                            kind: ErrorKind::ExecutionFailed,
                        });
                    }
                } else {
                    send_ipc_response(IpcResponse::Error {
                        request_id,
                        error: format!("Stream session '{session_id}' not found or closed"),
                        kind: ErrorKind::NotFound,
                    });
                }
            }

            IpcMessage::StartPush {
                request_id,
                ref session_id,
            }
            | IpcMessage::StopPush {
                request_id,
                ref session_id,
            } => {
                let is_stop = matches!(message, IpcMessage::StopPush { .. });
                if let Some(entry) = self.session_queues.get(session_id) {
                    if is_stop {
                        let tx = entry.value().1.clone();
                        drop(entry);
                        self.enqueue_session_control_msg(tx, message);
                    } else {
                        let sid = session_id.clone();
                        if let Err(e) = entry.value().1.try_send(message) {
                            send_ipc_response(Self::build_start_push_response(
                                request_id,
                                sid,
                                Err(format!("Stream session queue backpressure: {e}")),
                            ));
                        }
                    }
                } else {
                    let ext = self.extension.clone();
                    let descriptor_lock = self.descriptor.clone();
                    let permits = self.concurrency_limit.clone();
                    tokio::spawn(async move {
                        let _permit = if is_stop {
                            None
                        } else {
                            Some(permits.acquire_owned().await)
                        };
                        Self::handle_spawned_rpc(ext, descriptor_lock, message).await;
                    });
                }
            }

            IpcMessage::CloseStreamSession { ref session_id, .. } => {
                if let Some((_, (_, tx))) = self.session_queues.remove(session_id) {
                    self.enqueue_session_control_msg(tx, message);
                } else {
                    let ext = self.extension.clone();
                    let descriptor_lock = self.descriptor.clone();
                    tokio::spawn(async move {
                        Self::handle_spawned_rpc(ext, descriptor_lock, message).await;
                    });
                }
            }

            // Control/lifecycle RPCs bypass the data-plane semaphore so 32 slow
            // commands can never starve health checks, stats, descriptors, or config updates.
            other @ (IpcMessage::HealthCheck { .. }
            | IpcMessage::GetStats { .. }
            | IpcMessage::GetDescriptor { .. }
            | IpcMessage::GetEventSubscriptions { .. }
            | IpcMessage::ConfigUpdate { .. }) => {
                let ext = self.extension.clone();
                let descriptor_lock = self.descriptor.clone();
                tokio::spawn(async move {
                    Self::handle_spawned_rpc(ext, descriptor_lock, other).await;
                });
            }

            other => {
                let ext = self.extension.clone();
                let descriptor_lock = self.descriptor.clone();
                let permits = self.concurrency_limit.clone();
                tokio::spawn(async move {
                    let _permit = permits.acquire_owned().await;
                    Self::handle_spawned_rpc(ext, descriptor_lock, other).await;
                });
            }
        }
    }

    fn build_start_push_response(
        request_id: u64,
        session_id: String,
        result: Result<(), String>,
    ) -> IpcResponse {
        match result {
            Ok(()) => IpcResponse::PushStarted {
                request_id,
                session_id,
                success: true,
                error: None,
            },
            Err(e) => IpcResponse::PushStarted {
                request_id,
                session_id,
                success: false,
                error: Some(e),
            },
        }
    }

    /// Enqueue a session control message (`StopPush` / `CloseStreamSession`)
    /// synchronously first to preserve FIFO ordering, falling back to async send
    /// when full or direct execution if the worker already exited.
    fn enqueue_session_control_msg(
        &self,
        tx: tokio::sync::mpsc::Sender<IpcMessage>,
        message: IpcMessage,
    ) {
        match tx.try_send(message) {
            Ok(()) => {}
            Err(tokio::sync::mpsc::error::TrySendError::Full(msg)) => {
                let ext = self.extension.clone();
                let descriptor_lock = self.descriptor.clone();
                tokio::spawn(async move {
                    if let Err(tokio::sync::mpsc::error::SendError(msg)) = tx.send(msg).await {
                        Self::handle_spawned_rpc(ext, descriptor_lock, msg).await;
                    }
                });
            }
            Err(tokio::sync::mpsc::error::TrySendError::Closed(msg)) => {
                let ext = self.extension.clone();
                let descriptor_lock = self.descriptor.clone();
                tokio::spawn(async move {
                    Self::handle_spawned_rpc(ext, descriptor_lock, msg).await;
                });
            }
        }
    }

    async fn handle_spawned_rpc(
        extension: Option<Arc<NativeExtensionBridge>>,
        descriptor_lock: Arc<tokio::sync::RwLock<ExtensionDescriptor>>,
        message: IpcMessage,
    ) {
        match message {
            IpcMessage::ExecuteCommand {
                command,
                args,
                request_id,
            } => {
                let result = match extension.as_ref() {
                    Some(ext) => ext.execute_command(&command, &args).await,
                    None => Err("No native extension loaded".to_string()),
                };
                match result {
                    Ok(data) => send_ipc_response(IpcResponse::Success { request_id, data }),
                    Err(error) => send_ipc_response(IpcResponse::Error {
                        request_id,
                        error,
                        kind: ErrorKind::ExecutionFailed,
                    }),
                }
            }

            IpcMessage::ExecuteBatch {
                commands,
                request_id,
            } => {
                let start = std::time::Instant::now();
                let mut results = Vec::with_capacity(commands.len());
                for cmd in &commands {
                    let cmd_start = std::time::Instant::now();
                    let result = match extension.as_ref() {
                        Some(ext) => ext.execute_command(&cmd.command, &cmd.args).await,
                        None => Err("No native extension loaded".to_string()),
                    };
                    results.push(BatchResult {
                        command: cmd.command.clone(),
                        success: result.is_ok(),
                        data: result.as_ref().ok().cloned(),
                        error: result.as_ref().err().map(|e| e.to_string()),
                        elapsed_ms: cmd_start.elapsed().as_millis() as f64,
                    });
                }
                send_ipc_response(IpcResponse::BatchResults {
                    request_id,
                    results,
                    total_elapsed_ms: start.elapsed().as_millis() as f64,
                });
            }

            IpcMessage::ProduceMetrics { request_id } => {
                let result = match extension.as_ref() {
                    Some(ext) => ext.produce_metrics().await,
                    None => Err("No native extension loaded".to_string()),
                };
                match result {
                    Ok(metrics) => send_ipc_response(IpcResponse::Metrics {
                        request_id,
                        metrics,
                    }),
                    Err(error) => send_ipc_response(IpcResponse::Error {
                        request_id,
                        error,
                        kind: ErrorKind::Internal,
                    }),
                }
            }

            IpcMessage::GetDescriptor { request_id } => {
                let result = match extension.as_ref() {
                    Some(ext) => ext.get_descriptor_fresh().await,
                    None => Err("No native extension loaded".to_string()),
                };
                match result {
                    Ok(descriptor) => {
                        *descriptor_lock.write().await = descriptor.clone();
                        send_ipc_response(IpcResponse::Descriptor {
                            request_id,
                            descriptor,
                        });
                    }
                    Err(error) => {
                        warn!(request_id, error = %error, "Failed to refresh descriptor");
                        send_ipc_response(IpcResponse::Error {
                            request_id,
                            error,
                            kind: ErrorKind::Internal,
                        });
                    }
                }
            }

            IpcMessage::HealthCheck { request_id } => {
                let healthy = match extension.as_ref() {
                    Some(ext) => ext.health_check().await,
                    None => false,
                };
                send_ipc_response(IpcResponse::Health {
                    request_id,
                    healthy,
                });
            }

            IpcMessage::GetMetadata { request_id } => {
                let metadata = descriptor_lock.read().await.metadata.clone();
                send_ipc_response(IpcResponse::Metadata {
                    request_id,
                    metadata,
                });
            }

            IpcMessage::GetEventSubscriptions { request_id } => {
                let event_types = match extension.as_ref() {
                    Some(ext) => ext.event_subscriptions().await,
                    None => vec![],
                };
                send_ipc_response(IpcResponse::EventSubscriptions {
                    request_id,
                    event_types,
                });
            }

            IpcMessage::GetStats { request_id } => {
                let stats = match extension.as_ref() {
                    Some(ext) => ext.get_stats().await,
                    None => ExtensionStats::default(),
                };
                send_ipc_response(IpcResponse::Stats {
                    request_id,
                    start_count: stats.start_count,
                    stop_count: stats.stop_count,
                    error_count: stats.error_count,
                    last_error: stats.last_error,
                });
            }

            IpcMessage::ConfigUpdate { request_id, config } => {
                debug!(request_id, "Received config hot-reload update");
                let resp = match extension.as_ref() {
                    Some(ext) => match ext.configure(&config).await {
                        Ok(()) => IpcResponse::ConfigUpdated {
                            request_id,
                            success: true,
                            error: None,
                        },
                        Err(e) => {
                            warn!(error = %e, "Config hot-reload failed");
                            IpcResponse::ConfigUpdated {
                                request_id,
                                success: false,
                                error: Some(e),
                            }
                        }
                    },
                    None => IpcResponse::ConfigUpdated {
                        request_id,
                        success: false,
                        error: Some("Extension not loaded".to_string()),
                    },
                };
                send_ipc_response(resp);
            }

            IpcMessage::GetStreamCapability { request_id } => {
                let capability = match extension.as_ref() {
                    Some(ext) => ext.get_stream_capability().await,
                    None => Err("No native extension loaded".to_string()),
                };
                match capability {
                    Ok(cap) => send_ipc_response(IpcResponse::StreamCapability {
                        request_id,
                        capability: cap.map(|c| serde_json::to_value(c).unwrap_or_default()),
                    }),
                    Err(error) => send_ipc_response(IpcResponse::Error {
                        request_id,
                        error,
                        kind: ErrorKind::Internal,
                    }),
                }
            }

            IpcMessage::InitStreamSession {
                request_id,
                session_id,
                config,
                ..
            } => {
                let result = match extension.as_ref() {
                    Some(ext) => ext.init_session(&session_id, config).await,
                    None => Err("No native extension loaded".to_string()),
                };
                match result {
                    Ok(()) => send_ipc_response(IpcResponse::StreamSessionInit {
                        request_id,
                        session_id,
                        success: true,
                        error: None,
                    }),
                    Err(e) => send_ipc_response(IpcResponse::StreamSessionInit {
                        request_id,
                        session_id,
                        success: false,
                        error: Some(e),
                    }),
                }
            }

            IpcMessage::ProcessStreamChunk {
                request_id,
                session_id,
                chunk,
            } => {
                let result = match extension.as_ref() {
                    Some(ext) => ext.process_session_chunk(&session_id, chunk).await,
                    None => Err("No native extension loaded".to_string()),
                };
                match result {
                    Ok(sr) => {
                        if let Some(err) = sr.error {
                            send_ipc_response(IpcResponse::Error {
                                request_id,
                                error: format!("{}: {}", err.code, err.message),
                                kind: ErrorKind::ExecutionFailed,
                            });
                            return;
                        }
                        match neomind_extension_sdk::encode_stream_chunk_result_frame(
                            request_id,
                            &session_id,
                            sr.input_sequence.unwrap_or(0),
                            sr.output_sequence,
                            &sr.data_type.mime_type(),
                            sr.processing_ms,
                            &sr.data,
                        ) {
                            Ok(frame) => {
                                if let Err(e) = send_raw_ipc_frame(&frame) {
                                    send_ipc_response(IpcResponse::Error {
                                        request_id,
                                        error: e,
                                        kind: ErrorKind::Internal,
                                    });
                                }
                            }
                            Err(e) => send_ipc_response(IpcResponse::Error {
                                request_id,
                                error: format!("Failed to encode StreamChunkResult: {e}"),
                                kind: ErrorKind::Internal,
                            }),
                        }
                    }
                    Err(error) => send_ipc_response(IpcResponse::Error {
                        request_id,
                        error,
                        kind: ErrorKind::ExecutionFailed,
                    }),
                }
            }

            IpcMessage::CloseStreamSession {
                request_id,
                session_id,
            } => {
                let result = match extension.as_ref() {
                    Some(ext) => ext.close_session(&session_id).await,
                    None => Err("No native extension loaded".to_string()),
                };
                match result {
                    Ok(stats) => send_ipc_response(IpcResponse::StreamSessionClosed {
                        request_id,
                        session_id,
                        total_frames: stats.input_chunks,
                        duration_ms: 0,
                    }),
                    Err(error) => send_ipc_response(IpcResponse::Error {
                        request_id,
                        error,
                        kind: ErrorKind::ExecutionFailed,
                    }),
                }
            }

            IpcMessage::ProcessChunk { request_id, chunk } => {
                let result = match extension.as_ref() {
                    Some(ext) => ext.process_chunk(chunk).await,
                    None => Err("No native extension loaded".to_string()),
                };
                match result {
                    Ok(sr) => {
                        if let Some(err) = sr.error {
                            send_ipc_response(IpcResponse::Error {
                                request_id,
                                error: format!("{}: {}", err.code, err.message),
                                kind: ErrorKind::ExecutionFailed,
                            });
                            return;
                        }
                        match neomind_extension_sdk::encode_chunk_result_frame(
                            request_id,
                            sr.input_sequence.unwrap_or(0),
                            sr.output_sequence,
                            &sr.data_type.mime_type(),
                            sr.processing_ms,
                            &sr.metadata,
                            &sr.data,
                        ) {
                            Ok(frame) => {
                                if let Err(e) = send_raw_ipc_frame(&frame) {
                                    send_ipc_response(IpcResponse::Error {
                                        request_id,
                                        error: e,
                                        kind: ErrorKind::Internal,
                                    });
                                }
                            }
                            Err(e) => send_ipc_response(IpcResponse::Error {
                                request_id,
                                error: format!("Failed to encode ChunkResult: {e}"),
                                kind: ErrorKind::Internal,
                            }),
                        }
                    }
                    Err(error) => send_ipc_response(IpcResponse::Error {
                        request_id,
                        error,
                        kind: ErrorKind::ExecutionFailed,
                    }),
                }
            }

            IpcMessage::StartPush {
                request_id,
                session_id,
            } => {
                let result = match extension.as_ref() {
                    Some(ext) => ext.start_push(&session_id).await,
                    None => Err("No native extension loaded".to_string()),
                };
                send_ipc_response(Self::build_start_push_response(
                    request_id, session_id, result,
                ));
            }

            IpcMessage::StopPush {
                request_id,
                session_id,
            } => {
                let result = match extension.as_ref() {
                    Some(ext) => ext.stop_push(&session_id).await,
                    None => Err("No native extension loaded".to_string()),
                };
                match result {
                    Ok(()) => send_ipc_response(IpcResponse::PushStopped {
                        request_id,
                        session_id,
                        success: true,
                    }),
                    Err(e) => {
                        warn!(session_id = %session_id, error = %e, "Error stopping push mode");
                        send_ipc_response(IpcResponse::PushStopped {
                            request_id,
                            session_id,
                            success: false,
                        });
                    }
                }
            }

            IpcMessage::InvokeCapability {
                request_id,
                capability,
                params,
            } => {
                let Some(ipc_client) = GLOBAL_NATIVE_IPC_CLIENT.get().cloned() else {
                    send_ipc_response(IpcResponse::CapabilityResult {
                        request_id,
                        result: json!({}),
                        error: Some("Host IPC client is not initialized".to_string()),
                    });
                    return;
                };
                let result = tokio::task::spawn_blocking(move || {
                    ipc_client.invoke(&capability, &params)
                })
                .await
                .unwrap_or_else(|e| json!({"success": false, "error": format!("join error: {e}")}));
                let (result_value, error) =
                    if let Some(err) = result.get("error").and_then(|e| e.as_str()) {
                        (json!({}), Some(err.to_string()))
                    } else {
                        (result, None)
                    };
                send_ipc_response(IpcResponse::CapabilityResult {
                    request_id,
                    result: result_value,
                    error,
                });
            }

            IpcMessage::SubscribeEvents { request_id, .. } => {
                let subscription_id = uuid::Uuid::new_v4().to_string();
                send_ipc_response(IpcResponse::EventSubscriptionResult {
                    request_id,
                    subscription_id: Some(subscription_id),
                    error: None,
                });
            }

            IpcMessage::UnsubscribeEvents { request_id, .. } => {
                send_ipc_response(IpcResponse::EventSubscriptionResult {
                    request_id,
                    subscription_id: None,
                    error: None,
                });
            }

            IpcMessage::PollEvents { request_id, .. } => {
                send_ipc_response(IpcResponse::EventPollResult {
                    request_id,
                    events: vec![],
                });
            }

            // Already handled inline or on the dedicated event_rx task.
            IpcMessage::Init { .. }
            | IpcMessage::Shutdown
            | IpcMessage::Ping { .. }
            | IpcMessage::EventPush { .. }
            | IpcMessage::CapabilityResult { .. } => {}
        }
    }
}

// Worker-thread count: configurable via NEOMIND_RUNNER_WORKERS, default 4
// — DO NOT lower the default. The runtime hosts command dispatch (FFI
// calls into extensions BLOCK their worker) and async stream sessions
// (e.g. bidirectional audio); 2 workers can stall health checks/IPC
// routing under two concurrent blocking commands. The knob exists for
// memory-constrained hosts (NE503 on-device) where the tradeoff is
// deliberate.
pub(crate) fn runner_worker_threads() -> usize {
    std::env::var("NEOMIND_RUNNER_WORKERS")
        .ok()
        .and_then(|v| v.parse().ok())
        .filter(|n| (1..=16).contains(n))
        .unwrap_or(4)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn build_start_push_response_returns_push_started_for_ok_and_err() {
        match Runner::build_start_push_response(42, "sess-ok".to_string(), Ok(())) {
            IpcResponse::PushStarted {
                request_id,
                session_id,
                success,
                error,
            } => {
                assert_eq!(request_id, 42);
                assert_eq!(session_id, "sess-ok");
                assert!(success);
                assert!(error.is_none());
            }
            other => panic!("Expected PushStarted for Ok, got {other:?}"),
        }

        match Runner::build_start_push_response(
            43,
            "sess-err".to_string(),
            Err("boom".to_string()),
        ) {
            IpcResponse::PushStarted {
                request_id,
                session_id,
                success,
                error,
            } => {
                assert_eq!(request_id, 43);
                assert_eq!(session_id, "sess-err");
                assert!(!success);
                assert_eq!(error.as_deref(), Some("boom"));
            }
            other => panic!("Expected PushStarted for Err, got {other:?}"),
        }
    }
}

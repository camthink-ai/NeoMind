// Prevents additional console window on Windows in release builds
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
//! NeoMind Extension Runner
//!
//! This is a standalone process that loads and runs a single extension.
//! It communicates with the main NeoMind process via stdin/stdout using
//! the IPC protocol.
//!
//! # Supported Extension Types
//!
//! - Native libraries (.so, .dylib, .dll)
//!
//! # Usage
//!
//! ```bash
//! neomind-extension-runner --extension-path /path/to/extension.dylib
//! ```
//!
//! # Protocol
//!
//! The runner reads IPC messages from stdin and writes responses to stdout.
//! All messages are framed with a 4-byte length prefix (little-endian).

use std::io::Write;
use std::os::raw::c_char;
use std::path::PathBuf;
use std::sync::Arc;

use clap::Parser;
use neomind_extension_sdk::ExtensionDescriptor;
use tracing::{debug, error};

// Resource limits module
mod resource_limits;
use resource_limits::{ResourceLimitsConfig, setup_resource_limits};

// Dylib validation module
mod dylib_validation;

pub(crate) use capabilities::*;
use ipc_routing::SyncIpcClient;
pub(crate) use native::*;
pub(crate) use push::*;
pub(crate) use runner::*;

// IPC routing module
mod ipc_routing;

// ============================================================================
// Message routing for capability invocation
// ============================================================================

// IPC routing and event handling now live in their own modules

/// Extension runner arguments
#[derive(Parser, Debug)]
#[command(name = "neomind-extension-runner", version)]
#[command(about = "Run a NeoMind extension in isolated mode")]
struct Args {
    /// Path to the extension library (.so, .dylib, .dll)
    #[arg(long, short = 'e', required_unless_present = "runner_info")]
    extension_path: Option<PathBuf>,

    /// Print runner version, SDK version, ABI version, and supported capabilities as JSON and exit
    #[arg(long = "runner-info")]
    runner_info: bool,

    /// Enable verbose logging
    #[arg(long, short = 'v')]
    verbose: bool,

    /// Memory limit in MB (0 = no limit).
    ///
    /// Default is 0 (unlimited) so GPU extensions don't OOM on startup. If a
    /// deployment needs to bound extension memory, override via CLI flag or
    /// systemd `MemoryMax=`.
    #[arg(long = "memory-limit", default_value = "0")]
    memory_limit_mb: u64,

    /// Hard memory limit in MB (0 = 2x soft limit)
    #[arg(long = "memory-limit-hard", default_value = "0")]
    memory_limit_hard_mb: u64,

    /// Process nice level (priority, -20 to 19, use 10 for background)
    #[arg(long = "nice", default_value = "10")]
    nice_level: i32,
}

/// Extension runner state
struct Runner {
    /// Loaded native extension (shared across concurrent dispatch tasks)
    extension: Option<Arc<NativeExtensionBridge>>,
    /// Extension descriptor (unified capabilities, refreshed on demand)
    descriptor: Arc<tokio::sync::RwLock<ExtensionDescriptor>>,
    /// Per-session bounded FIFO queues to preserve strict ordering for stream init/chunks/close/push
    session_queues: Arc<
        dashmap::DashMap<
            String,
            (
                u64,
                tokio::sync::mpsc::Sender<neomind_extension_sdk::IpcMessage>,
            ),
        >,
    >,
    /// Bounded concurrency permit pool for data-plane spawned RPC handlers
    concurrency_limit: Arc<tokio::sync::Semaphore>,
    /// Running flag
    running: bool,
}

type JsonFn0 = unsafe extern "C" fn() -> *mut c_char;
type JsonFn1 = unsafe extern "C" fn(*const u8, usize) -> *mut c_char;
type FreeStringFn = unsafe extern "C" fn(*mut c_char);
type FreeBytesFn = unsafe extern "C" fn(*mut u8, usize);
#[allow(clippy::too_many_arguments)]
type ProcessSessionChunkRawFn = unsafe extern "C" fn(
    *const u8,
    usize,
    u64,
    *const u8,
    usize,
    i64,
    u8,
    *const u8,
    usize,
    *const u8,
    usize,
    *mut *mut c_char,
    *mut *mut u8,
    *mut usize,
) -> i32;
#[allow(clippy::too_many_arguments)]
type ProcessChunkRawFn = unsafe extern "C" fn(
    u64,
    *const u8,
    usize,
    i64,
    u8,
    *const u8,
    usize,
    *const u8,
    usize,
    *mut *mut c_char,
    *mut *mut u8,
    *mut usize,
) -> i32;
type SetCapabilityBridgeFn = unsafe extern "C" fn(HostCapabilityInvokeFn, HostCapabilityFreeFn);
type HostCapabilityInvokeFn = unsafe extern "C" fn(*const u8, usize) -> *mut c_char;
type HostCapabilityFreeFn = unsafe extern "C" fn(*mut c_char);

static GLOBAL_NATIVE_IPC_CLIENT: std::sync::OnceLock<Arc<SyncIpcClient>> =
    std::sync::OnceLock::new();

fn build_runner_info_json() -> serde_json::Value {
    let capabilities: Vec<String> = neomind_extension_sdk::ExtensionCapability::all_capabilities()
        .into_iter()
        .map(|c| c.name())
        .collect();
    serde_json::json!({
        "version": env!("CARGO_PKG_VERSION"),
        "sdk_version": neomind_extension_sdk::SDK_VERSION,
        "abi_version": neomind_extension_sdk::SDK_ABI_VERSION,
        "capabilities": capabilities,
    })
}

fn main() {
    let args = Args::parse();
    if args.runner_info {
        println!("{}", build_runner_info_json());
        return;
    }

    // Redirect FD 1 (stdout) to FD 2 (stderr) after duplicating FD 1 into a
    // private IPC File BEFORE anything (including native library constructors
    // during `dlopen`) can write stray output to stdout and corrupt binary IPC
    // frames.
    ipc_routing::init_ipc_stdout();

    // Ask the Linux kernel to send SIGTERM if our parent process dies
    // unexpectedly (e.g. SIGKILL / crash) so no orphan runners linger.
    ipc_routing::setup_parent_death_signal();

    let workers = runner_worker_threads();
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(workers)
        .enable_all()
        .build()
        .expect("failed to build runner tokio runtime")
        .block_on(async_main(args))
}

async fn async_main(args: Args) {
    // Set up panic hook FIRST to capture any panics during loading
    // This ensures we can report errors to the parent process before dying
    std::panic::set_hook(Box::new(|panic_info| {
        let location = panic_info
            .location()
            .map(|loc| format!("{}:{}:{}", loc.file(), loc.line(), loc.column()))
            .unwrap_or_else(|| "unknown location".to_string());

        let message = if let Some(s) = panic_info.payload().downcast_ref::<&str>() {
            s.to_string()
        } else if let Some(s) = panic_info.payload().downcast_ref::<String>() {
            s.clone()
        } else {
            "Unknown panic".to_string()
        };

        // Write to stderr in a format the parent process can parse
        eprintln!("[EXTENSION_RUNNER_PANIC] {} at {}", message, location);
        eprintln!("[EXTENSION_RUNNER_FATAL] Extension runner crashed - see panic details above");
        let _ = std::io::stderr().flush();
    }));

    let extension_path = args
        .extension_path
        .expect("extension_path required unless --runner-info");

    let log_level = if args.verbose {
        tracing::Level::DEBUG
    } else {
        tracing::Level::INFO
    };

    tracing_subscriber::fmt()
        .with_max_level(log_level)
        .with_target(false)
        .with_writer(std::io::stderr)
        .with_ansi(false)
        .compact()
        .init();

    debug!("NeoMind Extension Runner starting");
    let _ = std::io::stderr().flush();
    debug!(extension_path = %extension_path.display(), "Extension path");

    // Set up resource limits BEFORE loading extension
    let memory_limit = if args.memory_limit_mb > 0 {
        Some(args.memory_limit_mb)
    } else {
        None
    };
    let hard_memory_limit = if args.memory_limit_hard_mb > 0 {
        Some(args.memory_limit_hard_mb)
    } else {
        None
    };

    let limits_config = ResourceLimitsConfig {
        memory_limit_mb: memory_limit,
        memory_limit_hard_mb: hard_memory_limit,
        cpu_affinity: None,
        nice_level: Some(args.nice_level),
    };

    if let Err(e) = setup_resource_limits(&limits_config) {
        error!("Failed to set resource limits: {}. Continuing anyway.", e);
    }

    if !extension_path.exists() {
        error!(path = %extension_path.display(), "Extension file not found");
        std::process::exit(1);
    }

    let mut runner = match Runner::load(&extension_path).await {
        Ok(r) => r,
        Err(e) => {
            error!(error = %e, "Failed to load extension");
            std::process::exit(1);
        }
    };

    debug!("Starting runner main loop");
    runner.run().await;

    debug!("Extension runner exiting normally");
    std::process::exit(0);
}

// ============================================================================
// Tests
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn runner_info_flag_parses_without_extension_path() {
        let args = Args::try_parse_from(["neomind-extension-runner", "--runner-info"])
            .expect("--runner-info should parse without --extension-path");
        assert!(args.runner_info);
        assert!(args.extension_path.is_none());
    }

    #[test]
    fn runner_info_json_includes_metadata_and_llm_capabilities() {
        let info = build_runner_info_json();
        assert!(info.get("version").and_then(|v| v.as_str()).is_some());
        assert!(info.get("sdk_version").and_then(|v| v.as_str()).is_some());
        assert_eq!(
            info.get("abi_version").and_then(|v| v.as_u64()),
            Some(neomind_extension_sdk::SDK_ABI_VERSION as u64)
        );
        let caps: Vec<&str> = info
            .get("capabilities")
            .and_then(|v| v.as_array())
            .expect("capabilities array")
            .iter()
            .filter_map(|v| v.as_str())
            .collect();
        assert!(caps.contains(&"llm_complete"));
        assert!(caps.contains(&"llm_decision"));
        assert!(caps.contains(&"llm_backend_list"));
    }
}

// Domain submodules — the runner binary was a 3.7k-line monolith.
mod capabilities;
mod native;
mod push;
mod runner;

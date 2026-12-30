// Prevents additional console window on Windows in release builds
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod update;

use std::env;
use std::fs;
use std::path::PathBuf;
use std::sync::{Arc, Condvar, Mutex};

use tauri::tray::TrayIconEvent;
use tauri::{AppHandle, Emitter, Listener, Manager, image::Image};
use tokio::runtime::Runtime;
use tracing::info;

// Global state for the Axum server
struct ServerState {
    runtime: Arc<Mutex<Option<Runtime>>>,
    server_thread: Arc<Mutex<Option<std::thread::JoinHandle<()>>>>,
    shutdown_handle: edge_api::ShutdownHandle,
    /// Signalled when the server thread finishes graceful shutdown (or exits).
    done: Arc<(Mutex<bool>, Condvar)>,
}

impl ServerState {
    /// Trigger graceful server shutdown and wait up to 8 seconds for cleanup
    /// (telemetry flush, extensions, DataPush, IM bridges, device adapters,
    /// and llama-server) to complete. Idempotent.
    fn shutdown(&self) {
        self.shutdown_handle.trigger();

        let has_thread = self
            .server_thread
            .lock()
            .map(|g| g.is_some())
            .unwrap_or(false);

        if has_thread {
            let (lock, cvar) = &*self.done;
            let timeout = std::time::Duration::from_secs(8);
            let deadline = std::time::Instant::now() + timeout;
            if let Ok(mut finished) = lock.lock() {
                while !*finished {
                    let Some(remaining) =
                        deadline.checked_duration_since(std::time::Instant::now())
                    else {
                        tracing::warn!(
                            timeout_secs = timeout.as_secs(),
                            "Timed out waiting for embedded server graceful shutdown"
                        );
                        break;
                    };
                    match cvar.wait_timeout(finished, remaining) {
                        Ok((guard, wait_res)) => {
                            finished = guard;
                            if wait_res.timed_out() && !*finished {
                                tracing::warn!(
                                    timeout_secs = timeout.as_secs(),
                                    "Timed out waiting for embedded server graceful shutdown"
                                );
                                break;
                            }
                        }
                        Err(poisoned) => {
                            let _ = poisoned.into_inner();
                            break;
                        }
                    }
                }
            }

            let is_finished = lock.lock().map(|g| *g).unwrap_or(false);
            if is_finished
                && let Ok(mut guard) = self.server_thread.lock()
                && let Some(handle) = guard.take()
            {
                let _ = handle.join();
            }
        }

        // Safety net if the runtime was never moved into the server thread.
        if let Ok(mut guard) = self.runtime.lock()
            && let Some(rt) = guard.take()
        {
            rt.shutdown_timeout(std::time::Duration::from_secs(2));
        }
    }
}

impl Drop for ServerState {
    fn drop(&mut self) {
        self.shutdown();
    }
}

/// Get the application data directory
fn get_app_data_dir(app_handle: &AppHandle) -> PathBuf {
    match app_handle.path().app_data_dir() {
        Ok(dir) => {
            // Create directory if needed
            let _ = fs::create_dir_all(&dir);
            dir
        }
        Err(_) => {
            // Fallback to home directory
            env::var("HOME")
                .or_else(|_| env::var("USERPROFILE"))
                .map(PathBuf::from)
                .unwrap_or_else(|_| PathBuf::from("."))
                .join(".neomind")
        }
    }
}

/// Clean up log files older than 7 days.
fn cleanup_old_logs(log_dir: &std::path::Path) {
    let max_age_secs: i64 = 7 * 24 * 60 * 60; // 7 days
    let now = chrono::Utc::now();

    let mut removed = 0u32;
    if let Ok(entries) = fs::read_dir(log_dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            if !path.is_file() {
                continue;
            }
            if let Some(filename) = path.file_name().and_then(|n| n.to_str()) {
                if !filename.starts_with("neomind.log") {
                    continue;
                }
                if let Some(date_str) = filename.strip_prefix("neomind.log.")
                    && let Ok(file_date) = chrono::NaiveDate::parse_from_str(date_str, "%Y-%m-%d")
                {
                    let file_datetime = file_date.and_time(chrono::NaiveTime::default()).and_utc();
                    if (now - file_datetime).num_seconds() > max_age_secs {
                        let _ = fs::remove_file(&path);
                        removed += 1;
                    }
                }
            }
        }
    }
    if removed > 0 {
        tracing::info!("Log cleanup: removed {} old file(s)", removed);
    }
}

/// Move any `neomind.log.*` files from the legacy `<app_data>/logs/`
/// directory (used by app versions ≤ 0.9.2) into the canonical
/// `<app_data>/data/logs/` location. Files in the destination that already
/// exist with the same name are kept (the legacy copy is deleted to avoid
/// double-archiving). Idempotent — safe to call on every startup.
fn migrate_legacy_log_dir(app_data_dir: &std::path::Path, dest_dir: &std::path::Path) {
    let legacy_dir = app_data_dir.join("logs");
    if legacy_dir == *dest_dir || !legacy_dir.is_dir() {
        return;
    }
    let entries = match fs::read_dir(&legacy_dir) {
        Ok(e) => e,
        Err(_) => return,
    };
    let mut moved = 0u32;
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let name = match path.file_name().and_then(|n| n.to_str()) {
            Some(n) => n,
            None => continue,
        };
        if !name.starts_with("neomind.log") {
            continue;
        }
        let dest = dest_dir.join(name);
        // rename (move) is atomic on the same filesystem. If the destination
        // already exists (re-running migration), just remove the legacy copy.
        // On cross-filesystem rename failures (rare, but possible if the user
        // mounted `<app_data>` across volumes), fall back to copy + delete.
        match fs::rename(&path, &dest) {
            Ok(_) => moved += 1,
            Err(_) => {
                if dest.exists() {
                    let _ = fs::remove_file(&path);
                } else if fs::copy(&path, &dest).is_ok() {
                    let _ = fs::remove_file(&path);
                    moved += 1;
                }
            }
        }
    }
    if moved > 0 {
        tracing::info!(
            "Migrated {} legacy log file(s) from {} to {}",
            moved,
            legacy_dir.display(),
            dest_dir.display()
        );
        // Best-effort cleanup of the now-empty legacy directory. Remove only
        // if empty (fs::remove_dir fails harmlessly if anything remains).
        let _ = fs::remove_dir(&legacy_dir);
    }
}

/// Show the main window
fn show_main_window(app: &AppHandle) {
    if let Some(window) = app.get_webview_window("main") {
        let _ = window.unminimize();
        let _ = window.show();
        let _ = window.set_focus();
        let _ = window.set_ignore_cursor_events(false);
    }
}

/// Properly shutdown the server before exiting or restarting.
///
/// Triggers the embedded server's graceful shutdown token and waits up to 8s
/// for `cleanup_resources()` (telemetry flush, extensions, DataPush, IM
/// bridges, device adapters, and llama-server) to complete. Idempotent.
pub(crate) fn clean_shutdown(app_handle: &AppHandle) {
    if let Some(state) = app_handle.try_state::<ServerState>() {
        state.shutdown();
    }

    // Safety net: ensure embedded llama-server children are stopped even if
    // graceful shutdown timed out or ServerState was unavailable. Idempotent.
    edge_api::builtin_llm::server::stop_all_llama_servers();
}

/// Create and set up the system tray menu
fn create_tray_menu(app: &tauri::App) -> Result<tauri::tray::TrayIcon, Box<dyn std::error::Error>> {
    use tauri::menu::{Menu, MenuItem};
    use tauri::tray::TrayIconBuilder;

    let show = MenuItem::with_id(app, "show", "Show", true, None::<String>)?;
    let hide = MenuItem::with_id(app, "hide", "Hide", true, None::<String>)?;
    let quit = MenuItem::with_id(app, "quit", "Quit", true, None::<String>)?;

    let menu = Menu::with_items(app, &[&show, &hide, &quit])?;

    let app_handle = app.handle().clone();
    let app_handle_for_tray = app_handle.clone();

    // Load tray icon from embedded resource
    let tray_icon = Image::from_bytes(include_bytes!("../icons/icon.png"))?;

    // Build tray icon with proper Windows support
    let tray = TrayIconBuilder::new()
        .icon(tray_icon)
        .menu(&menu)
        .show_menu_on_left_click(false) // Only show menu on right-click
        .tooltip("NeoMind - Edge AI Platform") // Add tooltip for better UX
        .on_tray_icon_event(move |_app, event| match event {
            // Only handle left-click events - right-click shows the context menu automatically
            TrayIconEvent::Click { button, .. } => {
                // Only show window on left-click (right-click shows menu automatically)
                if button == tauri::tray::MouseButton::Left {
                    show_main_window(&app_handle_for_tray);
                }
                // Right-click is handled automatically by Tauri to show the menu
            }
            // Only show window on left-double-click
            TrayIconEvent::DoubleClick {
                button: tauri::tray::MouseButton::Left,
                ..
            } => {
                show_main_window(&app_handle_for_tray);
            }
            _ => {}
        })
        .on_menu_event(move |_app, event| match event.id.as_ref() {
            "show" => {
                show_main_window(&app_handle);
            }
            "hide" => {
                if let Some(window) = app_handle.get_webview_window("main") {
                    let _ = window.hide();
                }
            }
            "quit" => {
                app_handle.exit(0);
            }
            _ => {}
        })
        .build(app)?;

    Ok(tray)
}

// Global state for the tray icon
struct TrayState {
    _tray: Option<tauri::tray::TrayIcon>,
}

fn start_axum_server(
    state: tauri::State<ServerState>,
    app_handle: &AppHandle,
) -> Result<(), String> {
    // Initialize tracing with dual output (stdout + file)
    let filter = tracing_subscriber::EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info"));

    // Log to file under the canonical data dir: <app_data>/data/logs/
    // This matches NEOMIND_DATA_DIR (set in setup()) and the storage layout
    // convention in CLAUDE.md, so the API's /api/logs/download handler
    // (which reads state.data_dir.join("logs")) finds the same files.
    let log_dir = get_app_data_dir(app_handle).join("data").join("logs");
    let _ = fs::create_dir_all(&log_dir);
    // One-time migration: move any logs written by previous versions to the
    // legacy `<app_data>/logs/` path into the canonical `<app_data>/data/logs/`
    // so users don't lose their 7-day history. Idempotent — if the source dir
    // is empty or already migrated, this is a no-op.
    migrate_legacy_log_dir(&get_app_data_dir(app_handle), &log_dir);
    let file_appender = tracing_appender::rolling::daily(&log_dir, "neomind.log");

    use tracing_subscriber::Layer;
    use tracing_subscriber::layer::SubscriberExt;
    use tracing_subscriber::util::SubscriberInitExt;

    let stdout_layer = tracing_subscriber::fmt::layer()
        .with_target(false)
        .compact()
        .with_filter(filter.clone())
        .boxed();

    let file_layer = tracing_subscriber::fmt::layer()
        .with_target(true)
        .with_writer(file_appender)
        .with_ansi(false)
        .with_filter(filter);

    tracing_subscriber::registry()
        .with(stdout_layer)
        .with(file_layer)
        .init();

    // Startup cleanup of old log files
    cleanup_old_logs(&log_dir);

    // Clone the Arcs and shutdown handle before moving into the closure
    let runtime_arc = Arc::clone(&state.runtime);
    let server_thread = Arc::clone(&state.server_thread);
    let shutdown_handle = state.shutdown_handle.clone();
    let done = Arc::clone(&state.done);
    // Expose Tauri's embedded frontend assets (frontendDist) to the local
    // HTTP server so headless Chrome/Edge snapshots work in desktop builds
    // without a separate web directory (returns None in `tauri dev`, letting
    // snapshot resolution fall back to Vite :5173).
    let asset_handle = app_handle.clone();
    edge_api::server::assets::register_frontend_asset_resolver(Arc::new(move |path: &str| {
        asset_handle
            .asset_resolver()
            .get(path.to_string())
            .map(|asset| (asset.bytes, asset.mime_type))
    }));

    // Clone the AppHandle so the server thread can emit a "backend-start-failed"
    // event if start_server() errors (e.g. port 9375 already in use). Without
    // this the failure is only eprintln'd to stderr, the Tauri window stays open
    // with no backend, and the user stares at an endless "Reconnecting" with no
    // clue why. Symmetric to the "backend-ready" event emitted on success.
    let app_handle_for_errors = app_handle.clone();

    let thread_handle = std::thread::spawn(move || {
        struct DoneGuard(Arc<(Mutex<bool>, Condvar)>);
        impl Drop for DoneGuard {
            fn drop(&mut self) {
                let (lock, cvar) = &*self.0;
                if let Ok(mut finished) = lock.lock() {
                    *finished = true;
                }
                cvar.notify_all();
            }
        }
        let _done_guard = DoneGuard(done);

        let rt = match runtime_arc.lock() {
            Ok(mut guard) => guard.take(),
            Err(_) => {
                eprintln!("Failed to acquire runtime lock");
                return;
            }
        };

        let Some(rt) = rt else {
            eprintln!("Runtime not available");
            return;
        };

        rt.block_on(async move {
            if let Err(e) = edge_api::start_server_with_shutdown(shutdown_handle).await {
                let err_str = e.to_string();
                eprintln!("Failed to start server: {}", err_str);
                // Surface the failure to the frontend so the user sees a clear
                // error page instead of an endless "Reconnecting". Detect the
                // common case (port already in use) to give targeted guidance.
                let port_conflict = err_str.contains("AddrInUse")
                    || err_str.to_lowercase().contains("address already in use");
                let _ = app_handle_for_errors.emit(
                    "backend-start-failed",
                    serde_json::json!({
                        "error": err_str,
                        "port_conflict": port_conflict,
                    }),
                );
            }
        });

        // Bound runtime teardown so stray blocking tasks cannot hang exit after
        // start_server_with_shutdown() has already completed cleanup_resources().
        rt.shutdown_timeout(std::time::Duration::from_secs(2));
    });

    if let Ok(mut guard) = server_thread.lock() {
        *guard = Some(thread_handle);
    }
    Ok(())
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    // Initialize NEOMIND_DATA_DIR, cwd, and LAN env overrides BEFORE any Tokio
    // runtime, Tauri builder, or plugin worker threads are spawned (single-threaded
    // `env::set_var` safety).
    init_early_process_env();

    // Create runtime with proper error handling
    let rt = match Runtime::new() {
        Ok(rt) => rt,
        Err(e) => {
            eprintln!("Failed to create runtime: {}", e);
            std::process::exit(1);
        }
    };

    let server_state = ServerState {
        runtime: Arc::new(Mutex::new(Some(rt))),
        server_thread: Arc::new(Mutex::new(None)),
        shutdown_handle: edge_api::new_shutdown_handle(),
        done: Arc::new((Mutex::new(false), Condvar::new())),
    };

    let builder = tauri::Builder::default()
        .plugin(tauri_plugin_process::init())
        .plugin(tauri_plugin_shell::init())
        .plugin(tauri_plugin_dialog::init())
        // Notification plugin - system tray notifications
        .plugin(tauri_plugin_notification::init())
        // Updater plugin - handles application updates
        .plugin(tauri_plugin_updater::Builder::new().build())
        // Single instance plugin - prevents multiple app instances
        // When a second instance is launched, focus the existing window
        .plugin(tauri_plugin_single_instance::init(|app, _args, _cwd| {
            show_main_window(app);
        }));

    // BLE plugin - native Bluetooth LE for device provisioning
    // Graceful fallback: if BLE adapter is unavailable, the app works fine without it
    let builder = match std::panic::catch_unwind(tauri_plugin_blec::try_init) {
        Ok(Ok(plugin)) => builder.plugin(plugin),
        Ok(Err(e)) => {
            eprintln!("BLE plugin init skipped (non-fatal): {:?}", e);
            builder
        }
        Err(e) => {
            eprintln!("BLE plugin init panicked (non-fatal): {:?}", e);
            builder
        }
    };

    builder
        .manage(server_state)
        .manage(update::UpdateCache(std::sync::Mutex::new(None)))
        .invoke_handler(tauri::generate_handler![
            get_lan_access,
            set_lan_access,
            dismiss_lan_notice,
            open_external_url,
            update::check_update,
            update::download_and_install,
            update::get_app_version,
            update::relaunch_app,
            update::show_update_notification,
        ])
        .setup(setup_app)
        .build(tauri::generate_context!())
        .unwrap_or_else(|e| {
            eprintln!("Failed to build Tauri application: {}", e);
            std::process::exit(1);
        })
        .run(|app_handle, event| {
            match event {
                #[cfg(target_os = "macos")]
                tauri::RunEvent::Reopen { .. } => {
                    show_main_window(app_handle);
                }
                // Handle exit requests (tray Quit, Alt+F4) AND direct OS termination
                // (macOS Cmd+Q / Quit menu / Dock Quit emit RunEvent::Exit directly without
                // firing ExitRequested). clean_shutdown is idempotent.
                tauri::RunEvent::ExitRequested { .. } | tauri::RunEvent::Exit => {
                    // Perform clean shutdown before exiting
                    clean_shutdown(app_handle);
                    // Allow the exit to proceed
                }
                _ => {}
            }
        });
}

// Application setup function
// ============================================================================
// LAN access policy (desktop hardening, server deployments unaffected)
// ============================================================================

/// Desktop-side settings that never belong in the server's own stores.
/// Lives at <app_data>/desktop-settings.json.
const DESKTOP_SETTINGS_FILE: &str = "desktop-settings.json";

#[derive(serde::Serialize, serde::Deserialize, Default, Clone)]
struct DesktopSettings {
    /// Explicit user choice for "allow LAN devices to connect".
    #[serde(default, skip_serializing_if = "Option::is_none")]
    allow_lan: Option<bool>,
    /// How the current value came to be: "user" (explicit toggle), "compat"
    /// (kept on for an upgrading install), "default" (fresh install off).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    lan_source: Option<String>,
    /// One-time notice for compat-default installs already shown.
    #[serde(default)]
    lan_compat_notice_shown: bool,
}

fn resolve_early_app_data_dir() -> PathBuf {
    const IDENTIFIER: &str = "com.neomind.neomind";
    #[cfg(target_os = "macos")]
    {
        if let Some(home) = env::var_os("HOME").filter(|v| !v.is_empty()) {
            return PathBuf::from(home)
                .join("Library")
                .join("Application Support")
                .join(IDENTIFIER);
        }
    }
    #[cfg(target_os = "windows")]
    {
        if let Some(appdata) = env::var_os("APPDATA").filter(|v| !v.is_empty()) {
            return PathBuf::from(appdata).join(IDENTIFIER);
        }
        if let Some(profile) = env::var_os("USERPROFILE").filter(|v| !v.is_empty()) {
            return PathBuf::from(profile)
                .join("AppData")
                .join("Roaming")
                .join(IDENTIFIER);
        }
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        if let Some(xdg) = env::var_os("XDG_DATA_HOME")
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
        {
            return xdg.join(IDENTIFIER);
        }
        if let Some(home) = env::var_os("HOME").filter(|v| !v.is_empty()) {
            return PathBuf::from(home)
                .join(".local")
                .join("share")
                .join(IDENTIFIER);
        }
    }
    PathBuf::from(".").join(".neomind")
}

fn desktop_settings_path_in(app_data_dir: &std::path::Path) -> PathBuf {
    app_data_dir.join(DESKTOP_SETTINGS_FILE)
}

fn read_desktop_settings_in(app_data_dir: &std::path::Path) -> DesktopSettings {
    fs::read_to_string(desktop_settings_path_in(app_data_dir))
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default()
}

fn write_desktop_settings_in(app_data_dir: &std::path::Path, settings: &DesktopSettings) {
    let path = desktop_settings_path_in(app_data_dir);
    if let Ok(json) = serde_json::to_string_pretty(settings)
        && let Err(e) = fs::write(&path, json)
    {
        eprintln!("Failed to write desktop settings: {}", e);
    }
}

fn read_desktop_settings(app_handle: &AppHandle) -> DesktopSettings {
    read_desktop_settings_in(&get_app_data_dir(app_handle))
}

fn write_desktop_settings(app_handle: &AppHandle, settings: &DesktopSettings) {
    write_desktop_settings_in(&get_app_data_dir(app_handle), settings)
}

/// Resolve this launch's LAN policy.
///
/// Explicit choice wins. With no explicit choice, LAN is ON — edge
/// devices must keep connecting out of the box (product call
/// 2026-09-15, superseding the fresh-install-loopback plan that never
/// shipped). Turning it off is one explicit toggle and sticky.
fn resolve_lan_policy_in(app_data_dir: &std::path::Path) -> (bool, &'static str) {
    let settings = read_desktop_settings_in(app_data_dir);
    if let Some(explicit) = settings.allow_lan {
        return (explicit, "user");
    }
    // Product call (2026-09-15): LAN stays ON by default everywhere —
    // edge devices must keep connecting out of the box. The user can
    // turn it off explicitly; that choice is sticky ("user" source).
    (true, "default")
}

fn init_early_process_env() {
    let app_data_dir = resolve_early_app_data_dir();
    let _ = fs::create_dir_all(&app_data_dir);
    let data_dir = app_data_dir.join("data");
    let _ = fs::create_dir_all(&data_dir);
    let _ = env::set_current_dir(&app_data_dir);

    let (enabled, source) = resolve_lan_policy_in(&app_data_dir);
    let mut settings = read_desktop_settings_in(&app_data_dir);
    if settings.allow_lan.is_none() {
        settings.allow_lan = Some(enabled);
        settings.lan_source = Some(source.to_string());
        write_desktop_settings_in(&app_data_dir, &settings);
    }
    let bind = if enabled { "0.0.0.0" } else { "127.0.0.1" };
    // SAFETY: Called from `run()` before Tokio `Runtime::new()` or Tauri
    // builders/plugins start any worker threads.
    unsafe {
        env::set_var("NEOMIND_DATA_DIR", &data_dir);
        env::set_var("NEOMIND_HOST", bind);
        env::set_var("NEOMIND_BIND_OVERRIDE", bind);
        env::set_var("NEOMIND_MQTT_BIND", bind);
    }
}

#[tauri::command]
fn get_lan_access(app_handle: AppHandle) -> serde_json::Value {
    let settings = read_desktop_settings(&app_handle);
    let desired = settings.allow_lan.unwrap_or(true);
    let effective = env::var("NEOMIND_HOST")
        .map(|h| h != "127.0.0.1")
        .unwrap_or(true);
    serde_json::json!({
        "desired": desired,
        "effective": effective,
        "restartRequired": desired != effective,
        // The compat notice fires once for upgrading installs whose LAN
        // access was silently kept on — those users never opted in.
        "compatNoticePending": settings.lan_source.as_deref() == Some("compat")
            && !settings.lan_compat_notice_shown,
    })
}

#[tauri::command]
fn set_lan_access(app_handle: AppHandle, enabled: bool) -> serde_json::Value {
    let mut settings = read_desktop_settings(&app_handle);
    settings.allow_lan = Some(enabled);
    settings.lan_source = Some("user".to_string());
    write_desktop_settings(&app_handle, &settings);
    let effective = env::var("NEOMIND_HOST")
        .map(|h| h != "127.0.0.1")
        .unwrap_or(true);
    serde_json::json!({ "desired": enabled, "effective": effective, "restartRequired": enabled != effective })
}

#[tauri::command]
fn dismiss_lan_notice(app_handle: AppHandle) {
    let mut settings = read_desktop_settings(&app_handle);
    settings.lan_compat_notice_shown = true;
    write_desktop_settings(&app_handle, &settings);
}

fn validate_external_url(url: &str) -> Result<String, String> {
    let trimmed = url.trim();
    let parsed = tauri::Url::parse(trimmed).map_err(|e| format!("Invalid URL: {e}"))?;
    if parsed.scheme() != "http" && parsed.scheme() != "https" {
        return Err("Only http and https URLs are allowed".to_string());
    }
    Ok(parsed.to_string())
}

#[tauri::command]
fn open_external_url(app_handle: AppHandle, url: String) -> Result<(), String> {
    let validated = validate_external_url(&url)?;
    #[allow(deprecated)]
    tauri_plugin_shell::ShellExt::shell(&app_handle)
        .open(validated, None)
        .map_err(|e| format!("Failed to open URL: {e}"))
}

fn setup_app(app: &mut tauri::App) -> Result<(), Box<dyn std::error::Error>> {
    // Follow the OS appearance explicitly. Without this the webview's
    // effective appearance can stay light (WKWebView on macOS dark
    // systems reports prefers-color-scheme: light), which breaks the
    // frontend "system" theme mode. `None` = follow the system.
    if let Some(win) = app.get_webview_window("main") {
        let _ = win.set_theme(None);
    }

    // Env vars (`NEOMIND_DATA_DIR`, `NEOMIND_HOST`, `NEOMIND_BIND_OVERRIDE`,
    // `NEOMIND_MQTT_BIND`) and initial cwd were already set single-threaded in
    // `init_early_process_env()` at the top of `run()`. Reconcile against
    // Tauri's resolved `app_data_dir` without mutating `environ`.
    let app_data_dir = get_app_data_dir(app.handle());
    fs::create_dir_all(&app_data_dir)?;
    let _ = env::set_current_dir(&app_data_dir);

    let data_dir = app_data_dir.join("data");
    fs::create_dir_all(&data_dir)?;

    {
        let (enabled, source) = resolve_lan_policy_in(&app_data_dir);
        let mut settings = read_desktop_settings_in(&app_data_dir);
        if settings.allow_lan.is_none() {
            settings.allow_lan = Some(enabled);
            settings.lan_source = Some(source.to_string());
            write_desktop_settings_in(&app_data_dir, &settings);
        }
        info!(
            bind = if enabled { "0.0.0.0" } else { "127.0.0.1" },
            lan = enabled,
            "LAN access policy applied to embedded server"
        );
    }

    #[cfg(debug_assertions)]
    {
        info!(
            data_dir = %data_dir.display(),
            extensions_dir = %data_dir.join("extensions").display(),
            "Data directory configured (development mode)"
        );

        // Log a warning if ./data exists (might cause confusion)
        let project_data_dir = std::path::PathBuf::from("./data");
        if project_data_dir.exists() {
            info!(
                "Project ./data directory detected but will NOT be used. All data (including extensions) is stored in app data directory to ensure consistency."
            );
        }
    }

    #[cfg(not(debug_assertions))]
    {
        info!(
            data_dir = %data_dir.display(),
            "Data directory configured (production mode)"
        );
    }

    // Create tray menu (don't fail if tray creation fails)
    // Track success so the close handler below can decide whether
    // hide-to-tray is safe. On Linux WMs without StatusNotifierApplet
    // (e.g. bare i3/sway), tray creation fails; if we still hid the
    // window on close, the user would have no way to bring it back.
    let tray_created = match create_tray_menu(app) {
        Ok(tray) => {
            app.manage(TrayState { _tray: Some(tray) });
            true
        }
        Err(e) => {
            tracing::warn!(error = %e, "Tray icon creation failed; close button will exit instead of hiding");
            false
        }
    };

    // Handle window close event
    // On Windows: close button quits the app (user expectation)
    // On macOS/Linux with tray: close button hides to tray
    // On macOS/Linux without tray: let the close proceed normally
    //   (macOS: app keeps running, Dock click reopens via RunEvent::Reopen;
    //    Linux: app exits, user relaunches — better than an invisible window.)
    if let Some(window) = app.get_webview_window("main") {
        let window_clone = window.clone();
        #[cfg(target_os = "windows")]
        let app_handle = app.handle().clone();
        window.on_window_event(move |event| {
            if let tauri::WindowEvent::CloseRequested { api, .. } = event {
                #[cfg(target_os = "windows")]
                {
                    // On Windows, close button should quit the app
                    // Use exit(0) to trigger proper ExitRequested event
                    api.prevent_close(); // Let Tauri handle the exit
                    app_handle.exit(0);
                }
                #[cfg(not(target_os = "windows"))]
                {
                    if tray_created {
                        // Tray exists — safe to hide; user can re-open via tray icon.
                        api.prevent_close();
                        let _ = window_clone.hide();
                    }
                    // else: fall through, allow normal close.
                }
            }
        });
    }

    // Listen for Dock/taskbar clicks
    let app_handle = app.handle().clone();
    let handle_for_focus = app_handle.clone();
    let _ = app.listen("tauri://focus", move |_| {
        show_main_window(&handle_for_focus);
    });

    // Start server
    let state = app.state::<ServerState>();
    if let Err(e) = start_axum_server(state, &app_handle) {
        eprintln!("Failed to start server: {}", e);
    }

    // Poll until the backend server is accepting connections, then emit "backend-ready"
    let handle_for_ready = app_handle.clone();
    std::thread::spawn(move || {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_io()
            .enable_time()
            .build()
            .expect("health check runtime");
        rt.block_on(async {
            for _ in 0..50 {
                tokio::time::sleep(std::time::Duration::from_millis(200)).await;
                if tokio::net::TcpStream::connect("127.0.0.1:9375")
                    .await
                    .is_ok()
                {
                    let _ = handle_for_ready.emit(
                        "backend-ready",
                        serde_json::json!({
                            "status": "ready",
                            "port": 9375
                        }),
                    );
                    return;
                }
            }
            // Timeout — emit anyway so the frontend doesn't hang
            let _ = handle_for_ready.emit(
                "backend-ready",
                serde_json::json!({
                    "status": "timeout",
                    "port": 9375
                }),
            );
        });
    });

    Ok(())
}

fn main() {
    // CLI pre-dispatch: the desktop binary carries the full neomind-cli-ops
    // dispatch surface (linked for the agent's shell tool), but main() never
    // looked at argv — every `neomind-tauri dashboard list` was swallowed as
    // a GUI launch argument and exited 0 with NO output (the silent-exit
    // trap; the same binary IS the desktop's `neomind` CLI entry). When
    // argv names a known data subcommand, run it in-process against the
    // desktop data dir and exit with the CLI's exit-code contract (0 ok /
    // 3 operation-failed / 2 parse). Serve and unknown/empty argv fall
    // through to the normal GUI boot.
    if let Some(code) = cli_dispatch::maybe_run_cli(std::env::args().collect()) {
        std::process::exit(code);
    }
    run()
}

/// One-shot CLI dispatch for `main`. `None` = no CLI subcommand (or one the
/// GUI must own, like `serve` / `chat`) — fall through to the app.
mod cli_dispatch {
    /// Subcommands that must NOT run in-process (side-effecting, interactive,
    /// or local-only per dispatch()); when argv[1] is one of these, the
    /// desktop app behaves as before (GUI boot — `serve` is a legit way to
    /// start the bundled server).
    ///
    /// api-key/user are NOT here anymore: dispatch() serves them in-process
    /// (HTTP endpoint / auth redb). When they were GUI_OWNED, the desktop
    /// `neomind` alias made every agent shell call land here → GUI boot →
    /// single-instance swallow → exit 0 with NO output — a fake success.
    const GUI_OWNED: &[&str] = &[
        "serve",
        "prompt",
        "chat",
        "list-models",
        "health",
        "logs",
        "check-update",
        "upgrade",
        "uninstall",
    ];

    pub fn maybe_run_cli(argv: Vec<String>) -> Option<i32> {
        // argv[0] = program path; a bare launch (no args) is the GUI.
        if argv.len() < 2 {
            return None;
        }
        let sub = argv[1].as_str();
        // Top-level version/help: without this they'd fall to a GUI boot
        // that the single-instance lock silently swallows — exit 0, no
        // output, the exact silent-exit trap this dispatcher exists to fix.
        match sub {
            "--version" | "-V" => {
                println!("neomind {} (desktop)", env!("CARGO_PKG_VERSION"));
                return Some(0);
            }
            "--help" | "-h" => {
                println!(
                    "NeoMind {} — desktop app + CLI.\n\
                     No arguments launches the app. Data subcommands run in-process:\n\
                       neomind dashboard|device|agent|rule|transform|widget|extension|message|data ...\n\
                     serve/chat/logs are handled by the app or a full CLI install; \
                     extension-local and reset-password subcommands need the full CLI.",
                    env!("CARGO_PKG_VERSION")
                );
                return Some(0);
            }
            _ => {}
        }
        if GUI_OWNED.contains(&sub) {
            return None;
        }
        // Only dispatch argv that names a plausible subcommand (first token
        // looks like a CLI word, not a file path / flag — the OS may hand us
        // document paths or tauri dev flags on normal launches). Backslash
        // matters on Windows paths specifically; on Unix it's legal in
        // filenames but never starts a subcommand we know.
        if sub.starts_with('-') || sub.contains('/') || sub.contains('.') || sub.contains('\\') {
            return None;
        }

        // Windows GUI-subsystem builds have NO console: stdout/stderr are
        // detached from the parent even when launched from a terminal, so a
        // data subcommand would run and print into the void (exit 0, no
        // output — the fake-success shape). Attach to the PARENT's console
        // and reopen the standard handles over CONOUT$ before dispatch.
        // Not runtime-verifiable on macOS — the pattern is the documented
        // AttachConsole dance; no-op attaches (launched from Explorer)
        // simply leave output detached as before.
        #[cfg(target_os = "windows")]
        {
            #[link(name = "kernel32")]
            unsafe extern "system" {
                fn AttachConsole(dw_process_id: usize) -> i32;
                fn CreateFileW(
                    lpfilename: *const u16,
                    dwdesiredaccess: u32,
                    dwsharemode: u32,
                    lpsecurityattributes: *const core::ffi::c_void,
                    dwcreationdisposition: u32,
                    dwflagsandattributes: u32,
                    htemplatefile: *mut core::ffi::c_void,
                ) -> *mut core::ffi::c_void;
            }
            #[link(name = "msvcrt")]
            unsafe extern "system" {
                fn _open_osfhandle(osfhandle: isize, flags: i32) -> i32;
                fn _dup2(fd1: i32, fd2: i32) -> i32;
            }
            const ATTACH_PARENT_PROCESS: usize = usize::MAX;
            const GENERIC_WRITE: u32 = 0x4000_0000;
            const FILE_SHARE_WRITE: u32 = 0x2;
            const OPEN_EXISTING: u32 = 3;
            unsafe {
                if AttachConsole(ATTACH_PARENT_PROCESS) != 0 {
                    // Reopen 1/2 onto CONOUT$: the inherited handles point at
                    // the (nonexistent) creating console, not the parent's.
                    let path: Vec<u16> = "CONOUT$\0".encode_utf16().collect();
                    let handle = CreateFileW(
                        path.as_ptr(),
                        GENERIC_WRITE,
                        FILE_SHARE_WRITE,
                        std::ptr::null(),
                        OPEN_EXISTING,
                        0,
                        std::ptr::null_mut(),
                    );
                    // INVALID_HANDLE_VALUE (-1), not null, is the failure sentry.
                    if handle as isize != -1 {
                        let dup = _open_osfhandle(handle as isize, 0);
                        if dup >= 0 {
                            let _ = _dup2(dup, 1);
                            let _ = _dup2(dup, 2);
                        }
                    }
                }
            }
        }

        // Minimal async runtime for the dispatch call.
        let rt = match tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
        {
            Ok(rt) => rt,
            Err(e) => {
                eprintln!("cli dispatch runtime: {e}");
                return None;
            }
        };
        let tokenized: Vec<String> = argv[1..].to_vec();
        let argv_full = std::iter::once("neomind".to_string())
            .chain(tokenized)
            .collect::<Vec<_>>();
        match rt.block_on(neomind_cli_ops::dispatch::dispatch(&argv_full)) {
            Ok(resp) => {
                // Honor global `--json` / `--format` the same as the CLI binary
                // (env `NEOMIND_JSON=1` remains a fallback inside the helper).
                let fmt = neomind_cli_ops::dispatch::output_format_for_argv(&argv_full);
                // format_output is pure — printing is the caller's job (the
                // old print-inside-format double-printed for callers that
                // print the return, like this one).
                print!("{}", neomind_cli_ops::output::format_output(&resp, fmt));
                Some(if resp.success { 0 } else { 3 })
            }
            Err(neomind_cli_ops::dispatch::DispatchError::Parse(msg)) => {
                eprintln!("{msg}");
                Some(2)
            }
            Err(neomind_cli_ops::dispatch::DispatchError::NotInProcess) => {
                // Local-only subcommands (extension create/build/validate,
                // user reset-password) have no in-process implementation and
                // no subprocess fallback here — the desktop `neomind` alias
                // points at THIS binary, so "fall back to a subprocess"
                // would recurse into another GUI boot. Say so explicitly:
                // the agent reads this stderr and can pick another route.
                eprintln!(
                    "error: this subcommand needs the full neomind CLI install \
                     (it manages local files/processes the desktop in-process \
                     dispatch cannot reach). For extension scaffolding use the \
                     NeoMind-Extensions toolchain, or run against a server install."
                );
                Some(1)
            }
            Err(e) => {
                eprintln!("{e}");
                Some(1)
            }
        }
    }
}

#[cfg(test)]
mod external_url_tests {
    use super::validate_external_url;

    #[test]
    fn accepts_http_and_https_urls() {
        assert_eq!(
            validate_external_url(" https://wiki.camthink.ai/docs/neomind/user-guide/ai-chat/#chat-from-telegram--feishu-im-bridges ")
                .unwrap(),
            "https://wiki.camthink.ai/docs/neomind/user-guide/ai-chat/#chat-from-telegram--feishu-im-bridges"
        );
        assert_eq!(
            validate_external_url("http://example.com/path?a=1").unwrap(),
            "http://example.com/path?a=1"
        );
    }

    #[test]
    fn rejects_non_http_and_empty_urls() {
        assert!(validate_external_url("file:///etc/passwd").is_err());
        assert!(validate_external_url("javascript:alert(1)").is_err());
        assert!(validate_external_url("").is_err());
        assert!(validate_external_url("   ").is_err());
    }
}

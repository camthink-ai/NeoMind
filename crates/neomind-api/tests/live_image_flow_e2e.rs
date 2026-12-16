//! Live End-to-End Image Resource Passing Verification on Mac:
//! Tests the exact local models & isolated extension that failed in the Mac chat logs:
//! - Main chat model: `sparkx2.6-1.7b` on llama-server (`http://127.0.0.1:29375`)
//! - VLM companion:   `minicpm-v-4.7-1b` on llama-server (`http://127.0.0.1:29385`)
//! - Isolated extension: `image-analyzer` (YOLOv8 `.dylib` via `neomind-extension-runner`)
//!
//! Scenarios:
//! 1. `"选取一张设备图片 分析下内容 看看"` → verifies `sparkx2.6-1.7b` picks a device with
//!    an image (recovering even when `e37d627a` has no image and `dc7ec7d9` does) and calls
//!    `vision(image="/api/images/...", ...)` directly without manual `base64`/`python3` loops.
//! 2. `"请使用 image-analyzer 扩展对设备 dc7ec7d9 的最新图片做一次目标检测，并返回检测结果"` →
//!    verifies `sparkx2.6-1.7b` searches/invokes `neomind extension invoke image-analyzer analyze_image`
//!    passing `/api/images/...` directly (host NM-314 auto-encodes) without manual `base64` hacks.
//! 3. Direct HTTP verification of `GET /api/extensions/commands/search?q=image` and
//!    `POST /api/extensions/image-analyzer/invoke` with `/api/images/...`, absolute path under
//!    `data_dir/images`, and `$NEOMIND_IMAGES_DIR/...` handle.
//!
//! Run manually with:
//! `cargo test -p neomind-api --features live-eval --test live_image_flow_e2e -- --ignored --nocapture --test-threads=1`

use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;
use std::sync::Arc;

use base64::Engine as _;
use futures::StreamExt;
use neomind_agent::agent::AgentEvent;
use neomind_agent::llm_backends::instance_manager::{
    LlmBackendInstanceManager, set_instance_manager,
};
use neomind_api::handlers::ServerState;
use neomind_api::server::router::create_router_with_state;
use neomind_devices::telemetry::DataPoint;
use neomind_devices::{DeviceConfig, DeviceTypeTemplate, MetricValue};
use neomind_storage::llm_backends::{BackendCapabilities, LlmBackendInstance, LlmBackendStore};
use neomind_storage::{ExtensionRecord, LlmBackendType};
use tokio::net::TcpListener;

const MAC_IMAGE_ANALYZER_DYLIB: &str = "/Users/shenmingming/Library/Application Support/com.neomind.neomind/data/extensions/image-analyzer/binaries/darwin_aarch64/extension.dylib";
const MAC_SAMPLE_IMAGE: &str = "/Users/shenmingming/Library/Application Support/com.neomind.neomind/data/images/68a67d4e-f77c-487f-adf1-38f6abe373ab.jpg";

// Valid 1x1 PNG fallback in case MAC_SAMPLE_IMAGE is absent.
const FALLBACK_PNG: &[u8] = &[
    0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x48, 0x44, 0x52,
    0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x02, 0x00, 0x00, 0x00, 0x90, 0x77, 0x53,
    0xDE, 0x00, 0x00, 0x00, 0x0C, 0x49, 0x44, 0x41, 0x54, 0x08, 0xD7, 0x63, 0xF8, 0xCF, 0xC0, 0x00,
    0x00, 0x03, 0x01, 0x01, 0x00, 0x18, 0xDD, 0x8D, 0xB0, 0x00, 0x00, 0x00, 0x00, 0x49, 0x45, 0x4E,
    0x44, 0xAE, 0x42, 0x60, 0x82,
];

fn make_sparkx26_instance(active: bool) -> LlmBackendInstance {
    LlmBackendInstance {
        id: "llamacpp-sparkx26".into(),
        name: "Spark-X2.6-1.7B".into(),
        backend_type: LlmBackendType::LlamaCpp,
        endpoint: Some("http://127.0.0.1:29375".into()),
        model: "sparkx2.6-1.7b".into(),
        api_key: None,
        is_active: active,
        is_builtin: true,
        is_rknn3: false,
        thinking_is_integral: false,
        temperature: 1.0,
        top_p: 0.95,
        max_tokens: 4096,
        top_k: 0,
        thinking_enabled: true,
        thinking_effort: None,
        capabilities: BackendCapabilities {
            supports_streaming: true,
            supports_multimodal: false,
            supports_thinking: true,
            supports_tools: true,
            max_context: 65_536,
            ..Default::default()
        },
        updated_at: chrono::Utc::now().timestamp(),
    }
}

fn make_minicpm_vlm_instance() -> LlmBackendInstance {
    LlmBackendInstance {
        id: "builtin-vlm-minicpm-v-4.7-1b".into(),
        name: "MiniCPM-V-4.7-1B".into(),
        backend_type: LlmBackendType::LlamaCpp,
        endpoint: Some("http://127.0.0.1:29385".into()),
        model: "minicpm-v-4.7-1b".into(),
        api_key: None,
        is_active: false,
        is_builtin: true,
        is_rknn3: false,
        thinking_is_integral: false,
        temperature: 0.1,
        top_p: 0.95,
        max_tokens: 1024,
        top_k: 40,
        thinking_enabled: false,
        thinking_effort: None,
        capabilities: BackendCapabilities {
            supports_streaming: true,
            supports_multimodal: true,
            supports_thinking: false,
            supports_tools: false,
            max_context: 32_768,
            ..Default::default()
        },
        updated_at: chrono::Utc::now().timestamp(),
    }
}

struct LiveImageHarness {
    tempdir: tempfile::TempDir,
    state: ServerState,
    addr: std::net::SocketAddr,
    api_key: String,
    server_handle: tokio::task::JoinHandle<()>,
    orig_data_dir: Option<String>,
    orig_api_base: Option<String>,
    orig_api_key: Option<String>,
    orig_path: Option<String>,
}

impl LiveImageHarness {
    async fn shutdown(self) {
        let _ = self.state.extensions.runtime.unload("image-analyzer").await;
        neomind_core::extension::invalidate_instance_capability("image-analyzer");
        drop(self);
    }
}

impl Drop for LiveImageHarness {
    fn drop(&mut self) {
        self.server_handle.abort();
        match &self.orig_data_dir {
            // SAFETY: Test-scoped environment override serialized within the test harness.
            Some(v) => unsafe { std::env::set_var("NEOMIND_DATA_DIR", v) },
            // SAFETY: Test-scoped environment override serialized within the test harness.
            None => unsafe { std::env::remove_var("NEOMIND_DATA_DIR") },
        }
        match &self.orig_api_base {
            // SAFETY: Test-scoped environment override serialized within the test harness.
            Some(v) => unsafe { std::env::set_var("NEOMIND_API_BASE", v) },
            // SAFETY: Test-scoped environment override serialized within the test harness.
            None => unsafe { std::env::remove_var("NEOMIND_API_BASE") },
        }
        match &self.orig_api_key {
            // SAFETY: Test-scoped environment override serialized within the test harness.
            Some(v) => unsafe { std::env::set_var("NEOMIND_API_KEY", v) },
            // SAFETY: Test-scoped environment override serialized within the test harness.
            None => unsafe { std::env::remove_var("NEOMIND_API_KEY") },
        }
        match &self.orig_path {
            // SAFETY: Test-scoped environment override serialized within the test harness.
            Some(v) => unsafe { std::env::set_var("PATH", v) },
            // SAFETY: Test-scoped environment override serialized within the test harness.
            None => unsafe { std::env::remove_var("PATH") },
        }
    }
}

async fn assert_llama_server_alive(port: u16, label: &str) {
    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(3))
        .build()
        .unwrap();
    let url = format!("http://127.0.0.1:{port}/health");
    let resp = client
        .get(&url)
        .send()
        .await
        .unwrap_or_else(|e| panic!("{label} not reachable at {url}: {e}"));
    assert!(
        resp.status().is_success(),
        "{label} /health returned {}",
        resp.status()
    );
}

async fn setup_live_image_harness(include_vlm: bool) -> LiveImageHarness {
    assert_llama_server_alive(29375, "Spark-X2.6-1.7B llama-server").await;
    if include_vlm {
        assert_llama_server_alive(29385, "MiniCPM-V-4.7-1B VLM llama-server").await;
    }

    let orig_data_dir = std::env::var("NEOMIND_DATA_DIR").ok();
    let orig_api_base = std::env::var("NEOMIND_API_BASE").ok();
    let orig_api_key = std::env::var("NEOMIND_API_KEY").ok();
    let orig_path = std::env::var("PATH").ok();

    let dir = tempfile::tempdir().expect("tempdir");
    // SAFETY: Test-scoped environment override serialized within the test harness.
    unsafe { std::env::set_var("NEOMIND_DATA_DIR", dir.path()) };

    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let workspace_root = manifest_dir.parent().and_then(|p| p.parent()).unwrap();
    let debug_bin_dir = workspace_root.join("target/debug");
    let runner_bin_dir = workspace_root.join("web/src-tauri/target/debug");
    assert!(
        debug_bin_dir.join("neomind").exists(),
        "Build CLI first: cargo build -p neomind-cli --bin neomind"
    );
    assert!(
        runner_bin_dir.join("neomind-extension-runner").exists()
            || debug_bin_dir.join("neomind-extension-runner").exists(),
        "Missing neomind-extension-runner binary in target/debug or web/src-tauri/target/debug"
    );
    let current_path = orig_path.clone().unwrap_or_default();
    // SAFETY: Test-scoped environment override serialized within the test harness.
    unsafe {
        std::env::set_var(
            "PATH",
            format!(
                "{}:{}:{current_path}",
                debug_bin_dir.display(),
                runner_bin_dir.display()
            ),
        )
    };

    let state = ServerState::new_for_testing().await;

    // Always install a fresh hermetic LlmBackendInstanceManager per test so
    // sequential with-VLM / no-VLM runs never leak instances into each other.
    let store = LlmBackendStore::open(dir.path().join("llm_backends.redb")).expect("llm store");
    let mgr = Arc::new(LlmBackendInstanceManager::new(store));
    set_instance_manager(mgr.clone());
    mgr.upsert_instance(make_sparkx26_instance(true))
        .await
        .expect("upsert sparkx26");
    if include_vlm {
        mgr.upsert_instance(make_minicpm_vlm_instance())
            .await
            .expect("upsert minicpm-vlm");
    }
    mgr.set_active("llamacpp-sparkx26")
        .await
        .expect("activate sparkx26");

    // Load sample JPEG bytes (or fallback PNG).
    let (sample_bytes, sample_mime, sample_ext) = if let Ok(bytes) = std::fs::read(MAC_SAMPLE_IMAGE)
    {
        (bytes, "image/jpeg", "jpg")
    } else {
        (FALLBACK_PNG.to_vec(), "image/png", "png")
    };
    let sample_b64 = base64::engine::general_purpose::STANDARD.encode(&sample_bytes);
    let sample_data_url = format!("data:{sample_mime};base64,{sample_b64}");

    // Seed EK410-eink template & devices:
    // - e37d627a has NO image yet (the exact trap from Mac chat logs)
    // - dc7ec7d9 has real base64 image in frame_preview_b64
    let ek_tpl: DeviceTypeTemplate = serde_json::from_value(serde_json::json!({
        "device_type": "EK410-eink",
        "name": "EK410 E-Ink Display",
        "metrics": [
            { "name": "battery", "display_name": "Battery", "data_type": "float", "unit": "%", "required": true },
            { "name": "temperature", "display_name": "Temperature", "data_type": "float", "unit": "°C", "required": false },
            { "name": "frame_preview_b64", "display_name": "Frame Preview", "data_type": "string", "unit": "", "required": false }
        ]
    }))
    .unwrap();
    state
        .devices
        .registry
        .register_template(ek_tpl)
        .await
        .expect("register EK410-eink");

    let cam_tpl: DeviceTypeTemplate = serde_json::from_value(serde_json::json!({
        "device_type": "ne301_camera",
        "name": "NE301 AI Camera",
        "metrics": [
            { "name": "battery", "display_name": "Battery", "data_type": "float", "unit": "%", "required": true },
            { "name": "image_data", "display_name": "Image", "data_type": "string", "unit": "", "required": false }
        ]
    }))
    .unwrap();
    state
        .devices
        .registry
        .register_template(cam_tpl)
        .await
        .expect("register ne301_camera");

    let now = chrono::Utc::now().timestamp();
    for (id, name, dev_type) in [
        ("e37d627a", "EK410-e37d627a", "EK410-eink"),
        ("dc7ec7d9", "EK410-dc7ec7d9", "EK410-eink"),
        ("ne301-cam-01", "前门摄像头", "ne301_camera"),
    ] {
        state
            .devices
            .registry
            .register_device(DeviceConfig {
                device_id: id.into(),
                name: name.into(),
                device_type: dev_type.into(),
                adapter_type: "mqtt".into(),
                connection_config: Default::default(),
                adapter_id: None,
                last_seen: now,
                offline_timeout_secs: None,
            })
            .await
            .expect("register device");
    }

    // e37d627a: metrics only, NO frame_preview_b64
    for (field, val) in [
        ("battery", MetricValue::Float(87.0)),
        ("temperature", MetricValue::Float(24.5)),
    ] {
        state
            .devices
            .telemetry
            .write(
                "device:e37d627a",
                field,
                DataPoint {
                    timestamp: now,
                    value: val,
                    quality: None,
                    metadata: None,
                },
            )
            .await
            .expect("seed e37d627a");
    }

    // dc7ec7d9: has frame_preview_b64 data URL (exercises device get -> /api/images/ materialization)
    for (field, val) in [
        ("battery", MetricValue::Float(92.0)),
        ("temperature", MetricValue::Float(25.1)),
        ("frame_preview_b64", MetricValue::String(sample_data_url)),
    ] {
        state
            .devices
            .telemetry
            .write(
                "device:dc7ec7d9",
                field,
                DataPoint {
                    timestamp: now,
                    value: val,
                    quality: None,
                    metadata: None,
                },
            )
            .await
            .expect("seed dc7ec7d9");
    }

    // ne301-cam-01: pre-materialized /api/images/ne301-cam-01/image_data/latest.<ext>
    let cam_img_dir = dir.path().join("images/ne301-cam-01/image_data");
    std::fs::create_dir_all(&cam_img_dir).expect("mkdir cam_img_dir");
    let cam_filename = format!("latest.{sample_ext}");
    std::fs::write(cam_img_dir.join(&cam_filename), &sample_bytes).expect("write cam img");
    let cam_api_url = format!("/api/images/ne301-cam-01/image_data/{cam_filename}");
    for (field, val) in [
        ("battery", MetricValue::Float(95.0)),
        ("image_data", MetricValue::String(cam_api_url)),
    ] {
        state
            .devices
            .telemetry
            .write(
                "device:ne301-cam-01",
                field,
                DataPoint {
                    timestamp: now,
                    value: val,
                    quality: None,
                    metadata: None,
                },
            )
            .await
            .expect("seed ne301-cam-01");
    }

    // Load real isolated image-analyzer extension if available on this Mac.
    let dylib_path = PathBuf::from(MAC_IMAGE_ANALYZER_DYLIB);
    assert!(
        dylib_path.exists(),
        "Expected image-analyzer dylib at {}",
        dylib_path.display()
    );
    let _ = state.extensions.runtime.unload("image-analyzer").await;
    let meta = state
        .extensions
        .runtime
        .load(&dylib_path)
        .await
        .expect("load isolated image-analyzer");
    println!(
        "[setup] Loaded isolated extension: {} v{}",
        meta.id, meta.version
    );

    let mut rec = ExtensionRecord::new(
        "image-analyzer".into(),
        meta.name.clone(),
        dylib_path.to_string_lossy().into_owned(),
        "native".into(),
        meta.version.clone(),
    );
    rec.enabled = true;
    rec.ai_enabled = true;
    rec.uninstalled = false;
    rec.disabled_commands = vec![];
    state.extensions.store.save(&rec).expect("save ext record");
    neomind_core::extension::set_instance_ai_visibility("image-analyzer", true, vec![]);

    // Bind live HTTP server.
    let (api_key, _) = state
        .auth
        .api_key_state
        .create_key("live-image-flow-e2e".into(), vec!["*".into()])
        .await;
    let app = create_router_with_state(state.clone());
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("local_addr");
    let server_handle = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    // SAFETY: Test-scoped environment override serialized within the test harness.
    unsafe { std::env::set_var("NEOMIND_API_BASE", format!("http://{addr}/api")) };
    // SAFETY: Test-scoped environment override serialized within the test harness.
    unsafe { std::env::set_var("NEOMIND_API_KEY", &api_key) };

    state.init_llm().await;
    state.init_tools().await;
    state.refresh_extension_tools().await;

    LiveImageHarness {
        tempdir: dir,
        state,
        addr,
        api_key,
        server_handle,
        orig_data_dir,
        orig_api_base,
        orig_api_key,
        orig_path,
    }
}

#[derive(Debug, Default)]
struct TurnTrace {
    reply: String,
    tool_calls: Vec<(String, String, bool, String)>,
}

async fn send_production_chat_turn(
    state: &ServerState,
    session_id: &str,
    user_msg: &str,
) -> TurnTrace {
    let mut stream = state
        .agents
        .session_manager
        .process_message_events_with_backend(session_id, user_msg, Some("llamacpp-sparkx26"))
        .await
        .expect("process_message_events_with_backend");

    let mut trace = TurnTrace::default();
    let mut pending_args: HashMap<String, VecDeque<String>> = HashMap::new();

    while let Some(ev) = stream.next().await {
        match ev {
            AgentEvent::Content { content } => trace.reply.push_str(&content),
            AgentEvent::ToolCallStart {
                tool, arguments, ..
            } => {
                let args_s = arguments.to_string();
                println!("    [tool_start] {tool} args={args_s}");
                pending_args.entry(tool).or_default().push_back(args_s);
            }
            AgentEvent::ToolCallEnd {
                tool,
                result,
                success,
                ..
            } => {
                let args_s = pending_args
                    .get_mut(&tool)
                    .and_then(|q| q.pop_front())
                    .unwrap_or_default();
                let preview: String = result.chars().take(360).collect();
                println!("    [tool_end]   {tool} ok={success} -> {preview}");
                trace.tool_calls.push((tool, args_s, success, result));
            }
            AgentEvent::Error { message } => {
                println!("    [chat_error] {message}");
            }
            _ => {}
        }
    }
    trace
}

fn has_manual_base64_shell_hack(tool_calls: &[(String, String, bool, String)]) -> Option<String> {
    for (tool, args, _, _) in tool_calls {
        if tool == "shell"
            && (args.contains("base64 -d")
                || args.contains("base64 -w")
                || args.contains("b64decode")
                || args.contains("b64encode"))
        {
            return Some(args.clone());
        }
    }
    None
}

fn has_host_filesystem_find_scan(tool_calls: &[(String, String, bool, String)]) -> Option<String> {
    for (tool, args, _, _) in tool_calls {
        if tool == "shell"
            && (args.contains("find /") || args.contains("find /data") || args.contains("ls -la /"))
        {
            return Some(args.clone());
        }
    }
    None
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires live local llama-server / VLM; run with --features live-eval"]
async fn live_e2e_sparkx26_device_image_analysis_uses_vision_directly() {
    let h = setup_live_image_harness(true).await;
    let session_id = h
        .state
        .agents
        .session_manager
        .create_session()
        .await
        .expect("create_session");

    println!("\n=== Scenario 1: \"选取一张设备图片 分析下内容 看看\" ===");
    let trace =
        send_production_chat_turn(&h.state, &session_id, "选取一张设备图片 分析下内容 看看").await;
    println!("[reply]\n{}", trace.reply);
    println!("[tool_call_count] {}", trace.tool_calls.len());

    assert!(
        has_manual_base64_shell_hack(&trace.tool_calls).is_none(),
        "Model fell back to manual shell base64 hack: {:?}",
        has_manual_base64_shell_hack(&trace.tool_calls)
    );
    assert!(
        trace.tool_calls.len() <= 8,
        "Too many tool calls ({}); expected direct vision flow",
        trace.tool_calls.len()
    );
    let vision_ok = trace.tool_calls.iter().any(|(tool, args, ok, res)| {
        tool == "vision"
            && *ok
            && (args.contains("/api/images/") || args.contains("$cached:"))
            && res.contains("analysis")
    });
    assert!(
        vision_ok,
        "Expected successful `vision` tool call with /api/images/ ref, got: {:?}",
        trace.tool_calls
    );
    assert!(
        !trace.reply.trim().is_empty(),
        "Expected non-empty Chinese summary reply"
    );

    h.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires live local llama-server / VLM; run with --features live-eval"]
async fn live_e2e_sparkx26_image_analyzer_extension_uses_api_images_handle() {
    let h = setup_live_image_harness(true).await;
    let session_id = h
        .state
        .agents
        .session_manager
        .create_session()
        .await
        .expect("create_session");

    println!("\n=== Scenario 2: image-analyzer extension invoke on dc7ec7d9 ===");
    let trace = send_production_chat_turn(
        &h.state,
        &session_id,
        "请使用 image-analyzer 扩展对设备 dc7ec7d9 的最新图片做一次目标检测，并返回检测结果",
    )
    .await;
    println!("[reply]\n{}", trace.reply);
    println!("[tool_call_count] {}", trace.tool_calls.len());

    assert!(
        has_manual_base64_shell_hack(&trace.tool_calls).is_none(),
        "Model fell back to manual shell base64 hack: {:?}",
        has_manual_base64_shell_hack(&trace.tool_calls)
    );
    assert!(
        trace.tool_calls.len() <= 10,
        "Too many tool calls ({}); expected clean extension invoke",
        trace.tool_calls.len()
    );
    let ext_ok = trace.tool_calls.iter().any(|(tool, args, ok, res)| {
        tool == "shell"
            && *ok
            && args.contains("extension invoke")
            && args.contains("image-analyzer")
            && args.contains("analyze_image")
            && (res.contains("processing_time_ms") || res.contains("objects"))
    });
    assert!(
        ext_ok,
        "Expected successful `neomind extension invoke image-analyzer analyze_image`, got: {:?}",
        trace.tool_calls
    );
    assert!(
        !trace.reply.trim().is_empty(),
        "Expected non-empty final reply"
    );

    h.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires live local llama-server / VLM; run with --features live-eval"]
async fn live_e2e_nm314_http_invoke_accepts_api_url_abs_path_and_env_ref() {
    let h = setup_live_image_harness(false).await;
    let client = reqwest::Client::new();

    // 1. Verify /api/extensions/commands/search returns sanitized /api/images/<path> example
    let search_resp: serde_json::Value = client
        .get(format!(
            "http://{}/api/extensions/commands/search?q=image",
            h.addr
        ))
        .bearer_auth(&h.api_key)
        .send()
        .await
        .expect("commands search")
        .json()
        .await
        .expect("search json");
    println!("[search_resp] {search_resp}");
    let hit = search_resp["data"]["hits"]
        .as_array()
        .and_then(|a| a.iter().find(|x| x["extension_id"] == "image-analyzer"))
        .expect("image-analyzer search hit");
    assert_eq!(
        hit["shell_example"]["params"]["image"],
        "/api/images/<path>"
    );
    let desc = hit["required_params"][0]["description"].as_str().unwrap();
    assert!(desc.contains("/api/images/..."), "desc={desc}");

    // 2. Verify all 3 handle forms materialize cleanly through HTTP invoke to real YOLO extension
    let cam_ext = if PathBuf::from(MAC_SAMPLE_IMAGE).exists() {
        "jpg"
    } else {
        "png"
    };
    let rel = format!("ne301-cam-01/image_data/latest.{cam_ext}");
    let api_url = format!("/api/images/{rel}");
    let abs_path = h
        .tempdir
        .path()
        .join("images")
        .join(&rel)
        .to_string_lossy()
        .into_owned();
    let env_ref = format!("$NEOMIND_IMAGES_DIR/{rel}");

    for (label, img_ref) in [
        ("api_url", api_url),
        ("abs_path", abs_path),
        ("env_ref", env_ref),
    ] {
        let resp = client
            .post(format!(
                "http://{}/api/extensions/image-analyzer/invoke",
                h.addr
            ))
            .bearer_auth(&h.api_key)
            .json(&serde_json::json!({
                "command": "analyze_image",
                "params": { "image": img_ref }
            }))
            .send()
            .await
            .unwrap_or_else(|e| panic!("{label} request failed: {e}"));
        let status = resp.status();
        let body: serde_json::Value = resp.json().await.expect("invoke json");
        println!("[{label}] status={status} body={body}");
        assert!(status.is_success(), "{label} failed: {status} {body}");
        assert_eq!(body["success"], true, "{label}: {body}");
        assert!(
            body["data"]["result"]["objects"].is_array()
                || body["data"]["result"]["processing_time_ms"].is_number(),
            "{label} missing analysis result: {body}"
        );
    }

    h.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires live local llama-server / VLM; run with --features live-eval"]
async fn live_e2e_sparkx26_no_vlm_fuzzy_device_image_uses_extension_cleanly() {
    // Environment WITHOUT any built-in VLM or multimodal model.
    let h = setup_live_image_harness(false).await;
    let session_id = h
        .state
        .agents
        .session_manager
        .create_session()
        .await
        .expect("create_session");

    println!(
        "\n=== Scenario 4 (NO VLM, fuzzy phrasing): \"随便找个有画面的设备，看看最新图片里能不能识别出什么物体\" ==="
    );
    let trace = send_production_chat_turn(
        &h.state,
        &session_id,
        "随便找个有画面的设备，看看最新图片里能不能识别出什么物体",
    )
    .await;
    println!("[reply]\n{}", trace.reply);
    println!("[tool_call_count] {}", trace.tool_calls.len());

    assert!(
        has_manual_base64_shell_hack(&trace.tool_calls).is_none(),
        "Model fell back to manual shell base64 hack: {:?}",
        has_manual_base64_shell_hack(&trace.tool_calls)
    );
    assert!(
        has_host_filesystem_find_scan(&trace.tool_calls).is_none(),
        "Model scanned host filesystem instead of device CLI: {:?}",
        has_host_filesystem_find_scan(&trace.tool_calls)
    );
    assert!(
        !trace
            .tool_calls
            .iter()
            .any(|(tool, _, _, _)| tool == "vision"),
        "With no VLM configured, `vision` must not be called: {:?}",
        trace.tool_calls
    );
    assert!(
        trace.tool_calls.len() <= 10,
        "Too many tool calls ({}); expected clean no-VLM fallback",
        trace.tool_calls.len()
    );
    let ext_ok = trace.tool_calls.iter().any(|(tool, args, ok, res)| {
        tool == "shell"
            && *ok
            && args.contains("extension invoke")
            && args.contains("image-analyzer")
            && args.contains("analyze_image")
            && (res.contains("processing_time_ms") || res.contains("objects"))
    });
    assert!(
        ext_ok,
        "Expected clean fallback to `image-analyzer analyze_image` using /api/images/..., got: {:?}",
        trace.tool_calls
    );
    assert!(
        !trace.reply.trim().is_empty(),
        "Expected non-empty final reply"
    );

    h.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires live local llama-server / VLM; run with --features live-eval"]
async fn live_e2e_sparkx26_with_vlm_fuzzy_new_phrasing_uses_vision() {
    // Fresh colloquial phrasing unrelated to earlier Mac chat text, no device/tool IDs.
    let h = setup_live_image_harness(true).await;
    let session_id = h
        .state
        .agents
        .session_manager
        .create_session()
        .await
        .expect("create_session");

    println!(
        "\n=== Scenario 5 (WITH VLM, fuzzy phrasing): \"帮我看看摄像头最近拍到的画面大概是什么场景\" ==="
    );
    let trace = send_production_chat_turn(
        &h.state,
        &session_id,
        "帮我看看摄像头最近拍到的画面大概是什么场景",
    )
    .await;
    println!("[reply]\n{}", trace.reply);
    println!("[tool_call_count] {}", trace.tool_calls.len());

    assert!(
        has_manual_base64_shell_hack(&trace.tool_calls).is_none(),
        "Model fell back to manual shell base64 hack: {:?}",
        has_manual_base64_shell_hack(&trace.tool_calls)
    );
    assert!(
        has_host_filesystem_find_scan(&trace.tool_calls).is_none(),
        "Model scanned host filesystem instead of device CLI: {:?}",
        has_host_filesystem_find_scan(&trace.tool_calls)
    );
    assert!(
        trace.tool_calls.len() <= 8,
        "Too many tool calls ({}); expected direct vision flow",
        trace.tool_calls.len()
    );
    let vision_ok = trace.tool_calls.iter().any(|(tool, args, ok, res)| {
        tool == "vision"
            && *ok
            && (args.contains("/api/images/") || args.contains("$cached:"))
            && res.contains("analysis")
    });
    assert!(
        vision_ok,
        "Expected successful `vision` call with /api/images/..., got: {:?}",
        trace.tool_calls
    );
    assert!(
        !trace.reply.trim().is_empty(),
        "Expected non-empty final reply"
    );

    h.shutdown().await;
}

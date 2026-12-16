//! Live Small-Model Production Chat E2E Verification:
//! 1. Small-model Chat (`qwen3.5:4b` via Ollama and `Spark-X2.6-1.7B` via llama-server, production
//!    `SessionManager` + real built-in Skills + `ShellTool`/`SkillTool`) creating, invoking, updating,
//!    and controlling an AI Agent that writes computed metrics back to a target device.
//! 2. Small-model Chat (`qwen3.5:4b` and `Spark-X2.6-1.7B`) building a custom Dashboard from scratch
//!    (widget selection, parameter editing, data_source binding, compact `h=1` layout optimization,
//!    overlap/bounds checks).
//! 3. Ultra-small model (`lfm2.5-2.6b:latest`) spot-check comparing Chat Agent writeback + Dashboard creation capability.
//!
//! Run manually with:
//! `cargo test -p neomind-api --features live-eval --test live_small_model_chat_agent_dashboard_e2e -- --ignored --nocapture --test-threads=1`

use std::collections::HashSet;
use std::sync::Arc;

use futures::StreamExt;
use neomind_agent::agent::AgentEvent;
use neomind_agent::llm_backends::instance_manager::{
    LlmBackendInstanceManager, get_instance_manager, set_instance_manager,
};
use neomind_ai_agent::model::{
    AgentStatus, DeviceTargetRef, ExecutionStatus, ToolPolicy, TriggerSpec,
};
use neomind_api::handlers::ServerState;
use neomind_api::server::router::create_router_with_state;
use neomind_devices::telemetry::DataPoint;
use neomind_devices::{DeviceConfig, DeviceTypeTemplate, MetricValue};
use neomind_storage::LlmBackendType;
use neomind_storage::dashboards::DashboardComponent;
use neomind_storage::llm_backends::{BackendCapabilities, LlmBackendInstance, LlmBackendStore};
use tokio::net::TcpListener;

fn make_ollama_instance(
    id: &str,
    model: &str,
    multimodal: bool,
    tools: bool,
    max_context: usize,
    active: bool,
) -> LlmBackendInstance {
    LlmBackendInstance {
        id: id.into(),
        name: id.into(),
        backend_type: LlmBackendType::Ollama,
        endpoint: Some("http://127.0.0.1:11434".into()),
        model: model.into(),
        api_key: None,
        is_active: active,
        is_builtin: false,
        is_rknn3: false,
        thinking_is_integral: false,
        temperature: 0.15,
        top_p: 0.9,
        max_tokens: 2048,
        top_k: 40,
        thinking_enabled: false,
        thinking_effort: None,
        capabilities: BackendCapabilities {
            supports_streaming: true,
            supports_multimodal: multimodal,
            supports_thinking: false,
            supports_tools: tools,
            max_context,
            ..Default::default()
        },
        updated_at: chrono::Utc::now().timestamp(),
    }
}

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

struct LiveHarness {
    _tempdir: tempfile::TempDir,
    state: ServerState,
    server_handle: tokio::task::JoinHandle<()>,
}

impl Drop for LiveHarness {
    fn drop(&mut self) {
        self.server_handle.abort();
    }
}

async fn setup_live_harness(active_backend_id: &str) -> LiveHarness {
    let dir = tempfile::tempdir().expect("tempdir");
    let state = ServerState::new_for_testing().await;

    // Register local small-model instances AFTER ServerState::new_for_testing().
    let mgr = match get_instance_manager() {
        Ok(existing) => existing,
        Err(_) => {
            let store =
                LlmBackendStore::open(dir.path().join("llm_backends.redb")).expect("llm store");
            let fresh = Arc::new(LlmBackendInstanceManager::new(store));
            set_instance_manager(fresh.clone());
            fresh
        }
    };

    let qwen = make_ollama_instance(
        "ollama-qwen35",
        "qwen3.5:4b",
        true,
        true,
        262_144,
        active_backend_id == "ollama-qwen35",
    );
    mgr.upsert_instance(qwen).await.expect("upsert qwen");

    let lfm = make_ollama_instance(
        "ollama-lfm25",
        "lfm2.5-2.6b:latest",
        false,
        true,
        131_072,
        active_backend_id == "ollama-lfm25",
    );
    mgr.upsert_instance(lfm).await.expect("upsert lfm25");

    let spark = make_sparkx26_instance(active_backend_id == "llamacpp-sparkx26");
    mgr.upsert_instance(spark).await.expect("upsert sparkx26");

    mgr.set_active(active_backend_id)
        .await
        .expect("activate backend");

    // Seed realistic devices with full type templates so `neomind device list` and `device get` succeed.
    let env_tpl: DeviceTypeTemplate = serde_json::from_value(serde_json::json!({
        "device_type": "env-sensor",
        "name": "Greenhouse Environment Sensor",
        "metrics": [
            { "name": "temperature", "display_name": "Temperature", "data_type": "float", "unit": "°C", "required": true },
            { "name": "humidity", "display_name": "Humidity", "data_type": "float", "unit": "%", "required": true },
            { "name": "co2_ppm", "display_name": "CO2", "data_type": "float", "unit": "ppm", "required": false }
        ]
    }))
    .unwrap();
    state
        .devices
        .registry
        .register_template(env_tpl)
        .await
        .expect("register env-sensor");

    let meter_tpl: DeviceTypeTemplate = serde_json::from_value(serde_json::json!({
        "device_type": "power-meter",
        "name": "Smart Power Meter",
        "metrics": [
            { "name": "power_kw", "display_name": "Active Power", "data_type": "float", "unit": "kW", "required": true },
            { "name": "voltage", "display_name": "Voltage", "data_type": "float", "unit": "V", "required": true },
            { "name": "current_a", "display_name": "Current", "data_type": "float", "unit": "A", "required": false }
        ]
    }))
    .unwrap();
    state
        .devices
        .registry
        .register_template(meter_tpl)
        .await
        .expect("register power-meter");

    state
        .devices
        .registry
        .register_device(DeviceConfig {
            device_id: "greenhouse-01".into(),
            name: "1号温室传感器".into(),
            device_type: "env-sensor".into(),
            adapter_type: "mqtt".into(),
            connection_config: Default::default(),
            adapter_id: None,
            last_seen: chrono::Utc::now().timestamp(),
            offline_timeout_secs: None,
        })
        .await
        .expect("register greenhouse-01");

    state
        .devices
        .registry
        .register_device(DeviceConfig {
            device_id: "meter-main-01".into(),
            name: "主配电功率计".into(),
            device_type: "power-meter".into(),
            adapter_type: "mqtt".into(),
            connection_config: Default::default(),
            adapter_id: None,
            last_seen: chrono::Utc::now().timestamp(),
            offline_timeout_secs: None,
        })
        .await
        .expect("register meter-main-01");

    let fan_tpl: DeviceTypeTemplate = serde_json::from_value(serde_json::json!({
        "device_type": "smart-fan",
        "name": "Greenhouse Exhaust Fan",
        "metrics": [
            { "name": "power_state", "display_name": "Power State", "data_type": "string", "unit": "", "required": true },
            { "name": "speed_level", "display_name": "Speed Level", "data_type": "integer", "unit": "level", "required": false }
        ],
        "commands": [
            {
                "name": "set_power",
                "display_name": "Set Fan Power",
                "description": "Turn greenhouse exhaust fan on or off",
                "parameters": [
                    { "name": "state", "display_name": "State (on/off)", "data_type": "string", "required": true }
                ]
            },
            {
                "name": "set_speed",
                "display_name": "Set Fan Speed",
                "description": "Set fan speed level (0-3)",
                "parameters": [
                    { "name": "level", "display_name": "Level", "data_type": "integer", "min": 0.0, "max": 3.0, "required": true }
                ]
            }
        ]
    }))
    .unwrap();
    state
        .devices
        .registry
        .register_template(fan_tpl)
        .await
        .expect("register smart-fan");

    state
        .devices
        .registry
        .register_device(DeviceConfig {
            device_id: "fan-01".into(),
            name: "温室排风扇".into(),
            device_type: "smart-fan".into(),
            adapter_type: "mqtt".into(),
            connection_config: Default::default(),
            adapter_id: None,
            last_seen: chrono::Utc::now().timestamp(),
            offline_timeout_secs: None,
        })
        .await
        .expect("register fan-01");

    let now = chrono::Utc::now().timestamp();
    for (field, value) in [
        ("power_state", MetricValue::String("off".into())),
        ("speed_level", MetricValue::Integer(0)),
    ] {
        state
            .devices
            .telemetry
            .write(
                "device:fan-01",
                field,
                DataPoint {
                    timestamp: now,
                    value,
                    quality: None,
                    metadata: None,
                },
            )
            .await
            .expect("seed fan-01 telemetry");
    }

    for (idx, (temp, hum, co2, kw)) in [
        (29.8, 74.0, 880.0, 16.2),
        (30.6, 76.0, 905.0, 17.5),
        (31.5, 78.0, 920.0, 18.4),
    ]
    .into_iter()
    .enumerate()
    {
        let ts = now - ((2 - idx) as i64) * 300;
        for (dev, field, val) in [
            ("greenhouse-01", "temperature", temp),
            ("greenhouse-01", "humidity", hum),
            ("greenhouse-01", "co2_ppm", co2),
            ("meter-main-01", "power_kw", kw),
            ("meter-main-01", "voltage", 221.3),
        ] {
            state
                .devices
                .telemetry
                .write(
                    &format!("device:{dev}"),
                    field,
                    DataPoint {
                        timestamp: ts,
                        value: MetricValue::Float(val),
                        quality: None,
                        metadata: None,
                    },
                )
                .await
                .expect("seed telemetry");
        }
    }

    // Bind real HTTP API server + point `target/debug/neomind` CLI at it.
    let (api_key, _) = state
        .auth
        .api_key_state
        .create_key("live-small-model-e2e".into(), vec!["*".into()])
        .await;

    let app = create_router_with_state(state.clone());
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("local_addr");
    let server_handle = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    // Seed a real webhook notification channel via the live HTTP API so `--notify` can discover & use it.
    let client = reqwest::Client::new();
    let ch_resp = client
        .post(format!("http://{addr}/api/messages/channels"))
        .bearer_auth(&api_key)
        .json(&serde_json::json!({
            "name": "ops-alert",
            "channel_type": "webhook",
            "url": "https://hooks.example.com/ops-alert"
        }))
        .send()
        .await
        .expect("seed ops-alert channel");
    assert!(
        ch_resp.status().is_success(),
        "Failed to seed notification channel: {} {:?}",
        ch_resp.status(),
        ch_resp.text().await
    );

    let manifest_dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let workspace_root = manifest_dir.parent().and_then(|p| p.parent()).unwrap();
    let debug_bin_dir = workspace_root.join("target/debug");
    assert!(
        debug_bin_dir.join("neomind").exists(),
        "Build CLI first: cargo build -p neomind-cli --bin neomind"
    );

    let orig_path = std::env::var("PATH").unwrap_or_default();
    let debug_bin_str = debug_bin_dir.to_string_lossy();
    if !orig_path.split(':').any(|p| p == debug_bin_str.as_ref()) {
        // SAFETY: Test-scoped environment override serialized within the test harness.
        unsafe { std::env::set_var("PATH", format!("{debug_bin_str}:{orig_path}")) };
    }
    // SAFETY: Test-scoped environment override serialized within the test harness.
    unsafe { std::env::set_var("NEOMIND_API_BASE", format!("http://{addr}/api")) };
    // SAFETY: Test-scoped environment override serialized within the test harness.
    unsafe { std::env::set_var("NEOMIND_API_KEY", &api_key) };

    // Initialize production SessionManager LLM & Tools (real SkillRegistry + ShellTool + SkillTool).
    state.init_llm().await;
    state.init_tools().await;

    LiveHarness {
        _tempdir: dir,
        state,
        server_handle,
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
    backend_override: Option<&str>,
) -> TurnTrace {
    let mut stream = state
        .agents
        .session_manager
        .process_message_events_with_backend(session_id, user_msg, backend_override)
        .await
        .expect("process_message_events_with_backend");

    let mut trace = TurnTrace::default();
    let mut pending_args: std::collections::HashMap<String, String> = Default::default();

    while let Some(ev) = stream.next().await {
        match ev {
            AgentEvent::Content { content } => trace.reply.push_str(&content),
            AgentEvent::ToolCallStart {
                tool, arguments, ..
            } => {
                let args_s = arguments.to_string();
                println!("    [tool_start] {tool} args={args_s}");
                pending_args.insert(tool, args_s);
            }
            AgentEvent::ToolCallEnd {
                tool,
                result,
                success,
                ..
            } => {
                let args_s = pending_args.remove(&tool).unwrap_or_default();
                let preview: String = result.chars().take(320).collect();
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

fn find_overlapping_pairs(components: &[DashboardComponent]) -> Vec<(String, String)> {
    let mut overlaps = Vec::new();
    for (i, ci) in components.iter().enumerate() {
        let a = &ci.position;
        for cj in &components[i + 1..] {
            let b = &cj.position;
            let x_overlap = a.x < b.x + b.w && b.x < a.x + a.w;
            let y_overlap = a.y < b.y + b.h && b.y < a.y + a.h;
            if x_overlap && y_overlap {
                overlaps.push((ci.id.clone(), cj.id.clone()));
            }
        }
    }
    overlaps
}

fn inspect_datasource_entries(ds: &serde_json::Value) -> Vec<&serde_json::Value> {
    if let Some(arr) = ds.as_array() {
        arr.iter().collect()
    } else if ds.is_object() {
        vec![ds]
    } else {
        vec![]
    }
}

async fn run_agent_metric_writeback_lifecycle(label: &str, backend_id: &str) {
    let h = setup_live_harness(backend_id).await;
    let session_id = h
        .state
        .agents
        .session_manager
        .create_session()
        .await
        .expect("create_session");

    let mut failures: Vec<String> = Vec::new();
    let mut check = |ok: bool, msg: String| {
        if ok {
            println!("  [PASS] {msg}");
        } else {
            println!("  [FAIL] {msg}");
            failures.push(msg);
        }
    };

    // ── Turn 1: Ask small-model Chat to build a structured AI Agent with metric writeback ──
    println!("\n=== [Agent/{label}] Turn 1: Create Agent with Device Metric Writeback ===");
    let t1 = send_production_chat_turn(
        &h.state,
        &session_id,
        "请先用设备命令查看温室设备 greenhouse-01 的真实指标，然后创建一个 AI Agent：名字叫「温室热风险评估员」，每 10 分钟定时执行一次，使用 structured 结构化输出模式并关闭工具（--no-tools），绑定 greenhouse-01 的 temperature 和 humidity 指标。要求输出两个字段：risk_score（0 到 100 的高温风险评分数字）和 comfort_status（例如 舒适/偏热/高危）。最关键的是：把 risk_score 自动回写到设备 greenhouse-01 的新指标 heat_risk_index（单位 pts）。请直接创建并返回 Agent ID。",
        Some(backend_id),
    )
    .await;
    println!("  Chat reply 1:\n{}", t1.reply);

    let rt = h.state.require_clean_slate().await.expect("runtime");
    let created_agents = rt.list();
    check(
        created_agents.len() == 1,
        format!(
            "Turn 1 created exactly 1 agent via production Chat+Skills+CLI (count={})",
            created_agents.len()
        ),
    );

    let (spec, _) = match created_agents.first() {
        Some(pair) => pair.clone(),
        None => {
            panic!(
                "Agent was not created by {label}; tool_calls={:?}, failures={failures:?}",
                t1.tool_calls
            );
        }
    };

    let init_status = rt.service.runtime(&spec.id).map(|r| r.status);
    println!(
        "  Created Spec: id={}, name={}, status={:?}, trigger={:?}, tool_policy={:?}, inputs={:?}, output={:?}",
        spec.id,
        spec.name,
        init_status,
        spec.trigger,
        spec.tool_policy,
        spec.input.requirements,
        spec.output
    );

    check(
        matches!(spec.trigger, TriggerSpec::Interval { every_secs: 600 }),
        format!("Trigger is 10m Interval(600s) (got {:?})", spec.trigger),
    );
    check(
        !spec.input.requirements.is_empty(),
        format!(
            "Bound input requirements present (count={})",
            spec.input.requirements.len()
        ),
    );

    let has_greenhouse_write_target = spec.output.fields.iter().any(|f| {
        f.write_targets.iter().any(|wt| {
            let targets_greenhouse = matches!(
                &wt.target,
                DeviceTargetRef::Device { device_id } if device_id == "greenhouse-01"
            ) || matches!(&wt.target, DeviceTargetRef::TriggerDevice);
            let metric_ok = wt
                .metric
                .as_deref()
                .map(|m| m.contains("heat_risk") || m == "risk_score")
                .unwrap_or_else(|| f.name == "risk_score");
            targets_greenhouse && metric_ok
        })
    });
    check(
        has_greenhouse_write_target,
        format!(
            "Output schema contains write_targets targeting greenhouse-01 (fields={:?})",
            spec.output.fields
        ),
    );

    // ── Turn 2: Execute agent via Chat and confirm device metric writeback lands in telemetry ──
    println!("\n=== [Agent/{label}] Turn 2: Invoke Agent & Verify Metric Writeback ===");
    let t2 = send_production_chat_turn(
        &h.state,
        &session_id,
        &format!(
            "请立即执行一次刚刚创建的 Agent（ID: {}），查看它的最新执行结论，并确认 heat_risk_index 是否已经写入设备 greenhouse-01。",
            spec.id
        ),
        Some(backend_id),
    )
    .await;
    println!("  Chat reply 2:\n{}", t2.reply);

    // Wait briefly if execution was still finishing asynchronously
    let mut latest_exec = rt.latest_formal(&spec.id);
    for _ in 0..20 {
        if latest_exec.as_ref().is_some_and(|e| {
            matches!(
                e.status,
                ExecutionStatus::Completed | ExecutionStatus::Partial | ExecutionStatus::Failed
            )
        }) {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(500)).await;
        latest_exec = rt.latest_formal(&spec.id);
    }

    let formal_ok = latest_exec.as_ref().is_some_and(|e| {
        !e.dry_run
            && matches!(
                e.status,
                ExecutionStatus::Completed | ExecutionStatus::Partial
            )
            && e.structured_result.is_some()
    });
    check(
        formal_ok,
        format!(
            "Agent executed formally with structured_result (latest={:?})",
            latest_exec
                .as_ref()
                .map(|e| (&e.status, &e.structured_result))
        ),
    );

    // Inspect telemetry written to `device:greenhouse-01`
    let mut written_metric = None;
    for candidate in ["heat_risk_index", "risk_score"] {
        if let Ok(Some(pt)) = h
            .state
            .devices
            .telemetry
            .latest("device:greenhouse-01", candidate)
            .await
        {
            written_metric = Some((candidate.to_string(), pt.value));
            break;
        }
    }
    check(
        written_metric.is_some(),
        format!(
            "Device telemetry for greenhouse-01 received AI writeback metric ({written_metric:?})"
        ),
    );

    // ── Turn 3: Update schedule & pause via Chat — verify write_targets remain intact ──
    println!("\n=== [Agent/{label}] Turn 3: Update Schedule & Pause (No Regression Check) ===");
    let t3 = send_production_chat_turn(
        &h.state,
        &session_id,
        &format!(
            "把这个 Agent（{}）改成每 15 分钟执行一次，并且先暂停它。",
            spec.id
        ),
        Some(backend_id),
    )
    .await;
    println!("  Chat reply 3:\n{}", t3.reply);

    let (updated_spec, _) = rt.get(&spec.id).expect("updated agent still exists");
    let updated_status = rt.service.runtime(&spec.id).map(|r| r.status);
    check(
        matches!(
            updated_spec.trigger,
            TriggerSpec::Interval { every_secs: 900 }
        ),
        format!(
            "Updated trigger to 15m Interval(900s) (got {:?})",
            updated_spec.trigger
        ),
    );
    check(
        matches!(updated_status, Ok(AgentStatus::Paused)),
        format!("Paused status persisted (got {:?})", updated_status),
    );
    let write_targets_preserved = updated_spec
        .output
        .fields
        .iter()
        .any(|f| !f.write_targets.is_empty());
    check(
        write_targets_preserved,
        format!(
            "Updating schedule did NOT wipe out write_targets ({:?})",
            updated_spec.output.fields
        ),
    );

    assert!(
        failures.is_empty(),
        "Agent writeback E2E had failures:\n- {}",
        failures.join("\n- ")
    );
}

async fn run_dashboard_full_lifecycle(label: &str, backend_id: &str) {
    let h = setup_live_harness(backend_id).await;
    let session_id = h
        .state
        .agents
        .session_manager
        .create_session()
        .await
        .expect("create_session");

    let mut failures: Vec<String> = Vec::new();
    let mut check = |ok: bool, msg: String| {
        if ok {
            println!("  [PASS] {msg}");
        } else {
            println!("  [FAIL] {msg}");
            failures.push(msg);
        }
    };

    // ── Turn 1: Build Custom Dashboard with mixed device + system metrics ──
    println!("\n=== [Dashboard/{label}] Turn 1: Create Custom Multi-Source Dashboard ===");
    let t1 = send_production_chat_turn(
        &h.state,
        &session_id,
        "请不要使用内置默认模板，帮我从零创建一个名为「温室与主机监控看板」的自定义 Dashboard。要求：\n\
         1. 先用 CLI 查看真实设备 greenhouse-01 和 meter-main-01 的指标；\n\
         2. 顶部放紧凑的指示/状态卡片（展示 greenhouse-01 的 temperature、humidity，以及 host 的 cpu_usage、memory_percent）；\n\
         3. 下方放一个温湿度历史趋势折线图（line-chart，展示 temperature 和 humidity）和一个电表功率仪表盘或柱状图（meter-main-01 的 power_kw）；\n\
         4. 选取合适的组件类型、正确绑定数据源，合理设计 12 列网格布局，确保组件之间不重叠且美观。",
        Some(backend_id),
    )
    .await;
    println!("  Chat reply 1:\n{}", t1.reply);

    let all_dashboards = h.state.dashboard_store.list_all().expect("list dashboards");
    check(
        !all_dashboards.is_empty(),
        format!(
            "Turn 1 persisted custom dashboard(s) (count={})",
            all_dashboards.len()
        ),
    );
    let dash = all_dashboards
        .iter()
        .find(|d| d.name.contains("温室") || d.name.contains("监控"))
        .or_else(|| all_dashboards.first())
        .expect("at least one dashboard created")
        .clone();

    println!(
        "  Created Dashboard: id={}, name={}, components={}",
        dash.id,
        dash.name,
        dash.components.len()
    );
    for c in &dash.components {
        println!(
            "    - id={} type={} title={:?} pos=({},{},{}x{}) ds={:?} cfg={:?}",
            c.id,
            c.component_type,
            c.title,
            c.position.x,
            c.position.y,
            c.position.w,
            c.position.h,
            c.data_source,
            c.config
        );
    }

    let types_set: HashSet<&str> = dash
        .components
        .iter()
        .map(|c| c.component_type.as_str())
        .collect();
    let overlaps1 = find_overlapping_pairs(&dash.components);
    let out_of_bounds1: Vec<_> = dash
        .components
        .iter()
        .filter(|c| c.position.x + c.position.w > 12 || c.position.w == 0 || c.position.h == 0)
        .map(|c| c.id.clone())
        .collect();

    check(
        dash.components.len() >= 5,
        format!(
            "Custom dashboard has rich widgets >= 5 (got {})",
            dash.components.len()
        ),
    );
    check(
        types_set.len() >= 2,
        format!(
            "Selected multiple appropriate widget types: {:?}",
            types_set
        ),
    );
    check(
        overlaps1.is_empty(),
        format!("Turn 1 zero layout overlaps (overlaps={:?})", overlaps1),
    );
    check(
        out_of_bounds1.is_empty(),
        format!(
            "Turn 1 all components fit 12 columns (oob={:?})",
            out_of_bounds1
        ),
    );

    // Check data source validity (real device IDs + real timeseries on line-chart)
    let mut has_greenhouse_ds = false;
    let mut has_meter_ds = false;
    let mut has_system_ds = false;
    let mut chart_timeseries_ok = true;
    for c in &dash.components {
        if let Some(ds) = &c.data_source {
            for entry in inspect_datasource_entries(ds) {
                let src = entry.get("source").and_then(|v| v.as_str()).unwrap_or("");
                let id = entry
                    .get("id")
                    .or_else(|| entry.get("sourceId"))
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                if id == "greenhouse-01" {
                    has_greenhouse_ds = true;
                }
                if id == "meter-main-01" {
                    has_meter_ds = true;
                }
                if src == "system" || id == "host" || id == "neomind" {
                    has_system_ds = true;
                }
                if c.component_type == "line-chart" {
                    let mode = entry.get("mode").and_then(|v| v.as_str()).unwrap_or("");
                    if mode != "timeseries" {
                        chart_timeseries_ok = false;
                    }
                }
            }
        }
    }
    check(
        has_greenhouse_ds && has_meter_ds && has_system_ds,
        format!(
            "Bound real greenhouse-01 ({has_greenhouse_ds}), meter-main-01 ({has_meter_ds}), and system ({has_system_ds})"
        ),
    );
    check(
        chart_timeseries_ok,
        "Line-chart bindings use mode=\"timeseries\"".into(),
    );

    // ── Turn 2: Modify component parameters (title, thresholds, variant) via Chat ──
    println!("\n=== [Dashboard/{label}] Turn 2: Edit Existing Component Parameters ===");
    let t2 = send_production_chat_turn(
        &h.state,
        &session_id,
        &format!(
            "请在看板 {}（{}）中做如下参数调整：\n\
             1. 把展示温室温度的组件标题改为「温室实时温度」，并配置告警阈值（例如 warningThreshold=30, dangerThreshold=35，单位 °C）；\n\
             2. 把功率展示组件或仪表盘样式调得更清晰（例如设置合适单位 kW 或 arc 样式），保留其他所有组件不要丢失。",
            dash.name, dash.id
        ),
        Some(backend_id),
    )
    .await;
    println!("  Chat reply 2:\n{}", t2.reply);

    let dash2 = h
        .state
        .dashboard_store
        .load(&dash.id)
        .expect("load dash2")
        .expect("dash2 exists");
    let renamed_temp = dash2
        .components
        .iter()
        .any(|c| c.title.as_deref() == Some("温室实时温度"));
    let has_threshold_cfg = dash2.components.iter().any(|c| {
        let s = serde_json::to_string(&c.config).unwrap_or_default();
        s.contains("warningThreshold") || s.contains("dangerThreshold") || s.contains("30")
    });
    check(
        dash2.components.len() >= dash.components.len(),
        format!(
            "Turn 2 preserved all components ({} -> {})",
            dash.components.len(),
            dash2.components.len()
        ),
    );
    check(
        renamed_temp,
        "Turn 2 updated target widget title to「温室实时温度」".into(),
    );
    check(
        has_threshold_cfg,
        "Turn 2 persisted threshold / style parameters on edited component".into(),
    );

    // ── Turn 3: Add live markdown/compact h=1 card + optimize layout cleanly ──
    println!("\n=== [Dashboard/{label}] Turn 3: Add Widget & Compact Layout Optimization ===");
    let t3 = send_production_chat_turn(
        &h.state,
        &session_id,
        &format!(
            "继续优化看板 {}（{}）：\n\
             1. 在底部新增一个绑定了 meter-main-01 的 voltage 指标的紧凑型 value-card（h=1），以及一个展示系统服务摘要（neomind:services_summary_md）的 callout 样式 markdown-display；\n\
             2. 把顶部状态卡片高度优化为紧凑 1 行（h=1），确保全部组件无重叠、整齐排布在 12 列网格内。",
            dash.name, dash.id
        ),
        Some(backend_id),
    )
    .await;
    println!("  Chat reply 3:\n{}", t3.reply);

    let dash3 = h
        .state
        .dashboard_store
        .load(&dash.id)
        .expect("load dash3")
        .expect("dash3 exists");
    println!("  Final Dashboard components ({}):", dash3.components.len());
    for c in &dash3.components {
        println!(
            "    - id={} type={} title={:?} pos=({},{},{}x{}) ds={:?}",
            c.id,
            c.component_type,
            c.title,
            c.position.x,
            c.position.y,
            c.position.w,
            c.position.h,
            c.data_source
        );
    }

    let overlaps3 = find_overlapping_pairs(&dash3.components);
    let out_of_bounds3: Vec<_> = dash3
        .components
        .iter()
        .filter(|c| c.position.x + c.position.w > 12 || c.position.w == 0 || c.position.h == 0)
        .map(|c| c.id.clone())
        .collect();
    let has_h1_compact = dash3.components.iter().any(|c| {
        c.position.h == 1
            && matches!(
                c.component_type.as_str(),
                "value-card" | "led-indicator" | "progress-bar"
            )
    });
    let has_voltage_widget = dash3.components.iter().any(|c| {
        serde_json::to_string(&c.data_source)
            .unwrap_or_default()
            .contains("voltage")
    });
    let has_markdown_summary = dash3.components.iter().any(|c| {
        c.component_type == "markdown-display"
            && serde_json::to_string(&c.data_source)
                .unwrap_or_default()
                .contains("services_summary_md")
    });

    check(
        dash3.components.len() > dash.components.len(),
        format!(
            "Turn 3 added new components ({} -> {})",
            dash.components.len(),
            dash3.components.len()
        ),
    );
    check(
        has_h1_compact,
        "1.4.3 compact h=1 height preserved through CLI/API".into(),
    );
    check(
        has_voltage_widget,
        "Added meter-main-01:voltage binding".into(),
    );
    check(
        has_markdown_summary,
        "Added live markdown-display bound to services_summary_md".into(),
    );
    check(
        overlaps3.is_empty(),
        format!(
            "Turn 3 zero overlaps after optimization (overlaps={:?})",
            overlaps3
        ),
    );
    check(
        out_of_bounds3.is_empty(),
        format!(
            "Turn 3 all components fit 12 cols (oob={:?})",
            out_of_bounds3
        ),
    );

    assert!(
        failures.is_empty(),
        "Dashboard E2E had failures:\n- {}",
        failures.join("\n- ")
    );
}

#[tokio::test]
#[ignore = "requires local Ollama (11434 qwen3.5:4b) and built target/debug/neomind binary"]
async fn live_small_model_chat_agent_metric_writeback_lifecycle() {
    run_agent_metric_writeback_lifecycle("Qwen3.5-4B", "ollama-qwen35").await;
}

#[tokio::test]
#[ignore = "requires local Ollama (11434 qwen3.5:4b) and built target/debug/neomind binary"]
async fn live_small_model_chat_dashboard_full_lifecycle() {
    run_dashboard_full_lifecycle("Qwen3.5-4B", "ollama-qwen35").await;
}

#[tokio::test]
#[ignore = "requires local llama-server (29375 sparkx2.6-1.7b) and built target/debug/neomind binary"]
async fn live_sparkx26_1_7b_chat_agent_metric_writeback_lifecycle() {
    run_agent_metric_writeback_lifecycle("Spark-X2.6-1.7B", "llamacpp-sparkx26").await;
}

#[tokio::test]
#[ignore = "requires local llama-server (29375 sparkx2.6-1.7b) and built target/debug/neomind binary"]
async fn live_sparkx26_1_7b_chat_dashboard_full_lifecycle() {
    run_dashboard_full_lifecycle("Spark-X2.6-1.7B", "llamacpp-sparkx26").await;
}

#[tokio::test]
#[ignore = "requires local Ollama (11434 lfm2.5-2.6b:latest) and built target/debug/neomind binary"]
async fn live_ultrasmall_2b_model_spot_check() {
    let h = setup_live_harness("ollama-lfm25").await;

    // Task A: 2.6B Chat creates structured metric-writeback Agent
    println!("\n=== [2.6B lfm2.5 Spot-Check] Task A: Create Metric-Writeback Agent ===");
    let s1 = h
        .state
        .agents
        .session_manager
        .create_session()
        .await
        .expect("s1");
    let ta = send_production_chat_turn(
        &h.state,
        &s1,
        "请用 neomind CLI 创建一个 AI Agent：名字叫「温控小助手」，每 10 分钟检查设备 greenhouse-01 的 temperature，structured 模式且 --no-tools，输出字段 heat_score（0-100数字）并写入设备 greenhouse-01 的 heat_score 指标。请直接执行创建并告诉我 Agent ID。",
        Some("ollama-lfm25"),
    )
    .await;
    println!("  [2.6B Agent Reply]:\n{}", ta.reply);

    let rt = h.state.require_clean_slate().await.expect("rt");
    let agents = rt.list();
    let agent_created = !agents.is_empty();
    let writeback_ok = agents
        .iter()
        .any(|(s, _)| s.output.fields.iter().any(|f| !f.write_targets.is_empty()));
    println!(
        "  [2.6B Agent Result] created={}, write_targets_present={}, count={}",
        agent_created,
        writeback_ok,
        agents.len()
    );

    // Task B: 2.6B Chat creates 3-widget custom Dashboard
    println!("\n=== [2.6B lfm2.5 Spot-Check] Task B: Create 3-Widget Custom Dashboard ===");
    let s2 = h
        .state
        .agents
        .session_manager
        .create_session()
        .await
        .expect("s2");
    let tb = send_production_chat_turn(
        &h.state,
        &s2,
        "请从零创建一个名为「温室简报看板」的自定义 Dashboard，不要用系统模板，包含 3 个绑定 greenhouse-01 的组件：顶部两个紧凑卡片分别显示 temperature（h=1）和 humidity（h=1），下方一个折线图显示 temperature 历史趋势，保证不重叠。",
        Some("ollama-lfm25"),
    )
    .await;
    println!("  [2.6B Dashboard Reply]:\n{}", tb.reply);

    let dashes = h.state.dashboard_store.list_all().expect("list dashes");
    println!("  [2.6B Dashboard Result] count={}", dashes.len());
    for d in &dashes {
        let overlaps = find_overlapping_pairs(&d.components);
        println!(
            "    dash id={} name={} widgets={} overlaps={:?}",
            d.id,
            d.name,
            d.components.len(),
            overlaps
        );
    }

    // Spot-check records exact pass/fail behavior for 2.6B comparison without brittle panic on LLM phrasing,
    // while still requiring at least one CLI tool attempt so we verify Ollama invocation actually ran.
    assert!(
        !ta.tool_calls.is_empty() || !tb.tool_calls.is_empty(),
        "Expected lfm2.5-2.6b to invoke CLI/skill tools at least once"
    );
}

#[tokio::test]
#[ignore = "requires local llama-server (29375 sparkx2.6-1.7b) and built target/debug/neomind binary"]
async fn live_sparkx26_1_7b_diverse_agent_types_creation_suite() {
    let h = setup_live_harness("llamacpp-sparkx26").await;
    let rt = h.state.require_clean_slate().await.expect("runtime");

    let mut summary_rows: Vec<(String, bool, String)> = Vec::new();
    let mut failures: Vec<String> = Vec::new();
    let mut record = |name: &str, ok: bool, detail: String| {
        if ok {
            println!("  [PASS] {name}: {detail}");
        } else {
            println!("  [FAIL] {name}: {detail}");
            failures.push(format!("{name}: {detail}"));
        }
        summary_rows.push((name.to_string(), ok, detail));
    };

    // ── Type A: Event-Driven Alert Agent (`event` + `--event-filter` + `--notify`) ──
    println!("\n=== [Spark-X2.6-1.7B Diverse Agents] Type A: Event-Driven Alert Agent ===");
    let sa = h
        .state
        .agents
        .session_manager
        .create_session()
        .await
        .expect("sa");
    let before_a: HashSet<String> = rt.list().into_iter().map(|(s, _)| s.id).collect();
    let ta = send_production_chat_turn(
        &h.state,
        &sa,
        "请先查看系统里有哪些消息通知渠道，然后创建一个事件驱动（event 触发）的 AI Agent「温室高温告警员」：\n\
         - 当设备 greenhouse-01 上报 temperature 指标时触发（配置好 --event-filter）；\n\
         - 当 temperature > 30°C 时通过现有真实消息渠道发送告警通知（配置 --notify）。\n\
         请直接创建并返回 Agent ID 和配置细节。",
        Some("llamacpp-sparkx26"),
    )
    .await;
    println!("  [Type A Reply]:\n{}", ta.reply);

    let agent_a = rt
        .list()
        .into_iter()
        .map(|(s, _)| s)
        .find(|s| !before_a.contains(&s.id));
    match agent_a {
        Some(spec) => {
            println!(
                "  Created A: id={}, name={}, trigger={:?}, inputs={:?}, notify={:?}, tool_policy={:?}",
                spec.id,
                spec.name,
                spec.trigger,
                spec.input.requirements,
                spec.notify,
                spec.tool_policy
            );
            let is_event = matches!(spec.trigger, TriggerSpec::Event { .. });
            let filter_targets_gh = match &spec.trigger {
                TriggerSpec::Event { filter } => {
                    let fs = filter.to_string();
                    fs.contains("greenhouse-01") || fs.contains("all")
                }
                _ => false,
            };
            let has_gh_input = spec
                .input
                .requirements
                .iter()
                .any(|r| format!("{:?}", r.source).contains("greenhouse-01"));
            let has_real_channel = spec.notify.channels.iter().any(|c| c == "ops-alert");
            let ok = is_event && (filter_targets_gh || has_gh_input) && has_real_channel;
            record(
                "Type A (Event + Notify)",
                ok,
                format!(
                    "id={}, event={}, gh_filter_or_input={}, channels={:?}",
                    spec.id,
                    is_event,
                    filter_targets_gh || has_gh_input,
                    spec.notify.channels
                ),
            );
        }
        None => record(
            "Type A (Event + Notify)",
            false,
            format!("no agent created (tool_calls={})", ta.tool_calls.len()),
        ),
    }

    // ── Type B: Cron Daily Patrol Summary Agent (`cron` + multi-device + `--notify`) ──
    println!("\n=== [Spark-X2.6-1.7B Diverse Agents] Type B: Cron Daily Patrol Summary ===");
    let sb = h
        .state
        .agents
        .session_manager
        .create_session()
        .await
        .expect("sb");
    let before_b: HashSet<String> = rt.list().into_iter().map(|(s, _)| s.id).collect();
    let tb = send_production_chat_turn(
        &h.state,
        &sb,
        "请创建一个定时巡检 AI Agent「每日能耗与环境日报」：\n\
         - 使用 cron 调度每天早上 8 点执行（cron 表达式 `0 8 * * *`）；\n\
         - 绑定温室设备 greenhouse-01 和电表设备 meter-main-01 的数据，每次执行汇总日报；\n\
         - 每次运行完成后通过系统现有的真实消息渠道 `ops-alert` 发送日报（notify on always）。\n\
         请直接创建并返回 Agent ID。",
        Some("llamacpp-sparkx26"),
    )
    .await;
    println!("  [Type B Reply]:\n{}", tb.reply);

    let agent_b = rt
        .list()
        .into_iter()
        .map(|(s, _)| s)
        .find(|s| !before_b.contains(&s.id));
    match agent_b {
        Some(spec) => {
            println!(
                "  Created B: id={}, name={}, trigger={:?}, inputs={:?}, notify={:?}, tool_policy={:?}",
                spec.id,
                spec.name,
                spec.trigger,
                spec.input.requirements,
                spec.notify,
                spec.tool_policy
            );
            let is_cron = matches!(&spec.trigger, TriggerSpec::Cron { expr, .. } if expr.trim() == "0 8 * * *" || expr.contains("8 * * *"));
            let input_dbg = format!("{:?}", spec.input.requirements);
            let has_both_devices =
                input_dbg.contains("greenhouse-01") && input_dbg.contains("meter-main-01");
            let has_channel = spec.notify.channels.iter().any(|c| c == "ops-alert");
            let ok = is_cron && has_both_devices && has_channel;
            record(
                "Type B (Cron + Multi-Device + Notify)",
                ok,
                format!(
                    "id={}, cron={}, both_devices={}, channels={:?}, on_complete={}",
                    spec.id,
                    is_cron,
                    has_both_devices,
                    spec.notify.channels,
                    spec.notify.on_complete
                ),
            );
        }
        None => record(
            "Type B (Cron + Multi-Device + Notify)",
            false,
            format!("no agent created (tool_calls={})", tb.tool_calls.len()),
        ),
    }

    // ── Type C: Focused Device-Control Automation (`interval 5m` + `--commands` actuator) ──
    println!("\n=== [Spark-X2.6-1.7B Diverse Agents] Type C: Device-Control Agent ===");
    let sc = h
        .state
        .agents
        .session_manager
        .create_session()
        .await
        .expect("sc");
    let before_c: HashSet<String> = rt.list().into_iter().map(|(s, _)| s.id).collect();
    let tc = send_production_chat_turn(
        &h.state,
        &sc,
        "请先用 CLI 查看排风扇设备 `fan-01` 支持的控制命令，然后创建一个每 5 分钟（300 秒）执行的 AI Agent「温室排风联动员」：\n\
         - 读取 greenhouse-01 的 temperature 指标和 fan-01 状态；\n\
         - 通过 `--commands` 绑定 fan-01 的控制命令（如 `set_power`），当温度超过 30°C 时自动开启排风扇。\n\
         请直接创建并确认绑定的控制动作。",
        Some("llamacpp-sparkx26"),
    )
    .await;
    println!("  [Type C Reply]:\n{}", tc.reply);

    let agent_c = rt
        .list()
        .into_iter()
        .map(|(s, _)| s)
        .find(|s| !before_c.contains(&s.id));
    match agent_c {
        Some(spec) => {
            println!(
                "  Created C: id={}, name={}, trigger={:?}, inputs={:?}, controlled_actions={:?}, tool_policy={:?}",
                spec.id,
                spec.name,
                spec.trigger,
                spec.input.requirements,
                spec.controlled_actions,
                spec.tool_policy
            );
            let is_5m = matches!(spec.trigger, TriggerSpec::Interval { every_secs: 300 });
            let has_gh = format!("{:?}", spec.input.requirements).contains("greenhouse-01");
            let has_fan_cmd = spec.controlled_actions.iter().any(|a| {
                a.destination.contains("fan-01")
                    || a.name.contains("set_power")
                    || a.name.contains("set_speed")
            });
            let ok = is_5m && has_gh && has_fan_cmd;
            record(
                "Type C (Interval 5m + Command Control)",
                ok,
                format!(
                    "id={}, interval_5m={}, gh_input={}, actions={:?}",
                    spec.id, is_5m, has_gh, spec.controlled_actions
                ),
            );
        }
        None => record(
            "Type C (Interval 5m + Command Control)",
            false,
            format!("no agent created (tool_calls={})", tc.tool_calls.len()),
        ),
    }

    // ── Type D: Manual Free-Mode Diagnostic Agent (`manual` + `free` + tools enabled + invoke) ──
    println!("\n=== [Spark-X2.6-1.7B Diverse Agents] Type D: Manual Free Diagnostic Agent ===");
    let sd = h
        .state
        .agents
        .session_manager
        .create_session()
        .await
        .expect("sd");
    let before_d: HashSet<String> = rt.list().into_iter().map(|(s, _)| s.id).collect();
    let td = send_production_chat_turn(
        &h.state,
        &sd,
        "请创建一个按需手动触发（manual 调度）的自由诊断 AI Agent「设备故障排查专家」：\n\
         - 使用 `free` 执行模式并保留工具调用能力（不要加 --no-tools）；\n\
         - 负责巡检所有设备状态与异常情况；\n\
         - 创建完成后请立刻调用 `neomind agent invoke` 运行它一次，并把执行结果告诉我。",
        Some("llamacpp-sparkx26"),
    )
    .await;
    println!("  [Type D Reply]:\n{}", td.reply);

    let agent_d = rt
        .list()
        .into_iter()
        .map(|(s, _)| s)
        .find(|s| !before_d.contains(&s.id));
    match agent_d {
        Some(spec) => {
            println!(
                "  Created D: id={}, name={}, trigger={:?}, tool_policy={:?}, inputs={:?}",
                spec.id, spec.name, spec.trigger, spec.tool_policy, spec.input.requirements
            );
            let is_manual = matches!(spec.trigger, TriggerSpec::Manual);
            let tools_enabled = !matches!(spec.tool_policy, ToolPolicy::Disabled);

            let mut latest_exec = rt.latest_formal(&spec.id);
            for _ in 0..20 {
                if latest_exec.as_ref().is_some_and(|e| {
                    matches!(
                        e.status,
                        ExecutionStatus::Completed
                            | ExecutionStatus::Partial
                            | ExecutionStatus::Failed
                    )
                }) {
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(500)).await;
                latest_exec = rt.latest_formal(&spec.id);
            }
            let executed_ok = latest_exec.as_ref().is_some_and(|e| {
                !e.dry_run
                    && matches!(
                        e.status,
                        ExecutionStatus::Completed | ExecutionStatus::Partial
                    )
            });
            let ok = is_manual && tools_enabled && executed_ok;
            record(
                "Type D (Manual + Free + Tools + Invoke)",
                ok,
                format!(
                    "id={}, manual={}, tools_enabled={}, executed_ok={}, exec_status={:?}",
                    spec.id,
                    is_manual,
                    tools_enabled,
                    executed_ok,
                    latest_exec.as_ref().map(|e| &e.status)
                ),
            );
        }
        None => record(
            "Type D (Manual + Free + Tools + Invoke)",
            false,
            format!("no agent created (tool_calls={})", td.tool_calls.len()),
        ),
    }

    println!("\n=== [Spark-X2.6-1.7B Diverse Agent Types Scorecard] ===");
    for (name, ok, detail) in &summary_rows {
        println!(
            "  {} | {} | {}",
            if *ok { "PASS" } else { "FAIL" },
            name,
            detail
        );
    }

    assert!(
        failures.is_empty(),
        "Spark-X2.6-1.7B diverse agent creation suite had failures:\n- {}",
        failures.join("\n- ")
    );
}

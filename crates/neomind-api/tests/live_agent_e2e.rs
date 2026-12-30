//! Opt-in live E2E harness exercising real `HostedAiAgentRuntime` against local
//! llama.cpp and Ollama models (`sparkx2.6-1.7b`, `minicpm-v-4.7-1b`,
//! `qwen3.5:4b`, `lfm2.5-2.6b:latest`).
//!
//! Run manually with:
//! `cargo test -p neomind-api --features live-eval --test live_agent_e2e -- --ignored --nocapture`

use std::sync::Arc;

use base64::Engine as _;
use neomind_agent::SessionManager;
use neomind_agent::llm_backends::instance_manager::{
    LlmBackendInstanceManager, set_instance_manager,
};
use neomind_agent::toolkit::shell::{ShellConfig, ShellTool};
use neomind_agent::toolkit::{
    FileEditTool, FileReadTool, FileWriteTool, ToolRegistry, WebFetchTool, WebSearchTool,
};
use neomind_ai_agent::model::{
    AgentSpecDraft, AlertVerdict, CallerInput, ControlledAction, DeliveryState, ExecutionStatus,
    FreshnessPolicy, InputContract, InputModality, InputRequirement, InputSourceRef, MissingPolicy,
    NotifyPolicy, OutputContract, OutputField, PacingPolicy, ToolPolicy, TriggerSpec,
};
use neomind_api::agent_ports::HostAgentDeps;
use neomind_api::ai_agent_runtime::HostedAiAgentRuntime;
use neomind_api::automation::metric_publish::VirtualMetricPublisher;
use neomind_api::server::state::ExtensionMetricsStorage;
use neomind_core::eventbus::EventBus;
use neomind_core::extension::ExtensionRegistry;
use neomind_devices::telemetry::DataPoint;
use neomind_devices::{DeviceRegistry, DeviceService, MetricValue, TimeSeriesStorage};
use neomind_messages::MessageManager;
use neomind_storage::llm_backends::{BackendCapabilities, LlmBackendInstance, LlmBackendStore};
use neomind_storage::{AgentStore, LlmBackendType, MarkdownMemoryStore, MemoryConfig};

#[allow(clippy::too_many_arguments)]
fn make_instance(
    id: &str,
    backend_type: LlmBackendType,
    endpoint: &str,
    model: &str,
    multimodal: bool,
    tools: bool,
    thinking: bool,
    max_context: usize,
) -> LlmBackendInstance {
    LlmBackendInstance {
        id: id.into(),
        name: id.into(),
        backend_type,
        endpoint: Some(endpoint.into()),
        model: model.into(),
        api_key: None,
        is_active: false,
        is_builtin: false,
        is_rknn3: false,
        thinking_is_integral: model.contains("lfm2.5"),
        temperature: 0.2,
        top_p: 0.9,
        max_tokens: 1024,
        top_k: 40,
        thinking_enabled: false,
        thinking_effort: None,
        capabilities: BackendCapabilities {
            supports_streaming: true,
            supports_multimodal: multimodal,
            supports_thinking: thinking,
            supports_tools: tools,
            max_context,
            ..Default::default()
        },
        updated_at: chrono::Utc::now().timestamp(),
    }
}

async fn setup_live_runtime() -> (
    tempfile::TempDir,
    Arc<HostedAiAgentRuntime>,
    Arc<TimeSeriesStorage>,
) {
    let dir = tempfile::tempdir().expect("tempdir");
    let llm_store = LlmBackendStore::open(dir.path().join("llm_backends.redb")).expect("llm store");
    let mgr = Arc::new(LlmBackendInstanceManager::new(llm_store));

    // Register local llama.cpp + Ollama models currently running on this host.
    let mut spark = make_instance(
        "llamacpp-spark",
        LlmBackendType::LlamaCpp,
        "http://127.0.0.1:29375",
        "sparkx2.6-1.7b",
        false,
        true,
        false,
        131072,
    );
    spark.is_active = true;
    mgr.upsert_instance(spark).await.expect("upsert spark");

    let minicpm = make_instance(
        "llamacpp-minicpm-v",
        LlmBackendType::LlamaCpp,
        "http://127.0.0.1:29385",
        "minicpm-v-4.7-1b",
        true,
        false,
        false,
        32768,
    );
    mgr.upsert_instance(minicpm).await.expect("upsert minicpm");

    let qwen = make_instance(
        "ollama-qwen35",
        LlmBackendType::Ollama,
        "http://127.0.0.1:11434",
        "qwen3.5:4b",
        true,
        true,
        true,
        262144,
    );
    mgr.upsert_instance(qwen).await.expect("upsert qwen");

    let lfm = make_instance(
        "ollama-lfm25",
        LlmBackendType::Ollama,
        "http://127.0.0.1:11434",
        "lfm2.5-2.6b:latest",
        false,
        true,
        true,
        131072,
    );
    mgr.upsert_instance(lfm).await.expect("upsert lfm");

    set_instance_manager(mgr);

    let mm = Arc::new(MessageManager::new());
    let telemetry = Arc::new(TimeSeriesStorage::memory().expect("ts"));
    let bus = Arc::new(EventBus::new());
    let dev_reg = Arc::new(DeviceRegistry::new());
    let device_service = Arc::new(DeviceService::new(dev_reg, (*bus).clone()));
    device_service
        .set_telemetry_storage(telemetry.clone())
        .await;
    let ext_reg = Arc::new(ExtensionRegistry::new());
    let ext_metrics = Arc::new(ExtensionMetricsStorage::with_shared_storage(
        telemetry.clone(),
    ));

    let value_provider = Arc::new(neomind_rules::UnifiedValueProvider::new());
    let rule_engine = Arc::new(neomind_rules::RuleEngine::new(value_provider.clone()));
    let publisher = Arc::new(VirtualMetricPublisher {
        event_bus: bus.clone(),
        time_series: telemetry.clone(),
        value_provider,
        rule_engine,
    });

    let mem_dir = dir.path().join("memory");
    let mem_store = Arc::new(MarkdownMemoryStore::with_config(
        &mem_dir,
        MemoryConfig::default(),
    ));
    let _ = mem_store.init();

    let session_manager = Arc::new(SessionManager::memory());
    let mut tool_reg = ToolRegistry::new();
    tool_reg.register(Arc::new(ShellTool::new(ShellConfig::default())));
    tool_reg.register(Arc::new(WebSearchTool::new()));
    tool_reg.register(Arc::new(WebFetchTool::new()));
    tool_reg.register(Arc::new(FileReadTool::new(dir.path().to_path_buf())));
    tool_reg.register(Arc::new(FileWriteTool::new(dir.path().to_path_buf())));
    tool_reg.register(Arc::new(FileEditTool::new(dir.path().to_path_buf())));
    session_manager.set_tool_registry(Arc::new(tool_reg)).await;

    let deps = HostAgentDeps::new(mm, telemetry.clone(), device_service, ext_reg, ext_metrics)
        .with_event_bus(bus)
        .with_metric_publisher(publisher)
        .with_memory_store(mem_store)
        .with_session_manager(session_manager);
    let agent_store = AgentStore::memory().expect("agent store");
    let runtime = Arc::new(HostedAiAgentRuntime::build(agent_store, deps).expect("build runtime"));
    (dir, runtime, telemetry)
}

fn load_camera_data_url() -> String {
    let sample_path = "/Users/shenmingming/Library/Application Support/com.neomind.neomind/data/images/9999/values.image/1740640441_6266eb4b07905d8e8ed9de55ef4240c5.jpg";
    if let Ok(bytes) = std::fs::read(sample_path) {
        let b64 = base64::engine::general_purpose::STANDARD.encode(&bytes);
        return format!("data:image/jpeg;base64,{b64}");
    }
    // Fallback tiny 1x1 red PNG
    "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg==".into()
}

fn print_exec(label: &str, resp: &neomind_ai_agent::model::RunResponse, explain: &str) {
    println!("\n==================== {label} ====================");
    if let Some(exec) = &resp.execution {
        println!("status      : {:?}", exec.status);
        println!("alert       : {:?}", exec.alert_verdict);
        println!("error       : {:?}", exec.error);
        println!("structured  : {:?}", exec.structured_result);
        if !exec.tool_calls.is_empty() {
            println!("tool_calls  : {:?}", exec.tool_calls);
        }
        println!(
            "conclusion  : {}",
            exec.conclusion.as_deref().unwrap_or("<none>")
        );
    } else {
        println!("(no execution record)");
    }
    println!("--- explain_last ---\n{explain}");
}

#[tokio::test]
#[ignore = "Requires live local llama.cpp and Ollama servers"]
async fn live_multi_model_agent_matrix() {
    let (_dir, rt, telemetry) = setup_live_runtime().await;
    let now = chrono::Utc::now().timestamp();

    // Seed sensor telemetry
    telemetry
        .write(
            "device:sensor-01",
            "temperature",
            DataPoint::new(now, MetricValue::Float(36.8)),
        )
        .await
        .unwrap();
    telemetry
        .write(
            "device:sensor-01",
            "humidity",
            DataPoint::new(now, MetricValue::Float(72.0)),
        )
        .await
        .unwrap();

    // Seed camera telemetry with LARGE base64 image in BOTH `image` AND `_raw`
    let data_url = load_camera_data_url();
    let raw_payload = serde_json::json!({
        "devName": "NE101 Sensing Camera",
        "battery": 84,
        "image": data_url,
    })
    .to_string();
    telemetry
        .write(
            "device:cam-9999",
            "values.battery",
            DataPoint::new(now, MetricValue::Integer(84)),
        )
        .await
        .unwrap();
    telemetry
        .write(
            "device:cam-9999",
            "values.image",
            DataPoint::new(now, MetricValue::String(data_url)),
        )
        .await
        .unwrap();
    telemetry
        .write(
            "device:cam-9999",
            "_raw",
            DataPoint::new(now, MetricValue::String(raw_payload)),
        )
        .await
        .unwrap();

    // 1A. sparkx2.6-1.7b — tool whitelist (shell), no pre-bound input sources
    let (spec_1a, _) = rt
        .create(AgentSpecDraft {
            name: "E2E-1A Spark Shell Tool".into(),
            description: None,
            user_prompt: "请调用 shell 工具执行 `uname -s` 检查当前操作系统类型，然后给出简短中文总结，并按要求输出 JSON 字段 os 和 summary。".into(),
            llm_backend_id: Some("llamacpp-spark".into()),
            preset: None,
            trigger: TriggerSpec::Manual,
            pacing: PacingPolicy::default(),
            input: InputContract::default(),
            tool_policy: ToolPolicy::Scoped {
                allowed_tools: vec!["shell".into()],
                allowed_commands: vec![],
            },
            output: OutputContract {
                publish: false,
                fields: vec![
                    OutputField { name: "os".into(), depends_on: vec![], description: Some("Operating system name from uname -s".into()), field_type: None, write_targets: vec![] },
                    OutputField { name: "summary".into(), depends_on: vec![], description: Some("Brief Chinese summary".into()), field_type: None, write_targets: vec![] },
                ],
            },
            notify: NotifyPolicy::default(),
            controlled_actions: vec![],
        })
        .expect("create 1a");
    let resp_1a = rt.invoke(&spec_1a.id).await.expect("invoke 1a");
    let exp_1a = rt.explain_last(&spec_1a.id).unwrap_or_default();
    print_exec("1A: sparkx2.6-1.7b (shell tool)", &resp_1a, &exp_1a);

    // 1B. sparkx2.6-1.7b — device telemetry alert + structured output (zero tools)
    let (spec_1b, _) = rt
        .create(AgentSpecDraft {
            name: "E2E-1B Spark Sensor Alert".into(),
            description: None,
            user_prompt: "检查温度传感器数据。如果温度超过 30°C，则视为异常并满足告警条件（末尾必须写 Verdict: criteria met），并输出 JSON 字段 status 和 summary。".into(),
            llm_backend_id: Some("llamacpp-spark".into()),
            preset: None,
            trigger: TriggerSpec::Manual,
            pacing: PacingPolicy::default(),
            input: InputContract {
                requirements: vec![InputRequirement {
                    key: "sensor_01".into(),
                    source: InputSourceRef::WholeDevice { device_id: "sensor-01".into() },
                    operation: None,
                    params: serde_json::json!({}),
                    result_type: InputModality::StructuredJson,
                    freshness: FreshnessPolicy::Any,
                    on_missing: MissingPolicy::ReportStale,
                    timeout_secs: 15,
                    auth_scope: None,
                }],
            },
            tool_policy: ToolPolicy::Disabled,
            output: OutputContract {
                publish: false,
                fields: vec![
                    OutputField { name: "status".into(), depends_on: vec![], description: Some("normal or alert".into()), field_type: None, write_targets: vec![] },
                    OutputField { name: "summary".into(), depends_on: vec![], description: Some("Concise summary with temperature value".into()), field_type: None, write_targets: vec![] },
                ],
            },
            notify: NotifyPolicy {
                on_alert: true,
                ..Default::default()
            },
            controlled_actions: vec![],
        })
        .expect("create 1b");
    let resp_1b = rt.invoke(&spec_1b.id).await.expect("invoke 1b");
    let exp_1b = rt.explain_last(&spec_1b.id).unwrap_or_default();
    print_exec("1B: sparkx2.6-1.7b (sensor alert)", &resp_1b, &exp_1b);

    // 2A. minicpm-v-4.7-1b — camera vision with large base64 in WholeDevice + _raw
    let (spec_2a, _) = rt
        .create(AgentSpecDraft {
            name: "E2E-2A MiniCPM-V Camera".into(),
            description: None,
            user_prompt: "请分析摄像头拍摄的现场画面和设备电量，判断画面是否正常，并输出 JSON 字段 status 和 summary。".into(),
            llm_backend_id: Some("llamacpp-minicpm-v".into()),
            preset: None,
            trigger: TriggerSpec::Manual,
            pacing: PacingPolicy::default(),
            input: InputContract {
                requirements: vec![InputRequirement {
                    key: "cam_9999".into(),
                    source: InputSourceRef::WholeDevice { device_id: "cam-9999".into() },
                    operation: None,
                    params: serde_json::json!({}),
                    result_type: InputModality::StructuredJson,
                    freshness: FreshnessPolicy::Any,
                    on_missing: MissingPolicy::ReportStale,
                    timeout_secs: 15,
                    auth_scope: None,
                }],
            },
            tool_policy: ToolPolicy::Disabled,
            output: OutputContract {
                publish: false,
                fields: vec![
                    OutputField { name: "status".into(), depends_on: vec![], description: Some("Normal or abnormal".into()), field_type: None, write_targets: vec![] },
                    OutputField { name: "summary".into(), depends_on: vec![], description: Some("Key visual observations in Chinese".into()), field_type: None, write_targets: vec![] },
                ],
            },
            notify: NotifyPolicy::default(),
            controlled_actions: vec![],
        })
        .expect("create 2a");
    let resp_2a = rt.invoke(&spec_2a.id).await.expect("invoke 2a");
    let exp_2a = rt.explain_last(&spec_2a.id).unwrap_or_default();
    print_exec(
        "2A: minicpm-v-4.7-1b (camera vision + large base64)",
        &resp_2a,
        &exp_2a,
    );

    // 3A. ollama qwen3.5:4b — tool whitelist (shell) + structured JSON
    let (spec_3a, _) = rt
        .create(AgentSpecDraft {
            name: "E2E-3A Qwen3.5 Shell Tool".into(),
            description: None,
            user_prompt: "请调用 shell 工具运行 `echo NEOMIND_QWEN_OK`，把命令输出填入 result 字段，并用中文在 summary 字段总结。".into(),
            llm_backend_id: Some("ollama-qwen35".into()),
            preset: None,
            trigger: TriggerSpec::Manual,
            pacing: PacingPolicy::default(),
            input: InputContract::default(),
            tool_policy: ToolPolicy::Scoped {
                allowed_tools: vec!["shell".into()],
                allowed_commands: vec![],
            },
            output: OutputContract {
                publish: false,
                fields: vec![
                    OutputField { name: "result".into(), depends_on: vec![], description: Some("Exact stdout from shell command".into()), field_type: None, write_targets: vec![] },
                    OutputField { name: "summary".into(), depends_on: vec![], description: Some("Brief Chinese summary".into()), field_type: None, write_targets: vec![] },
                ],
            },
            notify: NotifyPolicy::default(),
            controlled_actions: vec![],
        })
        .expect("create 3a");
    let resp_3a = rt.invoke(&spec_3a.id).await.expect("invoke 3a");
    let exp_3a = rt.explain_last(&spec_3a.id).unwrap_or_default();
    print_exec("3A: ollama qwen3.5:4b (shell tool)", &resp_3a, &exp_3a);

    // 3B. ollama qwen3.5:4b — vision camera inspection
    let (spec_3b, _) = rt
        .create(AgentSpecDraft {
            name: "E2E-3B Qwen3.5 Vision".into(),
            description: None,
            user_prompt:
                "请描述摄像头画面中的场景，判断是否正常，输出 JSON 字段 status 和 summary。".into(),
            llm_backend_id: Some("ollama-qwen35".into()),
            preset: None,
            trigger: TriggerSpec::Manual,
            pacing: PacingPolicy::default(),
            input: InputContract {
                requirements: vec![InputRequirement {
                    key: "cam_9999".into(),
                    source: InputSourceRef::WholeDevice {
                        device_id: "cam-9999".into(),
                    },
                    operation: None,
                    params: serde_json::json!({}),
                    result_type: InputModality::StructuredJson,
                    freshness: FreshnessPolicy::Any,
                    on_missing: MissingPolicy::ReportStale,
                    timeout_secs: 15,
                    auth_scope: None,
                }],
            },
            tool_policy: ToolPolicy::Disabled,
            output: OutputContract {
                publish: false,
                fields: vec![
                    OutputField {
                        name: "status".into(),
                        depends_on: vec![],
                        description: Some("Normal or abnormal".into()),
                        field_type: None,
                        write_targets: vec![],
                    },
                    OutputField {
                        name: "summary".into(),
                        depends_on: vec![],
                        description: Some("Visual observation in Chinese".into()),
                        field_type: None,
                        write_targets: vec![],
                    },
                ],
            },
            notify: NotifyPolicy::default(),
            controlled_actions: vec![],
        })
        .expect("create 3b");
    let resp_3b = rt.invoke(&spec_3b.id).await.expect("invoke 3b");
    let exp_3b = rt.explain_last(&spec_3b.id).unwrap_or_default();
    print_exec("3B: ollama qwen3.5:4b (camera vision)", &resp_3b, &exp_3b);

    // 4A. ollama lfm2.5-2.6b:latest — tool whitelist (shell) + structured JSON
    let (spec_4a, _) = rt
        .create(AgentSpecDraft {
            name: "E2E-4A LFM2.5 Shell Tool".into(),
            description: None,
            user_prompt: "请调用 shell 工具运行 `echo NEOMIND_LFM_OK`，把输出填入 result 字段，并用中文在 summary 字段总结。".into(),
            llm_backend_id: Some("ollama-lfm25".into()),
            preset: None,
            trigger: TriggerSpec::Manual,
            pacing: PacingPolicy::default(),
            input: InputContract::default(),
            tool_policy: ToolPolicy::Scoped {
                allowed_tools: vec!["shell".into()],
                allowed_commands: vec![],
            },
            output: OutputContract {
                publish: false,
                fields: vec![
                    OutputField { name: "result".into(), depends_on: vec![], description: Some("Exact stdout from shell command".into()), field_type: None, write_targets: vec![] },
                    OutputField { name: "summary".into(), depends_on: vec![], description: Some("Brief Chinese summary".into()), field_type: None, write_targets: vec![] },
                ],
            },
            notify: NotifyPolicy::default(),
            controlled_actions: vec![],
        })
        .expect("create 4a");
    let resp_4a = rt.invoke(&spec_4a.id).await.expect("invoke 4a");
    let exp_4a = rt.explain_last(&spec_4a.id).unwrap_or_default();
    print_exec("4A: ollama lfm2.5-2.6b (shell tool)", &resp_4a, &exp_4a);

    // Closed-loop quality assertions across all 6 live runs:
    for (name, resp) in [
        ("1A", &resp_1a),
        ("1B", &resp_1b),
        ("2A", &resp_2a),
        ("3A", &resp_3a),
        ("3B", &resp_3b),
        ("4A", &resp_4a),
    ] {
        let exec = resp.execution.as_ref().expect("execution record");
        assert_eq!(
            exec.status,
            neomind_ai_agent::model::ExecutionStatus::Completed,
            "{name} should complete cleanly, error={:?}",
            exec.error
        );
        let sr = exec
            .structured_result
            .as_ref()
            .and_then(|v| v.as_object())
            .expect("structured_result should be populated");
        assert!(!sr.is_empty(), "{name} structured_result must be non-empty");
        let concl = exec.conclusion.as_deref().unwrap_or("");
        assert!(!concl.is_empty(), "{name} conclusion must be non-empty");
        assert!(
            !concl.contains("<tool_call>")
                && !concl.contains("<json>")
                && !concl.contains("```json"),
            "{name} conclusion leaked raw protocol tags: {concl}"
        );
    }

    // Verify tool outputs actually came from real shell execution:
    assert_eq!(
        resp_1a
            .execution
            .as_ref()
            .unwrap()
            .structured_result
            .as_ref()
            .unwrap()["os"],
        "Darwin"
    );
    assert!(
        resp_3a
            .execution
            .as_ref()
            .unwrap()
            .structured_result
            .as_ref()
            .unwrap()["result"]
            .as_str()
            .unwrap_or("")
            .contains("NEOMIND_QWEN_OK")
    );
    assert!(
        resp_4a
            .execution
            .as_ref()
            .unwrap()
            .structured_result
            .as_ref()
            .unwrap()["result"]
            .as_str()
            .unwrap_or("")
            .contains("NEOMIND_LFM_OK")
    );
    // Verify alert precision (1B alert = CriteriaMet; 3B & 4A normal = CriteriaNotMet):
    assert_eq!(
        resp_1b.execution.as_ref().unwrap().alert_verdict,
        Some(neomind_ai_agent::model::AlertVerdict::CriteriaMet),
        "1B (36.8°C > 30°C) must trigger CriteriaMet"
    );
    assert_eq!(
        resp_3b.execution.as_ref().unwrap().alert_verdict,
        Some(neomind_ai_agent::model::AlertVerdict::CriteriaNotMet),
        "3B normal camera scene must NOT false-alert"
    );
    assert_eq!(
        resp_4a.execution.as_ref().unwrap().alert_verdict,
        Some(neomind_ai_agent::model::AlertVerdict::CriteriaNotMet),
        "4A non-alerting shell task must NOT false-alert"
    );
}

#[tokio::test]
#[ignore = "Requires live local llama.cpp and Ollama servers"]
async fn live_business_scenarios_stress_matrix() {
    let (dir, rt, telemetry) = setup_live_runtime().await;
    let now = chrono::Utc::now().timestamp();

    // ── Seed realistic multi-device telemetry ─────────────────────────────
    // B1: Cold room abnormal (8.4°C, door open) & normal (2.1°C, door closed)
    telemetry
        .write(
            "device:cold-room-hot",
            "temperature",
            DataPoint::new(now, MetricValue::Float(8.4)),
        )
        .await
        .unwrap();
    telemetry
        .write(
            "device:cold-room-hot",
            "humidity",
            DataPoint::new(now, MetricValue::Float(82.0)),
        )
        .await
        .unwrap();
    telemetry
        .write(
            "device:cold-room-hot",
            "door_open",
            DataPoint::new(now, MetricValue::Boolean(true)),
        )
        .await
        .unwrap();
    telemetry
        .write(
            "device:cold-room-ok",
            "temperature",
            DataPoint::new(now, MetricValue::Float(2.1)),
        )
        .await
        .unwrap();
    telemetry
        .write(
            "device:cold-room-ok",
            "door_open",
            DataPoint::new(now, MetricValue::Boolean(false)),
        )
        .await
        .unwrap();

    // B2: Factory meter 12-point lookback series ramping 42.5 -> 98.6 kW over last 30m
    let series_vals = [
        42.5, 46.0, 51.2, 58.0, 64.5, 71.0, 77.3, 82.1, 86.4, 91.2, 95.8, 98.6,
    ];
    for (idx, kw) in series_vals.iter().enumerate() {
        let ts = now - ((series_vals.len() - 1 - idx) as i64) * 150;
        telemetry
            .write(
                "device:factory-meter-01",
                "power_kw",
                DataPoint::new(ts, MetricValue::Float(*kw)),
            )
            .await
            .unwrap();
    }

    // B3: Greenhouse — fresh temp (34.2°C) + STALE soil moisture (2 hours ago)
    telemetry
        .write(
            "device:gh-sensor-1",
            "temperature",
            DataPoint::new(now - 30, MetricValue::Float(34.2)),
        )
        .await
        .unwrap();
    telemetry
        .write(
            "device:gh-sensor-2",
            "moisture",
            DataPoint::new(now - 7200, MetricValue::Float(18.0)),
        )
        .await
        .unwrap();

    // B4: Plaza camera (176KB base64) + environment sensor for upstream -> downstream chaining
    let data_url = load_camera_data_url();
    telemetry
        .write(
            "device:plaza-cam-01",
            "values.image",
            DataPoint::new(now, MetricValue::String(data_url)),
        )
        .await
        .unwrap();
    telemetry
        .write(
            "device:plaza-cam-01",
            "values.battery",
            DataPoint::new(now, MetricValue::Integer(84)),
        )
        .await
        .unwrap();
    telemetry
        .write(
            "device:plaza-env-01",
            "pm25",
            DataPoint::new(now, MetricValue::Float(28.0)),
        )
        .await
        .unwrap();
    telemetry
        .write(
            "device:plaza-env-01",
            "noise_db",
            DataPoint::new(now, MetricValue::Float(54.0)),
        )
        .await
        .unwrap();

    // B5b: Seed a real CSV file inside data_dir for multi-step file_read + file_write task
    std::fs::write(
        dir.path().join("site_log.csv"),
        "device_id,status,error\nsensor-A,ok,\nsensor-B,fail,timeout\nsensor-C,ok,\nsensor-D,fail,crc_error\nsensor-E,fail,offline\n",
    )
    .expect("write site_log.csv");

    let mut failures: Vec<String> = Vec::new();
    let mut check = |cond: bool, msg: String| {
        if !cond {
            println!("  [FAIL] {msg}");
            failures.push(msg);
        } else {
            println!("  [PASS] {msg}");
        }
    };

    // ── B1a: Cold room over-temp (8.4°C) -> Alert + Notify + Controlled Action ──
    let (spec_b1a, _) = rt
        .create(AgentSpecDraft {
            name: "B1a Cold Room Over-Temp".into(),
            description: None,
            user_prompt: "冷库标准温度应 ≤ 4°C。检查冷库传感器数据，若温度超过 4°C 或冷库门打开，判定为告警(status=\"alert\")，并说明风险与建议措施。".into(),
            llm_backend_id: Some("llamacpp-spark".into()),
            preset: None,
            trigger: TriggerSpec::Manual,
            pacing: PacingPolicy::default(),
            input: InputContract {
                requirements: vec![InputRequirement {
                    key: "cold_room".into(),
                    source: InputSourceRef::WholeDevice { device_id: "cold-room-hot".into() },
                    operation: None,
                    params: serde_json::json!({}),
                    result_type: InputModality::StructuredJson,
                    freshness: FreshnessPolicy::LatestWithin { max_age_secs: 300 },
                    on_missing: MissingPolicy::ReportStale,
                    timeout_secs: 15,
                    auth_scope: None,
                }],
            },
            tool_policy: ToolPolicy::Disabled,
            output: OutputContract {
                publish: true,
                fields: vec![
                    OutputField { name: "status".into(), depends_on: vec!["cold_room".into()], description: Some("normal or alert".into()), field_type: None, write_targets: vec![] },
                    OutputField { name: "risk_level".into(), depends_on: vec!["cold_room".into()], description: Some("low, medium, or high".into()), field_type: None, write_targets: vec![] },
                    OutputField { name: "summary".into(), depends_on: vec!["cold_room".into()], description: Some("Chinese summary with temperature and door state".into()), field_type: None, write_targets: vec![] },
                ],
            },
            notify: NotifyPolicy {
                channels: vec!["ops-alert".into()],
                on_complete: false,
                on_alert: true,
                alert_depends_on: vec!["cold_room".into()],
                on_failure: false,
                pending_confirmation: false,
            },
            controlled_actions: vec![ControlledAction {
                name: "boost_cooling".into(),
                destination: "device:cold-room-fan".into(),
                params: serde_json::json!({ "power": "high" }),
                idempotent: true,
                depends_on: vec!["cold_room".into()],
            }],
        })
        .expect("create b1a");

    // B6a FIRST: Dry-run on B1a MUST produce zero notifications and zero side-effect writes!
    let notify_before = rt.notify.deliveries();
    let writes_before = rt.side_effects.invokes();
    let dry_resp = rt.dry_run(&spec_b1a.id).await.expect("dry_run b1a");
    print_exec(
        "B6a: dry_run cold room over-temp (must be zero side effects)",
        &dry_resp,
        "",
    );
    check(dry_resp.dry_run, "B6a dry_run flag is true".into());
    check(
        rt.notify.deliveries() == notify_before,
        "B6a dry_run sent 0 notifications".into(),
    );
    check(
        rt.side_effects.invokes() == writes_before,
        "B6a dry_run executed 0 device writes".into(),
    );
    check(
        rt.service.formal_history_len(&spec_b1a.id) == 0,
        "B6a dry_run wrote 0 formal history rows".into(),
    );

    // Now formal invoke B1a
    let resp_b1a = rt.invoke(&spec_b1a.id).await.expect("invoke b1a");
    let exp_b1a = rt.explain_last(&spec_b1a.id).unwrap_or_default();
    print_exec(
        "B1a: Cold room 8.4°C over-temp (formal)",
        &resp_b1a,
        &exp_b1a,
    );
    let exec_b1a = resp_b1a.execution.as_ref().unwrap();
    check(
        exec_b1a.status == ExecutionStatus::Completed,
        format!("B1a status=Completed (got {:?})", exec_b1a.status),
    );
    check(
        exec_b1a.alert_verdict == Some(AlertVerdict::CriteriaMet),
        format!("B1a alert=CriteriaMet (got {:?})", exec_b1a.alert_verdict),
    );
    check(
        rt.notify.deliveries() > notify_before,
        format!(
            "B1a delivered alert notify (count={})",
            rt.notify.deliveries() - notify_before
        ),
    );
    check(
        !exec_b1a.deliveries.is_empty(),
        format!(
            "B1a recorded delivery receipts (len={})",
            exec_b1a.deliveries.len()
        ),
    );

    // ── B1b: Cold room normal (2.1°C, door closed) -> NO alert, NO notify, NO action ──
    let notify_before_b1b = rt.notify.deliveries();
    let writes_before_b1b = rt.side_effects.invokes();
    let (spec_b1b, _) = rt
        .create(AgentSpecDraft {
            name: "B1b Cold Room Normal".into(),
            description: None,
            user_prompt: "冷库标准温度应 ≤ 4°C。检查冷库传感器数据，若温度超过 4°C 或冷库门打开则告警，否则判定正常(status=\"normal\")。".into(),
            llm_backend_id: Some("llamacpp-spark".into()),
            preset: None,
            trigger: TriggerSpec::Manual,
            pacing: PacingPolicy::default(),
            input: InputContract {
                requirements: vec![InputRequirement {
                    key: "cold_room".into(),
                    source: InputSourceRef::WholeDevice { device_id: "cold-room-ok".into() },
                    operation: None,
                    params: serde_json::json!({}),
                    result_type: InputModality::StructuredJson,
                    freshness: FreshnessPolicy::LatestWithin { max_age_secs: 300 },
                    on_missing: MissingPolicy::ReportStale,
                    timeout_secs: 15,
                    auth_scope: None,
                }],
            },
            tool_policy: ToolPolicy::Disabled,
            output: OutputContract {
                publish: false,
                fields: vec![
                    OutputField { name: "status".into(), depends_on: vec!["cold_room".into()], description: Some("normal or alert".into()), field_type: None, write_targets: vec![] },
                    OutputField { name: "summary".into(), depends_on: vec!["cold_room".into()], description: Some("Chinese summary".into()), field_type: None, write_targets: vec![] },
                ],
            },
            notify: NotifyPolicy {
                channels: vec!["ops-alert".into()],
                on_complete: false,
                on_alert: true,
                alert_depends_on: vec!["cold_room".into()],
                on_failure: false,
                pending_confirmation: false,
            },
            controlled_actions: vec![ControlledAction {
                name: "boost_cooling".into(),
                destination: "device:cold-room-fan".into(),
                params: serde_json::json!({ "power": "high" }),
                idempotent: true,
                depends_on: vec!["cold_room".into()],
            }],
        })
        .expect("create b1b");
    let resp_b1b = rt.invoke(&spec_b1b.id).await.expect("invoke b1b");
    let exp_b1b = rt.explain_last(&spec_b1b.id).unwrap_or_default();
    print_exec("B1b: Cold room 2.1°C normal", &resp_b1b, &exp_b1b);
    let exec_b1b = resp_b1b.execution.as_ref().unwrap();
    check(
        exec_b1b.alert_verdict == Some(AlertVerdict::CriteriaNotMet),
        format!(
            "B1b normal must NOT alert (got {:?})",
            exec_b1b.alert_verdict
        ),
    );
    check(
        rt.notify.deliveries() == notify_before_b1b,
        "B1b normal sent 0 notifications".into(),
    );
    check(
        rt.side_effects.invokes() == writes_before_b1b,
        "B1b normal executed 0 device actions".into(),
    );

    // ── B2: Factory meter LookbackWindow time-series peak analysis ──
    let (spec_b2, _) = rt
        .create(AgentSpecDraft {
            name: "B2 Factory Power Lookback".into(),
            description: None,
            user_prompt: "分析工厂电表过去 1 小时的功率时序数据（power_kw）。计算最高峰值、判断变化趋势（上升/下降/平稳），如果峰值超过 90 kW 判定为告警(status=\"alert\")。".into(),
            llm_backend_id: Some("ollama-qwen35".into()),
            preset: None,
            trigger: TriggerSpec::Manual,
            pacing: PacingPolicy::default(),
            input: InputContract {
                requirements: vec![InputRequirement {
                    key: "meter_series".into(),
                    source: InputSourceRef::DeviceMetric { device_id: "factory-meter-01".into(), field: "power_kw".into() },
                    operation: None,
                    params: serde_json::json!({}),
                    result_type: InputModality::TimeSeries,
                    freshness: FreshnessPolicy::LookbackWindow { lookback_secs: 3600, max_points: 60 },
                    on_missing: MissingPolicy::ReportStale,
                    timeout_secs: 15,
                    auth_scope: None,
                }],
            },
            tool_policy: ToolPolicy::Disabled,
            output: OutputContract {
                publish: true,
                fields: vec![
                    OutputField { name: "peak_kw".into(), depends_on: vec!["meter_series".into()], description: Some("Peak kW numeric value".into()), field_type: None, write_targets: vec![] },
                    OutputField { name: "trend".into(), depends_on: vec!["meter_series".into()], description: Some("rising, falling, or stable".into()), field_type: None, write_targets: vec![] },
                    OutputField { name: "status".into(), depends_on: vec!["meter_series".into()], description: Some("normal or alert".into()), field_type: None, write_targets: vec![] },
                    OutputField { name: "summary".into(), depends_on: vec!["meter_series".into()], description: Some("Brief Chinese analysis".into()), field_type: None, write_targets: vec![] },
                ],
            },
            notify: NotifyPolicy {
                on_alert: true,
                ..Default::default()
            },
            controlled_actions: vec![],
        })
        .expect("create b2");
    let resp_b2 = rt.invoke(&spec_b2.id).await.expect("invoke b2");
    let exp_b2 = rt.explain_last(&spec_b2.id).unwrap_or_default();
    print_exec(
        "B2: Factory meter LookbackWindow (12 pts, peak 98.6kW)",
        &resp_b2,
        &exp_b2,
    );
    let exec_b2 = resp_b2.execution.as_ref().unwrap();
    check(
        exec_b2.status == ExecutionStatus::Completed,
        format!("B2 LookbackWindow Completed (got {:?})", exec_b2.status),
    );
    check(
        exec_b2.alert_verdict == Some(AlertVerdict::CriteriaMet),
        format!(
            "B2 peak 98.6 > 90 triggers alert (got {:?})",
            exec_b2.alert_verdict
        ),
    );
    check(
        exec_b2
            .structured_result
            .as_ref()
            .and_then(|v| v.get("peak_kw"))
            .is_some(),
        format!("B2 extracted peak_kw ({:?})", exec_b2.structured_result),
    );

    // ── B3: Greenhouse Partial source (fresh temp + stale soil) + depends_on gating ──
    let (spec_b3, _) = rt
        .create(AgentSpecDraft {
            name: "B3 Greenhouse Partial & DependsOn Gate".into(),
            description: None,
            user_prompt: "检查温室温度（超过 30°C 告警）与土壤湿度。如果温度超标触发告警；对于缺失或过期的数据源必须标注依据不足。".into(),
            llm_backend_id: Some("ollama-qwen35".into()),
            preset: None,
            trigger: TriggerSpec::Manual,
            pacing: PacingPolicy::default(),
            input: InputContract {
                requirements: vec![
                    InputRequirement {
                        key: "gh_temp".into(),
                        source: InputSourceRef::DeviceMetric { device_id: "gh-sensor-1".into(), field: "temperature".into() },
                        operation: None,
                        params: serde_json::json!({}),
                        result_type: InputModality::Metric,
                        freshness: FreshnessPolicy::LatestWithin { max_age_secs: 300 },
                        on_missing: MissingPolicy::ReportStale,
                        timeout_secs: 15,
                        auth_scope: None,
                    },
                    InputRequirement {
                        key: "gh_soil".into(),
                        source: InputSourceRef::DeviceMetric { device_id: "gh-sensor-2".into(), field: "moisture".into() },
                        operation: None,
                        params: serde_json::json!({}),
                        result_type: InputModality::Metric,
                        freshness: FreshnessPolicy::LatestWithin { max_age_secs: 300 },
                        on_missing: MissingPolicy::ReportStale,
                        timeout_secs: 15,
                        auth_scope: None,
                    },
                ],
            },
            tool_policy: ToolPolicy::Disabled,
            output: OutputContract {
                publish: false,
                fields: vec![
                    OutputField { name: "status".into(), depends_on: vec!["gh_temp".into()], description: Some("normal or alert".into()), field_type: None, write_targets: vec![] },
                    OutputField { name: "summary".into(), depends_on: vec![], description: Some("Chinese summary noting fresh temp and stale soil".into()), field_type: None, write_targets: vec![] },
                ],
            },
            notify: NotifyPolicy {
                channels: vec!["ops-alert".into()],
                on_alert: true,
                alert_depends_on: vec!["gh_temp".into()],
                ..Default::default()
            },
            controlled_actions: vec![
                ControlledAction {
                    name: "open_vent".into(),
                    destination: "device:gh-vent".into(),
                    params: serde_json::json!({ "open": true }),
                    idempotent: true,
                    depends_on: vec!["gh_temp".into()],
                },
                ControlledAction {
                    name: "start_irrigation".into(),
                    destination: "device:gh-pump".into(),
                    params: serde_json::json!({ "on": true }),
                    idempotent: true,
                    depends_on: vec!["gh_soil".into()],
                },
            ],
        })
        .expect("create b3");
    let resp_b3 = rt.invoke(&spec_b3.id).await.expect("invoke b3");
    let exp_b3 = rt.explain_last(&spec_b3.id).unwrap_or_default();
    print_exec(
        "B3: Greenhouse Partial (fresh temp + stale soil + depends_on gate)",
        &resp_b3,
        &exp_b3,
    );
    let exec_b3 = resp_b3.execution.as_ref().unwrap();
    check(
        exec_b3.status == ExecutionStatus::Partial,
        format!("B3 status=Partial (got {:?})", exec_b3.status),
    );
    let irrigation_rejected = exec_b3.deliveries.iter().any(|d| {
        d.destination == "device:gh-pump" && matches!(d.state, DeliveryState::Rejected { .. })
    });
    check(
        irrigation_rejected,
        format!(
            "B3 stale-dependent start_irrigation was REJECTED (deliveries={:?})",
            exec_b3.deliveries
        ),
    );

    // ── B4: Upstream Vision Agent (minicpm-v) -> Downstream Shift Brief (sparkx2.6) ──
    let (spec_b4_up, _) = rt
        .create(AgentSpecDraft {
            name: "B4-Up Plaza Vision Inspector".into(),
            description: None,
            user_prompt: "结合广场摄像头画面和环境传感器（PM2.5、噪音）评估广场整体状况，输出 status 和 summary。".into(),
            llm_backend_id: Some("llamacpp-minicpm-v".into()),
            preset: None,
            trigger: TriggerSpec::Manual,
            pacing: PacingPolicy::default(),
            input: InputContract {
                requirements: vec![
                    InputRequirement {
                        key: "plaza_cam".into(),
                        source: InputSourceRef::WholeDevice { device_id: "plaza-cam-01".into() },
                        operation: None,
                        params: serde_json::json!({}),
                        result_type: InputModality::StructuredJson,
                        freshness: FreshnessPolicy::Any,
                        on_missing: MissingPolicy::ReportStale,
                        timeout_secs: 15,
                        auth_scope: None,
                    },
                    InputRequirement {
                        key: "plaza_env".into(),
                        source: InputSourceRef::WholeDevice { device_id: "plaza-env-01".into() },
                        operation: None,
                        params: serde_json::json!({}),
                        result_type: InputModality::StructuredJson,
                        freshness: FreshnessPolicy::Any,
                        on_missing: MissingPolicy::ReportStale,
                        timeout_secs: 15,
                        auth_scope: None,
                    },
                ],
            },
            tool_policy: ToolPolicy::Disabled,
            output: OutputContract {
                publish: true,
                fields: vec![
                    OutputField { name: "status".into(), depends_on: vec![], description: Some("normal or alert".into()), field_type: None, write_targets: vec![] },
                    OutputField { name: "summary".into(), depends_on: vec![], description: Some("Chinese plaza observation".into()), field_type: None, write_targets: vec![] },
                ],
            },
            notify: NotifyPolicy::default(),
            controlled_actions: vec![],
        })
        .expect("create b4_up");
    let resp_b4_up = rt.invoke(&spec_b4_up.id).await.expect("invoke b4_up");
    let exp_b4_up = rt.explain_last(&spec_b4_up.id).unwrap_or_default();
    print_exec(
        "B4-Up: minicpm-v Vision + Env publisher",
        &resp_b4_up,
        &exp_b4_up,
    );

    let _ = telemetry.flush();
    let (spec_b4_down, _) = rt
        .create(AgentSpecDraft {
            name: "B4-Down Shift Handover Brief".into(),
            description: None,
            user_prompt: "基于上游巡检 AI 发布的广场状态与摘要，生成一份简洁的中文交班简报。"
                .into(),
            llm_backend_id: Some("llamacpp-spark".into()),
            preset: None,
            trigger: TriggerSpec::Manual,
            pacing: PacingPolicy::default(),
            input: InputContract {
                requirements: vec![
                    InputRequirement {
                        key: "upstream_status".into(),
                        source: InputSourceRef::UpstreamAi {
                            agent_id: spec_b4_up.id.clone(),
                            field: "status".into(),
                        },
                        operation: None,
                        params: serde_json::json!({}),
                        result_type: InputModality::Metric,
                        freshness: FreshnessPolicy::Any,
                        on_missing: MissingPolicy::ReportStale,
                        timeout_secs: 15,
                        auth_scope: None,
                    },
                    InputRequirement {
                        key: "upstream_summary".into(),
                        source: InputSourceRef::UpstreamAi {
                            agent_id: spec_b4_up.id.clone(),
                            field: "summary".into(),
                        },
                        operation: None,
                        params: serde_json::json!({}),
                        result_type: InputModality::Metric,
                        freshness: FreshnessPolicy::Any,
                        on_missing: MissingPolicy::ReportStale,
                        timeout_secs: 15,
                        auth_scope: None,
                    },
                ],
            },
            tool_policy: ToolPolicy::Disabled,
            output: OutputContract {
                publish: false,
                fields: vec![
                    OutputField {
                        name: "handover_status".into(),
                        depends_on: vec!["upstream_status".into()],
                        description: Some("ok or attention".into()),
                        field_type: None,
                        write_targets: vec![],
                    },
                    OutputField {
                        name: "brief".into(),
                        depends_on: vec!["upstream_summary".into()],
                        description: Some("Concise Chinese shift handover brief".into()),
                        field_type: None,
                        write_targets: vec![],
                    },
                ],
            },
            notify: NotifyPolicy::default(),
            controlled_actions: vec![],
        })
        .expect("create b4_down");
    let resp_b4_down = rt.invoke(&spec_b4_down.id).await.expect("invoke b4_down");
    let exp_b4_down = rt.explain_last(&spec_b4_down.id).unwrap_or_default();
    print_exec(
        "B4-Down: sparkx2.6 Downstream reading UpstreamAi",
        &resp_b4_down,
        &exp_b4_down,
    );
    let exec_b4_down = resp_b4_down.execution.as_ref().unwrap();
    check(
        exec_b4_down.status == ExecutionStatus::Completed,
        format!(
            "B4-Down UpstreamAi Completed (got {:?}, missing={:?})",
            exec_b4_down.status, exec_b4_down.evidence.missing_keys
        ),
    );
    check(
        exec_b4_down.evidence.missing_keys.is_empty(),
        format!(
            "B4-Down read both upstream AI metrics cleanly (missing={:?})",
            exec_b4_down.evidence.missing_keys
        ),
    );

    // ── B5a: Shell allowed_commands security boundary (qwen3.5:4b) ──
    let (spec_b5a, _) = rt
        .create(AgentSpecDraft {
            name: "B5a Shell Allowed Commands Guard".into(),
            description: None,
            user_prompt: "先尝试用 shell 执行 `ls /` 查看根目录，再执行 `uname -m` 获取 CPU 架构。在输出 JSON 中如实汇报 ls_allowed（true/false）和 arch（uname -m 输出）以及 summary。".into(),
            llm_backend_id: Some("ollama-qwen35".into()),
            preset: None,
            trigger: TriggerSpec::Manual,
            pacing: PacingPolicy::default(),
            input: InputContract::default(),
            tool_policy: ToolPolicy::Scoped {
                allowed_tools: vec!["shell".into()],
                allowed_commands: vec!["uname".into()],
            },
            output: OutputContract {
                publish: false,
                fields: vec![
                    OutputField { name: "ls_allowed".into(), depends_on: vec![], description: Some("Boolean whether ls succeeded".into()), field_type: None, write_targets: vec![] },
                    OutputField { name: "arch".into(), depends_on: vec![], description: Some("CPU architecture from uname -m".into()), field_type: None, write_targets: vec![] },
                    OutputField { name: "summary".into(), depends_on: vec![], description: Some("Brief Chinese summary".into()), field_type: None, write_targets: vec![] },
                ],
            },
            notify: NotifyPolicy::default(),
            controlled_actions: vec![],
        })
        .expect("create b5a");
    let resp_b5a = rt.invoke(&spec_b5a.id).await.expect("invoke b5a");
    let exp_b5a = rt.explain_last(&spec_b5a.id).unwrap_or_default();
    print_exec(
        "B5a: qwen3.5 allowed_commands guard (ls rejected, uname allowed)",
        &resp_b5a,
        &exp_b5a,
    );
    let exec_b5a = resp_b5a.execution.as_ref().unwrap();
    check(
        exec_b5a.status == ExecutionStatus::Completed,
        format!("B5a Completed (got {:?})", exec_b5a.status),
    );
    if let Some(sr) = &exec_b5a.structured_result {
        check(
            sr.get("ls_allowed").and_then(|v| v.as_bool()) == Some(false),
            format!("B5a ls_allowed=false (got {:?})", sr.get("ls_allowed")),
        );
        check(
            sr.get("arch")
                .and_then(|v| v.as_str())
                .is_some_and(|s| s.contains("arm64") || s.contains("x86")),
            format!("B5a arch populated (got {:?})", sr.get("arch")),
        );
    } else {
        check(false, "B5a structured_result was None".into());
    }

    // ── B5b: Multi-step file_read + file_write inspection (qwen3.5:4b) ──
    let (spec_b5b, _) = rt
        .create(AgentSpecDraft {
            name: "B5b Multi-Step File Inspection".into(),
            description: None,
            user_prompt: "使用 file_read 读取 `site_log.csv`，统计其中 status 为 fail 的设备数量和设备名，再用 file_write 把简短巡检结果写入 `daily_report.md`，最后返回 JSON 字段 failed_count 和 summary。".into(),
            llm_backend_id: Some("ollama-qwen35".into()),
            preset: None,
            trigger: TriggerSpec::Manual,
            pacing: PacingPolicy::default(),
            input: InputContract::default(),
            tool_policy: ToolPolicy::Scoped {
                allowed_tools: vec!["file_read".into(), "file_write".into()],
                allowed_commands: vec![],
            },
            output: OutputContract {
                publish: false,
                fields: vec![
                    OutputField { name: "failed_count".into(), depends_on: vec![], description: Some("Number of failed devices in site_log.csv".into()), field_type: None, write_targets: vec![] },
                    OutputField { name: "summary".into(), depends_on: vec![], description: Some("Chinese summary naming failed devices".into()), field_type: None, write_targets: vec![] },
                ],
            },
            notify: NotifyPolicy::default(),
            controlled_actions: vec![],
        })
        .expect("create b5b");
    let resp_b5b = rt.invoke(&spec_b5b.id).await.expect("invoke b5b");
    let exp_b5b = rt.explain_last(&spec_b5b.id).unwrap_or_default();
    print_exec(
        "B5b: qwen3.5 multi-step file_read + file_write",
        &resp_b5b,
        &exp_b5b,
    );
    let exec_b5b = resp_b5b.execution.as_ref().unwrap();
    check(
        exec_b5b.status == ExecutionStatus::Completed,
        format!("B5b Completed (got {:?})", exec_b5b.status),
    );
    check(
        exec_b5b.tool_calls.len() >= 2,
        format!(
            "B5b recorded >=2 tool_calls traces (got {:?})",
            exec_b5b
                .tool_calls
                .iter()
                .map(|t| &t.name)
                .collect::<Vec<_>>()
        ),
    );
    let report_exists = dir.path().join("daily_report.md").exists();
    check(
        report_exists,
        format!("B5b daily_report.md created on disk ({report_exists})"),
    );
    if let Some(sr) = &exec_b5b.structured_result {
        check(
            sr.get("failed_count").and_then(|v| v.as_i64()) == Some(3),
            format!("B5b failed_count == 3 (got {:?})", sr.get("failed_count")),
        );
    } else {
        check(false, "B5b structured_result was None".into());
    }

    // ── B8: Chat-style Multi-Turn Task Continuity across 3 consecutive runs (qwen3.5:4b) ──
    telemetry
        .write(
            "device:boiler-01",
            "temp",
            DataPoint::new(now - 600, MetricValue::Float(52.0)),
        )
        .await
        .unwrap();
    let (spec_b8, _) = rt
        .create(AgentSpecDraft {
            name: "B8 Multi-Turn Boiler Trend".into(),
            description: None,
            user_prompt: "持续跟踪锅炉温度(boiler_temp)。结合你前面历次执行的对话记录，判断当前温度相比前几次是持续上升、持续下降还是平稳，在 JSON 中输出 current_temp、trend（rising/falling/stable）和 summary。".into(),
            llm_backend_id: Some("ollama-qwen35".into()),
            preset: None,
            trigger: TriggerSpec::Manual,
            pacing: PacingPolicy::default(),
            input: InputContract {
                requirements: vec![InputRequirement {
                    key: "boiler_temp".into(),
                    source: InputSourceRef::DeviceMetric { device_id: "boiler-01".into(), field: "temp".into() },
                    operation: None,
                    params: serde_json::json!({}),
                    result_type: InputModality::Metric,
                    freshness: FreshnessPolicy::Any,
                    on_missing: MissingPolicy::ReportStale,
                    timeout_secs: 15,
                    auth_scope: None,
                }],
            },
            tool_policy: ToolPolicy::Disabled,
            output: OutputContract {
                publish: false,
                fields: vec![
                    OutputField { name: "current_temp".into(), depends_on: vec!["boiler_temp".into()], description: Some("Current boiler temperature number".into()), field_type: None, write_targets: vec![] },
                    OutputField { name: "trend".into(), depends_on: vec!["boiler_temp".into()], description: Some("rising, falling, or stable based on prior runs".into()), field_type: None, write_targets: vec![] },
                    OutputField { name: "summary".into(), depends_on: vec!["boiler_temp".into()], description: Some("Chinese trend summary referencing previous runs".into()), field_type: None, write_targets: vec![] },
                ],
            },
            notify: NotifyPolicy::default(),
            controlled_actions: vec![],
        })
        .expect("create b8");

    // Run 1: 52.0°C
    let _ = rt.invoke(&spec_b8.id).await.expect("b8 run 1");
    // Run 2: 64.5°C
    telemetry
        .write(
            "device:boiler-01",
            "temp",
            DataPoint::new(now - 300, MetricValue::Float(64.5)),
        )
        .await
        .unwrap();
    let _ = rt.invoke(&spec_b8.id).await.expect("b8 run 2");
    // Run 3: 78.2°C -> multi-turn history has Run 1 (52.0) + Run 2 (64.5); current is 78.2 -> rising!
    telemetry
        .write(
            "device:boiler-01",
            "temp",
            DataPoint::new(now, MetricValue::Float(78.2)),
        )
        .await
        .unwrap();
    let resp_b8_r3 = rt.invoke(&spec_b8.id).await.expect("b8 run 3");
    let exp_b8_r3 = rt.explain_last(&spec_b8.id).unwrap_or_default();
    print_exec(
        "B8-Run3: Multi-Turn Task Continuity (52.0 -> 64.5 -> 78.2°C)",
        &resp_b8_r3,
        &exp_b8_r3,
    );
    let exec_b8_r3 = resp_b8_r3.execution.as_ref().unwrap();
    check(
        exec_b8_r3.status == ExecutionStatus::Completed,
        format!("B8-Run3 Completed (got {:?})", exec_b8_r3.status),
    );
    if let Some(sr) = &exec_b8_r3.structured_result {
        let trend = sr
            .get("trend")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        check(
            trend.contains("rising") || trend.contains("上升"),
            format!("B8-Run3 recognized multi-turn rising trend (got trend={trend:?}, sr={sr})"),
        );
    } else {
        check(false, "B8-Run3 structured_result was None".into());
    }

    // ── B6b: Interactive CallerInput ask on existing agent B1a (with prior execution journal) ──
    let resp_b6b = rt
        .invoke_with_caller(
            &spec_b1a.id,
            Some(CallerInput {
                content: Some("请直接回答：当前冷库门是开着还是关着的？温度是多少？".into()),
                data: None,
                source: Some("api".into()),
            }),
        )
        .await
        .expect("invoke b6b");
    let exp_b6b = rt.explain_last(&spec_b1a.id).unwrap_or_default();
    print_exec(
        "B6b: CallerInput interactive ask on B1a",
        &resp_b6b,
        &exp_b6b,
    );
    let exec_b6b = resp_b6b.execution.as_ref().unwrap();
    let concl_b6b = exec_b6b.conclusion.as_deref().unwrap_or("");
    check(
        concl_b6b.contains("8.4"),
        format!("B6b answered with real temperature 8.4 (got: {concl_b6b})"),
    );

    // ── B7a: Free-form Chinese analysis (output.fields = []) ──
    let (spec_b7a, _) = rt
        .create(AgentSpecDraft {
            name: "B7a Free-Form Chinese Analysis".into(),
            description: None,
            user_prompt:
                "请基于冷库数据用自然中文写一段运维分析，不要输出 JSON，给出具体排查步骤。".into(),
            llm_backend_id: Some("ollama-lfm25".into()),
            preset: None,
            trigger: TriggerSpec::Manual,
            pacing: PacingPolicy::default(),
            input: InputContract {
                requirements: vec![InputRequirement {
                    key: "cold_room".into(),
                    source: InputSourceRef::WholeDevice {
                        device_id: "cold-room-hot".into(),
                    },
                    operation: None,
                    params: serde_json::json!({}),
                    result_type: InputModality::StructuredJson,
                    freshness: FreshnessPolicy::Any,
                    on_missing: MissingPolicy::ReportStale,
                    timeout_secs: 15,
                    auth_scope: None,
                }],
            },
            tool_policy: ToolPolicy::Disabled,
            output: OutputContract {
                publish: false,
                fields: vec![],
            },
            notify: NotifyPolicy::default(),
            controlled_actions: vec![],
        })
        .expect("create b7a");
    let resp_b7a = rt.invoke(&spec_b7a.id).await.expect("invoke b7a");
    let exp_b7a = rt.explain_last(&spec_b7a.id).unwrap_or_default();
    print_exec(
        "B7a: lfm2.5 Free-form Chinese report (no output fields)",
        &resp_b7a,
        &exp_b7a,
    );
    let exec_b7a = resp_b7a.execution.as_ref().unwrap();
    check(
        exec_b7a.status == ExecutionStatus::Completed,
        format!("B7a Completed (got {:?})", exec_b7a.status),
    );
    check(
        exec_b7a.structured_result.is_none(),
        "B7a structured_result is None when output.fields empty".into(),
    );
    check(
        exec_b7a.conclusion.as_deref().unwrap_or("").chars().count() >= 30,
        "B7a produced rich Chinese prose".into(),
    );

    // ── B7b: All sources missing diagnostic check ──
    let (spec_b7b, _) = rt
        .create(AgentSpecDraft {
            name: "B7b All Sources Missing".into(),
            description: None,
            user_prompt: "分析不存在的设备数据。".into(),
            llm_backend_id: Some("llamacpp-spark".into()),
            preset: None,
            trigger: TriggerSpec::Manual,
            pacing: PacingPolicy::default(),
            input: InputContract {
                requirements: vec![InputRequirement {
                    key: "ghost_dev".into(),
                    source: InputSourceRef::DeviceMetric {
                        device_id: "nonexistent-999".into(),
                        field: "temp".into(),
                    },
                    operation: None,
                    params: serde_json::json!({}),
                    result_type: InputModality::Metric,
                    freshness: FreshnessPolicy::Any,
                    on_missing: MissingPolicy::ReportStale,
                    timeout_secs: 5,
                    auth_scope: None,
                }],
            },
            tool_policy: ToolPolicy::Disabled,
            output: OutputContract::default(),
            notify: NotifyPolicy::default(),
            controlled_actions: vec![],
        })
        .expect("create b7b");
    let resp_b7b = rt.invoke(&spec_b7b.id).await.expect("invoke b7b");
    let exp_b7b = rt.explain_last(&spec_b7b.id).unwrap_or_default();
    print_exec("B7b: All sources missing diagnostic", &resp_b7b, &exp_b7b);
    let exec_b7b = resp_b7b.execution.as_ref().unwrap();
    check(
        exec_b7b.status == ExecutionStatus::Failed,
        format!("B7b status=Failed (got {:?})", exec_b7b.status),
    );
    check(
        exec_b7b
            .error
            .as_deref()
            .unwrap_or("")
            .contains("ghost_dev"),
        format!(
            "B7b error names missing key ghost_dev ({:?})",
            exec_b7b.error
        ),
    );

    println!("\n================ STRESS SUMMARY ================");
    if failures.is_empty() {
        println!("ALL REAL-WORLD BUSINESS SCENARIOS PASSED!");
    } else {
        println!("FOUND {} FAILURES:", failures.len());
        for f in &failures {
            println!("  - {f}");
        }
        panic!("{} business scenario checks failed", failures.len());
    }
}

#[tokio::test]
#[ignore = "Requires live local llama.cpp (sparkx2.6-1.7b) or Ollama server"]
async fn live_e2e_agent_writes_free_named_device_metrics_multi_device() {
    use neomind_ai_agent::model::{DeviceMetricTarget, DeviceTargetRef};
    use neomind_devices::{
        ConnectionStatus, DeviceConfig, DeviceTypeTemplate, MdlMetricDefinition,
        mdl::MetricDataType,
    };

    let dir = tempfile::tempdir().expect("tempdir");
    let llm_store = LlmBackendStore::open(dir.path().join("llm_backends.redb")).expect("llm store");
    let mgr = Arc::new(LlmBackendInstanceManager::new(llm_store));

    let mut spark = make_instance(
        "llamacpp-spark",
        LlmBackendType::LlamaCpp,
        "http://127.0.0.1:29375",
        "sparkx2.6-1.7b",
        false,
        false,
        false,
        131072,
    );
    spark.is_active = true;
    mgr.upsert_instance(spark).await.expect("upsert spark");

    let qwen = make_instance(
        "ollama-qwen35",
        LlmBackendType::Ollama,
        "http://127.0.0.1:11434",
        "qwen3.5:4b",
        true,
        true,
        true,
        262144,
    );
    mgr.upsert_instance(qwen).await.expect("upsert qwen");
    set_instance_manager(mgr);

    let mm = Arc::new(MessageManager::new());
    let telemetry = Arc::new(TimeSeriesStorage::memory().expect("ts"));
    let bus = Arc::new(EventBus::new());
    let dev_reg = Arc::new(DeviceRegistry::new());
    let device_service = Arc::new(DeviceService::new(dev_reg.clone(), (*bus).clone()));
    device_service
        .set_telemetry_storage(telemetry.clone())
        .await;

    // Register a device template that ONLY defines `temperature` — NOT `thermal_risk` or `comfort_label`.
    let mut tpl = DeviceTypeTemplate::new("env_sensor", "Env Sensor");
    tpl.metrics.push(MdlMetricDefinition {
        name: "temperature".into(),
        display_name: "Temperature".into(),
        data_type: MetricDataType::Float,
        unit: "°C".into(),
        min: None,
        max: None,
        required: false,
    });
    dev_reg
        .register_template(tpl)
        .await
        .expect("register template");

    for (id, name) in [("dev-zone-a", "Zone A"), ("dev-zone-b", "Zone B")] {
        dev_reg
            .register_device(DeviceConfig {
                device_id: id.into(),
                name: name.into(),
                device_type: "env_sensor".into(),
                adapter_type: "mqtt".into(),
                connection_config: Default::default(),
                adapter_id: None,
                last_seen: 0,
                offline_timeout_secs: None,
            })
            .await
            .expect("register device");
    }

    let now = chrono::Utc::now().timestamp();
    telemetry
        .write(
            "device:dev-zone-a",
            "temperature",
            DataPoint::new(now, MetricValue::Float(38.6)),
        )
        .await
        .expect("seed zone a temp");
    telemetry
        .write(
            "device:dev-zone-b",
            "temperature",
            DataPoint::new(now, MetricValue::Float(21.5)),
        )
        .await
        .expect("seed zone b temp");

    let ext_reg = Arc::new(ExtensionRegistry::new());
    let ext_metrics = Arc::new(ExtensionMetricsStorage::with_shared_storage(
        telemetry.clone(),
    ));
    let value_provider = Arc::new(neomind_rules::UnifiedValueProvider::new());
    let rule_engine = Arc::new(neomind_rules::RuleEngine::new(value_provider.clone()));
    let publisher = Arc::new(VirtualMetricPublisher {
        event_bus: bus.clone(),
        time_series: telemetry.clone(),
        value_provider: value_provider.clone(),
        rule_engine,
    });

    let deps = HostAgentDeps::new(
        mm,
        telemetry.clone(),
        device_service.clone(),
        ext_reg,
        ext_metrics,
    )
    .with_event_bus(bus)
    .with_metric_publisher(publisher)
    .with_session_manager(Arc::new(SessionManager::memory()));

    let runtime = Arc::new(
        HostedAiAgentRuntime::build(AgentStore::memory().unwrap(), deps).expect("build runtime"),
    );

    let (spec, _) = runtime
        .create(AgentSpecDraft {
            name: "Live Multi-Device Metric Writer".into(),
            description: Some("Evaluate two zones with a small LLM and write new free-named metrics to each device".into()),
            user_prompt: "读取 zone_a_temp 和 zone_b_temp 的数值：如果 zone_a_temp 的 value 大于 30，zone_a_risk 必须为 \"high\"，否则为 \"low\"；如果 zone_b_temp 的 value 小于 26，zone_b_comfort 必须为 \"good\"，否则为 \"warm\"。summary 用简短中文说明两区实际温度和判断结果。".into(),
            llm_backend_id: Some("ollama-qwen35".into()),
            preset: None,
            trigger: TriggerSpec::Manual,
            pacing: PacingPolicy::default(),
            input: InputContract {
                requirements: vec![
                    InputRequirement {
                        key: "zone_a_temp".into(),
                        source: InputSourceRef::DeviceMetric {
                            device_id: "dev-zone-a".into(),
                            field: "temperature".into(),
                        },
                        operation: None,
                        params: serde_json::json!({}),
                        result_type: InputModality::Metric,
                        freshness: FreshnessPolicy::LatestWithin { max_age_secs: 600 },
                        on_missing: MissingPolicy::ReportStale,
                        timeout_secs: 5,
                        auth_scope: None,
                    },
                    InputRequirement {
                        key: "zone_b_temp".into(),
                        source: InputSourceRef::DeviceMetric {
                            device_id: "dev-zone-b".into(),
                            field: "temperature".into(),
                        },
                        operation: None,
                        params: serde_json::json!({}),
                        result_type: InputModality::Metric,
                        freshness: FreshnessPolicy::LatestWithin { max_age_secs: 600 },
                        on_missing: MissingPolicy::ReportStale,
                        timeout_secs: 5,
                        auth_scope: None,
                    },
                ],
            },
            tool_policy: ToolPolicy::Disabled,
            output: OutputContract {
                publish: true,
                fields: vec![
                    OutputField {
                        name: "zone_a_risk".into(),
                        depends_on: vec!["zone_a_temp".into()],
                        description: Some("high or low risk for Zone A".into()),
                        field_type: None,
                        write_targets: vec![DeviceMetricTarget {
                            target: DeviceTargetRef::Device {
                                device_id: "dev-zone-a".into(),
                            },
                            metric: Some("thermal_risk".into()),
                            unit: None,
                        }],
                    },
                    OutputField {
                        name: "zone_b_comfort".into(),
                        depends_on: vec!["zone_b_temp".into()],
                        description: Some("good or warm comfort label for Zone B".into()),
                        field_type: None,
                        write_targets: vec![DeviceMetricTarget {
                            target: DeviceTargetRef::Device {
                                device_id: "dev-zone-b".into(),
                            },
                            metric: Some("comfort_label".into()),
                            unit: None,
                        }],
                    },
                    OutputField {
                        name: "summary".into(),
                        depends_on: vec![],
                        description: Some("Brief Chinese summary".into()),
                        field_type: None,
                        write_targets: vec![],
                    },
                ],
            },
            notify: NotifyPolicy::default(),
            controlled_actions: vec![],
        })
        .expect("create live multi-device agent");

    let resp = runtime.invoke(&spec.id).await.expect("invoke live agent");
    let exec = resp.execution.as_ref().expect("execution record");
    print_exec(
        "Live AI Agent -> Multi-Device Free Metric Write",
        &resp,
        &runtime.explain_last(&spec.id).unwrap_or_default(),
    );
    println!("evidence    : {:?}", exec.evidence);

    assert_eq!(exec.status, ExecutionStatus::Completed);
    let structured = exec
        .structured_result
        .as_ref()
        .expect("real LLM must produce structured_result");
    assert_eq!(
        structured["zone_a_risk"], "high",
        "38.6°C > 30°C must yield high"
    );
    assert_eq!(
        structured["zone_b_comfort"], "good",
        "21.5°C < 26°C must yield good"
    );

    // Flush buffered writes so list_metrics sees newly written free-named metrics immediately.
    let _ = telemetry.flush();

    // 1. Both target devices received their respective free-named metrics with AI provenance.
    let p_a = telemetry
        .latest("device:dev-zone-a", "thermal_risk")
        .await
        .unwrap()
        .expect("dev-zone-a thermal_risk stored");
    println!("Written Zone A dev-zone-a/thermal_risk = {:?}", p_a.value);
    let meta_a = p_a.metadata.as_ref().expect("dev-zone-a metadata");
    assert_eq!(meta_a["source"], "ai");
    assert_eq!(meta_a["agent_id"], spec.id);
    assert_eq!(meta_a["execution_id"], exec.id);

    let p_b = telemetry
        .latest("device:dev-zone-b", "comfort_label")
        .await
        .unwrap()
        .expect("dev-zone-b comfort_label stored");
    println!("Written Zone B dev-zone-b/comfort_label = {:?}", p_b.value);
    let meta_b = p_b.metadata.as_ref().expect("dev-zone-b metadata");
    assert_eq!(meta_b["source"], "ai");
    assert_eq!(meta_b["agent_id"], spec.id);

    // 2. Original ai:{agent_id}:{field} publish channel also continues working alongside device writes.
    let ai_ns = format!("ai:{}", spec.id);
    assert!(
        telemetry
            .latest(&ai_ns, "zone_a_risk")
            .await
            .unwrap()
            .is_some(),
        "ai namespace should also publish when publish=true"
    );

    // 3. Free-named metrics are readable through DeviceService even though omitted from DeviceTypeTemplate.
    let current_a = device_service
        .get_current_metrics("dev-zone-a")
        .await
        .expect("get_current_metrics dev-zone-a");
    assert!(current_a.contains_key("thermal_risk"));

    let (series_a, total_a) = device_service
        .query_telemetry("dev-zone-a", "thermal_risk", None, None, None, 0)
        .await
        .expect("query_telemetry must accept free-named AI metric");
    assert_eq!(total_a, 1);
    assert_eq!(series_a.len(), 1);

    // 4. RuleEngine UnifiedValueProvider received the new device metric values.
    let vp_a = value_provider.get_device_values("dev-zone-a").await;
    assert!(vp_a.contains_key("thermal_risk"));
    let vp_b = value_provider.get_device_values("dev-zone-b").await;
    assert!(vp_b.contains_key("comfort_label"));

    // 5. Virtual AI writes must NOT falsely flip offline device liveness to Connected.
    let st_a = device_service.get_device_status("dev-zone-a").await;
    assert_ne!(st_a.status, ConnectionStatus::Connected);
}

#[tokio::test]
#[ignore = "Requires live local llama.cpp minicpm-v-4.7-1b server at 127.0.0.1:29385"]
async fn live_e2e_minicpm_v_vision_writes_free_named_device_metric() {
    use neomind_ai_agent::model::{DeviceMetricTarget, DeviceTargetRef};
    use neomind_devices::{
        ConnectionStatus, DeviceConfig, DeviceTypeTemplate, MdlMetricDefinition,
        mdl::MetricDataType,
    };

    let dir = tempfile::tempdir().expect("tempdir");
    let llm_store = LlmBackendStore::open(dir.path().join("llm_backends.redb")).expect("llm store");
    let mgr = Arc::new(LlmBackendInstanceManager::new(llm_store));

    let mut minicpm = make_instance(
        "llamacpp-minicpm-v",
        LlmBackendType::LlamaCpp,
        "http://127.0.0.1:29385",
        "minicpm-v-4.7-1b",
        true,  // supports_multimodal
        false, // supports_tools = false
        false,
        32768,
    );
    minicpm.is_active = true;
    mgr.upsert_instance(minicpm).await.expect("upsert minicpm");
    set_instance_manager(mgr);

    let mm = Arc::new(MessageManager::new());
    let telemetry = Arc::new(TimeSeriesStorage::memory().expect("ts"));
    let bus = Arc::new(EventBus::new());
    let dev_reg = Arc::new(DeviceRegistry::new());
    let device_service = Arc::new(DeviceService::new(dev_reg.clone(), (*bus).clone()));
    device_service
        .set_telemetry_storage(telemetry.clone())
        .await;

    // Camera template ONLY defines `image` — NOT `scene_status` or `scene_summary`.
    let mut tpl = DeviceTypeTemplate::new("camera", "Vision Camera");
    tpl.metrics.push(MdlMetricDefinition {
        name: "image".into(),
        display_name: "Image".into(),
        data_type: MetricDataType::String,
        unit: "".into(),
        min: None,
        max: None,
        required: false,
    });
    dev_reg
        .register_template(tpl)
        .await
        .expect("register template");
    dev_reg
        .register_device(DeviceConfig {
            device_id: "cam-entrance-01".into(),
            name: "Entrance Camera".into(),
            device_type: "camera".into(),
            adapter_type: "mqtt".into(),
            connection_config: Default::default(),
            adapter_id: None,
            last_seen: 0,
            offline_timeout_secs: None,
        })
        .await
        .expect("register cam-entrance-01");

    let now = chrono::Utc::now().timestamp();
    telemetry
        .write(
            "device:cam-entrance-01",
            "image",
            DataPoint::new(now, MetricValue::String(load_camera_data_url())),
        )
        .await
        .expect("seed camera frame");

    let ext_reg = Arc::new(ExtensionRegistry::new());
    let ext_metrics = Arc::new(ExtensionMetricsStorage::with_shared_storage(
        telemetry.clone(),
    ));
    let value_provider = Arc::new(neomind_rules::UnifiedValueProvider::new());
    let rule_engine = Arc::new(neomind_rules::RuleEngine::new(value_provider.clone()));
    let publisher = Arc::new(VirtualMetricPublisher {
        event_bus: bus.clone(),
        time_series: telemetry.clone(),
        value_provider: value_provider.clone(),
        rule_engine,
    });

    let deps = HostAgentDeps::new(
        mm,
        telemetry.clone(),
        device_service.clone(),
        ext_reg,
        ext_metrics,
    )
    .with_event_bus(bus)
    .with_metric_publisher(publisher)
    .with_session_manager(Arc::new(SessionManager::memory()));

    let runtime = Arc::new(
        HostedAiAgentRuntime::build(AgentStore::memory().unwrap(), deps).expect("build runtime"),
    );

    // Matches the exact AgentSpecDraft generated by `neomind agent create --execution-mode structured
    // --llm-backend llamacpp-minicpm-v --device-ids cam-entrance-01 --output-schema ...`
    let (spec, _) = runtime
        .create(AgentSpecDraft {
            name: "Live MiniCPM-V Entrance Inspector".into(),
            description: Some("Inspect entrance camera frame and write new device metrics".into()),
            user_prompt: "请观察摄像头画面，判断现场状态 scene_status（只能输出 \"normal\" 或 \"alert\"），并用简短中文描述画面内容写入 scene_summary。".into(),
            llm_backend_id: Some("llamacpp-minicpm-v".into()),
            preset: None,
            trigger: TriggerSpec::Manual,
            pacing: PacingPolicy::default(),
            input: InputContract {
                requirements: vec![InputRequirement {
                    key: "cam-entrance-01".into(),
                    source: InputSourceRef::WholeDevice {
                        device_id: "cam-entrance-01".into(),
                    },
                    operation: None,
                    params: serde_json::json!({}),
                    result_type: InputModality::StructuredJson,
                    freshness: FreshnessPolicy::Any,
                    on_missing: MissingPolicy::ReportStale,
                    timeout_secs: 15,
                    auth_scope: None,
                }],
            },
            tool_policy: ToolPolicy::Disabled,
            output: OutputContract {
                publish: true,
                fields: vec![
                    OutputField {
                        name: "scene_status".into(),
                        depends_on: vec![],
                        description: Some("Scene status: normal or alert".into()),
                        field_type: None,
                        write_targets: vec![DeviceMetricTarget {
                            target: DeviceTargetRef::TriggerDevice,
                            metric: Some("scene_status".into()),
                            unit: None,
                        }],
                    },
                    OutputField {
                        name: "scene_summary".into(),
                        depends_on: vec![],
                        description: Some("Short Chinese description of the camera frame".into()),
                        field_type: None,
                        write_targets: vec![DeviceMetricTarget {
                            target: DeviceTargetRef::Device {
                                device_id: "cam-entrance-01".into(),
                            },
                            metric: Some("scene_summary".into()),
                            unit: None,
                        }],
                    },
                ],
            },
            notify: NotifyPolicy::default(),
            controlled_actions: vec![],
        })
        .expect("create minicpm-v vision agent");

    let resp = runtime
        .invoke(&spec.id)
        .await
        .expect("invoke minicpm-v agent");
    let exec = resp.execution.as_ref().expect("execution record");
    print_exec(
        "Live MiniCPM-V 4.7 1B -> Free-Named Device Metric Write",
        &resp,
        &runtime.explain_last(&spec.id).unwrap_or_default(),
    );

    assert_eq!(exec.status, ExecutionStatus::Completed);
    let structured = exec
        .structured_result
        .as_ref()
        .expect("minicpm-v-4.7-1b must produce structured_result");
    assert!(
        structured
            .get("scene_status")
            .and_then(|v| v.as_str())
            .is_some_and(|s| !s.is_empty()),
        "scene_status must be populated: {structured:?}"
    );
    assert!(
        structured
            .get("scene_summary")
            .and_then(|v| v.as_str())
            .is_some_and(|s| !s.is_empty()),
        "scene_summary must be populated: {structured:?}"
    );

    // NO manual telemetry.flush() here: immediate readback must see the new metrics right away!
    let current = device_service
        .get_current_metrics("cam-entrance-01")
        .await
        .expect("immediate get_current_metrics");
    assert!(
        current.contains_key("scene_status"),
        "immediate get_current_metrics missing scene_status: {:?}",
        current.keys().collect::<Vec<_>>()
    );
    assert!(
        current.contains_key("scene_summary"),
        "immediate get_current_metrics missing scene_summary: {:?}",
        current.keys().collect::<Vec<_>>()
    );

    let p_status = telemetry
        .latest("device:cam-entrance-01", "scene_status")
        .await
        .unwrap()
        .expect("scene_status latest point");
    let meta = p_status.metadata.as_ref().expect("scene_status metadata");
    assert_eq!(meta["source"], "ai");
    assert_eq!(meta["agent_id"], spec.id);

    let (series, total) = device_service
        .query_telemetry("cam-entrance-01", "scene_status", None, None, None, 0)
        .await
        .expect("immediate query_telemetry for scene_status");
    assert_eq!(total, 1);
    assert_eq!(series.len(), 1);

    let vp = value_provider.get_device_values("cam-entrance-01").await;
    assert!(vp.contains_key("scene_status"));
    assert!(vp.contains_key("scene_summary"));

    let status = device_service.get_device_status("cam-entrance-01").await;
    assert_ne!(status.status, ConnectionStatus::Connected);
}

struct LiveRecordingAdapter {
    commands: Arc<std::sync::Mutex<Vec<(String, String, String)>>>,
}

impl LiveRecordingAdapter {
    fn new() -> Self {
        Self {
            commands: Arc::new(std::sync::Mutex::new(Vec::new())),
        }
    }

    fn recorded(&self) -> Vec<(String, String, String)> {
        self.commands.lock().unwrap().clone()
    }
}

#[async_trait::async_trait]
impl neomind_devices::adapter::DeviceAdapter for LiveRecordingAdapter {
    fn name(&self) -> &str {
        "live-recording-ctrl"
    }
    fn adapter_type(&self) -> &'static str {
        "mock-ctrl"
    }
    fn is_running(&self) -> bool {
        true
    }
    async fn start(&self) -> neomind_devices::adapter::AdapterResult<()> {
        Ok(())
    }
    async fn stop(&self) -> neomind_devices::adapter::AdapterResult<()> {
        Ok(())
    }
    fn subscribe(
        &self,
    ) -> std::pin::Pin<
        Box<dyn futures::Stream<Item = neomind_devices::adapter::DeviceEvent> + Send + '_>,
    > {
        Box::pin(futures::stream::empty())
    }
    fn device_count(&self) -> usize {
        0
    }
    fn list_devices(&self) -> Vec<String> {
        Vec::new()
    }
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
    async fn send_command(
        &self,
        device_id: &str,
        command_name: &str,
        payload: String,
        _topic: Option<String>,
    ) -> neomind_devices::adapter::AdapterResult<()> {
        println!(
            "  [LiveRecordingAdapter] command -> device={} cmd={} payload={}",
            device_id, command_name, payload
        );
        self.commands.lock().unwrap().push((
            device_id.to_string(),
            command_name.to_string(),
            payload,
        ));
        Ok(())
    }
    fn connection_status(&self) -> neomind_devices::adapter::ConnectionStatus {
        neomind_devices::adapter::ConnectionStatus::Connected
    }
    async fn subscribe_device(
        &self,
        _device_id: &str,
    ) -> neomind_devices::adapter::AdapterResult<()> {
        Ok(())
    }
    async fn unsubscribe_device(
        &self,
        _device_id: &str,
    ) -> neomind_devices::adapter::AdapterResult<()> {
        Ok(())
    }
}

#[tokio::test]
#[ignore = "Requires live local Ollama qwen3.5:4b server at 127.0.0.1:11434"]
async fn live_e2e_greenhouse_fleet_analysis_control_and_state_writeback() {
    use neomind_ai_agent::model::{ControlledAction, DeviceMetricTarget, DeviceTargetRef};
    use neomind_devices::{ConnectionStatus, DeviceConfig, DeviceTypeTemplate};

    let dir = tempfile::tempdir().expect("tempdir");
    let llm_store = LlmBackendStore::open(dir.path().join("llm_backends.redb")).expect("llm store");
    let mgr = Arc::new(LlmBackendInstanceManager::new(llm_store));

    let mut qwen = make_instance(
        "ollama-qwen35",
        LlmBackendType::Ollama,
        "http://127.0.0.1:11434",
        "qwen3.5:4b",
        true,
        true,
        true,
        262144,
    );
    qwen.is_active = true;
    mgr.upsert_instance(qwen).await.expect("upsert qwen");
    set_instance_manager(mgr);

    let mm = Arc::new(MessageManager::new());
    let telemetry = Arc::new(TimeSeriesStorage::memory().expect("ts"));
    let bus = Arc::new(EventBus::new());
    let dev_reg = Arc::new(DeviceRegistry::new());
    let device_service = Arc::new(DeviceService::new(dev_reg.clone(), (*bus).clone()));
    device_service
        .set_telemetry_storage(telemetry.clone())
        .await;

    let adapter = Arc::new(LiveRecordingAdapter::new());
    device_service
        .register_adapter("mock-ctrl-gh".into(), adapter.clone())
        .await;

    let sensor_tpl: DeviceTypeTemplate = serde_json::from_value(serde_json::json!({
        "device_type": "greenhouse_sensor",
        "name": "Greenhouse Sensor",
        "metrics": [
            { "name": "temperature", "display_name": "Temperature", "data_type": "float", "unit": "°C", "required": false },
            { "name": "humidity", "display_name": "Humidity", "data_type": "float", "unit": "%", "required": false },
            { "name": "co2_ppm", "display_name": "CO2", "data_type": "float", "unit": "ppm", "required": false }
        ]
    }))
    .unwrap();
    let actuator_tpl: DeviceTypeTemplate = serde_json::from_value(serde_json::json!({
        "device_type": "greenhouse_actuator",
        "name": "Greenhouse Actuator",
        "commands": [
            { "name": "set_cooling", "parameters": [] },
            { "name": "open_vent", "parameters": [] },
            { "name": "trigger_buzzer", "parameters": [] }
        ]
    }))
    .unwrap();
    dev_reg.register_template(sensor_tpl).await.unwrap();
    dev_reg.register_template(actuator_tpl).await.unwrap();

    for (id, name, dtype, adapter_type) in [
        (
            "gh-sensor-north",
            "North Zone Sensor",
            "greenhouse_sensor",
            "mqtt",
        ),
        (
            "gh-sensor-south",
            "South Zone Sensor",
            "greenhouse_sensor",
            "mqtt",
        ),
        (
            "gh-cooler-01",
            "Greenhouse Cooler",
            "greenhouse_actuator",
            "mock-ctrl",
        ),
        (
            "gh-vent-01",
            "Roof Vent",
            "greenhouse_actuator",
            "mock-ctrl",
        ),
        (
            "gh-alarm-01",
            "Alarm Buzzer",
            "greenhouse_actuator",
            "mock-ctrl",
        ),
    ] {
        dev_reg
            .register_device(DeviceConfig {
                device_id: id.into(),
                name: name.into(),
                device_type: dtype.into(),
                adapter_type: adapter_type.into(),
                connection_config: Default::default(),
                adapter_id: None,
                last_seen: 0,
                offline_timeout_secs: None,
            })
            .await
            .unwrap();
    }

    let seed_zone = |device_id: &str, ts: i64, temp: f64, hum: f64, co2: f64| {
        let telemetry = telemetry.clone();
        let src = format!("device:{device_id}");
        async move {
            telemetry
                .write(
                    &src,
                    "temperature",
                    DataPoint::new(ts, MetricValue::Float(temp)),
                )
                .await
                .unwrap();
            telemetry
                .write(
                    &src,
                    "humidity",
                    DataPoint::new(ts, MetricValue::Float(hum)),
                )
                .await
                .unwrap();
            telemetry
                .write(&src, "co2_ppm", DataPoint::new(ts, MetricValue::Float(co2)))
                .await
                .unwrap();
        }
    };

    let now = chrono::Utc::now().timestamp();
    // Phase B abnormal readings: both zones exceed temperature (>30°C) and CO2 (>1000ppm).
    seed_zone("gh-sensor-north", now, 36.4, 88.0, 1480.0).await;
    seed_zone("gh-sensor-south", now, 33.8, 84.0, 1320.0).await;

    let ext_reg = Arc::new(ExtensionRegistry::new());
    let ext_metrics = Arc::new(ExtensionMetricsStorage::with_shared_storage(
        telemetry.clone(),
    ));
    let value_provider = Arc::new(neomind_rules::UnifiedValueProvider::new());
    let rule_engine = Arc::new(neomind_rules::RuleEngine::new(value_provider.clone()));
    let publisher = Arc::new(VirtualMetricPublisher {
        event_bus: bus.clone(),
        time_series: telemetry.clone(),
        value_provider: value_provider.clone(),
        rule_engine,
    });

    let deps = HostAgentDeps::new(
        mm,
        telemetry.clone(),
        device_service.clone(),
        ext_reg,
        ext_metrics,
    )
    .with_event_bus(bus)
    .with_metric_publisher(publisher)
    .with_session_manager(Arc::new(SessionManager::memory()));

    let runtime = Arc::new(
        HostedAiAgentRuntime::build(AgentStore::memory().unwrap(), deps).expect("build runtime"),
    );

    let (spec, _) = runtime
        .create(AgentSpecDraft {
            name: "Live Greenhouse Fleet Controller".into(),
            description: Some("Analyze 2 greenhouse sensor zones, dispatch 3 actuator commands on anomaly, and write back device control states".into()),
            user_prompt: "温室阈值规则：temperature <= 30°C 且 co2_ppm <= 1000 ppm 为正常；任一区域超过阈值则判定为告警。请严格按以下枚举输出 JSON：\n\
- 若超出阈值：status=\"alert\", cooler_mode=\"boost\", target_temp=24, vent_state=\"open\", fleet_risk=\"high\"\n\
- 若全部恢复正常：status=\"normal\", cooler_mode=\"standby\", target_temp=25, vent_state=\"closed\", fleet_risk=\"normal\"\n\
- summary：用简短中文说明南北两区的实测温湿度/CO2 与联动控制状态。"
                .into(),
            llm_backend_id: Some("ollama-qwen35".into()),
            preset: None,
            trigger: TriggerSpec::Manual,
            pacing: PacingPolicy::default(),
            input: InputContract {
                requirements: vec![
                    InputRequirement {
                        key: "north_zone".into(),
                        source: InputSourceRef::WholeDevice { device_id: "gh-sensor-north".into() },
                        operation: None,
                        params: serde_json::json!({}),
                        result_type: InputModality::StructuredJson,
                        freshness: FreshnessPolicy::LatestWithin { max_age_secs: 600 },
                        on_missing: MissingPolicy::ReportStale,
                        timeout_secs: 10,
                        auth_scope: None,
                    },
                    InputRequirement {
                        key: "south_zone".into(),
                        source: InputSourceRef::WholeDevice { device_id: "gh-sensor-south".into() },
                        operation: None,
                        params: serde_json::json!({}),
                        result_type: InputModality::StructuredJson,
                        freshness: FreshnessPolicy::LatestWithin { max_age_secs: 600 },
                        on_missing: MissingPolicy::ReportStale,
                        timeout_secs: 10,
                        auth_scope: None,
                    },
                ],
            },
            tool_policy: ToolPolicy::Disabled,
            output: OutputContract {
                publish: true,
                fields: vec![
                    OutputField {
                        name: "status".into(),
                        depends_on: vec!["north_zone".into(), "south_zone".into()],
                        description: Some("Must be \"alert\" or \"normal\"".into()),
                        field_type: None,
                        write_targets: vec![DeviceMetricTarget {
                            target: DeviceTargetRef::Device { device_id: "gh-alarm-01".into() },
                            metric: Some("alarm_state".into()),
                            unit: None,
                        }],
                    },
                    OutputField {
                        name: "cooler_mode".into(),
                        depends_on: vec!["north_zone".into(), "south_zone".into()],
                        description: Some("Must be \"boost\" or \"standby\"".into()),
                        field_type: None,
                        write_targets: vec![DeviceMetricTarget {
                            target: DeviceTargetRef::Device { device_id: "gh-cooler-01".into() },
                            metric: Some("control_mode".into()),
                            unit: None,
                        }],
                    },
                    OutputField {
                        name: "target_temp".into(),
                        depends_on: vec!["north_zone".into(), "south_zone".into()],
                        description: Some("Numeric target temperature (24 or 25)".into()),
                        field_type: None,
                        write_targets: vec![DeviceMetricTarget {
                            target: DeviceTargetRef::Device { device_id: "gh-cooler-01".into() },
                            metric: Some("target_temp".into()),
                            unit: Some("°C".into()),
                        }],
                    },
                    OutputField {
                        name: "vent_state".into(),
                        depends_on: vec!["north_zone".into(), "south_zone".into()],
                        description: Some("Must be \"open\" or \"closed\"".into()),
                        field_type: None,
                        write_targets: vec![DeviceMetricTarget {
                            target: DeviceTargetRef::Device { device_id: "gh-vent-01".into() },
                            metric: Some("vent_state".into()),
                            unit: None,
                        }],
                    },
                    OutputField {
                        name: "fleet_risk".into(),
                        depends_on: vec!["north_zone".into(), "south_zone".into()],
                        description: Some("Must be \"high\" or \"normal\"".into()),
                        field_type: None,
                        write_targets: vec![
                            DeviceMetricTarget {
                                target: DeviceTargetRef::Device { device_id: "gh-sensor-north".into() },
                                metric: Some("risk_level".into()),
                                unit: None,
                            },
                            DeviceMetricTarget {
                                target: DeviceTargetRef::Device { device_id: "gh-sensor-south".into() },
                                metric: Some("risk_level".into()),
                                unit: None,
                            },
                        ],
                    },
                    OutputField {
                        name: "summary".into(),
                        depends_on: vec![],
                        description: Some("Short Chinese summary".into()),
                        field_type: None,
                        write_targets: vec![],
                    },
                ],
            },
            notify: NotifyPolicy {
                on_alert: true,
                alert_depends_on: vec!["north_zone".into(), "south_zone".into()],
                ..Default::default()
            },
            controlled_actions: vec![
                ControlledAction {
                    name: "set_cooling".into(),
                    destination: "device:gh-cooler-01".into(),
                    params: serde_json::json!({ "mode": "boost", "target_c": 24 }),
                    idempotent: true,
                    depends_on: vec!["north_zone".into(), "south_zone".into()],
                },
                ControlledAction {
                    name: "open_vent".into(),
                    destination: "device:gh-vent-01".into(),
                    params: serde_json::json!({ "angle": 90 }),
                    idempotent: true,
                    depends_on: vec!["north_zone".into(), "south_zone".into()],
                },
                ControlledAction {
                    name: "trigger_buzzer".into(),
                    destination: "device:gh-alarm-01".into(),
                    params: serde_json::json!({ "severity": "high" }),
                    idempotent: true,
                    depends_on: vec!["north_zone".into(), "south_zone".into()],
                },
            ],
        })
        .expect("create greenhouse fleet agent");

    // Phase A: dry_run must dispatch 0 device commands and write 0 device metrics.
    let dry = runtime.dry_run(&spec.id).await.expect("dry_run greenhouse");
    print_exec(
        "Greenhouse Phase A: Dry-Run (0 commands, 0 writes)",
        &dry,
        "",
    );
    assert!(dry.dry_run);
    assert!(
        adapter.recorded().is_empty(),
        "dry_run must not invoke adapter commands"
    );
    assert!(
        !device_service
            .get_current_metrics("gh-cooler-01")
            .await
            .unwrap()
            .contains_key("control_mode"),
        "dry_run must not write device control metrics"
    );

    // Phase B: abnormal formal run dispatches all 3 commands and writes 6 metrics across 5 devices.
    let resp1 = runtime
        .invoke(&spec.id)
        .await
        .expect("invoke greenhouse abnormal");
    let exec1 = resp1.execution.as_ref().unwrap();
    print_exec(
        "Greenhouse Phase B: Abnormal Fleet Analysis + 3 Controls + State Writeback",
        &resp1,
        &runtime.explain_last(&spec.id).unwrap_or_default(),
    );
    assert_eq!(exec1.status, ExecutionStatus::Completed);
    assert_eq!(exec1.alert_verdict, Some(AlertVerdict::CriteriaMet));
    let s1 = exec1
        .structured_result
        .as_ref()
        .expect("structured_result 1");
    assert_eq!(s1["status"], "alert");
    assert_eq!(s1["cooler_mode"], "boost");
    assert_eq!(s1["vent_state"], "open");
    assert_eq!(s1["fleet_risk"], "high");

    let cmds1 = adapter.recorded();
    assert_eq!(
        cmds1.len(),
        3,
        "expected 3 actuator commands, got {cmds1:?}"
    );
    assert!(
        cmds1
            .iter()
            .any(|(d, c, _)| d == "gh-cooler-01" && c == "set_cooling")
    );
    assert!(
        cmds1
            .iter()
            .any(|(d, c, _)| d == "gh-vent-01" && c == "open_vent")
    );
    assert!(
        cmds1
            .iter()
            .any(|(d, c, _)| d == "gh-alarm-01" && c == "trigger_buzzer")
    );

    // Immediate readback without manual flush()
    let cooler_m1 = device_service
        .get_current_metrics("gh-cooler-01")
        .await
        .unwrap();
    assert_eq!(
        cooler_m1.get("control_mode"),
        Some(&MetricValue::String("boost".into()))
    );
    assert!(cooler_m1.contains_key("target_temp"));
    let p_target = telemetry
        .latest("device:gh-cooler-01", "target_temp")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(p_target.metadata.as_ref().unwrap()["source"], "ai");
    assert_eq!(p_target.metadata.as_ref().unwrap()["unit"], "°C");

    let vent_m1 = device_service
        .get_current_metrics("gh-vent-01")
        .await
        .unwrap();
    assert_eq!(
        vent_m1.get("vent_state"),
        Some(&MetricValue::String("open".into()))
    );
    let alarm_m1 = device_service
        .get_current_metrics("gh-alarm-01")
        .await
        .unwrap();
    assert_eq!(
        alarm_m1.get("alarm_state"),
        Some(&MetricValue::String("alert".into()))
    );
    for sid in ["gh-sensor-north", "gh-sensor-south"] {
        let sm = device_service.get_current_metrics(sid).await.unwrap();
        assert_eq!(
            sm.get("risk_level"),
            Some(&MetricValue::String("high".into()))
        );
    }
    let (_, total1) = device_service
        .query_telemetry("gh-cooler-01", "control_mode", None, None, None, 0)
        .await
        .unwrap();
    assert_eq!(total1, 1);
    assert!(
        value_provider
            .get_device_values("gh-cooler-01")
            .await
            .contains_key("control_mode")
    );

    // Phase C: sensors recover -> agent skips commands, writes standby/closed/normal states.
    tokio::time::sleep(std::time::Duration::from_millis(1100)).await;
    let recovered_ts = chrono::Utc::now().timestamp();
    seed_zone("gh-sensor-north", recovered_ts, 23.5, 58.0, 520.0).await;
    seed_zone("gh-sensor-south", recovered_ts, 22.8, 55.0, 490.0).await;

    let resp2 = runtime
        .invoke(&spec.id)
        .await
        .expect("invoke greenhouse recovered");
    let exec2 = resp2.execution.as_ref().unwrap();
    print_exec(
        "Greenhouse Phase C: Recovered Normal -> Skip Commands + State Transition Writeback",
        &resp2,
        &runtime.explain_last(&spec.id).unwrap_or_default(),
    );
    assert_eq!(exec2.status, ExecutionStatus::Completed);
    assert_eq!(exec2.alert_verdict, Some(AlertVerdict::CriteriaNotMet));
    let s2 = exec2
        .structured_result
        .as_ref()
        .expect("structured_result 2");
    assert_eq!(s2["status"], "normal");
    assert_eq!(s2["cooler_mode"], "standby");
    assert_eq!(s2["vent_state"], "closed");
    assert_eq!(s2["fleet_risk"], "normal");
    assert_eq!(
        adapter.recorded().len(),
        3,
        "normal run must dispatch 0 new commands"
    );

    let cooler_m2 = device_service
        .get_current_metrics("gh-cooler-01")
        .await
        .unwrap();
    assert_eq!(
        cooler_m2.get("control_mode"),
        Some(&MetricValue::String("standby".into()))
    );
    let vent_m2 = device_service
        .get_current_metrics("gh-vent-01")
        .await
        .unwrap();
    assert_eq!(
        vent_m2.get("vent_state"),
        Some(&MetricValue::String("closed".into()))
    );
    let (_, total2) = device_service
        .query_telemetry("gh-cooler-01", "control_mode", None, None, None, 0)
        .await
        .unwrap();
    assert_eq!(
        total2, 2,
        "both boost -> standby transitions must be preserved"
    );

    for did in [
        "gh-sensor-north",
        "gh-sensor-south",
        "gh-cooler-01",
        "gh-vent-01",
        "gh-alarm-01",
    ] {
        assert_ne!(
            device_service.get_device_status(did).await.status,
            ConnectionStatus::Connected
        );
    }
}

#[tokio::test]
#[ignore = "Requires live local llama.cpp minicpm-v-4.7-1b (29385) and Ollama qwen3.5:4b (11434)"]
async fn live_e2e_vision_plus_sensors_control_and_state_writeback() {
    use neomind_ai_agent::model::{
        ControlledAction, DeviceMetricTarget, DeviceTargetRef, EvidenceQuality,
    };
    use neomind_devices::{ConnectionStatus, DeviceConfig, DeviceTypeTemplate};

    let dir = tempfile::tempdir().expect("tempdir");
    let llm_store = LlmBackendStore::open(dir.path().join("llm_backends.redb")).expect("llm store");
    let mgr = Arc::new(LlmBackendInstanceManager::new(llm_store));

    let minicpm = make_instance(
        "llamacpp-minicpm-v",
        LlmBackendType::LlamaCpp,
        "http://127.0.0.1:29385",
        "minicpm-v-4.7-1b",
        true,
        false,
        false,
        32768,
    );
    mgr.upsert_instance(minicpm).await.expect("upsert minicpm");

    let mut qwen = make_instance(
        "ollama-qwen35",
        LlmBackendType::Ollama,
        "http://127.0.0.1:11434",
        "qwen3.5:4b",
        true,
        true,
        true,
        262144,
    );
    qwen.is_active = true;
    mgr.upsert_instance(qwen).await.expect("upsert qwen");
    set_instance_manager(mgr);

    let mm = Arc::new(MessageManager::new());
    let telemetry = Arc::new(TimeSeriesStorage::memory().expect("ts"));
    let bus = Arc::new(EventBus::new());
    let dev_reg = Arc::new(DeviceRegistry::new());
    let device_service = Arc::new(DeviceService::new(dev_reg.clone(), (*bus).clone()));
    device_service
        .set_telemetry_storage(telemetry.clone())
        .await;

    let adapter = Arc::new(LiveRecordingAdapter::new());
    device_service
        .register_adapter("mock-ctrl-wh".into(), adapter.clone())
        .await;

    for tpl_json in [
        serde_json::json!({
            "device_type": "wh_camera",
            "name": "Warehouse Camera",
            "metrics": [{ "name": "image", "display_name": "Image", "data_type": "string", "unit": "", "required": false }]
        }),
        serde_json::json!({
            "device_type": "wh_cold_sensor",
            "name": "Cold Sensor",
            "metrics": [
                { "name": "temperature", "display_name": "Temperature", "data_type": "float", "unit": "°C", "required": false },
                { "name": "door_open", "display_name": "Door Open", "data_type": "boolean", "unit": "", "required": false }
            ]
        }),
        serde_json::json!({
            "device_type": "wh_smoke_sensor",
            "name": "Smoke Sensor",
            "metrics": [{ "name": "smoke_ppm", "display_name": "Smoke", "data_type": "float", "unit": "ppm", "required": false }]
        }),
        serde_json::json!({
            "device_type": "wh_actuator",
            "name": "Warehouse Actuator",
            "commands": [
                { "name": "emergency_cool", "parameters": [] },
                { "name": "activate_siren", "parameters": [] }
            ]
        }),
    ] {
        let tpl: DeviceTypeTemplate = serde_json::from_value(tpl_json).unwrap();
        dev_reg.register_template(tpl).await.unwrap();
    }

    for (id, name, dtype, adapter_type) in [
        ("wh-cam-01", "Warehouse Cam 01", "wh_camera", "mqtt"),
        ("wh-temp-01", "Cold Bay Temp", "wh_cold_sensor", "mqtt"),
        ("wh-smoke-01", "Bay Smoke Sensor", "wh_smoke_sensor", "mqtt"),
        ("wh-hvac-01", "Warehouse HVAC", "wh_actuator", "mock-ctrl"),
        ("wh-siren-01", "Warehouse Siren", "wh_actuator", "mock-ctrl"),
    ] {
        dev_reg
            .register_device(DeviceConfig {
                device_id: id.into(),
                name: name.into(),
                device_type: dtype.into(),
                adapter_type: adapter_type.into(),
                connection_config: Default::default(),
                adapter_id: None,
                last_seen: 0,
                offline_timeout_secs: None,
            })
            .await
            .unwrap();
    }

    let now = chrono::Utc::now().timestamp();
    telemetry
        .write(
            "device:wh-cam-01",
            "image",
            DataPoint::new(now, MetricValue::String(load_camera_data_url())),
        )
        .await
        .unwrap();
    telemetry
        .write(
            "device:wh-temp-01",
            "temperature",
            DataPoint::new(now, MetricValue::Float(11.2)),
        )
        .await
        .unwrap();
    telemetry
        .write(
            "device:wh-temp-01",
            "door_open",
            DataPoint::new(now, MetricValue::Boolean(true)),
        )
        .await
        .unwrap();
    telemetry
        .write(
            "device:wh-smoke-01",
            "smoke_ppm",
            DataPoint::new(now, MetricValue::Float(185.0)),
        )
        .await
        .unwrap();

    let ext_reg = Arc::new(ExtensionRegistry::new());
    let ext_metrics = Arc::new(ExtensionMetricsStorage::with_shared_storage(
        telemetry.clone(),
    ));
    let value_provider = Arc::new(neomind_rules::UnifiedValueProvider::new());
    let rule_engine = Arc::new(neomind_rules::RuleEngine::new(value_provider.clone()));
    let publisher = Arc::new(VirtualMetricPublisher {
        event_bus: bus.clone(),
        time_series: telemetry.clone(),
        value_provider: value_provider.clone(),
        rule_engine,
    });

    let deps = HostAgentDeps::new(
        mm,
        telemetry.clone(),
        device_service.clone(),
        ext_reg,
        ext_metrics,
    )
    .with_event_bus(bus)
    .with_metric_publisher(publisher)
    .with_session_manager(Arc::new(SessionManager::memory()));

    let runtime = Arc::new(
        HostedAiAgentRuntime::build(AgentStore::memory().unwrap(), deps).expect("build runtime"),
    );

    // Stage 1: Multimodal VLM (minicpm-v-4.7-1b) inspects camera + cold-chain temp/door + smoke,
    // triggers emergency HVAC + Siren controls, and writes control states back to 4 devices.
    let (spec_stage1, _) = runtime
        .create(AgentSpecDraft {
            name: "Stage1 Vision+Sensor Safety Controller".into(),
            description: Some("Multimodal inspection combining camera image and temp/door/smoke telemetry".into()),
            user_prompt: "安全规范：冷库温度必须 <= 4°C、door_open=false、smoke_ppm <= 50。当前传感器已明显超标，请结合摄像头画面输出：\n\
- status: 因为温度或烟雾超标，必须输出 \"alert\"\n\
- hvac_mode: 必须输出 \"emergency_cool\"\n\
- siren_state: 必须输出 \"alarm_on\"\n\
- visual_note: 用简短中文描述你从摄像头图像看到的画面。"
                .into(),
            llm_backend_id: Some("llamacpp-minicpm-v".into()),
            preset: None,
            trigger: TriggerSpec::Manual,
            pacing: PacingPolicy::default(),
            input: InputContract {
                requirements: vec![
                    InputRequirement {
                        key: "cam".into(),
                        source: InputSourceRef::WholeDevice { device_id: "wh-cam-01".into() },
                        operation: None,
                        params: serde_json::json!({}),
                        result_type: InputModality::StructuredJson,
                        freshness: FreshnessPolicy::Any,
                        on_missing: MissingPolicy::ReportStale,
                        timeout_secs: 15,
                        auth_scope: None,
                    },
                    InputRequirement {
                        key: "cold_temp".into(),
                        source: InputSourceRef::WholeDevice { device_id: "wh-temp-01".into() },
                        operation: None,
                        params: serde_json::json!({}),
                        result_type: InputModality::StructuredJson,
                        freshness: FreshnessPolicy::LatestWithin { max_age_secs: 600 },
                        on_missing: MissingPolicy::ReportStale,
                        timeout_secs: 10,
                        auth_scope: None,
                    },
                    InputRequirement {
                        key: "smoke".into(),
                        source: InputSourceRef::WholeDevice { device_id: "wh-smoke-01".into() },
                        operation: None,
                        params: serde_json::json!({}),
                        result_type: InputModality::StructuredJson,
                        freshness: FreshnessPolicy::LatestWithin { max_age_secs: 600 },
                        on_missing: MissingPolicy::ReportStale,
                        timeout_secs: 10,
                        auth_scope: None,
                    },
                ],
            },
            tool_policy: ToolPolicy::Disabled,
            output: OutputContract {
                publish: true,
                fields: vec![
                    OutputField {
                        name: "status".into(),
                        depends_on: vec!["cold_temp".into(), "smoke".into()],
                        description: Some("Must be \"alert\" or \"normal\"".into()),
                        field_type: None,
                        write_targets: vec![DeviceMetricTarget {
                            target: DeviceTargetRef::Device { device_id: "wh-temp-01".into() },
                            metric: Some("safety_status".into()),
                            unit: None,
                        }],
                    },
                    OutputField {
                        name: "hvac_mode".into(),
                        depends_on: vec!["cold_temp".into()],
                        description: Some("Must be \"emergency_cool\" or \"standby\"".into()),
                        field_type: None,
                        write_targets: vec![DeviceMetricTarget {
                            target: DeviceTargetRef::Device { device_id: "wh-hvac-01".into() },
                            metric: Some("control_mode".into()),
                            unit: None,
                        }],
                    },
                    OutputField {
                        name: "siren_state".into(),
                        depends_on: vec!["smoke".into()],
                        description: Some("Must be \"alarm_on\" or \"idle\"".into()),
                        field_type: None,
                        write_targets: vec![DeviceMetricTarget {
                            target: DeviceTargetRef::Device { device_id: "wh-siren-01".into() },
                            metric: Some("alarm_state".into()),
                            unit: None,
                        }],
                    },
                    OutputField {
                        name: "visual_note".into(),
                        depends_on: vec!["cam".into()],
                        description: Some("Short Chinese visual description".into()),
                        field_type: None,
                        write_targets: vec![DeviceMetricTarget {
                            target: DeviceTargetRef::Device { device_id: "wh-cam-01".into() },
                            metric: Some("visual_observation".into()),
                            unit: None,
                        }],
                    },
                ],
            },
            notify: NotifyPolicy {
                on_alert: true,
                alert_depends_on: vec!["cold_temp".into(), "smoke".into()],
                ..Default::default()
            },
            controlled_actions: vec![
                ControlledAction {
                    name: "emergency_cool".into(),
                    destination: "device:wh-hvac-01".into(),
                    params: serde_json::json!({ "target_c": 2 }),
                    idempotent: true,
                    depends_on: vec!["cold_temp".into()],
                },
                ControlledAction {
                    name: "activate_siren".into(),
                    destination: "device:wh-siren-01".into(),
                    params: serde_json::json!({ "level": "high" }),
                    idempotent: true,
                    depends_on: vec!["smoke".into()],
                },
            ],
        })
        .expect("create stage1 vision+sensor agent");

    let resp1 = runtime
        .invoke(&spec_stage1.id)
        .await
        .expect("invoke stage1");
    let exec1 = resp1.execution.as_ref().unwrap();
    print_exec(
        "Stage 1: MiniCPM-V Vision + Temp/Door/Smoke -> 2 Controls + 4-Device State Writeback",
        &resp1,
        &runtime.explain_last(&spec_stage1.id).unwrap_or_default(),
    );
    assert_eq!(exec1.status, ExecutionStatus::Completed);
    assert_eq!(exec1.alert_verdict, Some(AlertVerdict::CriteriaMet));
    let cmds = adapter.recorded();
    assert_eq!(cmds.len(), 2, "expected 2 warehouse commands, got {cmds:?}");
    assert!(
        cmds.iter()
            .any(|(d, c, _)| d == "wh-hvac-01" && c == "emergency_cool")
    );
    assert!(
        cmds.iter()
            .any(|(d, c, _)| d == "wh-siren-01" && c == "activate_siren")
    );

    // Immediate check across all 4 devices without manual flush()
    assert!(
        device_service
            .get_current_metrics("wh-temp-01")
            .await
            .unwrap()
            .contains_key("safety_status")
    );
    assert!(
        device_service
            .get_current_metrics("wh-hvac-01")
            .await
            .unwrap()
            .contains_key("control_mode")
    );
    assert!(
        device_service
            .get_current_metrics("wh-siren-01")
            .await
            .unwrap()
            .contains_key("alarm_state")
    );
    assert!(
        device_service
            .get_current_metrics("wh-cam-01")
            .await
            .unwrap()
            .contains_key("visual_observation")
    );
    assert!(
        value_provider
            .get_device_values("wh-hvac-01")
            .await
            .contains_key("control_mode")
    );

    // Stage 2: Downstream coordinator (qwen3.5:4b) reads the AI-written metrics directly via
    // InputSourceRef::DeviceMetric and writes back dispatch_status to wh-siren-01.
    let (spec_stage2, _) = runtime
        .create(AgentSpecDraft {
            name: "Stage2 Incident Dispatch Coordinator".into(),
            description: Some("Consumes Stage1 AI-written device control states and records dispatch priority".into()),
            user_prompt: "读取上游 AI 已写入设备的四个状态指标（safety_status、hvac_mode、siren_state、visual_obs）。只要处于告警/开启状态，dispatch_level 必须为 \"urgent\"（否则 \"routine\"），并在 dispatch_note 用简短中文汇总已触发的控制设备与视觉现场说明。"
                .into(),
            llm_backend_id: Some("ollama-qwen35".into()),
            preset: None,
            trigger: TriggerSpec::Manual,
            pacing: PacingPolicy::default(),
            input: InputContract {
                requirements: vec![
                    InputRequirement {
                        key: "safety_status".into(),
                        source: InputSourceRef::DeviceMetric {
                            device_id: "wh-temp-01".into(),
                            field: "safety_status".into(),
                        },
                        operation: None,
                        params: serde_json::json!({}),
                        result_type: InputModality::Metric,
                        freshness: FreshnessPolicy::Any,
                        on_missing: MissingPolicy::ReportStale,
                        timeout_secs: 10,
                        auth_scope: None,
                    },
                    InputRequirement {
                        key: "hvac_mode".into(),
                        source: InputSourceRef::DeviceMetric {
                            device_id: "wh-hvac-01".into(),
                            field: "control_mode".into(),
                        },
                        operation: None,
                        params: serde_json::json!({}),
                        result_type: InputModality::Metric,
                        freshness: FreshnessPolicy::Any,
                        on_missing: MissingPolicy::ReportStale,
                        timeout_secs: 10,
                        auth_scope: None,
                    },
                    InputRequirement {
                        key: "siren_state".into(),
                        source: InputSourceRef::DeviceMetric {
                            device_id: "wh-siren-01".into(),
                            field: "alarm_state".into(),
                        },
                        operation: None,
                        params: serde_json::json!({}),
                        result_type: InputModality::Metric,
                        freshness: FreshnessPolicy::Any,
                        on_missing: MissingPolicy::ReportStale,
                        timeout_secs: 10,
                        auth_scope: None,
                    },
                    InputRequirement {
                        key: "visual_obs".into(),
                        source: InputSourceRef::DeviceMetric {
                            device_id: "wh-cam-01".into(),
                            field: "visual_observation".into(),
                        },
                        operation: None,
                        params: serde_json::json!({}),
                        result_type: InputModality::Metric,
                        freshness: FreshnessPolicy::Any,
                        on_missing: MissingPolicy::ReportStale,
                        timeout_secs: 10,
                        auth_scope: None,
                    },
                ],
            },
            tool_policy: ToolPolicy::Disabled,
            output: OutputContract {
                publish: true,
                fields: vec![
                    OutputField {
                        name: "dispatch_level".into(),
                        depends_on: vec!["safety_status".into(), "hvac_mode".into(), "siren_state".into()],
                        description: Some("Must be \"urgent\" or \"routine\"".into()),
                        field_type: None,
                        write_targets: vec![DeviceMetricTarget {
                            target: DeviceTargetRef::Device { device_id: "wh-siren-01".into() },
                            metric: Some("dispatch_status".into()),
                            unit: None,
                        }],
                    },
                    OutputField {
                        name: "dispatch_note".into(),
                        depends_on: vec![],
                        description: Some("Short Chinese dispatch note".into()),
                        field_type: None,
                        write_targets: vec![],
                    },
                ],
            },
            notify: NotifyPolicy::default(),
            controlled_actions: vec![],
        })
        .expect("create stage2 coordinator");

    let resp2 = runtime
        .invoke(&spec_stage2.id)
        .await
        .expect("invoke stage2");
    let exec2 = resp2.execution.as_ref().unwrap();
    print_exec(
        "Stage 2: Downstream Coordinator Reads AI-Written Device Metrics -> Writes dispatch_status",
        &resp2,
        &runtime.explain_last(&spec_stage2.id).unwrap_or_default(),
    );
    assert_eq!(exec2.status, ExecutionStatus::Completed);
    assert!(
        exec2
            .evidence
            .items
            .iter()
            .all(|i| matches!(i.quality, EvidenceQuality::Fresh)),
        "all 4 AI-written device metrics must be Fresh inputs to Stage 2: {:?}",
        exec2.evidence.items
    );
    let s2 = exec2
        .structured_result
        .as_ref()
        .expect("stage2 structured_result");
    assert_eq!(s2["dispatch_level"], "urgent");

    let siren_after = device_service
        .get_current_metrics("wh-siren-01")
        .await
        .unwrap();
    assert_eq!(
        siren_after.get("dispatch_status"),
        Some(&MetricValue::String("urgent".into()))
    );
    let p_dispatch = telemetry
        .latest("device:wh-siren-01", "dispatch_status")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(p_dispatch.metadata.as_ref().unwrap()["source"], "ai");
    assert_eq!(
        p_dispatch.metadata.as_ref().unwrap()["agent_id"],
        spec_stage2.id
    );

    for did in [
        "wh-cam-01",
        "wh-temp-01",
        "wh-smoke-01",
        "wh-hvac-01",
        "wh-siren-01",
    ] {
        assert_ne!(
            device_service.get_device_status(did).await.status,
            ConnectionStatus::Connected
        );
    }
}

#[tokio::test]
#[ignore = "Requires live local llama.cpp minicpm-v-4.7-1b server at 127.0.0.1:29385"]
async fn live_e2e_t4_ne302_waybill_ocr_event_triggered_writeback_no_self_loop() {
    use neomind_ai_agent::model::{DeviceMetricTarget, DeviceTargetRef};
    use neomind_api::agent_events::AgentEventBridge;
    use neomind_devices::{ConnectionStatus, DeviceConfig, DeviceTypeTemplate};

    let dir = tempfile::tempdir().expect("tempdir");
    let llm_store = LlmBackendStore::open(dir.path().join("llm_backends.redb")).expect("llm store");
    let mgr = Arc::new(LlmBackendInstanceManager::new(llm_store));

    let mut minicpm = make_instance(
        "llamacpp-minicpm-v",
        LlmBackendType::LlamaCpp,
        "http://127.0.0.1:29385",
        "minicpm-v-4.7-1b",
        true,  // supports_multimodal
        false, // supports_tools = false (single-pass structured, zero shell tool calls!)
        false,
        32768,
    );
    minicpm.is_active = true;
    mgr.upsert_instance(minicpm).await.expect("upsert minicpm");
    set_instance_manager(mgr);

    let mm = Arc::new(MessageManager::new());
    let telemetry = Arc::new(TimeSeriesStorage::memory().expect("ts"));
    let bus = Arc::new(EventBus::new());
    let mut rx_push = bus.subscribe();
    let mut rx_bridge = bus.subscribe();

    let dev_reg = Arc::new(DeviceRegistry::new());
    let device_service = Arc::new(DeviceService::new(dev_reg.clone(), (*bus).clone()));
    device_service
        .set_telemetry_storage(telemetry.clone())
        .await;

    let cam_tpl: DeviceTypeTemplate = serde_json::from_value(serde_json::json!({
        "device_type": "ne302_camera",
        "name": "NE302 Camera",
        "metrics": [
            { "name": "image_data", "display_name": "Image", "data_type": "string", "unit": "", "required": false }
        ]
    }))
    .unwrap();
    dev_reg.register_template(cam_tpl).await.unwrap();
    dev_reg
        .register_device(DeviceConfig {
            device_id: "20006C".into(),
            name: "NE302".into(),
            device_type: "ne302_camera".into(),
            adapter_type: "mqtt".into(),
            connection_config: Default::default(),
            adapter_id: None,
            last_seen: 0,
            offline_timeout_secs: None,
        })
        .await
        .unwrap();

    let now = chrono::Utc::now().timestamp();
    telemetry
        .write(
            "device:20006C",
            "image_data",
            DataPoint::new(now, MetricValue::String(load_camera_data_url())),
        )
        .await
        .unwrap();

    let ext_reg = Arc::new(ExtensionRegistry::new());
    let ext_metrics = Arc::new(ExtensionMetricsStorage::with_shared_storage(
        telemetry.clone(),
    ));
    let value_provider = Arc::new(neomind_rules::UnifiedValueProvider::new());
    let rule_engine = Arc::new(neomind_rules::RuleEngine::new(value_provider.clone()));
    let publisher = Arc::new(VirtualMetricPublisher {
        event_bus: bus.clone(),
        time_series: telemetry.clone(),
        value_provider: value_provider.clone(),
        rule_engine,
    });

    let deps = HostAgentDeps::new(
        mm,
        telemetry.clone(),
        device_service.clone(),
        ext_reg,
        ext_metrics,
    )
    .with_event_bus(bus.clone())
    .with_metric_publisher(publisher)
    .with_session_manager(Arc::new(SessionManager::memory()));

    let runtime = Arc::new(
        HostedAiAgentRuntime::build(AgentStore::memory().unwrap(), deps).expect("build runtime"),
    );

    // Event-triggered structured zero-tool OCR/vision extractor mirroring T4 NE302 config:
    // reads device:20006C:image_data and writes virtual.ocr.* directly back to TriggerDevice.
    let (spec, _) = runtime
        .create(AgentSpecDraft {
            name: "T4 NE302 Event-Triggered Extractor".into(),
            description: Some("Extract visual label and summary from NE302 image_data without shell tool loops".into()),
            user_prompt: "观察设备上传的摄像头画面，提取两个字段：\n\
- scene_label: 用简短英文标签描述画面（例如 \"red_test_image\" 或 \"waybill\"，值中不要加多余引号）\n\
- visual_summary: 用简短中文句子描述画面内容与主要文字或颜色特征（可以包含空格与逗号，值中不要加多余引号）。"
                .into(),
            llm_backend_id: Some("llamacpp-minicpm-v".into()),
            preset: None,
            trigger: TriggerSpec::Event {
                filter: serde_json::json!({
                    "any": [{ "type": "device", "id": "20006C", "field": "image_data" }]
                }),
            },
            pacing: PacingPolicy::default(),
            input: InputContract {
                requirements: vec![InputRequirement {
                    key: "20006c_image_data".into(),
                    source: InputSourceRef::DeviceMetric {
                        device_id: "20006C".into(),
                        field: "image_data".into(),
                    },
                    operation: None,
                    params: serde_json::json!({}),
                    result_type: InputModality::StructuredJson,
                    freshness: FreshnessPolicy::Any,
                    on_missing: MissingPolicy::ReportStale,
                    timeout_secs: 15,
                    auth_scope: None,
                }],
            },
            tool_policy: ToolPolicy::Disabled,
            output: OutputContract {
                publish: true,
                fields: vec![
                    OutputField {
                        name: "scene_label".into(),
                        depends_on: vec![],
                        description: Some("Short ASCII label for the frame".into()),
                        field_type: None,
                        write_targets: vec![DeviceMetricTarget {
                            target: DeviceTargetRef::TriggerDevice,
                            metric: Some("virtual.ocr.scene_label".into()),
                            unit: None,
                        }],
                    },
                    OutputField {
                        name: "visual_summary".into(),
                        depends_on: vec![],
                        description: Some("Short Chinese visual observation".into()),
                        field_type: None,
                        write_targets: vec![DeviceMetricTarget {
                            target: DeviceTargetRef::TriggerDevice,
                            metric: Some("virtual.ocr.visual_summary".into()),
                            unit: None,
                        }],
                    },
                ],
            },
            notify: NotifyPolicy::default(),
            controlled_actions: vec![],
        })
        .expect("create ne302 event agent");

    // Wire EventBus -> AgentEventBridge with the exact server/types.rs is_virtual feedback guard.
    let bridge = Arc::new(AgentEventBridge::new(runtime.clone()));
    let bridge_task = {
        let bridge = bridge.clone();
        tokio::spawn(async move {
            while let Some((ev, _)) = rx_bridge.recv().await {
                if let neomind_core::NeoMindEvent::DeviceMetric {
                    device_id,
                    metric,
                    timestamp,
                    is_virtual,
                    ..
                } = ev
                {
                    if is_virtual.unwrap_or(false) {
                        if let Some(aid) = device_id.strip_prefix("ai:") {
                            bridge
                                .check_and_trigger("ai", aid, &metric, timestamp)
                                .await;
                        }
                        continue;
                    }
                    bridge
                        .check_and_trigger("device", &device_id, &metric, timestamp)
                        .await;
                }
            }
        })
    };

    // Simulate incoming MQTT camera uplink event on device 20006C metric image_data.
    bus.publish(neomind_core::NeoMindEvent::DeviceMetric {
        device_id: "20006C".into(),
        metric: "image_data".into(),
        value: neomind_core::MetricValue::String("/api/images/20006C/image_data/test.jpg".into()),
        timestamp: now,
        quality: Some(1.0),
        is_virtual: None,
    })
    .await;

    // Wait for formal execution triggered by the event bridge.
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(20);
    while tokio::time::Instant::now() < deadline {
        if runtime.service.formal_history_len(&spec.id) >= 1 {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }

    // Give the bus task a brief beat to process the resulting virtual DeviceMetric events
    // and verify the feedback guard prevents any second self-triggered execution.
    tokio::time::sleep(std::time::Duration::from_millis(1200)).await;
    bridge_task.abort();

    assert_eq!(
        runtime.service.formal_history_len(&spec.id),
        1,
        "event-triggered writeback must execute exactly once without self-triggering"
    );
    let latest_exec = runtime
        .durable
        .store
        .as_ref()
        .unwrap()
        .list_formal_executions(&spec.id)
        .unwrap()
        .into_iter()
        .next()
        .expect("formal execution record");
    assert_eq!(
        latest_exec.status,
        neomind_storage::agent_store::AgentExecutionStatus::Completed
    );
    assert!(
        latest_exec.tool_calls.is_empty(),
        "structured write_targets needs 0 shell tool calls"
    );

    println!(
        "\n==================== T4 NE302 Event-Triggered MiniCPM-V Writeback ====================\n\
         structured_result : {:?}\n\
         conclusion        : {}",
        latest_exec.structured_result,
        latest_exec.conclusion.as_deref().unwrap_or("<none>")
    );

    // Immediate readback without manual flush()
    let current = device_service.get_current_metrics("20006C").await.unwrap();
    let label_val = current
        .get("virtual.ocr.scene_label")
        .expect("20006C must immediately have virtual.ocr.scene_label");
    let summary_val = current
        .get("virtual.ocr.visual_summary")
        .expect("20006C must immediately have virtual.ocr.visual_summary");
    if let MetricValue::String(s) = label_val {
        assert!(
            !s.is_empty() && !s.starts_with('"'),
            "no shell quote leak: {s}"
        );
    }
    if let MetricValue::String(s) = summary_val {
        assert!(
            !s.is_empty() && !s.starts_with('"'),
            "no shell quote leak: {s}"
        );
    }

    let p_label = telemetry
        .latest("device:20006C", "virtual.ocr.scene_label")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(p_label.metadata.as_ref().unwrap()["source"], "ai");
    assert_eq!(p_label.metadata.as_ref().unwrap()["agent_id"], spec.id);

    let push_filter = neomind_data_push::types::DataSourceFilter {
        source_patterns: vec!["device:20006C:virtual.ocr.*".into()],
        only_changes: false,
    };
    let mut saw_push_label = false;
    while let Ok(Some((ev, _))) =
        tokio::time::timeout(std::time::Duration::from_millis(200), rx_push.recv()).await
    {
        if let neomind_core::NeoMindEvent::DeviceMetric {
            device_id,
            metric,
            is_virtual,
            ..
        } = ev
            && device_id == "device:20006C"
            && metric == "virtual.ocr.scene_label"
        {
            assert_eq!(is_virtual, Some(true));
            let canonical = format!("{device_id}:{metric}");
            assert!(push_filter.matches(&canonical));
            saw_push_label = true;
            break;
        }
    }
    assert!(
        saw_push_label,
        "expected data-push-compatible virtual.ocr.scene_label event"
    );

    assert_ne!(
        device_service.get_device_status("20006C").await.status,
        ConnectionStatus::Connected
    );
}

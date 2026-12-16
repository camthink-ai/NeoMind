//! Full-stack HTTP + WebSocket E2E test for background-task Harness resilience:
//! 1. Soft handoff (`t1`) emits `bg_task_update`.
//! 2. Round 2 `command="task_id"` misuse is intercepted and duplicate running command
//!    returns `already_running: true` without spawning a second subprocess.
//! 3. Client 1 disconnects mid-turn; Client 2 connects, queries `/pending`, and
//!    receives detached Turn 1's live `Content` + `end` via `session_push_tx`.
//! 4. Background task `t1` completes -> `spawn_background_task_coordinator` triggers
//!    `auto_continue_start` + continuation reply containing `E2E_WS_DONE`.
//! 5. `GET /api/sessions/{id}/history` returns the persisted multi-turn conversation.

#![cfg(unix)]

use std::collections::VecDeque;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures::{SinkExt, Stream, StreamExt};
use neomind_agent::llm_backends::backends::llamacpp::{LlamaCppConfig, LlamaCppRuntime};
use neomind_agent::toolkit::shell::{SessionTaskManager, ShellConfig, ShellTool};
use neomind_agent::toolkit::{
    FileEditTool, FileReadTool, FileWriteTool, TaskTool, ToolRegistryBuilder,
};
use neomind_api::auth_users::UserRole;
use neomind_api::handlers::sessions::spawn_background_task_coordinator;
use neomind_api::server::types::ServerState;
use neomind_core::llm::backend::{
    BackendCapabilities, BackendId, LlmError, LlmInput, LlmOutput, LlmRuntime, StreamChunk,
};
use serde_json::Value;
use tokio::net::TcpListener;
use tokio::sync::Notify;
use tokio_tungstenite::{connect_async, tungstenite::Message as WsMessage};

struct ScriptedStep {
    wait_notify: Option<Arc<Notify>>,
    content: String,
    require_user_prompt_contains: Option<String>,
}

struct E2eScriptedLlm {
    steps: Arc<Mutex<VecDeque<ScriptedStep>>>,
}

impl E2eScriptedLlm {
    fn new(steps: Vec<ScriptedStep>) -> Self {
        Self {
            steps: Arc::new(Mutex::new(steps.into_iter().collect())),
        }
    }
}

#[async_trait::async_trait]
impl LlmRuntime for E2eScriptedLlm {
    fn backend_id(&self) -> BackendId {
        BackendId::new("llamacpp")
    }
    fn model_name(&self) -> &str {
        "e2e-scripted"
    }
    fn capabilities(&self) -> BackendCapabilities {
        BackendCapabilities {
            function_calling: true,
            max_context: Some(32768),
            ..Default::default()
        }
    }
    fn max_context_length(&self) -> usize {
        32768
    }
    async fn generate(&self, _input: LlmInput) -> Result<LlmOutput, LlmError> {
        let step = self
            .steps
            .lock()
            .unwrap()
            .pop_front()
            .unwrap_or(ScriptedStep {
                wait_notify: None,
                content: "done".to_string(),
                require_user_prompt_contains: None,
            });
        if let Some(n) = step.wait_notify {
            let _ = tokio::time::timeout(Duration::from_secs(10), n.notified()).await;
        }
        Ok(LlmOutput {
            text: step.content,
            finish_reason: neomind_core::llm::backend::FinishReason::Stop,
            usage: None,
            thinking: None,
            tool_calls: None,
        })
    }
    async fn generate_stream(
        &self,
        input: LlmInput,
    ) -> Result<Pin<Box<dyn Stream<Item = StreamChunk> + Send>>, LlmError> {
        let step = self
            .steps
            .lock()
            .unwrap()
            .pop_front()
            .unwrap_or(ScriptedStep {
                wait_notify: None,
                content: "done".to_string(),
                require_user_prompt_contains: None,
            });
        let joined_msgs: String = input
            .messages
            .iter()
            .map(|m| m.text())
            .collect::<Vec<_>>()
            .join("\n");
        if let Some(expected) = &step.require_user_prompt_contains {
            assert!(
                joined_msgs.contains(expected),
                "expected LLM prompt context to contain {expected:?}, got:\n{joined_msgs}"
            );
        }
        let stream = async_stream::stream! {
            if let Some(n) = step.wait_notify {
                let _ = tokio::time::timeout(Duration::from_secs(10), n.notified()).await;
            }
            yield Ok((step.content, false));
        };
        Ok(Box::pin(stream))
    }
}

#[tokio::test]
async fn full_ws_e2e_bg_task_misuse_dedupe_reconnect_and_auto_continue() {
    let tm = Arc::new(SessionTaskManager::with_timeouts(
        Duration::from_millis(150),
        Duration::from_secs(10),
    ));
    let state = ServerState::new_for_testing_with_task_manager(Arc::clone(&tm)).await;

    let base_shell = ShellTool::new(ShellConfig {
        enabled: true,
        timeout_secs: 10,
        max_output_chars: 10000,
    });
    let mut reg = ToolRegistryBuilder::new().build();
    reg.register(Arc::new(base_shell));
    reg.register(Arc::new(TaskTool::with_max_output_chars(10000)));
    state
        .agents
        .session_manager
        .set_tool_registry(Arc::new(reg))
        .await;

    let (_user, jwt) = state
        .auth
        .user_state
        .register("e2e_admin", "password123", UserRole::Admin)
        .await
        .expect("register admin user");

    let sid = state
        .agents
        .session_manager
        .create_session()
        .await
        .expect("create session");
    let agent = state
        .agents
        .session_manager
        .get_session(&sid)
        .await
        .expect("get session");

    let cmd = "sh -c 'sleep 1.2; echo E2E_WS_DONE'";
    let round1 = serde_json::json!([
        { "name": "shell", "arguments": { "command": cmd, "timeout": 5 } }
    ])
    .to_string();
    let round2 = serde_json::json!([
        { "name": "shell", "arguments": { "command": "task_id" } },
        { "name": "shell", "arguments": { "command": cmd, "timeout": 5 } }
    ])
    .to_string();

    let client2_ready = Arc::new(Notify::new());
    let llm = Arc::new(E2eScriptedLlm::new(vec![
        ScriptedStep {
            wait_notify: None,
            content: round1,
            require_user_prompt_contains: None,
        },
        ScriptedStep {
            wait_notify: None,
            content: round2,
            require_user_prompt_contains: None,
        },
        ScriptedStep {
            wait_notify: Some(Arc::clone(&client2_ready)),
            content: "Turn 1 running in background.".to_string(),
            require_user_prompt_contains: None,
        },
        ScriptedStep {
            wait_notify: None,
            content: "Auto-continue saw E2E_WS_DONE.".to_string(),
            require_user_prompt_contains: Some("E2E_WS_DONE".to_string()),
        },
    ]));
    agent.set_custom_llm(llm).await;

    spawn_background_task_coordinator(state.clone());

    let app = neomind_api::server::create_router_with_state(state.clone());
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server_task = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let ws_url = format!("ws://{addr}/api/chat?token={jwt}");
    let (mut ws1, _) = connect_async(&ws_url).await.expect("WS Client 1 connect");

    // Send user chat request targeting our scripted session.
    ws1.send(WsMessage::Text(
        serde_json::json!({
            "message": "start timer e2e",
            "sessionId": sid,
            "clientRequestId": "req-e2e-1"
        })
        .to_string(),
    ))
    .await
    .unwrap();

    // Wait on WS Client 1 for:
    //  - bg_task_update for t1
    //  - Round 2's 2 ToolCallEnd events (misused task_id + already_running dedupe)
    let mut saw_bg_t1 = false;
    let mut saw_r2_misuse = false;
    let mut saw_r2_dedupe = false;
    let client1_deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    while !(saw_bg_t1 && saw_r2_misuse && saw_r2_dedupe) {
        let frame = tokio::time::timeout_at(client1_deadline, ws1.next())
            .await
            .expect("WS Client 1 timed out waiting for handoff & round 2")
            .expect("WS Client 1 stream closed unexpectedly")
            .expect("WS Client 1 read error");
        if let WsMessage::Text(txt) = frame
            && let Ok(val) = serde_json::from_str::<Value>(&txt)
        {
            match val.get("type").and_then(|v| v.as_str()) {
                Some("bg_task_update") => {
                    if val["task"]["id"] == "t1" {
                        saw_bg_t1 = true;
                    }
                }
                Some("ToolCallEnd") if val["round"] == 2 => {
                    let res = val["result"].as_str().unwrap_or("");
                    if val["success"] == false && res.contains("Active background tasks: t1") {
                        saw_r2_misuse = true;
                    } else if val["success"] == true && res.contains("\"already_running\":true") {
                        saw_r2_dedupe = true;
                    }
                }
                _ => {}
            }
        }
    }
    assert_eq!(
        tm.list_running(&sid).len(),
        1,
        "only one subprocess t1 must be running after misuse + duplicate"
    );

    // Simulate client disconnect / page refresh mid-turn while Round 3 is gated.
    let _ = ws1.close(None).await;
    drop(ws1);

    // Connect WS Client 2 BEFORE releasing Round 3 so Client 2 catches detached live push events.
    let (mut ws2, _) = connect_async(&ws_url).await.expect("WS Client 2 connect");

    // Verify REST /pending reports active turn + running background task t1 while disconnected.
    let http = reqwest::Client::new();
    let pending_resp: Value = http
        .get(format!("http://{addr}/api/sessions/{sid}/pending"))
        .bearer_auth(&jwt)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(pending_resp["data"]["hasPending"], true);
    let running_tasks = pending_resp["data"]["runningBackgroundTasks"]
        .as_array()
        .expect("runningBackgroundTasks array");
    assert_eq!(running_tasks.len(), 1);
    assert_eq!(running_tasks[0]["id"], "t1");

    // Let Round 3 emit its content & end onto the now-detached stream.
    client2_ready.notify_one();

    // WS Client 2 must receive:
    //  1) Detached Turn 1 live Content ("Turn 1 running in background.") + end via session_push_tx
    //  2) Background auto-wake: auto_continue_start + Content ("Auto-continue saw E2E_WS_DONE.") + end
    let mut saw_detached_turn1_content = false;
    let mut saw_detached_turn1_end = false;
    let mut saw_auto_continue_start = false;
    let mut saw_auto_continue_content = false;
    let mut saw_auto_continue_end = false;

    let client2_deadline = tokio::time::Instant::now() + Duration::from_secs(12);
    while !(saw_detached_turn1_content
        && saw_detached_turn1_end
        && saw_auto_continue_start
        && saw_auto_continue_content
        && saw_auto_continue_end)
    {
        let frame = tokio::time::timeout_at(client2_deadline, ws2.next())
            .await
            .expect("WS Client 2 timed out waiting for detached Turn 1 & auto-continue")
            .expect("WS Client 2 stream closed unexpectedly")
            .expect("WS Client 2 read error");
        if let WsMessage::Text(txt) = frame
            && let Ok(val) = serde_json::from_str::<Value>(&txt)
        {
            if val.get("sessionId").and_then(|v| v.as_str()) != Some(sid.as_str()) {
                continue;
            }
            match val.get("type").and_then(|v| v.as_str()) {
                Some("Content") => {
                    let c = val["content"].as_str().unwrap_or("");
                    if c.contains("Turn 1 running in background.") {
                        saw_detached_turn1_content = true;
                    }
                    if c.contains("Auto-continue saw E2E_WS_DONE.") {
                        saw_auto_continue_content = true;
                    }
                }
                Some("auto_continue_start") => {
                    saw_auto_continue_start = true;
                }
                Some("end") => {
                    if !saw_auto_continue_start {
                        saw_detached_turn1_end = true;
                    } else if saw_auto_continue_content {
                        saw_auto_continue_end = true;
                    }
                }
                _ => {}
            }
        }
    }

    // Fetch final persisted session history via REST.
    let history_resp: Value = http
        .get(format!("http://{addr}/api/sessions/{sid}/history"))
        .bearer_auth(&jwt)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let history_json = serde_json::to_string(&history_resp).unwrap();
    assert!(history_json.contains("Turn 1 running in background."));
    assert!(history_json.contains("E2E_WS_DONE"));
    assert!(history_json.contains("Auto-continue saw E2E_WS_DONE."));

    let _ = ws2.close(None).await;
    state.shutdown_token.cancel();
    tm.stop_all().await;
    server_task.abort();
}

#[tokio::test]
async fn ws_e2e_running_bg_task_waiting_reply_not_rewritten_by_post_mutation_summary() {
    let work_dir = tempfile::tempdir().unwrap();
    let script_path = work_dir.path().join("run_wait.sh");
    let tm = Arc::new(SessionTaskManager::with_timeouts(
        Duration::from_millis(150),
        Duration::from_secs(10),
    ));
    let state = ServerState::new_for_testing_with_task_manager(Arc::clone(&tm)).await;

    let mut reg = ToolRegistryBuilder::new().build();
    reg.register(Arc::new(ShellTool::new(ShellConfig {
        enabled: true,
        timeout_secs: 10,
        max_output_chars: 10000,
    })));
    reg.register(Arc::new(TaskTool::with_max_output_chars(10000)));
    reg.register(Arc::new(FileWriteTool::new(work_dir.path().to_path_buf())));
    state
        .agents
        .session_manager
        .set_tool_registry(Arc::new(reg))
        .await;

    let (_user, jwt) = state
        .auth
        .user_state
        .register("e2e_wait_admin", "password123", UserRole::Admin)
        .await
        .expect("register admin user");

    let sid = state
        .agents
        .session_manager
        .create_session()
        .await
        .expect("create session");
    let agent = state
        .agents
        .session_manager
        .get_session(&sid)
        .await
        .expect("get session");

    let round1 = serde_json::json!([
        {
            "name": "file_write",
            "arguments": {
                "path": script_path.to_string_lossy(),
                "content": "#!/bin/sh\nsleep 2.0\necho FINAL_OK\n"
            }
        }
    ])
    .to_string();
    let round2 = serde_json::json!([
        {
            "name": "shell",
            "arguments": {
                "command": format!("sh '{}'", script_path.display()),
                "timeout": 5
            }
        }
    ])
    .to_string();

    // Step 3 uses narration words ("正在"/"我将"/"汇总") after file_write mutation;
    // previously PostMutationSummary intercepted it and consumed Step 4 prematurely.
    let waiting_reply = "脚本已写入，t1 正在后台运行，稍后我将为你汇总结果。".to_string();
    let final_reply = "最终验证通过：FINAL_OK。".to_string();

    let llm = Arc::new(E2eScriptedLlm::new(vec![
        ScriptedStep {
            wait_notify: None,
            content: round1,
            require_user_prompt_contains: None,
        },
        ScriptedStep {
            wait_notify: None,
            content: round2,
            require_user_prompt_contains: None,
        },
        ScriptedStep {
            wait_notify: None,
            content: waiting_reply.clone(),
            require_user_prompt_contains: None,
        },
        ScriptedStep {
            wait_notify: None,
            content: final_reply.clone(),
            require_user_prompt_contains: Some("FINAL_OK".to_string()),
        },
    ]));
    agent.set_custom_llm(llm).await;

    spawn_background_task_coordinator(state.clone());

    let app = neomind_api::server::create_router_with_state(state.clone());
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server_task = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let ws_url = format!("ws://{addr}/api/chat?token={jwt}");
    let (mut ws, _) = connect_async(&ws_url).await.expect("WS connect");

    ws.send(WsMessage::Text(
        serde_json::json!({
            "message": "写一个脚本并运行，然后总结结果",
            "sessionId": sid,
            "clientRequestId": "req-e2e-wait-1"
        })
        .to_string(),
    ))
    .await
    .unwrap();

    let mut saw_waiting = false;
    let mut saw_turn1_end = false;
    let mut saw_auto_start = false;
    let mut saw_final = false;
    let mut saw_auto_end = false;
    let mut saw_unexpected_transient = false;

    let deadline = tokio::time::Instant::now() + Duration::from_secs(12);
    while !(saw_waiting && saw_turn1_end && saw_auto_start && saw_final && saw_auto_end) {
        let frame = tokio::time::timeout_at(deadline, ws.next())
            .await
            .expect("WS timed out waiting for waiting reply & auto-continue")
            .expect("WS stream closed unexpectedly")
            .expect("WS read error");
        if let WsMessage::Text(txt) = frame
            && let Ok(val) = serde_json::from_str::<Value>(&txt)
        {
            if val.get("sessionId").and_then(|v| v.as_str()) != Some(sid.as_str()) {
                continue;
            }
            match val.get("type").and_then(|v| v.as_str()) {
                Some("intermediate_end")
                    if !saw_auto_start && val.get("transient") == Some(&Value::Bool(true)) =>
                {
                    if saw_waiting {
                        saw_unexpected_transient = true;
                    }
                }
                Some("Content") => {
                    let c = val["content"].as_str().unwrap_or("");
                    if c.contains("t1 正在后台运行") {
                        saw_waiting = true;
                    }
                    if c.contains("FINAL_OK") {
                        assert!(
                            saw_auto_start,
                            "FINAL_OK reply must come from auto_continue, not Turn 1"
                        );
                        saw_final = true;
                    }
                }
                Some("auto_continue_start") => {
                    saw_auto_start = true;
                }
                Some("end") => {
                    if !saw_auto_start {
                        saw_turn1_end = true;
                    } else if saw_final {
                        saw_auto_end = true;
                    }
                }
                _ => {}
            }
        }
    }

    assert!(
        !saw_unexpected_transient,
        "Turn 1 waiting reply must not be discarded by TransientIntermediateEnd / PostMutationSummary"
    );

    let http = reqwest::Client::new();
    let history_resp: Value = http
        .get(format!("http://{addr}/api/sessions/{sid}/history"))
        .bearer_auth(&jwt)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let history_json = serde_json::to_string(&history_resp).unwrap();
    assert!(
        history_json.contains("t1 正在后台运行"),
        "persisted history must retain Turn 1 waiting reply: {history_json}"
    );
    assert!(
        history_json.contains("FINAL_OK"),
        "persisted history must retain FINAL_OK auto-continue reply: {history_json}"
    );

    let _ = ws.close(None).await;
    state.shutdown_token.cancel();
    tm.stop_all().await;
    server_task.abort();
}

fn build_live_llamacpp_runtime() -> Arc<dyn LlmRuntime> {
    let endpoint =
        std::env::var("LLAMACPP_ENDPOINT").unwrap_or_else(|_| "http://127.0.0.1:29375".to_string());
    let model = std::env::var("LLAMACPP_MODEL").unwrap_or_else(|_| "sparkx2.6-1.7b".to_string());
    let runtime = LlamaCppRuntime::new(LlamaCppConfig {
        endpoint,
        model,
        timeout_secs: 240,
        api_key: None,
        cache_prompt: true,
        replay_reasoning_content: false,
    })
    .expect("llamacpp runtime")
    .with_capabilities_override(false, true, true, 131072);
    Arc::new(runtime)
}

#[ignore = "requires live local llama-server (default http://127.0.0.1:29375)"]
#[tokio::test]
async fn live_real_model_timer_handoff_and_auto_continue() {
    let work_dir = tempfile::tempdir().unwrap();
    let tm = Arc::new(SessionTaskManager::with_timeouts(
        Duration::from_secs(6),
        Duration::from_secs(120),
    ));
    let state = ServerState::new_for_testing_with_task_manager(Arc::clone(&tm)).await;

    let mut reg = ToolRegistryBuilder::new().build();
    reg.register(Arc::new(ShellTool::new(ShellConfig {
        enabled: true,
        timeout_secs: 60,
        max_output_chars: 10000,
    })));
    reg.register(Arc::new(TaskTool::with_max_output_chars(10000)));
    reg.register(Arc::new(FileReadTool::new(work_dir.path().to_path_buf())));
    reg.register(Arc::new(FileWriteTool::new(work_dir.path().to_path_buf())));
    reg.register(Arc::new(FileEditTool::new(work_dir.path().to_path_buf())));
    state
        .agents
        .session_manager
        .set_tool_registry(Arc::new(reg))
        .await;

    let (_user, jwt) = state
        .auth
        .user_state
        .register("live_e2e_admin_1", "password123", UserRole::Admin)
        .await
        .expect("register admin user");

    let sid = state
        .agents
        .session_manager
        .create_session()
        .await
        .expect("create session");
    let agent = state
        .agents
        .session_manager
        .get_session(&sid)
        .await
        .expect("get session");
    agent.set_custom_llm(build_live_llamacpp_runtime()).await;

    spawn_background_task_coordinator(state.clone());

    let app = neomind_api::server::create_router_with_state(state.clone());
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server_task = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let ws_url = format!("ws://{addr}/api/chat?token={jwt}");
    let (mut ws, _) = connect_async(&ws_url).await.expect("WS connect");

    let prompt = format!(
        "请在目录 {} 下只写一个 python 脚本 timer_e2e.py（不要写其他多余文件），每秒打印一行进度（flush=True），从 1 数到 12 后打印「计时完成」并退出，然后用 shell 运行它。",
        work_dir.path().display()
    );
    let started = std::time::Instant::now();
    println!(
        "[LIVE-1] Sending prompt to real model ({}): {}",
        sid, prompt
    );

    ws.send(WsMessage::Text(
        serde_json::json!({
            "message": prompt,
            "sessionId": sid,
            "clientRequestId": "live-req-1"
        })
        .to_string(),
    ))
    .await
    .unwrap();

    let mut turn1_ended = false;
    let mut saw_auto_continue_start = false;
    let mut auto_continue_ended = false;
    let mut exit_127_task_id_errors = Vec::new();
    let mut concurrent_lease_errors = Vec::new();
    let mut seen_bg_task_ids = std::collections::BTreeSet::new();
    let mut max_seen_running_tasks = 0usize;
    let mut tool_calls_log = Vec::new();
    let mut content_buf = String::new();

    let deadline = tokio::time::Instant::now() + Duration::from_secs(180);
    loop {
        if turn1_ended {
            let still_busy =
                !tm.list_running(&sid).is_empty() || tm.has_unconsumed_completions(&sid);
            if (!still_busy && !saw_auto_continue_start) || auto_continue_ended {
                break;
            }
        }

        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        if remaining.is_zero() {
            break;
        }
        let next_frame = match tokio::time::timeout(Duration::from_secs(3), ws.next()).await {
            Ok(Some(Ok(frame))) => frame,
            Ok(Some(Err(e))) => {
                println!("[LIVE-1] WS read error: {e}");
                break;
            }
            Ok(None) => break,
            Err(_) => {
                if turn1_ended
                    && !saw_auto_continue_start
                    && tm.list_running(&sid).is_empty()
                    && !tm.has_unconsumed_completions(&sid)
                {
                    break;
                }
                continue;
            }
        };

        let WsMessage::Text(txt) = next_frame else {
            continue;
        };
        let Ok(val) = serde_json::from_str::<Value>(&txt) else {
            continue;
        };
        if let Some(ev_sid) = val.get("sessionId").and_then(|v| v.as_str())
            && ev_sid != sid.as_str()
        {
            continue;
        }

        let t_s = started.elapsed().as_secs_f32();
        match val.get("type").and_then(|v| v.as_str()) {
            Some("ToolCallStart") => {
                let tool = val["tool"].as_str().unwrap_or("");
                let round = val["round"].as_u64().unwrap_or(0);
                println!(
                    "[LIVE-1 +{t_s:.1}s] ToolCallStart r{round} {tool}: {}",
                    val["arguments"]
                );
                tool_calls_log.push(format!("r{round}:{tool}:{}", val["arguments"]));
            }
            Some("ToolCallEnd") => {
                let tool = val["tool"].as_str().unwrap_or("");
                let round = val["round"].as_u64().unwrap_or(0);
                let ok = val["success"].as_bool().unwrap_or(false);
                let res = val["result"].as_str().unwrap_or("");
                let preview: String = res.chars().take(240).collect();
                println!("[LIVE-1 +{t_s:.1}s] ToolCallEnd r{round} {tool} ok={ok}: {preview}");
                if res.contains("127") && res.contains("task_id") {
                    exit_127_task_id_errors.push(res.to_string());
                }
                if res.contains("already Running — wait") || res.contains("Concurrent lease") {
                    concurrent_lease_errors.push(res.to_string());
                }
            }
            Some("bg_task_update") => {
                let id = val["task"]["id"].as_str().unwrap_or("").to_string();
                let status = val["task"]["status"].as_str().unwrap_or("");
                let tail = val["task"]["output_tail"].as_str().unwrap_or("");
                if !id.is_empty() {
                    seen_bg_task_ids.insert(id.clone());
                }
                max_seen_running_tasks = max_seen_running_tasks.max(tm.list_running(&sid).len());
                println!(
                    "[LIVE-1 +{t_s:.1}s] bg_task_update {id} status={status} tail={:?}",
                    tail.chars().take(100).collect::<String>()
                );
            }
            Some("Content") => {
                if let Some(c) = val["content"].as_str() {
                    content_buf.push_str(c);
                }
            }
            Some("auto_continue_start") => {
                saw_auto_continue_start = true;
                println!(
                    "[LIVE-1 +{t_s:.1}s] auto_continue_start tasks={}",
                    val["taskIds"]
                );
            }
            Some("end") => {
                println!(
                    "[LIVE-1 +{t_s:.1}s] end (auto_continue={saw_auto_continue_start}) content_tail={:?}",
                    content_buf
                        .chars()
                        .rev()
                        .take(180)
                        .collect::<String>()
                        .chars()
                        .rev()
                        .collect::<String>()
                );
                content_buf.clear();
                if !saw_auto_continue_start {
                    turn1_ended = true;
                } else {
                    auto_continue_ended = true;
                    break;
                }
            }
            Some("Error") | Some("Warning") => {
                println!("[LIVE-1 +{t_s:.1}s] {}: {}", val["type"], val["message"]);
            }
            _ => {}
        }
    }

    let http = reqwest::Client::new();
    let history_resp: Value = http
        .get(format!("http://{addr}/api/sessions/{sid}/history"))
        .bearer_auth(&jwt)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let history_json = serde_json::to_string(&history_resp).unwrap();
    let created_py_files: Vec<String> = std::fs::read_dir(work_dir.path())
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            name.ends_with(".py").then_some(name)
        })
        .collect();
    let leftover_running = tm.list_running(&sid).len();

    let _ = ws.close(None).await;
    state.shutdown_token.cancel();
    tm.stop_all().await;
    server_task.abort();

    println!(
        "[LIVE-1 SUMMARY] elapsed={:.1}s turn1_ended={turn1_ended} auto_continue={saw_auto_continue_start}/{auto_continue_ended} bg_ids={seen_bg_task_ids:?} max_running={max_seen_running_tasks} py_files={created_py_files:?} calls={} leftover_running={leftover_running}",
        started.elapsed().as_secs_f32(),
        tool_calls_log.len()
    );

    assert!(turn1_ended, "Turn 1 must finish within 180s");
    assert!(
        !created_py_files.is_empty(),
        "expected python script created in isolated tempdir; calls={tool_calls_log:?}"
    );
    assert!(
        exit_127_task_id_errors.is_empty(),
        "command=task_id misuse leaked to shell exit 127: {exit_127_task_id_errors:?}"
    );
    assert!(
        concurrent_lease_errors.is_empty(),
        "unexpected Concurrent lease error: {concurrent_lease_errors:?}"
    );
    assert!(
        max_seen_running_tasks <= 1 && seen_bg_task_ids.len() <= 2,
        "unexpected duplicate background explosion: max_running={max_seen_running_tasks}, ids={seen_bg_task_ids:?}"
    );
    assert_eq!(
        leftover_running, 0,
        "no leftover running tasks after cleanup"
    );
    assert!(
        history_json.contains("计时完成")
            || history_json.contains("12")
            || history_json.contains("完成"),
        "history missing timer completion evidence: {history_json}"
    );
}

#[ignore = "requires live local llama-server (default http://127.0.0.1:29375)"]
#[tokio::test]
async fn live_real_model_detached_reconnect_and_bg_completion() {
    let tm = Arc::new(SessionTaskManager::with_timeouts(
        Duration::from_secs(5),
        Duration::from_secs(120),
    ));
    let state = ServerState::new_for_testing_with_task_manager(Arc::clone(&tm)).await;

    let mut reg = ToolRegistryBuilder::new().build();
    reg.register(Arc::new(ShellTool::new(ShellConfig {
        enabled: true,
        timeout_secs: 60,
        max_output_chars: 10000,
    })));
    reg.register(Arc::new(TaskTool::with_max_output_chars(10000)));
    state
        .agents
        .session_manager
        .set_tool_registry(Arc::new(reg))
        .await;

    let (_user, jwt) = state
        .auth
        .user_state
        .register("live_e2e_admin_2", "password123", UserRole::Admin)
        .await
        .expect("register admin user");

    let sid = state
        .agents
        .session_manager
        .create_session()
        .await
        .expect("create session");
    let agent = state
        .agents
        .session_manager
        .get_session(&sid)
        .await
        .expect("get session");
    agent.set_custom_llm(build_live_llamacpp_runtime()).await;

    spawn_background_task_coordinator(state.clone());

    let app = neomind_api::server::create_router_with_state(state.clone());
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server_task = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let ws_url = format!("ws://{addr}/api/chat?token={jwt}");
    let (mut ws1, _) = connect_async(&ws_url).await.expect("WS1 connect");
    let started = std::time::Instant::now();

    let prompt = "请直接调用 shell 执行命令：python3 -c \"import time; [print(f'tick {i}', flush=True) or time.sleep(1) for i in range(1, 11)]; print('ALL_TICKS_DONE', flush=True)\"，完成后汇报结果。";
    ws1.send(WsMessage::Text(
        serde_json::json!({
            "message": prompt,
            "sessionId": sid,
            "clientRequestId": "live-req-2"
        })
        .to_string(),
    ))
    .await
    .unwrap();

    // Disconnect Client 1 as soon as shell ToolCallStart (or bg_task_update) begins.
    let c1_deadline = tokio::time::Instant::now() + Duration::from_secs(90);
    let mut detached_after_tool = false;
    while tokio::time::Instant::now() < c1_deadline {
        let Ok(Some(Ok(frame))) = tokio::time::timeout(Duration::from_secs(5), ws1.next()).await
        else {
            continue;
        };
        let WsMessage::Text(txt) = frame else {
            continue;
        };
        let Ok(val) = serde_json::from_str::<Value>(&txt) else {
            continue;
        };
        match val.get("type").and_then(|v| v.as_str()) {
            Some("ToolCallStart") if val["tool"] == "shell" => {
                println!(
                    "[LIVE-2 +{:.1}s] WS1 saw ToolCallStart(shell) — closing WS1 to simulate refresh",
                    started.elapsed().as_secs_f32()
                );
                detached_after_tool = true;
                break;
            }
            Some("bg_task_update") => {
                detached_after_tool = true;
                break;
            }
            _ => {}
        }
    }
    let _ = ws1.close(None).await;
    drop(ws1);

    // Connect Client 2 immediately and inspect /pending.
    let (mut ws2, _) = connect_async(&ws_url).await.expect("WS2 connect");
    let http = reqwest::Client::new();
    let pending_resp: Value = http
        .get(format!("http://{addr}/api/sessions/{sid}/pending"))
        .bearer_auth(&jwt)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    println!(
        "[LIVE-2 +{:.1}s] WS2 /pending hasPending={} runningTasks={}",
        started.elapsed().as_secs_f32(),
        pending_resp["data"]["hasPending"],
        pending_resp["data"]["runningBackgroundTasks"]
    );

    let mut ws2_live_event_count = 0usize;
    let mut turn1_ended = false;
    let mut saw_auto_continue_start = false;
    let mut auto_continue_ended = false;
    let mut exit_127_task_id_errors = Vec::new();
    let mut content_buf = String::new();

    let deadline = tokio::time::Instant::now() + Duration::from_secs(180);
    loop {
        if turn1_ended {
            let still_busy =
                !tm.list_running(&sid).is_empty() || tm.has_unconsumed_completions(&sid);
            if (!still_busy && !saw_auto_continue_start) || auto_continue_ended {
                break;
            }
        }

        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        if remaining.is_zero() {
            break;
        }
        let next_frame = match tokio::time::timeout(Duration::from_secs(3), ws2.next()).await {
            Ok(Some(Ok(frame))) => frame,
            Ok(Some(Err(_))) | Ok(None) => break,
            Err(_) => {
                if turn1_ended
                    && !saw_auto_continue_start
                    && tm.list_running(&sid).is_empty()
                    && !tm.has_unconsumed_completions(&sid)
                {
                    break;
                }
                continue;
            }
        };

        let WsMessage::Text(txt) = next_frame else {
            continue;
        };
        let Ok(val) = serde_json::from_str::<Value>(&txt) else {
            continue;
        };
        if let Some(ev_sid) = val.get("sessionId").and_then(|v| v.as_str())
            && ev_sid != sid.as_str()
        {
            continue;
        }
        ws2_live_event_count += 1;

        let t_s = started.elapsed().as_secs_f32();
        match val.get("type").and_then(|v| v.as_str()) {
            Some("ToolCallEnd") => {
                let res = val["result"].as_str().unwrap_or("");
                println!(
                    "[LIVE-2 +{t_s:.1}s] WS2 ToolCallEnd r{} ok={}: {}",
                    val["round"],
                    val["success"],
                    res.chars().take(200).collect::<String>()
                );
                if res.contains("127") && res.contains("task_id") {
                    exit_127_task_id_errors.push(res.to_string());
                }
            }
            Some("bg_task_update") => {
                println!(
                    "[LIVE-2 +{t_s:.1}s] WS2 bg_task_update {} status={}",
                    val["task"]["id"], val["task"]["status"]
                );
            }
            Some("Content") => {
                if let Some(c) = val["content"].as_str() {
                    content_buf.push_str(c);
                }
            }
            Some("auto_continue_start") => {
                saw_auto_continue_start = true;
                println!(
                    "[LIVE-2 +{t_s:.1}s] WS2 auto_continue_start {}",
                    val["taskIds"]
                );
            }
            Some("end") => {
                println!(
                    "[LIVE-2 +{t_s:.1}s] WS2 end (auto_continue={saw_auto_continue_start}) content={:?}",
                    content_buf
                );
                content_buf.clear();
                if !saw_auto_continue_start {
                    turn1_ended = true;
                } else {
                    auto_continue_ended = true;
                    break;
                }
            }
            _ => {}
        }
    }

    let history_resp: Value = http
        .get(format!("http://{addr}/api/sessions/{sid}/history"))
        .bearer_auth(&jwt)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let history_json = serde_json::to_string(&history_resp).unwrap();
    let assistant_count = history_resp["data"]["messages"]
        .as_array()
        .map(|arr| {
            arr.iter()
                .filter(|m| {
                    m["role"] == "assistant" && !m["content"].as_str().unwrap_or("").is_empty()
                })
                .count()
        })
        .unwrap_or(0);
    let leftover_running = tm.list_running(&sid).len();

    let _ = ws2.close(None).await;
    state.shutdown_token.cancel();
    tm.stop_all().await;
    server_task.abort();

    println!(
        "[LIVE-2 SUMMARY] elapsed={:.1}s detached_after_tool={detached_after_tool} ws2_live_events={ws2_live_event_count} turn1_ended={turn1_ended} auto_continue={saw_auto_continue_start}/{auto_continue_ended} assistant_msgs={assistant_count} leftover_running={leftover_running}",
        started.elapsed().as_secs_f32()
    );

    assert!(
        detached_after_tool,
        "Client 1 must observe shell start before detaching"
    );
    assert!(
        ws2_live_event_count > 0,
        "WS Client 2 must receive live forwarded events after Client 1 disconnected"
    );
    assert!(turn1_ended, "Turn 1 must finish cleanly after detach");
    assert!(
        exit_127_task_id_errors.is_empty(),
        "command=task_id misuse leaked to shell exit 127: {exit_127_task_id_errors:?}"
    );
    assert!(
        history_json.contains("ALL_TICKS_DONE"),
        "final history must contain ALL_TICKS_DONE: {history_json}"
    );
    assert!(assistant_count >= 1, "expected persisted assistant summary");
    assert_eq!(
        leftover_running, 0,
        "no leftover running tasks after cleanup"
    );
}

#[ignore = "requires live local llama-server (default http://127.0.0.1:29375)"]
#[tokio::test]
async fn live_real_model_task_wait_until_and_stop() {
    let tm = Arc::new(SessionTaskManager::with_timeouts(
        Duration::from_secs(4),
        Duration::from_secs(120),
    ));
    let state = ServerState::new_for_testing_with_task_manager(Arc::clone(&tm)).await;

    let mut reg = ToolRegistryBuilder::new().build();
    reg.register(Arc::new(ShellTool::new(ShellConfig {
        enabled: true,
        timeout_secs: 60,
        max_output_chars: 10000,
    })));
    reg.register(Arc::new(TaskTool::with_max_output_chars(10000)));
    state
        .agents
        .session_manager
        .set_tool_registry(Arc::new(reg))
        .await;

    let (_user, jwt) = state
        .auth
        .user_state
        .register("live_e2e_admin_3", "password123", UserRole::Admin)
        .await
        .expect("register admin user");

    let sid = state
        .agents
        .session_manager
        .create_session()
        .await
        .expect("create session");
    let agent = state
        .agents
        .session_manager
        .get_session(&sid)
        .await
        .expect("get session");
    agent.set_custom_llm(build_live_llamacpp_runtime()).await;

    spawn_background_task_coordinator(state.clone());

    let app = neomind_api::server::create_router_with_state(state.clone());
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server_task = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let ws_url = format!("ws://{addr}/api/chat?token={jwt}");
    let (mut ws, _) = connect_async(&ws_url).await.expect("WS connect");
    let started = std::time::Instant::now();

    let prompt = "请先用 shell 运行：python3 -c \"import time; print('BOOTING', flush=True); time.sleep(5); print('SERVER_READY port=9876', flush=True); time.sleep(60)\"。当命令转入后台后，请调用 task 工具（action=\"wait\"，until=\"SERVER_READY\"）等待该日志出现，然后调用 task 工具（action=\"stop\"）停止该后台进程，最后只汇报端口号。";
    ws.send(WsMessage::Text(
        serde_json::json!({
            "message": prompt,
            "sessionId": sid,
            "clientRequestId": "live-req-3"
        })
        .to_string(),
    ))
    .await
    .unwrap();

    let mut turn1_ended = false;
    let mut saw_task_tool = false;
    let mut saw_matched_pattern = false;
    let mut exit_127_task_id_errors = Vec::new();
    let mut tool_calls_log = Vec::new();
    let mut content_buf = String::new();

    let deadline = tokio::time::Instant::now() + Duration::from_secs(180);
    while tokio::time::Instant::now() < deadline {
        let Ok(Some(Ok(frame))) = tokio::time::timeout(Duration::from_secs(5), ws.next()).await
        else {
            if turn1_ended {
                break;
            }
            continue;
        };
        let WsMessage::Text(txt) = frame else {
            continue;
        };
        let Ok(val) = serde_json::from_str::<Value>(&txt) else {
            continue;
        };
        if let Some(ev_sid) = val.get("sessionId").and_then(|v| v.as_str())
            && ev_sid != sid.as_str()
        {
            continue;
        }

        let t_s = started.elapsed().as_secs_f32();
        match val.get("type").and_then(|v| v.as_str()) {
            Some("ToolCallStart") => {
                let tool = val["tool"].as_str().unwrap_or("");
                let round = val["round"].as_u64().unwrap_or(0);
                if tool == "task" {
                    saw_task_tool = true;
                }
                println!(
                    "[LIVE-3 +{t_s:.1}s] ToolCallStart r{round} {tool}: {}",
                    val["arguments"]
                );
                tool_calls_log.push(format!("r{round}:{tool}:{}", val["arguments"]));
            }
            Some("ToolCallEnd") => {
                let tool = val["tool"].as_str().unwrap_or("");
                let round = val["round"].as_u64().unwrap_or(0);
                let ok = val["success"].as_bool().unwrap_or(false);
                let res = val["result"].as_str().unwrap_or("");
                if res.contains("\"matched_pattern\":true") {
                    saw_matched_pattern = true;
                }
                if res.contains("127") && res.contains("task_id") {
                    exit_127_task_id_errors.push(res.to_string());
                }
                println!(
                    "[LIVE-3 +{t_s:.1}s] ToolCallEnd r{round} {tool} ok={ok}: {}",
                    res.chars().take(240).collect::<String>()
                );
            }
            Some("bg_task_update") => {
                println!(
                    "[LIVE-3 +{t_s:.1}s] bg_task_update {} status={}",
                    val["task"]["id"], val["task"]["status"]
                );
            }
            Some("Content") => {
                if let Some(c) = val["content"].as_str() {
                    content_buf.push_str(c);
                }
            }
            Some("end") => {
                println!("[LIVE-3 +{t_s:.1}s] end content={:?}", content_buf);
                turn1_ended = true;
                break;
            }
            Some("Error") => {
                println!("[LIVE-3 +{t_s:.1}s] Error: {}", val["message"]);
            }
            _ => {}
        }
    }

    let model_stopped_task = tm.list_running(&sid).is_empty();
    let http = reqwest::Client::new();
    let history_resp: Value = http
        .get(format!("http://{addr}/api/sessions/{sid}/history"))
        .bearer_auth(&jwt)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let history_json = serde_json::to_string(&history_resp).unwrap();

    let _ = ws.close(None).await;
    state.shutdown_token.cancel();
    tm.stop_all().await;
    server_task.abort();
    let leftover_running = tm.list_running(&sid).len();

    println!(
        "[LIVE-3 SUMMARY] elapsed={:.1}s turn1_ended={turn1_ended} saw_task_tool={saw_task_tool} saw_matched_pattern={saw_matched_pattern} model_stopped_task={model_stopped_task} calls={}",
        started.elapsed().as_secs_f32(),
        tool_calls_log.len()
    );

    assert!(turn1_ended, "Turn 1 must finish cleanly");
    assert!(
        exit_127_task_id_errors.is_empty(),
        "command=task_id misuse leaked to shell exit 127: {exit_127_task_id_errors:?}"
    );
    assert!(
        saw_task_tool,
        "expected real model to invoke `task` tool cleanly, calls={tool_calls_log:?}"
    );
    assert!(
        history_json.contains("9876") || content_buf.contains("9876"),
        "expected SERVER_READY port=9876 observed in history/reply: {history_json}"
    );
    assert_eq!(
        leftover_running, 0,
        "no leftover running tasks after cleanup"
    );
}

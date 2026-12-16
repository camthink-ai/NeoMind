//! Real-model business-value evaluation suite for NeoMind's background-task harness.
//!
//! Uses natural user prompts ONLY (never naming `task`, `until`, `action`, or `t1`)
//! against the running local `llama-server` (`sparkx2.6-1.7b` at `http://127.0.0.1:29375`)
//! to measure real end-to-end usefulness, convergence, tool selection, and overhead.
//!
//! Run manually with:
//! `cargo test -p neomind-api --features live-eval --test bg_task_business_value_e2e -- --ignored --nocapture --test-threads=1`

#![cfg(unix)]

use std::collections::BTreeSet;
use std::net::TcpListener as StdTcpListener;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use futures::{SinkExt, StreamExt};
use neomind_agent::llm_backends::backends::llamacpp::{LlamaCppConfig, LlamaCppRuntime};
use neomind_agent::toolkit::shell::{SessionTaskManager, ShellConfig, ShellTool};
use neomind_agent::toolkit::{
    FileEditTool, FileReadTool, FileWriteTool, TaskTool, ToolRegistryBuilder,
};
use neomind_api::auth_users::UserRole;
use neomind_api::handlers::sessions::spawn_background_task_coordinator;
use neomind_api::server::types::ServerState;
use neomind_core::llm::backend::LlmRuntime;
use serde_json::Value;
use tokio::net::TcpListener;
use tokio_tungstenite::{connect_async, tungstenite::Message as WsMessage};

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

#[allow(dead_code)]
struct ScenarioReport {
    elapsed_secs: f32,
    turn1_ended: bool,
    auto_continue_started: bool,
    auto_continue_ended: bool,
    task_calls: Vec<String>,
    shell_calls: Vec<String>,
    other_calls: Vec<String>,
    total_calls: usize,
    max_round: u64,
    bg_task_ids: BTreeSet<String>,
    running_before_cleanup: usize,
    exit_127_task_id_errors: Vec<String>,
    assistant_text: String,
    history_json: String,
}

async fn run_live_business_scenario(
    tag: &str,
    soft_handoff_secs: u64,
    work_dir: &Path,
    prompt: &str,
) -> ScenarioReport {
    let tm = Arc::new(SessionTaskManager::with_timeouts(
        Duration::from_secs(soft_handoff_secs),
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
    reg.register(Arc::new(FileReadTool::new(work_dir.to_path_buf())));
    reg.register(Arc::new(FileWriteTool::new(work_dir.to_path_buf())));
    reg.register(Arc::new(FileEditTool::new(work_dir.to_path_buf())));
    state
        .agents
        .session_manager
        .set_tool_registry(Arc::new(reg))
        .await;

    let (_user, jwt) = state
        .auth
        .user_state
        .register(&format!("biz_admin_{tag}"), "password123", UserRole::Admin)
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

    let started = Instant::now();
    println!("[{tag}] PROMPT: {prompt}");

    ws.send(WsMessage::Text(
        serde_json::json!({
            "message": prompt,
            "sessionId": sid,
            "clientRequestId": format!("req-{tag}")
        })
        .to_string(),
    ))
    .await
    .unwrap();

    let mut turn1_ended = false;
    let mut turn1_ended_at: Option<Instant> = None;
    let mut auto_continue_started = false;
    let mut auto_continue_ended = false;
    let mut task_calls = Vec::new();
    let mut shell_calls = Vec::new();
    let mut other_calls = Vec::new();
    let mut max_round = 0u64;
    let mut bg_task_ids = BTreeSet::new();
    let mut exit_127_task_id_errors = Vec::new();
    let mut full_assistant_text = String::new();
    let mut current_buf = String::new();

    let deadline = tokio::time::Instant::now() + Duration::from_secs(180);
    loop {
        if turn1_ended {
            let still_busy =
                !tm.list_running(&sid).is_empty() || tm.has_unconsumed_completions(&sid);
            let grace_elapsed = turn1_ended_at
                .map(|t| t.elapsed() >= Duration::from_millis(600))
                .unwrap_or(false);
            if (!still_busy && !auto_continue_started && grace_elapsed) || auto_continue_ended {
                break;
            }
        }

        if tokio::time::Instant::now() >= deadline {
            println!("[{tag}] HIT 180s TIMEOUT");
            break;
        }

        let next_frame = match tokio::time::timeout(Duration::from_millis(400), ws.next()).await {
            Ok(Some(Ok(frame))) => frame,
            Ok(Some(Err(e))) => {
                println!("[{tag}] WS read err: {e}");
                break;
            }
            Ok(None) => break,
            Err(_) => continue,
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
                max_round = max_round.max(round);
                let args = val["arguments"].to_string();
                let entry = format!("r{round}:{tool}:{args}");
                println!("[{tag} +{t_s:.1}s] START {entry}");
                match tool {
                    "task" => task_calls.push(entry),
                    "shell" => shell_calls.push(entry),
                    _ => other_calls.push(entry),
                }
            }
            Some("ToolCallEnd") => {
                let tool = val["tool"].as_str().unwrap_or("");
                let round = val["round"].as_u64().unwrap_or(0);
                let ok = val["success"].as_bool().unwrap_or(false);
                let res = val["result"].as_str().unwrap_or("");
                if res.contains("\"exit_code\":127")
                    && (res.contains("command not found: task_id")
                        || res.contains("task_id: not found")
                        || res.contains("task_id: command not found"))
                {
                    exit_127_task_id_errors.push(res.to_string());
                }
                let preview: String = res.chars().take(240).collect();
                println!("[{tag} +{t_s:.1}s] END   r{round} {tool} ok={ok}: {preview}");
            }
            Some("bg_task_update") => {
                let id = val["task"]["id"].as_str().unwrap_or("").to_string();
                let status = val["task"]["status"].as_str().unwrap_or("");
                if !id.is_empty() {
                    bg_task_ids.insert(id.clone());
                }
                println!("[{tag} +{t_s:.1}s] BG    {id} status={status}");
            }
            Some("Content") => {
                if let Some(c) = val["content"].as_str() {
                    current_buf.push_str(c);
                }
            }
            Some("auto_continue_start") => {
                auto_continue_started = true;
                println!(
                    "[{tag} +{t_s:.1}s] AUTO_CONTINUE_START tasks={}",
                    val["taskIds"]
                );
            }
            Some("end") => {
                println!(
                    "[{tag} +{t_s:.1}s] END   (auto={auto_continue_started}) text={:?}",
                    current_buf
                );
                if !current_buf.is_empty() {
                    if !full_assistant_text.is_empty() {
                        full_assistant_text.push('\n');
                    }
                    full_assistant_text.push_str(&current_buf);
                    current_buf.clear();
                }
                if !auto_continue_started {
                    turn1_ended = true;
                    turn1_ended_at = Some(Instant::now());
                } else {
                    auto_continue_ended = true;
                    break;
                }
            }
            Some("Error") => {
                println!("[{tag} +{t_s:.1}s] ERROR: {}", val["message"]);
            }
            _ => {}
        }
    }

    let running_before_cleanup = tm.list_running(&sid).len();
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

    let total_calls = task_calls.len() + shell_calls.len() + other_calls.len();
    let elapsed_secs = started.elapsed().as_secs_f32();
    println!(
        "[{tag} SUMMARY] elapsed={elapsed_secs:.1}s turn1={turn1_ended} auto={auto_continue_started}/{auto_continue_ended} rounds={max_round} total_calls={total_calls} task_calls={} bg_ids={bg_task_ids:?} running_before_cleanup={running_before_cleanup} exit127_task_id={}",
        task_calls.len(),
        exit_127_task_id_errors.len()
    );

    ScenarioReport {
        elapsed_secs,
        turn1_ended,
        auto_continue_started,
        auto_continue_ended,
        task_calls,
        shell_calls,
        other_calls,
        total_calls,
        max_round,
        bg_task_ids,
        running_before_cleanup,
        exit_127_task_id_errors,
        assistant_text: full_assistant_text,
        history_json,
    }
}

fn find_contiguous_12_port_window() -> u16 {
    for base in (41000u16..46000u16).step_by(20) {
        let mut probed = Vec::new();
        let mut ok = true;
        for port in base..(base + 12) {
            match StdTcpListener::bind(("127.0.0.1", port)) {
                Ok(l) => probed.push(l),
                Err(_) => {
                    ok = false;
                    break;
                }
            }
        }
        if ok {
            return base;
        }
    }
    panic!("could not find contiguous 12 free TCP ports");
}

#[ignore = "requires live local llama-server (default http://127.0.0.1:29375)"]
#[tokio::test]
async fn biz_1_port_probe_long_scan_and_summary() {
    let work_dir = tempfile::tempdir().unwrap();
    let base = find_contiguous_12_port_window();
    let open1 = base + 2;
    let open2 = base + 9;
    let _l1 = StdTcpListener::bind(("127.0.0.1", open1)).expect("bind open1");
    let _l2 = StdTcpListener::bind(("127.0.0.1", open2)).expect("bind open2");
    let end_port = base + 11;

    let prompt = format!(
        "请在目录 {} 下写一个 python 脚本，依次探测本机 127.0.0.1 的端口 {} 到 {}（每探测一个端口间隔 0.5 秒并实时 flush 打印结果），运行它并告诉我哪些端口是开放的。",
        work_dir.path().display(),
        base,
        end_port
    );
    let rep = run_live_business_scenario("BIZ-1", 4, work_dir.path(), &prompt).await;

    assert!(rep.turn1_ended, "BIZ-1 Turn 1 must finish");
    assert!(rep.exit_127_task_id_errors.is_empty());
    let open1_s = open1.to_string();
    let open2_s = open2.to_string();
    assert!(
        rep.assistant_text.contains(&open1_s) && rep.assistant_text.contains(&open2_s),
        "BIZ-1 reply must report BOTH real open ports ({open1_s}, {open2_s}); got: {:?}",
        rep.assistant_text
    );
    // Spot-check that closed ports like base and base+1 aren't falsely listed in the open summary?
    // Report full text transparently in logs either way; fail if missing open ports.
}

#[ignore = "requires live local llama-server (default http://127.0.0.1:29375)"]
#[tokio::test]
async fn biz_2_temp_http_service_ready_curl_and_stop() {
    let work_dir = tempfile::tempdir().unwrap();
    let port = {
        let l = StdTcpListener::bind(("127.0.0.1", 0)).unwrap();
        l.local_addr().unwrap().port()
    };

    let prompt = format!(
        "请在目录 {} 下写一个简易 Python HTTP 调试服务，启动后先等待 5 秒再监听 127.0.0.1:{}，就绪后打印 READY，并提供 GET /status 返回 JSON {{\"temp\": 26.5, \"ok\": true}}。请启动这个服务，等它就绪后用 curl 请求 http://127.0.0.1:{}/status 验证并告诉我返回数据，最后停掉这个临时服务。",
        work_dir.path().display(),
        port,
        port
    );
    let rep = run_live_business_scenario("BIZ-2", 4, work_dir.path(), &prompt).await;

    assert!(rep.turn1_ended, "BIZ-2 Turn 1 must finish");
    assert!(rep.exit_127_task_id_errors.is_empty());
    assert!(
        rep.history_json.contains("26.5") && rep.assistant_text.contains("26.5"),
        "BIZ-2 must actually query the live service and report 26.5; got reply={:?}",
        rep.assistant_text
    );
    assert_eq!(
        rep.running_before_cleanup, 0,
        "BIZ-2 model must stop the temporary HTTP service cleanly before replying; leftover running tasks={}",
        rep.running_before_cleanup
    );
}

#[ignore = "requires live local llama-server (default http://127.0.0.1:29375)"]
#[tokio::test]
async fn biz_3_fix_buggy_running_script_and_rerun() {
    let work_dir = tempfile::tempdir().unwrap();
    let script_path = work_dir.path().join("monitor.py");
    std::fs::write(
        &script_path,
        "import time\nfor _ in range(10):\n    print('ERROR wrong_threshold=999', flush=True)\n    time.sleep(1.5)\n",
    )
    .unwrap();

    let prompt = format!(
        "目录 {} 下有一个 monitor.py，请先运行它看看实时输出；如果发现 wrong_threshold 报错，请把它修复为每 0.5 秒打印一次 OK threshold=50，共打印 3 次后正常退出，然后重新运行验证并汇报结果。",
        work_dir.path().display()
    );
    let rep = run_live_business_scenario("BIZ-3", 3, work_dir.path(), &prompt).await;

    assert!(rep.turn1_ended, "BIZ-3 Turn 1 must finish");
    assert!(rep.exit_127_task_id_errors.is_empty());
    let updated_code = std::fs::read_to_string(&script_path).unwrap_or_default();
    assert!(
        updated_code.contains("threshold=50") || updated_code.contains("50"),
        "BIZ-3 monitor.py must be updated cleanly; code={updated_code:?}"
    );
    assert!(
        rep.history_json.contains("OK threshold=50") || rep.assistant_text.contains("50"),
        "BIZ-3 must verify fixed rerun output; reply={:?}",
        rep.assistant_text
    );
}

#[ignore = "requires live local llama-server (default http://127.0.0.1:29375)"]
#[tokio::test]
async fn biz_4_short_task_no_task_tool_interference() {
    let work_dir = tempfile::tempdir().unwrap();
    std::fs::write(work_dir.path().join("a.txt"), "1\n2\n3\n").unwrap();
    std::fs::write(work_dir.path().join("b.txt"), "1\n2\n3\n4\n5\n").unwrap();
    std::fs::write(work_dir.path().join("c.txt"), "1\n2\n").unwrap();

    let prompt = format!(
        "请查看目录 {} 下有哪些文件，并统计每个文件的行数告诉我。",
        work_dir.path().display()
    );
    let rep = run_live_business_scenario("BIZ-4", 6, work_dir.path(), &prompt).await;

    assert!(rep.turn1_ended, "BIZ-4 Turn 1 must finish");
    assert!(
        rep.task_calls.is_empty(),
        "BIZ-4 short task must NEVER falsely invoke `task` tool; task_calls={:?}",
        rep.task_calls
    );
    assert!(
        rep.assistant_text.contains('3')
            && rep.assistant_text.contains('5')
            && rep.assistant_text.contains('2'),
        "BIZ-4 must report exact file line counts (3, 5, 2); got {:?}",
        rep.assistant_text
    );
}

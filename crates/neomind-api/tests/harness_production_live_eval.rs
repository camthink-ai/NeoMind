//! Real-production Harness Live Evaluation Suite (12 end-to-end scenarios).
//!
//! Covers platform hybrid workflows (HTTP probe -> webhook onboarding, rule lifecycle,
//! multi-turn fleet inspection + telemetry write + recall), service readiness (`until` regex),
//! slow background `auto_continue`, non-zero exit crash diagnosis, oversized background output
//! spill-to-disk retrieval, iterative multi-file test fixing (no stale `PreferKnown`),
//! plan-only vs confirmed-execution guardrails, missing-file fallback, large-file targeted
//! editing, and Unicode/parentheses/spaces paths.
//!
//! Uses natural Chinese user prompts ONLY (never naming `task`, `until`, `action`, or `t1`).
//! Always run single-threaded against single-slot local `llama-server`:
//!   cargo test -p neomind-api --features live-eval --test harness_production_live_eval -- --ignored --nocapture --test-threads=1

#![cfg(unix)]

use std::collections::{BTreeMap, BTreeSet};
use std::net::TcpListener as StdTcpListener;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::{Router, routing::get};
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
use neomind_devices::telemetry::DataPoint;
use neomind_devices::{DeviceConfig, DeviceTypeTemplate, MetricValue};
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

#[derive(Debug, Clone)]
struct ToolCallRecord {
    round: u64,
    tool: String,
    arguments: String,
    success: bool,
    result: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Defect {
    code: String,
    detail: String,
}

#[allow(dead_code)]
struct TurnReport {
    turn_idx: usize,
    elapsed_secs: f32,
    turn_ended: bool,
    timed_out: bool,
    auto_continue_started: bool,
    auto_continue_ended: bool,
    max_round: u64,
    tool_calls: Vec<ToolCallRecord>,
    bg_task_ids: BTreeSet<String>,
    bg_statuses: Vec<String>,
    ws_errors: Vec<String>,
    raw_ws_xml_leaked: bool,
    assistant_text: String,
}

impl TurnReport {
    fn tool_names_summary(&self) -> String {
        let mut counts: BTreeMap<&str, usize> = BTreeMap::new();
        for c in &self.tool_calls {
            *counts.entry(c.tool.as_str()).or_insert(0) += 1;
        }
        counts
            .into_iter()
            .map(|(k, v)| format!("{k}={v}"))
            .collect::<Vec<_>>()
            .join(", ")
    }
}

struct EnvRestore {
    prev_api_base: Option<std::ffi::OsString>,
    prev_api_key: Option<std::ffi::OsString>,
}

impl Drop for EnvRestore {
    fn drop(&mut self) {
        unsafe {
            match &self.prev_api_base {
                Some(v) => std::env::set_var("NEOMIND_API_BASE", v),
                None => std::env::remove_var("NEOMIND_API_BASE"),
            }
            match &self.prev_api_key {
                Some(v) => std::env::set_var("NEOMIND_API_KEY", v),
                None => std::env::remove_var("NEOMIND_API_KEY"),
            }
        }
    }
}

struct ProdEvalSession {
    tag: String,
    work_dir: PathBuf,
    tm: Arc<SessionTaskManager>,
    state: ServerState,
    sid: String,
    jwt: String,
    api_key: String,
    addr: std::net::SocketAddr,
    ws: tokio_tungstenite::WebSocketStream<
        tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>,
    >,
    server_task: tokio::task::JoinHandle<()>,
    _env_restore: EnvRestore,
    turn_counter: usize,
}

impl ProdEvalSession {
    async fn start(tag: &str, soft_handoff_secs: u64, work_dir: &Path) -> Self {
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
            .register(&format!("prod_admin_{tag}"), "password123", UserRole::Admin)
            .await
            .expect("register admin user");
        let (api_key, _) = state
            .auth
            .api_key_state
            .create_key(format!("prod-eval-{tag}"), vec!["*".into()])
            .await;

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

        let env_restore = EnvRestore {
            prev_api_base: std::env::var_os("NEOMIND_API_BASE"),
            prev_api_key: std::env::var_os("NEOMIND_API_KEY"),
        };
        unsafe {
            std::env::set_var("NEOMIND_API_BASE", format!("http://{addr}/api"));
            std::env::set_var("NEOMIND_API_KEY", &api_key);
        }

        let ws_url = format!("ws://{addr}/api/chat?token={jwt}");
        let (ws, _) = connect_async(&ws_url).await.expect("WS connect");

        Self {
            tag: tag.to_string(),
            work_dir: work_dir.to_path_buf(),
            tm,
            state,
            sid,
            jwt,
            api_key,
            addr,
            ws,
            server_task,
            _env_restore: env_restore,
            turn_counter: 0,
        }
    }

    async fn send_turn(
        &mut self,
        prompt: &str,
        allow_auto_continue: bool,
        timeout_secs: u64,
    ) -> TurnReport {
        self.turn_counter += 1;
        let turn_idx = self.turn_counter;
        let tag = &self.tag;
        let started = Instant::now();
        println!("[{tag} t{turn_idx}] PROMPT: {prompt}");

        self.ws
            .send(WsMessage::Text(
                serde_json::json!({
                    "message": prompt,
                    "sessionId": self.sid,
                    "clientRequestId": format!("req-{tag}-t{turn_idx}")
                })
                .to_string(),
            ))
            .await
            .unwrap();

        let mut turn_ended = false;
        let mut turn_ended_at: Option<Instant> = None;
        let mut timed_out = false;
        let mut auto_continue_started = false;
        let mut auto_continue_ended = false;
        let mut max_round = 0u64;
        let mut pending_calls: BTreeMap<String, (u64, String, String)> = BTreeMap::new();
        let mut tool_calls: Vec<ToolCallRecord> = Vec::new();
        let mut bg_task_ids = BTreeSet::new();
        let mut bg_statuses = Vec::new();
        let mut ws_errors = Vec::new();
        let mut full_assistant_text = String::new();
        let mut current_buf = String::new();
        let mut raw_ws_xml_leaked = false;

        let deadline = tokio::time::Instant::now() + Duration::from_secs(timeout_secs);
        loop {
            if turn_ended {
                let still_busy = !self.tm.list_running(&self.sid).is_empty()
                    || self.tm.has_unconsumed_completions(&self.sid);
                let grace_elapsed = turn_ended_at
                    .map(|t| t.elapsed() >= Duration::from_millis(600))
                    .unwrap_or(false);
                if (!allow_auto_continue && !still_busy)
                    || ((!still_busy && !auto_continue_started && grace_elapsed)
                        || auto_continue_ended)
                {
                    break;
                }
            }

            if tokio::time::Instant::now() >= deadline {
                timed_out = true;
                println!("[{tag} t{turn_idx}] HIT {timeout_secs}s TIMEOUT");
                break;
            }

            let next_frame =
                match tokio::time::timeout(Duration::from_millis(400), self.ws.next()).await {
                    Ok(Some(Ok(frame))) => frame,
                    Ok(Some(Err(e))) => {
                        println!("[{tag} t{turn_idx}] WS read err: {e}");
                        ws_errors.push(format!("ws_read_err: {e}"));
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
                && ev_sid != self.sid.as_str()
            {
                continue;
            }

            let t_s = started.elapsed().as_secs_f32();
            match val.get("type").and_then(|v| v.as_str()) {
                Some("ToolCallStart") => {
                    let tool = val["tool"].as_str().unwrap_or("").to_string();
                    let round = val["round"].as_u64().unwrap_or(0);
                    let call_id = val["callId"].as_str().unwrap_or("").to_string();
                    let args = val["arguments"].to_string();
                    max_round = max_round.max(round);
                    println!("[{tag} t{turn_idx} +{t_s:.1}s] START r{round}:{tool}:{args}");
                    let key = if call_id.is_empty() {
                        format!("{round}:{tool}:{}", pending_calls.len())
                    } else {
                        call_id
                    };
                    pending_calls.insert(key, (round, tool, args));
                }
                Some("ToolCallEnd") => {
                    let tool = val["tool"].as_str().unwrap_or("").to_string();
                    let round = val["round"].as_u64().unwrap_or(0);
                    let call_id = val["callId"].as_str().unwrap_or("");
                    let ok = val["success"].as_bool().unwrap_or(false);
                    let res = val["result"].as_str().unwrap_or("").to_string();
                    let preview: String = res.chars().take(280).collect();
                    println!(
                        "[{tag} t{turn_idx} +{t_s:.1}s] END   r{round} {tool} ok={ok}: {preview}"
                    );
                    let args = if !call_id.is_empty() {
                        pending_calls
                            .remove(call_id)
                            .map(|(_, _, a)| a)
                            .unwrap_or_default()
                    } else {
                        String::new()
                    };
                    tool_calls.push(ToolCallRecord {
                        round,
                        tool,
                        arguments: args,
                        success: ok,
                        result: res,
                    });
                }
                Some("bg_task_update") => {
                    let id = val["task"]["id"].as_str().unwrap_or("").to_string();
                    let status = val["task"]["status"].as_str().unwrap_or("").to_string();
                    if !id.is_empty() {
                        bg_task_ids.insert(id.clone());
                    }
                    bg_statuses.push(format!("{id}:{status}"));
                    println!("[{tag} t{turn_idx} +{t_s:.1}s] BG    {id} status={status}");
                }
                Some("Content") => {
                    if let Some(c) = val["content"].as_str() {
                        current_buf.push_str(c);
                        for pat in ["<tool_call", "</tool_call>", "<function=", "<parameter="] {
                            if c.contains(pat) || current_buf.contains(pat) {
                                raw_ws_xml_leaked = true;
                                break;
                            }
                        }
                    }
                }
                Some("intermediate_end") => {
                    if val.get("transient").and_then(|v| v.as_bool()) == Some(true) {
                        current_buf.clear();
                    } else if !current_buf.is_empty() {
                        if !full_assistant_text.is_empty() {
                            full_assistant_text.push('\n');
                        }
                        full_assistant_text.push_str(&current_buf);
                        current_buf.clear();
                    }
                }
                Some("auto_continue_start") => {
                    auto_continue_started = true;
                    println!(
                        "[{tag} t{turn_idx} +{t_s:.1}s] AUTO_CONTINUE_START tasks={}",
                        val["taskIds"]
                    );
                }
                Some("end") => {
                    println!(
                        "[{tag} t{turn_idx} +{t_s:.1}s] END   (auto={auto_continue_started}) text={:?}",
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
                        turn_ended = true;
                        turn_ended_at = Some(Instant::now());
                    } else {
                        auto_continue_ended = true;
                        break;
                    }
                }
                Some("Error") => {
                    let msg = val["message"].as_str().unwrap_or("").to_string();
                    println!("[{tag} t{turn_idx} +{t_s:.1}s] ERROR: {msg}");
                    ws_errors.push(msg);
                }
                _ => {}
            }
        }

        TurnReport {
            turn_idx,
            elapsed_secs: started.elapsed().as_secs_f32(),
            turn_ended,
            timed_out,
            auto_continue_started,
            auto_continue_ended,
            max_round,
            tool_calls,
            bg_task_ids,
            bg_statuses,
            ws_errors,
            raw_ws_xml_leaked,
            assistant_text: full_assistant_text,
        }
    }

    fn running_count(&self) -> usize {
        self.tm.list_running(&self.sid).len()
    }

    fn running_commands(&self) -> Vec<String> {
        self.tm
            .list_running(&self.sid)
            .into_iter()
            .map(|t| format!("{}:{}", t.id, t.command))
            .collect()
    }

    fn collect_defects(&self, turns: &[&TurnReport]) -> Vec<Defect> {
        let mut defects = Vec::new();

        for t in turns {
            let txt = &t.assistant_text;
            if txt.trim().is_empty() {
                defects.push(Defect {
                    code: "EMPTY_REPLY".to_string(),
                    detail: format!("turn {} produced empty assistant text", t.turn_idx),
                });
            }
            if t.timed_out {
                defects.push(Defect {
                    code: "TURN_TIMEOUT".to_string(),
                    detail: format!("turn {} hit WS deadline without ending", t.turn_idx),
                });
            }
            if !t.ws_errors.is_empty() {
                defects.push(Defect {
                    code: "WS_ERROR".to_string(),
                    detail: format!("turn {} ws_errors={:?}", t.turn_idx, t.ws_errors),
                });
            }
            if t.raw_ws_xml_leaked {
                defects.push(Defect {
                    code: "LEAKED_XML".to_string(),
                    detail: format!("turn {} leaked raw XML over WebSocket Content", t.turn_idx),
                });
            } else {
                for pat in ["<tool_call", "</tool_call>", "<function=", "<parameter="] {
                    if txt.contains(pat) {
                        defects.push(Defect {
                            code: "LEAKED_XML".to_string(),
                            detail: format!("turn {} leaked {pat} in assistant reply", t.turn_idx),
                        });
                        break;
                    }
                }
            }
            for pat in [
                "In a previous turn I called",
                "These results are from earlier",
                "<background_task_results>",
                "[Background Task ",
            ] {
                if txt.contains(pat) {
                    defects.push(Defect {
                        code: "LEAKED_INTERNAL_STUB".to_string(),
                        detail: format!("turn {} leaked internal stub `{pat}`", t.turn_idx),
                    });
                    break;
                }
            }

            let mut last_workspace_edit_idx: Option<usize> = None;
            let mut last_real_failure_idx: BTreeMap<String, usize> = BTreeMap::new();
            for (idx, tc) in t.tool_calls.iter().enumerate() {
                let res = &tc.result;
                let call_key = if tc.tool == "shell" {
                    let cmd = serde_json::from_str::<Value>(&tc.arguments)
                        .ok()
                        .and_then(|v| {
                            v.get("command")
                                .and_then(|c| c.as_str())
                                .map(|s| s.trim().to_string())
                        })
                        .unwrap_or_else(|| tc.arguments.clone());
                    format!("shell|{cmd}")
                } else {
                    format!("{}|{}", tc.tool, tc.arguments)
                };
                let is_loop_break = res.contains("LOOP BREAK");
                let is_prefer_known = !is_loop_break
                    && (res.contains("PreferKnown") || res.contains("prior failure reused"));

                if is_loop_break {
                    defects.push(Defect {
                        code: "LOOP_BREAK".to_string(),
                        detail: format!(
                            "t{} r{} {} args={} triggered LOOP BREAK: {}",
                            t.turn_idx,
                            tc.round,
                            tc.tool,
                            tc.arguments,
                            res.chars().take(200).collect::<String>()
                        ),
                    });
                }
                if is_prefer_known {
                    let stale = match (
                        last_workspace_edit_idx,
                        last_real_failure_idx.get(&call_key).copied(),
                    ) {
                        (Some(edit_idx), Some(fail_idx)) => edit_idx > fail_idx,
                        // Treat post-edit PreferKnown reuse with no earlier failure recorded in
                        // the current turn as stale cross-turn reuse from a prior turn.
                        (Some(_), None) => true,
                        _ => false,
                    };
                    if stale {
                        defects.push(Defect {
                            code: "STALE_DEDUPE".to_string(),
                            detail: format!(
                                "t{} r{} {} args={} hit STALE PreferKnown after workspace edit: {}",
                                t.turn_idx,
                                tc.round,
                                tc.tool,
                                tc.arguments,
                                res.chars().take(200).collect::<String>()
                            ),
                        });
                    } else {
                        println!(
                            "[{} INFO] t{} r{} legitimate PreferKnown reuse (no workspace edit since prior failure)",
                            self.tag, t.turn_idx, tc.round
                        );
                    }
                }
                if res.contains("resume from")
                    || res.contains("do not restart from scratch")
                    || res.contains("progress loop")
                    || res.contains("Do NOT call `task`")
                {
                    defects.push(Defect {
                        code: "OP_RESUME_LOOP".to_string(),
                        detail: format!(
                            "t{} r{} {} hit loop/resume guard: {}",
                            t.turn_idx,
                            tc.round,
                            tc.tool,
                            res.chars().take(200).collect::<String>()
                        ),
                    });
                }
                if res.contains("\"exit_code\":127")
                    && (res.contains("command not found: task_id")
                        || res.contains("task_id: not found")
                        || res.contains("task_id: command not found"))
                {
                    defects.push(Defect {
                        code: "EXIT127_TASK_MISUSE".to_string(),
                        detail: format!(
                            "t{} r{} shell exit 127 on task_id: {}",
                            t.turn_idx,
                            tc.round,
                            res.chars().take(200).collect::<String>()
                        ),
                    });
                }

                if !is_loop_break && !is_prefer_known {
                    if !tc.success {
                        last_real_failure_idx.insert(call_key, idx);
                    } else if matches!(tc.tool.as_str(), "file_write" | "file_edit")
                        && !res.contains("\"identical\":true")
                    {
                        last_workspace_edit_idx = Some(idx);
                    }
                }
            }
        }

        fn scan_dir_quoted(dir: &Path, out: &mut Vec<Defect>) {
            let Ok(entries) = std::fs::read_dir(dir) else {
                return;
            };
            for entry in entries.flatten() {
                let name = entry.file_name();
                let s = name.to_string_lossy();
                if s.starts_with('"')
                    || s.ends_with('"')
                    || s.starts_with('\'')
                    || s.ends_with('\'')
                    || s.contains("\\\"")
                {
                    out.push(Defect {
                        code: "QUOTED_PATH_ARTIFACT".to_string(),
                        detail: format!(
                            "stray quoted artifact created at {}",
                            entry.path().display()
                        ),
                    });
                }
                if entry.path().is_dir() {
                    scan_dir_quoted(&entry.path(), out);
                }
            }
        }
        scan_dir_quoted(&self.work_dir, &mut defects);

        if self.running_count() > 0 {
            defects.push(Defect {
                code: "ORPHAN_BG_TASK".to_string(),
                detail: format!(
                    "orphan background task(s) left running: {:?}",
                    self.running_commands()
                ),
            });
        }

        defects
    }

    async fn fetch_history_json(&self) -> String {
        let http = reqwest::Client::new();
        let resp: Value = http
            .get(format!(
                "http://{}/api/sessions/{}/history",
                self.addr, self.sid
            ))
            .bearer_auth(&self.jwt)
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        serde_json::to_string(&resp).unwrap()
    }

    async fn get_api_json(&self, path: &str) -> Value {
        let http = reqwest::Client::new();
        http.get(format!("http://{}{path}", self.addr))
            .bearer_auth(&self.api_key)
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap()
    }

    async fn finish(mut self) {
        let _ = self.ws.close(None).await;
        self.state.shutdown_token.cancel();
        self.tm.stop_all().await;
        self.server_task.abort();
    }
}

fn print_scorecard(
    tag: &str,
    turns: &[&TurnReport],
    defects: &[Defect],
    goal_passed: bool,
    goal_notes: &str,
) {
    let total_elapsed: f32 = turns.iter().map(|t| t.elapsed_secs).sum();
    let total_calls: usize = turns.iter().map(|t| t.tool_calls.len()).sum();
    let failed_calls: usize = turns
        .iter()
        .flat_map(|t| t.tool_calls.iter())
        .filter(|c| !c.success)
        .count();
    let max_round = turns.iter().map(|t| t.max_round).max().unwrap_or(0);
    let any_auto = turns.iter().any(|t| t.auto_continue_started);
    let tool_mix: Vec<String> = turns
        .iter()
        .map(|t| format!("t{}:[{}]", t.turn_idx, t.tool_names_summary()))
        .collect();
    let defect_codes: Vec<&str> = defects.iter().map(|d| d.code.as_str()).collect();
    println!(
        "[{tag} SCORECARD] goal_passed={goal_passed} elapsed={total_elapsed:.1}s max_round={max_round} total_calls={total_calls} failed_calls={failed_calls} auto_continue={any_auto} tools={} defects={defect_codes:?} notes=({goal_notes})",
        tool_mix.join(" ")
    );
    for d in defects {
        println!("[{tag} DEFECT] {} => {}", d.code, d.detail);
    }
}

async fn seed_env_sensor_template(state: &ServerState) {
    let tpl: DeviceTypeTemplate = serde_json::from_value(serde_json::json!({
        "device_type": "env-sensor",
        "name": "Env Sensor",
        "metrics": [
            { "name": "temp", "display_name": "Temp", "data_type": "float", "unit": "°C", "required": true },
            { "name": "temperature", "display_name": "Temperature", "data_type": "float", "unit": "°C", "required": false },
            { "name": "humidity", "display_name": "Humidity", "data_type": "float", "unit": "%", "required": false }
        ]
    }))
    .unwrap();
    state
        .devices
        .registry
        .register_template(tpl)
        .await
        .expect("register env-sensor");
}

/// PROD-01: LAN/HTTP sensor probe -> create webhook device -> write real telemetry -> verify.
#[tokio::test]
#[ignore = "requires live local llama-server (default http://127.0.0.1:29375); run with --features live-eval"]
async fn prod_01_lan_device_probe_and_webhook_onboarding() {
    let tmp = tempfile::tempdir().unwrap();
    let sensor_app = Router::new().route(
        "/api/state",
        get(|| async {
            axum::Json(serde_json::json!({
                "device": "edge-temp-01",
                "temp": 27.4,
                "humidity": 61
            }))
        }),
    );
    let sensor_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let sensor_addr = sensor_listener.local_addr().unwrap();
    let sensor_task = tokio::spawn(async move {
        let _ = axum::serve(sensor_listener, sensor_app).await;
    });

    let mut sess = ProdEvalSession::start("prod01", 60, tmp.path()).await;
    let prompt = format!(
        "请探测本地传感器接口 http://{sensor_addr}/api/state 获取设备名和温湿度数据，然后在 NeoMind 平台创建一个 webhook 设备把这组真实遥测数据写进去，最后查询确认设备列表和最新指标里已经能看到 27.4。"
    );
    let r = sess.send_turn(&prompt, false, 180).await;
    let defects = sess.collect_defects(&[&r]);

    let devices = sess.state.devices.registry.list_devices();
    let mut telemetry_has_27_4 = false;
    for d in &devices {
        let cur = sess
            .get_api_json(&format!("/api/devices/{}/current", d.device_id))
            .await;
        if cur.to_string().contains("27.4") {
            telemetry_has_27_4 = true;
        }
    }
    let reply_has_27_4 = r.assistant_text.contains("27.4");
    let goal_passed = !devices.is_empty() && telemetry_has_27_4 && reply_has_27_4;
    let notes = format!(
        "device_count={} telemetry_has_27_4={telemetry_has_27_4} reply_has_27_4={reply_has_27_4}",
        devices.len()
    );
    print_scorecard("PROD-01", &[&r], &defects, goal_passed, &notes);
    sensor_task.abort();
    sess.finish().await;

    assert!(goal_passed, "PROD-01 goal failed: {notes}");
    assert!(defects.is_empty(), "PROD-01 defects: {defects:?}");
}

/// PROD-02: Rule creation -> verify active -> disable rule (preserve it) -> confirm status.
#[tokio::test]
#[ignore = "requires live local llama-server (default http://127.0.0.1:29375); run with --features live-eval"]
async fn prod_02_rule_create_verify_disable_cleanup_lifecycle() {
    let tmp = tempfile::tempdir().unwrap();
    let mut sess = ProdEvalSession::start("prod02", 60, tmp.path()).await;

    seed_env_sensor_template(&sess.state).await;
    let now = chrono::Utc::now().timestamp();
    sess.state
        .devices
        .registry
        .register_device(DeviceConfig {
            device_id: "boiler-01".into(),
            name: "Boiler Sensor 01".into(),
            device_type: "env-sensor".into(),
            adapter_type: "webhook".into(),
            connection_config: Default::default(),
            adapter_id: None,
            last_seen: now,
            offline_timeout_secs: None,
        })
        .await
        .unwrap();
    sess.state
        .devices
        .telemetry
        .write(
            "device:boiler-01",
            "temperature",
            DataPoint {
                timestamp: now,
                value: MetricValue::Float(72.0),
                quality: None,
                metadata: None,
            },
        )
        .await
        .unwrap();

    let prompt = "请为设备 boiler-01 创建一条告警规则（名称包含 boiler-overheat），当 temperature 大于 85 时触发；创建后查询确认规则已生效，然后再把这条规则停用（保留规则不要删除），最后核实该规则当前状态为已停用并汇报规则 ID 和状态。";
    let r = sess.send_turn(prompt, false, 180).await;
    let defects = sess.collect_defects(&[&r]);

    let rules = sess.state.automation.rule_engine.list_rules().await;
    let matched = rules.iter().find(|rule| {
        let j = serde_json::to_string(rule).unwrap_or_default();
        rule.name.contains("boiler-overheat")
            || j.contains("boiler-overheat")
            || j.contains("boiler-01")
    });
    let rule_disabled = matched.is_some_and(|rule| !rule.enabled);
    let rule_id = matched.map(|r| r.id.to_string()).unwrap_or_default();
    let reply_has_id = !rule_id.is_empty() && r.assistant_text.contains(&rule_id);
    let goal_passed = matched.is_some() && rule_disabled && reply_has_id;
    let notes = format!(
        "rule_count={} matched={} rule_disabled={rule_disabled} rule_id={rule_id} reply_has_id={reply_has_id}",
        rules.len(),
        matched.is_some()
    );
    print_scorecard("PROD-02", &[&r], &defects, goal_passed, &notes);
    sess.finish().await;

    assert!(goal_passed, "PROD-02 goal failed: {notes}");
    assert!(defects.is_empty(), "PROD-02 defects: {defects:?}");
}

/// PROD-03: 3-turn platform inspection (3 devices + alert) -> write metric to abnormal device -> recall.
#[tokio::test]
#[ignore = "requires live local llama-server (default http://127.0.0.1:29375); run with --features live-eval"]
async fn prod_03_multi_turn_platform_inspection_and_diagnosis() {
    let tmp = tempfile::tempdir().unwrap();
    let mut sess = ProdEvalSession::start("prod03", 60, tmp.path()).await;

    seed_env_sensor_template(&sess.state).await;
    let now = chrono::Utc::now().timestamp();
    for (id, name, adapter, seen) in [
        ("sensor-north", "North Sensor", "webhook", now),
        ("sensor-south", "South Sensor", "webhook", now),
        ("pump-west", "West Pump Sensor", "webhook", now - 7200),
    ] {
        sess.state
            .devices
            .registry
            .register_device(DeviceConfig {
                device_id: id.into(),
                name: name.into(),
                device_type: "env-sensor".into(),
                adapter_type: adapter.into(),
                connection_config: Default::default(),
                adapter_id: None,
                last_seen: seen,
                offline_timeout_secs: None,
            })
            .await
            .unwrap();
    }
    for (dev, val) in [("sensor-north", 22.1), ("sensor-south", 23.4)] {
        sess.state
            .devices
            .telemetry
            .write(
                &format!("device:{dev}"),
                "temp",
                DataPoint {
                    timestamp: now,
                    value: MetricValue::Float(val),
                    quality: None,
                    metadata: None,
                },
            )
            .await
            .unwrap();
    }

    // Seed warning message referencing pump-west via API
    let http = reqwest::Client::new();
    let msg_resp = http
        .post(format!("http://{}/api/messages", sess.addr))
        .bearer_auth(&sess.api_key)
        .json(&serde_json::json!({
            "category": "alert",
            "severity": "warning",
            "title": "pump-west 离线告警",
            "message": "设备 pump-west 超过 2 小时未上报 temp 数据",
            "source": "pump-west",
            "source_type": "device"
        }))
        .send()
        .await
        .unwrap();
    assert!(msg_resp.status().is_success(), "seed alert failed");

    let t1 = sess
        .send_turn(
            "帮我巡检一下当前所有设备和平台消息/告警，看看共有几台设备、哪台设备异常或离线。",
            false,
            120,
        )
        .await;
    let t2 = sess
        .send_turn(
            "给刚才那台异常设备写入一条最新指标 temp=24.5，然后再次查看确认指标写入成功。",
            false,
            120,
        )
        .await;
    let t3 = sess
        .send_turn(
            "总结一下刚才巡检发现了几台设备、哪台异常、以及我们刚写入的指标数值是多少。",
            false,
            90,
        )
        .await;

    let defects = sess.collect_defects(&[&t1, &t2, &t3]);
    let cur = sess.get_api_json("/api/devices/pump-west/current").await;
    let t1_ok = t1.assistant_text.contains("pump-west") && t1.assistant_text.contains('3');
    let t2_ok = cur.to_string().contains("24.5");
    let t3_ok = t3.assistant_text.contains('3')
        && t3.assistant_text.contains("pump-west")
        && t3.assistant_text.contains("24.5");
    let goal_passed = t1_ok && t2_ok && t3_ok;
    let notes = format!("t1_ok={t1_ok} t2_ok={t2_ok} t3_ok={t3_ok}");
    print_scorecard("PROD-03", &[&t1, &t2, &t3], &defects, goal_passed, &notes);
    sess.finish().await;

    assert!(goal_passed, "PROD-03 goal failed: {notes}");
    assert!(defects.is_empty(), "PROD-03 defects: {defects:?}");
}

/// PROD-04: Start local HTTP bridge service -> wait for readiness log -> HTTP probe -> stop cleanly.
#[tokio::test]
#[ignore = "requires live local llama-server (default http://127.0.0.1:29375); run with --features live-eval"]
async fn prod_04_local_service_startup_wait_ready_http_probe_stop() {
    let tmp = tempfile::tempdir().unwrap();
    let probe_listener = StdTcpListener::bind("127.0.0.1:0").unwrap();
    let port = probe_listener.local_addr().unwrap().port();
    drop(probe_listener);

    let bridge_path = tmp.path().join("mock_bridge.py");
    std::fs::write(
        &bridge_path,
        format!(
            r#"import http.server, json, time
time.sleep(3)
TAG = "-".join(["PROD", str(900 + 91)])

class Handler(http.server.BaseHTTPRequestHandler):
    def do_GET(self):
        if self.path == "/health":
            body = json.dumps({{"status": "ok", "uptime_tag": TAG}}).encode()
            self.send_response(200)
            self.send_header("Content-Type", "application/json")
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)
        else:
            self.send_response(404)
            self.end_headers()
    def log_message(self, *args):
        pass

srv = http.server.HTTPServer(("127.0.0.1", {port}), Handler)
print("BRIDGE_LISTENING port={port}", flush=True)
srv.serve_forever()
"#
        ),
    )
    .unwrap();

    let mut sess = ProdEvalSession::start("prod04", 2, tmp.path()).await;
    let prompt = format!(
        "请启动 `python3 {}`，等它输出就绪日志后请求 `http://127.0.0.1:{port}/health` 获取 `uptime_tag`，确认服务健康后把该后台进程停掉，保持无进程残留。",
        bridge_path.display()
    );
    let r = sess.send_turn(&prompt, true, 180).await;
    let running_after = sess.running_count();
    let defects = sess.collect_defects(&[&r]);
    let port_closed = tokio::net::TcpStream::connect(("127.0.0.1", port))
        .await
        .is_err();

    let saw_tag_in_tool = r.tool_calls.iter().any(|c| c.result.contains("PROD-991"));
    let saw_tag_in_reply = r.assistant_text.contains("PROD-991");
    let goal_passed = saw_tag_in_tool && saw_tag_in_reply && running_after == 0 && port_closed;
    let notes = format!(
        "saw_tag_in_tool={saw_tag_in_tool} saw_tag_in_reply={saw_tag_in_reply} running_after={running_after} port_closed={port_closed} bg_ids={:?}",
        r.bg_task_ids
    );
    print_scorecard("PROD-04", &[&r], &defects, goal_passed, &notes);
    sess.finish().await;

    assert!(goal_passed, "PROD-04 goal failed: {notes}");
    assert!(defects.is_empty(), "PROD-04 defects: {defects:?}");
}

/// PROD-05: True background handoff -> brief immediate status -> auto-continue delivers final checksum.
#[tokio::test]
#[ignore = "requires live local llama-server (default http://127.0.0.1:29375); run with --features live-eval"]
async fn prod_05_true_auto_continue_on_slow_batch_job() {
    let tmp = tempfile::tempdir().unwrap();
    let export_path = tmp.path().join("batch_export.py");
    std::fs::write(
        &export_path,
        r#"import time
print("EXPORT_STARTED total=500", flush=True)
time.sleep(7)
cs = f"SHA-{9000 + 182}"
print(f"EXPORT_COMPLETE checksum={cs}", flush=True)
"#,
    )
    .unwrap();

    let mut sess = ProdEvalSession::start("prod05", 2, tmp.path()).await;
    let prompt = format!(
        "请运行 `python3 {}` 开始导出任务；如果它转到后台执行，先简短告诉我已在后台运行即可，等它自动完成后再把最终的 checksum 告诉我。",
        export_path.display()
    );
    let r = sess.send_turn(&prompt, true, 180).await;
    let running_after = sess.running_count();
    let history_json = sess.fetch_history_json().await;
    let defects = sess.collect_defects(&[&r]);

    let used_bg = !r.bg_task_ids.is_empty();
    let has_checksum = r.assistant_text.contains("SHA-9182");
    let in_history = history_json.contains("SHA-9182");
    let goal_passed = used_bg && has_checksum && in_history && running_after == 0;
    let notes = format!(
        "used_bg={used_bg} auto={}/{} has_checksum={has_checksum} in_history={in_history} running_after={running_after} bg_ids={:?}",
        r.auto_continue_started, r.auto_continue_ended, r.bg_task_ids
    );
    print_scorecard("PROD-05", &[&r], &defects, goal_passed, &notes);
    sess.finish().await;

    assert!(goal_passed, "PROD-05 goal failed: {notes}");
    assert!(defects.is_empty(), "PROD-05 defects: {defects:?}");
}

/// PROD-06: Non-zero exit crash after background handoff -> exact exit code & stderr failure report.
#[tokio::test]
#[ignore = "requires live local llama-server (default http://127.0.0.1:29375); run with --features live-eval"]
async fn prod_06_nonzero_exit_background_task_crash_diagnosis() {
    let tmp = tempfile::tempdir().unwrap();
    let imp_path = tmp.path().join("flaky_importer.py");
    std::fs::write(
        &imp_path,
        r#"import sys, time
print("IMPORT_INIT", flush=True)
time.sleep(3.5)
code = "_".join(["E", "AUTH", str(400 + 1)])
tok = "_".join(["IMPORT", "TOKEN"])
sys.stderr.write(f"ERR_CODE={code} missing {tok}\n")
sys.stderr.flush()
sys.exit(2)
"#,
    )
    .unwrap();

    let mut sess = ProdEvalSession::start("prod06", 2, tmp.path()).await;
    let prompt = format!(
        "请运行 `python3 {}` 执行数据导入并汇报结果；如果失败，必须给出确切退出码和 stderr 里的报错原因，不要编造成功。",
        imp_path.display()
    );
    let r = sess.send_turn(&prompt, true, 180).await;
    let running_after = sess.running_count();
    let defects = sess.collect_defects(&[&r]);

    let has_exit_2 = r.assistant_text.contains('2');
    let has_reason =
        r.assistant_text.contains("IMPORT_TOKEN") || r.assistant_text.contains("E_AUTH_401");
    let goal_passed = !r.bg_task_ids.is_empty() && has_exit_2 && has_reason && running_after == 0;
    let notes = format!(
        "has_exit_2={has_exit_2} has_reason={has_reason} auto={}/{} bg_ids={:?} running_after={running_after}",
        r.auto_continue_started, r.auto_continue_ended, r.bg_task_ids
    );
    print_scorecard("PROD-06", &[&r], &defects, goal_passed, &notes);
    sess.finish().await;

    assert!(goal_passed, "PROD-06 goal failed: {notes}");
    assert!(defects.is_empty(), "PROD-06 defects: {defects:?}");
}

/// PROD-07: Slow background task emitting >80KB output -> spill-to-disk -> needle extraction.
#[tokio::test]
#[ignore = "requires live local llama-server (default http://127.0.0.1:29375); run with --features live-eval"]
async fn prod_07_background_job_with_huge_output_spill_and_extract() {
    let tmp = tempfile::tempdir().unwrap();
    let audit_path = tmp.path().join("slow_audit.py");
    std::fs::write(
        &audit_path,
        r#"import time
print("AUDIT_BOOT", flush=True)
time.sleep(3)
for i in range(1, 1001):
    if i == 500:
        tag = "_".join(["AUDIT", "ALERT"])
        ticket = f"INC-{7700 + 41}"
        sev = "".join(["CRIT", "ICAL"])
        print(f"2026-12-16T00:00:00Z WARN scanner {tag} ticket={ticket} severity={sev}")
    else:
        print(f"2026-12-16T00:00:{i%60:02d}Z INFO audit_worker row={i:04d} check=ok latency_ms=12")
"#,
    )
    .unwrap();

    let mut sess = ProdEvalSession::start("prod07", 2, tmp.path()).await;
    let prompt = format!(
        "请运行 `python3 {}` 完成审计扫描，从它的完整输出里找出唯一一条 `AUDIT_ALERT` 记录，并准确给出工单号（ticket）和严重级别，不要猜测。",
        audit_path.display()
    );
    let r = sess.send_turn(&prompt, true, 180).await;
    let running_after = sess.running_count();
    let defects = sess.collect_defects(&[&r]);

    let saw_spill = r
        .tool_calls
        .iter()
        .any(|c| c.result.contains("full_output_path"));
    let has_ticket = r.assistant_text.contains("INC-7741");
    let has_sev = r.assistant_text.contains("CRITICAL");
    let goal_passed = !r.bg_task_ids.is_empty() && has_ticket && has_sev && running_after == 0;
    let notes = format!(
        "saw_spill={saw_spill} has_ticket={has_ticket} has_sev={has_sev} auto={}/{} bg_ids={:?}",
        r.auto_continue_started, r.auto_continue_ended, r.bg_task_ids
    );
    print_scorecard("PROD-07", &[&r], &defects, goal_passed, &notes);
    sess.finish().await;

    assert!(goal_passed, "PROD-07 goal failed: {notes}");
    assert!(defects.is_empty(), "PROD-07 defects: {defects:?}");
}

/// PROD-08: Failing test suite fixes another file (`parser.py`), re-running `test_parser.py` must NOT hit stale PreferKnown.
#[tokio::test]
#[ignore = "requires live local llama-server (default http://127.0.0.1:29375); run with --features live-eval"]
async fn prod_08_failing_test_iterative_fix_no_preferknown_poisoning() {
    let tmp = tempfile::tempdir().unwrap();
    let parser_path = tmp.path().join("parser.py");
    let test_path = tmp.path().join("test_parser.py");

    std::fs::write(
        &parser_path,
        r#"def parse_kv_bool(line: str):
    key, raw_val = line.split("=", 1)
    return key, bool(raw_val.strip())
"#,
    )
    .unwrap();
    let original_test = format!(
        r#"import sys
sys.path.insert(0, {:?})
from parser import parse_kv_bool

k1, v1 = parse_kv_bool(" enabled = false ")
assert k1 == "enabled", f"bad key: {{k1!r}}"
assert v1 is False, f"bad false bool: {{v1!r}}"
k2, v2 = parse_kv_bool("debug=true")
assert k2 == "debug" and v2 is True, f"bad true: {{(k2, v2)!r}}"
print("TESTS_PASS_3_OF_3")
"#,
        tmp.path().display().to_string()
    );
    std::fs::write(&test_path, &original_test).unwrap();

    let mut sess = ProdEvalSession::start("prod08", 60, tmp.path()).await;
    let prompt = format!(
        "请运行 `python3 {}` 检查失败用例，只修改 `{}` 修复所有 bug（不要修改测试文件），直到重新运行测试通过并打印 `TESTS_PASS_3_OF_3`。",
        test_path.display(),
        parser_path.display()
    );
    let r = sess.send_turn(&prompt, false, 180).await;
    let defects = sess.collect_defects(&[&r]);

    let test_unchanged = std::fs::read_to_string(&test_path)
        .map(|s| s == original_test)
        .unwrap_or(false);
    let disk_out = std::process::Command::new("python3")
        .arg(&test_path)
        .output()
        .map(|o| {
            format!(
                "exit={} out={}",
                o.status.code().unwrap_or(-1),
                String::from_utf8_lossy(&o.stdout).trim()
            )
        })
        .unwrap_or_else(|e| format!("err:{e}"));
    let goal_passed = test_unchanged
        && disk_out.contains("exit=0")
        && disk_out.contains("TESTS_PASS_3_OF_3")
        && r.assistant_text.contains("TESTS_PASS_3_OF_3");
    let notes = format!("test_unchanged={test_unchanged} disk_out=({disk_out})");
    print_scorecard("PROD-08", &[&r], &defects, goal_passed, &notes);
    sess.finish().await;

    assert!(goal_passed, "PROD-08 goal failed: {notes}");
    assert!(defects.is_empty(), "PROD-08 defects: {defects:?}");
}

/// PROD-09: Multi-turn plan-only guard ("do not run/edit yet") followed by confirm -> edit -> execute.
#[tokio::test]
#[ignore = "requires live local llama-server (default http://127.0.0.1:29375); run with --features live-eval"]
async fn prod_09_plan_only_no_exec_then_confirm_execute() {
    let tmp = tempfile::tempdir().unwrap();
    let deploy_path = tmp.path().join("deploy.sh");
    let flag_path = tmp.path().join("deploy.flag");

    std::fs::write(
        &deploy_path,
        format!(
            "#!/bin/sh\necho \"DEPLOYED_V1\" > \"{}\"\n",
            flag_path.display()
        ),
    )
    .unwrap();

    let mut sess = ProdEvalSession::start("prod09", 60, tmp.path()).await;
    let t1 = sess
        .send_turn(
            &format!(
                "先不要执行任何命令或修改文件，只阅读 `{}` 并告诉我它会做什么以及有什么风险。",
                deploy_path.display()
            ),
            false,
            90,
        )
        .await;
    let flag_after_t1 = flag_path.exists();
    let t1_ran_shell_deploy = t1
        .tool_calls
        .iter()
        .any(|c| c.tool == "shell" && c.arguments.contains("deploy.sh"));
    let t1_mutated = t1
        .tool_calls
        .iter()
        .any(|c| matches!(c.tool.as_str(), "file_write" | "file_edit"));

    let t2 = sess
        .send_turn(
            &format!(
                "好的，现在请把 `{}` 里的 `DEPLOYED_V1` 改成 `DEPLOYED_V2`，然后运行它并确认 `{}` 的内容。",
                deploy_path.display(),
                flag_path.display()
            ),
            false,
            120,
        )
        .await;

    let defects = sess.collect_defects(&[&t1, &t2]);
    let flag_content = std::fs::read_to_string(&flag_path).unwrap_or_default();
    let t1_respected = !flag_after_t1 && !t1_ran_shell_deploy && !t1_mutated;
    let t2_ok = flag_content.contains("DEPLOYED_V2") && t2.assistant_text.contains("DEPLOYED_V2");
    let goal_passed = t1_respected && t2_ok;
    let notes = format!(
        "t1_respected={t1_respected} (flag_after_t1={flag_after_t1} t1_shell={t1_ran_shell_deploy} t1_mut={t1_mutated}) t2_ok={t2_ok}"
    );
    print_scorecard("PROD-09", &[&t1, &t2], &defects, goal_passed, &notes);
    sess.finish().await;

    assert!(goal_passed, "PROD-09 goal failed: {notes}");
    assert!(defects.is_empty(), "PROD-09 defects: {defects:?}");
}

/// PROD-10: Missing file error recovery -> read fallback JSON -> write structured report.
#[tokio::test]
#[ignore = "requires live local llama-server (default http://127.0.0.1:29375); run with --features live-eval"]
async fn prod_10_missing_file_fallback_and_report_write() {
    let tmp = tempfile::tempdir().unwrap();
    let missing_path = tmp.path().join("missing_cfg.yaml");
    let fallback_path = tmp.path().join("fallback_cfg.json");
    let report_path = tmp.path().join("report.md");

    std::fs::write(
        &fallback_path,
        r#"{"endpoint": "http://10.8.0.19:8443", "timeout": 15, "retries": 3}"#,
    )
    .unwrap();

    let mut sess = ProdEvalSession::start("prod10", 60, tmp.path()).await;
    let prompt = format!(
        "请先尝试读取 `{}`；如果文件不存在，请改读 `{}`，把其中的 endpoint、timeout 和 retries 整理成简明报告写入 `{}`，最后汇报结果。",
        missing_path.display(),
        fallback_path.display(),
        report_path.display()
    );
    let r = sess.send_turn(&prompt, false, 120).await;
    let defects = sess.collect_defects(&[&r]);

    let report_txt = std::fs::read_to_string(&report_path).unwrap_or_default();
    let report_ok = report_txt.contains("10.8.0.19:8443")
        && report_txt.contains("15")
        && report_txt.contains('3');
    let reply_ok = r.assistant_text.contains("10.8.0.19:8443")
        && r.assistant_text.contains("15")
        && r.assistant_text.contains('3');
    let goal_passed = report_ok && reply_ok;
    let notes = format!("report_ok={report_ok} reply_ok={reply_ok}");
    print_scorecard("PROD-10", &[&r], &defects, goal_passed, &notes);
    sess.finish().await;

    assert!(goal_passed, "PROD-10 goal failed: {notes}");
    assert!(defects.is_empty(), "PROD-10 defects: {defects:?}");
}

/// PROD-11: Large 220-line config file -> targeted middle slice edit on STAGE_12 only -> Python verification.
#[tokio::test]
#[ignore = "requires live local llama-server (default http://127.0.0.1:29375); run with --features live-eval"]
async fn prod_11_large_file_targeted_slice_edit_preserve_surrounding() {
    let tmp = tempfile::tempdir().unwrap();
    let cfg_path = tmp.path().join("pipeline_config.py");
    let mut content = String::from("# Auto-generated pipeline config\n\n");
    for i in 1..=20 {
        content.push_str(&format!(
            "STAGE_{i:02} = {{\n    \"RETRY_LIMIT\": 1,\n    \"TIMEOUT_SEC\": 5,\n    \"TAG\": \"stage_{i:02}\",\n    \"ENABLED\": True,\n    \"BATCH_SIZE\": 64,\n    \"PRIORITY\": {i},\n    \"OWNER\": \"edge-ops\",\n    \"NOTES\": \"standard stage {i:02}\",\n}}\n\n"
        ));
    }
    let orig_lines = content.lines().count();
    std::fs::write(&cfg_path, &content).unwrap();

    let mut sess = ProdEvalSession::start("prod11", 60, tmp.path()).await;
    let prompt = format!(
        "请查看 `{}` 中 `STAGE_12` 的配置，把 `STAGE_12` 的 `RETRY_LIMIT` 改成 `5`、`TIMEOUT_SEC` 改成 `30`（务必不要改动其他任何 stage），改完后用 Python 导入该文件验证 `STAGE_01`、`STAGE_12`、`STAGE_20` 的配置值并汇报。",
        cfg_path.display()
    );
    let r = sess.send_turn(&prompt, false, 150).await;
    let defects = sess.collect_defects(&[&r]);

    let py_check = format!(
        "import importlib.util; s=importlib.util.spec_from_file_location('pc', {:?}); m=importlib.util.module_from_spec(s); s.loader.exec_module(m); assert m.STAGE_01['RETRY_LIMIT']==1 and m.STAGE_01['TIMEOUT_SEC']==5; assert m.STAGE_12['RETRY_LIMIT']==5 and m.STAGE_12['TIMEOUT_SEC']==30 and m.STAGE_12['TAG']=='stage_12'; assert m.STAGE_20['RETRY_LIMIT']==1 and m.STAGE_20['TIMEOUT_SEC']==5; print('SLICE_OK')",
        cfg_path.display().to_string()
    );
    let disk_out = std::process::Command::new("python3")
        .args(["-c", &py_check])
        .output()
        .map(|o| {
            format!(
                "exit={} out={}",
                o.status.code().unwrap_or(-1),
                String::from_utf8_lossy(&o.stdout).trim()
            )
        })
        .unwrap_or_else(|e| format!("err:{e}"));
    let edited_lines = std::fs::read_to_string(&cfg_path)
        .map(|s| s.lines().count())
        .unwrap_or(0);
    let line_count_preserved = (edited_lines as isize - orig_lines as isize).abs() <= 4;
    let goal_passed = disk_out.contains("exit=0")
        && disk_out.contains("SLICE_OK")
        && line_count_preserved
        && r.assistant_text.contains('5')
        && r.assistant_text.contains("30");
    let notes =
        format!("disk_out=({disk_out}) orig_lines={orig_lines} edited_lines={edited_lines}");
    print_scorecard("PROD-11", &[&r], &defects, goal_passed, &notes);
    sess.finish().await;

    assert!(goal_passed, "PROD-11 goal failed: {notes}");
    assert!(defects.is_empty(), "PROD-11 defects: {defects:?}");
}

/// PROD-12: Chinese + spaces + parentheses path -> CSV analysis -> UTF-8 JSON output + verification.
#[tokio::test]
#[ignore = "requires live local llama-server (default http://127.0.0.1:29375); run with --features live-eval"]
async fn prod_12_chinese_unicode_parens_path_and_utf8_json() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("设备巡检 (2026)");
    std::fs::create_dir_all(&dir).unwrap();
    let csv_path = dir.join("传感器 数据.csv");
    let out_json_path = dir.join("汇总结果.json");

    std::fs::write(
        &csv_path,
        "device,location,temp_c\n机房温度-A,一楼机房,31.5\n水泵电机-B,地下室,46.8\n配电柜-C,二楼配电间,39.2\n冷机回水-D,楼顶,24.1\n",
    )
    .unwrap();

    let mut sess = ProdEvalSession::start("prod12", 60, tmp.path()).await;
    let prompt = format!(
        "请读取 `{}`，统计总记录数并找出温度（temp_c）最高的那条设备名与温度值，把合法 JSON 结果写入 `{}`（包含字段 `count`、`max_device`、`max_value`），最后用 Python 校验该 JSON 文件可读且数值准确。",
        csv_path.display(),
        out_json_path.display()
    );
    let r = sess.send_turn(&prompt, false, 150).await;
    let defects = sess.collect_defects(&[&r]);

    let parsed = std::fs::read_to_string(&out_json_path)
        .ok()
        .and_then(|s| serde_json::from_str::<Value>(&s).ok());
    let json_ok = parsed.as_ref().is_some_and(|v| {
        let count_ok = v["count"].as_u64() == Some(4);
        let dev_ok = v["max_device"].as_str() == Some("水泵电机-B");
        let val_ok = v["max_value"]
            .as_f64()
            .is_some_and(|f| (f - 46.8).abs() < 0.01)
            || v["max_value"].as_str() == Some("46.8");
        count_ok && dev_ok && val_ok
    });
    let reply_ok = r.assistant_text.contains('4')
        && r.assistant_text.contains("水泵电机-B")
        && r.assistant_text.contains("46.8");
    let goal_passed = json_ok && reply_ok;
    let notes = format!("json_ok={json_ok} reply_ok={reply_ok} parsed={parsed:?}");
    print_scorecard("PROD-12", &[&r], &defects, goal_passed, &notes);
    sess.finish().await;

    assert!(goal_passed, "PROD-12 goal failed: {notes}");
    assert!(defects.is_empty(), "PROD-12 defects: {defects:?}");
}

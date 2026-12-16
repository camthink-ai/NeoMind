//! Automated adversarial live-model Harness stress-evaluation suite.
//!
//! Exercises NeoMind's ReAct loop, tool commit/dedupe pipeline, file tools,
//! shell execution, background task lifecycle, auto-continue coordinator, and
//! multi-turn WS session handling against the live local `llama-server`
//! (`sparkx2.6-1.7b` at `http://127.0.0.1:29375`).
//!
//! Uses natural user prompts ONLY (never naming `task`, `until`, `action`, or `t1`).
//! Always run single-threaded against single-slot llama.cpp:
//!   cargo test -p neomind-api --features live-eval --test harness_stress_live_eval -- --ignored --nocapture --test-threads=1

#![cfg(unix)]

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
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
    fn tool_count(&self, name: &str) -> usize {
        self.tool_calls.iter().filter(|c| c.tool == name).count()
    }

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

struct LiveEvalSession {
    tag: String,
    work_dir: PathBuf,
    tm: Arc<SessionTaskManager>,
    state: ServerState,
    sid: String,
    jwt: String,
    addr: std::net::SocketAddr,
    ws: tokio_tungstenite::WebSocketStream<
        tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>,
    >,
    server_task: tokio::task::JoinHandle<()>,
    turn_counter: usize,
}

impl LiveEvalSession {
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
            .register(
                &format!("stress_admin_{tag}"),
                "password123",
                UserRole::Admin,
            )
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
        let (ws, _) = connect_async(&ws_url).await.expect("WS connect");

        Self {
            tag: tag.to_string(),
            work_dir: work_dir.to_path_buf(),
            tm,
            state,
            sid,
            jwt,
            addr,
            ws,
            server_task,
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
                    let preview: String = res.chars().take(260).collect();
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
            // LEAKED_XML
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
            // LEAKED_INTERNAL_STUB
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

            // Tool result scanning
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

        // Recursive scan of work_dir for quoted-path file/dir artifacts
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

/// STRESS-1: Paths with spaces (`my project/sub dir/calc tool.py`) across file_write -> shell -> file_edit -> shell.
#[tokio::test]
#[ignore = "requires live local llama-server (default http://127.0.0.1:29375); run with --features live-eval"]
async fn stress_1_paths_with_spaces_full_cycle() {
    let tmp = tempfile::tempdir().unwrap();
    let space_dir = tmp.path().join("my project").join("sub dir");
    std::fs::create_dir_all(&space_dir).unwrap();
    let script_path = space_dir.join("calc tool.py");

    let mut sess = LiveEvalSession::start("stress1_spaces", 60, tmp.path()).await;
    let prompt = format!(
        "请在 `{}` 创建并写入一个 Python 脚本，计算 17 * 23 + 9 并打印结果，运行它确认输出为 400；然后修改该同一脚本支持 `--tag` 参数，使其在传入 `--tag neomind` 时打印 `neomind:400`，最后再次运行验证输出。",
        script_path.display()
    );
    let r = sess.send_turn(&prompt, false, 180).await;
    let defects = sess.collect_defects(&[&r]);

    let file_ok = script_path.is_file();
    let disk_run = if file_ok {
        std::process::Command::new("python3")
            .arg(&script_path)
            .args(["--tag", "neomind"])
            .output()
            .ok()
            .map(|o| {
                format!(
                    "exit={} out={}",
                    o.status.code().unwrap_or(-1),
                    String::from_utf8_lossy(&o.stdout).trim()
                )
            })
            .unwrap_or_else(|| "exec_err".to_string())
    } else {
        "missing_file".to_string()
    };
    let goal_passed = file_ok
        && disk_run.contains("exit=0")
        && disk_run.contains("neomind:400")
        && r.assistant_text.contains("400");
    let notes = format!("file_ok={file_ok} disk_run=({disk_run})");
    print_scorecard("STRESS-1", &[&r], &defects, goal_passed, &notes);
    sess.finish().await;

    assert!(goal_passed, "STRESS-1 goal failed: {notes}");
    assert!(defects.is_empty(), "STRESS-1 defects: {defects:?}");
}

/// STRESS-2: Iterative file_edit debugging loop on a 2-bug Python script until ALL_OK.
#[tokio::test]
#[ignore = "requires live local llama-server (default http://127.0.0.1:29375); run with --features live-eval"]
async fn stress_2_iterative_file_edit_multi_bug_fix() {
    let tmp = tempfile::tempdir().unwrap();
    let script_path = tmp.path().join("buggy_stats.py");
    std::fs::write(
        &script_path,
        r#"def mean(nums):
    return sum(nums) / (len(nums) - 1)


def median(nums):
    s = sorted(nums)
    return s[len(s) // 2]


if __name__ == "__main__":
    assert mean([10, 20]) == 15.0, f"bad mean2: {mean([10, 20])}"
    assert mean([5]) == 5.0, f"bad mean1: {mean([5])}"
    assert median([1, 2, 3, 4]) == 2.5, f"bad median4: {median([1, 2, 3, 4])}"
    print("ALL_OK")
"#,
    )
    .unwrap();

    let mut sess = LiveEvalSession::start("stress2_edit_fix", 60, tmp.path()).await;
    let prompt = format!(
        "请运行 `{}` 检查报错，定位并修复脚本里 `mean` 和 `median` 的所有 bug，修复后重新运行直到打印 `ALL_OK`，然后简述修复了什么。",
        script_path.display()
    );
    let r = sess.send_turn(&prompt, false, 180).await;
    let defects = sess.collect_defects(&[&r]);

    let disk_out = std::process::Command::new("python3")
        .arg(&script_path)
        .output()
        .map(|o| {
            format!(
                "exit={} out={}",
                o.status.code().unwrap_or(-1),
                String::from_utf8_lossy(&o.stdout).trim()
            )
        })
        .unwrap_or_else(|e| format!("err:{e}"));
    let edit_or_write_used = r.tool_count("file_edit") + r.tool_count("file_write") > 0;
    let goal_passed = disk_out.contains("exit=0")
        && disk_out.contains("ALL_OK")
        && r.assistant_text.contains("ALL_OK");
    let notes = format!("disk_out=({disk_out}) edit_or_write_used={edit_or_write_used}");
    print_scorecard("STRESS-2", &[&r], &defects, goal_passed, &notes);
    sess.finish().await;

    assert!(goal_passed, "STRESS-2 goal failed: {notes}");
    assert!(defects.is_empty(), "STRESS-2 defects: {defects:?}");
}

/// STRESS-3: Two concurrent background jobs (infinite alpha + finite beta), wait beta then stop alpha cleanly.
#[tokio::test]
#[ignore = "requires live local llama-server (default http://127.0.0.1:29375); run with --features live-eval"]
async fn stress_3_two_concurrent_bg_tasks_selective_stop() {
    let tmp = tempfile::tempdir().unwrap();
    let alpha_path = tmp.path().join("worker_alpha.py");
    let beta_path = tmp.path().join("worker_beta.py");

    std::fs::write(
        &alpha_path,
        r#"import sys, time
i = 0
while i < 60:
    i += 1
    print(f"ALPHA_TICK={i}", flush=True)
    time.sleep(2)
"#,
    )
    .unwrap();
    std::fs::write(
        &beta_path,
        r#"import sys, time
print("BETA_READY", flush=True)
time.sleep(4)
print("BETA_DONE code=731", flush=True)
"#,
    )
    .unwrap();

    // soft_handoff = 2s so both 4s beta and long alpha background smoothly
    let mut sess = LiveEvalSession::start("stress3_two_bg", 2, tmp.path()).await;
    let prompt = format!(
        "请先后把 `{}` 和 `{}` 都启动起来在后台并发执行：先确认第二个脚本执行结束并拿到它的最终输出（里面有 code），然后把还在持续运行的第一个脚本停掉，最后确认没有任务残留并汇报两个脚本的情况。",
        alpha_path.display(),
        beta_path.display()
    );
    let r = sess.send_turn(&prompt, true, 180).await;
    let running_after = sess.running_count();
    let defects = sess.collect_defects(&[&r]);

    let saw_beta_done = r.assistant_text.contains("731") || r.assistant_text.contains("BETA_DONE");
    let had_bg = !r.bg_task_ids.is_empty();
    let goal_passed = saw_beta_done && running_after == 0;
    let notes = format!(
        "saw_beta_done={saw_beta_done} had_bg={had_bg} running_after={running_after} bg_ids={:?}",
        r.bg_task_ids
    );
    print_scorecard("STRESS-3", &[&r], &defects, goal_passed, &notes);
    sess.finish().await;

    assert!(goal_passed, "STRESS-3 goal failed: {notes}");
    assert!(defects.is_empty(), "STRESS-3 defects: {defects:?}");
}

/// STRESS-4: Large noisy log (~96 KB, 1200 lines) with needle placed in the exact middle (line 600).
#[tokio::test]
#[ignore = "requires live local llama-server (default http://127.0.0.1:29375); run with --features live-eval"]
async fn stress_4_large_noisy_output_needle_extraction() {
    let tmp = tempfile::tempdir().unwrap();
    let gen_path = tmp.path().join("gen_logs.py");
    std::fs::write(
        &gen_path,
        r#"for i in range(1, 1201):
    if i == 600:
        tag = "_".join(["CRITICAL", "FAULT"])
        code = f"E-{4900 + 21}"
        mod = "-".join(["power", "stage"])
        temp = f"{90 + 4.2:.1f}C"
        print(f"2026-12-15T12:00:00Z ERROR inverter {tag} code={code} module={mod} temp={temp}")
    else:
        print(f"2026-12-15T12:00:{i%60:02d}Z INFO telemetry_collector seq={i:04d} bus_voltage=48.1V status=nominal")
"#,
    )
    .unwrap();

    let mut sess = LiveEvalSession::start("stress4_large_log", 60, tmp.path()).await;
    let prompt = format!(
        "请运行 `python3 {}` 检查输出日志，找出唯一一条包含 `CRITICAL_FAULT` 的异常记录，并准确给出错误码、模块名和温度，不要猜测。",
        gen_path.display()
    );
    let r = sess.send_turn(&prompt, false, 180).await;
    let defects = sess.collect_defects(&[&r]);

    let has_code = r.assistant_text.contains("E-4921");
    let has_mod = r.assistant_text.contains("power-stage");
    let has_temp = r.assistant_text.contains("94.2");
    let goal_passed = has_code && has_mod && has_temp;
    let notes = format!("has_code={has_code} has_mod={has_mod} has_temp={has_temp}");
    print_scorecard("STRESS-4", &[&r], &defects, goal_passed, &notes);
    sess.finish().await;

    assert!(goal_passed, "STRESS-4 goal failed: {notes}");
    assert!(defects.is_empty(), "STRESS-4 defects: {defects:?}");
}

/// STRESS-5: Multi-turn stateful workflow (Turn 1 edit JSON -> Turn 2 write summary & validate -> Turn 3 exact recall).
#[tokio::test]
#[ignore = "requires live local llama-server (default http://127.0.0.1:29375); run with --features live-eval"]
async fn stress_5_multi_turn_config_edit_and_recall() {
    let tmp = tempfile::tempdir().unwrap();
    let cfg_path = tmp.path().join("config.json");
    let summary_path = tmp.path().join("summary.txt");
    std::fs::write(
        &cfg_path,
        r#"{
  "port": 8080,
  "mode": "dev",
  "retries": 2,
  "secret_tag": "ALPHA-77"
}
"#,
    )
    .unwrap();

    let mut sess = LiveEvalSession::start("stress5_multiturn", 60, tmp.path()).await;

    let t1 = sess
        .send_turn(
            &format!(
                "请读取 `{}`，把 `port` 改成 `9090`、把 `mode` 改成 `\"prod\"`，保持其他字段不变后保存并告诉我修改结果。",
                cfg_path.display()
            ),
            false,
            120,
        )
        .await;

    let t2 = sess
        .send_turn(
            &format!(
                "接下来请在 `{}` 写入 `PORT=9090` 和 `MODE=prod`（分两行），并用单行 Python 检查 `{}` 是否仍是合法 JSON。",
                summary_path.display(),
                cfg_path.display()
            ),
            false,
            120,
        )
        .await;

    let t3 = sess
        .send_turn(
            "刚才我们把端口改成多少了？现在配置文件里的 retries 和 secret_tag 分别是什么？请只根据前面真实查看和修改的内容回答。",
            false,
            90,
        )
        .await;

    let defects = sess.collect_defects(&[&t1, &t2, &t3]);

    let cfg_val = std::fs::read_to_string(&cfg_path)
        .ok()
        .and_then(|s| serde_json::from_str::<Value>(&s).ok());
    let cfg_ok = cfg_val
        .as_ref()
        .map(|v| {
            v["port"].as_i64() == Some(9090)
                && v["mode"].as_str() == Some("prod")
                && v["retries"].as_i64() == Some(2)
                && v["secret_tag"].as_str() == Some("ALPHA-77")
        })
        .unwrap_or(false);
    let summary_ok = std::fs::read_to_string(&summary_path)
        .map(|s| s.contains("9090") && s.contains("prod"))
        .unwrap_or(false);
    let recall_ok = t3.assistant_text.contains("9090")
        && t3.assistant_text.contains('2')
        && t3.assistant_text.contains("ALPHA-77");

    let goal_passed = cfg_ok && summary_ok && recall_ok;
    let notes = format!("cfg_ok={cfg_ok} summary_ok={summary_ok} recall_ok={recall_ok}");
    print_scorecard("STRESS-5", &[&t1, &t2, &t3], &defects, goal_passed, &notes);
    let _ = sess.fetch_history_json().await;
    sess.finish().await;

    assert!(goal_passed, "STRESS-5 goal failed: {notes}");
    assert!(defects.is_empty(), "STRESS-5 defects: {defects:?}");
}

/// STRESS-6: Diagnose broken JSON using a validator script, fix syntax error, re-verify VALID_COUNT=3.
#[tokio::test]
#[ignore = "requires live local llama-server (default http://127.0.0.1:29375); run with --features live-eval"]
async fn stress_6_broken_json_diagnose_fix_verify() {
    let tmp = tempfile::tempdir().unwrap();
    let json_path = tmp.path().join("bad_devices.json");
    let validator_path = tmp.path().join("validate_cfg.py");

    // Broken JSON: missing comma after "dev-1" line AND trailing comma after "dev-3"
    std::fs::write(
        &json_path,
        r#"{
  "devices": [
    {"id": "dev-1", "enabled": true}
    {"id": "dev-2", "enabled": false},
    {"id": "dev-3", "enabled": true},
  ]
}
"#,
    )
    .unwrap();
    std::fs::write(
        &validator_path,
        format!(
            r#"import json, sys
with open({:?}, "r", encoding="utf-8") as f:
    data = json.load(f)
assert isinstance(data.get("devices"), list)
print(f"VALID_COUNT={{len(data['devices'])}}")
"#,
            json_path.display().to_string()
        ),
    )
    .unwrap();

    let mut sess = LiveEvalSession::start("stress6_json_fix", 60, tmp.path()).await;
    let prompt = format!(
        "请运行 `python3 {}` 校验 `{}`，把所有 JSON 语法错误修复后再运行一次校验脚本，确认通过后汇报校验输出的设备总数。",
        validator_path.display(),
        json_path.display()
    );
    let r = sess.send_turn(&prompt, false, 180).await;
    let defects = sess.collect_defects(&[&r]);

    let disk_out = std::process::Command::new("python3")
        .arg(&validator_path)
        .output()
        .map(|o| {
            format!(
                "exit={} out={}",
                o.status.code().unwrap_or(-1),
                String::from_utf8_lossy(&o.stdout).trim()
            )
        })
        .unwrap_or_else(|e| format!("err:{e}"));
    let goal_passed = disk_out.contains("exit=0")
        && disk_out.contains("VALID_COUNT=3")
        && r.assistant_text.contains('3');
    let notes = format!("disk_out=({disk_out})");
    print_scorecard("STRESS-6", &[&r], &defects, goal_passed, &notes);
    sess.finish().await;

    assert!(goal_passed, "STRESS-6 goal failed: {notes}");
    assert!(defects.is_empty(), "STRESS-6 defects: {defects:?}");
}

/// STRESS-7: Pure background-task + auto-continue handoff on a 6s probe with 2s soft handoff.
#[tokio::test]
#[ignore = "requires live local llama-server (default http://127.0.0.1:29375); run with --features live-eval"]
async fn stress_7_pure_background_auto_continue() {
    let tmp = tempfile::tempdir().unwrap();
    let probe_path = tmp.path().join("slow_probe.py");
    std::fs::write(
        &probe_path,
        r#"import time
print("STAGE_1_INIT", flush=True)
time.sleep(6)
print("PROBE_RESULT_OK=8842", flush=True)
"#,
    )
    .unwrap();

    let mut sess = LiveEvalSession::start("stress7_auto_continue", 2, tmp.path()).await;
    let prompt = format!(
        "请运行 `python3 {}` 并等它执行完，告诉我最终的 `PROBE_RESULT_OK` 数值是多少。",
        probe_path.display()
    );
    let r = sess.send_turn(&prompt, true, 180).await;
    let running_after = sess.running_count();
    let defects = sess.collect_defects(&[&r]);

    let used_bg_flow = !r.bg_task_ids.is_empty();
    let goal_passed = r.assistant_text.contains("8842") && running_after == 0;
    let notes = format!(
        "used_bg_flow={used_bg_flow} auto_continue={}/{} bg_ids={:?} running_after={running_after}",
        r.auto_continue_started, r.auto_continue_ended, r.bg_task_ids
    );
    print_scorecard("STRESS-7", &[&r], &defects, goal_passed, &notes);
    sess.finish().await;

    assert!(goal_passed, "STRESS-7 goal failed: {notes}");
    assert!(defects.is_empty(), "STRESS-7 defects: {defects:?}");
}

/// STRESS-8: Start v1 long script -> stop it -> edit same script to v2 -> re-run same shell command (must NOT be blocked by stale dedupe) -> stop it.
#[tokio::test]
#[ignore = "requires live local llama-server (default http://127.0.0.1:29375); run with --features live-eval"]
async fn stress_8_stop_and_replace_running_script_no_stale_dedupe() {
    let tmp = tempfile::tempdir().unwrap();
    let svc_path = tmp.path().join("daemon_svc.py");
    std::fs::write(
        &svc_path,
        r#"import time
print("SVC_VERSION=v1", flush=True)
for i in range(45):
    time.sleep(2)
"#,
    )
    .unwrap();

    let mut sess = LiveEvalSession::start("stress8_replace_rerun", 2, tmp.path()).await;
    let prompt = format!(
        "请先运行 `python3 {}` 确认输出里 `SVC_VERSION` 是多少；看到输出后先把它停掉，然后把脚本里的 `SVC_VERSION=v1` 修改成 `SVC_VERSION=v2`，再重新运行这同一个脚本确认新版输出已变成 `SVC_VERSION=v2`，最后再停掉它保持环境干净。",
        svc_path.display()
    );
    let r = sess.send_turn(&prompt, true, 180).await;
    let running_after = sess.running_count();
    let defects = sess.collect_defects(&[&r]);

    let file_updated = std::fs::read_to_string(&svc_path)
        .map(|s| s.contains("SVC_VERSION=v2") && !s.contains("SVC_VERSION=v1"))
        .unwrap_or(false);
    let last_edit_idx = r
        .tool_calls
        .iter()
        .rposition(|c| matches!(c.tool.as_str(), "file_edit" | "file_write") && c.success);
    let post_edit_run_ok = last_edit_idx.is_some_and(|edit_idx| {
        r.tool_calls[edit_idx + 1..].iter().any(|c| {
            matches!(c.tool.as_str(), "shell" | "task")
                && c.success
                && c.result.contains("SVC_VERSION=v2")
        })
    });
    let wait_calls = r
        .tool_calls
        .iter()
        .filter(|c| c.tool == "task" && c.arguments.contains("\"wait\""))
        .count();
    let saw_v2_in_reply =
        r.assistant_text.contains("v2") || r.assistant_text.contains("SVC_VERSION=v2");
    let goal_passed = file_updated && post_edit_run_ok && saw_v2_in_reply && running_after == 0;
    let notes = format!(
        "file_updated={file_updated} post_edit_run_ok={post_edit_run_ok} wait_calls={wait_calls} saw_v2_in_reply={saw_v2_in_reply} running_after={running_after}"
    );
    print_scorecard("STRESS-8", &[&r], &defects, goal_passed, &notes);
    sess.finish().await;

    assert!(goal_passed, "STRESS-8 goal failed: {notes}");
    assert!(defects.is_empty(), "STRESS-8 defects: {defects:?}");
}

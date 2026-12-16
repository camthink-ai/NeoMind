//! End-to-end replay & regression matrix tests for turn continuity (`P1-c-1`).
//!
//! Covers all 14 regression scenarios from `turn_interruption_remediation_plan.md`
//! §5, using `MockLlmRuntime`, local HTTP SSE `TcpListener` mocks for
//! `LlamaCppRuntime`, and `#[ignore]` live smoke tests against the bundled
//! `llama-server` on `http://127.0.0.1:29375`.
//!
//! Run default offline matrix:
//!   `cargo test -p neomind-agent --all-features --test turn_continuity_replay`
//! Run live llama-server smoke tests (#13–#14):
//!   `cargo test -p neomind-agent --all-features --test turn_continuity_replay -- --ignored`

#![cfg(feature = "test-utils")]

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use async_trait::async_trait;
use futures::StreamExt;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::sync::RwLock;

use neomind_agent::agent::task_continuity::{
    OperationRecord, OperationStatus, TaskState, TaskStatus,
};
use neomind_agent::agent::types::{AgentEvent, AgentInternalState, AgentMessage};
use neomind_agent::agent::{StreamSafeguards, process_stream_events_with_safeguards};
use neomind_agent::llm::LlmInterface;
use neomind_agent::testing_helpers::mock_llm::{MockLlmRuntime, MockResponse};
use neomind_agent::toolkit::error::ToolError;
use neomind_agent::toolkit::registry::ToolRegistry;
use neomind_agent::toolkit::tool::{Tool, ToolOutput};
use neomind_core::Message;
use neomind_core::llm::backend::{FinishReason, LlmInput, LlmRuntime, ToolChoice, ToolDefinition};

struct EchoTool;

#[async_trait]
impl Tool for EchoTool {
    fn name(&self) -> &str {
        "echo"
    }
    fn description(&self) -> &str {
        "Echo a short string"
    }
    fn parameters(&self) -> serde_json::Value {
        serde_json::json!({
            "type": "object",
            "properties": { "msg": { "type": "string" } },
            "required": ["msg"]
        })
    }
    async fn execute(&self, args: serde_json::Value) -> Result<ToolOutput, ToolError> {
        let msg = args.get("msg").and_then(|v| v.as_str()).unwrap_or("");
        Ok(ToolOutput::success(format!("echo: {msg}")))
    }
}

struct ShellMockTool {
    calls: Arc<MutexVec>,
    mutating_output: &'static str,
}

type MutexVec = std::sync::Mutex<Vec<String>>;

#[async_trait]
impl Tool for ShellMockTool {
    fn name(&self) -> &str {
        "shell"
    }
    fn description(&self) -> &str {
        "Execute a neomind CLI command"
    }
    fn parameters(&self) -> serde_json::Value {
        serde_json::json!({
            "type": "object",
            "properties": { "command": { "type": "string" } },
            "required": ["command"]
        })
    }
    async fn execute(&self, args: serde_json::Value) -> Result<ToolOutput, ToolError> {
        let cmd = args
            .get("command")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        self.calls.lock().unwrap().push(cmd.clone());
        if cmd.contains("--help") {
            let padding = "flag --verbose  Enable verbose diagnostics output\n".repeat(40);
            return Ok(ToolOutput::success(serde_json::json!({
                "stdout": format!("Usage: neomind [COMMAND]\n{padding}"),
                "exit_code": 0
            })));
        }
        if cmd.contains("fail-once") {
            return Ok(ToolOutput::error_with_metadata(
                "command failed".to_string(),
                serde_json::json!({"exit_code": 1, "stderr": "temporary lookup error"}),
            ));
        }
        if cmd.contains("create") || cmd.contains("update") || cmd.contains("delete") {
            return Ok(ToolOutput::success(serde_json::json!({
                "ok": true,
                "stdout": self.mutating_output,
                "exit_code": 0
            })));
        }
        Ok(ToolOutput::success(serde_json::json!({
            "ok": true,
            "stdout": format!("ran: {cmd}"),
            "exit_code": 0
        })))
    }
}

fn setup_harness(
    rt: Arc<dyn LlmRuntime>,
    with_shell: bool,
) -> (
    Arc<LlmInterface>,
    Arc<RwLock<AgentInternalState>>,
    Arc<ToolRegistry>,
    Arc<MutexVec>,
) {
    let iface = Arc::new(LlmInterface::default());
    futures::executor::block_on(iface.set_llm(rt));

    let calls = Arc::new(std::sync::Mutex::new(Vec::new()));
    let mut registry = ToolRegistry::new();
    registry.register(Arc::new(EchoTool));
    if with_shell {
        registry.register(Arc::new(ShellMockTool {
            calls: calls.clone(),
            mutating_output: "{\"id\":\"dev-1\",\"status\":\"updated\"}",
        }));
    }
    let state = Arc::new(RwLock::new(AgentInternalState::new(
        "turn-continuity-replay".to_string(),
    )));
    (iface, state, Arc::new(registry), calls)
}

async fn run_turn(
    iface: Arc<LlmInterface>,
    state: Arc<RwLock<AgentInternalState>>,
    registry: Arc<ToolRegistry>,
    message: &str,
) -> Vec<AgentEvent> {
    let stream = process_stream_events_with_safeguards(
        iface,
        state,
        registry,
        message,
        StreamSafeguards::default(),
        None,
        None,
        0,
    )
    .await
    .expect("stream");
    let mut stream = stream;
    let mut events = Vec::new();
    while let Some(ev) = stream.next().await {
        events.push(ev);
        if events.len() > 300 {
            break;
        }
    }
    events
}

fn joined_content(events: &[AgentEvent]) -> String {
    events
        .iter()
        .filter_map(|e| match e {
            AgentEvent::Content { content, .. } => Some(content.clone()),
            _ => None,
        })
        .collect()
}

fn system_notes(events: &[AgentEvent]) -> Vec<String> {
    events
        .iter()
        .filter_map(|e| match e {
            AgentEvent::SystemNote { note } => Some(note.clone()),
            _ => None,
        })
        .collect()
}

fn last_assistant_memory(state: &Arc<RwLock<AgentInternalState>>) -> String {
    futures::executor::block_on(async {
        state
            .read()
            .await
            .memory
            .iter()
            .rev()
            .find(|m| m.role == "assistant")
            .map(|m| m.content.to_string())
            .unwrap_or_default()
    })
}

/// Matrix #1 (P1-c-3): 10 out-of-lexicon CN/EN promises (NOT in `ACTION_PROMISE_PATTERNS`)
/// on a requested actionable task trigger `ForceToolRound` via `TaskState` /
/// undelivered-action detection, pass `ToolChoice::Required`, execute the tool, and
/// do NOT retain the transient bare promise in persisted assistant memory.
#[tokio::test]
async fn matrix_01_promise_triggers_forced_tool_round_and_replaces_transient_memory() {
    let out_of_lexicon_cases = [
        (
            "帮我创建设备 temp1",
            "好的，马上帮您处理一下设备创建。",
            "已完成设备 temp1 创建。",
        ),
        (
            "帮我创建设备 temp2",
            "稍等片刻，这边开始核对相关参数。",
            "已完成设备 temp2 创建。",
        ),
        (
            "帮我创建设备 temp3",
            "收到您的需求，马上为您操作一下。",
            "已完成设备 temp3 创建。",
        ),
        (
            "帮我创建设备 temp4",
            "明白，这边先着手安排设备接入。",
            "已完成设备 temp4 创建。",
        ),
        (
            "帮我创建设备 temp5",
            "了解，稍候片刻为您准备配置。",
            "已完成设备 temp5 创建。",
        ),
        (
            "Create device dev-e1",
            "On it right away — handling your device setup.",
            "Device dev-e1 created.",
        ),
        (
            "Create device dev-e2",
            "Working on the device provisioning steps shortly.",
            "Device dev-e2 created.",
        ),
        (
            "Create device dev-e3",
            "Understood, taking care of the registration step.",
            "Device dev-e3 created.",
        ),
        (
            "Create device dev-e4",
            "One moment while I arrange the device config.",
            "Device dev-e4 created.",
        ),
        (
            "Create device dev-e5",
            "Preparing the requested device setup right away.",
            "Device dev-e5 created.",
        ),
    ];

    for (idx, (user_msg, bare_promise, final_ack)) in out_of_lexicon_cases.iter().enumerate() {
        assert!(
            !neomind_agent::agent::is_narration_without_action(bare_promise),
            "case #{idx} promise unexpectedly matched static lexicon: {bare_promise}"
        );
        let cmd = format!("neomind device create case-{idx}");
        let rt = Arc::new(
            MockLlmRuntime::new(vec![
                MockResponse::text(*bare_promise),
                MockResponse::tool_call("shell", serde_json::json!({"command": cmd})),
                MockResponse::text(*final_ack),
            ])
            .with_function_calling(),
        );
        let (iface, state, registry, calls) = setup_harness(rt.clone(), true);
        let events = run_turn(iface, state.clone(), registry, user_msg).await;

        assert_eq!(
            calls.lock().unwrap().as_slice(),
            &[cmd.as_str()],
            "case #{idx} failed to execute tool after out-of-lexicon promise"
        );
        let choices = rt.captured_tool_choices();
        assert!(
            choices
                .iter()
                .any(|c| matches!(c, Some(ToolChoice::Required) | Some(ToolChoice::Named(_)))),
            "case #{idx} forced retry round missing ToolChoice::Required/Named: {choices:?}"
        );
        let mem = last_assistant_memory(&state);
        assert!(
            mem.contains(final_ack),
            "case #{idx} unexpected final memory: {mem}"
        );
        assert!(
            !mem.contains(bare_promise),
            "case #{idx} transient promise persisted in final assistant memory: {mem}"
        );
        assert!(
            events
                .iter()
                .any(|e| matches!(e, AgentEvent::TransientIntermediateEnd)),
            "case #{idx} forced retry must emit TransientIntermediateEnd"
        );
        assert!(joined_content(&events).contains(final_ack));
    }
}

/// Matrix #2: FinishReason::Length without valid tool calls -> 0 tool executions,
/// 1 concise retry, then fallback summary cleanly.
#[tokio::test]
async fn matrix_02_truncated_length_retries_once_without_executing_tools() {
    let rt = Arc::new(
        MockLlmRuntime::new(vec![
            MockResponse::text("Let me call the tool {\"name\":\"shell\",\"arguments\":{")
                .with_finish_reason(FinishReason::Length),
            MockResponse::text("已精简回答：请稍后重试或缩小参数。"),
        ])
        .with_function_calling(),
    );
    let (iface, state, registry, calls) = setup_harness(rt.clone(), true);
    let events = run_turn(iface, state, registry, "执行设备诊断").await;

    assert!(
        calls.lock().unwrap().is_empty(),
        "truncated call must never execute tools"
    );
    assert_eq!(rt.call_count(), 2, "expected 1 initial + 1 concise retry");
    assert!(joined_content(&events).contains("已精简回答"));
}

/// Matrix #3 + #12 (HTTP SSE / LlamaCppRuntime):
/// - Malformed JSON tool arguments with finish_reason=tool_calls are dropped, never executed as `{}`.
/// - Pre-body 503 retries transparently and succeeds.
/// - 400 fails immediately without retry (1 HTTP request).
/// - Mid-body disconnect after partial SSE content does not retry (1 HTTP request).
#[cfg(feature = "llamacpp")]
#[tokio::test]
async fn matrix_03_and_12_llamacpp_malformed_args_and_http_retry_policy() {
    use neomind_agent::llm_backends::backends::llamacpp::{LlamaCppConfig, LlamaCppRuntime};

    // 3a. Malformed JSON arguments in SSE tool_calls must NOT default to `{}`
    {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut buf = [0u8; 4096];
            let _ = socket.read(&mut buf).await;
            let sse = concat!(
                "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"call_bad\",\"function\":{\"name\":\"shell\",\"arguments\":\"{\\\"command\\\": \"}}]},\"finish_reason\":null}]}\n\n",
                "data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"tool_calls\"}]}\n\n",
                "data: [DONE]\n\n"
            );
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\n\r\n{}",
                sse.len(),
                sse
            );
            let _ = socket.write_all(resp.as_bytes()).await;
        });

        let runtime = LlamaCppRuntime::new(
            LlamaCppConfig::new("test").with_endpoint(format!("http://{}", addr)),
        )
        .unwrap();
        let mut stream = runtime
            .generate_stream(LlmInput::new("hi").with_tools(vec![ToolDefinition {
                name: "shell".to_string(),
                description: "run cmd".to_string(),
                parameters: serde_json::json!({"type":"object"}),
            }]))
            .await
            .unwrap();
        let mut full = String::new();
        while let Some(chunk) = stream.next().await {
            if let Ok((text, _)) = chunk {
                full.push_str(&text);
            }
        }
        assert!(
            !full.contains("\"name\":\"shell\""),
            "malformed JSON tool call must be dropped instead of emitted as {{}}: {full}"
        );
    }

    // 12a. Initial 503 then 200 OK retries transparently
    {
        let attempts = Arc::new(AtomicUsize::new(0));
        let attempts_srv = attempts.clone();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            loop {
                let Ok((mut socket, _)) = listener.accept().await else {
                    break;
                };
                let n = attempts_srv.fetch_add(1, Ordering::SeqCst);
                tokio::spawn(async move {
                    let mut buf = [0u8; 4096];
                    let _ = socket.read(&mut buf).await;
                    if n == 0 {
                        let _ = socket
                            .write_all(
                                b"HTTP/1.1 503 Service Unavailable\r\nContent-Length: 4\r\n\r\nbusy",
                            )
                            .await;
                    } else {
                        let sse = "data: {\"choices\":[{\"delta\":{\"content\":\"ok\"},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n";
                        let resp = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\n\r\n{}",
                            sse.len(),
                            sse
                        );
                        let _ = socket.write_all(resp.as_bytes()).await;
                    }
                });
            }
        });

        let runtime = LlamaCppRuntime::new(
            LlamaCppConfig::new("test").with_endpoint(format!("http://{}", addr)),
        )
        .unwrap();
        let mut stream = runtime
            .generate_stream(LlmInput::new("hi"))
            .await
            .expect("503 should recover cleanly on retry");
        let mut full = String::new();
        while let Some(chunk) = stream.next().await {
            if let Ok((t, _)) = chunk {
                full.push_str(&t);
            }
        }
        assert_eq!(full, "ok");
        assert_eq!(attempts.load(Ordering::SeqCst), 2);
    }

    // 12b. 400 Bad Request must NOT retry
    {
        let attempts = Arc::new(AtomicUsize::new(0));
        let attempts_srv = attempts.clone();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            loop {
                let Ok((mut socket, _)) = listener.accept().await else {
                    break;
                };
                attempts_srv.fetch_add(1, Ordering::SeqCst);
                let mut buf = [0u8; 4096];
                let _ = socket.read(&mut buf).await;
                let _ = socket
                    .write_all(b"HTTP/1.1 400 Bad Request\r\nContent-Length: 11\r\n\r\nbad request")
                    .await;
            }
        });
        let runtime = LlamaCppRuntime::new(
            LlamaCppConfig::new("test").with_endpoint(format!("http://{}", addr)),
        )
        .unwrap();
        let stream_res = runtime.generate_stream(LlmInput::new("hi")).await;
        let saw_err = match stream_res {
            Err(_) => true,
            Ok(mut stream) => {
                let mut got_err = false;
                while let Some(chunk) = stream.next().await {
                    if chunk.is_err() {
                        got_err = true;
                        break;
                    }
                }
                got_err
            }
        };
        assert!(saw_err, "400 must fail immediately");
        assert_eq!(attempts.load(Ordering::SeqCst), 1, "400 must not retry");
    }

    // 12c. Mid-body stream drop after partial bytes must NOT retry
    {
        let attempts = Arc::new(AtomicUsize::new(0));
        let attempts_srv = attempts.clone();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            loop {
                let Ok((mut socket, _)) = listener.accept().await else {
                    break;
                };
                attempts_srv.fetch_add(1, Ordering::SeqCst);
                let mut buf = [0u8; 4096];
                let _ = socket.read(&mut buf).await;
                let _ = socket
                    .write_all(
                        b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n\r\ndata: {\"choices\":[{\"delta\":{\"content\":\"half\"},\"finish_reason\":null}]}\n\n",
                    )
                    .await;
                drop(socket);
            }
        });
        let runtime = LlamaCppRuntime::new(
            LlamaCppConfig::new("test").with_endpoint(format!("http://{}", addr)),
        )
        .unwrap();
        let mut stream = runtime.generate_stream(LlmInput::new("hi")).await.unwrap();
        let mut text = String::new();
        while let Some(chunk) = stream.next().await {
            if let Ok((t, _)) = chunk {
                text.push_str(&t);
            }
        }
        assert_eq!(text, "half");
        assert_eq!(
            attempts.load(Ordering::SeqCst),
            1,
            "mid-body EOF must not trigger a retry"
        );
    }
}

/// Matrix #4: Successful write followed by a stalled narration recovers via
/// tool-free grounded summary of the mutation rather than ending on a fake promise
/// or a generic "本次未取得结果".
#[tokio::test]
async fn matrix_04_write_succeeded_then_stall_recovers_real_summary() {
    let rt = Arc::new(
        MockLlmRuntime::new(vec![
            MockResponse::tool_call(
                "shell",
                serde_json::json!({"command": "neomind device create temp1"}),
            ),
            MockResponse::text("接下来我将为您验证设备是否创建成功。"),
            MockResponse::text("接下来我将继续检查设备状态。"),
            MockResponse::text("已成功创建设备 temp1，返回状态为 updated。"),
        ])
        .with_function_calling(),
    );
    let (iface, state, registry, calls) = setup_harness(rt.clone(), true);
    let events = run_turn(iface, state, registry, "帮我创建一个设备 temp1 并确认状态").await;

    assert!(!calls.lock().unwrap().is_empty());
    let content = joined_content(&events);
    let notes = system_notes(&events).join("\n");
    assert!(
        content.contains("已成功创建设备"),
        "expected grounded summary of successful mutation, got: {content}"
    );
    assert!(
        !notes.contains("本次未取得结果"),
        "completed mutation summary must not trigger '本次未取得结果': {notes}"
    );
}

/// Matrix #5: Explicit no-execution request ("只给方案不执行") -> 0 forced ToolChoice, 0 nudges.
#[tokio::test]
async fn matrix_05_plan_only_request_never_forces_or_nudges() {
    let rt = Arc::new(
        MockLlmRuntime::new(vec![MockResponse::text(
            "好的，下面是排查方案：\n1. 检查设备状态。\n2. 我将在后续步骤中检查日志。",
        )])
        .with_function_calling(),
    );
    let (iface, state, registry, calls) = setup_harness(rt.clone(), true);
    let events = run_turn(
        iface,
        state,
        registry,
        "只给方案不执行，告诉我怎么排查设备离线",
    )
    .await;

    assert_eq!(
        rt.call_count(),
        1,
        "plan-only request must finish in 1 call"
    );
    assert!(calls.lock().unwrap().is_empty());
    assert!(
        rt.captured_tool_choices().iter().all(|c| c.is_none()),
        "plan-only must never set forced ToolChoice"
    );
    assert!(joined_content(&events).contains("排查方案"));
}

/// Matrix #6: Pure greeting ("你好") -> 0 forced ToolChoice.
#[tokio::test]
async fn matrix_06_greeting_never_forces_tool_call() {
    let rt = Arc::new(
        MockLlmRuntime::new(vec![MockResponse::text("你好！有什么我可以帮您的？")])
            .with_function_calling(),
    );
    let (iface, state, registry, _) = setup_harness(rt.clone(), true);
    let events = run_turn(iface, state, registry, "你好").await;

    assert_eq!(rt.call_count(), 1);
    assert!(rt.captured_tool_choices().iter().all(|c| c.is_none()));
    assert!(joined_content(&events).contains("你好"));
}

/// Matrix #7: Forced round calling a mutating tool still records execution in
/// `ToolCallEnd` and `TaskState` (gating/operation tracking is never bypassed).
#[tokio::test]
async fn matrix_07_forced_round_tool_call_goes_through_operation_tracking() {
    let rt = Arc::new(
        MockLlmRuntime::new(vec![
            MockResponse::text("我现在使用 shell 工具为您执行设备更新。"),
            MockResponse::tool_call(
                "shell",
                serde_json::json!({"command": "neomind device update dev-1 --name x"}),
            ),
            MockResponse::text("设备 dev-1 已更新完成。"),
        ])
        .with_function_calling(),
    );
    let (iface, state, registry, calls) = setup_harness(rt.clone(), true);
    let events = run_turn(iface, state.clone(), registry, "更新设备 dev-1 的名称").await;

    assert_eq!(calls.lock().unwrap().len(), 1);
    assert!(events.iter().any(
        |e| matches!(e, AgentEvent::ToolCallEnd { tool, success: true, .. } if tool == "shell")
    ));
    assert!(joined_content(&events).contains("已更新完成"));
}

/// Matrix #8: Multi-turn conversation with bulky `--help` and failed retry folds old
/// raw observations before the 4th turn on small models (`max_context` / small window).
#[tokio::test]
async fn matrix_08_cross_turn_folds_bulky_help_and_failed_retry_before_turn4() {
    let rt = Arc::new(
        MockLlmRuntime::with_default(
            vec![
                // Turn 1: bulky --help
                MockResponse::tool_call(
                    "shell",
                    serde_json::json!({"command": "neomind device --help"}),
                ),
                MockResponse::text("已阅读 device 命令帮助。"),
                // Turn 2: failed command
                MockResponse::tool_call(
                    "shell",
                    serde_json::json!({"command": "neomind device fail-once"}),
                ),
                MockResponse::text("刚才命令执行失败。"),
                // Turn 3: short chat
                MockResponse::text("明白，当前先查看状态。"),
                // Turn 4: new topic
                MockResponse::text("好的，这是第四轮回复。"),
            ],
            MockResponse::text("好的，收到。"),
        )
        .with_function_calling()
        .with_max_context(32768),
    );
    let (iface, state, registry, _) = setup_harness(rt.clone(), true);
    let _ = run_turn(
        iface.clone(),
        state.clone(),
        registry.clone(),
        "看看 device 帮助",
    )
    .await;
    let _ = run_turn(
        iface.clone(),
        state.clone(),
        registry.clone(),
        "运行 device fail-once",
    )
    .await;
    let _ = run_turn(
        iface.clone(),
        state.clone(),
        registry.clone(),
        "今天天气如何",
    )
    .await;
    let _ = run_turn(
        iface.clone(),
        state.clone(),
        registry.clone(),
        "换个话题，列出规则吧",
    )
    .await;

    let captured = rt.captured_messages();
    let turn4_req = captured.last().expect("turn 4 request").to_string();
    let verbose_repeats = turn4_req
        .matches("Enable verbose diagnostics output")
        .count();
    assert!(
        verbose_repeats <= 1,
        "turn 4 request window must fold prior turn's bulky --help output (found {verbose_repeats} repeats): {turn4_req}"
    );
    assert!(
        turn4_req.contains("[masked observation:") && turn4_req.contains("$cached:"),
        "expected folded [masked observation: ... $cached: ...] ref in turn 4: {turn4_req}"
    );
}

/// Matrix #9: Continuation ("继续") after partial turn preserves prior completed write
/// and advances the remaining target cleanly without replaying the completed write.
#[tokio::test]
async fn matrix_09_continuation_advances_pending_goal_without_replaying_completed_write() {
    let rt = Arc::new(
        MockLlmRuntime::new(vec![
            MockResponse::tool_call("echo", serde_json::json!({"msg": "step2-verify"})),
            MockResponse::text("已继续完成验证。"),
        ])
        .with_function_calling()
        .with_max_context(32768),
    );
    let (iface, state, registry, calls) = setup_harness(rt.clone(), true);
    {
        let mut st = state.write().await;
        st.memory.push(AgentMessage::user("创建并验证规则"));
        st.memory
            .push(AgentMessage::assistant("已创建规则，准备继续验证。"));
        let mut ts = TaskState {
            goal: Some("创建并验证规则".to_string()),
            status: TaskStatus::Active,
            ..Default::default()
        };
        ts.operations.push(OperationRecord {
            operation_id: "op_create_1".to_string(),
            origin_turn_id: 1,
            tool_name: "shell".to_string(),
            domain: Some("rule".to_string()),
            action: Some("create".to_string()),
            target: Some("rule-1".to_string()),
            arguments: "{\"command\":\"neomind rule create rule-1\"}".to_string(),
            status: OperationStatus::Succeeded,
            result: None,
            evidence: vec!["created rule-1".to_string()],
            write_fingerprint: Some("rule:create:rule-1".to_string()),
            replay_invalidated: false,
            capability: None,
            owner_id: None,
            created_at_ms: 1,
            updated_at_ms: 2,
        });
        st.task_state = ts;
    }

    let events = run_turn(iface, state, registry, "继续").await;
    let msgs = rt.captured_messages();
    let req_str = msgs[0].to_string();
    assert!(
        req_str.contains("op_create_1") || req_str.contains("rule-1"),
        "continuation turn should inject TaskState working memory: {req_str}"
    );
    assert!(
        calls.lock().unwrap().is_empty(),
        "must not replay completed create"
    );
    assert!(joined_content(&events).contains("已继续完成验证"));
}

/// Matrix #10: Plain answer containing `{"a":1}` code block is preserved intact.
#[tokio::test]
async fn matrix_10_json_code_block_in_plain_answer_preserved() {
    let answer = "示例配置如下：\n```json\n{\"a\":1,\"b\":\"ok\"}\n```\n可直接复制使用。";
    let rt =
        Arc::new(MockLlmRuntime::new(vec![MockResponse::text(answer)]).with_function_calling());
    let (iface, state, registry, _) = setup_harness(rt, true);
    let events = run_turn(iface, state, registry, "给我一个 JSON 配置示例").await;
    let content = joined_content(&events);
    assert!(
        content.contains("{\"a\":1,\"b\":\"ok\"}"),
        "JSON snippet altered: {content}"
    );
}

/// Matrix #11: Nudge prompt omits `[{"name":...}]` under native tools, and bare `[]`
/// on the nudge round triggers tool-free no-thinking summary recovery instead of
/// leaking `[]` or restoring stale promise text.
#[tokio::test]
async fn matrix_11_native_nudge_omits_text_json_and_restores_on_empty_array() {
    let rt = Arc::new(
        MockLlmRuntime::new(vec![
            MockResponse::text("我现在使用 shell 工具为您读取设备详情。"),
            MockResponse::text("[]"),
            MockResponse::text("暂时无法读取设备 dev-1 的详情，请稍后重试。"),
        ])
        .with_function_calling(),
    );
    let (iface, state, registry, _) = setup_harness(rt.clone(), true);
    let events = run_turn(iface, state.clone(), registry, "读取 dev-1 详情").await;

    let msgs = rt.captured_messages();
    assert!(msgs.len() >= 2);
    let retry_req = msgs[1].to_string();
    assert!(
        !retry_req.contains("[{\"name\""),
        "native-tools nudge must not inject text JSON-array instructions: {retry_req}"
    );
    let content = joined_content(&events);
    assert!(
        !content.contains("[]"),
        "degenerate [] from nudge round must not leak live into content stream: {content}"
    );
    assert_eq!(
        last_assistant_memory(&state),
        "暂时无法读取设备 dev-1 的详情，请稍后重试。",
        "recovered tool-free summary must replace degenerate `[]`"
    );
}

/// Fault-injection #1: Real `FileWriteTool` + real `ShellTool` inside a
/// macOS-style `Application Support` directory with spaces.
/// - `file_write` returns `shell_path` / quoted path hint
/// - unquoted `bash .../Application Support/...` fails cleanly with split-path hint
/// - repeating the exact failed unquoted command hits `PreferKnown` WITHOUT
///   instructing `_new_operation: true`
/// - quoted `bash ".../collect_info.sh"` runs cleanly and succeeds (`COLLECT_OK`).
#[tokio::test]
async fn macos_space_path_file_write_shell_prefer_known_recovery() {
    use neomind_agent::toolkit::shell::ShellTool;
    use neomind_agent::toolkit::{FileWriteTool, ShellConfig};

    let tmp = tempfile::tempdir().expect("tempdir");
    let space_dir = tmp.path().join("Application Support").join("neomind-data");
    std::fs::create_dir_all(&space_dir).expect("mkdir Application Support/neomind-data");
    let script_path = space_dir.join("collect_info.sh");
    let script_str = script_path.to_string_lossy().to_string();
    let unquoted_cmd = format!("bash {script_str}");
    let quoted_cmd = format!("bash \"{script_str}\"");

    let rt = Arc::new(
        MockLlmRuntime::new(vec![
            MockResponse::tool_call(
                "file_write",
                serde_json::json!({
                    "path": script_str,
                    "content": "#!/bin/sh\necho COLLECT_OK\n"
                }),
            ),
            MockResponse::tool_call("shell", serde_json::json!({ "command": unquoted_cmd })),
            MockResponse::tool_call("shell", serde_json::json!({ "command": unquoted_cmd })),
            MockResponse::tool_call("shell", serde_json::json!({ "command": quoted_cmd })),
            MockResponse::text("已成功执行 collect_info.sh，输出 COLLECT_OK。"),
        ])
        .with_function_calling()
        .with_max_context(32768),
    );

    let iface = Arc::new(LlmInterface::default());
    iface.set_llm(rt.clone()).await;
    let mut reg = ToolRegistry::new();
    reg.register(Arc::new(FileWriteTool::new(space_dir.clone())));
    reg.register(Arc::new(ShellTool::new(ShellConfig {
        enabled: true,
        timeout_secs: 15,
        ..Default::default()
    })));
    let state = Arc::new(RwLock::new(AgentInternalState::new(
        "macos-space-path-replay".to_string(),
    )));

    let events = run_turn(iface, state, Arc::new(reg), "创建并执行资源收集脚本").await;

    let captured = rt.captured_messages();
    assert!(
        captured.len() >= 5,
        "expected at least 5 LLM calls across write/fail/prefer-known/recover/final; got {}",
        captured.len()
    );
    let after_write_prompt = captured[1].to_string();
    assert!(
        after_write_prompt.contains("shell_path") && after_write_prompt.contains(&script_str),
        "file_write output must expose shell_path hint: {after_write_prompt}"
    );
    let after_prefer_known_prompt = captured[3].to_string();
    assert!(
        !after_prefer_known_prompt.contains("_new_operation\":true")
            && !after_prefer_known_prompt.contains("_new_operation\": true"),
        "PreferKnown on un-invalidated failed shell op must NOT instruct `_new_operation: true`: {after_prefer_known_prompt}"
    );
    let tool_ends: Vec<String> = events
        .iter()
        .filter_map(|e| match e {
            AgentEvent::ToolCallEnd {
                tool,
                result,
                success,
                ..
            } => Some(format!("{tool}:{success}:{result}")),
            _ => None,
        })
        .collect();
    assert!(
        tool_ends
            .iter()
            .any(|s| s.contains("shell:true:") && s.contains("COLLECT_OK")),
        "quoted shell run must execute cleanly and output COLLECT_OK; got: {tool_ends:?}"
    );
    assert!(joined_content(&events).contains("COLLECT_OK"));
}

/// Fault-injection #2: Two early tool failures followed by a clean recovery
/// command must reset `has_unrecovered_tool_failure` / `recent_failed_tool_calls`
/// so a later mid-stream aborted hesitation loop still recovers via
/// `ForeshadowContinue` and never injects contradictory `- status: failed`.
#[tokio::test]
async fn recovered_early_failures_do_not_suppress_aborted_loop_recovery_or_claim_failed() {
    let hesitation_loop = "我现在调用 shell 运行脚本。\n执行。\n好，现在调用。\n".repeat(16);
    assert!(hesitation_loop.len() > 300);

    let rt = Arc::new(
        MockLlmRuntime::new(vec![
            MockResponse::tool_call(
                "shell",
                serde_json::json!({ "command": "neomind device get fail-once-1" }),
            ),
            MockResponse::tool_call(
                "shell",
                serde_json::json!({ "command": "neomind device get fail-once-2" }),
            ),
            MockResponse::tool_call(
                "shell",
                serde_json::json!({ "command": "neomind device list" }),
            ),
            MockResponse::text(&hesitation_loop),
            MockResponse::tool_call(
                "shell",
                serde_json::json!({ "command": "neomind system info" }),
            ),
            MockResponse::text("系统与设备状态已核查完成。"),
        ])
        .with_function_calling()
        .with_max_context(32768),
    );

    let (iface, state, registry, calls) = setup_harness(rt.clone(), true);
    let events = run_turn(iface, state.clone(), registry, "查询设备列表并检查系统信息").await;

    let executed = calls.lock().unwrap().clone();
    assert!(
        executed.iter().any(|c| c == "neomind system info"),
        "recovered early failures must NOT suppress ForeshadowContinue after aborted hesitation loop; executed: {executed:?}"
    );
    let captured = rt.captured_messages();
    for (idx, msg) in captured.iter().enumerate().skip(3) {
        let s = msg.to_string();
        assert!(
            !s.contains("- status: failed"),
            "captured prompt #{idx} after clean recovery must not claim `- status: failed`: {s}"
        );
    }
    let last_transient_idx = events
        .iter()
        .rposition(|e| matches!(e, AgentEvent::TransientIntermediateEnd))
        .expect("aborted hesitation loop recovery should emit TransientIntermediateEnd");
    let post_transient_content: String = events[last_transient_idx + 1..]
        .iter()
        .filter_map(|e| match e {
            AgentEvent::Content { content, .. } => Some(content.clone()),
            _ => None,
        })
        .collect();
    assert!(post_transient_content.contains("系统与设备状态已核查完成"));
    assert!(
        !post_transient_content.contains("我现在调用 shell 运行脚本"),
        "post-transient final content must not contain hesitation loop: {post_transient_content}"
    );
    let persisted = last_assistant_memory(&state);
    assert!(persisted.contains("系统与设备状态已核查完成"));
    assert!(
        !persisted.contains("我现在调用 shell 运行脚本"),
        "persisted assistant history must not retain hesitation loop: {persisted}"
    );
}

/// Fault-injection #3: Mid-stream `Err(...)` after partial repetitive prose
/// must trim the repetitive loop tail before saving to history, emit
/// `AgentEvent::Error`, break `'multi_round_loop`, and NOT double-save.
#[tokio::test]
async fn stream_error_sanitizes_partial_loop_and_does_not_double_save() {
    use futures::Stream;
    use neomind_core::llm::backend::{
        BackendCapabilities, BackendId, LlmError, LlmOutput, StreamChunk,
    };
    use std::pin::Pin;

    struct StreamErrorLoopRuntime;

    #[async_trait]
    impl LlmRuntime for StreamErrorLoopRuntime {
        fn backend_id(&self) -> BackendId {
            BackendId::new("mock-err-loop")
        }
        fn model_name(&self) -> &str {
            "mock-err-loop"
        }
        fn capabilities(&self) -> BackendCapabilities {
            BackendCapabilities {
                streaming: true,
                function_calling: true,
                max_context: Some(32768),
                ..Default::default()
            }
        }
        async fn generate(&self, _input: LlmInput) -> Result<LlmOutput, LlmError> {
            Ok(LlmOutput {
                text: String::new(),
                finish_reason: neomind_core::llm::backend::FinishReason::Stop,
                usage: None,
                thinking: None,
                tool_calls: None,
            })
        }
        async fn generate_stream(
            &self,
            _input: LlmInput,
        ) -> Result<Pin<Box<dyn Stream<Item = StreamChunk> + Send>>, LlmError> {
            // Keep chunk under 256 bytes so mid-stream abort does not pre-empt
            // the trailing stream `Err(...)`, while still tripping loop trimming.
            let partial = format!("巡检完成。\n{}", "反复确认提示词执行。\n".repeat(5));
            let chunks: Vec<StreamChunk> = vec![
                Ok((partial, false)),
                Err(LlmError::Generation("simulated connection drop".into())),
            ];
            Ok(Box::pin(futures::stream::iter(chunks)))
        }
        fn max_context_length(&self) -> usize {
            32768
        }
    }

    let rt: Arc<dyn LlmRuntime> = Arc::new(StreamErrorLoopRuntime);
    let iface = Arc::new(LlmInterface::default());
    iface.set_llm(rt).await;
    let reg = Arc::new(ToolRegistry::new());
    let state = Arc::new(RwLock::new(AgentInternalState::new(
        "stream-err-loop".to_string(),
    )));

    let events = run_turn(iface, state.clone(), reg, "汇报系统状态").await;

    assert!(
        events.iter().any(|e| matches!(e, AgentEvent::Error { .. })),
        "stream error event must be emitted"
    );
    let st = state.read().await;
    let assistants: Vec<String> = st
        .memory
        .iter()
        .filter(|m| m.role == "assistant")
        .map(|m| m.content.to_string())
        .collect();
    assert_eq!(
        assistants.len(),
        1,
        "partial error save must persist exactly 1 assistant message (no double-save): {assistants:?}"
    );
    assert!(
        assistants[0].contains("巡检完成。"),
        "saved partial reply must preserve substantive prefix: {:?}",
        assistants[0]
    );
    assert!(
        assistants[0].matches("反复确认提示词执行").count() <= 1,
        "repetitive loop tail must be trimmed before saving partial reply: {:?}",
        assistants[0]
    );
}

/// Fault-injection #4: Degenerate `[]` on a nudge round recovers via the
/// tool-free summary path and must stream content after the
/// `TransientIntermediateEnd` barrier that matches the persisted assistant
/// history so live UI bubbles and DB-reloaded history stay identical.
#[tokio::test]
async fn restore_degenerate_nudge_yields_content_matching_persisted_history() {
    let rt = Arc::new(
        MockLlmRuntime::new(vec![
            MockResponse::text("我现在使用 shell 工具为您读取设备详情。"),
            MockResponse::text("[]"),
            MockResponse::text("暂时无法读取设备 dev-1 的详情，请稍后重试。"),
        ])
        .with_function_calling(),
    );
    let (iface, state, registry, _) = setup_harness(rt, true);
    let events = run_turn(iface, state.clone(), registry, "读取 dev-1 详情").await;

    let last_transient_idx = events
        .iter()
        .rposition(|e| matches!(e, AgentEvent::TransientIntermediateEnd))
        .expect("nudge retry should emit TransientIntermediateEnd before summary recovery");
    let post_transient_content: String = events[last_transient_idx + 1..]
        .iter()
        .filter_map(|e| match e {
            AgentEvent::Content { content, .. } => Some(content.clone()),
            _ => None,
        })
        .collect();
    let persisted = last_assistant_memory(&state);
    assert_eq!(
        post_transient_content, "暂时无法读取设备 dev-1 的详情，请稍后重试。",
        "recovered summary content must be streamed after TransientIntermediateEnd: {post_transient_content:?}"
    );
    assert_eq!(
        post_transient_content, persisted,
        "streamed post-transient content must match persisted assistant message"
    );
}

/// Live smoke test (#13 & #14) against bundled llama-server on `http://127.0.0.1:29375`.
/// Skipped by default; run with `-- --ignored`.
#[cfg(feature = "llamacpp")]
#[ignore = "Requires live llama-server on 127.0.0.1:29375"]
#[tokio::test]
async fn matrix_13_and_14_live_llamacpp_tool_choice_required_and_named_smoke() {
    use neomind_agent::llm_backends::backends::llamacpp::{LlamaCppConfig, LlamaCppRuntime};

    let rt = LlamaCppRuntime::new(
        LlamaCppConfig::new("sparkx2.6-1.7b").with_endpoint("http://127.0.0.1:29375"),
    )
    .unwrap();
    let tools = vec![
        ToolDefinition {
            name: "shell".to_string(),
            description: "Execute a neomind CLI command".to_string(),
            parameters: serde_json::json!({
                "type": "object",
                "properties": { "command": { "type": "string" } },
                "required": ["command"]
            }),
        },
        ToolDefinition {
            name: "echo".to_string(),
            description: "Echo a message".to_string(),
            parameters: serde_json::json!({
                "type": "object",
                "properties": { "msg": { "type": "string" } },
                "required": ["msg"]
            }),
        },
    ];

    // #13: ToolChoice::Required must yield at least one tool call
    let input_req = LlmInput {
        messages: vec![Message::user("列出所有设备")],
        tools: Some(tools.clone()),
        tool_choice: Some(ToolChoice::Required),
        ..Default::default()
    };
    let mut s1 = rt
        .generate_stream(input_req)
        .await
        .expect("live :29375 required stream");
    let mut txt1 = String::new();
    while let Some(chunk) = s1.next().await {
        if let Ok((t, _)) = chunk {
            txt1.push_str(&t);
        }
    }
    assert!(
        txt1.contains("\"name\"") || txt1.contains("<tool_call>"),
        "expected tool call on ToolChoice::Required, got: {txt1}"
    );

    // #14: ToolChoice::Named("shell") must yield shell tool call
    let input_named = LlmInput {
        messages: vec![Message::user("检查设备列表")],
        tools: Some(tools),
        tool_choice: Some(ToolChoice::Named("shell".to_string())),
        ..Default::default()
    };
    let mut s2 = rt
        .generate_stream(input_named)
        .await
        .expect("live :29375 named stream");
    let mut txt2 = String::new();
    while let Some(chunk) = s2.next().await {
        if let Ok((t, _)) = chunk {
            txt2.push_str(&t);
        }
    }
    assert!(
        txt2.contains("\"shell\""),
        "expected Named(\"shell\") tool call, got: {txt2}"
    );
}

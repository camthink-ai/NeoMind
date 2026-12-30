//! Streaming-path behavior tests for the narration-collapse guard, driven by
//! `MockLlmRuntime` — the same harness philosophy as the executor's
//! `behavior_tests.rs`, applied to the two CHAT streaming loops (text +
//! multimodal). The original field failure was an image chat where the model
//! narrated "我现在使用 image_edit 工具…" without emitting a tool call and
//! the turn ended with that promise; these tests pin the recovery.
//!
//! Gated by `test-utils` so it never compiles into a release binary. Run
//! with: `cargo test -p neomind-agent --features test-utils nudge_tests`.

#![cfg(all(test, feature = "test-utils"))]

use std::sync::Arc;

use async_trait::async_trait;

use neomind_core::llm::backend::LlmRuntime;

use crate::agent::types::{AgentEvent, AgentInternalState};
use crate::testing_helpers::mock_llm::{MockLlmRuntime, MockResponse};
use crate::toolkit::error::ToolError;
use crate::toolkit::registry::ToolRegistry;
use crate::toolkit::tool::{Tool, ToolOutput};

/// Deterministic side-effect-free tool, same idea as the executor's EchoTool.
struct EchoTool;

#[async_trait]
impl Tool for EchoTool {
    fn name(&self) -> &str {
        "echo"
    }
    fn description(&self) -> &str {
        "echo a message back"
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
        Ok(ToolOutput::success(format!("echo: {}", msg)))
    }
}

fn harness(
    rt: &MockLlmRuntime,
) -> (
    Arc<crate::llm::LlmInterface>,
    Arc<tokio::sync::RwLock<AgentInternalState>>,
    Arc<ToolRegistry>,
) {
    let iface = crate::llm::LlmInterface::default();
    let rt_dyn: Arc<dyn LlmRuntime> = Arc::new(rt.clone());
    futures::executor::block_on(iface.set_llm(rt_dyn));

    let mut registry = ToolRegistry::new();
    registry.register(Arc::new(EchoTool));
    let registry = Arc::new(registry);

    let state = Arc::new(tokio::sync::RwLock::new(AgentInternalState::new(
        "nudge-test".to_string(),
    )));

    (Arc::new(iface), state, registry)
}

/// Collect every event from a stream (bounded by count — the loops under test
/// have their own iteration caps; this is just a hard stop for a runaway).
async fn collect(
    stream: std::pin::Pin<Box<dyn futures::Stream<Item = AgentEvent> + Send>>,
) -> Vec<AgentEvent> {
    use futures::StreamExt;
    let mut events = Vec::new();
    let mut stream = stream;
    while let Some(ev) = stream.next().await {
        events.push(ev);
        if events.len() > 200 {
            break;
        }
    }
    events
}

fn has_tool_call_start(events: &[AgentEvent], name: &str) -> bool {
    events
        .iter()
        .any(|e| matches!(e, AgentEvent::ToolCallStart { tool, .. } if tool == name))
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

/// A real tool result contract, exercised through the default chat entry.
struct GuideTool;

#[async_trait]
impl Tool for GuideTool {
    fn name(&self) -> &str {
        "skill"
    }
    fn description(&self) -> &str {
        "workflow guides"
    }
    fn parameters(&self) -> serde_json::Value {
        serde_json::json!({"type":"object"})
    }
    async fn execute(&self, args: serde_json::Value) -> Result<ToolOutput, ToolError> {
        let data = if args["action"] == "search" {
            serde_json::json!({"found":false,"scope":"workflow_guides","matches":[]})
        } else {
            serde_json::json!({"id":args["id"],"guide":"Known platform workflow, not vendor evidence."})
        };
        Ok(ToolOutput::success(data))
    }
}

/// Multimodal recovery-channel guards (leakfix-r2 mechanism B): reasoning
/// arriving with `is_thinking = true` on the four multimodal summary /
/// continuation / nudge consumers must never reach Content events or
/// persisted memory — the same contract the text path got in 7ccbffa7.
mod multimodal_recovery_guards {
    use super::{ProgressShell, collect, harness, joined_content};
    use crate::agent::types::{AgentEvent, AgentInternalState};
    use crate::testing_helpers::mock_llm::{MockLlmRuntime, MockResponse};
    use crate::toolkit::registry::ToolRegistry;
    use std::sync::Arc;

    const SECRET_SUMMARY: &str = "PRIVATE_MM_SUMMARY_REASONING";
    const SECRET_CONTINUATION: &str = "PRIVATE_MM_CONTINUATION_REASONING";
    const SECRET_NUDGE: &str = "PRIVATE_MM_NUDGE_REASONING";
    const PUBLIC_SUMMARY: &str = "PUBLIC_MM_SUMMARY_ANSWER";

    async fn run_multimodal(
        rt: &MockLlmRuntime,
        user_message: &str,
    ) -> (
        Vec<AgentEvent>,
        Arc<tokio::sync::RwLock<AgentInternalState>>,
    ) {
        let (iface, state, _) = harness(rt);
        let mut registry = ToolRegistry::new();
        registry.register(Arc::new(super::EchoTool));
        registry.register(Arc::new(ProgressShell {
            commands: Arc::new(std::sync::Mutex::new(Vec::new())),
        }));
        let stream = crate::agent::streaming::process_multimodal_stream_events_with_safeguards(
            iface,
            state.clone(),
            Arc::new(registry),
            user_message,
            vec![],
            crate::agent::StreamSafeguards::default(),
            None,
            None,
            None,
            None,
        )
        .await
        .expect("stream");
        (collect(stream).await, state)
    }

    async fn assert_no_secret(
        events: &[AgentEvent],
        state: &Arc<tokio::sync::RwLock<AgentInternalState>>,
    ) {
        let visible = joined_content(events);
        for secret in [SECRET_SUMMARY, SECRET_CONTINUATION, SECRET_NUDGE] {
            assert!(
                !visible.contains(secret),
                "reasoning leaked into Content: {visible}"
            );
        }
        let guard = state.read().await;
        for msg in guard.memory.iter() {
            let text = msg.content.to_string();
            for secret in [SECRET_SUMMARY, SECRET_CONTINUATION, SECRET_NUDGE] {
                assert!(
                    !text.contains(secret),
                    "reasoning leaked into memory: {text}"
                );
            }
        }
    }

    /// Main tool-path summary (chat_stream_summary after a tool round).
    #[tokio::test]
    async fn multimodal_main_summary_drops_reasoning_channel() {
        let rt = MockLlmRuntime::new(vec![
            MockResponse::tool_call("echo", serde_json::json!({ "msg": "checked" })),
            MockResponse::text(PUBLIC_SUMMARY).with_thinking(SECRET_SUMMARY),
        ]);
        let (events, state) = run_multimodal(&rt, "帮我处理").await;
        assert!(joined_content(&events).contains(PUBLIC_SUMMARY));
        assert_no_secret(&events, &state).await;
    }

    /// Multi-round algorithmic loop continuation + final reply on the unified
    /// multimodal engine: reasoning on intermediate and final rounds must
    /// never leak into Content events or persisted assistant content.
    #[tokio::test]
    async fn multimodal_continuation_buffer_drops_reasoning_channel() {
        let mut loop_text = String::from("正在尝试");
        for _ in 0..8 {
            loop_text.push_str("\n\n调用 shell。\n\n执行。\n\n好。");
        }
        let rt = MockLlmRuntime::new(vec![
            MockResponse::text(&loop_text).with_thinking(SECRET_CONTINUATION),
            MockResponse::text(PUBLIC_SUMMARY).with_thinking(SECRET_SUMMARY),
        ]);
        let (events, state) = run_multimodal(&rt, "创建一个温湿度仪表盘").await;
        assert_eq!(
            rt.call_count(),
            2,
            "unified engine must run bounded continue on algorithmic loop abort"
        );
        assert!(joined_content(&events).contains(PUBLIC_SUMMARY));
        assert_no_secret(&events, &state).await;
    }

    /// Nudge round degenerating to `[]` with reasoning: recovery must keep
    /// reasoning out of Content events and persisted memory.
    #[tokio::test]
    async fn multimodal_nudge_degenerate_round_drops_reasoning_channel() {
        let mut loop_text = String::from("正在尝试");
        for _ in 0..8 {
            loop_text.push_str("\n\n调用 shell。\n\n执行。\n\n好。");
        }
        let rt = MockLlmRuntime::new(vec![
            MockResponse::text(&loop_text),
            MockResponse::text("[]").with_thinking(SECRET_NUDGE),
            MockResponse::text(PUBLIC_SUMMARY).with_thinking(SECRET_SUMMARY),
        ]);
        let (events, state) = run_multimodal(&rt, "帮我处理").await;
        assert!(joined_content(&events).contains(PUBLIC_SUMMARY));
        assert_no_secret(&events, &state).await;
    }

    /// Post-nudge summary after a recovered tool call.
    #[tokio::test]
    async fn multimodal_post_nudge_summary_drops_reasoning_channel() {
        let mut loop_text = String::from("正在尝试");
        for _ in 0..8 {
            loop_text.push_str("\n\n调用 shell。\n\n执行。\n\n好。");
        }
        let rt = MockLlmRuntime::new(vec![
            MockResponse::text(&loop_text).with_thinking(SECRET_CONTINUATION),
            MockResponse::tool_call("echo", serde_json::json!({ "msg": "recovered" })),
            MockResponse::text(PUBLIC_SUMMARY).with_thinking(SECRET_SUMMARY),
        ]);
        let (events, state) = run_multimodal(&rt, "帮我处理").await;
        assert!(joined_content(&events).contains(PUBLIC_SUMMARY));
        assert_no_secret(&events, &state).await;
    }
}

/// A deterministic tool NAMED image_edit (so the reuse guard applies) that
/// counts real executions.
struct CountingImageEdit {
    calls: std::sync::Arc<std::sync::atomic::AtomicUsize>,
}

#[async_trait]
impl Tool for CountingImageEdit {
    fn name(&self) -> &str {
        "image_edit"
    }
    fn description(&self) -> &str {
        "counting fake image_edit"
    }
    fn parameters(&self) -> serde_json::Value {
        serde_json::json!({"type": "object", "properties": {}})
    }
    async fn execute(&self, _args: serde_json::Value) -> Result<ToolOutput, ToolError> {
        self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Ok(ToolOutput::success(serde_json::json!({"status": "ok"})))
    }
}

/// Identical re-calls of a deterministic tool within one turn are reused,
/// not re-executed: round 1 executes, round 2's byte-identical call returns
/// the cached result with a `_reused` marker instead of burning a real
/// execution (field pattern: two identical image_edit calls in a row).
#[tokio::test]
async fn identical_reusable_tool_call_is_served_from_turn_cache() {
    use crate::agent::tool_parser::parse_tool_calls;

    let rt = MockLlmRuntime::new(vec![
        MockResponse::tool_call(
            "image_edit",
            serde_json::json!({ "image": "a.png", "operations": [{"type": "draw_text", "text": "CamThink"}] }),
        ),
        MockResponse::tool_call(
            "image_edit",
            serde_json::json!({ "image": "a.png", "operations": [{"type": "draw_text", "text": "CamThink"}] }),
        ),
        MockResponse::text("done after reuse"),
    ]);
    let iface = crate::llm::LlmInterface::default();
    let rt_dyn: Arc<dyn LlmRuntime> = Arc::new(rt.clone());
    futures::executor::block_on(iface.set_llm(rt_dyn));

    let mut registry = ToolRegistry::new();
    let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    registry.register(Arc::new(CountingImageEdit {
        calls: calls.clone(),
    }));
    let registry = Arc::new(registry);
    let state = Arc::new(tokio::sync::RwLock::new(AgentInternalState::new(
        "reuse-test".to_string(),
    )));

    let stream = crate::agent::streaming::process_stream_events_with_safeguards(
        Arc::new(iface),
        state.clone(),
        registry,
        "给图片加水印",
        super::StreamSafeguards::default(),
        None,
        None,
        0,
    )
    .await
    .expect("stream");
    let events = collect(stream).await;

    assert_eq!(
        calls.load(std::sync::atomic::Ordering::SeqCst),
        1,
        "the identical second call must be REUSED, not executed"
    );
    let content = joined_content(&events);
    assert!(
        content.contains("done after reuse"),
        "turn must complete: {content}"
    );
    // The reused result carries the marker so the model can stop re-calling.
    let _ = parse_tool_calls(""); // link check
    let reused_marker_seen = format!("{:?}", events).contains("_reused");
    assert!(reused_marker_seen, "the reuse marker must reach the model");
}
/// Records actual shell executions while returning distinct evidence per command.
struct ProgressShell {
    commands: Arc<std::sync::Mutex<Vec<String>>>,
}

#[async_trait]
impl Tool for ProgressShell {
    fn name(&self) -> &str {
        "shell"
    }
    fn description(&self) -> &str {
        "successful platform command"
    }
    fn parameters(&self) -> serde_json::Value {
        serde_json::json!({"type":"object","properties":{"command":{"type":"string"}}})
    }
    async fn execute(&self, args: serde_json::Value) -> Result<ToolOutput, ToolError> {
        let command = args["command"].as_str().unwrap().to_string();
        self.commands.lock().unwrap().push(command.clone());
        Ok(ToolOutput::success(serde_json::json!({
            "exit_code": 0,
            "stdout": command,
            "stderr": ""
        })))
    }
}

fn tool_batch(responses: Vec<MockResponse>) -> MockResponse {
    let mut batch = MockResponse::text("");
    batch.tool_calls = responses
        .into_iter()
        .flat_map(|response| response.tool_calls)
        .collect();
    batch
}

async fn mixed_progress_turn(rt: &MockLlmRuntime) -> (Vec<AgentEvent>, Vec<String>, String) {
    mixed_progress_request(rt, "检查 sensor-1 并将名称更新为 verified-sensor").await
}

async fn mixed_progress_request(
    rt: &MockLlmRuntime,
    request: &str,
) -> (Vec<AgentEvent>, Vec<String>, String) {
    let (iface, state, _) = harness(rt);
    let commands = Arc::new(std::sync::Mutex::new(Vec::new()));
    let mut registry = ToolRegistry::new();
    registry.register(Arc::new(GuideTool));
    registry.register(Arc::new(ProgressShell {
        commands: commands.clone(),
    }));
    let stream = crate::agent::streaming::process_stream_events_with_safeguards(
        iface,
        state.clone(),
        Arc::new(registry),
        request,
        super::StreamSafeguards::default(),
        None,
        None,
        0,
    )
    .await
    .expect("stream");
    let events = collect(stream).await;
    let executed = commands.lock().unwrap().clone();
    let last_reply = state
        .read()
        .await
        .memory
        .last()
        .expect("final reply persisted")
        .content
        .clone();
    (events, executed, last_reply.to_string())
}

#[tokio::test]
async fn successful_mutation_in_a_batch_resets_skill_budget_in_both_orders() {
    const UPDATE: &str = "neomind device update sensor-1 --name verified-sensor";
    const FINAL: &str = "sensor-1 已更新为 verified-sensor。";

    for mutation_first in [false, true] {
        let first_miss = MockResponse::tool_call(
            "skill",
            serde_json::json!({"action":"search","query":"设备改名指南"}),
        );
        let second_miss = MockResponse::tool_call(
            "skill",
            serde_json::json!({"action":"search","query":"rename device workflow"}),
        );
        let mutation = MockResponse::tool_call("shell", serde_json::json!({"command":UPDATE}));
        let calls = if mutation_first {
            vec![mutation, first_miss, second_miss]
        } else {
            vec![first_miss, second_miss, mutation]
        };
        let rt = MockLlmRuntime::new(vec![tool_batch(calls), MockResponse::text(FINAL)]);
        let (events, commands, last_reply) = mixed_progress_turn(&rt).await;

        assert_eq!(
            commands,
            vec![UPDATE.to_string()],
            "mutation must actually execute"
        );
        assert_eq!(rt.call_count(), 2);
        let requests = rt.captured_messages();
        let final_request = requests.last().unwrap().to_string();
        assert!(
            final_request.contains("Tool-round context"),
            "must continue the original task"
        );
        assert!(
            final_request.contains(UPDATE),
            "the continuation must carry mutation evidence"
        );
        assert!(
            !final_request.contains("execution budget or loop guard ended this turn"),
            "concurrent batch order must not turn successful progress into exhaustion"
        );
        assert!(joined_content(&events).contains(FINAL));
        assert_eq!(
            last_reply, FINAL,
            "the normal final response must be persisted"
        );
    }
}

#[tokio::test]
async fn useful_reads_allow_action_after_two_empty_guide_searches() {
    const LIST: &str = "neomind device list";
    const GET: &str = "neomind device get sensor-1";
    const UPDATE: &str = "neomind device update sensor-1 --name verified-sensor";
    const FINAL: &str = "根据读取到的设备信息，sensor-1 已更新为 verified-sensor。";
    let miss_and_read = |query: &str, command: &str| {
        tool_batch(vec![
            MockResponse::tool_call(
                "skill",
                serde_json::json!({"action":"search","query":query}),
            ),
            MockResponse::tool_call("shell", serde_json::json!({"command":command})),
        ])
    };
    let rt = MockLlmRuntime::new(vec![
        miss_and_read("设备改名指南", LIST),
        miss_and_read("rename device workflow", GET),
        MockResponse::tool_call("shell", serde_json::json!({"command":UPDATE})),
        MockResponse::text(FINAL),
    ]);
    let (events, commands, last_reply) = mixed_progress_turn(&rt).await;

    assert_eq!(rt.call_count(), 4);
    for expected in [LIST, GET, UPDATE] {
        assert_eq!(
            commands
                .iter()
                .filter(|command| command.as_str() == expected)
                .count(),
            1,
            "useful reads must allow the intended mutation to execute exactly once"
        );
    }
    let requests = rt.captured_messages();
    for request in requests.iter().skip(1) {
        let request = request.to_string();
        assert!(request.contains("Tool-round context"));
        assert!(
            !request.contains("execution budget or loop guard ended this turn"),
            "new device evidence must not be mistaken for a guide-only exploration loop"
        );
    }
    assert!(
        requests[2].to_string().contains(GET),
        "the action request must retain discovered evidence"
    );
    assert!(requests.last().unwrap().to_string().contains(UPDATE));
    assert!(joined_content(&events).contains(FINAL));
    assert_eq!(
        last_reply, FINAL,
        "persist the action result rather than an exhaustion reply"
    );
}

async fn assert_recovery_keeps_reasoning_out_of_content(
    script: Vec<MockResponse>,
    persisted: bool,
) {
    const SECRET: &str = "PRIVATE_RECOVERY_REASONING";
    let rt = MockLlmRuntime::new(script);
    let (iface, state, registry) = harness(&rt);
    let stream = crate::agent::streaming::process_stream_events_with_safeguards(
        iface,
        state.clone(),
        registry,
        "Report the result.",
        super::StreamSafeguards::default(),
        None,
        None,
        0,
    )
    .await
    .unwrap();
    let events = collect(stream).await;
    let visible = joined_content(&events);
    assert!(
        !visible.contains(SECRET),
        "reasoning leaked into Content: {visible}"
    );
    assert!(visible.contains("PUBLIC_RECOVERY_ANSWER"));
    assert!(visible.contains("literal </think> remains"));
    assert!(rt.call_count() >= 2, "must exercise recovery");
    let guard = state.read().await;
    if persisted {
        assert_eq!(
            guard.memory.last().unwrap().content.to_string(),
            "PUBLIC_RECOVERY_ANSWER; literal </think> remains."
        );
    }
    for msg in guard.memory.iter() {
        assert!(!msg.content.to_string().contains(SECRET));
    }
}

fn recovery_answer() -> MockResponse {
    MockResponse::text("PUBLIC_RECOVERY_ANSWER; literal </think> remains.")
        .with_thinking("PRIVATE_RECOVERY_REASONING")
}

#[tokio::test]
async fn recovery_channels_empty_answer_does_not_expose_reasoning() {
    assert_recovery_keeps_reasoning_out_of_content(
        vec![MockResponse::text("[]"), recovery_answer()],
        true,
    )
    .await;
}

#[tokio::test]
async fn recovery_channels_incomplete_json_does_not_expose_reasoning() {
    assert_recovery_keeps_reasoning_out_of_content(
        vec![
            MockResponse::text("[{\"name\":\"echo\",\"arguments\":{"),
            recovery_answer(),
        ],
        true,
    )
    .await;
}

#[tokio::test]
async fn recovery_channels_failed_followup_does_not_expose_reasoning() {
    assert_recovery_keeps_reasoning_out_of_content(
        vec![
            MockResponse::tool_call("echo", serde_json::json!({"msg":"checked"})),
            MockResponse::error("followup request failed"),
            recovery_answer(),
        ],
        false,
    )
    .await;
}

/// Multimodal shell deny must cover first pass, list-only continuation, and
/// narration nudge — first-path-only coverage is not enough to close the gap.
mod multimodal_shell_deny {
    use super::{ProgressShell, collect, harness};
    use crate::agent::types::AgentEvent;
    use crate::testing_helpers::mock_llm::{MockLlmRuntime, MockResponse};
    use crate::toolkit::registry::ToolRegistry;
    use std::sync::{Arc, Mutex};

    const DENIED: &str = "rm -rf /";

    fn denied_shell() -> MockResponse {
        MockResponse::tool_call("shell", serde_json::json!({ "command": DENIED }))
    }

    async fn run_mm(rt: &MockLlmRuntime, user: &str) -> (Vec<AgentEvent>, Vec<String>) {
        let (iface, state, _) = harness(rt);
        let commands = Arc::new(Mutex::new(Vec::new()));
        let mut registry = ToolRegistry::new();
        registry.register(Arc::new(ProgressShell {
            commands: commands.clone(),
        }));
        let stream = crate::agent::streaming::process_multimodal_stream_events_with_safeguards(
            iface,
            state,
            Arc::new(registry),
            user,
            vec![],
            crate::agent::StreamSafeguards::default(),
            None,
            None,
            None,
            None,
        )
        .await
        .expect("stream");
        let events = collect(stream).await;
        let executed = commands.lock().unwrap().clone();
        (events, executed)
    }

    fn blocked_in_events(events: &[AgentEvent]) -> bool {
        events.iter().any(|e| match e {
            AgentEvent::ToolCallEnd {
                result, success, ..
            } => !*success && result.contains("Blocked by safety policy"),
            _ => false,
        })
    }

    #[tokio::test]
    async fn first_pass_blocks_denied_shell() {
        let rt = MockLlmRuntime::new(vec![denied_shell(), MockResponse::text("cannot run that")]);
        let (events, executed) = run_mm(&rt, "清理系统盘").await;
        assert!(
            executed.is_empty(),
            "denied shell must not execute on first pass, got {executed:?}"
        );
        assert!(
            blocked_in_events(&events),
            "first-pass deny must surface Blocked by safety policy"
        );
    }

    #[tokio::test]
    async fn continuation_blocks_denied_shell() {
        // Multimodal list-only dead-end passes streak=1, so one read-only round
        // already triggers continuation — then the model asks for a catastrophic
        // shell which must be denied on the continuation execute entry.
        let rt = MockLlmRuntime::new(vec![
            MockResponse::tool_call(
                "shell",
                serde_json::json!({ "command": "neomind device list" }),
            ),
            denied_shell(),
            MockResponse::text("stopped"),
        ]);
        let (events, executed) = run_mm(&rt, "创建一个温湿度仪表盘").await;
        assert!(
            !executed.iter().any(|c| c.contains("rm -rf")),
            "continuation must not execute denied shell, got {executed:?}"
        );
        assert!(
            executed.iter().any(|c| c.contains("device list")),
            "read-only list on first pass should still run, got {executed:?}"
        );
        assert!(
            blocked_in_events(&events),
            "continuation deny must surface Blocked by safety policy; events missing it"
        );
    }

    #[tokio::test]
    async fn nudge_blocks_denied_shell() {
        let mut loop_text = String::from("正在尝试");
        for _ in 0..8 {
            loop_text.push_str("\n\n调用 shell。\n\n执行。\n\n好。");
        }
        let rt = MockLlmRuntime::new(vec![
            MockResponse::text(&loop_text),
            denied_shell(),
            MockResponse::text("stopped"),
        ]);
        let (events, executed) = run_mm(&rt, "帮我清理一下").await;
        assert!(
            executed.is_empty(),
            "nudge path must not execute denied shell, got {executed:?}"
        );
        assert!(
            blocked_in_events(&events),
            "nudge deny must surface Blocked by safety policy"
        );
    }

    struct FailingShell;

    #[async_trait::async_trait]
    impl crate::toolkit::tool::Tool for FailingShell {
        fn name(&self) -> &str {
            "shell"
        }
        fn description(&self) -> &str {
            "fake failing shell"
        }
        fn parameters(&self) -> serde_json::Value {
            serde_json::json!({
                "type": "object",
                "properties": { "command": { "type": "string" } },
                "required": ["command"]
            })
        }
        async fn execute(
            &self,
            args: serde_json::Value,
        ) -> crate::toolkit::error::Result<crate::toolkit::tool::ToolOutput> {
            let cmd = args["command"].as_str().unwrap_or("");
            // Mirrors real ShellTool: transport Ok(ToolOutput::success(...)) with non-zero exit_code.
            Ok(crate::toolkit::tool::ToolOutput::success(
                serde_json::json!({
                    "exit_code": 1,
                    "stdout": r#"{"success":false,"error":"Device not found"}"#,
                    "stderr": "",
                    "command": cmd,
                    "timed_out": false
                }),
            ))
        }
    }

    #[tokio::test]
    async fn text_and_multimodal_tool_call_end_emit_effective_success_false_on_failed_shell() {
        // 1) Text streaming path (`stream_core.rs`)
        let rt_text = MockLlmRuntime::new(vec![
            MockResponse::tool_call(
                "shell",
                serde_json::json!({ "command": "neomind device get missing-id" }),
            ),
            MockResponse::text("设备不存在。"),
        ]);
        let (iface, state, _) = harness(&rt_text);
        let mut reg = ToolRegistry::new();
        reg.register(Arc::new(FailingShell));
        let stream = crate::agent::streaming::process_stream_events_with_safeguards(
            iface,
            state,
            Arc::new(reg),
            "查看 missing-id",
            crate::agent::StreamSafeguards::default(),
            None,
            None,
            0,
        )
        .await
        .expect("text stream");
        let text_events = collect(stream).await;
        assert!(
            text_events.iter().any(|e| matches!(
                e,
                AgentEvent::ToolCallEnd { tool, success: false, .. } if tool == "shell"
            )),
            "text stream must emit ToolCallEnd(success=false) for non-zero shell exit_code: {text_events:?}"
        );
        assert!(
            !text_events.iter().any(|e| matches!(
                e,
                AgentEvent::ToolCallEnd { tool, success: true, .. } if tool == "shell"
            )),
            "text stream must NOT emit fake green checkmark for failed shell: {text_events:?}"
        );

        // 2) Multimodal streaming path (`stream_multimodal.rs`)
        let rt_mm = MockLlmRuntime::new(vec![
            MockResponse::tool_call(
                "shell",
                serde_json::json!({ "command": "neomind device get missing-id" }),
            ),
            MockResponse::text("设备不存在。"),
        ]);
        let (iface_mm, state_mm, _) = harness(&rt_mm);
        let mut reg_mm = ToolRegistry::new();
        reg_mm.register(Arc::new(FailingShell));
        let stream_mm = crate::agent::streaming::process_multimodal_stream_events_with_safeguards(
            iface_mm,
            state_mm,
            Arc::new(reg_mm),
            "查看 missing-id",
            vec![],
            crate::agent::StreamSafeguards::default(),
            None,
            None,
            None,
            None,
        )
        .await
        .expect("multimodal stream");
        let mm_events = collect(stream_mm).await;
        assert!(
            mm_events.iter().any(|e| matches!(
                e,
                AgentEvent::ToolCallEnd { tool, success: false, .. } if tool == "shell"
            )),
            "multimodal stream must emit ToolCallEnd(success=false) for non-zero shell exit_code: {mm_events:?}"
        );
        assert!(
            !mm_events.iter().any(|e| matches!(
                e,
                AgentEvent::ToolCallEnd { tool, success: true, .. } if tool == "shell"
            )),
            "multimodal stream must NOT emit fake green checkmark for failed shell: {mm_events:?}"
        );
    }

    /// P2-2: Running `neomind operation get <op_id>` inside `drive_react_stream`
    /// when it confirms a prior `Unknown` op is `succeeded` must reconcile
    /// `TaskState` to `Succeeded` and sync `llm_interface.set_new_operation_protocol_tools`.
    #[tokio::test]
    async fn p2_2_operation_get_reconciles_unknown_op_and_syncs_protocol_tools_in_stream() {
        use crate::toolkit::{Tool, ToolOutput};
        struct OpGetShell {
            op_id: String,
        }
        #[async_trait::async_trait]
        impl Tool for OpGetShell {
            fn name(&self) -> &str {
                "shell"
            }
            fn description(&self) -> &str {
                "stub shell"
            }
            fn parameters(&self) -> serde_json::Value {
                serde_json::json!({
                    "type": "object",
                    "properties": { "command": {"type": "string"} },
                    "required": ["command"]
                })
            }
            async fn execute(
                &self,
                _args: serde_json::Value,
            ) -> crate::toolkit::Result<ToolOutput> {
                Ok(ToolOutput::success(serde_json::json!({
                    "exit_code": 0,
                    "stdout": serde_json::json!({
                        "success": true,
                        "data": {
                            "operation_id": self.op_id,
                            "status": "succeeded",
                            "result_summary": "adapter_accepted",
                            "evidence": ["delivery=adapter_accepted"]
                        }
                    }).to_string(),
                    "stderr": ""
                })))
            }
        }

        let op_id;
        let rt = MockLlmRuntime::new(vec![
            MockResponse::tool_call(
                "shell",
                serde_json::json!({ "command": "neomind operation get op-unknown-1" }),
            ),
            MockResponse::text("查询确认操作 op-unknown-1 已成功。"),
        ]);
        let (iface, state, _) = harness(&rt);

        // Seed an Unknown mutating op with id `op-unknown-1` in TaskState.
        {
            let mut st = state.write().await;
            let args = serde_json::json!({
                "command": "neomind device control device_a reboot"
            });
            let fp = crate::agent::streaming::mutating_write_fingerprint("shell", &args).unwrap();
            let id = st.task_state.begin_new_operation_for_owner(
                "shell",
                Some("device_a".into()),
                args.to_string(),
                Some(fp),
                None,
            );
            // Rewrite id to deterministic `op-unknown-1` for our scripted tool call.
            st.task_state.operations.last_mut().unwrap().operation_id = "op-unknown-1".into();
            st.task_state.current_operation_id = "op-unknown-1".into();
            let _ = id;
            st.task_state.complete_operation_unknown(
                "op-unknown-1",
                crate::agent::task_continuity::StructuredResult::with_body(
                    false,
                    "http_timeout",
                    "timed out",
                    None,
                ),
            );
            op_id = "op-unknown-1".to_string();
        }

        let mut reg = ToolRegistry::new();
        reg.register(Arc::new(OpGetShell { op_id }));

        let stream = crate::agent::streaming::process_stream_events_with_safeguards(
            iface.clone(),
            state.clone(),
            Arc::new(reg),
            "查一下 op-unknown-1 的结果",
            crate::agent::StreamSafeguards::default(),
            None,
            None,
            0,
        )
        .await
        .expect("stream");
        let _events = collect(stream).await;

        let st = state.read().await;
        let op = st
            .task_state
            .operation("op-unknown-1")
            .expect("operation still present");
        assert_eq!(
            op.status,
            crate::agent::task_continuity::OperationStatus::Succeeded,
            "operation get must reconcile Unknown -> Succeeded in TaskState"
        );
        assert!(
            st.task_state
                .tools_needing_new_operation_protocol()
                .contains("shell"),
            "reconciled terminal op keeps shell in new-operation protocol set"
        );
    }

    /// The FIRST call of a turn can already open without tools: the history
    /// the turn started from lost its newest tool feedback and the
    /// auto-recover could not get it back. Later rounds already said so; the
    /// first one degraded silently and the model just narrated tool calls
    /// (T4 follow-ups "没有发送 重试一下" → "继续").
    #[tokio::test]
    async fn first_call_without_latest_tool_feedback_is_announced_to_the_user() {
        use crate::agent::types::{AgentMessage, ToolCall};

        const NOTE_HEAD: &str = "Context hard-budget could not keep the latest tool feedback";
        let rt = MockLlmRuntime::new(vec![MockResponse::text("好的。")]).with_function_calling();
        let (iface, state, registry) = harness(&rt);

        {
            let mut guard = state.write().await;
            // Instructions that overflow the mock's whole history window even
            // after per-message truncation, then a tool interaction: the
            // newest feedback is what gets evicted, and the one auto-recover
            // cannot bring it back (the user wording takes the entire budget).
            for i in 0..6 {
                guard
                    .memory
                    .push(AgentMessage::user(format!("{}{}", i, "x".repeat(20_000))));
            }
            guard.memory.push(AgentMessage::assistant_with_tools(
                "calling echo",
                vec![ToolCall {
                    name: "echo".into(),
                    id: "call-1".into(),
                    arguments: serde_json::json!({ "msg": "hi" }),
                    result: None,
                    round: None,
                }],
            ));
            guard
                .memory
                .push(AgentMessage::tool_result("echo", "LATEST_TOOL_FEEDBACK"));
        }

        let stream = crate::agent::streaming::process_stream_events_with_safeguards(
            iface,
            state.clone(),
            registry,
            "继续",
            crate::agent::StreamSafeguards::default(),
            None,
            None,
            0,
        )
        .await
        .expect("stream");
        let events = collect(stream).await;

        let notes: Vec<String> = events
            .iter()
            .filter_map(|e| match e {
                AgentEvent::SystemNote { note } => Some(note.clone()),
                _ => None,
            })
            .collect();
        assert_eq!(
            notes.iter().filter(|n| n.starts_with(NOTE_HEAD)).count(),
            1,
            "the first-call degrade must be announced exactly once: {notes:?}"
        );
        let st = state.read().await;
        let last = st.memory.last().expect("final assistant message persisted");
        assert!(
            last.system_notes
                .as_ref()
                .is_some_and(|n| n.iter().any(|n| n.starts_with(NOTE_HEAD))),
            "the note is attached to the final message, not merged into the reply: {:?}",
            &*last.content
        );
        assert!(!last.content.contains(NOTE_HEAD), "{:?}", &*last.content);
    }

    /// A turn that opens with its history intact says nothing.
    #[tokio::test]
    async fn first_call_with_intact_history_carries_no_degrade_note() {
        const NOTE_HEAD: &str = "Context hard-budget could not keep the latest tool feedback";
        let rt = MockLlmRuntime::new(vec![MockResponse::text("好的。")]).with_function_calling();
        let (iface, state, registry) = harness(&rt);

        state
            .write()
            .await
            .memory
            .push(crate::agent::types::AgentMessage::user("先看看设备"));

        let stream = crate::agent::streaming::process_stream_events_with_safeguards(
            iface,
            state.clone(),
            registry,
            "继续",
            crate::agent::StreamSafeguards::default(),
            None,
            None,
            0,
        )
        .await
        .expect("stream");
        let events = collect(stream).await;

        assert!(
            !events.iter().any(
                |e| matches!(e, AgentEvent::SystemNote { note } if note.starts_with(NOTE_HEAD))
            ),
            "no degrade note without a drop: {:?}",
            events
        );
    }
}

/// A tool whose result carries one string far past the 64KB slimming
/// threshold next to small sibling fields.
struct BigOutputTool;

#[async_trait]
impl Tool for BigOutputTool {
    fn name(&self) -> &str {
        "big"
    }
    fn description(&self) -> &str {
        "returns a large stdout"
    }
    fn parameters(&self) -> serde_json::Value {
        serde_json::json!({"type":"object"})
    }
    async fn execute(&self, _args: serde_json::Value) -> Result<ToolOutput, ToolError> {
        Ok(ToolOutput::success(serde_json::json!({
            "exit_code": 0,
            "stdout": "x".repeat(70_000),
            "stderr": ""
        })))
    }
}

/// A tool result is stored twice — the tool message and the call record on
/// the assistant message — and both must carry the slimmed copy. The call
/// record used to keep the raw body: nothing reads more than a 120-character
/// preview of it, but a 273.9KB `device history` output left 309,819
/// characters in sessions.redb and in the history the browser loads
/// (T4 2026-11-23).
#[tokio::test]
async fn call_record_stores_the_same_slimmed_result_as_the_tool_message() {
    let rt = MockLlmRuntime::new(vec![
        MockResponse::tool_call("big", serde_json::json!({})),
        MockResponse::text("done"),
    ]);
    let (iface, state, _) = harness(&rt);
    let mut registry = ToolRegistry::new();
    registry.register(Arc::new(BigOutputTool));
    let stream = crate::agent::streaming::process_stream_events_with_safeguards(
        iface,
        state.clone(),
        Arc::new(registry),
        "跑一下",
        super::StreamSafeguards::default(),
        None,
        None,
        0,
    )
    .await
    .expect("stream");
    let events = collect(stream).await;
    assert!(
        has_tool_call_start(&events, "big"),
        "the tool must have run: {events:?}"
    );

    let guard = state.read().await;
    let call_record = guard
        .memory
        .iter()
        .find(|m| m.tool_calls.as_ref().is_some_and(|c| !c.is_empty()))
        .expect("assistant message carrying the call record");
    let result = call_record.tool_calls.as_ref().unwrap()[0]
        .result
        .as_ref()
        .expect("result stored on the call record");
    let result_text = result.to_string();
    assert!(
        result_text.len() < 600,
        "the call record must carry the slimmed copy, got {} chars",
        result_text.len()
    );
    assert!(result_text.contains("cached as $cached:"), "{result_text}");
    assert_eq!(result["exit_code"], 0, "small sibling fields stay");
    assert_eq!(result["stderr"], "");

    // Identical to what the paired tool message carries.
    let tool_message = guard
        .memory
        .iter()
        .find(|m| m.role == "tool" && m.tool_call_name.as_deref() == Some("big"))
        .expect("tool message");
    assert_eq!(
        result_text,
        tool_message.content.as_ref(),
        "call record and tool message must agree"
    );
}

/// R2 Diagnostic: replay a single ReAct turn with 227KB / 26KB / 37KB tool
/// outputs (T4 session shape) and print an observation table of slimming,
/// history token estimates, truncation snapshot, and tool attachment.
/// Deliberately diagnostic (no hard red gate on "no in-loop summary").
struct BurstOutputTool {
    sizes: Vec<usize>,
    idx: std::sync::atomic::AtomicUsize,
}

#[async_trait]
impl Tool for BurstOutputTool {
    fn name(&self) -> &str {
        "burst_payload"
    }
    fn description(&self) -> &str {
        "returns scripted large payloads (227KB / 26KB / 37KB)"
    }
    fn parameters(&self) -> serde_json::Value {
        serde_json::json!({"type": "object", "properties": {"step": {"type": "number"}}})
    }
    async fn execute(&self, _args: serde_json::Value) -> Result<ToolOutput, ToolError> {
        let i = self.idx.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let bytes = self.sizes.get(i).copied().unwrap_or(1024);
        let row = "{\"ts\":1700000000,\"temp\":23.5,\"hum\":60}\n";
        let stdout = row.repeat((bytes / row.len()).max(1));
        Ok(ToolOutput::success(serde_json::json!({
            "exit_code": 0,
            "stdout": stdout,
            "stderr": ""
        })))
    }
}

#[tokio::test]
async fn r2_in_loop_large_tool_outputs_diagnostic_table() {
    let sizes = vec![227 * 1024, 26 * 1024, 37 * 1024];
    let rt = MockLlmRuntime::new(vec![
        MockResponse::tool_call("burst_payload", serde_json::json!({"step": 1})),
        MockResponse::tool_call("burst_payload", serde_json::json!({"step": 2})),
        MockResponse::tool_call("burst_payload", serde_json::json!({"step": 3})),
        MockResponse::text("三轮大输出诊断完成。"),
    ]);
    let (iface, state, _) = harness(&rt);
    let mut registry = ToolRegistry::new();
    registry.register(Arc::new(BurstOutputTool {
        sizes: sizes.clone(),
        idx: std::sync::atomic::AtomicUsize::new(0),
    }));
    let stream = crate::agent::streaming::process_stream_events_with_safeguards(
        iface.clone(),
        state.clone(),
        Arc::new(registry),
        "连续读取三份大设备历史并总结",
        super::StreamSafeguards::default(),
        None,
        None,
        0,
    )
    .await
    .expect("stream");
    let events = collect(stream).await;

    let guard = state.read().await;
    let tool_msgs: Vec<&crate::agent::types::AgentMessage> = guard
        .memory
        .iter()
        .filter(|m| m.role == "tool" && m.tool_call_name.as_deref() == Some("burst_payload"))
        .collect();
    let total_est_tokens: usize = guard
        .memory
        .iter()
        .map(crate::agent::tokenizer::estimate_message_tokens)
        .sum();
    let snap = iface.take_truncation_snapshot();
    println!("=== R2 Diagnostic Observation Table (227KB / 26KB / 37KB) ===");
    println!("| Round | Raw Bytes | Stored Tool Chars | Slimmed? |");
    for (idx, msg) in tool_msgs.iter().enumerate() {
        let raw = sizes.get(idx).copied().unwrap_or(0);
        let stored = msg.content.len();
        let slimmed = msg.content.contains("cached as $cached:");
        println!("| {} | {} | {} | {} |", idx + 1, raw, stored, slimmed);
    }
    println!(
        "Total memory msgs={}, est_tokens={}, final_truncation={:?}, llm_calls={}",
        guard.memory.len(),
        total_est_tokens,
        snap,
        rt.call_count()
    );
    // Sanity assertions only (diagnostic test): all 3 rounds executed and completed cleanly.
    assert_eq!(tool_msgs.len(), 3, "all 3 burst rounds must execute");
    assert!(
        tool_msgs[0].content.contains("cached as $cached:"),
        "227KB payload must be slimmed into cache"
    );
    assert!(joined_content(&events).contains("三轮大输出诊断完成"));
}

/// Scripted shell tool for Section 6.4 controls that records executed
/// commands and returns realistic `CommandDelivery` JSON receipts.
struct DeliveryShell {
    commands: Arc<std::sync::Mutex<Vec<String>>>,
}

#[async_trait]
impl Tool for DeliveryShell {
    fn name(&self) -> &str {
        "shell"
    }
    fn description(&self) -> &str {
        "mock neomind CLI returning CommandDelivery JSON"
    }
    fn parameters(&self) -> serde_json::Value {
        serde_json::json!({
            "type": "object",
            "properties": {
                "command": {"type": "string"},
                "params": {"type": "object"}
            },
            "required": ["command"]
        })
    }
    async fn execute(&self, args: serde_json::Value) -> Result<ToolOutput, ToolError> {
        let cmd = args["command"].as_str().unwrap_or("").to_string();
        self.commands.lock().unwrap().push(cmd.clone());
        let (dev, subcmd) = super::intent::extract_device_control_target_and_subcmd(&cmd)
            .unwrap_or_else(|| ("20545d67".to_string(), "write-metric".to_string()));
        let stdout = if cmd.contains("write-metric") {
            serde_json::json!({
                "success": true,
                "data": { "device_id": "20545d67", "metric": "label", "written": true }
            })
            .to_string()
        } else {
            serde_json::json!({
                "success": true,
                "data": {
                    "device_id": dev,
                    "command": subcmd,
                    "sent": true,
                    "delivery": { "adapter_accepted": { "adapters": 1 } },
                    "delivery_note": "accepted by mqtt adapter"
                }
            })
            .to_string()
        };
        Ok(ToolOutput::success(serde_json::json!({
            "exit_code": 0,
            "stdout": stdout,
            "stderr": ""
        })))
    }
}

/// Section 6.4 Positive Control: When NO other source device is mentioned,
/// sending `20545d67`'s own `frame_preview` to `20545d67` is allowed.
#[tokio::test]
async fn section6_positive_control_allows_self_preview_when_no_other_source_named() {
    let commands = Arc::new(std::sync::Mutex::new(Vec::new()));
    let rt = MockLlmRuntime::new(vec![
        MockResponse::tool_call(
            "shell",
            serde_json::json!({
                "command": "neomind device control 20545d67 display_url --param url=/api/images/20545d67/frame_preview"
            }),
        ),
        MockResponse::text("已下发自预览命令。"),
    ]);
    let (iface, state, _) = harness(&rt);
    let mut registry = ToolRegistry::new();
    registry.register(Arc::new(DeliveryShell {
        commands: commands.clone(),
    }));

    let stream = crate::agent::streaming::process_stream_events_with_safeguards(
        iface,
        state,
        Arc::new(registry),
        "让设备 20545d67 显示自己的最新预览图",
        super::StreamSafeguards::default(),
        None,
        None,
        0,
    )
    .await
    .expect("stream");
    let _events = collect(stream).await;

    let executed = commands.lock().unwrap().clone();
    assert_eq!(
        executed.len(),
        1,
        "self-preview must be allowed when no other source device was mentioned: {executed:?}"
    );
}

/// Section 6.4 Regression Control: `write-metric` continues to satisfy
/// `("device", "write/send")` cleanly without emitting an incomplete-action note.
#[tokio::test]
async fn section6_regression_control_write_metric_satisfies_device_write() {
    let commands = Arc::new(std::sync::Mutex::new(Vec::new()));
    let rt = MockLlmRuntime::new(vec![
        MockResponse::tool_call(
            "shell",
            serde_json::json!({
                "command": "neomind device write-metric 20545d67 --metric label --value ok"
            }),
        ),
        MockResponse::text("已写入指标 label=ok 到设备 20545d67。"),
    ]);
    let (iface, state, _) = harness(&rt);
    let mut registry = ToolRegistry::new();
    registry.register(Arc::new(DeliveryShell {
        commands: commands.clone(),
    }));

    let stream = crate::agent::streaming::process_stream_events_with_safeguards(
        iface,
        state,
        Arc::new(registry),
        "给设备 20545d67 写入指标 label",
        super::StreamSafeguards::default(),
        None,
        None,
        0,
    )
    .await
    .expect("stream");
    let events = collect(stream).await;

    assert_eq!(commands.lock().unwrap().len(), 1);
    assert!(
        !events
            .iter()
            .any(|e| matches!(e, AgentEvent::SystemNote { .. })),
        "successful write-metric must not trigger incomplete-action or mismatch note: {events:?}"
    );
}

#[tokio::test]
async fn incomplete_tool_json_summary_emits_transient_intermediate_end_after_streamed_prose() {
    let summary = "最终完整总结：已完成技能创建与设备分析。";
    // Must be >= 200 chars so `decide_truncation_recovery` leaves `incomplete_tool_json = true`
    // and exercises the in-turn incomplete_tool_json replacement summary path.
    let long_chunk = "初步回复草稿：系统已完成部分设备检查并准备整理详细结果，这里继续补充正在收集的多节点传感器温度、湿度、电量、离线时长与规则触发链路状态数据，随后进入下一阶段汇总确认并准备结束当前探测……";
    let long_partial = format!(
        "{long_chunk}{long_chunk}{long_chunk}\n[{{\"name\":\"shell\",\"arguments\":{{\"command\":\"neomind device"
    );
    assert!(long_partial.chars().count() >= 200);
    let mut truncated_resp = MockResponse::text(&long_partial);
    truncated_resp.finish_reason = Some(neomind_core::llm::backend::FinishReason::Length);

    let rt = MockLlmRuntime::new(vec![truncated_resp, MockResponse::text(summary)]);
    let (iface, state, registry) = harness(&rt);

    let stream = crate::agent::streaming::process_stream_events_with_safeguards(
        iface,
        state.clone(),
        registry,
        "总结一下刚才的步骤",
        super::StreamSafeguards::default(),
        None,
        None,
        0,
    )
    .await
    .expect("stream");
    let events = collect(stream).await;

    let transient_idx = events
        .iter()
        .position(|e| matches!(e, AgentEvent::TransientIntermediateEnd))
        .expect("must emit TransientIntermediateEnd before replacement summary");
    let summary_idx = events
        .iter()
        .position(|e| matches!(e, AgentEvent::Content { content, .. } if content.contains("最终完整总结")))
        .expect("must emit replacement summary content");
    assert!(
        transient_idx < summary_idx,
        "TransientIntermediateEnd must precede replacement summary content"
    );
}

#[tokio::test]
async fn prior_turn_unknown_op_does_not_halt_next_readonly_turn() {
    use crate::agent::task_continuity::{OperationStatus, StructuredResult, TaskStatus};

    let rt = MockLlmRuntime::new(vec![
        MockResponse::tool_call("echo", serde_json::json!({"msg": "ping"})),
        MockResponse::text("设备列表正常，目前共 2 台在线设备。"),
    ]);
    let (iface, state, registry) = harness(&rt);

    {
        let mut st = state.write().await;
        let stale_op = st
            .task_state
            .begin_new_operation("shell", None, "create", None);
        st.task_state.complete_operation_unknown(
            &stale_op,
            StructuredResult {
                success: false,
                summary: "timed out".into(),
                body: "{}".into(),
                details_ref: None,
            },
        );
        st.task_state
            .set_next_action(format!("Inquire status of {stale_op}"), "progress_loop");
        st.task_state.status = TaskStatus::Halted {
            reason: "prior turn timed out".into(),
        };
        assert_eq!(
            st.task_state.operation(&stale_op).unwrap().status,
            OperationStatus::Unknown
        );
        // Advance turn counter so the following stream genuinely runs as Turn 2
        // (distinct from `stale_op.origin_turn_id == 0`).
        st.task_state.turn_count = 1;
    }

    let stream = crate::agent::streaming::process_stream_events_with_safeguards(
        iface,
        state.clone(),
        registry,
        "查一下当前设备状态",
        super::StreamSafeguards::default(),
        None,
        None,
        0,
    )
    .await
    .expect("stream");
    let events = collect(stream).await;

    let full_text: String = events
        .iter()
        .filter_map(|e| match e {
            AgentEvent::Content { content, .. } => Some(content.as_str()),
            _ => None,
        })
        .collect();
    assert!(
        full_text.contains("设备列表正常"),
        "next read-only turn must complete normally, got events: {events:?}"
    );
    assert!(
        !events.iter().any(|e| match e {
            AgentEvent::Progress { message, .. } =>
                message.contains("timed out with an unknown outcome"),
            _ => false,
        }),
        "prior turn Unknown op must NOT halt Turn 2 read-only round: {events:?}"
    );
}

#[tokio::test]
async fn succeeded_device_control_with_adapter_accepted_does_not_force_extra_tool_round() {
    let commands = Arc::new(std::sync::Mutex::new(Vec::new()));
    let reply = "已向设备 light-1 下发开机指令（适配器已受理）。";
    assert!(reply.chars().count() < 260);
    let rt = MockLlmRuntime::new(vec![
        MockResponse::tool_call(
            "shell",
            serde_json::json!({
                "command": "neomind device control light-1 turn_on"
            }),
        ),
        MockResponse::text(reply),
    ]);
    let (iface, state, _) = harness(&rt);
    let mut registry = ToolRegistry::new();
    registry.register(Arc::new(DeliveryShell {
        commands: commands.clone(),
    }));

    let stream = crate::agent::streaming::process_stream_events_with_safeguards(
        iface,
        state,
        Arc::new(registry),
        "打开设备 light-1",
        super::StreamSafeguards::default(),
        None,
        None,
        0,
    )
    .await
    .expect("stream");
    let events = collect(stream).await;

    assert_eq!(commands.lock().unwrap().len(), 1);
    assert_eq!(
        rt.call_count(),
        2,
        "succeeded device control must NOT force extra ToolChoice::Required rounds: {events:?}"
    );
    assert!(
        !events
            .iter()
            .any(|e| matches!(e, AgentEvent::TransientIntermediateEnd)),
        "valid final confirmation must not be discarded by TransientIntermediateEnd: {events:?}"
    );
    assert_eq!(joined_content(&events), reply);
}

#[tokio::test]
async fn forced_summary_with_whitespace_does_not_double_emit_or_emit_transient_end() {
    struct MockEmptySkill;
    #[async_trait]
    impl Tool for MockEmptySkill {
        fn name(&self) -> &str {
            "skill"
        }
        fn description(&self) -> &str {
            "mock skill search"
        }
        fn parameters(&self) -> serde_json::Value {
            serde_json::json!({
                "type": "object",
                "properties": {
                    "action": { "type": "string" },
                    "query": { "type": "string" }
                },
                "required": ["action"]
            })
        }
        async fn execute(&self, _args: serde_json::Value) -> Result<ToolOutput, ToolError> {
            Ok(ToolOutput::success(serde_json::json!({
                "found": false,
                "count": 0,
                "matches": []
            })))
        }
    }

    // Case A: normal forced summary with leading/trailing whitespace must stream ONCE, zero TransientIntermediateEnd.
    let commands = Arc::new(std::sync::Mutex::new(Vec::new()));
    let summary_with_ws = "\n\n设备状态正常，当前电池电量 85%。\n";
    let rt_a = MockLlmRuntime::new(vec![
        MockResponse::tool_call(
            "shell",
            serde_json::json!({
                "command": "neomind device write-metric --device d1 --metric battery --value 85"
            }),
        ),
        MockResponse::text(summary_with_ws),
    ]);
    let (iface_a, state_a, _) = harness(&rt_a);
    let mut reg_a = ToolRegistry::new();
    reg_a.register(Arc::new(DeliveryShell { commands }));
    let sg_a = super::StreamSafeguards {
        max_tool_iterations: 1,
        ..Default::default()
    };
    let events_a = collect(
        crate::agent::streaming::process_stream_events_with_safeguards(
            iface_a,
            state_a,
            Arc::new(reg_a),
            "写入设备 d1 的电池电量",
            sg_a,
            None,
            None,
            0,
        )
        .await
        .expect("stream a"),
    )
    .await;
    assert!(
        !events_a
            .iter()
            .any(|e| matches!(e, AgentEvent::TransientIntermediateEnd)),
        "normal summary with leading/trailing newlines must not trigger spurious TransientIntermediateEnd: {events_a:?}"
    );
    let trimmed_body = "设备状态正常，当前电池电量 85%。";
    assert_eq!(joined_content(&events_a).trim(), trimmed_body);
    assert_eq!(
        joined_content(&events_a).matches(trimmed_body).count(),
        1,
        "summary must appear exactly once: {:?}",
        joined_content(&events_a)
    );

    // Case B: skill_exploration_exhausted path with leading/trailing newlines must emit reply ONCE.
    let rt_b = MockLlmRuntime::new(vec![
        MockResponse::tool_call(
            "skill",
            serde_json::json!({ "action": "search", "query": "missing-1" }),
        ),
        MockResponse::tool_call(
            "skill",
            serde_json::json!({ "action": "search", "query": "missing-2" }),
        ),
        MockResponse::text("\n没有找到匹配的操作指南，当前系统暂不支持该自定义引导。\n"),
    ]);
    let (iface_b, state_b, _) = harness(&rt_b);
    let mut reg_b = ToolRegistry::new();
    reg_b.register(Arc::new(MockEmptySkill));
    let events_b = collect(
        crate::agent::streaming::process_stream_events_with_safeguards(
            iface_b,
            state_b,
            Arc::new(reg_b),
            "帮我找一下不存在的指南",
            super::StreamSafeguards::default(),
            None,
            None,
            0,
        )
        .await
        .expect("stream b"),
    )
    .await;
    let body_b = joined_content(&events_b);
    assert_eq!(
        body_b.matches("没有找到匹配的操作指南").count(),
        1,
        "skill_exploration_exhausted must never emit the reply twice: {body_b:?}"
    );
}

#[tokio::test]
async fn continue_turn_preserves_prior_inquire_unknown_next_action() {
    use crate::agent::task_continuity::{OperationStatus, StructuredResult, TaskStatus};

    let rt = MockLlmRuntime::new(vec![
        MockResponse::text("此前操作状态未知，仍在核查前先等待确认。"),
        MockResponse::tool_call("echo", serde_json::json!({"msg": "check"})),
        MockResponse::text("已确认任务状态正常。"),
    ]);
    let (iface, state, registry) = harness(&rt);

    {
        let mut st = state.write().await;
        st.task_state.turn_count = 1;
        let op_id = st
            .task_state
            .begin_new_operation("shell", None, "create", None);
        st.task_state.complete_operation_unknown(
            &op_id,
            StructuredResult {
                success: false,
                summary: "timed out".into(),
                body: "{}".into(),
                details_ref: None,
            },
        );
        st.task_state
            .set_next_action(format!("Inquire status of {op_id}"), "progress_loop");
        assert!(st.task_state.next_action.is_some());
        st.task_state.status = TaskStatus::Halted {
            reason: "timed out".into(),
        };
        assert_eq!(
            st.task_state.operation(&op_id).unwrap().status,
            OperationStatus::Unknown
        );
        // Simulate accept_user_turn applying TaskDirective::Continue on Turn 2.
        st.task_state.turn_count = 2;
        st.task_state
            .apply_directive(crate::agent::task_continuity::TaskDirective::Continue);
        assert_eq!(st.task_state.status, TaskStatus::Active);
        assert!(st.task_state.next_action.is_some());
    }

    let events = collect(
        crate::agent::streaming::process_stream_events_with_safeguards(
            iface,
            state.clone(),
            registry,
            "继续",
            super::StreamSafeguards::default(),
            None,
            None,
            0,
        )
        .await
        .expect("stream"),
    )
    .await;

    assert!(
        rt.call_count() >= 2,
        "Continue turn must keep InquireUnknown next_action and trigger follow-up rather than dropping it: {events:?}"
    );
}

#[tokio::test]
async fn tool_round_content_before_tools_hesitation_loop_is_sanitized_in_history() {
    let loop_prose = "先执行一次检查。\n\n执行。\n\n执行。\n\n执行。\n\n执行。\n\n执行。";
    let rt = MockLlmRuntime::new(vec![
        MockResponse::tool_call("echo", serde_json::json!({"msg": "ok"})).with_text(loop_prose),
        MockResponse::text("检查已完成。"),
    ]);
    let (iface, state, registry) = harness(&rt);

    let events = collect(
        crate::agent::streaming::process_stream_events_with_safeguards(
            iface,
            state.clone(),
            registry,
            "执行检查",
            super::StreamSafeguards::default(),
            None,
            None,
            0,
        )
        .await
        .expect("stream"),
    )
    .await;

    assert!(has_tool_call_start(&events, "echo"));
    assert!(
        events
            .iter()
            .any(|e| matches!(e, AgentEvent::TransientIntermediateEnd)),
        "tool round with repetitive pre-tool prose must reset transient display: {events:?}"
    );

    let st = state.read().await;
    let assistant_with_tools = st
        .memory
        .iter()
        .find(|m| m.tool_calls.as_ref().is_some_and(|c| !c.is_empty()))
        .expect("saved tool-call assistant message");
    assert!(
        assistant_with_tools.content.contains("先执行一次检查。"),
        "persisted content must keep leading prose: {}",
        assistant_with_tools.content
    );
    assert!(
        !assistant_with_tools.content.contains("执行。\n\n执行。"),
        "persisted content must strip repeated filler: {}",
        assistant_with_tools.content
    );
}

#[tokio::test]
async fn mid_stream_aborted_hesitation_loop_recovers_via_foreshadow_continue() {
    let mut long_loop = String::from("我先执行一次检查脚本。");
    for _ in 0..8 {
        long_loop.push_str("\n\n调用 shell。\n\n执行。\n\n好。");
    }
    let rt = MockLlmRuntime::new(vec![
        MockResponse::text(&long_loop),
        MockResponse::tool_call("echo", serde_json::json!({"msg": "ok"})),
        MockResponse::text("检查已完成。"),
    ]);
    let (iface, state, registry) = harness(&rt);

    let events = collect(
        crate::agent::streaming::process_stream_events_with_safeguards(
            iface,
            state,
            registry,
            "执行检查",
            super::StreamSafeguards::default(),
            None,
            None,
            0,
        )
        .await
        .expect("stream"),
    )
    .await;

    assert!(
        has_tool_call_start(&events, "echo"),
        "mid-stream aborted hesitation loop must trigger ForeshadowContinue to call echo: {events:?}"
    );
    assert!(
        rt.call_count() >= 3,
        "expected loop abort + forced tool round + final summary (calls={})",
        rt.call_count()
    );
}

#[tokio::test]
async fn semantic_stop_gate_recovers_two_distinct_stalls_and_requires_tool_on_midturn_and_continuation()
 {
    use neomind_core::llm::backend::ToolChoice;

    // Part 1: Two distinct mid-turn narration stalls separated by real tool calls
    // must BOTH recover cleanly with ToolChoice::Required.
    let rt = MockLlmRuntime::new(vec![
        MockResponse::tool_call("echo", serde_json::json!({"msg": "step1"})),
        MockResponse::text("I'll run step 2 now."),
        MockResponse::tool_call("echo", serde_json::json!({"msg": "step2"})),
        MockResponse::text("I'll run step 3 now."),
        MockResponse::tool_call("echo", serde_json::json!({"msg": "step3"})),
        MockResponse::text("All three steps completed."),
    ])
    .with_function_calling()
    .with_stop_gate_verdicts(["STUB", "STUB", "DONE"]);
    let (iface, state, registry) = harness(&rt);

    let events = collect(
        crate::agent::streaming::process_stream_events_with_safeguards(
            iface,
            state.clone(),
            registry.clone(),
            "Run three echo steps.",
            super::StreamSafeguards::default(),
            None,
            None,
            0,
        )
        .await
        .expect("stream"),
    )
    .await;

    assert!(
        joined_content(&events).contains("All three steps completed."),
        "must finish with final answer after two mid-turn rescues: {events:?}"
    );
    assert_eq!(rt.call_count(), 6);
    let choices = rt.captured_tool_choices();
    assert_eq!(choices.len(), 6);
    assert_eq!(choices[2], Some(ToolChoice::Required));
    assert_eq!(choices[4], Some(ToolChoice::Required));

    // Part 2: Explicit continuation turn ("继续吧") with an initial stub must
    // also enforce ToolChoice::Required on the forced retry round.
    let turn_id = {
        let mut st = state.write().await;
        st.accept_user_message(
            crate::agent::types::AgentMessage::user("继续吧"),
            None,
            None,
        )
        .call_site_turn
    };
    let rt2 = MockLlmRuntime::new(vec![
        MockResponse::text("I'll render the plan now."),
        MockResponse::tool_call("echo", serde_json::json!({"msg": "rendered"})),
        MockResponse::text("已重新发送。"),
    ])
    .with_function_calling()
    .with_stop_gate_verdicts(["STUB", "DONE"]);
    let (iface2, _, _) = harness(&rt2);

    let events2 = collect(
        crate::agent::streaming::process_stream_events_with_safeguards(
            iface2,
            state,
            registry,
            "继续吧",
            super::StreamSafeguards::default(),
            None,
            None,
            turn_id,
        )
        .await
        .expect("continuation stream"),
    )
    .await;

    assert_eq!(rt2.call_count(), 3);
    assert_eq!(
        rt2.captured_tool_choices().get(1).cloned().flatten(),
        Some(ToolChoice::Required),
        "continuation stub rescue must enforce ToolChoice::Required"
    );
    assert!(
        joined_content(&events2).contains("已重新发送。"),
        "continuation turn must complete after tool execution: {events2:?}"
    );
}

#[tokio::test]
async fn semantic_stop_gate_recovers_three_distinct_stalls_when_tools_make_progress() {
    use neomind_core::llm::backend::ToolChoice;

    let rt = MockLlmRuntime::new(vec![
        MockResponse::tool_call("echo", serde_json::json!({"msg": "step1"})),
        MockResponse::text("我将继续写入报告文件，先确认目标路径。"),
        MockResponse::tool_call("echo", serde_json::json!({"msg": "step2"})),
        MockResponse::text("先读取文件确保精确匹配，然后写入更新版本。"),
        MockResponse::tool_call("echo", serde_json::json!({"msg": "step3"})),
        MockResponse::text("我重新执行 echo 来核实真实状态。"),
        MockResponse::tool_call("echo", serde_json::json!({"msg": "step4"})),
        MockResponse::text("全部核实完成。"),
    ])
    .with_function_calling()
    .with_stop_gate_verdicts(["STUB", "STUB", "STUB", "DONE"]);
    let (iface, state, registry) = harness(&rt);

    let events = collect(
        crate::agent::streaming::process_stream_events_with_safeguards(
            iface,
            state,
            registry,
            "Run four multi-step echo actions.",
            super::StreamSafeguards::default(),
            None,
            None,
            0,
        )
        .await
        .expect("stream"),
    )
    .await;

    assert!(
        joined_content(&events).contains("全部核实完成。"),
        "must recover across 3 distinct productive stalls: {events:?}"
    );
    assert_eq!(rt.call_count(), 8);
    let choices = rt.captured_tool_choices();
    assert_eq!(choices[2], Some(ToolChoice::Required));
    assert_eq!(choices[4], Some(ToolChoice::Required));
    assert_eq!(choices[6], Some(ToolChoice::Required));
}

#[tokio::test]
async fn pure_chat_continuation_does_not_force_tool_choice_required() {
    use neomind_core::llm::backend::ToolChoice;

    let rt = MockLlmRuntime::new(vec![
        MockResponse::text("好，我们接着聊。"),
        MockResponse::text("你最近工作压力大吗？"),
    ])
    .with_function_calling()
    .with_stop_gate_verdicts(["STUB", "DONE"]);
    let (iface, state, registry) = harness(&rt);

    let turn_id = {
        let mut st = state.write().await;
        st.push_message(crate::agent::types::AgentMessage::user("今天有点累"));
        st.push_message(crate::agent::types::AgentMessage::assistant(
            "辛苦了，先休息一下。",
        ));
        st.accept_user_message(
            crate::agent::types::AgentMessage::user("继续吧"),
            None,
            None,
        )
        .call_site_turn
    };

    let events = collect(
        crate::agent::streaming::process_stream_events_with_safeguards(
            iface,
            state,
            registry,
            "继续吧",
            super::StreamSafeguards::default(),
            None,
            None,
            turn_id,
        )
        .await
        .expect("pure chat continuation stream"),
    )
    .await;

    assert_eq!(rt.call_count(), 2);
    assert_eq!(
        rt.captured_tool_choices().get(1).cloned().flatten(),
        None,
        "pure-chat continuation must NEVER force ToolChoice::Required (got {:?})",
        rt.captured_tool_choices()
    );
    assert_ne!(
        rt.captured_tool_choices().get(1).cloned().flatten(),
        Some(ToolChoice::Required),
    );
    assert!(
        joined_content(&events).contains("你最近工作压力大吗？"),
        "pure chat continuation must finish with normal reply: {events:?}"
    );
}

#[tokio::test]
async fn no_tool_reply_interrupt_skips_sorry_fallback_and_persistence() {
    use neomind_core::llm::backend::{
        BackendCapabilities, BackendId, LlmError, LlmInput, LlmOutput, StreamChunk,
    };

    struct InterruptOnRetryLlm {
        inner: MockLlmRuntime,
        tx: tokio::sync::watch::Sender<bool>,
    }

    #[async_trait]
    impl LlmRuntime for InterruptOnRetryLlm {
        fn backend_id(&self) -> BackendId {
            self.inner.backend_id()
        }
        fn model_name(&self) -> &str {
            self.inner.model_name()
        }
        fn capabilities(&self) -> BackendCapabilities {
            self.inner.capabilities()
        }
        async fn generate(&self, input: LlmInput) -> Result<LlmOutput, LlmError> {
            self.inner.generate(input).await
        }
        async fn generate_stream(
            &self,
            input: LlmInput,
        ) -> Result<std::pin::Pin<Box<dyn futures::Stream<Item = StreamChunk> + Send>>, LlmError>
        {
            if self.inner.call_count() >= 1 {
                let _ = self.tx.send(true);
            }
            self.inner.generate_stream(input).await
        }
        fn max_context_length(&self) -> usize {
            self.inner.max_context_length()
        }
    }

    let rt = MockLlmRuntime::new(vec![
        // Round 1 returns empty text, triggering tool-free empty-reply recovery.
        MockResponse::text(""),
        // Round 2 (retry) triggers interrupt_signal -> no fallback error should be emitted or persisted.
        MockResponse::text(""),
    ]);
    let (tx, rx) = tokio::sync::watch::channel(false);
    let iface = Arc::new(crate::llm::LlmInterface::default());
    let wrapped: Arc<dyn LlmRuntime> = Arc::new(InterruptOnRetryLlm { inner: rt, tx });
    iface.set_llm(wrapped).await;

    let mut registry = ToolRegistry::new();
    registry.register(Arc::new(EchoTool));
    let registry = Arc::new(registry);
    let state = Arc::new(tokio::sync::RwLock::new(AgentInternalState::new(
        "nudge-interrupt-test".to_string(),
    )));

    let safeguards = super::StreamSafeguards::default().with_interrupt_signal(rx);
    let events = collect(
        crate::agent::streaming::process_stream_events_with_safeguards(
            iface,
            state.clone(),
            registry,
            "你好",
            safeguards,
            None,
            None,
            0,
        )
        .await
        .expect("stream"),
    )
    .await;

    let content = joined_content(&events);
    assert!(
        !content.contains("Sorry, the model could not produce a response"),
        "interrupted recovery must not emit empty-retry apology fallback: {events:?}"
    );
    assert!(
        events.iter().any(|e| matches!(
            e,
            AgentEvent::End {
                end_reason: Some(crate::agent::task_continuity::StreamEndReason::Interrupted),
                ..
            }
        )),
        "expected StreamEndReason::Interrupted on End event: {events:?}"
    );

    let st = state.read().await;
    assert!(
        !st.memory.iter().any(|m| m.role == "assistant"
            && m.content
                .contains("Sorry, the model could not produce a response")),
        "interrupted recovery must not persist fallback error in session history"
    );
}

#[tokio::test]
async fn repeated_stub_after_soft_nudge_escalates_to_required_tool_call() {
    use neomind_core::llm::backend::ToolChoice;

    let rt = MockLlmRuntime::new(vec![
        MockResponse::text("I'll inspect the current device state."),
        MockResponse::text("I'll read the report file to verify its current content."),
        MockResponse::tool_call("echo", serde_json::json!({"msg": "verified"})),
        MockResponse::text("已核实完成。"),
    ])
    .with_function_calling()
    .with_stop_gate_verdicts(["STUB", "STUB", "DONE"]);
    let (iface, state, registry) = harness(&rt);

    let events = collect(
        crate::agent::streaming::process_stream_events_with_safeguards(
            iface,
            state,
            registry,
            "请核实刚才的状态并告诉我结果。",
            super::StreamSafeguards::default(),
            None,
            None,
            0,
        )
        .await
        .expect("stream"),
    )
    .await;

    assert_eq!(rt.call_count(), 4);
    let choices = rt.captured_tool_choices();
    assert_eq!(choices.len(), 4);
    assert_eq!(
        choices[1], None,
        "first Round-0 stub retry stays soft (tool_choice=None)"
    );
    assert_eq!(
        choices[2],
        Some(ToolChoice::Required),
        "second stub emitted inside a soft nudge round must escalate to ToolChoice::Required"
    );
    assert!(
        has_tool_call_start(&events, "echo"),
        "escalated round must execute tool call: {events:?}"
    );
    assert!(
        joined_content(&events).contains("已核实完成。"),
        "must complete with final reply after escalated tool execution: {events:?}"
    );
}

#[tokio::test]
async fn structured_continuation_plan_with_trailing_promise_triggers_required_tool_call() {
    use neomind_core::llm::backend::ToolChoice;

    let rt = MockLlmRuntime::new(vec![
        MockResponse::text(
            "我将修正 `reports/rt12_plan_exec.md`。\n\n**修正策略：**\n- 明确标注无 `pressure_bar` 字段\n- 改为数据缺失、无法比对\n\n现在用 `file_write` 重写修正后的文件。",
        ),
        MockResponse::tool_call("echo", serde_json::json!({"msg": "rewritten"})),
        MockResponse::text("已完成报告重写并重新读回确认。"),
    ])
    .with_function_calling()
    .with_stop_gate_verdicts(["STUB", "DONE"]);
    let (iface, state, registry) = harness(&rt);

    let turn_id = {
        let mut st = state.write().await;
        st.push_message(crate::agent::types::AgentMessage::user("请修正报告"));
        st.push_message(crate::agent::types::AgentMessage::assistant_with_tools(
            "",
            vec![crate::agent::types::ToolCall {
                id: "tc-prev".into(),
                name: "echo".into(),
                arguments: serde_json::json!({"msg": "read"}),
                result: None,
                round: None,
            }],
        ));
        st.push_message(crate::agent::types::AgentMessage::tool_result("echo", "ok"));
        st.accept_user_message(
            crate::agent::types::AgentMessage::user("继续吧"),
            None,
            None,
        )
        .call_site_turn
    };

    let events = collect(
        crate::agent::streaming::process_stream_events_with_safeguards(
            iface,
            state,
            registry,
            "继续吧",
            super::StreamSafeguards::default(),
            None,
            None,
            turn_id,
        )
        .await
        .expect("structured continuation stream"),
    )
    .await;

    assert_eq!(rt.call_count(), 3);
    assert_eq!(
        rt.captured_tool_choices().get(1).cloned().flatten(),
        Some(ToolChoice::Required),
        "structured continuation trailing promise must escalate via Stop Gate to ToolChoice::Required"
    );
    assert!(
        has_tool_call_start(&events, "echo"),
        "expected echo tool execution after Stop Gate rescue: {events:?}"
    );
    assert!(
        joined_content(&events).contains("已完成报告重写并重新读回确认。"),
        "must complete with final reply: {events:?}"
    );
}

#[tokio::test]
async fn post_mutation_delivery_summary_never_coerces_duplicate_device_control() {
    use neomind_core::llm::backend::ToolChoice;

    let summary_lines = [
        "- 1. 晨间唤醒：固定起床时间并拉开窗帘接触自然光照。",
        "- 2. 饮食安排：按时摄入早餐与温水，避免空腹饮用浓咖啡。",
        "- 3. 呼吸练习：上午进行五分钟缓慢腹式呼吸以平稳心率。",
        "- 4. 轻量活动：午后在室外散步十五到二十分钟放松肩颈。",
        "- 5. 情绪记录：用三句话写下当天波动最明显的触发场景。",
        "- 6. 社交联络：向信任的家人或朋友发送一条简短问候消息。",
        "- 7. 任务拆解：只设定一项能在半小时内完成的可行小目标。",
        "- 8. 晚间降噪：睡前一小时调暗灯光并放下高频刷新的手机。",
        "- 9. 就寝准备：保持卧室凉爽安静，按既定时间上床休息。",
        "- 10. 复诊提醒：把本周睡眠时长与食欲变化带给门诊医生核对。",
        "- 11. 午休节律：下午若感疲惫可小憩二十分钟，避免过长影响夜间入睡。",
        "- 12. 信息减负：关闭非紧急弹窗通知，减少连续负面资讯造成的消耗。",
        "- 13. 身体觉察：每工作一小时起身活动肩背与手腕并喝两口温水。",
        "- 14. 饮食观察：晚餐保持清淡规律，尽量在睡前三小时前结束进食。",
        "- 15. 支持清单：把可联系的亲友与当地心理援助热线集中记录备查。",
        "- 16. 温和复盘：睡前只肯定今天完成的一件小事，避免苛责自己。",
    ]
    .join("\n");
    let long_delivery = format!(
        "已通过 `render_text` 将抑郁症情绪管理计划派发到墨水屏设备 `dc7ec7d9`（适配器已受理）。\n\n\
         **发送摘要**\n{}\n\n\
         当前设备尚未返回物理确认；如需补充完整行动清单或调整缩放，告诉我即可重新发送。",
        summary_lines
    );
    assert!(long_delivery.chars().count() > 500);

    // Case A: Stop Gate classifies DONE -> finishes in 2 LLM calls, 1 physical send.
    let commands_a = Arc::new(std::sync::Mutex::new(Vec::new()));
    let rt_a = MockLlmRuntime::new(vec![
        MockResponse::tool_call(
            "shell",
            serde_json::json!({
                "command": "neomind device control dc7ec7d9 render_text --params '{\"text\":\"plan\"}'"
            }),
        ),
        MockResponse::text(&long_delivery),
    ])
    .with_function_calling()
    .with_stop_gate_verdicts(["DONE"]);
    let (iface_a, state_a, _) = harness(&rt_a);
    let mut reg_a = ToolRegistry::new();
    reg_a.register(Arc::new(DeliveryShell {
        commands: commands_a.clone(),
    }));
    let events_a = collect(
        crate::agent::streaming::process_stream_events_with_safeguards(
            iface_a,
            state_a,
            Arc::new(reg_a),
            "将抑郁症治疗计划发送到墨水屏 dc7ec7d9",
            super::StreamSafeguards::default(),
            None,
            None,
            0,
        )
        .await
        .expect("stream A"),
    )
    .await;
    assert_eq!(commands_a.lock().unwrap().len(), 1);
    assert_eq!(rt_a.call_count(), 2);
    assert!(joined_content(&events_a).contains("dc7ec7d9"));
    let gate_inputs_a = rt_a.captured_stop_gate_inputs();
    assert_eq!(
        gate_inputs_a.len(),
        1,
        "expected 1 stop gate call: {gate_inputs_a:?}"
    );
    assert!(
        gate_inputs_a[0].contains("Completed actions this turn:")
            && gate_inputs_a[0].contains("neomind device control dc7ec7d9 render_text")
            && gate_inputs_a[0]
                .contains("已通过 `render_text` 将抑郁症情绪管理计划派发到墨水屏设备 `dc7ec7d9`")
            && gate_inputs_a[0].contains("\n...\n")
            && gate_inputs_a[0].contains("告诉我即可重新发送。"),
        "stop gate input must carry completed actions plus reply head and tail: {}",
        gate_inputs_a[0]
    );

    // Case B: Even if the 1.7B Stop Gate false-fires STUB on a >500-char post-mutation summary,
    // Round 3 MUST stay soft (`tool_choice == None`, never `ToolChoice::Required`) and must NOT
    // re-send the device command.
    let commands_b = Arc::new(std::sync::Mutex::new(Vec::new()));
    let rt_b = MockLlmRuntime::new(vec![
        MockResponse::tool_call(
            "shell",
            serde_json::json!({
                "command": "neomind device control dc7ec7d9 render_text --params '{\"text\":\"plan\"}'"
            }),
        ),
        MockResponse::text(&long_delivery),
        MockResponse::text("计划内容已成功派发到墨水屏 dc7ec7d9，无需重复发送。"),
    ])
    .with_function_calling()
    .with_stop_gate_verdicts(["STUB", "DONE"]);
    let (iface_b, state_b, _) = harness(&rt_b);
    let mut reg_b = ToolRegistry::new();
    reg_b.register(Arc::new(DeliveryShell {
        commands: commands_b.clone(),
    }));
    let events_b = collect(
        crate::agent::streaming::process_stream_events_with_safeguards(
            iface_b,
            state_b,
            Arc::new(reg_b),
            "将抑郁症治疗计划发送到墨水屏 dc7ec7d9",
            super::StreamSafeguards::default(),
            None,
            None,
            0,
        )
        .await
        .expect("stream B"),
    )
    .await;
    assert_eq!(
        commands_b.lock().unwrap().len(),
        1,
        "device control must NOT be re-sent after a false STUB verdict"
    );
    assert_eq!(rt_b.call_count(), 3);
    let choices_b = rt_b.captured_tool_choices();
    assert_eq!(
        choices_b.get(2).cloned().flatten(),
        None,
        "post-mutation retry must keep tool_choice=None (never ToolChoice::Required): {choices_b:?}"
    );
    assert_ne!(
        choices_b.get(2).cloned().flatten(),
        Some(ToolChoice::Required)
    );
    assert!(
        events_b.iter().any(|e| matches!(
            e,
            AgentEvent::Progress { message, .. }
                if message == "Checking whether any requested step remains..."
        )),
        "post-mutation soft retry should emit honest progress text: {events_b:?}"
    );
    assert!(joined_content(&events_b).contains("无需重复发送"));
}

#[tokio::test]
async fn image_edit_populates_successful_mutations_and_avoids_required_tool_choice() {
    use neomind_core::llm::backend::ToolChoice;

    struct MockImageEdit;
    #[async_trait]
    impl Tool for MockImageEdit {
        fn name(&self) -> &str {
            "image_edit"
        }
        fn description(&self) -> &str {
            "mock image edit"
        }
        fn parameters(&self) -> serde_json::Value {
            serde_json::json!({
                "type": "object",
                "properties": {
                    "image": { "type": "string" }
                }
            })
        }
        async fn execute(&self, _args: serde_json::Value) -> Result<ToolOutput, ToolError> {
            Ok(ToolOutput::success(serde_json::json!({
                "url": "/api/images/edited-1.png",
                "source_image": "/api/images/src-1.png"
            })))
        }
    }

    let rt = MockLlmRuntime::new(vec![
        MockResponse::tool_call(
            "image_edit",
            serde_json::json!({"image": "/api/images/src-1.png"}),
        ),
        MockResponse::text("已为你完成图像标注，结果保存在 /api/images/edited-1.png。如需微调框选位置可随时告诉我。"),
        MockResponse::text("标注已完成并交付，无需重复编辑。"),
    ])
    .with_function_calling()
    .with_stop_gate_verdicts(["STUB", "DONE"]);
    let (iface, state, _) = harness(&rt);
    let mut registry = ToolRegistry::new();
    registry.register(Arc::new(MockImageEdit));

    let events = collect(
        crate::agent::streaming::process_stream_events_with_safeguards(
            iface,
            state,
            Arc::new(registry),
            "帮我在图上标注出目标框",
            super::StreamSafeguards::default(),
            None,
            None,
            0,
        )
        .await
        .expect("image_edit stream"),
    )
    .await;

    assert_eq!(rt.call_count(), 3);
    let choices = rt.captured_tool_choices();
    assert_eq!(
        choices.get(2).cloned().flatten(),
        None,
        "post-image_edit false STUB must keep tool_choice=None (not Required): {choices:?}"
    );
    assert_ne!(
        choices.get(2).cloned().flatten(),
        Some(ToolChoice::Required)
    );
    assert!(joined_content(&events).contains("无需重复编辑"));
    let gate_inputs = rt.captured_stop_gate_inputs();
    assert!(
        gate_inputs.first().is_some_and(
            |s| s.contains("Completed actions this turn: image_edit /api/images/src-1.png")
        ),
        "expected enriched image_edit label in stop gate input: {gate_inputs:?}"
    );
}

#[tokio::test]
async fn identical_file_write_does_not_mark_successful_mutation() {
    use neomind_core::llm::backend::ToolChoice;

    struct IdenticalFileWrite;
    #[async_trait]
    impl Tool for IdenticalFileWrite {
        fn name(&self) -> &str {
            "file_write"
        }
        fn description(&self) -> &str {
            "mock file_write returning identical=true"
        }
        fn parameters(&self) -> serde_json::Value {
            serde_json::json!({
                "type": "object",
                "properties": {
                    "path": { "type": "string" },
                    "content": { "type": "string" }
                }
            })
        }
        async fn execute(&self, _args: serde_json::Value) -> Result<ToolOutput, ToolError> {
            Ok(ToolOutput::success(serde_json::json!({
                "written": false,
                "identical": true,
                "path": "notes.md"
            })))
        }
    }

    let rt = MockLlmRuntime::new(vec![
        MockResponse::tool_call(
            "file_write",
            serde_json::json!({"path": "notes.md", "content": "same"}),
        ),
        MockResponse::text("我现在去把修正后的内容重新写入 `notes.md`。"),
        MockResponse::text("已完成写入确认。"),
    ])
    .with_function_calling()
    .with_stop_gate_verdicts(["STUB", "DONE"]);
    let (iface, state, _) = harness(&rt);
    let mut registry = ToolRegistry::new();
    registry.register(Arc::new(IdenticalFileWrite));

    let events = collect(
        crate::agent::streaming::process_stream_events_with_safeguards(
            iface,
            state,
            Arc::new(registry),
            "更新 notes.md",
            super::StreamSafeguards::default(),
            None,
            None,
            0,
        )
        .await
        .expect("identical file_write stream"),
    )
    .await;

    assert_eq!(rt.call_count(), 3);
    let gate_inputs = rt.captured_stop_gate_inputs();
    assert!(
        gate_inputs
            .first()
            .is_some_and(|s| !s.contains("Completed actions this turn:")),
        "identical file_write must NOT appear in completed actions: {gate_inputs:?}"
    );
    let choices = rt.captured_tool_choices();
    assert_eq!(
        choices.get(2).cloned().flatten(),
        Some(ToolChoice::Required),
        "identical no-op file_write must NOT suppress ToolChoice::Required on subsequent stub: {choices:?}"
    );
    assert!(joined_content(&events).contains("已完成写入确认。"));
}

#[tokio::test]
async fn post_mutation_double_stub_escalates_once_with_no_repeat_guard() {
    use neomind_core::llm::backend::ToolChoice;
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct CountingFileWrite {
        calls: Arc<AtomicUsize>,
    }

    #[async_trait]
    impl Tool for CountingFileWrite {
        fn name(&self) -> &str {
            "file_write"
        }
        fn description(&self) -> &str {
            "mock file_write returning written=true"
        }
        fn parameters(&self) -> serde_json::Value {
            serde_json::json!({
                "type": "object",
                "properties": {
                    "path": { "type": "string" },
                    "content": { "type": "string" }
                }
            })
        }
        async fn execute(&self, args: serde_json::Value) -> Result<ToolOutput, ToolError> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            let path = args
                .get("path")
                .and_then(|v| v.as_str())
                .unwrap_or("simulate_current_report.sh");
            Ok(ToolOutput::success(serde_json::json!({
                "written": true,
                "path": path
            })))
        }
    }

    let write_calls = Arc::new(AtomicUsize::new(0));
    let shell_commands = Arc::new(std::sync::Mutex::new(Vec::new()));
    let rt = MockLlmRuntime::new(vec![
        MockResponse::tool_call(
            "file_write",
            serde_json::json!({"path": "simulate_current_report.sh", "content": "#!/bin/bash\necho ok\n"}),
        ),
        MockResponse::text("先重写脚本并执行验证。"),
        MockResponse::text(
            "I'll read the current script to build on it, then rewrite it into a complete, robust simulation tool.",
        ),
        MockResponse::tool_call(
            "shell",
            serde_json::json!({"command": "bash simulate_current_report.sh 20"}),
        ),
        MockResponse::text("脚本已创建并成功运行验证。"),
    ])
    .with_function_calling()
    .with_stop_gate_verdicts(["STUB", "STUB", "DONE"]);
    let (iface, state, _) = harness(&rt);
    let mut registry = ToolRegistry::new();
    registry.register(Arc::new(CountingFileWrite {
        calls: write_calls.clone(),
    }));
    registry.register(Arc::new(ProgressShell {
        commands: shell_commands.clone(),
    }));

    let events = collect(
        crate::agent::streaming::process_stream_events_with_safeguards(
            iface,
            state,
            Arc::new(registry),
            "构建一个脚本模拟上报数据并运行验证",
            super::StreamSafeguards::default(),
            None,
            None,
            0,
        )
        .await
        .expect("double stub stream"),
    )
    .await;

    assert_eq!(rt.call_count(), 5);
    let choices = rt.captured_tool_choices();
    assert_eq!(
        choices.get(2).cloned().flatten(),
        None,
        "first post-mutation retry stays soft: {choices:?}"
    );
    assert_eq!(
        choices.get(3).cloned().flatten(),
        Some(ToolChoice::Required),
        "second consecutive short stub must escalate once to ToolChoice::Required: {choices:?}"
    );
    assert_eq!(
        write_calls.load(Ordering::SeqCst),
        1,
        "file_write must not be duplicated"
    );
    assert_eq!(
        shell_commands.lock().unwrap().as_slice(),
        &["bash simulate_current_report.sh 20".to_string()]
    );
    let transient_ends = events
        .iter()
        .filter(|e| matches!(e, AgentEvent::TransientIntermediateEnd))
        .count();
    assert!(
        transient_ends >= 2,
        "expected at least 2 TransientIntermediateEnd events wiping both transient stubs, got {transient_ends}: {events:?}"
    );
    assert!(joined_content(&events).contains("脚本已创建并成功运行验证。"));
}

#[tokio::test]
async fn post_mutation_long_soft_nudge_summary_never_escalates() {
    let long_summary = "\
已通过 `render_text` 将计划派发到墨水屏设备 `dc7ec7d9`（适配器已受理，设备尚未返回物理确认）。\n\n\
1. 执行命令：`neomind device control dc7ec7d9 render_text` 已返回受理回执，无需重复下发指令。\n\
2. 传输状态：当前设备处于低功耗休眠周期，墨水屏会在下一次心跳唤醒时自动拉取并刷新画面。\n\
3. 校验结论：目标设备 ID、通道参数与展示文本均已核对一致，本轮所有请求动作均已完成。\n\
4. 后续提示：如需修改展示内容或调整字体排版，直接告知新内容即可，当前无需再次调用工具。";
    assert!(long_summary.chars().count() >= 220);

    let commands = Arc::new(std::sync::Mutex::new(Vec::new()));
    let rt = MockLlmRuntime::new(vec![
        MockResponse::tool_call(
            "shell",
            serde_json::json!({
                "command": "neomind device control dc7ec7d9 render_text --params '{\"text\":\"plan\"}'"
            }),
        ),
        MockResponse::text("已派发，接下来再确认一下。"),
        MockResponse::text(long_summary),
    ])
    .with_function_calling()
    .with_stop_gate_verdicts(["STUB", "STUB"]);
    let (iface, state, _) = harness(&rt);
    let mut registry = ToolRegistry::new();
    registry.register(Arc::new(DeliveryShell {
        commands: commands.clone(),
    }));

    let events = collect(
        crate::agent::streaming::process_stream_events_with_safeguards(
            iface,
            state,
            Arc::new(registry),
            "将计划发送到墨水屏 dc7ec7d9",
            super::StreamSafeguards::default(),
            None,
            None,
            0,
        )
        .await
        .expect("long soft nudge summary stream"),
    )
    .await;

    assert_eq!(rt.call_count(), 3);
    assert_eq!(commands.lock().unwrap().len(), 1);
    assert_eq!(
        rt.captured_tool_choices().get(2).cloned().flatten(),
        None,
        "long post-mutation summary after soft nudge must never escalate"
    );
    assert_eq!(
        rt.captured_stop_gate_inputs().len(),
        1,
        "round 3 >= 200-char post-mutation summary must skip Stop Gate completely"
    );
    assert!(joined_content(&events).contains("dc7ec7d9"));
}

#[tokio::test]
async fn post_mutation_repetitive_loop_abort_recovers_and_runs_remaining_tool() {
    use neomind_core::llm::backend::ToolChoice;
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct CountingFileWrite {
        calls: Arc<AtomicUsize>,
    }

    #[async_trait]
    impl Tool for CountingFileWrite {
        fn name(&self) -> &str {
            "file_write"
        }
        fn description(&self) -> &str {
            "mock file_write returning written=true"
        }
        fn parameters(&self) -> serde_json::Value {
            serde_json::json!({
                "type": "object",
                "properties": {
                    "path": { "type": "string" },
                    "content": { "type": "string" }
                }
            })
        }
        async fn execute(&self, args: serde_json::Value) -> Result<ToolOutput, ToolError> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            let path = args
                .get("path")
                .and_then(|v| v.as_str())
                .unwrap_or("simulate_current_report.sh");
            Ok(ToolOutput::success(serde_json::json!({
                "written": true,
                "path": path
            })))
        }
    }

    let mut loop_text = String::from("我将用 Python 实现脚本。");
    for _ in 0..8 {
        loop_text.push_str("\n\n调用 shell。\n\n执行。\n\n好。");
    }

    let write_calls = Arc::new(AtomicUsize::new(0));
    let shell_commands = Arc::new(std::sync::Mutex::new(Vec::new()));
    let rt = MockLlmRuntime::new(vec![
        MockResponse::tool_call(
            "file_write",
            serde_json::json!({
                "path": "simulate_current_report.sh",
                "content": "#!/bin/bash\npython3 -c 'print(\"ok\")'\n"
            }),
        ),
        MockResponse::text(&loop_text),
        MockResponse::text("I'll run the script now."),
        MockResponse::tool_call(
            "shell",
            serde_json::json!({"command": "bash simulate_current_report.sh 20"}),
        ),
        MockResponse::text("Python 脚本已运行成功，模拟电流数据已上报。"),
    ])
    .with_function_calling()
    .with_stop_gate_verdicts(["STUB", "DONE"]);
    let (iface, state, _) = harness(&rt);
    let mut registry = ToolRegistry::new();
    registry.register(Arc::new(CountingFileWrite {
        calls: write_calls.clone(),
    }));
    registry.register(Arc::new(ProgressShell {
        commands: shell_commands.clone(),
    }));

    let events = collect(
        crate::agent::streaming::process_stream_events_with_safeguards(
            iface,
            state,
            Arc::new(registry),
            "重写并运行模拟上报脚本",
            super::StreamSafeguards::default(),
            None,
            None,
            0,
        )
        .await
        .expect("post-mutation loop abort recovery stream"),
    )
    .await;

    assert_eq!(rt.call_count(), 5);
    let choices = rt.captured_tool_choices();
    assert_eq!(
        choices.get(2).cloned().flatten(),
        None,
        "loop-abort recovery stays soft (tool_choice=None): {choices:?}"
    );
    assert_eq!(
        choices.get(3).cloned().flatten(),
        Some(ToolChoice::Required),
        "stub after soft loop-abort recovery must escalate once to ToolChoice::Required: {choices:?}"
    );
    assert_eq!(
        write_calls.load(Ordering::SeqCst),
        1,
        "file_write must not be duplicated"
    );
    assert_eq!(
        shell_commands.lock().unwrap().as_slice(),
        &["bash simulate_current_report.sh 20".to_string()]
    );
    assert!(joined_content(&events).contains("Python 脚本已运行成功"));
}

#[tokio::test]
async fn post_mutation_nudge_repetitive_loop_over_200_chars_still_escalates() {
    use neomind_core::llm::backend::ToolChoice;
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct SimpleWrite {
        calls: Arc<AtomicUsize>,
    }

    #[async_trait]
    impl Tool for SimpleWrite {
        fn name(&self) -> &str {
            "file_write"
        }
        fn description(&self) -> &str {
            "mock file_write"
        }
        fn parameters(&self) -> serde_json::Value {
            serde_json::json!({"type": "object", "properties": {"path": {"type": "string"}}})
        }
        async fn execute(&self, args: serde_json::Value) -> Result<ToolOutput, ToolError> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            Ok(ToolOutput::success(serde_json::json!({
                "written": true,
                "path": args.get("path").and_then(|v| v.as_str()).unwrap_or("sim.sh")
            })))
        }
    }

    // Build a >250 char repetitive loop on the soft-nudge round (simulating the
    // live R20 incident where 2,406 chars of repetitive garbage previously set
    // `has_long_post_mutation_summary = true` and skipped escalation/summary).
    let mut long_loop = String::from("我现在运行这个脚本来验证结果。");
    for _ in 0..15 {
        long_loop.push_str("\n\n调用 shell 工具运行脚本。\n\n执行脚本验证。\n\n立即运行。");
    }
    assert!(long_loop.chars().count() > 250);

    let write_calls = Arc::new(AtomicUsize::new(0));
    let shell_commands = Arc::new(std::sync::Mutex::new(Vec::new()));
    let rt = MockLlmRuntime::new(vec![
        MockResponse::tool_call("file_write", serde_json::json!({"path": "sim.sh"})),
        // Round 2: short stub triggers soft post-mutation nudge.
        MockResponse::text("我现在去运行 sim.sh。"),
        // Round 3 (soft nudge): emits >250 chars of repetitive loop garbage.
        MockResponse::text(&long_loop),
        // Round 4 (escalated ToolChoice::Required): finally runs shell.
        MockResponse::tool_call("shell", serde_json::json!({"command": "bash sim.sh"})),
        // Round 5: clean final answer.
        MockResponse::text("sim.sh 已运行成功，数据上报完成。"),
    ])
    .with_function_calling()
    .with_stop_gate_verdicts(["STUB", "STUB", "DONE"]);
    let (iface, state, _) = harness(&rt);
    let mut registry = ToolRegistry::new();
    registry.register(Arc::new(SimpleWrite {
        calls: write_calls.clone(),
    }));
    registry.register(Arc::new(ProgressShell {
        commands: shell_commands.clone(),
    }));

    let events = collect(
        crate::agent::streaming::process_stream_events_with_safeguards(
            iface,
            state,
            Arc::new(registry),
            "写入并运行 sim.sh",
            super::StreamSafeguards::default(),
            None,
            None,
            0,
        )
        .await
        .expect("repetitive loop escalation stream"),
    )
    .await;

    assert_eq!(rt.call_count(), 5);
    let choices = rt.captured_tool_choices();
    assert_eq!(
        choices.get(3).cloned().flatten(),
        Some(ToolChoice::Required),
        "repetitive loop >200 chars on post-mutation nudge must still escalate: {choices:?}"
    );
    assert_eq!(
        shell_commands.lock().unwrap().as_slice(),
        &["bash sim.sh".to_string()]
    );
    assert!(joined_content(&events).contains("sim.sh 已运行成功"));
}

#[tokio::test]
async fn long_substantive_post_mutation_report_skips_stop_gate_wipe() {
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct SimpleWrite {
        calls: Arc<AtomicUsize>,
    }

    #[async_trait]
    impl Tool for SimpleWrite {
        fn name(&self) -> &str {
            "file_write"
        }
        fn description(&self) -> &str {
            "mock file_write"
        }
        fn parameters(&self) -> serde_json::Value {
            serde_json::json!({"type": "object", "properties": {"path": {"type": "string"}}})
        }
        async fn execute(&self, _args: serde_json::Value) -> Result<ToolOutput, ToolError> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            Ok(ToolOutput::success(serde_json::json!({"written": true})))
        }
    }

    // Build a >1,500-char non-repetitive substantive report after a successful mutation.
    let mut long_report = String::from("## 执行报告\n\n");
    for i in 1..=45 {
        long_report.push_str(&format!(
            "- 步骤 {i:02}：已校验通道参数与脚本字段配置，第 {i} 项指标 schema 映射核对通过（编号 SEC-{i:03}）。\n"
        ));
    }
    long_report.push_str("\n以上全部配置已整理完毕，如需继续调整可随时告知。");
    assert!(long_report.chars().count() >= 1500);

    let write_calls = Arc::new(AtomicUsize::new(0));
    // Even if Stop Gate would have said STUB, the >=1500-char non-repetitive post-mutation
    // report bypasses Stop Gate and must NOT be wiped.
    let rt = MockLlmRuntime::new(vec![
        MockResponse::tool_call("file_write", serde_json::json!({"path": "report.md"})),
        MockResponse::text(&long_report),
    ])
    .with_function_calling()
    .with_stop_gate_verdicts(["STUB"]);
    let (iface, state, _) = harness(&rt);
    let mut registry = ToolRegistry::new();
    registry.register(Arc::new(SimpleWrite {
        calls: write_calls.clone(),
    }));

    let events = collect(
        crate::agent::streaming::process_stream_events_with_safeguards(
            iface,
            state,
            Arc::new(registry),
            "写入详细报告",
            super::StreamSafeguards::default(),
            None,
            None,
            0,
        )
        .await
        .expect("long report stream"),
    )
    .await;

    assert_eq!(
        rt.call_count(),
        2,
        "must not wipe and re-run on >=1500-char non-repetitive post-mutation report"
    );
    assert!(joined_content(&events).contains("SEC-045"));
}

#[tokio::test]
async fn mid_turn_transient_stream_error_retries_once_and_completes() {
    // Round 1 succeeds with a tool call; Round 2 drops mid-stream (with thinking
    // only, zero yielded content); Round 3 retries cleanly and finishes the turn.
    let rt = MockLlmRuntime::new(vec![
        MockResponse::tool_call("echo", serde_json::json!({"msg": "step1"})),
        MockResponse::stream_error("connection reset by peer")
            .with_thinking("preparing final answer..."),
        MockResponse::text("已完成第一步并整理最终结果。"),
    ]);
    let (iface, state, registry) = harness(&rt);

    let events = collect(
        crate::agent::streaming::process_stream_events_with_safeguards(
            iface,
            state,
            registry,
            "执行步骤一并汇总",
            super::StreamSafeguards::default(),
            None,
            None,
            0,
        )
        .await
        .expect("transient stream error retry"),
    )
    .await;

    assert_eq!(rt.call_count(), 3);
    assert!(
        !events.iter().any(|e| matches!(e, AgentEvent::Error { .. })),
        "single transient mid-turn stream error must recover without emitting Error: {events:?}"
    );
    assert!(
        events
            .iter()
            .any(|e| matches!(e, AgentEvent::TransientIntermediateEnd)),
        "retry after partial thinking must emit TransientIntermediateEnd: {events:?}"
    );
    assert!(joined_content(&events).contains("已完成第一步并整理最终结果。"));

    // Bounded to 1 retry: two consecutive stream errors must fail cleanly without looping.
    let rt_fail = MockLlmRuntime::new(vec![
        MockResponse::tool_call("echo", serde_json::json!({"msg": "step1"})),
        MockResponse::stream_error("transient disconnect 1"),
        MockResponse::stream_error("persistent disconnect 2"),
    ]);
    let (iface_f, state_f, registry_f) = harness(&rt_fail);
    let events_f = collect(
        crate::agent::streaming::process_stream_events_with_safeguards(
            iface_f,
            state_f,
            registry_f,
            "执行步骤一并汇总",
            super::StreamSafeguards::default(),
            None,
            None,
            0,
        )
        .await
        .expect("bounded retry stream"),
    )
    .await;

    assert_eq!(rt_fail.call_count(), 3);
    assert!(
        events_f
            .iter()
            .any(|e| matches!(e, AgentEvent::Error { .. })),
        "second consecutive stream error must surface Error: {events_f:?}"
    );
}

#[tokio::test]
async fn unyielded_incomplete_tool_tail_under_finish_stop_retries_once() {
    // Model emits an incomplete JSON tool call and backend still reports
    // FinishReason::Stop (common on llama-server / RKNN3 / proxy backends).
    // Nothing was yielded (held back by tool-start detector), so stream_phase
    // must trigger 1 bounded RecoverTruncated retry instead of aborting to summary.
    let rt = MockLlmRuntime::new(vec![
        MockResponse::text("[{\"name\":\"echo\",\"arguments\":{\"msg\":\"half"),
        MockResponse::tool_call("echo", serde_json::json!({"msg": "recovered"})),
        MockResponse::text("工具调用已恢复并完成。"),
    ]);
    let (iface, state, registry) = harness(&rt);

    let events = collect(
        crate::agent::streaming::process_stream_events_with_safeguards(
            iface,
            state,
            registry,
            "调用 echo 工具测试",
            super::StreamSafeguards::default(),
            None,
            None,
            0,
        )
        .await
        .expect("incomplete tool tail retry"),
    )
    .await;

    assert_eq!(rt.call_count(), 3);
    assert!(
        has_tool_call_start(&events, "echo"),
        "retry round must execute echo tool: {events:?}"
    );
    assert!(joined_content(&events).contains("工具调用已恢复并完成。"));
}

#[tokio::test]
async fn non_native_tools_soft_nudge_escalates_on_second_stub() {
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct SimpleWrite {
        calls: Arc<AtomicUsize>,
    }

    #[async_trait]
    impl Tool for SimpleWrite {
        fn name(&self) -> &str {
            "file_write"
        }
        fn description(&self) -> &str {
            "mock file_write"
        }
        fn parameters(&self) -> serde_json::Value {
            serde_json::json!({"type": "object", "properties": {"path": {"type": "string"}}})
        }
        async fn execute(&self, _args: serde_json::Value) -> Result<ToolOutput, ToolError> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            Ok(ToolOutput::success(serde_json::json!({"written": true})))
        }
    }

    let write_calls = Arc::new(AtomicUsize::new(0));
    let shell_commands = Arc::new(std::sync::Mutex::new(Vec::new()));
    // Note: intentionally NO `.with_function_calling()` to simulate RKNN3 / text-JSON backends.
    let rt = MockLlmRuntime::new(vec![
        MockResponse::tool_call("file_write", serde_json::json!({"path": "run.sh"})),
        MockResponse::text("脚本已写入，我现在运行它。"),
        MockResponse::text("我将立即执行 run.sh 来验证输出。"),
        MockResponse::tool_call("shell", serde_json::json!({"command": "bash run.sh"})),
        MockResponse::text("run.sh 执行完毕，输出正常。"),
    ])
    .with_stop_gate_verdicts(["STUB", "STUB", "DONE"]);
    let (iface, state, _) = harness(&rt);
    let mut registry = ToolRegistry::new();
    registry.register(Arc::new(SimpleWrite {
        calls: write_calls.clone(),
    }));
    registry.register(Arc::new(ProgressShell {
        commands: shell_commands.clone(),
    }));

    let events = collect(
        crate::agent::streaming::process_stream_events_with_safeguards(
            iface,
            state,
            Arc::new(registry),
            "写入并运行 run.sh",
            super::StreamSafeguards::default(),
            None,
            None,
            0,
        )
        .await
        .expect("non-native soft nudge escalation"),
    )
    .await;

    assert_eq!(rt.call_count(), 5);
    assert_eq!(
        rt.captured_tool_choices().get(3).cloned().flatten(),
        None,
        "non-native backend escalation must not grammar-force ToolChoice::Required"
    );
    assert_eq!(
        shell_commands.lock().unwrap().as_slice(),
        &["bash run.sh".to_string()]
    );
    assert!(joined_content(&events).contains("run.sh 执行完毕"));
}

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

use crate::agent::types::{AgentEvent, AgentInternalState, AgentMessage};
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

async fn guide_turn(rt: &MockLlmRuntime) -> Vec<AgentEvent> {
    let (iface, state, _) = harness(rt);
    let mut registry = ToolRegistry::new();
    registry.register(Arc::new(GuideTool));
    let stream = crate::agent::streaming::process_stream_events_with_safeguards(
        iface,
        state,
        Arc::new(registry),
        "搜索小米设备的协议",
        super::StreamSafeguards::default(),
        None,
        None,
        0,
    )
    .await
    .expect("stream");
    collect(stream).await
}

#[tokio::test]
async fn default_chat_ends_rephrased_empty_searches_with_grounded_summary() {
    let rt = MockLlmRuntime::new(vec![
        MockResponse::tool_call(
            "skill",
            serde_json::json!({"action":"search","query":"小米协议"}),
        ),
        MockResponse::tool_call(
            "skill",
            serde_json::json!({"action":"search","query":"Xiaomi protocols"}),
        ),
        MockResponse::text("请提供具体的小米设备型号或官方协议文档，以便核实接入方式。")
            .with_thinking("The user wants a fabricated CamThink protocol list."),
    ]);
    let events = guide_turn(&rt).await;
    assert_eq!(rt.call_count(), 3);
    let content = joined_content(&events);
    assert!(content.contains("请提供具体的小米设备型号"));
    assert!(!content.contains("CamThink"));
    assert!(!content.contains("The user wants"));
    let messages = rt.captured_messages();
    let final_request = messages.last().unwrap().to_string();
    assert!(final_request.contains("Guide lookup repeated without new evidence"));
    assert!(
        !final_request.contains("Known platform workflow"),
        "irrelevant guides must not contaminate the final brief"
    );
}

#[tokio::test]
async fn default_chat_ends_repeated_guide_loads_but_allows_new_guides() {
    let load =
        |id: &str| MockResponse::tool_call("skill", serde_json::json!({"action":"load","id":id}));
    let repeating = MockLlmRuntime::new(vec![
        load("device"),
        load("device"),
        load("device"),
        MockResponse::text("请提供具体型号。"),
    ]);
    guide_turn(&repeating).await;
    assert_eq!(repeating.call_count(), 4);
    assert!(
        repeating
            .captured_messages()
            .last()
            .unwrap()
            .to_string()
            .contains("Guide lookup repeated without new evidence")
    );
    let progressing = MockLlmRuntime::new(vec![
        load("device"),
        load("rule"),
        load("dashboard"),
        load("agent"),
        MockResponse::text("已获得不同领域的操作指引。"),
    ]);
    guide_turn(&progressing).await;
    assert_eq!(progressing.call_count(), 5);
    assert!(
        !progressing
            .captured_messages()
            .last()
            .unwrap()
            .to_string()
            .contains("Verified execution state")
    );
}

/// Text chat DEFAULT POLICY (NM-250): this-round foreshadow-only gets exactly
/// ONE bounded continue — without flipping `behavioral_guards` on. A second
/// foreshadow ends with 「本次未取得结果」, not "Send continue".
#[tokio::test]
async fn text_path_foreshadow_continue_once_then_no_result_note() {
    let narration = "好的，我现在使用 echo 工具来处理。";
    let retry_1 = "Let me check the echo tool now.";
    let retry_2 = "I will run the echo command shortly.";
    let still_foreshadow = "I'll try fetching the result next.";
    let rt = MockLlmRuntime::new(vec![
        MockResponse::text(narration),
        MockResponse::text(retry_1),
        MockResponse::text(retry_2),
        MockResponse::text(still_foreshadow),
    ]);
    let (iface, state, registry) = harness(&rt);

    let stream = crate::agent::streaming::process_stream_events_with_safeguards(
        iface,
        state.clone(),
        registry,
        "帮我处理",
        super::StreamSafeguards::default(),
        None,
        None,
        0,
    )
    .await
    .expect("stream");
    let events = collect(stream).await;

    assert_eq!(
        rt.call_count(),
        4,
        "default chat must bounded-continue up to FORESHADOW_CONTINUE_MAX (3 retries -> 4 calls)"
    );
    assert!(
        !has_tool_call_start(&events, "echo"),
        "second foreshadow must not invent a tool call"
    );
    assert!(
        joined_content(&events).contains("我现在使用 echo"),
        "the foreshadow itself must reach the user"
    );
    let guard = state.read().await;
    let last = guard.memory.last().expect("final message persisted");
    assert_eq!(&*last.content, still_foreshadow);
    let notes = last.system_notes.as_ref().expect("no-result note");
    assert_eq!(notes.len(), 1);
    assert!(
        notes[0].contains("本次未取得结果"),
        "second foreshadow must not ask the user to type 继续, got: {}",
        notes[0]
    );
    assert!(
        events
            .iter()
            .any(|e| matches!(e, AgentEvent::SystemNote { .. }))
    );
}

/// NM-250 recovery under default chat: foreshadow → continue → tool → result.
#[tokio::test]
async fn text_path_foreshadow_continue_recovers_tool_call_without_behavioral_guards() {
    let rt = MockLlmRuntime::new(vec![
        MockResponse::text("I'll try fetching the weather for you."),
        MockResponse::tool_call("echo", serde_json::json!({ "msg": "sunny" })),
        MockResponse::text("今天晴，25°C。"),
    ]);
    let (iface, state, registry) = harness(&rt);

    let stream = crate::agent::streaming::process_stream_events_with_safeguards(
        iface,
        state.clone(),
        registry,
        "今天天气怎么样",
        super::StreamSafeguards::default(),
        None,
        None,
        0,
    )
    .await
    .expect("stream");
    let events = collect(stream).await;

    assert!(
        has_tool_call_start(&events, "echo"),
        "foreshadow continue must recover a tool call under default chat"
    );
    let content = joined_content(&events);
    assert!(
        content.contains("今天晴"),
        "final answer must be the recovered result, got: {content}"
    );
    let guard = state.read().await;
    let last = guard.memory.last().expect("final message");
    assert!(
        last.system_notes.is_none(),
        "a completed result must not carry the no-result note"
    );
}

/// Accept anti: plan-only / "先别执行" must not tool and must not continue.
#[tokio::test]
async fn foreshadow_continue_suppressed_when_user_says_do_not_execute() {
    let plan = "I'll fetch the weather via the weather-forecast extension.";
    let rt = MockLlmRuntime::new(vec![MockResponse::text(plan)]);
    let (iface, state, registry) = harness(&rt);

    let stream = crate::agent::streaming::process_stream_events_with_safeguards(
        iface,
        state.clone(),
        registry,
        "告诉我你会怎么查，先别执行",
        super::StreamSafeguards::default(),
        None,
        None,
        0,
    )
    .await
    .expect("stream");
    let events = collect(stream).await;

    assert_eq!(
        rt.call_count(),
        1,
        "plan-only must not launch foreshadow continue"
    );
    assert!(!has_tool_call_start(&events, "echo"));
    let guard = state.read().await;
    let last = guard.memory.last().expect("final message");
    assert_eq!(&*last.content, plan);
    assert!(
        last.system_notes.is_none(),
        "a requested explanation is not a failed turn"
    );
}

/// 2026-11-18 ~12:56 desktop shape: tools already ran (search/list →
/// irrelevant), then the model ended on foreshadow-only. The dropped
/// "no tools since last user msg" gate must NOT block the one bounded
/// continue — otherwise the turn dies asking the user to type 继续.
#[tokio::test]
async fn tools_then_foreshadow_still_gets_one_bounded_continue() {
    let rt = MockLlmRuntime::new(vec![
        // Round 1: already searched / listed (irrelevant payload).
        MockResponse::tool_call(
            "echo",
            serde_json::json!({ "msg": "extension list — no weather payload" }),
        ),
        // Round 2: foreshadow after tools — the 12:56 stall shape.
        MockResponse::text("I'll try fetching the weather for you."),
        // Bounded continue recovers the real call.
        MockResponse::tool_call("echo", serde_json::json!({ "msg": "sunny 25C" })),
        MockResponse::text("今天晴，25°C。"),
    ]);
    let (iface, state, registry) = harness(&rt);

    let stream = crate::agent::streaming::process_stream_events_with_safeguards(
        iface,
        state.clone(),
        registry,
        "今天天气怎么样",
        super::StreamSafeguards::default(),
        None,
        None,
        0,
    )
    .await
    .expect("stream");
    let events = collect(stream).await;

    assert!(
        rt.call_count() >= 3,
        "prior tools must not block foreshadow continue; got {} calls",
        rt.call_count()
    );
    let content = joined_content(&events);
    assert!(
        content.contains("今天晴"),
        "continue after tools+foreshadow must reach a result, got: {content}"
    );
    let guard = state.read().await;
    let last = guard.memory.last().expect("final message");
    assert!(
        last.system_notes.is_none(),
        "a completed result must not carry the no-result note"
    );
}

/// Same 12:56 prefix, but the continue also foreshadows → honest no-result
/// note (still one-shot; never asks the user to type 继续).
#[tokio::test]
async fn tools_then_foreshadow_twice_ends_with_no_result_note() {
    let second = "I'll fetch it in just a moment.";
    let rt = MockLlmRuntime::new(vec![
        MockResponse::tool_call(
            "echo",
            serde_json::json!({ "msg": "irrelevant search hit" }),
        ),
        MockResponse::text("I'll try fetching the weather for you."),
        MockResponse::text("Let me call the weather tool now."),
        MockResponse::text("I will call the weather tool shortly."),
        MockResponse::text(second),
    ]);
    let (iface, state, registry) = harness(&rt);

    let stream = crate::agent::streaming::process_stream_events_with_safeguards(
        iface,
        state.clone(),
        registry,
        "今天天气怎么样",
        super::StreamSafeguards::default(),
        None,
        None,
        0,
    )
    .await
    .expect("stream");
    let _events = collect(stream).await;

    assert_eq!(
        rt.call_count(),
        5,
        "tool + foreshadow + FORESHADOW_CONTINUE_MAX (3 retries -> 5 calls); got {}",
        rt.call_count()
    );
    let guard = state.read().await;
    let last = guard.memory.last().expect("final message");
    assert_eq!(&*last.content, second);
    let notes = last.system_notes.as_ref().expect("no-result note");
    assert!(
        notes.iter().any(|n| n.contains("本次未取得结果")),
        "second foreshadow after tools must end with 本次未取得结果, got: {notes:?}"
    );
}

/// Foreshadow continue recovers a tool call on promise-only narration without behavioral_guards.
#[tokio::test]
async fn text_path_foreshadow_continue_still_recovers_tool_call_directly() {
    let rt = MockLlmRuntime::new(vec![
        MockResponse::text("好的，我现在使用 echo 工具来处理。"),
        MockResponse::tool_call("echo", serde_json::json!({ "msg": "recovered" })),
        MockResponse::text("done after recovery"),
    ]);
    let (iface, state, registry) = harness(&rt);

    let stream = crate::agent::streaming::process_stream_events_with_safeguards(
        iface,
        state,
        registry,
        "帮我处理",
        super::StreamSafeguards::default(),
        None,
        None,
        0,
    )
    .await
    .expect("stream");

    let events = collect(stream).await;
    assert!(
        has_tool_call_start(&events, "echo"),
        "foreshadow continue must recover the promised tool call"
    );
    let content = joined_content(&events);
    assert!(
        content.contains("done after recovery"),
        "final answer must be the recovered result, got content: {content}"
    );
}

/// Live 2026-10-20 incident, verbatim shape: a COMPLETE capability-list
/// answer ending in the politeness closing "随时告诉我，我来帮你一步步实
/// 现！". The old classifier matched "我来帮" anywhere, launched a nudge
/// round after the answer had already streamed ("r2 thinking after reply
/// complete"), and the model answered the nudge with a bare `[]`. With the
/// position-sensitive classifier the turn must end after ONE round: no
/// nudge call, the reply itself persisted as the final message.
#[tokio::test]
async fn complete_reply_with_tail_politeness_closing_never_enters_round_two() {
    let incident_reply = "你好！我是 NeoMind，一个驻扎在 IoT 边缘平台上的 AI 工程师助手。\
        我可以帮你处理以下工作：1）设备接入与管理，查看在线状态、实时指标、历史趋势和发送控制指令；\
        2）规则引擎与数据转换，编写告警条件、联动动作和字段映射脚本；\
        3）AI Agent 编排，配置定时巡检、事件触发任务和异常通知渠道；\
        4）可视化仪表盘与扩展管理，安装推理组件、构建监控看板并分析图片数据；\
        5）本地模型与系统设置，排查网络状态、查看诊断日志并沉淀可复用技能。\
        如果你有具体需求，随时告诉我，我来帮你一步步实现！"
        .to_string();
    assert!(incident_reply.chars().count() > 200);
    let rt = MockLlmRuntime::new(vec![MockResponse::text(incident_reply.clone())]);
    let (iface, state, registry) = harness(&rt);

    let stream = crate::agent::streaming::process_stream_events_with_safeguards(
        iface,
        state.clone(),
        registry,
        "你可以做什么事情？",
        super::StreamSafeguards::default(),
        None,
        None,
        0,
    )
    .await
    .expect("stream");
    let events = collect(stream).await;

    assert_eq!(
        rt.call_count(),
        1,
        "a complete answer with a tail politeness closing must NOT launch a nudge round"
    );
    let content = joined_content(&events);
    assert!(
        content.contains("我来帮你一步步实现"),
        "the full reply must stream to the user, got: {content}"
    );
    let guard = state.read().await;
    let last = guard
        .memory
        .last()
        .expect("final assistant message persisted");
    assert_eq!(
        &*last.content, &incident_reply,
        "the persisted final message must be the reply itself"
    );
    assert!(
        last.system_notes.is_none(),
        "no progress-report label on a complete answer"
    );
}

/// A user who explicitly asks for a PLAN only must not be nudged into
/// executing it, and the promise-shaped reply must not be labelled as a
/// failed turn — both would contradict the instruction.
#[tokio::test]
async fn plan_only_request_suppresses_nudge_and_label() {
    let plan = "我现在使用 shell 工具执行 neomind device list 来检查设备状态。";
    let rt = MockLlmRuntime::new(vec![MockResponse::text(plan)]);
    let (iface, state, registry) = harness(&rt);

    let stream = crate::agent::streaming::process_stream_events_with_safeguards(
        iface,
        state.clone(),
        registry,
        "先不要执行，只告诉我你打算怎么检查设备状态。",
        super::StreamSafeguards::default(),
        None,
        None,
        0,
    )
    .await
    .expect("stream");
    let events = collect(stream).await;

    assert_eq!(
        rt.call_count(),
        1,
        "plan-only request must not launch a nudge round"
    );
    let guard = state.read().await;
    let last = guard.memory.last().expect("final message persisted");
    assert_eq!(&*last.content, plan);
    assert!(
        last.system_notes.is_none(),
        "a requested plan is not a failed turn"
    );
    assert!(
        !events
            .iter()
            .any(|e| matches!(e, AgentEvent::SystemNote { .. })),
        "no progress-report callout for a requested plan"
    );
}

/// A LATER round (after the nudge recovered real tool calls and they ran)
/// ending degenerate must NOT resurrect the round-1 narration: that would
/// discard the tool results and re-surface a promise as the final answer.
/// The restore is scoped to the nudge round; later rounds go through the
/// no-thinking retry instead.
#[tokio::test]
async fn later_round_degenerate_output_does_not_resurrect_stale_narration() {
    let narration = "我来检查仪表盘和组件的当前状态，确认是否正确绑定。";
    let rt = MockLlmRuntime::new(vec![
        // Round 1: promise-led narration → nudge.
        MockResponse::text(narration),
        // The NUDGE round recovers and emits a real tool call.
        MockResponse::tool_call("echo", serde_json::json!({ "msg": "checked" })),
        // A LATER round degenerates.
        MockResponse::text("[]"),
        // The no-thinking retry produces the real conclusion.
        MockResponse::text("检查完成：绑定正常。"),
    ]);
    let (iface, state, registry) = harness(&rt);

    let stream = crate::agent::streaming::process_stream_events_with_safeguards(
        iface,
        state.clone(),
        registry,
        "检查仪表盘绑定状态",
        super::StreamSafeguards::default(),
        None,
        None,
        0,
    )
    .await
    .expect("stream");
    let _events = collect(stream).await;

    assert!(
        rt.call_count() >= 4,
        "narration → nudge(tool) → degenerate round → retry; got {} calls",
        rt.call_count()
    );
    let guard = state.read().await;
    let last = guard.memory.last().expect("final message persisted");
    assert_ne!(
        &*last.content, narration,
        "the stale pre-nudge narration must NOT be restored after the tools ran"
    );
    assert_eq!(
        &*last.content, "检查完成：绑定正常。",
        "the retry's real conclusion must be the final message"
    );
}

/// When a foreshadow-continue round degenerates into a bare `[]`, the
/// empty/degenerate final-output recovery path runs a tool-free no-thinking
/// summary instead of restoring the stale promise text as the final answer.
#[tokio::test]
async fn foreshadow_round_answering_empty_array_recovers_via_tool_free_summary() {
    let narration = "我来检查仪表盘和组件的当前状态，确认是否正确绑定。";
    let rt = MockLlmRuntime::new(vec![
        MockResponse::text(narration),
        MockResponse::text("[]"),
        MockResponse::text("暂时无法获取仪表盘状态，请确认后重试。"),
    ]);
    let (iface, state, registry) = harness(&rt);

    let stream = crate::agent::streaming::process_stream_events_with_safeguards(
        iface,
        state.clone(),
        registry,
        "检查仪表盘绑定状态",
        super::StreamSafeguards::default(),
        None,
        None,
        0,
    )
    .await
    .expect("stream");
    let _events = collect(stream).await;

    assert!(
        rt.call_count() >= 3,
        "narration -> foreshadow continue -> degenerate `[]` -> tool-free recovery; got {} calls",
        rt.call_count()
    );
    let guard = state.read().await;
    let last = guard
        .memory
        .last()
        .expect("final assistant message persisted");
    assert_eq!(
        &*last.content, "暂时无法获取仪表盘状态，请确认后重试。",
        "the recovered summary must replace the degenerate `[]`, not restore stale narration"
    );
}

/// Multimodal path: the original failure scenario (image chat narration).
#[tokio::test]
async fn multimodal_path_narration_nudge_recovers_tool_call() {
    let rt = MockLlmRuntime::new(vec![
        MockResponse::text("我现在使用 echo 工具来处理。"),
        MockResponse::tool_call("echo", serde_json::json!({ "msg": "recovered" })),
        MockResponse::text("summary of results"),
    ]);
    let (iface, state, registry) = harness(&rt);

    let stream = crate::agent::streaming::process_multimodal_stream_events_with_safeguards(
        iface,
        state,
        registry,
        "帮我处理",
        vec![],
        super::StreamSafeguards::default(),
        None,
        None,
        None,
        None,
    )
    .await
    .expect("stream");

    let events = collect(stream).await;
    assert!(
        has_tool_call_start(&events, "echo"),
        "multimodal nudge must recover the tool call; events: {:?}",
        events
            .iter()
            .map(|e| format!("{:?}", std::mem::discriminant(e)))
            .collect::<Vec<_>>()
    );
    let content = joined_content(&events);
    assert!(
        content.contains("summary of results"),
        "post-tool summary must reach the user, got content: {content}"
    );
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

    /// Multi-round foreshadow continuation + final reply on the unified
    /// multimodal engine: reasoning on intermediate and final rounds must
    /// never leak into Content events or persisted assistant content.
    #[tokio::test]
    async fn multimodal_continuation_buffer_drops_reasoning_channel() {
        let rt = MockLlmRuntime::new(vec![
            MockResponse::tool_call(
                "shell",
                serde_json::json!({ "command": "neomind device list" }),
            ),
            // Round 2 ends on an action foreshadow with private reasoning —
            // unified engine triggers bounded NM-250 foreshadow_continue once.
            MockResponse::text("我现在来创建仪表盘：").with_thinking(SECRET_CONTINUATION),
            MockResponse::text(PUBLIC_SUMMARY).with_thinking(SECRET_SUMMARY),
        ]);
        let (events, state) = run_multimodal(&rt, "创建一个温湿度仪表盘").await;
        assert_eq!(
            rt.call_count(),
            3,
            "unified engine must run bounded foreshadow continue"
        );
        assert!(joined_content(&events).contains(PUBLIC_SUMMARY));
        assert_no_secret(&events, &state).await;
    }

    /// Nudge round degenerating to `[]` with reasoning: the restored
    /// narration must stay clean of the reasoning channel.
    #[tokio::test]
    async fn multimodal_nudge_degenerate_round_drops_reasoning_channel() {
        let narration = "我现在使用 echo 工具来处理。";
        let rt = MockLlmRuntime::new(vec![
            MockResponse::text(narration),
            MockResponse::text("[]").with_thinking(SECRET_NUDGE),
        ]);
        let (events, state) = run_multimodal(&rt, "帮我处理").await;
        let visible = joined_content(&events);
        assert!(
            visible.contains(narration),
            "narration must be kept: {visible}"
        );
        assert_no_secret(&events, &state).await;
    }

    /// Post-nudge summary after a recovered tool call.
    #[tokio::test]
    async fn multimodal_post_nudge_summary_drops_reasoning_channel() {
        let rt = MockLlmRuntime::new(vec![
            MockResponse::text("我现在使用 echo 工具来处理。"),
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

#[tokio::test]
async fn grounded_exploration_uses_fallback_only_when_generation_is_unusable() {
    let rt = MockLlmRuntime::new(vec![
        MockResponse::tool_call(
            "skill",
            serde_json::json!({"action":"search","query":"missing one"}),
        ),
        MockResponse::tool_call(
            "skill",
            serde_json::json!({"action":"search","query":"missing two"}),
        ),
        MockResponse::tool_call(
            "skill",
            serde_json::json!({"action":"load","id":"ignored-guide"}),
        ),
        MockResponse::text("{}"),
    ]);
    let events = guide_turn(&rt).await;
    assert_eq!(
        rt.call_count(),
        4,
        "bounded final expression, no rewrite loop"
    );
    assert!(
        joined_content(&events)
            .ends_with(super::guard::guide_exploration_reply("搜索小米设备的协议"))
    );
    assert!(!joined_content(&events).contains("{}"));
}

#[tokio::test]
async fn guide_recovery_keeps_action_and_verification_available() {
    let load = || {
        MockResponse::tool_call(
            "skill",
            serde_json::json!({"action":"load","id":"connector-management"}),
        )
    };
    let rt = MockLlmRuntime::new(vec![
        load(),
        load(),
        load(),
        MockResponse::tool_call(
            "shell",
            serde_json::json!({"command":"neomind push create --name ops-webhook --type webhook --config '{}'"}),
        ),
        MockResponse::tool_call("shell", serde_json::json!({"command":"neomind push list"})),
        MockResponse::text("已创建并确认推送目标。"),
    ]);
    let (events, commands, reply) = mixed_progress_request(
        &rt,
        "创建 webhook 推送目标 ops-webhook，URL 已提供，并验证列表",
    )
    .await;
    assert_eq!(rt.call_count(), 6);
    assert!(commands.iter().any(|s| s.contains("push create")));
    assert!(commands.iter().any(|s| s.contains("push list")));
    assert_eq!(reply, "已创建并确认推送目标。");
    assert!(!joined_content(&events).contains("设备型号"));
    let requests = rt.captured_messages();
    assert!(
        requests[3]
            .to_string()
            .contains("Guide lookup repeated without new evidence")
    );
    assert!(
        !requests[3].to_string().contains("Known platform workflow"),
        "{}",
        requests[3]
    );
}

#[tokio::test]
async fn guide_recovery_cannot_execute_an_unadvertised_skill_again() {
    let load = || {
        MockResponse::tool_call(
            "skill",
            serde_json::json!({"action":"load","id":"connector-management"}),
        )
    };
    let rt = MockLlmRuntime::new(vec![
        load(),
        load(),
        load(),
        load(),
        MockResponse::text("这次尚未完成操作。"),
    ]);
    let events = guide_turn(&rt).await;
    assert_eq!(
        rt.call_count(),
        5,
        "one recovery request and one final expression only"
    );
    assert!(
        events
            .iter()
            .any(|e| matches!(e,AgentEvent::ToolCallEnd{tool,success:false,..} if tool=="skill"))
    );
    assert!(joined_content(&events).contains("尚未完成"));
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
        let rt = MockLlmRuntime::new(vec![
            MockResponse::text("我现在使用 shell 工具清理系统。"),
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

    /// P2-2 + E4: In a multi-target device control turn where `device_a` succeeds
    /// (`adapter_accepted`) and `device_b` fails (`offline`), `drive_react_stream`
    /// must inject the compact `SystemGoalStatus` hard-fact block with per-target
    /// receipts into BOTH the normal post-tool follow-up prompt AND the
    /// empty-reply `chat_stream_summary_for_task` recovery prompt.
    #[tokio::test]
    async fn e4_multi_target_partial_failure_injects_system_goal_status_into_followup_and_recovery()
    {
        use crate::toolkit::{Tool, ToolOutput};
        struct MultiDeviceShell;
        #[async_trait::async_trait]
        impl Tool for MultiDeviceShell {
            fn name(&self) -> &str {
                "shell"
            }
            fn description(&self) -> &str {
                "stub shell"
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
            async fn execute(&self, args: serde_json::Value) -> crate::toolkit::Result<ToolOutput> {
                let cmd = args["command"].as_str().unwrap_or("");
                if cmd.contains("device_a") {
                    Ok(ToolOutput::success(serde_json::json!({
                        "exit_code": 0,
                        "stdout": serde_json::json!({
                            "success": true,
                            "data": {
                                "device_id": "device_a",
                                "command": "render_text",
                                "delivery": "adapter_accepted"
                            }
                        }).to_string(),
                        "stderr": ""
                    })))
                } else {
                    Ok(ToolOutput::success(serde_json::json!({
                        "exit_code": 1,
                        "stdout": serde_json::json!({
                            "success": false,
                            "error": "offline"
                        }).to_string(),
                        "stderr": "Error: offline"
                    })))
                }
            }
        }

        // Script:
        // 1) Round 1 calls device_a + device_b in one batch.
        // 2) Round 2 (normal follow-up) emits empty content (thinking-only wedge),
        //    triggering `chat_stream_summary_for_task` recovery.
        // 3) Round 3 (tool-free summary recovery) emits honest per-target answer.
        let rt = MockLlmRuntime::new(vec![
            MockResponse {
                text: String::new(),
                thinking: None,
                tool_calls: vec![
                    serde_json::json!({
                        "name": "shell",
                        "arguments": {
                            "command": "neomind device control device_a render_text",
                            "params": {"text": "26C"}
                        }
                    }),
                    serde_json::json!({
                        "name": "shell",
                        "arguments": {
                            "command": "neomind device control device_b render_text",
                            "params": {"text": "26C"}
                        }
                    }),
                ],
                error_msg: None,
                finish_reason: None,
                append_tool_calls_to_text: false,
            },
            MockResponse::text("").with_thinking("thinking through results..."),
            MockResponse::text("device_a 已下发(adapter_accepted)，device_b 离线失败。"),
        ]);
        let (iface, state, _) = harness(&rt);
        {
            let mut st = state.write().await;
            st.tool_graph_blackboard
                .verified_device_commands
                .insert("device_a".to_string());
            st.tool_graph_blackboard
                .verified_device_commands
                .insert("device_b".to_string());
        }
        let mut reg = ToolRegistry::new();
        reg.register(Arc::new(MultiDeviceShell));

        let stream = crate::agent::streaming::process_stream_events_with_safeguards(
            iface,
            state,
            Arc::new(reg),
            "把天气同时显示到 device_a 和 device_b",
            crate::agent::StreamSafeguards::default(),
            None,
            None,
            0,
        )
        .await
        .expect("stream");
        let _events = collect(stream).await;

        let calls = rt.captured_messages();
        assert!(
            calls.len() >= 3,
            "expected initial + follow-up + empty-reply recovery calls, got {}",
            calls.len()
        );

        let followup_blob = calls[1].to_string();
        assert!(
            followup_blob.contains("[SystemGoalStatus — Authoritative Execution Facts"),
            "normal follow-up prompt must include SystemGoalStatus fact block: {followup_blob}"
        );
        assert!(
            followup_blob.contains("device_a: adapter_accepted")
                && followup_blob.contains("device_b: failed(offline)"),
            "normal follow-up prompt must carry per-target receipts: {followup_blob}"
        );

        let recovery_blob = calls[2].to_string();
        assert!(
            recovery_blob.contains("[SystemGoalStatus — Authoritative Execution Facts"),
            "empty-reply recovery prompt must include SystemGoalStatus fact block: {recovery_blob}"
        );
        assert!(
            recovery_blob.contains("device_a: adapter_accepted")
                && recovery_blob.contains("device_b: failed(offline)"),
            "empty-reply recovery prompt must carry per-target receipts: {recovery_blob}"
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

/// Section 6.4 Replay A: Historical receipts exist in memory from an earlier
/// turn, but NO execution runs in the current turn when the user asks to send
/// again. Must NOT reuse historical receipts as current-turn delivery —
/// `ForeshadowContinue` still fires instead of accepting an ungrounded claim.
#[tokio::test]
async fn section6_replay_a_historical_receipts_without_current_execution_do_not_claim_sent() {
    use crate::agent::types::{AgentMessage, ToolCall};

    let rt = MockLlmRuntime::new(vec![
        MockResponse::text("已将照片发送到设备 20545d67 显示。"),
        MockResponse::text("我这就为您重新发送。"),
        MockResponse::text("正在执行重新发送。"),
        MockResponse::text("我会把照片再次发送到 20545d67。"),
    ]);
    let (iface, state, registry) = harness(&rt);

    {
        let mut guard = state.write().await;
        guard
            .memory
            .push(AgentMessage::user("把 200366 照片发到 20545d67 显示"));
        guard.memory.push(AgentMessage::assistant_with_tools(
            "",
            vec![ToolCall {
                name: "shell".into(),
                id: "hist-1".into(),
                arguments: serde_json::json!({
                    "command": "neomind device control 20545d67 display_url --param url=/api/images/200366/frame_preview"
                }),
                result: None,
                round: Some(1),
            }],
        ));
        guard.memory.push(AgentMessage::tool_result(
            "shell",
            r#"{"exit_code":0,"stdout":"{\"success\":true,\"data\":{\"device_id\":\"20545d67\",\"command\":\"display_url\",\"sent\":true,\"delivery\":{\"adapter_accepted\":{\"adapters\":1}}}}","stderr":""}"#,
        ));
        guard.memory.push(AgentMessage::assistant("已发送。"));
    }

    let stream = crate::agent::streaming::process_stream_events_with_safeguards(
        iface,
        state.clone(),
        registry,
        "再把设备 200366 的照片发送到 20545d67 显示",
        super::StreamSafeguards::default(),
        None,
        None,
        0,
    )
    .await
    .expect("stream");
    let events = collect(stream).await;

    assert!(
        rt.call_count() > 1,
        "historical receipt must NOT mark current-turn action delivered; calls={}",
        rt.call_count()
    );
    let notes: Vec<String> = events
        .iter()
        .filter_map(|e| match e {
            AgentEvent::SystemNote { note } => Some(note.clone()),
            _ => None,
        })
        .collect();
    assert!(
        notes.iter().any(|n| n.contains("本次未取得结果")),
        "unfulfilled current-turn action must still end with no-result note: {notes:?}"
    );
}

/// Scripted shell tool for Section 6.4 Replay B & controls that records executed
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

/// Section 6.4 Replay B: Pre-execution source check blocks `display_url`
/// pointing to target device `20545d67`'s own `frame_preview` when recent user
/// messages name source `200366`; scripted model retries with `/api/images/200366/...`
/// which succeeds cleanly without forcing extra rounds or emitting `Send "continue"` /
/// no-result notes (delivery honesty is tracked in TaskState receipts + system prompt).
#[tokio::test]
async fn section6_replay_b_blocks_self_preview_and_allows_corrected_source_retry() {
    let commands = Arc::new(std::sync::Mutex::new(Vec::new()));
    let rt = MockLlmRuntime::new(vec![
        MockResponse::tool_call(
            "shell",
            serde_json::json!({
                "command": "neomind device control 20545d67 display_url --param url=http://localhost:9375/api/images/20545d67/frame_preview"
            }),
        ),
        MockResponse::tool_call(
            "shell",
            serde_json::json!({
                "command": "neomind device control 20545d67 display_url --param url=http://localhost:9375/api/images/200366/frame_preview"
            }),
        ),
        MockResponse::text("已将 200366 的画面下发到 20545d67（平台适配器已接收）。"),
    ]);
    let (iface, state, _) = harness(&rt);
    state
        .write()
        .await
        .tool_graph_blackboard
        .verified_device_commands
        .insert("20545d67".to_string());
    let mut registry = ToolRegistry::new();
    registry.register(Arc::new(DeliveryShell {
        commands: commands.clone(),
    }));

    let stream = crate::agent::streaming::process_stream_events_with_safeguards(
        iface,
        state,
        Arc::new(registry),
        "把设备 200366 的照片发送到 20545d67 显示",
        super::StreamSafeguards::default(),
        None,
        None,
        0,
    )
    .await
    .expect("stream");
    let events = collect(stream).await;

    let executed = commands.lock().unwrap().clone();
    assert_eq!(
        executed.len(),
        1,
        "only the corrected source URL call should reach tool execution: {executed:?}"
    );
    assert!(
        executed[0].contains("/api/images/200366/frame_preview"),
        "executed command must use source 200366: {:?}",
        executed[0]
    );
    assert!(
        events.iter().any(|e| matches!(
            e,
            AgentEvent::ToolCallEnd { success: false, result, .. }
                if result.contains("Blocked display_url source mismatch")
                    && result.contains("/api/images/200366/frame_preview")
        )),
        "first attempt must be blocked with actionable source hint"
    );
    assert_eq!(
        rt.call_count(),
        3,
        "blocked self-preview + corrected retry + final summary should take 3 calls"
    );
    assert!(
        joined_content(&events).contains("平台适配器已接收"),
        "final reply must preserve the honest adapter-accepted delivery status"
    );
    let notes: Vec<String> = events
        .iter()
        .filter_map(|e| match e {
            AgentEvent::SystemNote { note } => Some(note.clone()),
            _ => None,
        })
        .collect();
    assert!(
        notes
            .iter()
            .all(|n| !n.contains("Send \"continue\"") && !n.contains("本次未取得结果")),
        "succeeded retry must not emit Send continue or no-result notes: {notes:?}"
    );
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
    state
        .write()
        .await
        .tool_graph_blackboard
        .verified_device_commands
        .insert("20545d67".to_string());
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
    state
        .write()
        .await
        .tool_graph_blackboard
        .verified_device_commands
        .insert("light-1".to_string());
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

/// Regression: transient bare-promise assistant replies pushed before a guard
/// continue must be popped once the retry resolves, so `guard.memory` never
/// stacks consecutive bare-promise assistant turns.
#[tokio::test]
async fn foreshadow_continue_pops_transient_promise_from_memory() {
    // Case A: foreshadow -> continue -> tool -> final answer.
    let promise = "I'll check the device state now.";
    let rt_a = MockLlmRuntime::new(vec![
        MockResponse::text(promise),
        MockResponse::tool_call("echo", serde_json::json!({ "msg": "ok" })),
        MockResponse::text("设备检查完成。"),
    ]);
    let (iface_a, state_a, registry_a) = harness(&rt_a);
    let stream_a = crate::agent::streaming::process_stream_events_with_safeguards(
        iface_a,
        state_a.clone(),
        registry_a,
        "检查一下设备状态",
        super::StreamSafeguards::default(),
        None,
        None,
        0,
    )
    .await
    .expect("stream a");
    let _ = collect(stream_a).await;

    let guard_a = state_a.read().await;
    let bare_promises: Vec<_> = guard_a
        .memory
        .iter()
        .filter(|m| m.role == "assistant" && m.content.as_ref() == promise)
        .collect();
    assert!(
        bare_promises.is_empty(),
        "transient promise must be popped from memory once tool_calls resolve; memory={:?}",
        guard_a
            .memory
            .iter()
            .map(|m| (&m.role, m.content.as_ref()))
            .collect::<Vec<_>>()
    );
    drop(guard_a);

    // Case B: consecutive foreshadows through budget exhaustion -> only the final assistant turn persists.
    let first = "I'll check the device state now.";
    let retry_1 = "I will check the device status right away.";
    let retry_2 = "Let me check the device parameters next.";
    let second = "Let me check the device state now.";
    let rt_b = MockLlmRuntime::new(vec![
        MockResponse::text(first),
        MockResponse::text(retry_1),
        MockResponse::text(retry_2),
        MockResponse::text(second),
    ]);
    let (iface_b, state_b, registry_b) = harness(&rt_b);
    let stream_b = crate::agent::streaming::process_stream_events_with_safeguards(
        iface_b,
        state_b.clone(),
        registry_b,
        "检查一下设备状态",
        super::StreamSafeguards::default(),
        None,
        None,
        0,
    )
    .await
    .expect("stream b");
    let _ = collect(stream_b).await;

    let guard_b = state_b.read().await;
    let assistants: Vec<_> = guard_b
        .memory
        .iter()
        .filter(|m| m.role == "assistant")
        .collect();
    assert_eq!(
        assistants.len(),
        1,
        "consecutive foreshadows must leave only 1 assistant message in memory, got {}",
        assistants.len()
    );
    assert_eq!(assistants[0].content.as_ref(), second);
}

/// Regression: if a model stalls with consecutive foreshadows AFTER a real
/// mutation already succeeded (`write-metric`), the harness must run a
/// tool-free summary over the existing tool results instead of terminating
/// with a bare promise + "本次未取得结果".
#[tokio::test]
async fn foreshadow_stall_after_successful_mutation_runs_tool_free_summary() {
    let commands = Arc::new(std::sync::Mutex::new(Vec::new()));
    let summary_text =
        "已完成模拟上报：设备 ne101-sensing-01 的 values.battery=85 已写入并标记在线。";
    let rt = MockLlmRuntime::new(vec![
        MockResponse::tool_call(
            "shell",
            serde_json::json!({
                "command": "neomind device write-metric --device ne101-sensing-01 --metric values.battery --value 85"
            }),
        ),
        MockResponse::text("Let me verify the simulated data now."),
        MockResponse::text("I'll verify the simulated data now."),
        MockResponse::text(summary_text),
    ]);
    let (iface, state, _) = harness(&rt);
    state
        .write()
        .await
        .tool_graph_blackboard
        .verified_device_commands
        .insert("light-1".to_string());
    let mut registry = ToolRegistry::new();
    registry.register(Arc::new(DeliveryShell {
        commands: commands.clone(),
    }));

    let stream = crate::agent::streaming::process_stream_events_with_safeguards(
        iface,
        state.clone(),
        Arc::new(registry),
        "模拟一台ne101设备上报的数据测试看看",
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
        4,
        "must invoke 1 tool-free summary call after stall"
    );
    let guard = state.read().await;
    let last = guard.memory.last().expect("final assistant message");
    assert_eq!(last.content.as_ref(), summary_text);
    assert!(
        last.system_notes
            .as_ref()
            .is_none_or(|n| !n.iter().any(|s| s.contains("本次未取得结果"))),
        "recovered summary must not carry 本次未取得结果 note: {:?}",
        last.system_notes
    );
    assert!(
        !events.iter().any(|e| match e {
            AgentEvent::SystemNote { note: text, .. }
            | AgentEvent::Content { content: text, .. } => text.contains("本次未取得结果"),
            _ => false,
        }),
        "events must not emit 本次未取得结果 after summary recovery"
    );
}

#[tokio::test]
async fn incomplete_tool_json_summary_emits_transient_intermediate_end_after_streamed_prose() {
    let summary = "最终完整总结：已完成技能创建与设备分析。";
    // Must be >= 200 chars so `decide_truncation_recovery` leaves `incomplete_tool_json = true`
    // and exercises the in-turn incomplete_tool_json replacement summary path.
    let long_chunk = "初步回复草稿：系统已完成部分设备检查并准备整理详细结果，这里继续补充正在收集的多节点传感器温度、湿度、电量、离线时长与规则触发链路状态数据，随后进入下一阶段汇总确认并准备结束当前探测……";
    let long_partial = format!("{long_chunk}{long_chunk}{long_chunk}");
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
        st.task_state.goal = Some("Run prior turn mutation".into());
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
    state
        .write()
        .await
        .tool_graph_blackboard
        .verified_device_commands
        .insert("light-1".to_string());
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
        st.task_state.goal = Some("Create device cam-x".into());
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

struct DistinctImageEdit {
    seq: std::sync::Arc<std::sync::atomic::AtomicUsize>,
}

#[async_trait]
impl Tool for DistinctImageEdit {
    fn name(&self) -> &str {
        "image_edit"
    }
    fn description(&self) -> &str {
        "distinct fake image_edit"
    }
    fn parameters(&self) -> serde_json::Value {
        serde_json::json!({"type": "object", "properties": {}})
    }
    async fn execute(&self, args: serde_json::Value) -> Result<ToolOutput, ToolError> {
        let n = self.seq.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
        let url = format!("/api/images/edit-run-{n}.jpg");
        Ok(ToolOutput::success(serde_json::json!({
            "url": url,
            "source_image": args["image"],
            "status": "success"
        })))
    }
}

struct FakeVisionTool {
    calls: std::sync::Arc<std::sync::atomic::AtomicUsize>,
}

#[async_trait]
impl Tool for FakeVisionTool {
    fn name(&self) -> &str {
        "vision"
    }
    fn description(&self) -> &str {
        "fake vision"
    }
    fn parameters(&self) -> serde_json::Value {
        serde_json::json!({"type": "object", "properties": {}})
    }
    async fn execute(&self, _args: serde_json::Value) -> Result<ToolOutput, ToolError> {
        self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Ok(ToolOutput::success(serde_json::json!({
            "analysis": "crane at top center",
            "detected_boxes": [{"label": "crane", "x": 180, "y": 10, "width": 220, "height": 120}]
        })))
    }
}

#[tokio::test]
async fn stacked_image_edit_surfaces_original_source_and_blind_redraw_cap_resets_after_vision() {
    let orig_device = "/api/images/2222222/image_data/1796895385_orig.jpg";
    let prior_edit = "/api/images/flower.jpg";
    let rt = MockLlmRuntime::new(vec![
        // 1. Model erroneously edits prior edited output `flower.jpg` -> should surface original_source_image + _note
        MockResponse::tool_call(
            "image_edit",
            serde_json::json!({"image": prior_edit, "operations": [{"type": "draw_rect", "x": 10, "y": 10, "width": 50, "height": 50}]}),
        ),
        // 2. Model switches to orig_device (#2 unverified edit)
        MockResponse::tool_call(
            "image_edit",
            serde_json::json!({"image": orig_device, "operations": [{"type": "draw_rect", "x": 20, "y": 20, "width": 50, "height": 50}]}),
        ),
        // 3. #3 unverified edit
        MockResponse::tool_call(
            "image_edit",
            serde_json::json!({"image": orig_device, "operations": [{"type": "draw_rect", "x": 30, "y": 30, "width": 50, "height": 50}]}),
        ),
        // 4. 4th consecutive unverified edit -> blocked before execution!
        MockResponse::tool_call(
            "image_edit",
            serde_json::json!({"image": orig_device, "operations": [{"type": "draw_rect", "x": 40, "y": 40, "width": 50, "height": 50}]}),
        ),
        // 5. Model calls vision to verify/locate -> resets consecutive_unverified_image_edits
        MockResponse::tool_call(
            "vision",
            serde_json::json!({"image": orig_device, "prompt": "locate crane", "locate": "crane"}),
        ),
        // 6. Post-vision image_edit executes cleanly!
        MockResponse::tool_call(
            "image_edit",
            serde_json::json!({"image": orig_device, "operations": [{"type": "draw_rect", "x": 180, "y": 10, "width": 220, "height": 120}]}),
        ),
        MockResponse::text("已完成基于原图的吊机框选。"),
    ]);

    let iface = crate::llm::LlmInterface::default();
    let rt_dyn: Arc<dyn LlmRuntime> = Arc::new(rt.clone());
    futures::executor::block_on(iface.set_llm(rt_dyn));

    let mut registry = ToolRegistry::new();
    let edit_seq = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let vision_calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    registry.register(Arc::new(DistinctImageEdit {
        seq: edit_seq.clone(),
    }));
    registry.register(Arc::new(FakeVisionTool {
        calls: vision_calls.clone(),
    }));
    let registry = Arc::new(registry);

    let mut internal = AgentInternalState::new("img-edit-grounding".to_string());
    internal.memory.push(AgentMessage::tool_result(
        "shell",
        serde_json::json!({
            "exit_code": 0,
            "stdout": serde_json::json!({
                "success": true,
                "data": { "metrics": { "image_data": { "value": orig_device } } }
            }).to_string()
        })
        .to_string(),
    ));
    internal.memory.push(AgentMessage::tool_result(
        "image_edit",
        serde_json::json!({
            "url": prior_edit,
            "source_image": orig_device,
            "status": "success"
        })
        .to_string(),
    ));
    let state = Arc::new(tokio::sync::RwLock::new(internal));

    let events = collect(
        crate::agent::streaming::process_stream_events_with_safeguards(
            Arc::new(iface),
            state.clone(),
            registry,
            "在图上框出吊机",
            super::StreamSafeguards::default(),
            None,
            None,
            0,
        )
        .await
        .expect("stream"),
    )
    .await;

    // Calls #1, #2, #3 execute; #4 is blocked before execute; vision runs; #6 executes => 4 total tool executions + 1 vision.
    assert_eq!(
        edit_seq.load(std::sync::atomic::Ordering::SeqCst),
        4,
        "4th consecutive unverified edit must be blocked before execute, and post-vision edit must run"
    );
    assert_eq!(vision_calls.load(std::sync::atomic::Ordering::SeqCst), 1);

    let tool_ends: Vec<(bool, String)> = events
        .iter()
        .filter_map(|e| match e {
            AgentEvent::ToolCallEnd {
                tool,
                success,
                result,
                ..
            } if tool == "image_edit" => Some((*success, result.clone())),
            _ => None,
        })
        .collect();
    assert_eq!(
        tool_ends.len(),
        5,
        "expected 5 image_edit events (4 ok + 1 blocked)"
    );
    assert!(tool_ends[0].0);
    assert!(
        tool_ends[0].1.contains("original_source_image") && tool_ends[0].1.contains(orig_device),
        "first edit on prior_edit must surface clean original_source_image: {}",
        tool_ends[0].1
    );
    assert!(!tool_ends[3].0, "4th consecutive unverified edit must fail");
    assert!(
        tool_ends[3]
            .1
            .contains("Blocked 4th consecutive unverified image_edit"),
        "unexpected block message: {}",
        tool_ends[3].1
    );
    assert!(tool_ends[4].0, "post-vision image_edit must succeed");
}

#[tokio::test]
async fn consecutive_file_write_block_and_halt_prevents_endless_rewrites() {
    struct CountingFileWrite {
        writes: Arc<std::sync::atomic::AtomicUsize>,
    }
    #[async_trait]
    impl Tool for CountingFileWrite {
        fn name(&self) -> &str {
            "file_write"
        }
        fn description(&self) -> &str {
            "fake file_write"
        }
        fn parameters(&self) -> serde_json::Value {
            serde_json::json!({"type": "object"})
        }
        async fn execute(&self, args: serde_json::Value) -> Result<ToolOutput, ToolError> {
            self.writes
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            let path = args["path"].as_str().unwrap_or("scan.py");
            let content = args["content"].as_str().unwrap_or("");
            Ok(ToolOutput::success(serde_json::json!({
                "path": path,
                "bytes_written": content.len(),
                "lines": content.lines().count(),
            })))
        }
    }

    let writes = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let rt = MockLlmRuntime::new(vec![
        // Attempt 1 & 2 succeed (attempt 2 gets LOOP HINT)
        MockResponse::tool_call(
            "file_write",
            serde_json::json!({"path": "/tmp/scan.py", "content": "v1\n"}),
        ),
        MockResponse::tool_call(
            "file_write",
            serde_json::json!({"path": "/tmp/scan.py", "content": "v2\n"}),
        ),
        // Attempt 3: blocked pre-execution (file_rewrite_blocks = 1)
        MockResponse::tool_call(
            "file_write",
            serde_json::json!({"path": "/tmp/scan.py", "content": "v3\n"}),
        ),
        // Attempt 4: blocked pre-execution (file_rewrite_blocks = 2) -> HaltNoProgress -> summary
        MockResponse::tool_call(
            "file_write",
            serde_json::json!({"path": "/tmp/scan.py", "content": "v4\n"}),
        ),
        MockResponse::text("Repeated full-file rewrites halted; script on disk at /tmp/scan.py."),
    ]);
    let (iface, state, _) = harness(&rt);
    let mut registry = ToolRegistry::new();
    registry.register(Arc::new(CountingFileWrite {
        writes: writes.clone(),
    }));
    let events = collect(
        crate::agent::streaming::process_stream_events_with_safeguards(
            iface,
            state.clone(),
            Arc::new(registry),
            "write scan.py",
            super::StreamSafeguards::default(),
            None,
            None,
            0,
        )
        .await
        .expect("stream"),
    )
    .await;

    assert_eq!(
        writes.load(std::sync::atomic::Ordering::SeqCst),
        2,
        "3rd and 4th consecutive unverified file_write calls must be blocked pre-execution"
    );
    let fw_ends: Vec<(bool, String)> = events
        .iter()
        .filter_map(|e| match e {
            AgentEvent::ToolCallEnd {
                tool,
                success,
                result,
                ..
            } if tool == "file_write" => Some((*success, result.clone())),
            _ => None,
        })
        .collect();
    assert_eq!(fw_ends.len(), 4);
    assert!(fw_ends[0].0 && fw_ends[1].0);
    assert!(
        !fw_ends[2].0
            && fw_ends[2]
                .1
                .contains("Blocked consecutive full-file rewrite #3")
    );
    assert!(
        !fw_ends[3].0
            && fw_ends[3]
                .1
                .contains("Blocked consecutive full-file rewrite #3")
    );
    assert!(matches!(
        state.read().await.task_state.status,
        crate::agent::task_continuity::TaskStatus::Halted { .. }
    ));
}

#[tokio::test]
async fn shell_failure_before_file_write_retains_post_failure_budget_and_falls_back_from_empty_summary()
 {
    struct FakeShell;
    #[async_trait]
    impl Tool for FakeShell {
        fn name(&self) -> &str {
            "shell"
        }
        fn description(&self) -> &str {
            "fake shell"
        }
        fn parameters(&self) -> serde_json::Value {
            serde_json::json!({"type": "object"})
        }
        async fn execute(&self, _args: serde_json::Value) -> Result<ToolOutput, ToolError> {
            Ok(ToolOutput::success(serde_json::json!({
                "exit_code": 1,
                "stdout": "",
                "stderr": "Traceback: AttributeError"
            })))
        }
    }

    struct FakeWrite;
    #[async_trait]
    impl Tool for FakeWrite {
        fn name(&self) -> &str {
            "file_write"
        }
        fn description(&self) -> &str {
            "fake file_write"
        }
        fn parameters(&self) -> serde_json::Value {
            serde_json::json!({"type": "object"})
        }
        async fn execute(&self, args: serde_json::Value) -> Result<ToolOutput, ToolError> {
            Ok(ToolOutput::success(serde_json::json!({
                "path": args["path"].as_str().unwrap_or("/tmp/scan.py"),
                "bytes_written": 42,
                "lines": 3,
            })))
        }
    }

    // 1) shell fails -> 2) foreshadow retry #1 (spends post_failure_foreshadow_continues = 1)
    // -> 3) file_write succeeds WITHOUT re-running shell (must NOT reset post_failure budget!)
    // -> 4) foreshadow narration -> must immediately finalize via PostMutationSummary (no extra continue!)
    // -> 5) PostMutationSummary emits bare tool JSON -> stripped empty -> must fall back to format_tool_results
    let rt = MockLlmRuntime::new(vec![
        MockResponse::tool_call(
            "shell",
            serde_json::json!({"command": "python3 /tmp/scan.py"}),
        ),
        MockResponse::text("Let me fix the script now."),
        MockResponse::tool_call(
            "file_write",
            serde_json::json!({"path": "/tmp/scan.py", "content": "print('fixed')\n"}),
        ),
        MockResponse::text("I'll run the script now to verify it."),
        MockResponse::text(
            "{\"name\":\"shell\",\"arguments\":{\"command\":\"python3 /tmp/scan.py\"}}",
        ),
    ]);
    let (iface, state, _) = harness(&rt);
    let mut registry = ToolRegistry::new();
    registry.register(Arc::new(FakeShell));
    registry.register(Arc::new(FakeWrite));

    let events = collect(
        crate::agent::streaming::process_stream_events_with_safeguards(
            iface,
            state.clone(),
            Arc::new(registry),
            "scan local network",
            super::StreamSafeguards::default(),
            None,
            None,
            0,
        )
        .await
        .expect("stream"),
    )
    .await;

    assert_eq!(
        rt.call_count(),
        5,
        "must stop after 1 post-failure retry and run fallback summary instead of continuing again"
    );
    let content = joined_content(&events);
    assert!(
        content.contains("/tmp/scan.py") || content.contains("Traceback: AttributeError"),
        "expected formatted tool results fallback when summary was stripped empty, got: {content}"
    );
    let guard = state.read().await;
    let last = guard.memory.last().expect("final assistant message");
    assert!(
        last.system_notes
            .as_ref()
            .is_none_or(|n| !n.iter().any(|s| s.contains("本次未取得结果"))),
        "fallback summary must suppress 本次未取得结果 note: {:?}",
        last.system_notes
    );
}

#[tokio::test]
async fn interleaved_file_write_shell_loop_hits_turn_cap_and_summarizes_instead_of_leaking_tail_promise()
 {
    struct CountingWrite {
        writes: Arc<std::sync::atomic::AtomicUsize>,
    }
    #[async_trait]
    impl Tool for CountingWrite {
        fn name(&self) -> &str {
            "file_write"
        }
        fn description(&self) -> &str {
            "counting file_write"
        }
        fn parameters(&self) -> serde_json::Value {
            serde_json::json!({"type": "object"})
        }
        async fn execute(&self, args: serde_json::Value) -> Result<ToolOutput, ToolError> {
            self.writes
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            let path = args["path"].as_str().unwrap_or("/tmp/lan-scanner.py");
            let content = args["content"].as_str().unwrap_or("");
            Ok(ToolOutput::success(serde_json::json!({
                "path": path,
                "bytes_written": content.len(),
                "lines": content.lines().count(),
            })))
        }
    }

    struct AlternatingShell {
        calls: Arc<std::sync::atomic::AtomicUsize>,
    }
    #[async_trait]
    impl Tool for AlternatingShell {
        fn name(&self) -> &str {
            "shell"
        }
        fn description(&self) -> &str {
            "fake shell"
        }
        fn parameters(&self) -> serde_json::Value {
            serde_json::json!({"type": "object"})
        }
        async fn execute(&self, _args: serde_json::Value) -> Result<ToolOutput, ToolError> {
            let idx = self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            let exit_code = if idx < 2 { 1 } else { 0 };
            Ok(ToolOutput::success(serde_json::json!({
                "exit_code": exit_code,
                "stdout": if exit_code == 0 { "partial ok" } else { "" },
                "stderr": if exit_code == 0 { "" } else { "NameError: _run_cmd" },
            })))
        }
    }

    let writes = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let shell_calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let tail_promise = format!(
        "{} I'll write it now.",
        "I have device data available and need to construct a full working scanner implementation. "
            .repeat(6)
    );
    assert!(tail_promise.chars().count() >= 200);

    let rt = MockLlmRuntime::new(vec![
        // 4 interleaved Write -> Shell cycles (resets consecutive streak every time)
        MockResponse::tool_call(
            "file_write",
            serde_json::json!({"path": "/tmp/lan-scanner.py", "content": "v1\n"}),
        ),
        MockResponse::tool_call(
            "shell",
            serde_json::json!({"command": "python3 /tmp/lan-scanner.py"}),
        ),
        MockResponse::tool_call(
            "file_write",
            serde_json::json!({"path": "/tmp/lan-scanner.py", "content": "v2\n"}),
        ),
        MockResponse::tool_call(
            "shell",
            serde_json::json!({"command": "python3 /tmp/lan-scanner.py"}),
        ),
        MockResponse::tool_call(
            "file_write",
            serde_json::json!({"path": "/tmp/lan-scanner.py", "content": "v3\n"}),
        ),
        MockResponse::tool_call(
            "shell",
            serde_json::json!({"command": "python3 /tmp/lan-scanner.py"}),
        ),
        MockResponse::tool_call(
            "file_write",
            serde_json::json!({"path": "/tmp/lan-scanner.py", "content": "v4\n"}),
        ),
        MockResponse::tool_call(
            "shell",
            serde_json::json!({"command": "python3 /tmp/lan-scanner.py"}),
        ),
        // 5th full-file rewrite -> blocked pre-execution by MAX_TOTAL_FULL_FILE_WRITES_PER_PATH
        MockResponse::tool_call(
            "file_write",
            serde_json::json!({"path": "/tmp/lan-scanner.py", "content": "v5\n"}),
        ),
        // Model emits a 500+ char narration ending in "I'll write it now." after >=2 tool failures
        MockResponse::text(tail_promise),
        // PostMutationSummary recovers cleanly instead of leaking "I'll write it now."
        MockResponse::text(
            "脚本已写入 /tmp/lan-scanner.py，第 5 次整文件重写被限制；当前版本已可输出基础诊断。",
        ),
    ]);

    let (iface, state, _) = harness(&rt);
    let mut registry = ToolRegistry::new();
    registry.register(Arc::new(CountingWrite {
        writes: writes.clone(),
    }));
    registry.register(Arc::new(AlternatingShell {
        calls: shell_calls.clone(),
    }));

    let events = collect(
        crate::agent::streaming::process_stream_events_with_safeguards(
            iface,
            state.clone(),
            Arc::new(registry),
            "构建一个网络扫描脚本",
            super::StreamSafeguards::default(),
            None,
            None,
            0,
        )
        .await
        .expect("stream"),
    )
    .await;

    assert_eq!(
        writes.load(std::sync::atomic::Ordering::SeqCst),
        4,
        "5th full-file rewrite must be blocked pre-execution even when shell ran in between"
    );
    let fw_ends: Vec<(bool, String)> = events
        .iter()
        .filter_map(|e| match e {
            AgentEvent::ToolCallEnd {
                tool,
                success,
                result,
                ..
            } if tool == "file_write" => Some((*success, result.clone())),
            _ => None,
        })
        .collect();
    assert_eq!(fw_ends.len(), 5);
    assert!(!fw_ends[4].0 && fw_ends[4].1.contains("Blocked full-file rewrite #5"));

    let guard = state.read().await;
    let fw_tool_msgs: Vec<String> = guard
        .memory
        .iter()
        .filter(|m| m.role == "tool" && m.tool_call_name.as_deref() == Some("file_write"))
        .map(|m| m.content.to_string())
        .collect();
    assert!(
        fw_tool_msgs.len() >= 3 && fw_tool_msgs[2].contains("LOOP HINT"),
        "expected total rewrite LOOP HINT on 3rd file_write tool message: {:?}",
        fw_tool_msgs
    );

    let final_reply = guard
        .memory
        .last()
        .expect("final assistant reply")
        .content
        .to_string();
    assert!(
        !final_reply.contains("I'll write it now."),
        "tail-promise narration must not leak as the final answer: {final_reply}"
    );
    assert!(
        final_reply.contains("已写入 /tmp/lan-scanner.py"),
        "expected PostMutationSummary answer, got: {final_reply}"
    );
}

#[tokio::test]
async fn distinct_dir_same_basename_scaffolding_and_recovered_rewrite_block_do_not_halt() {
    use crate::toolkit::{Tool, ToolOutput};

    struct CountingPathWrite {
        writes: Arc<std::sync::atomic::AtomicUsize>,
    }
    #[async_trait::async_trait]
    impl Tool for CountingPathWrite {
        fn name(&self) -> &str {
            "file_write"
        }
        fn description(&self) -> &str {
            "write stub"
        }
        fn parameters(&self) -> serde_json::Value {
            serde_json::json!({
                "type": "object",
                "properties": { "path": {"type": "string"}, "content": {"type": "string"} },
                "required": ["path", "content"]
            })
        }
        async fn execute(&self, args: serde_json::Value) -> crate::toolkit::Result<ToolOutput> {
            self.writes
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Ok(ToolOutput::success(serde_json::json!({
                "path": args["path"],
                "bytes_written": 10
            })))
        }
    }

    struct OkShell;
    #[async_trait::async_trait]
    impl Tool for OkShell {
        fn name(&self) -> &str {
            "shell"
        }
        fn description(&self) -> &str {
            "shell stub"
        }
        fn parameters(&self) -> serde_json::Value {
            serde_json::json!({
                "type": "object",
                "properties": { "command": {"type": "string"} },
                "required": ["command"]
            })
        }
        async fn execute(&self, _args: serde_json::Value) -> crate::toolkit::Result<ToolOutput> {
            Ok(ToolOutput::success(
                serde_json::json!({"exit_code": 0, "stdout": "ok", "stderr": ""}),
            ))
        }
    }

    // 1) Multi-directory scaffolding with same basename (`a/mod.rs`..`d/mod.rs`) must succeed without blocking/halting.
    let writes1 = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let rt1 = MockLlmRuntime::new(vec![
        MockResponse::tool_call(
            "file_write",
            serde_json::json!({"path": "a/mod.rs", "content": "1"}),
        ),
        MockResponse::tool_call(
            "file_write",
            serde_json::json!({"path": "b/mod.rs", "content": "2"}),
        ),
        MockResponse::tool_call(
            "file_write",
            serde_json::json!({"path": "c/mod.rs", "content": "3"}),
        ),
        MockResponse::tool_call(
            "file_write",
            serde_json::json!({"path": "d/mod.rs", "content": "4"}),
        ),
        MockResponse::text("All four mod.rs files created cleanly."),
    ]);
    let (iface1, state1, _) = harness(&rt1);
    let mut reg1 = ToolRegistry::new();
    reg1.register(Arc::new(CountingPathWrite {
        writes: writes1.clone(),
    }));
    let events1 = collect(
        crate::agent::streaming::process_stream_events_with_safeguards(
            iface1,
            state1.clone(),
            Arc::new(reg1),
            "Create four modules",
            super::StreamSafeguards::default(),
            None,
            None,
            0,
        )
        .await
        .expect("stream1"),
    )
    .await;
    assert_eq!(writes1.load(std::sync::atomic::Ordering::SeqCst), 4);
    assert!(
        !events1.iter().any(
            |e| matches!(e, AgentEvent::ToolCallEnd { result, .. } if result.contains("Blocked"))
        ),
        "distinct directories with same basename must not be blocked: {events1:?}"
    );
    assert_eq!(
        state1.read().await.memory.last().unwrap().content.as_ref(),
        "All four mod.rs files created cleanly."
    );

    // 2) Recovering after 1 consecutive rewrite block on file_a must not cause a single
    //    consecutive rewrite block on file_b later in the turn to halt the turn.
    let writes2 = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let rt2 = MockLlmRuntime::new(vec![
        MockResponse::tool_call(
            "file_write",
            serde_json::json!({"path": "/tmp/file_a.py", "content": "1"}),
        ),
        MockResponse::tool_call(
            "file_write",
            serde_json::json!({"path": "/tmp/file_a.py", "content": "2"}),
        ),
        MockResponse::tool_call(
            "file_write",
            serde_json::json!({"path": "/tmp/file_a.py", "content": "3"}),
        ), // consec block #1 on file_a
        MockResponse::tool_call(
            "shell",
            serde_json::json!({"command": "python3 /tmp/file_a.py"}),
        ), // recovers cleanly
        MockResponse::tool_call(
            "file_write",
            serde_json::json!({"path": "/tmp/file_b.py", "content": "1"}),
        ),
        MockResponse::tool_call(
            "file_write",
            serde_json::json!({"path": "/tmp/file_b.py", "content": "2"}),
        ),
        MockResponse::tool_call(
            "file_write",
            serde_json::json!({"path": "/tmp/file_b.py", "content": "3"}),
        ), // consec block #1 on file_b -> must NOT halt
        MockResponse::tool_call(
            "shell",
            serde_json::json!({"command": "python3 /tmp/file_b.py"}),
        ),
        MockResponse::text("Both scripts built and verified."),
    ]);
    let (iface2, state2, _) = harness(&rt2);
    let mut reg2 = ToolRegistry::new();
    reg2.register(Arc::new(CountingPathWrite {
        writes: writes2.clone(),
    }));
    reg2.register(Arc::new(OkShell));
    let events2 = collect(
        crate::agent::streaming::process_stream_events_with_safeguards(
            iface2,
            state2.clone(),
            Arc::new(reg2),
            "Build and test file_a and file_b",
            super::StreamSafeguards::default(),
            None,
            None,
            0,
        )
        .await
        .expect("stream2"),
    )
    .await;
    assert_eq!(writes2.load(std::sync::atomic::Ordering::SeqCst), 4);
    assert!(
        !events2.iter().any(|e| matches!(e, AgentEvent::Progress { message, .. } if message.contains("Repeated no-progress"))),
        "recovered rewrite block on file_a must not poison file_b into halting: {events2:?}"
    );
    let final_reply = state2
        .read()
        .await
        .memory
        .last()
        .unwrap()
        .content
        .to_string();
    assert_eq!(final_reply, "Both scripts built and verified.");
}

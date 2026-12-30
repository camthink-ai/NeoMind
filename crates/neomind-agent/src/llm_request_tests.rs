//! Assert on final requests, not just intermediate prompt helpers.
use super::*;
use crate::testing_helpers::mock_llm::{MockLlmRuntime, MockResponse};
use futures::StreamExt;
use neomind_core::llm::backend::{BackendCapabilities, BackendId, LlmOutput, StreamChunk};
use std::sync::Mutex;

struct CaptureRuntime {
    inner: MockLlmRuntime,
    requests: Arc<Mutex<Vec<serde_json::Value>>>,
    overflow_once: std::sync::atomic::AtomicBool,
    /// Override reported context window (default 32768). Tiny values force
    /// ZeroBudget history_select on the real assemble path.
    max_context: usize,
}

impl CaptureRuntime {
    fn capture(&self, input: &LlmInput) {
        self.requests.lock().unwrap().push(serde_json::json!({
            "messages": input.messages,
            "tools_count": input.tools.as_ref().map_or(0, Vec::len),
            "tool_names": input.tools.as_ref().map(|tools| tools.iter().map(|t| t.name.clone()).collect::<Vec<_>>()).unwrap_or_default(),
            "tools": input.tools,
            "thinking": input.params.thinking_enabled,
            "effort": input.params.thinking_effort,
            "temperature": input.params.temperature,
            "top_p": input.params.top_p,
            "top_k": input.params.top_k,
            "cache_prompt": input.params.cache_prompt,
            "tool_choice": input.tool_choice,
            "reasoning_budget": input.params.reasoning_budget,
        }));
    }
}

#[async_trait::async_trait]
impl LlmRuntime for CaptureRuntime {
    fn backend_id(&self) -> BackendId {
        self.inner.backend_id()
    }
    fn model_name(&self) -> &str {
        "request-test"
    }
    fn capabilities(&self) -> BackendCapabilities {
        let mut caps = self.inner.capabilities();
        caps.max_context = Some(self.max_context);
        caps.multimodal = true;
        caps.supports_images = true;
        caps
    }
    fn max_context_length(&self) -> usize {
        self.max_context
    }
    async fn generate(&self, input: LlmInput) -> std::result::Result<LlmOutput, LlmError> {
        if !MockLlmRuntime::is_stop_gate_request(&input) {
            self.capture(&input);
        }
        self.inner.generate(input).await
    }
    async fn generate_stream(
        &self,
        input: LlmInput,
    ) -> std::result::Result<Pin<Box<dyn Stream<Item = StreamChunk> + Send>>, LlmError> {
        self.capture(&input);
        if self
            .overflow_once
            .swap(false, std::sync::atomic::Ordering::SeqCst)
        {
            return Ok(Box::pin(futures::stream::iter(vec![Err(
                LlmError::ContextOverflow {
                    prompt_tokens: 40000,
                    max_context: 32768,
                },
            )])));
        }
        self.inner.generate_stream(input).await
    }
}

type Requests = Arc<Mutex<Vec<serde_json::Value>>>;

async fn harness(script: Vec<MockResponse>) -> (Arc<LlmInterface>, Requests) {
    harness_with_ctx(script, 32768).await
}

async fn harness_with_ctx(
    script: Vec<MockResponse>,
    max_context: usize,
) -> (Arc<LlmInterface>, Requests) {
    let requests = Arc::new(Mutex::new(Vec::new()));
    let iface = Arc::new(LlmInterface::new(ChatConfig::default()));
    iface
        .set_llm(Arc::new(CaptureRuntime {
            inner: MockLlmRuntime::new(script),
            requests: requests.clone(),
            overflow_once: std::sync::atomic::AtomicBool::new(false),
            max_context,
        }))
        .await;
    (iface, requests)
}

type ChatStream = Pin<Box<dyn Stream<Item = AgentResult<(String, bool)>> + Send>>;

async fn drain(mut stream: ChatStream) {
    while let Some(chunk) = stream.next().await {
        chunk.unwrap();
    }
}

fn tool(name: &str) -> neomind_core::llm::backend::ToolDefinition {
    neomind_core::llm::backend::ToolDefinition {
        name: name.into(),
        description: "test tool".into(),
        parameters: serde_json::json!({"type":"object"}),
    }
}

#[tokio::test]
async fn streaming_keeps_time_and_session_context_in_system_and_user_text_unchanged() {
    let (iface, requests) = harness(vec![MockResponse::text("done")]).await;
    iface
        .set_system_prompt_suffix(Some("SESSION_SUFFIX".into()))
        .await;
    iface
        .set_skill_context("current".into(), "CURRENT_SKILL".into())
        .await;
    let user = "Send a message to demo-agent: 'Any anomalies today?'";
    drain(iface.chat_stream_with_history(user, &[]).await.unwrap()).await;
    let requests = requests.lock().unwrap();
    let messages = requests[0]["messages"].as_array().unwrap();
    let prompt = messages[0].to_string();
    assert!(prompt.contains("- Current Time (UTC):"));
    assert!(!prompt.contains("{{CURRENT_TIME}}"));
    assert!(!prompt.contains("{{LOCAL_TIME}}"));
    assert!(!prompt.contains("{{TIMEZONE}}"));
    assert!(prompt.contains("SESSION_SUFFIX"), "lost SESSION_SUFFIX");
    assert!(
        !prompt.contains("CURRENT_SKILL"),
        "transient skill must stay out of static messages[0] system prefix"
    );
    assert!(
        messages.len() >= 3,
        "expected trailing [Turn Context] user msg before user prompt"
    );
    let turn_ctx = &messages[messages.len() - 2];
    assert_eq!(turn_ctx["role"], "user");
    let turn_ctx_text = turn_ctx["content"].as_str().unwrap_or("");
    assert!(
        turn_ctx_text.starts_with("[Turn Context]\n") && turn_ctx_text.contains("CURRENT_SKILL"),
        "expected CURRENT_SKILL in trailing [Turn Context] msg: {turn_ctx_text}"
    );
    let current = messages.last().unwrap();
    assert_eq!(current["role"], "user");
    assert_eq!(current["content"], user);
    assert!(!prompt.contains("provided in the [Context] footer"));
}

#[tokio::test]
async fn tool_followup_keeps_original_goal_and_does_not_reclassify_tool_context() {
    let (iface, requests) = harness(vec![MockResponse::text("done")]).await;
    let original = "Send a message to demo-agent: 'Any anomalies today?'";
    let context = "Check device status and query device history for temperature data.";
    drain(
        iface
            .chat_stream_tool_followup(original, context, &[], None)
            .await
            .unwrap(),
    )
    .await;
    let requests = requests.lock().unwrap();
    let messages = requests[0]["messages"].as_array().unwrap();
    let all_messages = requests[0]["messages"].to_string();
    assert!(!all_messages.contains("## Current Task: Device Management"));
    assert!(!all_messages.contains("## Current Task: Data Analysis"));
    let current = messages.last().unwrap().to_string();
    assert!(current.contains(original));
    assert!(current.contains(context));
}

#[tokio::test]
async fn summary_disables_tools_and_retains_history_summary() {
    let (iface, requests) =
        harness(vec![MockResponse::text("done"), MockResponse::text("done")]).await;
    iface.set_tool_definitions(vec![tool("shell")]).await;
    let history = vec![
        Message::system(format!(
            "{}SUMMARY_SENTINEL",
            crate::agent::types::CONVERSATION_SUMMARY_PREFIX
        )),
        Message::user("recent conversation"),
    ];
    drain(
        iface
            .chat_stream_summary("answer from history", &history)
            .await
            .unwrap(),
    )
    .await;
    drain(
        iface
            .chat_stream_with_history("continue task", &history)
            .await
            .unwrap(),
    )
    .await;
    let requests = requests.lock().unwrap();
    assert_eq!(requests[0]["tools_count"], 0);
    assert_eq!(
        requests[1]["tools_count"], 1,
        "normal tool rounds must retain their tools"
    );
    for request in requests.iter() {
        let messages = request["messages"].to_string();
        assert_eq!(messages.matches("SUMMARY_SENTINEL").count(), 1);
        assert!(messages.contains("recent conversation"));
    }
}

#[tokio::test]
async fn all_chat_paths_keep_summary_but_do_not_replay_old_platform_prompts() {
    let (iface, requests) = harness(vec![MockResponse::text("done"); 4]).await;
    iface.set_tool_definitions(vec![tool("shell")]).await;
    let history = vec![
        Message::system("OLD_PLATFORM_PROMPT"),
        Message::system(format!(
            "{}SUMMARY_SENTINEL",
            crate::agent::types::CONVERSATION_SUMMARY_PREFIX
        )),
        Message::user("recent conversation"),
    ];
    iface
        .chat_with_history("continue task", &history)
        .await
        .unwrap();
    iface
        .chat_multimodal_with_history(Message::user("continue task"), &history)
        .await
        .unwrap();
    drain(
        iface
            .chat_stream_with_history("continue task", &history)
            .await
            .unwrap(),
    )
    .await;
    drain(
        iface
            .chat_stream_multimodal_with_history(Message::user("continue task"), &history)
            .await
            .unwrap(),
    )
    .await;
    let requests = requests.lock().unwrap();
    assert_eq!(requests.len(), 4);
    for request in requests.iter() {
        let messages = request["messages"].to_string();
        assert_eq!(messages.matches("SUMMARY_SENTINEL").count(), 1);
        assert!(!messages.contains("OLD_PLATFORM_PROMPT"));
    }
}

#[tokio::test]
async fn summary_survives_when_oversized_history_is_truncated() {
    let (iface, requests) = harness(vec![MockResponse::text("done")]).await;
    let history = vec![
        Message::system(format!(
            "{}SUMMARY_SENTINEL",
            crate::agent::types::CONVERSATION_SUMMARY_PREFIX
        )),
        Message::assistant("old oversized history ".repeat(40_000)),
        Message::assistant("recent short answer"),
    ];
    drain(
        iface
            .chat_stream_summary("answer from history", &history)
            .await
            .unwrap(),
    )
    .await;
    assert!(iface.take_history_truncated());
    let requests = requests.lock().unwrap();
    let messages = requests[0]["messages"].to_string();
    assert!(messages.contains("SUMMARY_SENTINEL"));
    assert!(messages.contains("recent short answer"));
    assert!(!messages.contains("old oversized history"));
}

struct LoadSkill;
#[async_trait::async_trait]
impl crate::toolkit::tool::Tool for LoadSkill {
    fn name(&self) -> &str {
        "skill"
    }
    fn description(&self) -> &str {
        "load test skill"
    }
    fn parameters(&self) -> serde_json::Value {
        serde_json::json!({"type":"object"})
    }
    async fn execute(
        &self,
        _: serde_json::Value,
    ) -> crate::toolkit::Result<crate::toolkit::tool::ToolOutput> {
        Ok(crate::toolkit::tool::ToolOutput::success(
            serde_json::json!({
                "id": "current", "guide": "CURRENT_SKILL_SENTINEL"
            }),
        ))
    }
}

#[tokio::test]
async fn new_text_turn_clears_old_skill_but_keeps_skills_loaded_in_its_tool_rounds() {
    let (iface, requests) = harness(vec![
        MockResponse::tool_call("skill", serde_json::json!({"action":"load"})),
        MockResponse::text("done"),
        MockResponse::text("next task done"),
    ])
    .await;
    iface.set_tool_definitions(vec![tool("skill")]).await;
    iface
        .set_skill_context("old".into(), "STALE_SKILL_SENTINEL".into())
        .await;
    let mut registry = crate::toolkit::ToolRegistry::new();
    registry.register(Arc::new(LoadSkill));
    let registry = Arc::new(registry);
    let state = Arc::new(tokio::sync::RwLock::new(
        crate::agent::types::AgentInternalState::new("request-test".into()),
    ));
    for message in ["load the required skill", "new unrelated task"] {
        let mut stream = crate::agent::streaming::process_stream_events_with_safeguards(
            iface.clone(),
            state.clone(),
            registry.clone(),
            message,
            Default::default(),
            None,
            None,
            0,
        )
        .await
        .unwrap();
        while stream.next().await.is_some() {}
    }
    let requests = requests.lock().unwrap();
    assert_eq!(requests.len(), 3);
    // Old turn's stale transient skill must be cleared before turn 1.
    assert!(
        !requests[0]["messages"]
            .to_string()
            .contains("STALE_SKILL_SENTINEL")
    );
    // P1-3 single-copy invariant: mid-turn `skill(load)` must NOT rewrite the
    // system prompt (keeps llama.cpp KV-prefix cache byte-identical across
    // rounds within a turn). The guide lives once in conversation `tool` history.
    assert_eq!(
        requests[0]["messages"][0]["content"], requests[1]["messages"][0]["content"],
        "system prompt content must remain byte-identical after mid-turn skill(load)"
    );
    assert!(
        !requests[1]["messages"][0]
            .to_string()
            .contains("CURRENT_SKILL_SENTINEL"),
        "skill body must not be duplicated into the system prompt"
    );
    assert!(
        requests[1]["messages"]
            .as_array()
            .unwrap()
            .iter()
            .skip(1)
            .any(|m| m.to_string().contains("CURRENT_SKILL_SENTINEL")),
        "skill body must be retained in conversation tool history"
    );
    assert!(
        !requests[2]["messages"][0]
            .to_string()
            .contains("CURRENT_SKILL_SENTINEL")
    );
}

#[tokio::test]
async fn new_multimodal_turn_clears_old_skill_before_first_request() {
    let (iface, requests) = harness(vec![MockResponse::text("done")]).await;
    iface
        .set_skill_context("old".into(), "STALE_SKILL_SENTINEL".into())
        .await;
    let state = Arc::new(tokio::sync::RwLock::new(
        crate::agent::types::AgentInternalState::new("request-test".into()),
    ));
    let mut stream = crate::agent::streaming::process_multimodal_stream_events_with_safeguards(
        iface,
        state,
        Arc::new(crate::toolkit::ToolRegistry::new()),
        "describe the image",
        vec![],
        Default::default(),
        None,
        None,
        None,
        None,
    )
    .await
    .unwrap();
    while stream.next().await.is_some() {}
    let requests = requests.lock().unwrap();
    assert_eq!(requests.len(), 1);
    assert!(
        !requests[0]["messages"]
            .to_string()
            .contains("STALE_SKILL_SENTINEL")
    );
}

async fn review_run_turn(
    iface: Arc<LlmInterface>,
    state: Arc<tokio::sync::RwLock<crate::agent::types::AgentInternalState>>,
    registry: Arc<crate::toolkit::ToolRegistry>,
    summary: Option<String>,
) {
    let mut stream = crate::agent::streaming::process_stream_events_with_safeguards(
        iface,
        state,
        registry,
        "perform the task",
        Default::default(),
        summary,
        None,
        0,
    )
    .await
    .unwrap();
    while stream.next().await.is_some() {}
}

#[tokio::test]
async fn summary_survives_after_first_tool_round() {
    let (iface, requests) = harness(vec![
        MockResponse::tool_call("skill", serde_json::json!({"action":"load"})),
        MockResponse::text("done"),
    ])
    .await;
    iface.set_tool_definitions(vec![tool("skill")]).await;
    let mut registry = crate::toolkit::ToolRegistry::new();
    registry.register(Arc::new(LoadSkill));
    let state = Arc::new(tokio::sync::RwLock::new(
        crate::agent::types::AgentInternalState::new("review".into()),
    ));
    review_run_turn(
        iface,
        state,
        Arc::new(registry),
        Some("REVIEW_SUMMARY_SENTINEL".into()),
    )
    .await;
    let requests = requests.lock().unwrap();
    assert_eq!(requests.len(), 2);
    assert!(
        requests[0]["messages"]
            .to_string()
            .contains("REVIEW_SUMMARY_SENTINEL")
    );
    assert!(
        requests[1]["messages"]
            .to_string()
            .contains("REVIEW_SUMMARY_SENTINEL")
    );
}

struct ReviewShell {
    calls: Arc<std::sync::atomic::AtomicUsize>,
    timed_out: bool,
}
#[async_trait::async_trait]
impl crate::toolkit::tool::Tool for ReviewShell {
    fn name(&self) -> &str {
        "shell"
    }
    fn description(&self) -> &str {
        "review tool"
    }
    fn parameters(&self) -> serde_json::Value {
        serde_json::json!({"type":"object"})
    }
    async fn execute(
        &self,
        _: serde_json::Value,
    ) -> crate::toolkit::Result<crate::toolkit::tool::ToolOutput> {
        let n = self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
        Ok(crate::toolkit::tool::ToolOutput::success(
            serde_json::json!({
                "timed_out":self.timed_out,"exit_code":if self.timed_out {None} else {Some(0)},
                "stdout":if self.timed_out {"PARTIAL_EFFECT_SENTINEL".to_string()} else {format!("STATE_{n}_SENTINEL")},
                "stderr":""
            }),
        ))
    }
}

#[tokio::test]
async fn partial_timeout_evidence_reaches_next_model_request() {
    let (iface, requests) = harness(vec![
        MockResponse::tool_call("shell", serde_json::json!({"command":"echo effect"})),
        MockResponse::text("done"),
    ])
    .await;
    iface.set_tool_definitions(vec![tool("shell")]).await;
    let mut registry = crate::toolkit::ToolRegistry::new();
    registry.register(Arc::new(ReviewShell {
        calls: Default::default(),
        timed_out: true,
    }));
    let state = Arc::new(tokio::sync::RwLock::new(
        crate::agent::types::AgentInternalState::new("review".into()),
    ));
    review_run_turn(iface, state, Arc::new(registry), None).await;
    let requests = requests.lock().unwrap();
    assert_eq!(requests.len(), 2);
    let next = requests[1]["messages"].to_string();
    assert!(next.contains("OUTCOME UNKNOWN"));
    assert!(next.contains("PARTIAL_EFFECT_SENTINEL"));
}

#[tokio::test]
async fn repeated_poll_executes_again_and_observes_new_state() {
    let call = MockResponse::tool_call(
        "shell",
        serde_json::json!({"command":"neomind device latest sensor-1"}),
    );
    let (iface, requests) = harness(vec![call.clone(), call, MockResponse::text("done")]).await;
    iface.set_tool_definitions(vec![tool("shell")]).await;
    let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let mut registry = crate::toolkit::ToolRegistry::new();
    registry.register(Arc::new(ReviewShell {
        calls: calls.clone(),
        timed_out: false,
    }));
    let state = Arc::new(tokio::sync::RwLock::new(
        crate::agent::types::AgentInternalState::new("review".into()),
    ));
    review_run_turn(iface, state, Arc::new(registry), None).await;
    assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 2);
    let requests = requests.lock().unwrap();
    assert_eq!(requests.len(), 3);
    assert!(
        requests[1]["messages"]
            .to_string()
            .contains("STATE_1_SENTINEL")
    );
    assert!(
        requests[2]["messages"]
            .to_string()
            .contains("STATE_2_SENTINEL")
    );
}

#[tokio::test]
async fn summary_is_retained_in_forced_final_response() {
    // Use a valid read-only skill action. Unknown actions (e.g. legacy "list")
    // fail closed into the write gate and no longer trip the identical-round
    // progress halt that this test relies on.
    let call = MockResponse::tool_call(
        "skill",
        serde_json::json!({"action":"search","query":"index"}),
    );
    let (iface, requests) = harness(vec![
        call.clone(),
        call.clone(),
        call.clone(),
        call,
        MockResponse::text("final"),
    ])
    .await;
    iface.set_tool_definitions(vec![tool("skill")]).await;
    let mut registry = crate::toolkit::ToolRegistry::new();
    registry.register(Arc::new(LoadSkill));
    let state = Arc::new(tokio::sync::RwLock::new(
        crate::agent::types::AgentInternalState::new("summary-final".into()),
    ));
    review_run_turn(
        iface,
        state,
        Arc::new(registry),
        Some("FINAL_SUMMARY_SENTINEL".into()),
    )
    .await;
    let requests = requests.lock().unwrap();
    // A repeated index lookup exercises the general loop summary, not guide exhaustion.
    assert_eq!(requests.len(), 5);
    assert!(
        requests.last().unwrap()["messages"]
            .to_string()
            .contains("execution budget or loop guard ended this turn")
    );
    assert_eq!(requests.last().unwrap()["tools_count"], 0);
    for request in requests.iter() {
        assert!(
            request["messages"]
                .to_string()
                .contains("FINAL_SUMMARY_SENTINEL")
        );
    }
}

#[tokio::test]
async fn read_after_write_never_reuses_pre_write_state() {
    let read = MockResponse::tool_call(
        "shell",
        serde_json::json!({"command":"neomind device latest sensor-1"}),
    );
    let write = MockResponse::tool_call(
        "shell",
        serde_json::json!({"command":"neomind device control sensor-1 on"}),
    );
    let (iface, requests) =
        harness(vec![read.clone(), write, read, MockResponse::text("done")]).await;
    iface.set_tool_definitions(vec![tool("shell")]).await;
    let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let mut registry = crate::toolkit::ToolRegistry::new();
    registry.register(Arc::new(ReviewShell {
        calls: calls.clone(),
        timed_out: false,
    }));
    let state = Arc::new(tokio::sync::RwLock::new(
        crate::agent::types::AgentInternalState::new("read-write-read".into()),
    ));
    review_run_turn(iface, state, Arc::new(registry), None).await;
    assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 3);
    assert!(
        requests.lock().unwrap().last().unwrap()["messages"]
            .to_string()
            .contains("STATE_3_SENTINEL")
    );
}

#[tokio::test]
async fn duplicate_advisory_reaches_model_with_narrated_tool_calls() {
    let call = MockResponse::tool_call(
        "shell",
        serde_json::json!({"command":"neomind device list"}),
    )
    .with_text("Checking the device list again.");
    let (iface, requests) = harness(vec![call.clone(), call, MockResponse::text("done")]).await;
    iface.set_tool_definitions(vec![tool("shell")]).await;
    let mut registry = crate::toolkit::ToolRegistry::new();
    registry.register(Arc::new(ReviewShell {
        calls: Default::default(),
        timed_out: false,
    }));
    let state = Arc::new(tokio::sync::RwLock::new(
        crate::agent::types::AgentInternalState::new("review-advisory".into()),
    ));
    review_run_turn(iface, state, Arc::new(registry), None).await;
    let requests = requests.lock().unwrap();
    assert_eq!(requests.len(), 3);
    assert!(
        requests[2]["messages"].to_string().contains("_duplicate"),
        "duplicate advisory was emitted for display but never sent to the model"
    );
}

#[tokio::test]
async fn agent_conversation_does_not_get_device_history_guidance() {
    let (iface, requests) = harness(vec![MockResponse::text("done")]).await;
    drain(
        iface
            .chat_stream_with_history("Can I see demo-agent's recent conversation history?", &[])
            .await
            .unwrap(),
    )
    .await;
    let requests = requests.lock().unwrap();
    assert!(
        !requests[0]["messages"][0]
            .to_string()
            .contains("Use `neomind device history"),
        "agent conversation query received device telemetry instructions in its system prompt"
    );
}

struct ProbeResult(serde_json::Value);

#[async_trait::async_trait]
impl crate::toolkit::tool::Tool for ProbeResult {
    fn name(&self) -> &str {
        "probe"
    }
    fn description(&self) -> &str {
        "return a probe payload"
    }
    fn parameters(&self) -> serde_json::Value {
        serde_json::json!({"type":"object"})
    }
    async fn execute(
        &self,
        _: serde_json::Value,
    ) -> crate::toolkit::Result<crate::toolkit::ToolOutput> {
        Ok(crate::toolkit::ToolOutput::success(self.0.clone()))
    }
}

#[tokio::test]
async fn duplicate_advisory_preserves_scalar_and_array_results() {
    for payload in [
        serde_json::json!("PAYLOAD_SENTINEL"),
        serde_json::json!(["PAYLOAD_SENTINEL"]),
    ] {
        let call =
            MockResponse::tool_call("probe", serde_json::json!({})).with_text("Checking again.");
        let (iface, requests) = harness(vec![call.clone(), call, MockResponse::text("done")]).await;
        iface.set_tool_definitions(vec![tool("probe")]).await;
        let mut tools = crate::toolkit::ToolRegistry::new();
        tools.register(Arc::new(ProbeResult(payload.clone())));
        let state = Arc::new(tokio::sync::RwLock::new(
            crate::agent::types::AgentInternalState::new("advisory-payload".into()),
        ));
        review_run_turn(iface, state, Arc::new(tools), None).await;
        let requests = requests.lock().unwrap();
        let result = requests[2]["messages"]
            .as_array()
            .unwrap()
            .iter()
            .rev()
            .filter_map(|m| m["content"].as_str())
            .find_map(|s| s.strip_prefix("[Tool: probe returned]\n"))
            .unwrap();
        let result: serde_json::Value = serde_json::from_str(result).unwrap();
        assert_eq!(result["data"], payload);
        assert!(
            result["_duplicate"]
                .as_str()
                .unwrap()
                .contains("if you are verifying a change")
        );
    }
}

#[tokio::test]
async fn bound_backend_settings_reach_streaming_and_nonstreaming_requests() {
    let (iface, requests) = harness(vec![MockResponse::text("done"); 4]).await;
    let (other, other_requests) = harness(vec![MockResponse::text("other")]).await;
    let mut instance = neomind_storage::LlmBackendInstance::new(
        "selected".into(),
        "selected".into(),
        neomind_storage::LlmBackendType::LlamaCpp,
    );
    instance.temperature = 1.0;
    instance.top_p = 0.95;
    instance.top_k = 40;
    instance.thinking_enabled = true;
    iface
        .set_backend_defaults(BackendRequestDefaults::from(&instance))
        .await;
    instance.temperature = 0.2;
    instance.top_p = 0.6;
    other
        .set_backend_defaults(BackendRequestDefaults::from(&instance))
        .await;
    drain(iface.chat_stream_with_history("hello", &[]).await.unwrap()).await;
    // Non-streaming chat() has a greeting fast path that returns a canned
    // reply without touching the LLM ("hello" matches it) — use a real
    // request so the captured params can be asserted.
    iface.chat("list the devices").await.unwrap();
    other.chat("list the devices").await.unwrap();
    {
        let captured = requests.lock().unwrap();
        assert_eq!(captured.len(), 2);
        for request in captured.iter() {
            assert!((request["temperature"].as_f64().unwrap() - 1.0).abs() < 1e-6);
            assert!((request["top_p"].as_f64().unwrap() - 0.95).abs() < 1e-6);
            assert_eq!(request["top_k"], 40);
            assert_eq!(request["thinking"], true);
        }
        assert!(
            (other_requests.lock().unwrap()[0]["temperature"]
                .as_f64()
                .unwrap()
                - 0.2)
                .abs()
                < 1e-6
        );
    }
    // An explicit session override survives a backend switch; other knobs do not leak.
    iface.set_temperature_override(0.4).await;
    iface
        .set_backend_defaults(BackendRequestDefaults::from(&instance))
        .await;
    iface.chat("again").await.unwrap();
    assert_eq!(
        iface.get_effective_params().await,
        (0.4, 0.6, 40, instance.max_tokens)
    );
    // Installing a plain runtime must drop the previous backend's defaults.
    iface.set_llm(Arc::new(MockLlmRuntime::new(vec![]))).await;
    let params = iface.get_effective_params().await;
    assert_eq!(params.0, 0.4);
    assert_eq!(params.1, iface.top_p);
    assert_eq!(iface.resolve_thinking_control().await, (None, None));
}

fn thinking_instance(integral: bool) -> neomind_storage::LlmBackendInstance {
    let mut inst = neomind_storage::LlmBackendInstance::new(
        "policy-test".into(),
        "policy-test".into(),
        neomind_storage::LlmBackendType::LlamaCpp,
    );
    inst.thinking_enabled = true;
    inst.thinking_effort = Some(neomind_core::ThinkingEffort::from_bool(true));
    inst.is_builtin = integral;
    inst.thinking_is_integral = integral;
    inst
}

#[test]
fn large_prompt_guard_scales_with_context_window() {
    for ctx in [8_192usize, 16_384, 32_768, 65_536, 131_072, 262_144] {
        let thinking_budget = prompt_budget_tokens(ctx, true);
        let guard = long_prompt_thinking_threshold(ctx);
        assert!(
            thinking_budget <= guard,
            "prompt_budget ({thinking_budget}) must stay <= thinking guard ({guard}) at ctx={ctx}"
        );
    }
    // Small windows keep the 18K floor; 64K / 128K / 256K use capped 16K generation reserve.
    assert_eq!(long_prompt_thinking_threshold(8_192), 18_000);
    assert_eq!(long_prompt_thinking_threshold(16_384), 18_000);
    assert_eq!(long_prompt_thinking_threshold(32_768), 25_231);
    assert_eq!(prompt_budget_tokens(65_536, true), 51_119);
    assert_eq!(long_prompt_thinking_threshold(65_536), 52_429);
    assert_eq!(prompt_budget_tokens(131_072, true), 114_688);
    assert!(long_prompt_thinking_threshold(131_072) > 114_688);
    assert!(25_363 <= long_prompt_thinking_threshold(131_072));
    assert!(25_363 > long_prompt_thinking_threshold(32_768));
    assert_eq!(prompt_budget_tokens(262_144, true), 262_144 - 16_384);
    assert!(long_prompt_thinking_threshold(262_144) >= 245_760);
}

#[tokio::test]
async fn dynamic_thinking_stays_enabled_on_64k_multi_turn_history() {
    let (iface, requests) = harness_with_ctx(vec![MockResponse::text("done"); 2], 65_536).await;
    iface
        .set_backend_defaults(BackendRequestDefaults::from(&thinking_instance(false)))
        .await;

    // ~34K–40K token multi-turn history (matching T4's 34K-44K conversation)
    // must keep thinking enabled on a 64K backend instead of getting disabled at 32K.
    let history_40k = vec![
        Message::user("列出所有设备并核对状态"),
        Message::assistant("measured value context ".repeat(6_000)),
    ];
    drain(
        iface
            .chat_stream_with_history("继续核对剩下的设备", &history_40k)
            .await
            .unwrap(),
    )
    .await;

    // >55K-token raw history exceeds 75% of 64K pre-trim, but after group-aware
    // history trimming to prompt_budget (~45.8K) the dispatched prompt still fits
    // under the 49,152 threshold — thinking must stay enabled post-trim too.
    let history_55k = vec![
        Message::user("第一轮查询"),
        Message::assistant("measured value context ".repeat(9_000)),
        Message::user("第二轮查询"),
        Message::assistant("measured value context ".repeat(2_000)),
    ];
    drain(
        iface
            .chat_stream_with_history("给我最终汇总", &history_55k)
            .await
            .unwrap(),
    )
    .await;

    let r = requests.lock().unwrap();
    assert_eq!(r.len(), 2);
    for req in r.iter() {
        assert_eq!(req["thinking"], true);
        assert_ne!(
            req["effort"],
            serde_json::json!(neomind_core::ThinkingEffort::None)
        );
    }
}

#[tokio::test]
async fn dynamic_thinking_large_prompt_updates_bool_and_effort_together() {
    let (iface, requests) = harness(vec![MockResponse::text("done")]).await;
    iface
        .set_backend_defaults(BackendRequestDefaults::from(&thinking_instance(false)))
        .await;
    drain(
        iface
            .chat_stream_with_history("measured value context ".repeat(7000), &[])
            .await
            .unwrap(),
    )
    .await;
    let r = requests.lock().unwrap();
    assert_eq!(r[0]["thinking"], false);
    assert_eq!(
        r[0]["effort"],
        serde_json::json!(neomind_core::ThinkingEffort::None)
    );
}

#[tokio::test]
async fn dynamic_thinking_bound_integral_model_resists_dynamic_disable() {
    let (iface, requests) = harness(vec![MockResponse::text("done"); 2]).await;
    iface
        .set_backend_defaults(BackendRequestDefaults::from(&thinking_instance(true)))
        .await;
    drain(
        iface
            .chat_stream_with_history("measured value context ".repeat(7000), &[])
            .await
            .unwrap(),
    )
    .await;
    drain(iface.chat_stream_summary("summarize", &[]).await.unwrap()).await;
    let r = requests.lock().unwrap();
    assert_eq!(r.len(), 2);
    for request in r.iter() {
        assert_eq!(request["thinking"], true);
        assert_eq!(
            request["effort"],
            serde_json::json!(neomind_core::ThinkingEffort::from_bool(true))
        );
    }
}

#[tokio::test]
async fn dynamic_thinking_overflow_retry_explicitly_disables_when_supported() {
    for integral in [false, true] {
        let requests = Arc::new(Mutex::new(Vec::new()));
        let iface = LlmInterface::new(ChatConfig::default());
        iface
            .set_llm(Arc::new(CaptureRuntime {
                inner: MockLlmRuntime::new(vec![MockResponse::text("recovered")]),
                requests: requests.clone(),
                overflow_once: std::sync::atomic::AtomicBool::new(true),
                max_context: 32768,
            }))
            .await;
        iface
            .set_backend_defaults(BackendRequestDefaults::from(&thinking_instance(integral)))
            .await;
        drain(
            iface
                .chat_stream_with_history("check status", &[])
                .await
                .unwrap(),
        )
        .await;
        let r = requests.lock().unwrap();
        assert_eq!(r.len(), 2);
        assert_eq!(r[0]["thinking"], true);
        assert_eq!(r[1]["thinking"], integral);
        assert_eq!(
            r[1]["effort"],
            serde_json::json!(neomind_core::ThinkingEffort::from_bool(integral))
        );
    }
}

#[tokio::test]
async fn dynamic_thinking_effort_precedence_and_unset_defaults_are_preserved() {
    let (iface, _) = harness(vec![]).await;
    iface.restore_thinking_enabled(None).await;
    assert_eq!(iface.effective_thinking_control(None).await, (None, None));
    let mut inst = thinking_instance(false);
    inst.thinking_enabled = true;
    inst.thinking_effort = Some(neomind_core::ThinkingEffort::None);
    iface
        .set_backend_defaults(BackendRequestDefaults::from(&inst))
        .await;
    assert_eq!(
        iface.effective_thinking_control(None).await,
        (Some(false), Some(neomind_core::ThinkingEffort::None))
    );
    iface.set_thinking_enabled(true).await;
    assert_eq!(
        iface.effective_thinking_control(None).await,
        (
            Some(true),
            Some(neomind_core::ThinkingEffort::from_bool(true))
        )
    );
    assert_eq!(
        iface.effective_thinking_control(Some(false)).await,
        (Some(false), Some(neomind_core::ThinkingEffort::None))
    );
}

/// Isolate the process-global data-directory resolver from parallel tests and
/// from the operator's real memory files. This exercises the real session path.
#[test]
fn memory_on_demand_session_requests() {
    let dir = tempfile::tempdir().unwrap();
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "llm::request_tests::memory_on_demand_isolated_child",
            "--ignored",
            "--nocapture",
        ])
        .env("NEOMIND_DATA_DIR", dir.path())
        .env("NEOMIND_MEMORY_TEST_CHILD", "1")
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(String::from_utf8_lossy(&output.stdout).contains("1 passed"));
}

#[tokio::test]
#[ignore = "run by memory_on_demand_session_requests with isolated data directory"]
async fn memory_on_demand_isolated_child() {
    assert_eq!(std::env::var("NEOMIND_MEMORY_TEST_CHILD").unwrap(), "1");
    use crate::session::SessionManager;
    use crate::toolkit::{MemoryTool, ToolRegistry};
    let cfg = neomind_storage::MemoryConfig::load();
    let store = neomind_storage::MarkdownMemoryStore::with_config(&cfg.storage_path, cfg.clone());
    store.init().unwrap();
    const OLD: &str = "OLD_WIDGET_TASK_7F92: meteor widget component unavailable";
    store.write_file("user", OLD).await.unwrap();
    store
        .write_file("knowledge", "FACT_91BD: lab sensor uses MQTT")
        .await
        .unwrap();
    store
        .write_file("procedures", "SOP_21AE: inspect sensor before reset")
        .await
        .unwrap();
    let store = Arc::new(tokio::sync::RwLock::new(store));
    let mut registry = ToolRegistry::new();
    registry.register(Arc::new(MemoryTool::new(store.clone())));
    let manager = SessionManager::memory();
    manager.set_tool_registry(Arc::new(registry)).await;
    let sid = manager.create_session().await.unwrap();
    let agent = manager.get_session(&sid).await.unwrap();
    let requests = Arc::new(Mutex::new(Vec::new()));
    let rt = |script| {
        Arc::new(CaptureRuntime {
            inner: MockLlmRuntime::new(script),
            requests: requests.clone(),
            overflow_once: std::sync::atomic::AtomicBool::new(false),
            max_context: 32768,
        })
    };
    agent
        .llm_interface()
        .set_llm(rt(vec![
            MockResponse::text(
                "AI chips perform parallel computation."
            );
            8
        ]))
        .await;
    manager
        .process_message(&sid, "Explain AI hardware trends.")
        .await
        .unwrap();
    let mut stream = manager.process_message_events(&sid, "继续").await.unwrap();
    while stream.next().await.is_some() {}
    {
        let captured = requests.lock().unwrap();
        assert!(
            !captured.is_empty(),
            "must reach the real LLM request boundary"
        );
        for request in captured.iter() {
            let text = request["messages"].to_string();
            for marker in [
                "OLD_WIDGET_TASK_7F92",
                "FACT_91BD",
                "SOP_21AE",
                "<memory-context>",
            ] {
                assert!(
                    !text.contains(marker),
                    "unsolicited memory entered request: {marker}"
                );
            }
        }
        assert!(
            captured.last().unwrap()["messages"]
                .to_string()
                .contains("Explain AI hardware trends.")
        );
    }
    requests.lock().unwrap().clear();
    agent
        .llm_interface()
        .set_llm(rt(vec![
            MockResponse::tool_call(
                "memory",
                serde_json::json!({"action":"read", "target":"knowledge"}),
            ),
            MockResponse::text("The saved lab sensor uses MQTT."),
        ]))
        .await;
    let mut stream = manager
        .process_message_events(&sid, "Recall the saved lab sensor protocol.")
        .await
        .unwrap();
    while stream.next().await.is_some() {}
    {
        let captured = requests.lock().unwrap();
        assert!(
            captured.len() >= 2,
            "explicit read must execute and reach the follow-up request"
        );
        assert!(!captured[0]["messages"].to_string().contains("FACT_91BD"));
        assert!(
            captured[1..]
                .iter()
                .any(|r| r["messages"].to_string().contains("FACT_91BD"))
        );
        assert!(
            captured
                .iter()
                .all(|r| !r["messages"].to_string().contains("OLD_WIDGET_TASK_7F92"))
        );
    }
    // A hallucinated tool call must still be rejected when the schema hid it.
    let disabled_sid = manager.create_session().await.unwrap();
    let disabled_agent = manager.get_session(&disabled_sid).await.unwrap();
    manager.toggle_memory(&disabled_sid, false).await.unwrap();
    requests.lock().unwrap().clear();
    disabled_agent
        .llm_interface()
        .set_llm(rt(vec![
            MockResponse::tool_call(
                "memory",
                serde_json::json!({"action":"read", "target":"user"}),
            ),
            MockResponse::text("Memory is disabled for this session."),
        ]))
        .await;
    let mut stream = manager
        .process_message_events(&disabled_sid, "Recall my earlier preference.")
        .await
        .unwrap();
    while stream.next().await.is_some() {}
    {
        let captured = requests.lock().unwrap();
        assert!(captured.len() >= 2);
        assert!(captured.iter().all(|r| {
            !r["tool_names"]
                .as_array()
                .unwrap()
                .iter()
                .any(|n| n == "memory")
        }));
        assert!(
            captured
                .iter()
                .all(|r| !r["messages"].to_string().contains("OLD_WIDGET_TASK_7F92"))
        );
        assert!(captured[1..].iter().any(|r| {
            r["messages"]
                .to_string()
                .to_lowercase()
                .contains("disabled")
        }));
    }
    assert_eq!(store.read().await.read_file("user").await.unwrap(), OLD);
}

#[tokio::test]
async fn zero_budget_history_strips_tools_on_real_stream_request() {
    // Tiny window + fat system/tools + non-empty history → ZeroBudget select.
    // Production assemble must degrade: tools_count == 0 on the captured request.
    let (iface, requests) = harness_with_ctx(vec![MockResponse::text("ok")], 1024).await;
    // Oversized tool schema so reserved tokens eat the prompt budget.
    let fat_desc = "TOOLDESC ".repeat(400);
    iface
        .set_tool_definitions(vec![neomind_core::llm::backend::ToolDefinition {
            name: "shell".into(),
            description: fat_desc,
            parameters: serde_json::json!({
                "type": "object",
                "properties": { "command": { "type": "string" } },
            }),
        }])
        .await;
    let history = vec![
        Message::user("把天气写到 EK410"),
        Message::assistant("calling shell"),
        Message::user(format!("[Tool: shell returned]\n{}", "RESULT ".repeat(200))),
    ];
    drain(
        iface
            .chat_stream_with_history("继续查询设备列表", &history)
            .await
            .unwrap(),
    )
    .await;
    let captured = requests.lock().unwrap();
    assert_eq!(captured.len(), 1);
    assert_eq!(
        captured[0]["tools_count"], 0,
        "ZeroBudget history_select must not assemble a tool-enabled request: {:?}",
        captured[0]["tool_names"]
    );
}

#[tokio::test]
async fn minicpm_8k_multiturn_keeps_light_profile_tools_on_turn_2() {
    use crate::llm_backends::LlmBackendInstanceManager;
    use crate::skills::SkillRegistry;
    use crate::toolkit::{
        FileEditTool, FileReadTool, FileWriteTool, ImageEditTool, MemoryTool, ShellConfig, Tool,
        VisionConfig, VisionTool, WebFetchTool, WebSearchTool, shell::ShellTool,
        skill_tool::SkillTool,
    };
    use neomind_storage::{LlmBackendStore, MarkdownMemoryStore};
    use tokio::sync::RwLock;

    // Reproduce MiniCPM-V 8K multimodal Turn 2 with the full 10-tool builtin registry.
    let (iface, requests) = harness_with_ctx(vec![MockResponse::text("ok")], 8_192).await;
    let dir = tempfile::tempdir().expect("tempdir");
    let skill_reg = Arc::new(RwLock::new(SkillRegistry::load_all(None)));
    let llm_mgr = Arc::new(LlmBackendInstanceManager::new(
        LlmBackendStore::open(dir.path().join("backends.redb")).expect("backend store"),
    ));
    let mem_store = Arc::new(RwLock::new(MarkdownMemoryStore::new(
        dir.path().join("mem_minicpm_8k"),
    )));

    let builtin_tools: Vec<Box<dyn Tool>> = vec![
        Box::new(ShellTool::new(ShellConfig::default())),
        Box::new(SkillTool::new(skill_reg)),
        Box::new(MemoryTool::new(mem_store)),
        Box::new(VisionTool::new(VisionConfig::default(), llm_mgr)),
        Box::new(ImageEditTool::new(dir.path().to_path_buf())),
        Box::new(WebSearchTool::new()),
        Box::new(WebFetchTool::new()),
        Box::new(FileReadTool::new(dir.path().to_path_buf())),
        Box::new(FileWriteTool::new(dir.path().to_path_buf())),
        Box::new(FileEditTool::new(dir.path().to_path_buf())),
    ];
    let defs: Vec<neomind_core::llm::backend::ToolDefinition> = builtin_tools
        .iter()
        .map(|t| neomind_core::llm::backend::ToolDefinition {
            name: t.name().to_string(),
            description: t.description().to_string(),
            parameters: t.parameters(),
        })
        .collect();
    iface.set_tool_definitions(defs).await;

    // Verify compute_history_budget agrees with estimate_prompt_breakdown_for_turn
    // and leaves comfortable history room (>800 tokens, tool overhead <1800).
    let system_prompt = iface.build_system_prompt_with_tools(None).await;
    let budget = iface
        .compute_history_budget_breakdown(
            8_192,
            &system_prompt,
            "查看系统状态",
            2,
            true,
            false,
            false,
        )
        .await;
    let (_sys_est, tools_est) = iface.estimate_prompt_breakdown_for_turn(false).await;
    assert_eq!(
        budget.tool_overhead_tokens, tools_est,
        "compute_history_budget must match estimate_prompt_breakdown_for_turn on 8K"
    );
    assert!(
        budget.tool_overhead_tokens < 1_800,
        "8K multimodal Light tool_overhead_tokens must be <1800, got {}",
        budget.tool_overhead_tokens
    );
    assert!(
        budget.available_tokens > 800,
        "8K multimodal available_tokens must be >800, got {}",
        budget.available_tokens
    );

    // Turn 2 with Turn 1 history must keep all 7 Light tools (including vision) on wire.
    let history = vec![
        Message::user("你好，请简单介绍你能做什么"),
        Message::assistant("我可以帮你查看系统状态、管理设备和仪表板。"),
    ];
    drain(
        iface
            .chat_stream_with_history("查看系统状态", &history)
            .await
            .unwrap(),
    )
    .await;

    let captured = requests.lock().unwrap();
    assert_eq!(captured.len(), 1);
    assert_eq!(
        captured[0]["tools_count"], 7,
        "MiniCPM 8K Turn 2 must keep 7 Light tools instead of ZeroBudget stripping: {:?}",
        captured[0]["tool_names"]
    );
    let names: Vec<&str> = captured[0]["tool_names"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|v| v.as_str())
        .collect();
    assert!(names.contains(&"shell"), "expected shell in {:?}", names);
    assert!(names.contains(&"vision"), "expected vision in {:?}", names);
    assert!(
        !names.contains(&"image_edit"),
        "image_edit deferred on text turn"
    );
    assert!(!names.contains(&"file_edit"), "file_edit deferred on Light");
    assert!(!names.contains(&"web_fetch"), "web_fetch deferred on Light");
}

#[tokio::test]
async fn outer_window_feedback_drop_strips_tools_on_real_request() {
    // Streaming-layer outer window evicted the newest complete tool group
    // (mark_history_window_dropped_latest_feedback). The inner selector only
    // sees the already-trimmed window and would vacuously report "feedback
    // survives" — the assemble gate must still refuse tools on the wire.
    let (iface, requests) = harness(vec![MockResponse::text("ok"), MockResponse::text("ok")]).await;
    iface.set_tool_definitions(vec![tool("shell")]).await;
    let history = vec![
        Message::user("把天气写到 EK410"),
        Message::assistant("calling shell"),
        Message::user("[Tool: shell returned]\nLATEST_RESULT_MARK_7C31"),
    ];

    // Flagged round: history fully fits the inner selection, only the outer
    // flag says the latest tool feedback is gone → no tools on the request.
    iface.mark_history_window_dropped_latest_feedback();
    drain(
        iface
            .chat_stream_with_history("继续查询设备列表", &history)
            .await
            .unwrap(),
    )
    .await;
    {
        let captured = requests.lock().unwrap();
        assert_eq!(captured.len(), 1);
        assert_eq!(
            captured[0]["tools_count"], 0,
            "outer-window feedback drop must not assemble a tool-enabled request: {:?}",
            captured[0]["tool_names"]
        );
    }

    // Control: identical request without the flag keeps tools (the flag was
    // consumed by the previous request — take semantics).
    requests.lock().unwrap().clear();
    drain(
        iface
            .chat_stream_with_history("继续查询设备列表", &history)
            .await
            .unwrap(),
    )
    .await;
    {
        let captured = requests.lock().unwrap();
        assert_eq!(captured.len(), 1);
        assert_eq!(
            captured[0]["tools_count"], 1,
            "without the outer drop flag a fitting history must keep tools: {:?}",
            captured[0]["tool_names"]
        );
        assert!(
            captured[0]["tool_names"]
                .as_array()
                .unwrap()
                .iter()
                .any(|n| n == "shell")
        );
    }
}

#[tokio::test]
async fn task_state_prompt_injected_into_system_on_stream_request() {
    let (iface, requests) = harness(vec![MockResponse::text("ok")]).await;
    iface
        .set_task_state_prompt(Some(
            "## Active Task State\n- Goal: 写天气到 EK410\n- Next: render (source: planner)\n"
                .into(),
        ))
        .await;
    drain(iface.chat_stream_with_history("继续", &[]).await.unwrap()).await;
    let captured = requests.lock().unwrap();
    let messages = captured[0]["messages"].as_array().unwrap();
    let system = messages[0].to_string();
    assert!(
        !system.contains("Active Task State"),
        "TaskState must stay out of static messages[0]: {system}"
    );
    assert!(
        messages.len() >= 3,
        "expected trailing [Turn Context] user msg"
    );
    let turn_ctx = messages[messages.len() - 2]["content"]
        .as_str()
        .unwrap_or("");
    assert!(
        turn_ctx.starts_with("[Turn Context]\n")
            && turn_ctx.contains("Active Task State")
            && turn_ctx.contains("写天气到 EK410"),
        "TaskState must reach the model context via [Turn Context]: {turn_ctx}"
    );
    assert_eq!(messages.last().unwrap()["content"], "继续");
}

// =========================================================================
// Phase 5 (P1-2, P1-3, P1-4) end-to-end regressions
// =========================================================================

fn tool_has_new_operation_prop(req: &serde_json::Value, tool_name: &str) -> bool {
    req["tools"]
        .as_array()
        .and_then(|arr| arr.iter().find(|t| t["name"] == tool_name))
        .and_then(|t| t["parameters"]["properties"].get("_new_operation"))
        .is_some()
}

/// P1-2:
/// - `tools` schema stays 100% byte-identical across clean rounds, Rejected exit-2
///   rounds, and post-Succeeded write rounds (preventing mid-turn KV-prefix
///   invalidation at ~token 1404), with `_new_operation` statically declared on
///   mutating protocol tools (`shell`, `run_now`) and absent on read-only tools (`web_fetch`);
/// - Repeating the same succeeded write returns `PreferKnown` (never preempted
///   by `failed_tool_signatures`);
/// - Reordered JSON keys on read-only failing calls still trip the canonical
///   `failed_tool_signatures` loop break on the 3rd attempt.
#[tokio::test]
async fn p1_2_two_layer_gate_canonical_fingerprints_and_static_new_operation_schema() {
    struct ScriptedShell {
        calls: Arc<std::sync::atomic::AtomicUsize>,
    }
    #[async_trait::async_trait]
    impl crate::toolkit::tool::Tool for ScriptedShell {
        fn name(&self) -> &str {
            "shell"
        }
        fn description(&self) -> &str {
            "scripted shell for P1-2"
        }
        fn parameters(&self) -> serde_json::Value {
            serde_json::json!({
                "type": "object",
                "properties": {
                    "command": {"type": "string"},
                    "params": {}
                }
            })
        }
        async fn execute(
            &self,
            args: serde_json::Value,
        ) -> crate::toolkit::Result<crate::toolkit::tool::ToolOutput> {
            self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            let cmd = args["command"].as_str().unwrap_or("");
            if cmd.contains("--bad-flag") {
                return Ok(crate::toolkit::tool::ToolOutput::success(
                    serde_json::json!({
                        "exit_code": 2,
                        "stdout": "",
                        "stderr": "error: unexpected argument '--bad-flag'",
                        "command": cmd,
                        "timed_out": false
                    }),
                ));
            }
            Ok(crate::toolkit::tool::ToolOutput::success(
                serde_json::json!({
                    "exit_code": 0,
                    "stdout": r#"{"ok":true,"id":"rule-1"}"#,
                    "stderr": "",
                    "command": cmd,
                    "timed_out": false
                }),
            ))
        }
    }

    struct FailingReadTool {
        calls: Arc<std::sync::atomic::AtomicUsize>,
    }
    #[async_trait::async_trait]
    impl crate::toolkit::tool::Tool for FailingReadTool {
        fn name(&self) -> &str {
            "web_fetch"
        }
        fn description(&self) -> &str {
            "failing read tool"
        }
        fn parameters(&self) -> serde_json::Value {
            serde_json::json!({"type":"object","properties":{"url":{"type":"string"},"mode":{"type":"string"}}})
        }
        async fn execute(
            &self,
            _: serde_json::Value,
        ) -> crate::toolkit::Result<crate::toolkit::tool::ToolOutput> {
            self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Err(crate::toolkit::ToolError::Execution("404 not found".into()))
        }
    }

    let (iface, requests) = harness(vec![
        // Round 1: syntax error (exit 2 → OperationStatus::Rejected)
        MockResponse::tool_call(
            "shell",
            serde_json::json!({"command": "neomind rule create --bad-flag"}),
        ),
        // Round 2: fixed syntax → Succeeded write on shell
        MockResponse::tool_call(
            "shell",
            serde_json::json!({"command": "neomind rule create --name ok-rule"}),
        ),
        // Round 3: repeat same write without `_new_operation` → PreferKnown resume (not executed again)
        MockResponse::tool_call(
            "shell",
            serde_json::json!({"command": "neomind rule create --name ok-rule"}),
        ),
        // Rounds 4-6: failing read tool with reordered JSON keys → 3rd call must LOOP BREAK
        MockResponse::tool_call(
            "web_fetch",
            serde_json::json!({"url": "https://example.invalid/a", "mode": "text"}),
        ),
        MockResponse::tool_call(
            "web_fetch",
            serde_json::json!({"mode": "text", "url": "https://example.invalid/a"}),
        ),
        MockResponse::tool_call(
            "web_fetch",
            serde_json::json!({"url": "https://example.invalid/a", "mode": "text"}),
        ),
        MockResponse::text("all checked"),
    ])
    .await;

    iface
        .set_tool_definitions(vec![tool("shell"), tool("run_now"), tool("web_fetch")])
        .await;

    let shell_calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let read_calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let mut registry = crate::toolkit::ToolRegistry::new();
    registry.register(Arc::new(ScriptedShell {
        calls: shell_calls.clone(),
    }));
    registry.register(Arc::new(FailingReadTool {
        calls: read_calls.clone(),
    }));
    let state = Arc::new(tokio::sync::RwLock::new(
        crate::agent::types::AgentInternalState::new("p1-2-test".into()),
    ));

    let mut stream = crate::agent::streaming::process_stream_events_with_safeguards(
        iface,
        state.clone(),
        Arc::new(registry),
        "create rule ok-rule",
        Default::default(),
        None,
        None,
        0,
    )
    .await
    .unwrap();
    let mut events = Vec::new();
    while let Some(ev) = stream.next().await {
        events.push(ev);
    }

    // Shell executed twice (Round 1 Rejected + Round 2 Succeeded); Round 3 was served by PreferKnown.
    assert_eq!(shell_calls.load(std::sync::atomic::Ordering::SeqCst), 2);
    // Failing read tool executed twice; 3rd call with reordered keys tripped canonical LOOP BREAK.
    assert_eq!(read_calls.load(std::sync::atomic::Ordering::SeqCst), 2);
    assert!(
        events.iter().any(|e| matches!(
            e,
            crate::agent::types::AgentEvent::ToolCallEnd { tool, result, success: false, .. }
            if tool == "web_fetch" && result.contains("LOOP BREAK")
        )),
        "canonical failure circuit breaker must refuse the 3rd reordered-key failure"
    );

    let captured = requests.lock().unwrap();
    // Outbound `tools` schema must remain byte-identical across clean round 1,
    // exit-2 Rejected round 2, and post-Succeeded write round 3 (no mid-turn KV wipeout).
    assert_eq!(
        captured[0]["tools"], captured[1]["tools"],
        "tools schema must not mutate after Rejected pre-submission error"
    );
    assert_eq!(
        captured[1]["tools"], captured[2]["tools"],
        "tools schema must stay byte-identical after Succeeded write to preserve KV-prefix cache"
    );
    // Mutating protocol tools (`shell`, `run_now`) statically advertise `_new_operation`;
    // read-only tools (`web_fetch`) stay clean.
    assert!(
        tool_has_new_operation_prop(&captured[0], "shell"),
        "mutating protocol tool `shell` must statically expose _new_operation"
    );
    assert!(
        tool_has_new_operation_prop(&captured[0], "run_now"),
        "mutating protocol tool `run_now` must statically expose _new_operation"
    );
    assert!(
        !tool_has_new_operation_prop(&captured[0], "web_fetch"),
        "read-only tool `web_fetch` must not expose _new_operation"
    );
}

/// P1-3: Single-copy skill loading across a multi-round ReAct turn using the
/// real `SkillTool` and builtin registry:
/// 1) System prompt stays 100% byte-identical across every round in the turn
///    (no mid-turn system prompt mutation breaking KV-prefix cache);
/// 2) Repeating the same `(skill_id, None)` (even via alias vs canonical id)
///    returns lightweight `{"already_present": true, ...}`;
/// 3) Loading a distinct `section` of the same skill still returns full chapter text.
#[tokio::test]
async fn p1_3_single_copy_skill_keeps_system_prompt_byte_identical_across_rounds() {
    let builtin_registry = Arc::new(tokio::sync::RwLock::new(
        crate::skills::SkillRegistry::load_all(None),
    ));
    let sample_section = {
        let reg = builtin_registry.read().await;
        let skill = reg
            .get("dashboard-management")
            .expect("builtin dashboard-management");
        let overview = skill.load_guide(None).unwrap();
        overview["sections"]
            .as_array()
            .and_then(|arr| arr.first())
            .and_then(|v| v.as_str())
            .expect("dashboard-management section")
            .to_string()
    };

    let (iface, requests) = harness(vec![
        // Round 1: load overview via alias
        MockResponse::tool_call(
            "skill",
            serde_json::json!({"action": "load", "id": "dashboard"}),
        ),
        // Round 2: repeat same overview via canonical id → lightweight already_present
        MockResponse::tool_call(
            "skill",
            serde_json::json!({"action": "load", "id": "dashboard-management"}),
        ),
        // Round 3: load distinct section of same skill → full chapter
        MockResponse::tool_call(
            "skill",
            serde_json::json!({
                "action": "load",
                "id": "dashboard-management",
                "section": sample_section,
            }),
        ),
        MockResponse::text("ready to build dashboard"),
    ])
    .await;
    iface.set_tool_definitions(vec![tool("skill")]).await;

    let mut registry = crate::toolkit::ToolRegistry::new();
    registry.register(Arc::new(crate::toolkit::skill_tool::SkillTool::new(
        builtin_registry,
    )));
    let state = Arc::new(tokio::sync::RwLock::new(
        crate::agent::types::AgentInternalState::new("p1-3-single-copy".into()),
    ));

    let mut stream = crate::agent::streaming::process_stream_events_with_safeguards(
        iface,
        state.clone(),
        Arc::new(registry),
        "explain how to add dashboard components",
        Default::default(),
        None,
        None,
        0,
    )
    .await
    .unwrap();
    let mut tool_ends: Vec<String> = Vec::new();
    while let Some(ev) = stream.next().await {
        if let crate::agent::types::AgentEvent::ToolCallEnd { result, .. } = ev {
            tool_ends.push(result);
        }
    }

    assert_eq!(tool_ends.len(), 3, "3 skill calls must complete");
    let r1: serde_json::Value = serde_json::from_str(&tool_ends[0]).unwrap();
    let r2: serde_json::Value = serde_json::from_str(&tool_ends[1]).unwrap();
    let r3: serde_json::Value = serde_json::from_str(&tool_ends[2]).unwrap();
    assert!(r1["guide"].as_str().is_some_and(|g| g.len() > 50));
    assert_eq!(r2["already_present"], true);
    assert_eq!(
        r2["hint"],
        "Guide already in context — do not reload it. Proceed with the next command, or ask the user concisely if a required detail is missing."
    );
    assert!(r2.get("guide").is_none());
    assert_eq!(r3["section"], sample_section);
    assert!(r3["guide"].as_str().is_some_and(|g| g.starts_with("## ")));

    let captured = requests.lock().unwrap();
    assert_eq!(captured.len(), 4);
    let base_system = &captured[0]["messages"][0]["content"];
    for (idx, req) in captured.iter().enumerate().skip(1) {
        assert_eq!(
            &req["messages"][0]["content"],
            base_system,
            "system prompt content changed on round {} after skill(load) — KV cache would break",
            idx + 1
        );
    }
}

/// P1-4 (empty reply recovery): when a turn already has tool results and the
/// follow-up produces an empty/degenerate response (`[]`), the recovery path
/// MUST call the tool-free summary route (`tools_count == 0`, `thinking == false`)
/// and return a usable text answer.
#[tokio::test]
async fn p1_4_empty_reply_recovery_uses_tool_free_summary_path() {
    struct StaticShell;
    #[async_trait::async_trait]
    impl crate::toolkit::tool::Tool for StaticShell {
        fn name(&self) -> &str {
            "shell"
        }
        fn description(&self) -> &str {
            "static shell"
        }
        fn parameters(&self) -> serde_json::Value {
            serde_json::json!({"type": "object", "properties": {"command": {"type": "string"}}})
        }
        async fn execute(
            &self,
            _: serde_json::Value,
        ) -> crate::toolkit::Result<crate::toolkit::tool::ToolOutput> {
            Ok(crate::toolkit::tool::ToolOutput::success(
                serde_json::json!({
                    "exit_code": 0,
                    "stdout": r#"{"devices":[{"id":"sensor-1","temp":23.5}]}"#,
                    "stderr": "",
                    "timed_out": false
                }),
            ))
        }
    }

    let (iface, requests) = harness(vec![
        MockResponse::tool_call(
            "shell",
            serde_json::json!({"command": "neomind device list"}),
        ),
        // Round 2 degenerates to bare `[]` (thinking budget exhausted)
        MockResponse::text("[]").with_thinking("burned all tokens thinking"),
        // Recovery summary produces clean final text
        MockResponse::text("sensor-1 当前温度 23.5°C。"),
    ])
    .await;
    iface.set_tool_definitions(vec![tool("shell")]).await;

    let mut registry = crate::toolkit::ToolRegistry::new();
    registry.register(Arc::new(StaticShell));
    let state = Arc::new(tokio::sync::RwLock::new(
        crate::agent::types::AgentInternalState::new("p1-4-empty-recovery".into()),
    ));

    let mut stream = crate::agent::streaming::process_stream_events_with_safeguards(
        iface,
        state,
        Arc::new(registry),
        "查看设备温度",
        Default::default(),
        None,
        None,
        0,
    )
    .await
    .unwrap();
    let mut visible = String::new();
    while let Some(ev) = stream.next().await {
        if let crate::agent::types::AgentEvent::Content { content } = ev {
            visible.push_str(&content);
        }
    }

    assert!(
        visible.contains("sensor-1 当前温度 23.5°C"),
        "recovery answer must reach user, got: {visible}"
    );
    let captured = requests.lock().unwrap();
    assert_eq!(captured.len(), 3);
    // Recovery request (index 2) MUST be tool-free and have thinking disabled.
    assert_eq!(
        captured[2]["tools_count"], 0,
        "empty-reply recovery must omit tool schema so model cannot loop on tool JSON"
    );
    assert_eq!(
        captured[2]["thinking"],
        serde_json::json!(false),
        "empty-reply recovery must force thinking_enabled=false"
    );
}

/// P1-4 (unified multimodal state machine):
/// - Supports >2 tool rounds (3 distinct rounds + final answer);
/// - Propagates `PreparedInvoke` host context (`_host_prepared_operation_id`
///   restored across canonicalize) and structured `params` to `shell`;
/// - Emits `ToolCallEnd.success = effective_success` (false for non-zero exit);
/// - Fires exactly 1 bounded NM-250 `foreshadow_continue` under default
///   `behavioral_guards = false` and stops honestly with `本次未取得结果。` if
///   the model foreshadows again.
#[tokio::test]
async fn p1_4_multimodal_unified_engine_multi_round_prepared_invoke_and_foreshadow() {
    struct InspectingShell {
        seen_prepared_ids: Arc<Mutex<Vec<Option<String>>>>,
        seen_params: Arc<Mutex<Vec<Option<serde_json::Value>>>>,
    }
    #[async_trait::async_trait]
    impl crate::toolkit::tool::Tool for InspectingShell {
        fn name(&self) -> &str {
            "shell"
        }
        fn description(&self) -> &str {
            "inspecting shell"
        }
        fn parameters(&self) -> serde_json::Value {
            serde_json::json!({
                "type": "object",
                "properties": {
                    "command": {"type": "string"},
                    "params": {}
                }
            })
        }
        async fn execute(
            &self,
            args: serde_json::Value,
        ) -> crate::toolkit::Result<crate::toolkit::tool::ToolOutput> {
            let cmd = args["command"].as_str().unwrap_or("");
            let host_op = args
                .get(crate::agent::task_continuity::HOST_PREPARED_OPERATION_ARG)
                .and_then(|v| v.as_str())
                .map(str::to_string);
            self.seen_prepared_ids.lock().unwrap().push(host_op);
            self.seen_params
                .lock()
                .unwrap()
                .push(args.get("params").cloned());
            if cmd.contains("missing-device") {
                return Ok(crate::toolkit::tool::ToolOutput::success(
                    serde_json::json!({
                        "exit_code": 1,
                        "stdout": r#"{"success":false,"error":"not found"}"#,
                        "stderr": "",
                        "command": cmd,
                        "timed_out": false
                    }),
                ));
            }
            Ok(crate::toolkit::tool::ToolOutput::success(
                serde_json::json!({
                    "exit_code": 0,
                    "stdout": format!(r#"{{"ok":true,"cmd":"{cmd}"}}"#),
                    "stderr": "",
                    "command": cmd,
                    "timed_out": false
                }),
            ))
        }
    }

    // Publish a real ReadOnly extension command snapshot so
    // `attach_chat_prepared_invoke` mints a live PreparedInvoke ticket on the
    // multimodal path (verifying the full PreparedInvoke + structured params
    // carriage across canonicalize → execute).
    let ext_id = "p1-4-mm-weather-test";
    {
        use neomind_core::extension::{
            CommandEffect, ExtensionCommand, ExtensionCommandSnapshot, MetricDataType,
            ParameterDefinition, begin_instance_generation, invalidate_instance_capability,
        };
        invalidate_instance_capability(ext_id);
        let generation = begin_instance_generation(ext_id);
        let cmd = ExtensionCommand {
            name: "get_weather".into(),
            display_name: "Get Weather".into(),
            description: "Query weather".into(),
            parameters: vec![ParameterDefinition {
                name: "city".into(),
                display_name: "City".into(),
                description: "City name".into(),
                param_type: MetricDataType::String,
                required: true,
                default_value: None,
                min: None,
                max: None,
                options: vec![],
                secret: false,
            }],
            effect: Some(CommandEffect::ReadOnly),
            replay_safety: None,
            execution: None,
            ..Default::default()
        };
        ExtensionCommandSnapshot::build(ext_id, "1.0.0", None, vec![cmd], generation)
            .publish_capabilities()
            .unwrap();
    }

    // Part A: 3 tool rounds (>2!) including a failed shell, an extension invoke
    // carrying PreparedInvoke + structured params, and a final text reply.
    let (iface, _requests) = harness(vec![
        MockResponse::tool_call(
            "shell",
            serde_json::json!({"command": "neomind device get missing-device"}),
        ),
        MockResponse::tool_call(
            "shell",
            serde_json::json!({"command": "neomind device list"}),
        ),
        MockResponse::tool_call(
            "shell",
            serde_json::json!({
                "command": format!("neomind extension invoke {ext_id} get_weather"),
                "params": {"city": "Xiamen"}
            }),
        ),
        MockResponse::text("三轮排查与天气查询全部完成。"),
    ])
    .await;
    iface.set_tool_definitions(vec![tool("shell")]).await;

    let seen_prepared_ids = Arc::new(Mutex::new(Vec::new()));
    let seen_params = Arc::new(Mutex::new(Vec::new()));
    let mut registry = crate::toolkit::ToolRegistry::new();
    registry.register(Arc::new(InspectingShell {
        seen_prepared_ids: seen_prepared_ids.clone(),
        seen_params: seen_params.clone(),
    }));
    let state = Arc::new(tokio::sync::RwLock::new(
        crate::agent::types::AgentInternalState::new("p1-4-mm-multi".into()),
    ));

    let mut stream = crate::agent::streaming::process_multimodal_stream_events_with_safeguards(
        iface,
        state,
        Arc::new(registry),
        "看图排查设备并查询厦门天气",
        vec!["data:image/png;base64,iVBORw0KGgo=".to_string()],
        Default::default(),
        None,
        None,
        None,
        None,
    )
    .await
    .unwrap();
    let mut tool_end_statuses: Vec<(usize, bool)> = Vec::new();
    let mut visible = String::new();
    while let Some(ev) = stream.next().await {
        match ev {
            crate::agent::types::AgentEvent::ToolCallEnd { success, round, .. } => {
                tool_end_statuses.push((round.unwrap_or(0), success));
            }
            crate::agent::types::AgentEvent::Content { content } => {
                visible.push_str(&content);
            }
            _ => {}
        }
    }

    assert_eq!(
        tool_end_statuses,
        vec![(1, false), (2, true), (3, true)],
        "multimodal unified engine must run >2 rounds and emit ToolCallEnd.success = effective_success"
    );
    assert!(visible.contains("三轮排查与天气查询全部完成"));
    // Round 3 extension invoke must have carried a host PreparedInvoke id + structured params.
    {
        let prepared = seen_prepared_ids.lock().unwrap();
        assert_eq!(prepared.len(), 3);
        assert!(
            prepared[2].as_deref().is_some_and(|id| !id.is_empty()),
            "multimodal extension invoke must preserve host PreparedInvoke ticket: {prepared:?}"
        );
        let params = seen_params.lock().unwrap();
        assert_eq!(params[2], Some(serde_json::json!({"city": "Xiamen"})));
    }
}

#[tokio::test]
async fn multi_turn_keeps_system_prompt_byte_identical_across_turns() {
    let (iface, requests) = harness(vec![
        MockResponse::text("turn 1 done"),
        MockResponse::text("turn 2 done"),
    ])
    .await;

    // Seed a recent timestamp (<15m) so pin_turn_timestamp() keeps it sticky across Turn 1 and Turn 2.
    let recent = chrono::Utc::now() - chrono::Duration::minutes(2);
    iface.set_turn_timestamp_for_test(Some(recent)).await;
    drain(
        iface
            .chat_stream_with_history("List devices", &[])
            .await
            .unwrap(),
    )
    .await;

    let turn2_prompt = "Check device sensor-001 status";
    let history = vec![
        neomind_core::Message::user("List devices"),
        neomind_core::Message::assistant("turn 1 done"),
    ];
    drain(
        iface
            .chat_stream_with_history(turn2_prompt, &history)
            .await
            .unwrap(),
    )
    .await;

    let captured = requests.lock().unwrap();
    assert_eq!(captured.len(), 2);
    assert_eq!(
        captured[0]["messages"][0]["role"], captured[1]["messages"][0]["role"],
        "messages[0] role must stay identical across turns"
    );
    assert_eq!(
        captured[0]["messages"][0]["content"], captured[1]["messages"][0]["content"],
        "messages[0] system prompt must remain byte-identical across turns within 15m TTL"
    );
    let turn2_user = captured[1]["messages"].as_array().unwrap().last().unwrap()["content"]
        .as_str()
        .unwrap();
    assert_eq!(
        turn2_user, turn2_prompt,
        "user prompt must stay verbatim with zero wrapper injection"
    );
}

#[tokio::test]
async fn ewma_calibration_prevents_false_history_truncation_and_scales_post_summary() {
    let (iface, requests) = harness_with_ctx(vec![MockResponse::text("done"); 2], 65_536).await;
    // Build a 10-turn history whose raw heuristic count sits just above the 65K thinking
    // history budget (~47K-50K raw tokens) while real BPE is ~0.70x (~34K).
    let mut history = Vec::new();
    for i in 0..8 {
        history.push(Message::user(format!("请检查第 {i} 组传感器设备状态")));
        history.push(Message::assistant("measured value context ".repeat(900)));
    }

    // Before EWMA calibration (factor = 1.0): raw estimate truncates early groups.
    drain(
        iface
            .chat_stream_with_history("继续检查", &history)
            .await
            .unwrap(),
    )
    .await;
    let first_len = requests.lock().unwrap()[0]["messages"]
        .as_array()
        .unwrap()
        .len();

    // Teach EWMA that measured prompt_tokens is 0.70x of raw estimate.
    for _ in 0..10 {
        iface.note_raw_prompt_estimate(40_000).await;
        iface.observe_prompt_calibration(28_000).await;
    }
    let factor = iface.prompt_calibration_factor().await;
    assert!(factor < 0.85, "expected EWMA factor < 0.85, got {factor}");

    drain(
        iface
            .chat_stream_with_history("继续检查", &history)
            .await
            .unwrap(),
    )
    .await;
    let second_len = requests.lock().unwrap()[1]["messages"]
        .as_array()
        .unwrap()
        .len();
    assert!(
        second_len >= first_len && second_len == history.len() + 2,
        "after EWMA calibration (factor={factor}), all {} history messages must fit (before={first_len}, after={second_len})",
        history.len()
    );
}

#[tokio::test]
async fn chat_plain_with_thinking_strips_tools_and_agent_system_prompt() {
    use neomind_core::llm::backend::ToolDefinition;
    let (iface, requests) = harness(vec![MockResponse::text("## 任务与目标\n已完成压缩")]).await;
    iface
        .set_tool_definitions(vec![ToolDefinition {
            name: "shell".into(),
            description: "Run NeoMind CLI".into(),
            parameters: serde_json::json!({"type": "object", "properties": {}}),
        }])
        .await;

    let resp = iface
        .chat_plain_with_thinking("专职摘要系统提示。", "请总结这段历史", Some(false))
        .await
        .expect("plain chat ok");
    assert!(resp.text.contains("已完成压缩"));

    let req = &requests.lock().unwrap()[0];
    assert_eq!(req["tools_count"].as_u64(), Some(0));
    assert!(
        req["tools"].is_null(),
        "tools must be None on plain call: {req}"
    );
    assert_eq!(
        req["cache_prompt"].as_bool(),
        Some(false),
        "chat_plain_with_thinking must disable cache_prompt to protect active Slot 0 KV"
    );
    let msgs = req["messages"].as_array().unwrap();
    assert_eq!(msgs.len(), 2);
    assert_eq!(msgs[0]["content"].as_str(), Some("专职摘要系统提示。"));
    assert_eq!(msgs[1]["content"].as_str(), Some("请总结这段历史"));
    assert_eq!(req["thinking"].as_bool(), Some(false));
}

#[tokio::test]
async fn kv_prefix_stays_identical_through_summary_when_task_state_or_intent_changes() {
    let (iface, requests) = harness(vec![
        MockResponse::text("device checked"),
        MockResponse::text("rule checked"),
    ])
    .await;

    let fixed = chrono::DateTime::parse_from_rfc3339("2026-11-19T12:34:56Z")
        .unwrap()
        .with_timezone(&chrono::Utc);
    iface.set_turn_timestamp_for_test(Some(fixed)).await;
    iface
        .set_system_prompt_suffix(Some("## Focus\nEdge fleet audit".into()))
        .await;

    let summary_text = format!(
        "{}## 任务与目标\n已盘点 12 台传感器，保持只读验证。",
        crate::agent::types::CONVERSATION_SUMMARY_PREFIX
    );
    let summary_msg = neomind_core::Message::system(&summary_text);

    // Turn 1: device intent + TaskState A
    iface
        .set_task_state_prompt(Some(
            "## Active Task State\n- Status: Active\n- Goal: Check sensor-01".into(),
        ))
        .await;
    drain(
        iface
            .chat_stream_with_history("List devices", std::slice::from_ref(&summary_msg))
            .await
            .unwrap(),
    )
    .await;

    // Turn 2: rule intent + updated TaskState B (same summary in history)
    iface
        .set_task_state_prompt(Some(
            "## Active Task State\n- Status: Active\n- Goal: Inspect rules".into(),
        ))
        .await;
    let history = vec![
        summary_msg,
        neomind_core::Message::user("List devices"),
        neomind_core::Message::assistant("device checked"),
    ];
    drain(
        iface
            .chat_stream_with_history("Show automation rules", &history)
            .await
            .unwrap(),
    )
    .await;

    let captured = requests.lock().unwrap();
    assert_eq!(captured.len(), 2);
    let sys0 = captured[0]["messages"][0]["content"]
        .as_str()
        .expect("turn 1 system prompt");
    let sys1 = captured[1]["messages"][0]["content"]
        .as_str()
        .expect("turn 2 system prompt");

    assert_eq!(
        sys0, sys1,
        "entire messages[0] must be 100% byte-identical across turns even when TaskState/intent change"
    );
    let summary_anchor = "保持只读验证。";
    let end1 = sys1.find(summary_anchor).expect("summary in turn 2") + summary_anchor.len();
    let time_pos1 = sys1
        .find("## Current time")
        .expect("## Current time must be present");
    assert!(time_pos1 > end1);
    assert!(!sys1.contains("## Active Task State"));
    assert!(!sys1.contains("## Current Task:"));

    let msgs1 = captured[1]["messages"].as_array().unwrap();
    assert_eq!(msgs1.len(), 5);
    assert_eq!(msgs1[1]["role"], "user");
    assert_eq!(msgs1[1]["content"], "List devices");
    assert_eq!(msgs1[2]["role"], "assistant");
    assert_eq!(msgs1[2]["content"], "device checked");
    assert_eq!(msgs1[3]["role"], "user");
    let turn_ctx1 = msgs1[3]["content"].as_str().unwrap_or("");
    assert!(turn_ctx1.starts_with("[Turn Context]\n"));
    assert!(turn_ctx1.contains("## Active Task State"));
    assert!(turn_ctx1.contains("Inspect rules"));
    assert_eq!(msgs1[4]["role"], "user");
    assert_eq!(msgs1[4]["content"], "Show automation rules");
}

#[tokio::test]
async fn capability_index_state_snapshot_lives_in_turn_context_not_system_prefix() {
    use crate::context::{Resource, ResourceIndex};
    use crate::prompts::CapabilityIndex;
    use std::sync::Arc;
    use tokio::sync::RwLock;

    let (iface, requests) = harness(vec![
        MockResponse::text("empty ok"),
        MockResponse::text("devices ok"),
    ])
    .await;
    let fixed = chrono::DateTime::parse_from_rfc3339("2026-11-19T12:34:56Z")
        .unwrap()
        .with_timezone(&chrono::Utc);
    iface.set_turn_timestamp_for_test(Some(fixed)).await;

    let idx = Arc::new(RwLock::new(ResourceIndex::new()));
    let ci = Arc::new(CapabilityIndex::new(Arc::clone(&idx)));
    iface.set_capability_index(ci).await;

    // Turn 1: 0 devices -> no ### System State emitted anywhere.
    drain(iface.chat_stream_with_history("hello", &[]).await.unwrap()).await;

    // Turn 2: seed 2 devices -> ### System State appears in [Turn Context],
    // while messages[0] stays byte-identical.
    {
        let g = idx.write().await;
        g.register(Resource::device("dev-1", "Temp 1", "temp_sensor"))
            .await
            .expect("register dev-1");
        g.register(Resource::device("dev-2", "Cam 1", "camera"))
            .await
            .expect("register dev-2");
    }
    drain(
        iface
            .chat_stream_with_history("check devices", &[])
            .await
            .unwrap(),
    )
    .await;

    let captured = requests.lock().unwrap();
    assert_eq!(captured.len(), 2);
    let sys0 = captured[0]["messages"][0]["content"].as_str().unwrap();
    let sys1 = captured[1]["messages"][0]["content"].as_str().unwrap();
    assert_eq!(
        sys0, sys1,
        "messages[0] must stay byte-identical when device state changes"
    );
    assert!(!sys1.contains("### System State"));
    assert_eq!(captured[0]["messages"].as_array().unwrap().len(), 2);

    let msgs1 = captured[1]["messages"].as_array().unwrap();
    assert_eq!(msgs1.len(), 3);
    let tc1 = msgs1[1]["content"].as_str().unwrap();
    assert!(tc1.starts_with("[Turn Context]\n"));
    assert!(tc1.contains("### System State"));
    assert!(tc1.contains("devices: 2 total"));
}

#[tokio::test]
async fn react_round_followup_preserves_system_prompt_and_tools_prefix() {
    use neomind_core::llm::backend::ToolDefinition;
    let (iface, requests) = harness(vec![
        MockResponse::text("calling tool"),
        MockResponse::text("final answer"),
    ])
    .await;
    iface
        .set_tool_definitions(vec![ToolDefinition {
            name: "shell".into(),
            description: "Run NeoMind CLI".into(),
            parameters: serde_json::json!({"type": "object", "properties": {}}),
        }])
        .await;

    let fixed = chrono::DateTime::parse_from_rfc3339("2026-11-19T12:34:56Z")
        .unwrap()
        .with_timezone(&chrono::Utc);
    iface.set_turn_timestamp_for_test(Some(fixed)).await;

    let summary_msg = neomind_core::Message::system(format!(
        "{}Prior audit kept intact.",
        crate::agent::types::CONVERSATION_SUMMARY_PREFIX
    ));
    let prior_user = neomind_core::Message::user("prior question");
    let prior_assistant = neomind_core::Message::assistant("prior answer");
    let original_req = "Check devices and telemetry";
    let round1_history = vec![
        summary_msg.clone(),
        prior_user.clone(),
        prior_assistant.clone(),
    ];

    drain(
        iface
            .chat_stream_with_history(original_req, &round1_history)
            .await
            .unwrap(),
    )
    .await;

    let round2_history = vec![
        summary_msg,
        prior_user,
        prior_assistant,
        neomind_core::Message::user(original_req),
        neomind_core::Message::assistant("calling tool"),
        neomind_core::Message::user("[Tool: shell returned]\n{\"devices\":[\"s1\"]}"),
    ];
    drain(
        iface
            .chat_stream_tool_followup(
                original_req,
                "Round 2 of processing.",
                &round2_history,
                None,
            )
            .await
            .unwrap(),
    )
    .await;

    let captured = requests.lock().unwrap();
    assert_eq!(captured.len(), 2);
    fn role_and_content(m: &serde_json::Value) -> (&serde_json::Value, &serde_json::Value) {
        (&m["role"], &m["content"])
    }
    assert_eq!(
        role_and_content(&captured[0]["messages"][0]),
        role_and_content(&captured[1]["messages"][0]),
        "system prompt must stay byte-identical across ReAct rounds"
    );
    assert_eq!(
        captured[0]["tools"], captured[1]["tools"],
        "tool schemas must stay byte-identical across ReAct rounds"
    );
    // Append-only persisted history prefix stays byte-identical across ReAct rounds.
    assert_eq!(
        role_and_content(&captured[0]["messages"][1]),
        role_and_content(&captured[1]["messages"][1])
    );
    assert_eq!(
        role_and_content(&captured[0]["messages"][2]),
        role_and_content(&captured[1]["messages"][2])
    );
    assert_eq!(
        role_and_content(captured[0]["messages"].as_array().unwrap().last().unwrap()),
        role_and_content(&captured[1]["messages"][3])
    );
}

#[tokio::test]
async fn summary_for_task_preserves_tools_and_thinking_with_tool_choice_none_on_llamacpp() {
    struct LlamaCaptureRuntime {
        inner: MockLlmRuntime,
        requests: Arc<Mutex<Vec<serde_json::Value>>>,
    }

    #[async_trait::async_trait]
    impl LlmRuntime for LlamaCaptureRuntime {
        fn backend_id(&self) -> BackendId {
            BackendId::new("llamacpp")
        }
        fn model_name(&self) -> &str {
            "sparkx2.6-1.7b"
        }
        fn capabilities(&self) -> BackendCapabilities {
            let mut caps = self.inner.capabilities();
            caps.max_context = Some(65536);
            caps.thinking_display = true;
            caps.function_calling = true;
            caps
        }
        fn max_context_length(&self) -> usize {
            65536
        }
        async fn generate(&self, input: LlmInput) -> std::result::Result<LlmOutput, LlmError> {
            self.inner.generate(input).await
        }
        async fn generate_stream(
            &self,
            input: LlmInput,
        ) -> std::result::Result<Pin<Box<dyn Stream<Item = StreamChunk> + Send>>, LlmError>
        {
            self.requests.lock().unwrap().push(serde_json::json!({
                "messages": input.messages,
                "tools": input.tools,
                "tools_count": input.tools.as_ref().map_or(0, Vec::len),
                "thinking": input.params.thinking_enabled,
                "reasoning_budget": input.params.reasoning_budget,
                "tool_choice": input.tool_choice,
            }));
            self.inner.generate_stream(input).await
        }
    }

    let requests = Arc::new(Mutex::new(Vec::new()));
    let iface = Arc::new(LlmInterface::new(ChatConfig::default()));
    iface
        .set_llm(Arc::new(LlamaCaptureRuntime {
            inner: MockLlmRuntime::new(vec![
                MockResponse::text("round1"),
                MockResponse::text("summary"),
                MockResponse::text("rescued summary"),
            ]),
            requests: requests.clone(),
        }))
        .await;
    iface
        .set_backend_defaults(BackendRequestDefaults::from(&thinking_instance(false)))
        .await;
    iface.set_tool_definitions(vec![tool("shell")]).await;

    drain(
        iface
            .chat_stream_with_history("检查设备 9999", &[])
            .await
            .unwrap(),
    )
    .await;
    drain(
        iface
            .chat_stream_summary_for_task("检查设备 9999", "Summarize concisely.", &[], false)
            .await
            .unwrap(),
    )
    .await;

    {
        let captured = requests.lock().unwrap();
        assert_eq!(captured.len(), 2);
        assert_eq!(
            captured[1]["tools_count"], 1,
            "tools must stay present for KV cache prefix"
        );
        assert_eq!(captured[0]["tools"], captured[1]["tools"]);
        assert_eq!(
            captured[0]["messages"][0]["content"],
            captured[1]["messages"][0]["content"]
        );
        assert_eq!(captured[1]["tool_choice"], "None");
        assert_eq!(captured[1]["thinking"], true);
        assert_eq!(captured[1]["reasoning_budget"], 0);
    }

    // When `force_disable_thinking = true` (empty/degenerate final-output rescue),
    // `llamacpp` must force `thinking_enabled = Some(false)` even though
    // `supports_kv_preserving_summary()` is true.
    drain(
        iface
            .chat_stream_summary_for_task("检查设备 9999", "Summarize concisely.", &[], true)
            .await
            .unwrap(),
    )
    .await;
    let captured = requests.lock().unwrap();
    assert_eq!(captured.len(), 3);
    assert_eq!(captured[2]["thinking"], false);
    assert_eq!(captured[2]["reasoning_budget"], 0);
    assert_eq!(captured[2]["tool_choice"], "None");
}

#[tokio::test]
async fn summary_for_task_disables_thinking_on_cloud_and_ollama_backends() {
    struct BackendCaptureRuntime {
        backend: &'static str,
        inner: MockLlmRuntime,
        requests: Arc<Mutex<Vec<serde_json::Value>>>,
    }

    #[async_trait::async_trait]
    impl LlmRuntime for BackendCaptureRuntime {
        fn backend_id(&self) -> BackendId {
            BackendId::new(self.backend)
        }
        fn model_name(&self) -> &str {
            "qwen3.5-plus"
        }
        fn capabilities(&self) -> BackendCapabilities {
            let mut caps = self.inner.capabilities();
            caps.max_context = Some(65536);
            caps.thinking_display = true;
            caps.function_calling = true;
            caps
        }
        fn max_context_length(&self) -> usize {
            65536
        }
        async fn generate(&self, input: LlmInput) -> std::result::Result<LlmOutput, LlmError> {
            self.inner.generate(input).await
        }
        async fn generate_stream(
            &self,
            input: LlmInput,
        ) -> std::result::Result<Pin<Box<dyn Stream<Item = StreamChunk> + Send>>, LlmError>
        {
            self.requests.lock().unwrap().push(serde_json::json!({
                "tools_count": input.tools.as_ref().map_or(0, Vec::len),
                "thinking": input.params.thinking_enabled,
                "reasoning_budget": input.params.reasoning_budget,
                "tool_choice": input.tool_choice,
            }));
            self.inner.generate_stream(input).await
        }
    }

    for (backend, integral) in [
        ("anthropic", false),
        ("openai", false),
        ("qwen", false),
        ("custom", false),
        ("ollama", true),
    ] {
        let requests = Arc::new(Mutex::new(Vec::new()));
        let iface = Arc::new(LlmInterface::new(ChatConfig::default()));
        iface
            .set_llm(Arc::new(BackendCaptureRuntime {
                backend,
                inner: MockLlmRuntime::new(vec![MockResponse::text("summary")]),
                requests: requests.clone(),
            }))
            .await;
        iface
            .set_backend_defaults(BackendRequestDefaults::from(&thinking_instance(integral)))
            .await;
        iface.set_tool_definitions(vec![tool("shell")]).await;

        drain(
            iface
                .chat_stream_summary_for_task("分析图片", "Summarize concisely.", &[], false)
                .await
                .unwrap(),
        )
        .await;

        let captured = requests.lock().unwrap();
        assert_eq!(captured.len(), 1);
        if backend == "ollama" {
            assert_eq!(captured[0]["tools_count"], 0, "{backend} drops tools");
            assert!(captured[0]["tool_choice"].is_null());
            assert_eq!(captured[0]["reasoning_budget"], 0);
        } else {
            assert_eq!(captured[0]["tools_count"], 1, "{backend}");
            assert_eq!(captured[0]["tool_choice"], "None", "{backend}");
            assert_eq!(
                captured[0]["thinking"], false,
                "{backend} must disable thinking on summary/recovery calls"
            );
            assert_eq!(captured[0]["reasoning_budget"], 0, "{backend}");
        }
    }
}

#[tokio::test]
async fn rknn3_react_followup_is_strictly_append_only_while_standard_llamacpp_keeps_turn_context() {
    struct ModelNamedLlamaCppRuntime {
        model_name: &'static str,
        is_rknn3: bool,
        inner: MockLlmRuntime,
        requests: Arc<Mutex<Vec<serde_json::Value>>>,
    }

    #[async_trait::async_trait]
    impl LlmRuntime for ModelNamedLlamaCppRuntime {
        fn backend_id(&self) -> BackendId {
            BackendId::new("llamacpp")
        }
        fn model_name(&self) -> &str {
            self.model_name
        }
        fn is_rknn3(&self) -> bool {
            self.is_rknn3
        }
        fn capabilities(&self) -> BackendCapabilities {
            let mut caps = self.inner.capabilities();
            caps.max_context = Some(65536);
            caps.function_calling = true;
            caps
        }
        fn max_context_length(&self) -> usize {
            65536
        }
        async fn generate(&self, input: LlmInput) -> std::result::Result<LlmOutput, LlmError> {
            self.inner.generate(input).await
        }
        async fn generate_stream(
            &self,
            input: LlmInput,
        ) -> std::result::Result<Pin<Box<dyn Stream<Item = StreamChunk> + Send>>, LlmError>
        {
            self.requests.lock().unwrap().push(serde_json::json!({
                "messages": input.messages,
            }));
            self.inner.generate_stream(input).await
        }
    }

    let make_iface = |model_name: &'static str, is_rknn3: bool| async move {
        let requests = Arc::new(Mutex::new(Vec::new()));
        let iface = Arc::new(LlmInterface::new(ChatConfig::default()));
        iface
            .set_llm(Arc::new(ModelNamedLlamaCppRuntime {
                model_name,
                is_rknn3,
                inner: MockLlmRuntime::new(vec![
                    MockResponse::text("r1"),
                    MockResponse::text("r2"),
                    MockResponse::text("directive"),
                    MockResponse::text("t2"),
                ]),
                requests: requests.clone(),
            }))
            .await;
        iface.set_tool_definitions(vec![tool("cli")]).await;
        iface
            .set_task_state_prompt(Some(
                "## Active Task State\n- Goal: list devices".to_string(),
            ))
            .await;
        (iface, requests)
    };

    // Build history using AgentMessage::to_core so native_tool_role_name matches production.
    let u1 = crate::agent::types::AgentMessage::user("查看当前所有设备").to_core();
    let a1 = crate::agent::types::AgentMessage::assistant_with_tools(
        "",
        vec![crate::agent::ToolCall {
            id: "call_1".to_string(),
            name: "cli".to_string(),
            arguments: serde_json::json!({"command": "device list"}),
            result: Some(serde_json::json!({"devices": ["dev-1"]})),
            round: Some(1),
        }],
    )
    .to_core();
    let t1 = crate::agent::types::AgentMessage::tool_result("cli", "{\"devices\":[\"dev-1\"]}")
        .to_core();
    let a2 = crate::agent::types::AgentMessage::assistant("已找到设备 dev-1。").to_core();

    // 1. RKNN3 endpoint (flagged via is_rknn3() even without RK tokens in display name).
    {
        let (iface, requests) = make_iface("custom-iot-1.7b", true).await;

        drain(
            iface
                .chat_stream_with_history("查看当前所有设备", &[])
                .await
                .unwrap(),
        )
        .await;
        drain(
            iface
                .chat_stream_tool_followup(
                    "查看当前所有设备",
                    "第 2 轮处理",
                    &[u1.clone(), a1.clone(), t1.clone()],
                    Some(false),
                )
                .await
                .unwrap(),
        )
        .await;
        // Forced directive path (allow_append_only = false) still appends the directive message.
        drain(
            iface
                .chat_stream_tool_followup_with_choice_and_mode(
                    "查看当前所有设备",
                    "Please execute the action now.",
                    &[u1.clone(), a1.clone(), t1.clone()],
                    Some(false),
                    None,
                    false,
                )
                .await
                .unwrap(),
        )
        .await;
        drain(
            iface
                .chat_stream_with_history(
                    "总结一下",
                    &[u1.clone(), a1.clone(), t1.clone(), a2.clone()],
                )
                .await
                .unwrap(),
        )
        .await;

        let captured = requests.lock().unwrap();
        assert_eq!(captured.len(), 4);

        let r1 = captured[0]["messages"].as_array().unwrap();
        let r2 = captured[1]["messages"].as_array().unwrap();
        let r_dir = captured[2]["messages"].as_array().unwrap();
        let t2 = captured[3]["messages"].as_array().unwrap();

        // Round 1 must be [System, User] with no ephemeral [Turn Context].
        assert_eq!(r1.len(), 2, "RKNN3 Round 1 must omit [Turn Context]");
        assert_eq!(r1[0]["role"], "system");
        assert_eq!(r1[1]["role"], "user");
        assert_eq!(r1[1]["content"], "查看当前所有设备");

        // Round 2 must be [System, U1, A1, T1] — no trailing synthetic "Original user request".
        assert_eq!(r2.len(), 4, "RKNN3 Round 2 must end directly on Tool(T1)");
        assert_eq!(r2[0]["role"], "system");
        assert_eq!(r2[0]["content"], r1[0]["content"]);
        assert_eq!(r2[1]["content"], r1[1]["content"]);
        assert!(r2[2]["tool_calls"].is_array());
        assert!(
            !r2.iter().any(|m| m["content"]
                .as_str()
                .is_some_and(|s| s.contains("Original user request"))),
            "RKNN3 generic followup must omit Original user request wrapper"
        );

        // Forced directive (allow_append_only = false) still reaches the model.
        assert_eq!(r_dir.len(), 5);
        assert!(
            r_dir[4]["content"]
                .as_str()
                .is_some_and(|s| s.contains("Original user request")),
            "forced directive must still append instruction"
        );

        // Turn 2 must be [System, U1, A1, T1, A2, U2], strictly extending Round 2!
        assert_eq!(t2.len(), 6);
        assert_eq!(t2[0]["content"], r2[0]["content"]);
        assert_eq!(t2[1]["content"], r2[1]["content"]);
        assert_eq!(t2[2]["tool_calls"], r2[2]["tool_calls"]);
        assert_eq!(t2[3]["content"], r2[3]["content"]);
        assert_eq!(t2[4]["role"], "assistant");
        assert_eq!(t2[5]["content"], "总结一下");
    }

    // 2. Non-RK GGUF keeps [Turn Context] on Round 1 even if name mentions rk1828,
    // and keeps Round 2 strictly append-only (pinning Round-1 [Turn Context] before User
    // and omitting the synthetic "Original user request" tail so SWA KV cache stays hot).
    {
        let (iface, requests) = make_iface("qwen3-rk1828-gguf", false).await;

        drain(
            iface
                .chat_stream_with_history("查看当前所有设备", &[])
                .await
                .unwrap(),
        )
        .await;
        drain(
            iface
                .chat_stream_tool_followup(
                    "查看当前所有设备",
                    "第 2 轮处理",
                    &[u1, a1, t1],
                    Some(false),
                )
                .await
                .unwrap(),
        )
        .await;

        let captured = requests.lock().unwrap();
        assert_eq!(captured.len(), 2);

        let r1 = captured[0]["messages"].as_array().unwrap();
        let r2 = captured[1]["messages"].as_array().unwrap();
        assert_eq!(r1.len(), 3, "standard llamacpp keeps [Turn Context] + User");
        assert!(
            r1[1]["content"]
                .as_str()
                .is_some_and(|s| s.contains("[Turn Context]"))
        );
        assert_eq!(
            r2.len(),
            5,
            "standard llamacpp native-tool followup stays append-only [Sys, TurnCtx, U1, A1, T1]"
        );
        for idx in 0..r1.len() {
            assert_eq!(
                r2[idx]["role"], r1[idx]["role"],
                "standard llamacpp Round 2 role mismatch at index {idx}"
            );
            assert_eq!(
                r2[idx]["content"], r1[idx]["content"],
                "standard llamacpp Round 2 content mismatch at index {idx}"
            );
            assert_eq!(
                r2[idx]["tool_calls"], r1[idx]["tool_calls"],
                "standard llamacpp Round 2 tool_calls mismatch at index {idx}"
            );
        }
        assert!(
            r2[4]["content"]
                .as_str()
                .is_some_and(|s| s.contains("[Tool: cli returned]")),
            "standard llamacpp Round 2 must end directly on the tool result: {:?}",
            r2[4]
        );
    }
}

#[tokio::test]
async fn rknn3_pinned_skill_and_tool_skill_load_keep_strict_prefix_across_rounds() {
    struct RkCaptureRuntime {
        inner: MockLlmRuntime,
        requests: Arc<Mutex<Vec<serde_json::Value>>>,
    }

    #[async_trait::async_trait]
    impl LlmRuntime for RkCaptureRuntime {
        fn backend_id(&self) -> BackendId {
            BackendId::new("llamacpp")
        }
        fn model_name(&self) -> &str {
            "custom-iot-1.7b"
        }
        fn is_rknn3(&self) -> bool {
            true
        }
        fn capabilities(&self) -> BackendCapabilities {
            let mut caps = self.inner.capabilities();
            caps.max_context = Some(65536);
            caps.function_calling = true;
            caps
        }
        fn max_context_length(&self) -> usize {
            65536
        }
        async fn generate(&self, input: LlmInput) -> std::result::Result<LlmOutput, LlmError> {
            self.inner.generate(input).await
        }
        async fn generate_stream(
            &self,
            input: LlmInput,
        ) -> std::result::Result<Pin<Box<dyn Stream<Item = StreamChunk> + Send>>, LlmError>
        {
            self.requests.lock().unwrap().push(serde_json::json!({
                "messages": input.messages,
            }));
            self.inner.generate_stream(input).await
        }
    }

    // 1. With [Turn Context] (skill_distill_prompt / pinned skill / album), RKNN3 Round 1..3
    // anchor TurnCtx right before U1 and end cleanly on Tool(T_last).
    {
        let requests = Arc::new(Mutex::new(Vec::new()));
        let iface = Arc::new(LlmInterface::new(ChatConfig::default()));
        iface
            .set_llm(Arc::new(RkCaptureRuntime {
                inner: MockLlmRuntime::new(vec![
                    MockResponse::text("r1"),
                    MockResponse::text("r2"),
                    MockResponse::text("r3"),
                ]),
                requests: requests.clone(),
            }))
            .await;
        iface.set_tool_definitions(vec![tool("cli")]).await;
        iface
            .set_skill_distill_prompt(Some("## Skill Distill\nKeep steps clean.".to_string()))
            .await;

        let u1_text = "查看已注册设备";
        let u1 = crate::agent::types::AgentMessage::user(u1_text).to_core();
        let a1 = crate::agent::types::AgentMessage::assistant_with_tools(
            "",
            vec![crate::agent::ToolCall {
                id: "call_1".to_string(),
                name: "cli".to_string(),
                arguments: serde_json::json!({"command": "device list"}),
                result: Some(serde_json::json!({"devices": ["d1"]})),
                round: Some(1),
            }],
        )
        .to_core();
        let t1 = crate::agent::types::AgentMessage::tool_result("cli", "{\"devices\":[\"d1\"]}")
            .to_core();
        let a2 = crate::agent::types::AgentMessage::assistant_with_tools(
            "",
            vec![crate::agent::ToolCall {
                id: "call_2".to_string(),
                name: "cli".to_string(),
                arguments: serde_json::json!({"command": "device latest d1"}),
                result: Some(serde_json::json!({"temp": 23.4})),
                round: Some(2),
            }],
        )
        .to_core();
        let t2 = crate::agent::types::AgentMessage::tool_result("cli", "{\"temp\":23.4}").to_core();

        drain(iface.chat_stream_with_history(u1_text, &[]).await.unwrap()).await;
        drain(
            iface
                .chat_stream_tool_followup(
                    u1_text,
                    "第 2 轮处理",
                    &[u1.clone(), a1.clone(), t1.clone()],
                    None,
                )
                .await
                .unwrap(),
        )
        .await;
        drain(
            iface
                .chat_stream_tool_followup(u1_text, "第 3 轮处理", &[u1, a1, t1, a2, t2], None)
                .await
                .unwrap(),
        )
        .await;

        let captured = requests.lock().unwrap();
        assert_eq!(captured.len(), 3);
        let r1 = captured[0]["messages"].as_array().unwrap();
        let r2 = captured[1]["messages"].as_array().unwrap();
        let r3 = captured[2]["messages"].as_array().unwrap();

        // Round 1: [System, TurnCtx, U1]
        assert_eq!(r1.len(), 3);
        assert!(
            r1[1]["content"]
                .as_str()
                .is_some_and(|s| s.contains("[Turn Context]") && s.contains("Skill Distill"))
        );
        assert_eq!(r1[2]["content"], u1_text);

        // Round 2: [System, TurnCtx, U1, A1, T1] — exact prefix of Round 1
        assert_eq!(r2.len(), 5);
        for idx in 0..r1.len() {
            assert_eq!(r2[idx]["role"], r1[idx]["role"], "r2[{idx}] role mismatch");
            assert_eq!(
                r2[idx]["content"], r1[idx]["content"],
                "r2[{idx}] content mismatch"
            );
        }
        assert!(
            r2[4]["content"]
                .as_str()
                .is_some_and(|s| s.contains("[Tool: cli returned]"))
        );

        // Round 3: [System, TurnCtx, U1, A1, T1, A2, T2] — exact prefix of Round 2
        assert_eq!(r3.len(), 7);
        for idx in 0..r2.len() {
            assert_eq!(r3[idx]["role"], r2[idx]["role"], "r3[{idx}] role mismatch");
            assert_eq!(
                r3[idx]["content"], r2[idx]["content"],
                "r3[{idx}] content mismatch"
            );
            assert_eq!(
                r3[idx]["tool_calls"], r2[idx]["tool_calls"],
                "r3[{idx}] tool_calls mismatch"
            );
        }
        assert!(
            r3[6]["content"]
                .as_str()
                .is_some_and(|s| s.contains("[Tool: cli returned]"))
        );
    }

    // 2. With mid-turn skill(load) tool result in history (no [Turn Context]), Round 1 -> Round 2
    // -> Round 3 -> Turn 2 stays strictly append-only.
    {
        let requests = Arc::new(Mutex::new(Vec::new()));
        let iface = Arc::new(LlmInterface::new(ChatConfig::default()));
        iface
            .set_llm(Arc::new(RkCaptureRuntime {
                inner: MockLlmRuntime::new(vec![
                    MockResponse::text("r1"),
                    MockResponse::text("r2"),
                    MockResponse::text("r3"),
                    MockResponse::text("t2"),
                ]),
                requests: requests.clone(),
            }))
            .await;
        iface
            .set_tool_definitions(vec![tool("skill"), tool("cli")])
            .await;

        let u1_text = "先加载设备管理技能并查看设备";
        let u1 = crate::agent::types::AgentMessage::user(u1_text).to_core();
        let a1 = crate::agent::types::AgentMessage::assistant_with_tools(
            "",
            vec![crate::agent::ToolCall {
                id: "call_skill".to_string(),
                name: "skill".to_string(),
                arguments: serde_json::json!({"action": "load", "id": "device-management"}),
                result: Some(serde_json::json!({"guide": "Use neomind device list"})),
                round: Some(1),
            }],
        )
        .to_core();
        let t1 = crate::agent::types::AgentMessage::tool_result(
            "skill",
            "{\"guide\":\"Use neomind device list\"}",
        )
        .to_core();
        let a2 = crate::agent::types::AgentMessage::assistant_with_tools(
            "",
            vec![crate::agent::ToolCall {
                id: "call_cli".to_string(),
                name: "cli".to_string(),
                arguments: serde_json::json!({"command": "device list"}),
                result: Some(serde_json::json!({"total": 0})),
                round: Some(2),
            }],
        )
        .to_core();
        let t2 = crate::agent::types::AgentMessage::tool_result("cli", "{\"total\":0}").to_core();
        let a3 = crate::agent::types::AgentMessage::assistant("已加载技能，当前无设备。").to_core();

        drain(iface.chat_stream_with_history(u1_text, &[]).await.unwrap()).await;
        drain(
            iface
                .chat_stream_tool_followup(
                    u1_text,
                    "第 2 轮处理",
                    &[u1.clone(), a1.clone(), t1.clone()],
                    None,
                )
                .await
                .unwrap(),
        )
        .await;
        drain(
            iface
                .chat_stream_tool_followup(
                    u1_text,
                    "第 3 轮处理",
                    &[u1.clone(), a1.clone(), t1.clone(), a2.clone(), t2.clone()],
                    None,
                )
                .await
                .unwrap(),
        )
        .await;
        drain(
            iface
                .chat_stream_with_history("总结要点", &[u1, a1, t1, a2, t2, a3])
                .await
                .unwrap(),
        )
        .await;

        let captured = requests.lock().unwrap();
        assert_eq!(captured.len(), 4);
        let r1 = captured[0]["messages"].as_array().unwrap();
        let r2 = captured[1]["messages"].as_array().unwrap();
        let r3 = captured[2]["messages"].as_array().unwrap();
        let turn2 = captured[3]["messages"].as_array().unwrap();

        assert_eq!(r1.len(), 2);
        assert_eq!(r2.len(), 4);
        assert_eq!(r3.len(), 6);
        assert_eq!(turn2.len(), 8);

        for idx in 0..r1.len() {
            assert_eq!(r2[idx]["content"], r1[idx]["content"]);
        }
        for idx in 0..r2.len() {
            assert_eq!(r3[idx]["content"], r2[idx]["content"]);
            assert_eq!(r3[idx]["tool_calls"], r2[idx]["tool_calls"]);
        }
        for idx in 0..r3.len() {
            assert_eq!(turn2[idx]["content"], r3[idx]["content"]);
            assert_eq!(turn2[idx]["tool_calls"], r3[idx]["tool_calls"]);
        }
        assert_eq!(turn2[7]["content"], "总结要点");
    }
}

#[tokio::test]
async fn llamacpp_local_native_tools_strict_append_only_pins_turn_context_across_rounds() {
    struct LocalLlamaCapture {
        inner: MockLlmRuntime,
        requests: Arc<Mutex<Vec<serde_json::Value>>>,
    }

    #[async_trait::async_trait]
    impl LlmRuntime for LocalLlamaCapture {
        fn backend_id(&self) -> BackendId {
            BackendId::new("llamacpp")
        }
        fn model_name(&self) -> &str {
            "sparkx2.6-1.7b"
        }
        fn capabilities(&self) -> BackendCapabilities {
            let mut caps = self.inner.capabilities();
            caps.max_context = Some(65536);
            caps.function_calling = true;
            caps.thinking_display = true;
            caps
        }
        fn max_context_length(&self) -> usize {
            65536
        }
        async fn generate(&self, input: LlmInput) -> std::result::Result<LlmOutput, LlmError> {
            self.inner.generate(input).await
        }
        async fn generate_stream(
            &self,
            input: LlmInput,
        ) -> std::result::Result<Pin<Box<dyn Stream<Item = StreamChunk> + Send>>, LlmError>
        {
            self.requests.lock().unwrap().push(serde_json::json!({
                "messages": input.messages,
            }));
            self.inner.generate_stream(input).await
        }
    }

    let requests = Arc::new(Mutex::new(Vec::new()));
    let iface = Arc::new(LlmInterface::new(ChatConfig::default()));
    iface
        .set_llm(Arc::new(LocalLlamaCapture {
            inner: MockLlmRuntime::new(vec![
                MockResponse::text("r1"),
                MockResponse::text("r2"),
                MockResponse::text("r3_nudge"),
                MockResponse::text("r4_tool2"),
                MockResponse::text("turn2"),
                MockResponse::text("turn2_r2"),
            ]),
            requests: requests.clone(),
        }))
        .await;
    iface.set_tool_definitions(vec![tool("shell")]).await;
    // Seed Round-1 TaskState so `[Turn Context]` is present on Round 1.
    iface
        .set_task_state_prompt(Some(
            "## Active Task State\n- Goal: create device".to_string(),
        ))
        .await;

    let u1_text = "创建测试设备并运行脚本";
    let u1 = neomind_core::Message::user(u1_text);
    let a1 = crate::agent::types::AgentMessage::assistant_with_tools(
        "",
        vec![crate::agent::types::ToolCall {
            id: "call_1".to_string(),
            name: "shell".to_string(),
            arguments: serde_json::json!({"command": "neomind device list"}),
            result: Some(serde_json::json!({"devices": []})),
            round: Some(1),
        }],
    )
    .to_core();
    let t1 = crate::agent::types::AgentMessage::tool_result("shell", "{\"devices\":[]}").to_core();

    // Round 1: captures `[System, TurnContext_R1, User_R1]`
    drain(iface.chat_stream_with_history(u1_text, &[]).await.unwrap()).await;

    // Mutate TaskState mid-turn — Round 2 MUST still replay frozen TurnContext_R1
    // before User_R1 and drop the synthetic `Round 2 of processing` tail.
    iface
        .set_task_state_prompt(Some(
            "## Active Task State\n- Goal: create device\n- Done: device list".to_string(),
        ))
        .await;
    drain(
        iface
            .chat_stream_tool_followup(
                u1_text,
                "Round 2 of processing.",
                &[u1.clone(), a1.clone(), t1.clone()],
                None,
            )
            .await
            .unwrap(),
    )
    .await;

    // Round 3 (nudge, allow_append_only=false): keeps TurnContext_R1 pinned
    // before User_R1 and appends ONLY the nudge at the tail.
    drain(
        iface
            .chat_stream_tool_followup_with_choice_and_mode(
                u1_text,
                "Please execute the remaining step now.",
                &[u1.clone(), a1.clone(), t1.clone()],
                None,
                None,
                false,
            )
            .await
            .unwrap(),
    )
    .await;

    // Round 4 (2nd tool round): strict append-only extension of Round 2
    // `[System, TurnContext_R1, User_R1, Asst_1, Tool_1+anchor, Asst_2, Tool_2+anchor]`.
    let a2_tool = crate::agent::types::AgentMessage::assistant_with_tools(
        "",
        vec![crate::agent::types::ToolCall {
            id: "call_2".to_string(),
            name: "shell".to_string(),
            arguments: serde_json::json!({"command": "neomind device create --name test"}),
            result: Some(serde_json::json!({"device_id": "d1"})),
            round: Some(2),
        }],
    )
    .to_core();
    let t2_tool =
        crate::agent::types::AgentMessage::tool_result("shell", "{\"device_id\":\"d1\"}").to_core();
    drain(
        iface
            .chat_stream_tool_followup(
                u1_text,
                "Round 3 of processing.",
                &[
                    u1.clone(),
                    a1.clone(),
                    t1.clone(),
                    a2_tool.clone(),
                    t2_tool.clone(),
                ],
                None,
            )
            .await
            .unwrap(),
    )
    .await;

    // Next user turn (English): clears pinned TurnContext_R1 so Turn 2 sees updated TaskState
    // and English tool follow-up gets an English goal+language anchor.
    let a2 = crate::agent::types::AgentMessage::assistant("已完成").to_core();
    let u2_text = "Check the created device status now";
    let u2 = neomind_core::Message::user(u2_text);
    drain(
        iface
            .chat_stream_with_history(u2_text, &[u1.clone(), a1.clone(), t1.clone(), a2.clone()])
            .await
            .unwrap(),
    )
    .await;
    drain(
        iface
            .chat_stream_tool_followup(
                u2_text,
                "Round 2 of processing.",
                &[u1, a1, t1, a2, u2, a2_tool, t2_tool],
                None,
            )
            .await
            .unwrap(),
    )
    .await;

    let captured = requests.lock().unwrap();
    assert_eq!(captured.len(), 6);
    let r1 = captured[0]["messages"].as_array().unwrap();
    let r2 = captured[1]["messages"].as_array().unwrap();
    let r3 = captured[2]["messages"].as_array().unwrap();
    let r4 = captured[3]["messages"].as_array().unwrap();
    let t2 = captured[4]["messages"].as_array().unwrap();
    let t2_r2 = captured[5]["messages"].as_array().unwrap();

    // Round 1: [System, TurnContext_R1, User_R1]
    assert_eq!(r1.len(), 3);
    assert!(
        r1[1]["content"]
            .as_str()
            .unwrap()
            .contains("[Turn Context]")
    );
    assert_eq!(r1[2]["content"], u1_text);

    // Round 2: strict append-only extension [System, TurnContext_R1, User_R1, Asst_1, Tool_1+anchor]
    assert_eq!(
        r2.len(),
        5,
        "Round 2 must omit ephemeral user followup: {r2:?}"
    );
    for idx in 0..r1.len() {
        assert_eq!(
            r2[idx]["role"], r1[idx]["role"],
            "role mismatch at index {idx} between Round 1 and Round 2"
        );
        assert_eq!(
            r2[idx]["content"], r1[idx]["content"],
            "content mismatch at index {idx} between Round 1 and Round 2"
        );
        assert_eq!(
            r2[idx]["tool_calls"], r1[idx]["tool_calls"],
            "tool_calls mismatch at index {idx} between Round 1 and Round 2"
        );
    }
    let r2_tool_content = r2[4]["content"].as_str().unwrap();
    assert!(
        r2_tool_content.contains("[Tool: shell returned]")
            && r2_tool_content
                .contains("[User request (reply in Chinese): 创建测试设备并运行脚本]"),
        "Round 2 must end on tool result with immutable ZH goal anchor: {r2_tool_content:?}"
    );

    // Round 3 (nudge): strict append-only extension of Round 2 + trailing nudge
    assert_eq!(r3.len(), 6);
    for idx in 0..r2.len() {
        assert_eq!(
            r3[idx]["role"], r2[idx]["role"],
            "role mismatch at index {idx} between Round 2 and nudge Round 3"
        );
        assert_eq!(
            r3[idx]["content"], r2[idx]["content"],
            "content mismatch at index {idx} between Round 2 and nudge Round 3"
        );
        assert_eq!(
            r3[idx]["tool_calls"], r2[idx]["tool_calls"],
            "tool_calls mismatch at index {idx} between Round 2 and nudge Round 3"
        );
    }
    assert!(
        r3[5]["content"]
            .as_str()
            .unwrap()
            .contains("Please execute the remaining step now.")
    );

    // Round 4 (2nd tool round): prefix 0..5 MUST remain 100% identical to Round 2 (KV-safe!)
    // and new Tool_2 carries the same immutable ZH goal anchor.
    assert_eq!(r4.len(), 7);
    for idx in 0..r2.len() {
        assert_eq!(
            r4[idx]["role"], r2[idx]["role"],
            "role mismatch at index {idx} between Round 2 and Round 4"
        );
        assert_eq!(
            r4[idx]["content"], r2[idx]["content"],
            "content mismatch at index {idx} between Round 2 and Round 4"
        );
        assert_eq!(
            r4[idx]["tool_calls"], r2[idx]["tool_calls"],
            "tool_calls mismatch at index {idx} between Round 2 and Round 4"
        );
    }
    assert!(
        r4[6]["content"]
            .as_str()
            .unwrap()
            .contains("[User request (reply in Chinese): 创建测试设备并运行脚本]")
    );

    // Turn 2 picks up the updated TaskState (cleared pinned_turn_context),
    // and its tool follow-up gets an English goal anchor without mutating Turn 1's anchor.
    let t2_ctx = t2
        .iter()
        .find(|m| {
            m["content"]
                .as_str()
                .is_some_and(|s| s.contains("[Turn Context]"))
        })
        .expect("Turn 2 must include updated [Turn Context]");
    assert!(
        t2_ctx["content"]
            .as_str()
            .unwrap()
            .contains("Done: device list")
    );
    assert!(
        t2_r2.last().unwrap()["content"]
            .as_str()
            .unwrap()
            .contains("[User request (reply in English): Check the created device status now]")
    );
}

#[tokio::test]
async fn local_llamacpp_multimodal_append_only_preserves_turn_context_and_language_anchor() {
    struct LocalLlamaCapture {
        inner: MockLlmRuntime,
        requests: Arc<Mutex<Vec<serde_json::Value>>>,
    }

    #[async_trait::async_trait]
    impl LlmRuntime for LocalLlamaCapture {
        fn backend_id(&self) -> BackendId {
            BackendId::new("llamacpp")
        }
        fn model_name(&self) -> &str {
            "qwen-vl"
        }
        fn capabilities(&self) -> BackendCapabilities {
            let mut caps = self.inner.capabilities();
            caps.max_context = Some(65536);
            caps.function_calling = true;
            caps.multimodal = true;
            caps
        }
        fn max_context_length(&self) -> usize {
            65536
        }
        async fn generate(&self, input: LlmInput) -> std::result::Result<LlmOutput, LlmError> {
            self.inner.generate(input).await
        }
        async fn generate_stream(
            &self,
            input: LlmInput,
        ) -> std::result::Result<Pin<Box<dyn Stream<Item = StreamChunk> + Send>>, LlmError>
        {
            self.requests.lock().unwrap().push(serde_json::json!({
                "messages": input.messages,
            }));
            self.inner.generate_stream(input).await
        }
    }

    let requests = Arc::new(Mutex::new(Vec::new()));
    let iface = Arc::new(LlmInterface::new(ChatConfig::default()));
    iface
        .set_llm(Arc::new(LocalLlamaCapture {
            inner: MockLlmRuntime::new(vec![
                MockResponse::text("mm_r2"),
                MockResponse::text("short_r2"),
            ]),
            requests: requests.clone(),
        }))
        .await;
    iface
        .set_tool_definitions(vec![tool("vision"), tool("shell")])
        .await;
    iface
        .set_task_state_prompt(Some(
            "## Session Images\n- /api/images/chat-1.jpg".to_string(),
        ))
        .await;

    // Multimodal Round 2 history: User_R1 carries Text + ImageBase64, followed by tool_call + tool_result.
    let u1_mm = neomind_core::Message::new(
        neomind_core::MessageRole::User,
        neomind_core::message::Content::Parts(vec![
            neomind_core::message::ContentPart::text("框出黄色起重机"),
            neomind_core::message::ContentPart::image_base64("AAAA", "image/jpeg"),
        ]),
    );
    let a1_tc = crate::agent::types::AgentMessage::assistant_with_tools(
        "",
        vec![crate::agent::types::ToolCall {
            id: "call_mm_1".to_string(),
            name: "vision".to_string(),
            arguments: serde_json::json!({"locate": "yellow crane", "annotate": true}),
            result: Some(serde_json::json!({"annotated": true})),
            round: Some(1),
        }],
    )
    .to_core();
    let t1_res =
        crate::agent::types::AgentMessage::tool_result("vision", r#"{"annotated":true}"#).to_core();

    drain(
        iface
            .chat_stream_tool_followup(
                "框出黄色起重机",
                "Round 2 of processing.",
                &[u1_mm.clone(), a1_tc.clone(), t1_res.clone()],
                None,
            )
            .await
            .unwrap(),
    )
    .await;

    // Turn 2 in Chinese session with short ASCII reply "ok" + tool follow-up must keep Chinese anchor.
    let u2_short = neomind_core::Message::user("ok");
    let a2_tc = crate::agent::types::AgentMessage::assistant_with_tools(
        "",
        vec![crate::agent::types::ToolCall {
            id: "call_mm_2".to_string(),
            name: "shell".to_string(),
            arguments: serde_json::json!({"command": "neomind device list"}),
            result: Some(serde_json::json!({"devices": []})),
            round: Some(1),
        }],
    )
    .to_core();
    let t2_res =
        crate::agent::types::AgentMessage::tool_result("shell", r#"{"devices":[]}"#).to_core();
    drain(
        iface
            .chat_stream_tool_followup(
                "ok",
                "Round 2 of processing.",
                &[u1_mm, a1_tc, t1_res, u2_short, a2_tc, t2_res],
                None,
            )
            .await
            .unwrap(),
    )
    .await;

    let bodies = requests.lock().unwrap();
    assert_eq!(bodies.len(), 2);

    let r1_msgs = bodies[0]["messages"].as_array().unwrap();
    assert!(
        r1_msgs.iter().any(|m| {
            m["content"]
                .as_str()
                .is_some_and(|s| s.contains("[Turn Context]"))
        }),
        "multimodal Round 2 must NOT drop [Turn Context]: {r1_msgs:?}"
    );
    let r1_tool_content = r1_msgs.last().unwrap()["content"].as_str().unwrap();
    assert!(
        r1_tool_content.contains("[User request (reply in Chinese): 框出黄色起重机]"),
        "multimodal goal anchor must omit [Image: ...] suffix and stay Chinese: {r1_tool_content}"
    );
    assert!(
        !r1_tool_content.contains("[Image:"),
        "goal anchor must not leak image marker: {r1_tool_content}"
    );

    let r2_msgs = bodies[1]["messages"].as_array().unwrap();
    let r2_tool_content = r2_msgs.last().unwrap()["content"].as_str().unwrap();
    assert!(
        r2_tool_content.contains("[User request (reply in Chinese): ok]"),
        "short ASCII reply in a Chinese session must not force English: {r2_tool_content}"
    );
}

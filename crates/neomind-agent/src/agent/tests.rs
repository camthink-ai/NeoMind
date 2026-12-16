// Tests — split from the former agent/mod.rs monolith.
use super::*;

use serde_json::json;

use crate::toolkit::{Result, Tool, ToolOutput};

/// Simple mock shell tool for testing (replaces individual mock tools)
struct MockShellTool;
#[async_trait::async_trait]
impl Tool for MockShellTool {
    fn name(&self) -> &str {
        "shell"
    }
    fn description(&self) -> &str {
        "Execute CLI commands (mock for testing)"
    }
    fn parameters(&self) -> serde_json::Value {
        json!({"type": "object", "properties": {"command": {"type": "string"}}})
    }
    async fn execute(&self, _args: serde_json::Value) -> Result<ToolOutput> {
        let data = json!({"devices": [{"id": "mock_device_1", "name": "模拟设备"}], "count": 1});
        Ok(ToolOutput::success(data))
    }
}

/// Simple mock list_rules tool for testing
struct MockListRulesTool;
#[async_trait::async_trait]
impl Tool for MockListRulesTool {
    fn name(&self) -> &str {
        "list_rules"
    }
    fn description(&self) -> &str {
        "List all rules (mock for testing)"
    }
    fn parameters(&self) -> serde_json::Value {
        json!({})
    }
    async fn execute(&self, _args: serde_json::Value) -> Result<ToolOutput> {
        let data = json!({"rules": [{"id": "mock_rule_1", "name": "Mock Rule"}]});
        Ok(ToolOutput::success(data))
    }
}

/// Create a test agent with mock tools registered
fn create_test_agent_with_mocks(session_id: String) -> Agent {
    use crate::toolkit::ToolRegistryBuilder;

    let mut registry = ToolRegistryBuilder::new().build();

    // Register mock tools
    registry.register(std::sync::Arc::new(MockShellTool));
    registry.register(std::sync::Arc::new(MockListRulesTool));

    // Add default agent tools
    use crate::tools::{AskUserTool, ClarifyIntentTool, ConfirmActionTool};

    let ask_user_tool = AskUserTool::new();
    registry.register(std::sync::Arc::new(ask_user_tool));

    let confirm_tool = ConfirmActionTool::new();
    registry.register(std::sync::Arc::new(confirm_tool));

    let clarify_tool = ClarifyIntentTool::new();
    registry.register(std::sync::Arc::new(clarify_tool));

    Agent::with_tools(
        AgentConfig::default(),
        session_id,
        std::sync::Arc::new(registry),
    )
}

#[tokio::test]
async fn test_agent_creation() {
    let agent = Agent::with_session("test_session".to_string());
    assert_eq!(agent.session_id(), "test_session");

    let state = agent.state().await;
    assert_eq!(state.id, "test_session");
}

#[tokio::test]
async fn allowed_tools_filters_definitions_but_keeps_interaction_tools() {
    // A per-session allowlist trims domain tools from BOTH the
    // function-calling schema and the text quick-reference prompt, while
    // the user-interaction tools always survive (they are UX, not domain
    // capability).
    use crate::toolkit::ToolRegistryBuilder;
    let mut registry = ToolRegistryBuilder::new().build();
    registry.register(std::sync::Arc::new(MockShellTool));
    registry.register(std::sync::Arc::new(MockListRulesTool));
    use crate::tools::{AskUserTool, ClarifyIntentTool, ConfirmActionTool};
    registry.register(std::sync::Arc::new(AskUserTool::new()));
    registry.register(std::sync::Arc::new(ConfirmActionTool::new()));
    registry.register(std::sync::Arc::new(ClarifyIntentTool::new()));

    let config = AgentConfig {
        allowed_tools: vec!["shell".to_string()],
        ..Default::default()
    };
    let agent = Agent::with_tools(
        config,
        "allowlist-test".to_string(),
        std::sync::Arc::new(registry),
    );
    agent.update_tool_definitions().await;

    let defs = agent.llm_interface().get_tool_definitions().await;
    let names: Vec<&str> = defs.iter().map(|d| d.name.as_str()).collect();
    assert!(names.contains(&"shell"), "allowlisted tool must be kept");
    for ux in ["ask_user", "confirm_action", "clarify_intent"] {
        assert!(
            names.contains(&ux),
            "interaction tool {ux} must survive allowlisting"
        );
    }
    assert!(
        !names.contains(&"list_rules"),
        "out-of-profile tool must be filtered"
    );

    // Name-only tool index stays in sync with the schema (no full descriptions).
    let prompt = agent.generate_dynamic_system_prompt().await;
    assert!(
        prompt.contains("shell"),
        "allowlisted name must appear: {prompt}"
    );
    assert!(
        !prompt.contains("list_rules"),
        "out-of-profile name must not appear: {prompt}"
    );
    assert!(
        !prompt.contains("## Available Tools (Quick Reference)"),
        "legacy full tool-description dump must stay gone"
    );
}

#[tokio::test]
async fn enable_tools_false_drops_tools_and_keeps_session_prompt() {
    use crate::toolkit::ToolRegistryBuilder;
    let mut registry = ToolRegistryBuilder::new().build();
    registry.register(std::sync::Arc::new(MockShellTool));
    use crate::tools::{AskUserTool, ClarifyIntentTool, ConfirmActionTool};
    registry.register(std::sync::Arc::new(AskUserTool::new()));
    registry.register(std::sync::Arc::new(ConfirmActionTool::new()));
    registry.register(std::sync::Arc::new(ClarifyIntentTool::new()));

    let config = AgentConfig {
        enable_tools: false,
        system_prompt: "VLM_ONLY_PROMPT".to_string(),
        allowed_tools: vec!["__none__".to_string()],
        ..Default::default()
    };
    let agent = Agent::with_tools(
        config,
        "vlm-session".to_string(),
        std::sync::Arc::new(registry),
    );
    agent.update_tool_definitions().await;

    assert!(
        agent
            .llm_interface()
            .get_tool_definitions()
            .await
            .is_empty(),
        "enable_tools=false must publish an empty tool schema"
    );
    let prompt = agent.llm_interface().get_system_prompt().await;
    assert_eq!(prompt, "VLM_ONLY_PROMPT");
    assert!(
        !prompt.contains("Available Tools"),
        "tool catalog must not be appended to a vision session prompt"
    );
}

#[tokio::test]
async fn dynamic_prompt_contains_capability_index() {
    let agent = Agent::with_session("test_capability".to_string());
    let prompt = agent.generate_dynamic_system_prompt().await;
    assert!(
        prompt.contains("## System Capability Index"),
        "capability index missing from dynamic prompt"
    );
    assert!(
        prompt.contains("### CLI Commands"),
        "cli tree missing from dynamic prompt"
    );
}

#[tokio::test]
async fn test_agent_history() {
    let agent = Agent::with_session("test_session".to_string());

    // Initially empty
    assert!(agent.history().await.is_empty());

    // Clear should work
    agent.clear_history().await;
    assert!(agent.history().await.is_empty());
}

#[tokio::test]
async fn test_process_fallback() {
    let agent = create_test_agent_with_mocks("test_session".to_string());
    let response = agent.process("列出所有设备").await.unwrap();

    assert!(response.message.content.contains("设备"));
    assert!(response.tools_used.contains(&"shell".to_string()));
}

#[tokio::test]
async fn test_process_list_rules() {
    let agent = create_test_agent_with_mocks("test_session".to_string());
    let response = agent.process("列出规则").await.unwrap();

    assert!(response.message.content.contains("规则"));
    assert!(response.tools_used.contains(&"shell".to_string()));
}

#[tokio::test]
async fn test_process_query_data() {
    let agent = create_test_agent_with_mocks("test_session".to_string());
    let response = agent.process("查询温度数据").await.unwrap();

    assert!(response.message.content.contains("数据"));
    assert!(response.tools_used.contains(&"shell".to_string()));
}

#[tokio::test]
async fn test_process_default() {
    let agent = Agent::with_session("test_session".to_string());
    let response = agent.process("你好").await.unwrap();

    // Should get a helpful response
    assert!(!response.message.content.is_empty());
}

#[tokio::test]
async fn test_history_persistence() {
    let agent = Agent::with_session("test_session".to_string());

    // Send a message
    agent.process("列出设备").await.unwrap();

    // Check history
    let history = agent.history().await;
    assert!(history.len() >= 2); // user + assistant
}

#[test]
fn build_and_record_background_results_persists_assistant_and_tool_messages() {
    use crate::toolkit::shell::CompletedTaskNotification;

    let mut state = AgentInternalState::new("bg-mem-test".to_string());
    let completed = vec![CompletedTaskNotification {
        id: "t1".to_string(),
        session_id: "bg-mem-test".to_string(),
        command: "python3 tmp/scan.py".to_string(),
        status: "completed".to_string(),
        exit_code: Some(0),
        started_at_ms: 1_700_000_000_000,
        elapsed_ms: 26200,
        stdout: "192.168.93.14 -> 80 OPEN".to_string(),
        stderr: String::new(),
        dropped_bytes: 0,
    }];

    let recorded = crate::agent::process::build_and_record_background_results(
        &mut state, &completed, 2, 32768,
    );
    let (events, ids) = (recorded.events, recorded.task_ids);
    assert_eq!(ids, vec!["t1"]);
    assert!(!recorded.any_failed);
    assert_eq!(events.len(), 2);
    assert!(matches!(
        &events[0],
        AgentEvent::ToolCallStart {
            tool,
            call_id: Some(cid),
            round: Some(2),
            ..
        } if tool == "task" && cid == "bg_t1_1700000000000"
    ));
    assert!(matches!(
        &events[1],
        AgentEvent::ToolCallEnd {
            tool,
            call_id: Some(cid),
            success: true,
            duration_ms: Some(26200),
            ..
        } if tool == "task" && cid == "bg_t1_1700000000000"
    ));

    // Persisted memory must contain assistant_with_tools + matching tool_result message.
    assert_eq!(state.memory.len(), 2);
    assert_eq!(state.memory[0].role, "assistant");
    let tcs = state.memory[0]
        .tool_calls
        .as_ref()
        .expect("tool_calls present");
    assert_eq!(tcs.len(), 1);
    assert_eq!(tcs[0].name, "task");
    assert_eq!(tcs[0].id, "bg_t1_1700000000000");
    assert_eq!(tcs[0].round, Some(2));
    assert_eq!(
        tcs[0].arguments,
        serde_json::json!({ "action": "status", "task_id": "t1" })
    );

    assert_eq!(state.memory[1].role, "tool");
    assert_eq!(state.memory[1].tool_call_name.as_deref(), Some("task"));
    assert!(
        state.memory[1].content.contains("192.168.93.14 -> 80 OPEN"),
        "persisted tool result must preserve background stdout: {}",
        state.memory[1].content
    );

    // Stopped-by-user notification must include note and NOT set any_failed=true.
    let mut stop_state = AgentInternalState::new("bg-stop-test".to_string());
    let stopped = vec![CompletedTaskNotification {
        id: "t2".to_string(),
        session_id: "bg-stop-test".to_string(),
        command: "sleep 60".to_string(),
        status: "stopped".to_string(),
        exit_code: None,
        started_at_ms: 1_700_000_001_000,
        elapsed_ms: 3500,
        stdout: String::new(),
        stderr: String::new(),
        dropped_bytes: 0,
    }];
    let stop_rec = crate::agent::process::build_and_record_background_results(
        &mut stop_state,
        &stopped,
        1,
        32768,
    );
    assert!(!stop_rec.any_failed);
    assert!(
        stop_state.memory[1]
            .content
            .contains("Stopped manually by user")
    );
    assert!(matches!(
        &stop_rec.events[1],
        AgentEvent::ToolCallEnd { success: true, .. }
    ));
}

#[test]
fn build_and_record_background_results_spills_oversized_output_and_bounds_ws_event() {
    use crate::toolkit::shell::CompletedTaskNotification;

    let mut huge_stdout = String::new();
    for i in 1..=800 {
        if i == 400 {
            huge_stdout.push_str("BG_AUTO_CONT_NEEDLE_91 status=critical\n");
        } else {
            huge_stdout.push_str(&format!(
                "2026-12-16T00:00:00Z INFO worker row={i:04} payload=nominal_sensor_batch_record\n"
            ));
        }
    }
    assert!(huge_stdout.len() > 50_000);

    let mut state = AgentInternalState::new("bg-spill-test".to_string());
    let completed = vec![CompletedTaskNotification {
        id: "t3".to_string(),
        session_id: "bg-spill-test".to_string(),
        command: "python3 /tmp/audit.py".to_string(),
        status: "completed".to_string(),
        exit_code: Some(0),
        started_at_ms: 1_700_000_002_000,
        elapsed_ms: 8100,
        stdout: huge_stdout,
        stderr: String::new(),
        dropped_bytes: 0,
    }];

    let recorded = crate::agent::process::build_and_record_background_results(
        &mut state, &completed, 1, 32768,
    );
    assert_eq!(recorded.events.len(), 2);
    let ws_result = match &recorded.events[1] {
        AgentEvent::ToolCallEnd { result, .. } => result.clone(),
        other => panic!("expected ToolCallEnd, got {other:?}"),
    };
    assert!(
        ws_result.len() < 16_000,
        "WS ToolCallEnd event must be bounded by spill_truncated_output, got {} bytes",
        ws_result.len()
    );
    let parsed_ws: serde_json::Value = serde_json::from_str(&ws_result).unwrap();
    let spill_path = parsed_ws["full_output_path"]
        .as_str()
        .expect("full_output_path must be present on oversized bg notification");
    let saved = std::fs::read_to_string(spill_path).unwrap();
    assert!(saved.contains("BG_AUTO_CONT_NEEDLE_91"));

    let tcs = state.memory[0].tool_calls.as_ref().unwrap();
    let stored_res = tcs[0].result.as_ref().unwrap();
    assert_eq!(stored_res["full_output_path"].as_str(), Some(spill_path));
    assert!(state.memory[1].content.contains(spill_path));

    let _ = std::fs::remove_file(spill_path);
}

#[cfg(unix)]
#[tokio::test]
async fn shell_and_task_schemas_stay_static_across_handoff_for_all_backends() {
    use crate::toolkit::shell::{
        AdoptOutcome, SessionTaskManager, ShellConfig, ShellTool,
        tasks::{ByteRing, STDERR_RING_BYTES, STDOUT_RING_BYTES},
    };
    use crate::toolkit::{TaskTool, ToolRegistryBuilder};
    use neomind_core::llm::backend::{
        BackendCapabilities, BackendId, LlmError, LlmInput, LlmOutput, LlmRuntime, StreamChunk,
    };
    use std::sync::{Arc, Mutex};
    use std::time::{Duration, Instant};

    struct Rknn3MockRuntime {
        is_rknn3: bool,
    }

    #[async_trait::async_trait]
    impl LlmRuntime for Rknn3MockRuntime {
        fn backend_id(&self) -> BackendId {
            BackendId::new("llamacpp")
        }
        fn model_name(&self) -> &str {
            if self.is_rknn3 {
                "qwen3-rknn3"
            } else {
                "qwen3-gguf"
            }
        }
        fn is_rknn3(&self) -> bool {
            self.is_rknn3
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
        async fn generate(&self, _input: LlmInput) -> std::result::Result<LlmOutput, LlmError> {
            Ok(LlmOutput {
                text: "ok".to_string(),
                finish_reason: neomind_core::llm::backend::FinishReason::Stop,
                usage: None,
                thinking: None,
                tool_calls: None,
            })
        }
        async fn generate_stream(
            &self,
            _input: LlmInput,
        ) -> std::result::Result<Pin<Box<dyn Stream<Item = StreamChunk> + Send>>, LlmError>
        {
            Ok(Box::pin(futures::stream::empty()))
        }
    }

    let tm = Arc::new(SessionTaskManager::with_timeouts(
        Duration::from_millis(200),
        Duration::from_secs(10),
    ));
    let base_shell = ShellTool::new(ShellConfig {
        enabled: true,
        timeout_secs: 5,
        max_output_chars: 10000,
    });
    base_shell.set_task_manager(Arc::clone(&tm));
    let base_task = TaskTool::with_max_output_chars(10000);
    base_task.set_task_manager(Arc::clone(&tm));

    let mut registry = ToolRegistryBuilder::new().build();
    registry.register(Arc::new(base_shell));
    registry.register(Arc::new(base_task));
    let registry = Arc::new(registry);

    let rknn_agent = Agent::with_tools(
        AgentConfig::default(),
        "rknn-sess".to_string(),
        Arc::clone(&registry),
    );
    rknn_agent
        .set_custom_llm(Arc::new(Rknn3MockRuntime { is_rknn3: true }))
        .await;

    let std_agent = Agent::with_tools(
        AgentConfig::default(),
        "std-sess".to_string(),
        Arc::clone(&registry),
    );
    std_agent
        .set_custom_llm(Arc::new(Rknn3MockRuntime { is_rknn3: false }))
        .await;

    let rknn_before = rknn_agent.llm_interface().get_tool_definitions().await;
    let std_before = std_agent.llm_interface().get_tool_definitions().await;

    // Adopt one running task into each session.
    for sid in ["rknn-sess", "std-sess"] {
        let mut cmd = tokio::process::Command::new("/bin/sh");
        cmd.arg("-c").arg("sleep 5");
        cmd.stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped());
        cmd.process_group(0);
        let child = cmd.spawn().unwrap();
        let out_ring = Arc::new(Mutex::new(ByteRing::new(STDOUT_RING_BYTES)));
        let err_ring = Arc::new(Mutex::new(ByteRing::new(STDERR_RING_BYTES)));
        match tm.adopt_running_process(
            sid,
            "sleep 5".to_string(),
            child,
            out_ring,
            err_ring,
            None,
            None,
            Instant::now(),
            0,
            Duration::from_secs(5),
        ) {
            AdoptOutcome::Adopted(_) => {}
            _ => panic!("expected adoption"),
        }
    }

    rknn_agent.update_tool_definitions().await;
    let rknn_after = rknn_agent.llm_interface().get_tool_definitions().await;
    assert_eq!(
        serde_json::to_string(&rknn_before).unwrap(),
        serde_json::to_string(&rknn_after).unwrap()
    );
    let rknn_shell = rknn_after.iter().find(|d| d.name == "shell").unwrap();
    assert_eq!(
        rknn_shell.parameters["properties"]
            .as_object()
            .unwrap()
            .len(),
        5
    );
    assert!(rknn_shell.parameters["properties"].get("task_id").is_none());
    let rknn_task = rknn_after.iter().find(|d| d.name == "task").unwrap();
    assert_eq!(
        rknn_task.parameters["properties"]
            .as_object()
            .unwrap()
            .len(),
        4
    );

    std_agent.update_tool_definitions().await;
    let std_after = std_agent.llm_interface().get_tool_definitions().await;
    assert_eq!(
        serde_json::to_string(&std_before).unwrap(),
        serde_json::to_string(&std_after).unwrap()
    );
    let std_shell = std_after.iter().find(|d| d.name == "shell").unwrap();
    assert_eq!(
        std_shell.parameters["properties"]
            .as_object()
            .unwrap()
            .len(),
        5
    );
    assert!(std_shell.parameters["properties"].get("task_id").is_none());
    let std_task = std_after.iter().find(|d| d.name == "task").unwrap();
    assert_eq!(
        std_task.parameters["properties"].as_object().unwrap().len(),
        4
    );

    tm.stop_all_for_session("rknn-sess").await;
    tm.stop_all_for_session("std-sess").await;
}

#[cfg(unix)]
mod harness_timer_regression_tests {
    use super::*;
    use crate::toolkit::shell::{SessionTaskManager, ShellConfig, ShellTool};
    use crate::toolkit::{FileWriteTool, ToolRegistryBuilder};
    use futures::StreamExt;
    use neomind_core::llm::backend::{
        BackendCapabilities, BackendId, LlmError, LlmInput, LlmOutput, LlmRuntime, StreamChunk,
    };
    use std::collections::VecDeque;
    use std::pin::Pin;
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    struct ScriptedStep {
        delay_ms: u64,
        content: String,
    }

    struct ScriptedDelayLlm {
        steps: Arc<Mutex<VecDeque<ScriptedStep>>>,
    }

    impl ScriptedDelayLlm {
        fn new(steps: Vec<(u64, String)>) -> Self {
            Self {
                steps: Arc::new(Mutex::new(
                    steps
                        .into_iter()
                        .map(|(delay_ms, content)| ScriptedStep { delay_ms, content })
                        .collect(),
                )),
            }
        }
    }

    #[async_trait::async_trait]
    impl LlmRuntime for ScriptedDelayLlm {
        fn backend_id(&self) -> BackendId {
            BackendId::new("llamacpp")
        }
        fn model_name(&self) -> &str {
            "scripted-test"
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
        async fn generate(&self, _input: LlmInput) -> std::result::Result<LlmOutput, LlmError> {
            let step = self
                .steps
                .lock()
                .unwrap()
                .pop_front()
                .unwrap_or(ScriptedStep {
                    delay_ms: 0,
                    content: "done".to_string(),
                });
            if step.delay_ms > 0 {
                tokio::time::sleep(Duration::from_millis(step.delay_ms)).await;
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
            _input: LlmInput,
        ) -> std::result::Result<Pin<Box<dyn futures::Stream<Item = StreamChunk> + Send>>, LlmError>
        {
            let step = self
                .steps
                .lock()
                .unwrap()
                .pop_front()
                .unwrap_or(ScriptedStep {
                    delay_ms: 0,
                    content: "done".to_string(),
                });
            let stream = async_stream::stream! {
                if step.delay_ms > 0 {
                    tokio::time::sleep(Duration::from_millis(step.delay_ms)).await;
                }
                yield Ok((step.content, false));
            };
            Ok(Box::pin(stream))
        }
    }

    fn build_harness_agent(
        session_id: &str,
        data_dir: std::path::PathBuf,
        tm: Arc<SessionTaskManager>,
        steps: Vec<(u64, String)>,
    ) -> Agent {
        let base_shell = ShellTool::new(ShellConfig {
            enabled: true,
            timeout_secs: 10,
            max_output_chars: 10000,
        });
        base_shell.set_task_manager(tm);

        let mut registry = ToolRegistryBuilder::new().build();
        registry.register(Arc::new(base_shell));
        registry.register(Arc::new(FileWriteTool::new(data_dir)));

        let agent = Agent::with_tools(
            AgentConfig::default(),
            session_id.to_string(),
            Arc::new(registry),
        );
        agent.set_host_tools_enabled(true);
        futures::executor::block_on(async {
            agent
                .set_custom_llm(Arc::new(ScriptedDelayLlm::new(steps)))
                .await;
            agent.update_tool_definitions().await;
        });
        agent
    }

    #[tokio::test]
    async fn scenario_a_timer_replay_blocks_task_id_misuse_and_running_duplicates() {
        let dir = tempfile::tempdir().unwrap();
        let tm = Arc::new(SessionTaskManager::with_timeouts(
            Duration::from_millis(150),
            Duration::from_secs(5),
        ));
        let cmd = "sh -c 'sleep 0.5; echo TIMER_DONE'";
        let round1 = serde_json::json!([
            { "name": "shell", "arguments": { "command": cmd, "timeout": 5 } }
        ])
        .to_string();
        let round2 = serde_json::json!([
            { "name": "shell", "arguments": { "command": "task_id" } },
            { "name": "shell", "arguments": { "command": "task_id" } },
            { "name": "shell", "arguments": { "command": cmd, "timeout": 5 } }
        ])
        .to_string();
        let agent = build_harness_agent(
            "react-scenario-a",
            dir.path().to_path_buf(),
            Arc::clone(&tm),
            vec![
                (0, round1),
                (0, round2),
                (0, "已转入后台运行。".to_string()),
            ],
        );

        let mut stream = agent
            .process_stream_events_with_safeguards(
                "运行计时器",
                None,
                None,
                crate::agent::StreamSafeguards::default(),
                None,
                None,
            )
            .await
            .expect("turn 1 starts");

        let mut tool_ends = Vec::new();
        while let Some(ev) = stream.next().await {
            if let AgentEvent::ToolCallEnd {
                tool,
                result,
                success,
                round,
                ..
            } = ev
            {
                tool_ends.push((round, tool, success, result));
            }
        }

        // Neither `command: "task_id"` call hit zsh (exit_code=127) or Concurrent lease!
        let round2_ends: Vec<_> = tool_ends.iter().filter(|(r, ..)| *r == Some(2)).collect();
        assert_eq!(round2_ends.len(), 3, "got {round2_ends:?}");
        for (_, _, success, result) in &round2_ends[..2] {
            assert!(!*success);
            assert!(!result.contains("127"));
            assert!(!result.contains("already Running — wait"));
            assert!(result.contains("Active background tasks: t1"));
        }
        // Duplicate running command short-circuited without spawning t2.
        let (.., dup_ok, dup_res) = &round2_ends[2];
        assert!(*dup_ok);
        assert!(
            dup_res.contains("\"already_running\":true"),
            "got {dup_res}"
        );
        assert!(dup_res.contains("\"task_id\":\"t1\""), "got {dup_res}");
        assert_eq!(tm.list_running("react-scenario-a").len(), 1);

        // Wait for t1 to complete naturally and verify output drains cleanly.
        let deadline = std::time::Instant::now() + Duration::from_secs(3);
        while !tm.has_unconsumed_completions("react-scenario-a")
            && std::time::Instant::now() < deadline
        {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let completions = tm.drain_completions_for_user_turn("react-scenario-a");
        assert_eq!(completions.len(), 1);
        assert!(completions[0].stdout.contains("TIMER_DONE"));
        tm.stop_all_for_session("react-scenario-a").await;
    }

    #[tokio::test]
    async fn scenario_b_completed_during_long_thinking_is_consumed_immediately() {
        let dir = tempfile::tempdir().unwrap();
        let tm = Arc::new(SessionTaskManager::with_timeouts(
            Duration::from_millis(120),
            Duration::from_secs(5),
        ));
        let cmd = "sh -c 'sleep 0.25; echo BG_INSTANT_RESULT'";
        let round1 = serde_json::json!([
            { "name": "shell", "arguments": { "command": cmd, "timeout": 5 } }
        ])
        .to_string();
        let round2 = serde_json::json!([
            { "name": "shell", "arguments": { "command": cmd, "timeout": 5 } }
        ])
        .to_string();
        // Round 2 sleeps 550ms ("long thinking") so t1 finishes before Round 2 emits the duplicate call.
        let agent = build_harness_agent(
            "react-scenario-b",
            dir.path().to_path_buf(),
            Arc::clone(&tm),
            vec![
                (0, round1),
                (550, round2),
                (0, "完成：BG_INSTANT_RESULT".to_string()),
            ],
        );

        let mut stream = agent
            .process_stream_events_with_safeguards(
                "运行任务",
                None,
                None,
                crate::agent::StreamSafeguards::default(),
                None,
                None,
            )
            .await
            .expect("turn starts");

        let mut round2_results = Vec::new();
        while let Some(ev) = stream.next().await {
            if let AgentEvent::ToolCallEnd {
                result,
                success,
                round,
                ..
            } = ev
                && round == Some(2)
            {
                round2_results.push((success, result));
            }
        }

        assert_eq!(
            round2_results.len(),
            1,
            "expected 1 reused completion in round 2"
        );
        assert!(round2_results[0].0);
        assert!(
            round2_results[0]
                .1
                .contains("\"reused_completed_task\":true")
        );
        assert!(round2_results[0].1.contains("BG_INSTANT_RESULT"));
        assert!(!tm.has_unconsumed_completions("react-scenario-b"));
        tm.stop_all_for_session("react-scenario-b").await;
    }

    #[tokio::test]
    async fn scenario_c_workspace_write_invalidates_completed_task_reuse() {
        let dir = tempfile::tempdir().unwrap();
        let script_path = dir.path().join("ver.sh");
        std::fs::write(&script_path, "#!/bin/sh\nsleep 0.25\necho SCRIPT_V1\n").unwrap();

        let tm = Arc::new(SessionTaskManager::with_timeouts(
            Duration::from_millis(120),
            Duration::from_secs(5),
        ));
        let cmd = format!("sh '{}'", script_path.display());
        let round1 = serde_json::json!([
            { "name": "shell", "arguments": { "command": cmd, "timeout": 5 } }
        ])
        .to_string();
        let round2 = serde_json::json!([
            {
                "name": "file_write",
                "arguments": {
                    "path": script_path.to_string_lossy(),
                    "content": "#!/bin/sh\necho SCRIPT_V2\n"
                }
            }
        ])
        .to_string();
        let round3 = serde_json::json!([
            { "name": "shell", "arguments": { "command": cmd, "timeout": 5 } }
        ])
        .to_string();
        let agent = build_harness_agent(
            "react-scenario-c",
            dir.path().to_path_buf(),
            Arc::clone(&tm),
            vec![
                (0, round1),
                (450, round2),
                (0, round3),
                (0, "已更新并重新执行。".to_string()),
            ],
        );

        let mut stream = agent
            .process_stream_events_with_safeguards(
                "运行并修改脚本",
                None,
                None,
                crate::agent::StreamSafeguards::default(),
                None,
                None,
            )
            .await
            .expect("turn starts");

        let mut round3_results = Vec::new();
        while let Some(ev) = stream.next().await {
            if let AgentEvent::ToolCallEnd {
                tool,
                result,
                round,
                call_id,
                ..
            } = ev
                && round == Some(3)
                && !call_id.as_deref().unwrap_or("").starts_with("bg_")
            {
                round3_results.push((tool, result));
            }
        }

        assert_eq!(round3_results.len(), 1, "got {round3_results:?}");
        assert!(
            round3_results[0].1.contains("SCRIPT_V2"),
            "after file_write, identical shell command must re-run and see SCRIPT_V2, got {}",
            round3_results[0].1
        );
        assert!(
            !round3_results[0]
                .1
                .contains("\"reused_completed_task\":true")
        );
        tm.stop_all_for_session("react-scenario-c").await;
    }
}

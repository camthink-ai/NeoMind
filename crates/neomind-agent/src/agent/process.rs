//! `process` — unified streaming entrypoints and response collection.

use super::*;

use std::pin::Pin;

use futures::{Stream, StreamExt};

use crate::error::NeoMindError;
use crate::error::Result;

/// Build an honest assistant message when no LLM backend is configured or streaming fails.
fn llm_unavailable_response(user_message: &str, err: Option<&str>) -> AgentMessage {
    let zh = neomind_llm_loop::narration_guard::text_prefers_chinese(user_message);
    let msg = match (zh, err) {
        (true, Some(e)) => format!("当前无法调用语言模型完成处理（{}）。请检查 LLM 后端配置或连接状态后重试。", e),
        (true, None) => "当前尚未配置或未连接可用的语言模型后端，无法执行请求。请先在设置中配置并激活 LLM 后端。".to_string(),
        (false, Some(e)) => format!("Unable to complete the request because the LLM backend failed ({e}). Please check the LLM backend connection and retry."),
        (false, None) => "No LLM backend is configured or ready to handle this request. Please configure and activate an LLM backend in Settings first.".to_string(),
    };
    AgentMessage::assistant(msg)
}

/// Build a single-turn fallback `AgentEvent` stream when the LLM backend is unavailable.
fn fallback_event_stream(
    content: Arc<str>,
    tools_used: Vec<String>,
) -> Pin<Box<dyn Stream<Item = AgentEvent> + Send>> {
    let content = content.to_string();
    Box::pin(async_stream::stream! {
        for tool in tools_used {
            yield AgentEvent::tool_call_start(tool.clone(), serde_json::Value::Null);
            yield AgentEvent::tool_call_end(tool, "", true);
        }
        yield AgentEvent::content(content);
        yield AgentEvent::end();
    })
}

/// Drain an `AgentEvent` stream into a complete [`AgentResponse`].
async fn collect_stream_to_response(
    mut stream: Pin<Box<dyn Stream<Item = AgentEvent> + Send>>,
    start: std::time::Instant,
    internal_state: &Arc<tokio::sync::RwLock<AgentInternalState>>,
) -> Result<AgentResponse> {
    let mut content = String::new();
    let mut tools_used: Vec<String> = Vec::new();
    let mut stream_error: Option<String> = None;

    while let Some(event) = stream.next().await {
        match event {
            AgentEvent::Content { content: chunk } => {
                content.push_str(&chunk);
            }
            AgentEvent::TransientIntermediateEnd => {
                content.clear();
            }
            AgentEvent::ToolCallStart { tool, .. } => {
                if !tools_used.contains(&tool) {
                    tools_used.push(tool);
                }
            }
            AgentEvent::Error { message } => {
                stream_error = Some(message);
            }
            _ => {}
        }
    }

    if let Some(err) = stream_error
        && content.is_empty()
    {
        return Err(NeoMindError::Llm(err));
    }

    // Prefer the persisted assistant message from the current turn (populated by
    // stream_core) so tool_calls, thinking, and sanitized content match history.
    let (message, tool_calls) = {
        let state = internal_state.read().await;
        let mut collected_calls = Vec::new();
        let mut last_assistant: Option<AgentMessage> = None;
        for msg in state.memory.iter().rev() {
            if msg.role == "user" {
                break;
            }
            if msg.role == "assistant" {
                if let Some(calls) = &msg.tool_calls {
                    for tc in calls {
                        if !tools_used.contains(&tc.name) {
                            tools_used.push(tc.name.clone());
                        }
                    }
                    collected_calls.extend(calls.iter().cloned());
                }
                if last_assistant.is_none() {
                    last_assistant = Some(msg.clone());
                }
            }
        }
        let message = match last_assistant {
            Some(mut msg) => {
                if msg.content.is_empty() && !content.is_empty() {
                    msg.content = content.into();
                }
                msg
            }
            None => AgentMessage::assistant(content),
        };
        (message, collected_calls)
    };

    Ok(AgentResponse {
        message,
        tool_calls,
        memory_context_used: true,
        tools_used,
        processing_time_ms: start.elapsed().as_millis() as u64,
    })
}

impl Agent {
    /// Process a user message via the unified streaming pipeline and collect
    /// the complete [`AgentResponse`].
    pub async fn process(&self, user_message: &str) -> Result<AgentResponse> {
        tracing::debug!(message = %user_message, "Agent::process starting");
        let start = std::time::Instant::now();
        let _lock = self.process_lock.lock().await;
        let stream = self.process_stream_events(user_message, None, None).await?;
        collect_stream_to_response(stream, start, &self.internal_state).await
    }

    /// Process a multimodal message with images via the unified streaming
    /// pipeline and collect the complete [`AgentResponse`].
    pub async fn process_multimodal(
        &self,
        user_message: &str,
        images: Vec<String>,
    ) -> Result<AgentResponse> {
        tracing::debug!(
            message = %user_message,
            image_count = images.len(),
            "Agent::process_multimodal starting"
        );
        let start = std::time::Instant::now();
        let _lock = self.process_lock.lock().await;
        let stream = self
            .process_multimodal_stream_events_inner(
                user_message,
                images,
                StreamSafeguards::default(),
                None,
                None,
            )
            .await?;
        collect_stream_to_response(stream, start, &self.internal_state).await
    }
}
impl Agent {
    /// Process a multimodal user message (text + images) with streaming response (returns AgentEvent stream).
    pub async fn process_multimodal_stream_events(
        &self,
        user_message: &str,
        images: Vec<String>, // Base64 data URLs
    ) -> Result<Pin<Box<dyn Stream<Item = AgentEvent> + Send>>> {
        self.process_multimodal_stream_events_with_safeguards(
            user_message,
            images,
            StreamSafeguards::default(),
            None,
            None,
        )
        .await
    }
}
impl Agent {
    /// Process a multimodal user message with streaming response and custom safeguards.
    ///
    /// `authorize_new_operation` / `content_nodes` travel with this message into
    /// atomic accept (no shared pending hops).
    pub async fn process_multimodal_stream_events_with_safeguards(
        &self,
        user_message: &str,
        images: Vec<String>, // Base64 data URLs
        safeguards: StreamSafeguards,
        authorize_new_operation: Option<crate::agent::task_continuity::AuthorizeNewOpSubmit>,
        content_nodes: Option<(Vec<serde_json::Value>, u32)>,
    ) -> Result<Pin<Box<dyn Stream<Item = AgentEvent> + Send>>> {
        let _lock = self.process_lock.lock().await;
        self.process_multimodal_stream_events_inner(
            user_message,
            images,
            safeguards,
            authorize_new_operation,
            content_nodes,
        )
        .await
    }

    async fn process_multimodal_stream_events_inner(
        &self,
        user_message: &str,
        images: Vec<String>, // Base64 data URLs
        safeguards: StreamSafeguards,
        authorize_new_operation: Option<crate::agent::task_continuity::AuthorizeNewOpSubmit>,
        content_nodes: Option<(Vec<serde_json::Value>, u32)>,
    ) -> Result<Pin<Box<dyn Stream<Item = AgentEvent> + Send>>> {
        tracing::debug!(
            message = %user_message,
            image_count = images.len(),
            "Agent::process_multimodal_stream_events starting"
        );

        // Drain completed background shell tasks into memory BEFORE
        // `stream_multimodal` calls `accept_user_message` so history keeps
        // `[assistant+tools -> tool -> user(image)]` ordering.
        let completed_bg = self
            .tools
            .get("shell")
            .and_then(|t| {
                t.try_as_any()
                    .and_then(|a| a.downcast_ref::<crate::toolkit::shell::ShellTool>())
                    .map(|s| s.drain_completed_background_tasks())
            })
            .unwrap_or_default();
        if !completed_bg.is_empty() {
            let max_context = self.llm_interface.max_context_length().await;
            let mut state = self.internal_state.write().await;
            let _ = build_and_record_background_results(&mut state, &completed_bg, 1, max_context);
        }

        // Tool schemas (`shell` + `task`) are static.

        // Check if LLM is configured (required for multimodal)
        if !self.llm_interface.is_ready().await {
            let message = llm_unavailable_response(user_message, None);
            self.internal_state
                .write()
                .await
                .push_message(message.clone());

            return Ok(fallback_event_stream(message.content, Vec::new()));
        }

        match process_multimodal_stream_events_with_safeguards(
            self.llm_interface.clone(),
            self.internal_state.clone(),
            self.tools.clone(),
            user_message,
            images,
            safeguards,
            None,
            None,
            authorize_new_operation,
            content_nodes,
        )
        .await
        {
            Ok(stream) => Ok(stream),
            Err(e) => {
                tracing::error!(error = %e, "LLM multimodal stream error");
                let err_str = e.to_string();
                let message = llm_unavailable_response(user_message, Some(&err_str));
                self.internal_state
                    .write()
                    .await
                    .push_message(message.clone());

                Ok(fallback_event_stream(message.content, Vec::new()))
            }
        }
    }
}
impl Agent {
    /// Process with real LLM.
    ///
    /// ## Safeguards:
    /// - Maximum tool calls per request limited to MAX_TOOL_CALLS_PER_REQUEST
    /// - Tool result clearing for old messages (Anthropic-style)
    /// - Token limit configured in ChatConfig
    pub async fn process_stream_events(
        &self,
        user_message: &str,
        conversation_summary: Option<String>,
        summary_up_to_index: Option<u64>,
    ) -> Result<Pin<Box<dyn Stream<Item = AgentEvent> + Send>>> {
        self.process_stream_events_with_safeguards(
            user_message,
            conversation_summary,
            summary_up_to_index,
            StreamSafeguards::default(),
            None,
            None,
        )
        .await
    }
}
impl Agent {
    /// Process a user message with streaming response and custom safeguards (e.g., interrupt signal).
    ///
    /// `authorize_new_operation` / `content_nodes` applied in the same lock as
    /// message save via [`AgentInternalState::accept_user_message`].
    pub async fn process_stream_events_with_safeguards(
        &self,
        user_message: &str,
        conversation_summary: Option<String>,
        summary_up_to_index: Option<u64>,
        safeguards: StreamSafeguards,
        authorize_new_operation: Option<crate::agent::task_continuity::AuthorizeNewOpSubmit>,
        content_nodes: Option<(Vec<serde_json::Value>, u32)>,
    ) -> Result<Pin<Box<dyn Stream<Item = AgentEvent> + Send>>> {
        let completed_bg = self
            .tools
            .get("shell")
            .and_then(|t| {
                t.try_as_any()
                    .and_then(|a| a.downcast_ref::<crate::toolkit::shell::ShellTool>())
                    .map(|s| s.drain_completed_background_tasks())
            })
            .unwrap_or_default();
        let max_context = self.llm_interface.max_context_length().await;

        // Drain completed background results into memory BEFORE accepting the
        // new user turn so memory maintains [assistant+tools -> tool -> user].
        // Those completed items belong chronologically to the prior turn (before
        // this new user message), so do NOT inject them as live prefix events
        // on the new user turn's stream.
        let accepted = {
            let mut state = self.internal_state.write().await;
            let _ = build_and_record_background_results(&mut state, &completed_bg, 1, max_context);
            state.accept_user_message(
                AgentMessage::user(user_message),
                authorize_new_operation,
                content_nodes,
            )
        };
        let call_site_turn = accepted.call_site_turn;

        // Set session ID on memory tool to avoid cross-session contamination
        self.tools
            .set_memory_session_id(self.session_id.clone())
            .await;

        // Tool schemas (`shell` + `task`) are static.

        // Check if LLM is configured
        if !self.llm_interface.is_ready().await {
            let message = llm_unavailable_response(user_message, None);
            self.internal_state
                .write()
                .await
                .push_message(message.clone());

            return Ok(fallback_event_stream(message.content, Vec::new()));
        }

        match process_stream_events_with_safeguards(
            self.llm_interface.clone(),
            self.internal_state.clone(),
            self.tools.clone(),
            user_message,
            safeguards,
            conversation_summary,
            summary_up_to_index,
            call_site_turn,
        )
        .await
        {
            Ok(stream) => Ok(stream),
            Err(e) => {
                tracing::error!(error = %e, "LLM stream error");
                let err_str = e.to_string();
                let message = llm_unavailable_response(user_message, Some(&err_str));
                self.internal_state
                    .write()
                    .await
                    .push_message(message.clone());

                Ok(fallback_event_stream(message.content, Vec::new()))
            }
        }
    }

    /// Continue a session headlessly after one or more background shell tasks finish,
    /// without appending a synthetic user turn or advancing `task_state.turn_count`.
    pub async fn continue_background_tasks_stream_events(
        &self,
        completed: Vec<crate::toolkit::shell::CompletedTaskNotification>,
        running_ids: Vec<String>,
        conversation_summary: Option<String>,
        summary_up_to_index: Option<u64>,
        safeguards: StreamSafeguards,
    ) -> Result<Pin<Box<dyn Stream<Item = AgentEvent> + Send>>> {
        let call_site_turn = self.internal_state.read().await.task_state.turn_count;

        self.tools
            .set_memory_session_id(self.session_id.clone())
            .await;

        if !self.llm_interface.is_ready().await {
            return Err(NeoMindError::Llm("LLM backend not configured".to_string()));
        }

        let max_context = self.llm_interface.max_context_length().await;

        let (prev_mem_len, synthetic_events) = {
            let mut state = self.internal_state.write().await;
            let prev_len = state.memory.len();
            let recorded =
                build_and_record_background_results(&mut state, &completed, 1, max_context);
            (prev_len, recorded.events)
        };

        // Keep user_message stdout-free and command-free so intent/tier/language heuristics stay clean.
        let prompt = build_bg_continuation_prompt(&completed, &running_ids);
        let safeguards = safeguards.with_synthetic_continuation(true);

        let inner_stream = match process_stream_events_with_safeguards(
            self.llm_interface.clone(),
            self.internal_state.clone(),
            self.tools.clone(),
            &prompt,
            safeguards,
            conversation_summary,
            summary_up_to_index,
            call_site_turn,
        )
        .await
        {
            Ok(s) => s,
            Err(e) => {
                // Roll back the pre-recorded background tool messages so an
                // upper-layer requeue never duplicates them in session memory.
                self.internal_state
                    .write()
                    .await
                    .memory
                    .truncate(prev_mem_len);
                return Err(e);
            }
        };

        Ok(wrap_stream_with_prefix_events(
            synthetic_events,
            inner_stream,
        ))
    }

    /// Resume an unfinished ReAct turn immediately after mid-turn context
    /// compaction without appending a synthetic user `"continue"` message to
    /// `state.memory` or incrementing `task_state.turn`.
    pub async fn resume_after_compaction_stream_events(
        &self,
        conversation_summary: Option<String>,
        summary_up_to_index: Option<u64>,
        safeguards: StreamSafeguards,
    ) -> Result<Pin<Box<dyn Stream<Item = AgentEvent> + Send>>> {
        let call_site_turn = self.internal_state.read().await.task_state.turn_count;

        self.tools
            .set_memory_session_id(self.session_id.clone())
            .await;

        if !self.llm_interface.is_ready().await {
            return Err(NeoMindError::Llm("LLM backend not configured".to_string()));
        }

        let safeguards = safeguards.with_synthetic_continuation(true);

        process_stream_events_with_safeguards(
            self.llm_interface.clone(),
            self.internal_state.clone(),
            self.tools.clone(),
            "continue",
            safeguards,
            conversation_summary,
            summary_up_to_index,
            call_site_turn,
        )
        .await
    }
}

fn wrap_stream_with_prefix_events(
    prefix: Vec<AgentEvent>,
    mut inner: Pin<Box<dyn Stream<Item = AgentEvent> + Send>>,
) -> Pin<Box<dyn Stream<Item = AgentEvent> + Send>> {
    if prefix.is_empty() {
        return inner;
    }
    use futures::StreamExt;
    Box::pin(async_stream::stream! {
        for ev in prefix {
            yield ev;
        }
        while let Some(ev) = inner.next().await {
            yield ev;
        }
    })
}

pub(crate) struct RecordedBackgroundResults {
    pub(crate) events: Vec<AgentEvent>,
    pub(crate) task_ids: Vec<String>,
    pub(crate) tool_results: Vec<(String, String)>,
    pub(crate) any_failed: bool,
}

/// Record finished background shell task notifications into `AgentInternalState`
/// memory (`assistant_with_tools` + matching `tool_result` messages) so both
/// subsequent LLM requests and reloaded history keep the full outputs, and
/// return the matching `ToolCallStart`/`ToolCallEnd` UI events plus task IDs.
pub(crate) fn build_and_record_background_results(
    state: &mut AgentInternalState,
    completed: &[crate::toolkit::shell::CompletedTaskNotification],
    round_num: usize,
    max_context: usize,
) -> RecordedBackgroundResults {
    if completed.is_empty() {
        return RecordedBackgroundResults {
            events: Vec::new(),
            task_ids: Vec::new(),
            tool_results: Vec::new(),
            any_failed: false,
        };
    }
    let mut synthetic_events = Vec::with_capacity(completed.len() * 2);
    let mut task_ids = Vec::with_capacity(completed.len());
    let mut tool_calls = Vec::with_capacity(completed.len());
    let mut tool_results = Vec::with_capacity(completed.len());
    let mut round_tool_results = Vec::with_capacity(completed.len());
    let mut any_failed = false;

    for n in completed {
        if n.exit_code != Some(0) && n.status != "stopped" {
            any_failed = true;
        }
        task_ids.push(n.id.clone());
        let call_id = format!("bg_{}_{}", n.id, n.started_at_ms);
        let arguments = serde_json::json!({
            "action": "status",
            "task_id": n.id,
        });
        let (stdout, stderr, spill_path) = crate::toolkit::shell::spill_truncated_output(
            &n.stdout,
            &n.stderr,
            crate::toolkit::shell::ShellConfig::default().max_output_chars,
        );
        let mut result_val = serde_json::json!({
            "task_id": n.id,
            "command": n.command,
            "status": n.status,
            "exit_code": n.exit_code,
            "elapsed_ms": n.elapsed_ms,
            "stdout": stdout,
            "stderr": stderr,
            "dropped_bytes": n.dropped_bytes,
            "background_result": true,
            "timed_out": n.status == "timed_out",
        });
        if let Some(path) = spill_path {
            result_val["full_output_path"] = serde_json::Value::String(path.display().to_string());
        }
        if n.status == "stopped" {
            result_val["note"] = serde_json::Value::String("Stopped manually by user".to_string());
        }
        let raw_result_str = result_val.to_string();

        synthetic_events.push(AgentEvent::ToolCallStart {
            tool: "task".to_string(),
            arguments: arguments.clone(),
            round: Some(round_num),
            call_id: Some(call_id.clone()),
            started_at_ms: None,
        });
        synthetic_events.push(AgentEvent::ToolCallEnd {
            tool: "task".to_string(),
            result: raw_result_str,
            success: n.exit_code == Some(0) || n.status == "stopped",
            round: Some(round_num),
            call_id: Some(call_id.clone()),
            duration_ms: Some(n.elapsed_ms),
        });

        let _ = state.large_data_cache.slim_tool_result_for_context(
            &mut result_val,
            "task",
            max_context,
        );
        let sanitized = neomind_llm_loop::result_sanitizer::sanitize_tool_result_for_prompt(
            &result_val.to_string(),
        );
        let stored_val: serde_json::Value = serde_json::from_str(&sanitized).unwrap_or(result_val);

        tool_calls.push(crate::agent::types::ToolCall {
            name: "task".to_string(),
            id: call_id,
            arguments,
            result: Some(stored_val),
            round: Some(round_num),
        });
        round_tool_results.push(("task".to_string(), sanitized.clone()));
        tool_results.push(sanitized);
    }

    state.push_message(AgentMessage::assistant_with_tools("", tool_calls));
    for sanitized in tool_results {
        state.push_message(AgentMessage::tool_result("task", sanitized));
    }

    RecordedBackgroundResults {
        events: synthetic_events,
        task_ids,
        tool_results: round_tool_results,
        any_failed,
    }
}

pub(crate) fn build_bg_continuation_prompt(
    completed: &[crate::toolkit::shell::CompletedTaskNotification],
    running_ids: &[String],
) -> String {
    if running_ids.is_empty() {
        return "Background task(s) finished (see tool results above). Provide the complete final answer incorporating all results from this turn (or continue with the next step); report any timed-out or failed tasks honestly rather than claiming everything succeeded. Reply in the same language as the user.".to_string();
    }
    let done_ids = completed
        .iter()
        .map(|c| c.id.as_str())
        .collect::<Vec<_>>()
        .join(", ");
    let still_ids = running_ids.join(", ");
    let (be_verb, exit_verb) = if running_ids.len() == 1 {
        ("is", "exits")
    } else {
        ("are", "exit")
    };
    format!(
        "Background task(s) {done_ids} finished (see tool results above), while {still_ids} {be_verb} still running. Act on any failure or follow-up now if needed; otherwise output only a 1–2 sentence progress note in the user's language (do NOT claim overall completion or write the full final summary yet) and wait for auto-resume when {still_ids} {exit_verb}."
    )
}

#[cfg(test)]
mod tests {
    use super::build_bg_continuation_prompt;
    use crate::toolkit::shell::CompletedTaskNotification;

    fn sample_completed(id: &str) -> CompletedTaskNotification {
        CompletedTaskNotification {
            id: id.to_string(),
            session_id: "s1".to_string(),
            command: "bash /secret/script.sh --flag=xyz".to_string(),
            status: "completed".to_string(),
            exit_code: Some(0),
            elapsed_ms: 12_000,
            started_at_ms: 1_700_000_000_000,
            stdout: "SECRET_STDOUT_OUTPUT".to_string(),
            stderr: String::new(),
            dropped_bytes: 0,
        }
    }

    #[test]
    fn bg_continuation_prompt_includes_running_siblings_without_leaking_command_or_stdout() {
        let completed = vec![sample_completed("t1")];
        let has_cjk = |s: &str| s.chars().any(|c| matches!(c, '\u{4e00}'..='\u{9fff}'));

        let done_only = build_bg_continuation_prompt(&completed, &[]);
        assert!(done_only.contains("Background task(s) finished"));
        assert!(done_only.contains("honestly"));
        assert!(!has_cjk(&done_only));
        assert!(!done_only.contains("SECRET_STDOUT_OUTPUT"));
        assert!(!done_only.contains("script.sh"));

        let with_sibling = build_bg_continuation_prompt(&completed, &["t2".to_string()]);
        assert!(with_sibling.contains("t1"));
        assert!(with_sibling.contains("t2"));
        assert!(with_sibling.contains("still running"));
        assert!(with_sibling.contains("do NOT claim overall completion"));
        assert!(!has_cjk(&with_sibling));
        assert!(!with_sibling.contains("SECRET_STDOUT_OUTPUT"));
        assert!(!with_sibling.contains("script.sh"));
    }
}

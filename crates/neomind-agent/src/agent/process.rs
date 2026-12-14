//! `process` — unified streaming entrypoints and response collection.

use super::*;

use std::pin::Pin;

use futures::{Stream, StreamExt};

use crate::error::NeoMindError;
use crate::error::Result;

/// Build a single-turn fallback `AgentEvent` stream after `process_fallback`.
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

    if let Some(err) = stream_error {
        if content.is_empty() {
            return Err(NeoMindError::Llm(err));
        }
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

        // Check if LLM is configured (required for multimodal)
        if !self.llm_interface.is_ready().await {
            // Fall back to simple response without LLM
            let (message, _, tools_used) =
                process_fallback(&self.tools, &self.fallback_rules, user_message).await;
            self.internal_state
                .write()
                .await
                .push_message(message.clone());

            return Ok(fallback_event_stream(message.content, tools_used));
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
                // On error, fall back to simple response
                tracing::error!(error = %e, "LLM multimodal stream error, using fallback");
                let (message, _, tools_used) =
                    process_fallback(&self.tools, &self.fallback_rules, user_message).await;
                self.internal_state
                    .write()
                    .await
                    .push_message(message.clone());

                Ok(fallback_event_stream(message.content, tools_used))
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
        // Atomic accept: Turn + auth + content nodes under one lock; local context.
        let accepted = {
            let mut state = self.internal_state.write().await;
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

        // Check if LLM is configured
        if !self.llm_interface.is_ready().await {
            // Fall back to simple response
            let (message, _, tools_used) =
                process_fallback(&self.tools, &self.fallback_rules, user_message).await;
            self.internal_state
                .write()
                .await
                .push_message(message.clone());

            return Ok(fallback_event_stream(message.content, tools_used));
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
                // On error, fall back to simple response
                tracing::error!(error = %e, "LLM stream error, using fallback");
                let (message, _, tools_used) =
                    process_fallback(&self.tools, &self.fallback_rules, user_message).await;
                self.internal_state
                    .write()
                    .await
                    .push_message(message.clone());

                Ok(fallback_event_stream(message.content, tools_used))
            }
        }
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

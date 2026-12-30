//! Agent types - Events, Messages, Responses, and Configuration.

use serde::{Deserialize, Serialize};
use serde_json::Value;

use neomind_core::{
    Message,
    config::{agent_env_vars, endpoints, models},
};

/// Marker for a trusted conversation summary inserted by the context builder.
pub(crate) const CONVERSATION_SUMMARY_PREFIX: &str = "[Summary of previous conversation]\n";

/// Internal hard-budget lineage stamp (`feedback_src=<index>`).
///
/// Lives on `AgentMessage.tool_call_id` of a tool message in a built request
/// window — never in the body, which stays byte-identical to what the tool
/// returned.
pub(crate) const FEEDBACK_SRC_MARKER: &str = "feedback_src=";

pub(crate) fn feedback_src_marker(src_index: usize) -> String {
    format!("{FEEDBACK_SRC_MARKER}{src_index}")
}

/// Stamp call-position lineage onto `tool_call_id` without mutating body.
pub(crate) fn stamp_feedback_src_id(msg: &mut AgentMessage, src_index: usize) {
    if msg.role != "tool" {
        return;
    }
    msg.tool_call_id = Some(feedback_src_marker(src_index));
}

pub(crate) fn message_carries_feedback_src(msg: &AgentMessage, marker: &str) -> bool {
    msg.role == "tool" && msg.tool_call_id.as_deref() == Some(marker)
}

/// Agent event emitted during streaming processing.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type")]
pub enum AgentEvent {
    /// Thinking/reasoning content chunk
    Thinking {
        /// Content chunk
        content: String,
    },
    /// Actual response content chunk
    Content {
        /// Content chunk
        content: String,
    },
    /// Tool call is starting
    ToolCallStart {
        /// Tool name
        tool: String,
        /// Tool arguments
        arguments: Value,
        /// Round number (1-based) for multi-round tool calling
        #[serde(skip_serializing_if = "Option::is_none")]
        round: Option<usize>,
        /// Stable per-call ID used to pair Start / OutputDelta / End events
        #[serde(rename = "callId", default, skip_serializing_if = "Option::is_none")]
        call_id: Option<String>,
        /// Unix epoch timestamp (ms) when the tool began executing
        #[serde(
            rename = "startedAtMs",
            default,
            skip_serializing_if = "Option::is_none"
        )]
        started_at_ms: Option<u64>,
    },
    /// Incremental live output chunk streamed while a shell/script tool runs
    ToolOutputDelta {
        /// Stable per-call ID matching ToolCallStart
        #[serde(rename = "callId")]
        call_id: String,
        /// Tool name
        tool: String,
        /// Stream name ("stdout" or "stderr")
        stream: String,
        /// UTF-8 text chunk
        chunk: String,
        /// Round number (1-based)
        #[serde(skip_serializing_if = "Option::is_none")]
        round: Option<usize>,
    },
    /// Tool call completed with result
    ToolCallEnd {
        /// Tool name
        tool: String,
        /// Result (success or error)
        result: String,
        /// Whether it succeeded
        success: bool,
        /// Round number (1-based) for multi-round tool calling
        #[serde(skip_serializing_if = "Option::is_none")]
        round: Option<usize>,
        /// Stable per-call ID matching ToolCallStart
        #[serde(rename = "callId", default, skip_serializing_if = "Option::is_none")]
        call_id: Option<String>,
        /// Authoritative execution duration in milliseconds
        #[serde(
            rename = "durationMs",
            default,
            skip_serializing_if = "Option::is_none"
        )]
        duration_ms: Option<u64>,
    },
    /// Error occurred
    Error {
        /// Error message
        message: String,
    },
    /// Warning message (non-fatal)
    Warning {
        /// Warning message
        message: String,
    },
    /// Snapshot of one completed model request, never cumulative turn usage.
    ContextUsage {
        prompt_tokens: u32,
        system_prompt_tokens: usize,
        tool_tokens: usize,
        max_context_tokens: usize,
    },
    /// Stream ended
    End {
        /// Prompt tokens used in this request (from LLM backend)
        #[serde(skip_serializing_if = "Option::is_none")]
        prompt_tokens: Option<u32>,
        /// System-prompt portion of the prompt (estimated) — context-usage
        /// breakdown for the UI.
        #[serde(skip_serializing_if = "Option::is_none")]
        system_prompt_tokens: Option<u32>,
        /// Tool-definition portion of the prompt (estimated)
        #[serde(skip_serializing_if = "Option::is_none")]
        tool_tokens: Option<u32>,
        /// System-judged goal status (evidence only — not model NL).
        /// `not_applicable` is **not** verified success.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        goal_status: Option<super::task_continuity::SystemGoalStatus>,
        /// Why this End was emitted (normal / interrupted / timeout / …).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        end_reason: Option<super::task_continuity::StreamEndReason>,
    },
    /// Intermediate end (for multi-round tool calling)
    /// Indicates the current round is complete but more processing is coming
    IntermediateEnd,
    /// Transient intermediate end (for forced guard/truncation retry rounds)
    /// Indicates the prior round's text was transient and should be discarded
    /// by the UI and pending stream recovery before the replacement round streams.
    TransientIntermediateEnd,
    /// Intent classification result
    Intent {
        /// Intent category (e.g., "Device", "Rule", "Data")
        category: String,
        /// Display name (e.g., "设备管理", "自动化规则")
        display_name: String,
        /// Confidence score
        #[serde(skip_serializing_if = "Option::is_none")]
        confidence: Option<f32>,
        /// Keywords that matched
        #[serde(skip_serializing_if = "Option::is_none")]
        keywords: Option<Vec<String>>,
    },
    /// Execution plan step
    Plan {
        /// Step description
        step: String,
        /// Stage name
        stage: String,
    },
    /// Heartbeat to keep connection alive
    Heartbeat {
        /// Timestamp when heartbeat was sent
        timestamp: i64,
    },
    /// Progress update
    Progress {
        /// Progress message
        message: String,
        /// Stage name
        #[serde(skip_serializing_if = "Option::is_none")]
        stage: Option<String>,
        /// Elapsed time in ms
        #[serde(rename = "elapsedMs", skip_serializing_if = "Option::is_none")]
        elapsed_ms: Option<u64>,
    },
    /// System note for the USER — runtime guard output (incomplete action,
    /// guard budget spent, …). NOT part of the assistant's message text:
    /// the frontend renders it as a distinct callout below the message, and
    /// the note is persisted on the message as `system_notes` so restored
    /// sessions keep the labeling. Single-language (matched to the user's
    /// message language by the emitter).
    SystemNote {
        /// Note body (no header/footer markup — presentation is the UI's job)
        note: String,
    },
    /// Unknown re-run confirm request — structured JSON fields for the host/UI.
    /// Fingerprints travel here (may contain spaces); never via text KV parse.
    AuthorizeConfirmRequest {
        #[serde(rename = "requestId")]
        request_id: String,
        #[serde(rename = "priorOperationId")]
        prior_operation_id: String,
        #[serde(rename = "writeFingerprint")]
        write_fingerprint: String,
        #[serde(rename = "toolName")]
        tool_name: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        target: Option<String>,
        #[serde(rename = "validUntilMs")]
        valid_until_ms: u64,
    },
    /// Pending confirm removed (consumed / expired / cancelled).
    AuthorizeConfirmRemoved {
        #[serde(rename = "requestId")]
        request_id: String,
        reason: String,
    },
    /// Behavior-based bulk-delete confirmation request for the UI confirmation card.
    BulkDeleteConfirmRequest {
        #[serde(rename = "actionId")]
        action_id: String,
        domain: String,
        targets: Vec<String>,
        message: String,
    },
    /// Pending bulk-delete confirmation cleared (confirmed / cancelled / expired).
    BulkDeleteConfirmCleared {
        #[serde(rename = "actionId")]
        action_id: String,
        reason: String,
    },
}

impl AgentEvent {
    /// Create a thinking chunk event.
    pub fn thinking(content: impl Into<String>) -> Self {
        Self::Thinking {
            content: content.into(),
        }
    }

    /// Create a content chunk event.
    pub fn content(content: impl AsRef<str>) -> Self {
        Self::Content {
            content: content.as_ref().to_string(),
        }
    }

    /// Create a tool call start event.
    pub fn tool_call_start(tool: impl Into<String>, arguments: Value) -> Self {
        Self::ToolCallStart {
            tool: tool.into(),
            arguments,
            round: None,
            call_id: None,
            started_at_ms: None,
        }
    }

    /// Create a tool call end event.
    pub fn tool_call_end(
        tool: impl Into<String>,
        result: impl Into<String>,
        success: bool,
    ) -> Self {
        Self::ToolCallEnd {
            tool: tool.into(),
            result: result.into(),
            success,
            round: None,
            call_id: None,
            duration_ms: None,
        }
    }

    /// Create a tool call start event with round number.
    pub fn tool_call_start_round(tool: impl Into<String>, arguments: Value, round: usize) -> Self {
        Self::ToolCallStart {
            tool: tool.into(),
            arguments,
            round: Some(round),
            call_id: None,
            started_at_ms: None,
        }
    }

    /// Create a tool call start event with round, call ID, and start timestamp.
    pub fn tool_call_start_with_id(
        tool: impl Into<String>,
        arguments: Value,
        round: usize,
        call_id: impl Into<String>,
        started_at_ms: u64,
    ) -> Self {
        Self::ToolCallStart {
            tool: tool.into(),
            arguments,
            round: Some(round),
            call_id: Some(call_id.into()),
            started_at_ms: Some(started_at_ms),
        }
    }

    /// Create a streaming tool output delta event.
    pub fn tool_output_delta(
        call_id: impl Into<String>,
        tool: impl Into<String>,
        stream: impl Into<String>,
        chunk: impl Into<String>,
        round: Option<usize>,
    ) -> Self {
        Self::ToolOutputDelta {
            call_id: call_id.into(),
            tool: tool.into(),
            stream: stream.into(),
            chunk: chunk.into(),
            round,
        }
    }

    /// Create a tool call end event with round number.
    pub fn tool_call_end_round(
        tool: impl Into<String>,
        result: impl Into<String>,
        success: bool,
        round: usize,
    ) -> Self {
        Self::ToolCallEnd {
            tool: tool.into(),
            result: result.into(),
            success,
            round: Some(round),
            call_id: None,
            duration_ms: None,
        }
    }

    /// Create a tool call end event with round, call ID, and authoritative duration.
    pub fn tool_call_end_with_id(
        tool: impl Into<String>,
        result: impl Into<String>,
        success: bool,
        round: usize,
        call_id: Option<String>,
        duration_ms: Option<u64>,
    ) -> Self {
        Self::ToolCallEnd {
            tool: tool.into(),
            result: result.into(),
            success,
            round: Some(round),
            call_id,
            duration_ms,
        }
    }

    /// Create an error event.
    pub fn error(message: impl Into<String>) -> Self {
        Self::Error {
            message: message.into(),
        }
    }

    /// Create a warning event.
    pub fn warning(message: impl Into<String>) -> Self {
        Self::Warning {
            message: message.into(),
        }
    }

    /// Structured Unknown re-run confirm for the host/UI (JSON fields).
    pub fn authorize_confirm_request(confirm: &super::task_continuity::ConfirmRequest) -> Self {
        Self::AuthorizeConfirmRequest {
            request_id: confirm.request_id.clone(),
            prior_operation_id: confirm.prior_operation_id.clone(),
            write_fingerprint: confirm.write_fingerprint.clone(),
            tool_name: confirm.tool_name.clone(),
            target: confirm.target.clone(),
            valid_until_ms: confirm.valid_until_ms,
        }
    }

    /// Pending confirm removed (consumed / expired / cancelled).
    pub fn authorize_confirm_removed(
        request_id: impl Into<String>,
        reason: super::task_continuity::ConfirmRemoveReason,
    ) -> Self {
        let reason = match reason {
            super::task_continuity::ConfirmRemoveReason::Consumed => "consumed",
            super::task_continuity::ConfirmRemoveReason::Expired => "expired",
            super::task_continuity::ConfirmRemoveReason::Cancelled => "cancelled",
            super::task_continuity::ConfirmRemoveReason::Rejected => "rejected",
        };
        Self::AuthorizeConfirmRemoved {
            request_id: request_id.into(),
            reason: reason.to_string(),
        }
    }

    /// Create an end event.
    pub fn end() -> Self {
        Self::End {
            prompt_tokens: None,
            system_prompt_tokens: None,
            tool_tokens: None,
            goal_status: None,
            end_reason: None,
        }
    }

    /// Create an end event with token usage data plus the prompt breakdown
    /// (system prompt / tool definitions) for context-usage display.
    pub fn end_with_usage(
        prompt_tokens: u32,
        system_prompt_tokens: usize,
        tool_tokens: usize,
    ) -> Self {
        Self::End {
            prompt_tokens: Some(prompt_tokens),
            system_prompt_tokens: Some(system_prompt_tokens as u32),
            tool_tokens: Some(tool_tokens as u32),
            goal_status: None,
            end_reason: None,
        }
    }

    /// Attach system-judged goal status to a final End event.
    pub fn with_goal_status(mut self, status: super::task_continuity::SystemGoalStatus) -> Self {
        if let Self::End {
            goal_status: slot, ..
        } = &mut self
        {
            *slot = Some(status);
        }
        self
    }

    /// Attach stream end reason (normal / interrupted / …).
    pub fn with_end_reason(mut self, reason: super::task_continuity::StreamEndReason) -> Self {
        if let Self::End {
            end_reason: slot, ..
        } = &mut self
        {
            *slot = Some(reason);
        }
        self
    }

    /// Unified final End: always carries system goal status + end reason.
    ///
    /// Use for normal completion, early interrupt, timeout, error, cancel,
    /// and cannot-continue paths — never bare [`Self::end`] on those exits.
    pub fn final_end(
        task: &super::task_continuity::TaskState,
        reason: super::task_continuity::StreamEndReason,
        usage: Option<(u32, usize, usize)>,
    ) -> Self {
        let goal_status = task.system_goal_status();
        let base = match usage {
            Some((pt, sys, tools)) => Self::end_with_usage(pt, sys, tools),
            None => Self::end(),
        };
        base.with_goal_status(goal_status).with_end_reason(reason)
    }

    /// Create an intent event.
    pub fn intent(
        category: impl Into<String>,
        display_name: impl Into<String>,
        confidence: impl Into<Option<f32>>,
        keywords: impl Into<Option<Vec<String>>>,
    ) -> Self {
        Self::Intent {
            category: category.into(),
            display_name: display_name.into(),
            confidence: confidence.into(),
            keywords: keywords.into(),
        }
    }

    /// Create a plan event.
    pub fn plan(step: impl Into<String>, stage: impl Into<String>) -> Self {
        Self::Plan {
            step: step.into(),
            stage: stage.into(),
        }
    }

    /// Create a heartbeat event.
    pub fn heartbeat() -> Self {
        Self::Heartbeat {
            timestamp: chrono::Utc::now().timestamp(),
        }
    }

    /// Create a progress event.
    /// Create a user-facing system note event (guard output rendered as a
    /// callout by the frontend, never part of the reply text).
    pub fn system_note(note: impl Into<String>) -> Self {
        Self::SystemNote { note: note.into() }
    }

    pub fn progress(message: impl Into<String>, stage: impl Into<String>, elapsed: u64) -> Self {
        Self::Progress {
            message: message.into(),
            stage: Some(stage.into()),
            elapsed_ms: Some(elapsed),
        }
    }

    /// Check if this event ends the stream.
    pub fn is_end(&self) -> bool {
        matches!(self, Self::End { .. })
    }

    /// Check if this event is any kind of end (End, IntermediateEnd, or TransientIntermediateEnd).
    pub fn is_any_end(&self) -> bool {
        matches!(
            self,
            Self::End { .. } | Self::IntermediateEnd | Self::TransientIntermediateEnd
        )
    }

    /// Convert to JSON for WebSocket transmission.
    pub fn to_json(&self) -> String {
        serde_json::to_string(self).unwrap_or_default()
    }
}

/// Agent configuration.
#[derive(utoipa::ToSchema, Debug, Clone, Serialize, Deserialize)]
pub struct AgentConfig {
    /// Agent name
    pub name: String,
    /// System prompt
    pub system_prompt: String,
    /// Session-scoped suffix appended to the STREAMING chat system prompt
    /// (page-scoped focus). Kept separate from `system_prompt` so the
    /// streaming builder can inject it without dragging in the legacy full
    /// prompt that `system_prompt` carries for the non-streaming paths.
    pub system_prompt_suffix: Option<String>,
    /// Maximum tokens in context
    pub max_context_tokens: usize,
    /// Temperature for LLM
    pub temperature: f32,
    /// Enable tool calling
    pub enable_tools: bool,
    /// Enable memory
    pub enable_memory: bool,
    /// Model to use
    pub model: String,
    /// API endpoint for cloud LLM
    pub api_endpoint: Option<String>,
    /// API key for cloud LLM
    pub api_key: Option<String>,
    /// Maximum tool calls per request (default: 5)
    #[serde(default = "default_max_tool_calls")]
    pub max_tool_calls: usize,
    /// Number of recent tool results to keep intact (default: 2)
    #[serde(default = "default_keep_tool_results")]
    pub keep_recent_tool_results: usize,
    /// Per-session tool allowlist (empty = all available tools). Applied to
    /// both the function-calling schema and the text quick-reference prompt.
    #[serde(default)]
    pub allowed_tools: Vec<String>,
}

/// Default value for max tool calls per request.
fn default_max_tool_calls() -> usize {
    100
}

/// Default value for keep recent tool results.
fn default_keep_tool_results() -> usize {
    2
}

/// Generate the default system prompt with language adaptation support.
/// The prompt instructs the LLM to respond in the same language as the user.
fn default_system_prompt() -> String {
    use crate::prompts::PromptBuilder;
    PromptBuilder::new()
        .with_thinking(true)
        .build_system_prompt()
}

impl Default for AgentConfig {
    fn default() -> Self {
        Self {
            name: "NeoMind Agent".to_string(),
            system_prompt: default_system_prompt(),
            system_prompt_suffix: None,
            // Load from environment variables with fallback to defaults
            max_context_tokens: agent_env_vars::max_context_tokens(),
            temperature: agent_env_vars::temperature(),
            enable_tools: true,
            enable_memory: true,
            model: models::OLLAMA_DEFAULT.to_string(),
            api_endpoint: std::env::var("OLLAMA_ENDPOINT")
                .ok()
                .or_else(|| std::env::var("OPENAI_ENDPOINT").ok())
                .or_else(|| Some(endpoints::OLLAMA.to_string())),
            api_key: std::env::var("OPENAI_API_KEY").ok(),
            max_tool_calls: default_max_tool_calls(),
            keep_recent_tool_results: default_keep_tool_results(),
            allowed_tools: Vec::new(),
        }
    }
}

/// User message.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgentMessage {
    /// Role (user, assistant, system, tool)
    pub role: String,
    /// Content — Arc<str> for cheap cloning across context windows
    pub content: std::sync::Arc<str>,
    /// Tool calls (if any)
    pub tool_calls: Option<Vec<ToolCall>>,
    /// Tool call ID (for tool responses)
    pub tool_call_id: Option<String>,
    /// Tool call name (for tracking which tool was called)
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool_call_name: Option<String>,
    /// Thinking content (for AI reasoning process)
    #[serde(skip_serializing_if = "Option::is_none")]
    pub thinking: Option<String>,
    /// Unmodified raw thinking text captured from the LLM stream for
    /// exact-token `reasoning_content` replay. Not persisted (UI and session
    /// storage keep the cleaned `thinking` field). Accepted trade-off: after a
    /// session reload, replay falls back to the cleaned `thinking`, so the
    /// first request after reload takes one KV-prefix miss on llama.cpp.
    #[serde(skip)]
    pub raw_thinking: Option<String>,
    /// Images attached to the message (base64 data URLs)
    #[serde(skip_serializing_if = "Option::is_none")]
    pub images: Option<Vec<AgentMessageImage>>,
    /// Per-round intermediate text for multi-round tool calling
    #[serde(skip_serializing_if = "Option::is_none")]
    pub round_contents: Option<Value>,
    /// Per-round thinking content for grouped rendering
    #[serde(skip_serializing_if = "Option::is_none")]
    pub round_thinking: Option<Value>,
    /// Runtime guard notes for the user (incomplete action, guard budget
    /// spent, …) — rendered as callouts, never merged into `content`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub system_notes: Option<Vec<String>>,
    /// Final End.goalStatus snapshot for this assistant turn (evidence only).
    /// Persisted so history reload shows the same panel callout — never
    /// recomputed from live TaskState.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        rename = "goalStatus"
    )]
    pub goal_status: Option<super::task_continuity::SystemGoalStatus>,
    /// Final End.endReason for this assistant turn.
    #[serde(default, skip_serializing_if = "Option::is_none", rename = "endReason")]
    pub end_reason: Option<super::task_continuity::StreamEndReason>,
    /// Ordered content nodes (v1) — opaque JSON matching API ChatContentNode.
    /// Persisted via SessionMessage; not injected into the LLM prompt
    /// (model sees the prepared plain/`【type `id`】` text instead).
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        rename = "contentNodes"
    )]
    pub content_nodes: Option<Vec<Value>>,
    /// Protocol version for `content_nodes` (currently `1`).
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        rename = "contentVersion"
    )]
    pub content_version: Option<u32>,
    /// Server-extracted structured reply attachments (v1: image media, entity
    /// chips, result cards). Persisted via SessionMessage; never injected into
    /// LLM context.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attachments: Option<Vec<Value>>,
    /// Timestamp
    pub timestamp: i64,
}

/// An image attached to a message.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgentMessageImage {
    /// Either a base64 data URL (`data:image/...;base64,...`, the in-memory
    /// form) or a served file reference (`/api/images/<file>`, the persisted
    /// form — see session's `save_history`). Consumers that need actual
    /// bytes must resolve references via [`load_image_reference`].
    pub data: String,
    /// MIME type (e.g., "image/png")
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mime_type: Option<String>,
    /// Optional companion / VLM caption bound to this durable image (persisted).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub caption: Option<String>,
}

/// Resolve a persisted `/api/images/<file>` reference back to a data URL
/// (the form the LLM and tool arguments need).
///
/// Returns `None` for non-references, unsafe paths, or read failures —
/// callers fall back to their existing behavior instead of passing a URL
/// string where base64 is expected.
pub(crate) fn load_image_reference(url: &str) -> Option<String> {
    load_image_reference_from(url, &neomind_core::paths::images_dir())
}

/// Testable core: resolve against an explicit images dir.
pub(crate) fn load_image_reference_from(url: &str, images_dir: &std::path::Path) -> Option<String> {
    let rel = url.strip_prefix("/api/images/")?;
    // Flat layout only: a single safe filename segment (matches the images
    // handler's contract). Structured device paths and traversal are refused.
    if rel.is_empty()
        || rel.contains('/')
        || rel.contains('\\')
        || rel.contains("..")
        || rel.starts_with('.')
    {
        return None;
    }
    let path = images_dir.join(rel);
    let bytes = match std::fs::read(&path) {
        Ok(b) => b,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            if std::fs::symlink_metadata(&path).is_ok_and(|m| m.file_type().is_symlink()) {
                return None;
            }
            match neomind_core::s3::get_object_sync_for_images_dir(
                images_dir,
                rel,
                20 * 1024 * 1024,
            ) {
                Some(Ok(Some((s3_bytes, _)))) => s3_bytes,
                _ => return None,
            }
        }
        Err(_) => return None,
    };
    if bytes.is_empty() {
        return None;
    }
    let mime = match path.extension().and_then(|e| e.to_str()) {
        Some("jpg") | Some("jpeg") => "image/jpeg",
        Some("webp") => "image/webp",
        Some("gif") => "image/gif",
        Some("bmp") => "image/bmp",
        Some("tiff") => "image/tiff",
        _ => "image/png",
    };
    let b64 = base64::Engine::encode(&base64::engine::general_purpose::STANDARD, bytes);
    Some(format!("data:{};base64,{}", mime, b64))
}

impl AgentMessage {
    /// Create a user message.
    pub fn user(content: impl Into<String>) -> Self {
        Self {
            role: "user".to_string(),
            content: content.into().into(),
            tool_calls: None,
            tool_call_id: None,
            tool_call_name: None,
            thinking: None,
            raw_thinking: None,
            images: None,
            round_contents: None,
            round_thinking: None,
            system_notes: None,
            goal_status: None,
            end_reason: None,
            content_nodes: None,
            content_version: None,
            attachments: None,
            timestamp: chrono::Utc::now().timestamp(),
        }
    }

    /// Create a user message with images.
    pub fn user_with_images(content: impl Into<String>, images: Vec<AgentMessageImage>) -> Self {
        Self {
            role: "user".to_string(),
            content: content.into().into(),
            tool_calls: None,
            tool_call_id: None,
            tool_call_name: None,
            thinking: None,
            raw_thinking: None,
            images: Some(images),
            round_contents: None,
            round_thinking: None,
            system_notes: None,
            goal_status: None,
            end_reason: None,
            content_nodes: None,
            content_version: None,
            attachments: None,
            timestamp: chrono::Utc::now().timestamp(),
        }
    }

    /// Create an assistant message.
    pub fn assistant(content: impl Into<String>) -> Self {
        Self {
            role: "assistant".to_string(),
            content: content.into().into(),
            tool_calls: None,
            tool_call_id: None,
            tool_call_name: None,
            thinking: None,
            raw_thinking: None,
            images: None,
            round_contents: None,
            round_thinking: None,
            system_notes: None,
            goal_status: None,
            end_reason: None,
            content_nodes: None,
            content_version: None,
            attachments: None,
            timestamp: chrono::Utc::now().timestamp(),
        }
    }

    /// Create an assistant message with thinking.
    pub fn assistant_with_thinking(
        content: impl Into<String>,
        thinking: impl Into<String>,
    ) -> Self {
        Self {
            role: "assistant".to_string(),
            content: content.into().into(),
            tool_calls: None,
            tool_call_id: None,
            tool_call_name: None,
            thinking: Some(thinking.into()),
            raw_thinking: None,
            images: None,
            round_contents: None,
            round_thinking: None,
            system_notes: None,
            goal_status: None,
            end_reason: None,
            content_nodes: None,
            content_version: None,
            attachments: None,
            timestamp: chrono::Utc::now().timestamp(),
        }
    }

    /// Create a system message.
    pub fn system(content: impl Into<String>) -> Self {
        Self {
            role: "system".to_string(),
            content: content.into().into(),
            tool_calls: None,
            tool_call_id: None,
            tool_call_name: None,
            thinking: None,
            raw_thinking: None,
            images: None,
            round_contents: None,
            round_thinking: None,
            system_notes: None,
            goal_status: None,
            end_reason: None,
            content_nodes: None,
            content_version: None,
            attachments: None,
            timestamp: chrono::Utc::now().timestamp(),
        }
    }

    /// Create a tool result message.
    pub fn tool_result(tool_name: impl Into<String>, content: impl Into<String>) -> Self {
        Self {
            role: "tool".to_string(),
            content: content.into().into(),
            tool_calls: None,
            tool_call_id: None,
            tool_call_name: Some(tool_name.into()),
            thinking: None,
            raw_thinking: None,
            images: None,
            round_contents: None,
            round_thinking: None,
            system_notes: None,
            goal_status: None,
            end_reason: None,
            content_nodes: None,
            content_version: None,
            attachments: None,
            timestamp: chrono::Utc::now().timestamp(),
        }
    }

    /// Create an assistant message with tool calls.
    pub fn assistant_with_tools(content: impl Into<String>, tool_calls: Vec<ToolCall>) -> Self {
        Self {
            role: "assistant".to_string(),
            content: content.into().into(),
            tool_calls: Some(tool_calls),
            tool_call_id: None,
            tool_call_name: None,
            thinking: None,
            raw_thinking: None,
            images: None,
            round_contents: None,
            round_thinking: None,
            system_notes: None,
            goal_status: None,
            end_reason: None,
            content_nodes: None,
            content_version: None,
            attachments: None,
            timestamp: chrono::Utc::now().timestamp(),
        }
    }

    /// Create an assistant message with tool calls and thinking.
    pub fn assistant_with_tools_and_thinking(
        content: impl Into<String>,
        tool_calls: Vec<ToolCall>,
        thinking: impl Into<String>,
    ) -> Self {
        Self {
            role: "assistant".to_string(),
            content: content.into().into(),
            tool_calls: Some(tool_calls),
            tool_call_id: None,
            tool_call_name: None,
            thinking: Some(thinking.into()),
            raw_thinking: None,
            images: None,
            round_contents: None,
            round_thinking: None,
            system_notes: None,
            goal_status: None,
            end_reason: None,
            content_nodes: None,
            content_version: None,
            attachments: None,
            timestamp: chrono::Utc::now().timestamp(),
        }
    }

    /// Attach unmodified raw stream thinking for exact-token replay.
    pub fn with_raw_thinking(mut self, raw: impl Into<String>) -> Self {
        let raw = raw.into();
        if !raw.is_empty() {
            self.raw_thinking = Some(raw);
        }
        self
    }

    /// Convert to core Message.
    /// IMPORTANT: When tool_calls exist, include them in content for LLM context.
    /// This ensures the model knows what tools were called in previous turns.
    /// IMPORTANT: Images are preserved for multimodal context in follow-up requests.
    pub fn to_core(&self) -> Message {
        match self.role.as_str() {
            "user" => {
                // Check if this message has images - create multimodal message
                if let Some(ref images) = self.images
                    && !images.is_empty()
                {
                    return self.to_core_multimodal();
                }
                Message::user(self.content.as_ref())
            }
            "assistant" => {
                let original_content = self.content.to_string();
                let mut content = original_content.clone();
                // When tool_calls exist and content is empty, inject a concise summary
                // so the LLM knows what tools were called in previous turns.
                // Narrated assistant messages keep their natural prose untouched here;
                // `agent_messages_to_core` surfaces tool/arg metadata on the paired
                // `[Tool: ... returned]` header so small models don't imitate pseudo
                // function-call syntax inside assistant replies.
                if let Some(ref tool_calls) = self.tool_calls
                    && !tool_calls.is_empty()
                    && content.trim().is_empty()
                {
                    let summaries: Vec<String> = tool_calls
                        .iter()
                        .map(|tc| {
                            let args_summary = summarize_tool_args(&tc.name, &tc.arguments);
                            let result_preview = tc
                                .result
                                .as_ref()
                                .map(tool_result_preview)
                                .unwrap_or_default();
                            if result_preview.is_empty() {
                                format!("the {} tool with {}", tc.name, args_summary)
                            } else {
                                format!(
                                    "the {} tool with {} and received: {}",
                                    tc.name, args_summary, result_preview
                                )
                            }
                        })
                        .collect();
                    content = format!(
                        "In a previous turn I called {}. These results are from earlier and should not be repeated.",
                        summaries.join(", then ")
                    );
                }
                let mut msg = Message::assistant(&content);
                if let Some(ref tool_calls) = self.tool_calls
                    && !tool_calls.is_empty()
                {
                    msg.tool_calls = Some(
                        tool_calls
                            .iter()
                            .map(|tc| neomind_core::message::MessageToolCall {
                                id: tc.id.clone(),
                                name: tc.name.clone(),
                                arguments: tc.arguments.clone(),
                            })
                            .collect(),
                    );
                    msg.native_assistant_text = Some(original_content);
                }
                if let Some(thinking) = self.raw_thinking.as_deref().or(self.thinking.as_deref())
                    && !thinking.trim().is_empty()
                {
                    msg.reasoning_content = Some(thinking.to_string());
                }
                msg
            }
            "system" => Message::system(self.content.as_ref()),
            "tool" => {
                // Tool result messages - include which tool was called.
                // The body is passed through untouched: a lineage stamp lives
                // on `tool_call_id` only, so a tool result whose text merely
                // resembles one is never rewritten.
                let mut msg = if let Some(ref tool_name) = self.tool_call_name {
                    let tool_content = format!("[Tool: {tool_name} returned]\n{}", self.content);
                    Message::user(&tool_content)
                } else {
                    Message::user(self.content.as_ref())
                };
                msg.native_tool_role_name = Some(
                    self.tool_call_name
                        .clone()
                        .unwrap_or_else(|| "tool".to_string()),
                );
                msg
            }
            _ => Message::user(self.content.as_ref()),
        }
    }

    /// Convert to core Message with multimodal content (text + images).
    /// This preserves image context for follow-up LLM requests.
    fn to_core_multimodal(&self) -> Message {
        use neomind_core::{Content, ContentPart, MessageRole};

        let images = match &self.images {
            Some(imgs) if !imgs.is_empty() => imgs,
            _ => return Message::user(self.content.as_ref()),
        };

        // Ensure durable `/api/images/…` handles stay in the text part so
        // text-only primaries (NM-231 strip) still see tool-usable paths.
        let durable_paths: Vec<(Option<u32>, String)> = images
            .iter()
            .filter_map(|img| {
                crate::agent::session_album::durable_image_path(&img.data)
                    .map(|p| (None, p.to_string()))
            })
            .collect();
        let text = crate::agent::session_album::append_attached_handles(
            self.content.as_ref(),
            durable_paths,
        );

        // Build content parts: text + images
        let mut parts = vec![ContentPart::text(text)];
        let mut unresolvable = 0usize;

        for image in images {
            // Persisted references must resolve to real bytes — a URL string
            // passed as base64 is garbage the backend may silently accept.
            let data = if image.data.starts_with("/api/images/") {
                match load_image_reference(&image.data) {
                    Some(data_url) => data_url,
                    None => {
                        // Drop the bytes part; text already carries the durable
                        // handle from `append_attached_handles` above.
                        unresolvable += 1;
                        continue;
                    }
                }
            } else {
                image.data.clone()
            };
            // Prefer the mime type stored with the message (set at upload time).
            // If missing, parse from the data URL header or infer from magic bytes.
            let parsed = crate::image_utils::parse_image_data(&data);
            let mime_type = image
                .mime_type
                .clone()
                .or_else(|| parsed.map(|p| p.mime_type.to_string()))
                .unwrap_or_else(|| "image/png".to_string());
            let base64_data = parsed.map(|p| p.base64).unwrap_or(data.as_str());

            parts.push(ContentPart::image_base64(base64_data, mime_type));
        }

        if unresolvable > 0 {
            let note = format!(
                "\n[image could not be loaded — {} attached {} no longer available; \
                 ask the user to re-send if the image matters]",
                unresolvable,
                if unresolvable == 1 {
                    "image is"
                } else {
                    "images are"
                }
            );
            if let Some(ContentPart::Text { text }) = parts.first_mut() {
                text.push_str(&note);
            }
        }

        Message::new(MessageRole::User, Content::Parts(parts))
    }

    /// Convert from core Message.
    pub fn from_core(msg: &Message) -> Self {
        Self {
            role: msg.role.to_string(),
            content: msg.content.as_text().into(),
            tool_calls: None,
            tool_call_id: None,
            tool_call_name: None,
            thinking: None,
            raw_thinking: None,
            images: None,
            round_contents: None,
            round_thinking: None,
            system_notes: None,
            goal_status: None,
            end_reason: None,
            content_nodes: None,
            content_version: None,
            attachments: None,
            timestamp: chrono::Utc::now().timestamp(),
        }
    }
}

/// Tool call from LLM. Lives in `neomind-llm-loop` (shared with the standalone
/// agent runtime); re-exported so existing paths are unchanged.
pub use neomind_llm_loop::types::ToolCall;

/// Agent response.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgentResponse {
    /// Response message
    pub message: AgentMessage,
    /// Tool calls made (if any)
    pub tool_calls: Vec<ToolCall>,
    /// Memory used
    pub memory_context_used: bool,
    /// Tools used
    pub tools_used: Vec<String>,
    /// Processing time in milliseconds
    pub processing_time_ms: u64,
}

/// Session state.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionState {
    /// Session ID
    pub id: String,
    /// Started at
    pub started_at: i64,
    /// Last activity
    pub last_activity: i64,
    /// Message count
    pub message_count: usize,
    /// Metadata
    pub metadata: Value,
}

impl SessionState {
    /// Create a new session state.
    pub fn new(id: String) -> Self {
        let now = chrono::Utc::now().timestamp();
        Self {
            id,
            started_at: now,
            last_activity: now,
            message_count: 0,
            metadata: Value::Object(serde_json::Map::new()),
        }
    }

    /// Update activity.
    pub fn touch(&mut self) {
        self.last_activity = chrono::Utc::now().timestamp();
    }

    /// Increment message count.
    pub fn increment_messages(&mut self) {
        self.message_count += 1;
        self.touch();
    }
}

/// Convert a slice of `AgentMessage`s into core `Message`s, attaching concise
/// invoked-argument context onto paired `role == "tool"` headers whenever the
/// preceding `assistant` carried narrated text (instead of embedding pseudo
/// function-call syntax inside `assistant` messages).
pub fn agent_messages_to_core(messages: &[AgentMessage]) -> Vec<Message> {
    let mut out: Vec<Message> = messages.iter().map(AgentMessage::to_core).collect();
    for (idx, msg) in messages.iter().enumerate() {
        if msg.role != "tool" {
            continue;
        }
        let Some(tool_name) = msg.tool_call_name.as_deref() else {
            continue;
        };
        let mut back = idx;
        let mut tool_pos_rev = 0usize;
        let mut assistant_idx = None;
        while back > 0 {
            back -= 1;
            let prev = &messages[back];
            if prev.role == "tool" {
                tool_pos_rev += 1;
            } else if prev.role == "system" {
                continue;
            } else if prev.role == "assistant" {
                assistant_idx = Some(back);
                break;
            } else {
                break;
            }
        }
        let Some(a_idx) = assistant_idx else {
            continue;
        };
        let assistant = &messages[a_idx];
        if assistant.content.trim().is_empty() {
            continue;
        }
        let Some(calls) = assistant.tool_calls.as_ref() else {
            continue;
        };
        let call_id = msg.tool_call_id.as_deref().unwrap_or("");
        let resolved_tool = crate::tools::resolve_tool_name(tool_name);
        let matched = (!call_id.is_empty())
            .then(|| calls.iter().find(|tc| tc.id == call_id))
            .flatten()
            .or_else(|| {
                calls
                    .get(tool_pos_rev)
                    .filter(|tc| crate::tools::resolve_tool_name(&tc.name) == resolved_tool)
            });
        let Some(tc) = matched else {
            continue;
        };
        let header_wrapper_chars = format!("[Tool: {tool_name} returned] ()").chars().count();
        // Keep the full header line <= 190 chars so `history_select::TOOL_HEADER_MAX_CHARS` (200)
        // never drops it as overlong and strips tools.
        let max_summary_chars = 189usize.saturating_sub(header_wrapper_chars);
        if max_summary_chars < 4 {
            continue;
        }
        let summary = compact_inline_preview(
            &summarize_tool_args(&tc.name, &tc.arguments),
            max_summary_chars,
        );
        if summary.is_empty() || summary == "?" {
            continue;
        }
        let exact_header = format!("[Tool: {tool_name} returned]\n");
        if let neomind_core::message::Content::Text(ref mut text) = out[idx].content
            && let Some(rest) = text.strip_prefix(&exact_header)
        {
            *text = format!("[Tool: {tool_name} returned] ({summary})\n{rest}");
        }
    }
    out
}

/// Find the array of items from a tool response JSON.
/// Tries: `val[list_key]` → `val["data"][list_key]` → `val["data"]` (if array) → `val` (if array)
fn find_json_list<'a>(
    val: &'a serde_json::Value,
    list_key: &str,
) -> Option<&'a Vec<serde_json::Value>> {
    val.get(list_key)
        .and_then(|v| v.as_array())
        .or_else(|| {
            val.get("data")
                .and_then(|d| d.get(list_key))
                .and_then(|v| v.as_array())
        })
        .or_else(|| val.get("data").and_then(|v| v.as_array()))
        .or_else(|| val.as_array())
}

/// The part of a stored tool-call result that reaches the model: its first
/// 120 characters, as rendered by [`AgentMessage::to_core`].
///
/// The full body travels in the paired `role=tool` message. The token
/// estimate must price exactly this much of the stored copy — no more (a
/// 310K-char result priced in full read a 28K-token history as 180K and
/// cost the turn its tools), no less.
pub fn tool_result_preview(result: &Value) -> String {
    match result.as_str() {
        Some(s) => s.chars().take(120).collect(),
        None => result.to_string().chars().take(120).collect(),
    }
}

fn compact_inline_preview(s: &str, max_chars: usize) -> String {
    let single_line = s.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut chars = single_line.chars();
    let head: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_some() {
        format!("{head}…")
    } else {
        head
    }
}

/// Summarize tool call arguments into a concise string.
/// E.g., `{"action":"list"}` → `"list"`,
///       `{"action":"history","device_id":"b626d0","metric":"battery"}` → `"history b626d0/battery"`
pub fn summarize_tool_args(tool_name: &str, args: &Value) -> String {
    let obj = match args.as_object() {
        Some(o) => o,
        None => return compact_inline_preview(&args.to_string(), 80),
    };
    if obj.get("_compacted_args").and_then(|v| v.as_bool()) == Some(true) {
        return "?".to_string();
    }

    // Extract the action field if present
    let action = obj.get("action").and_then(|v| v.as_str()).unwrap_or("");
    let extract_path = || {
        obj.get("path")
            .or_else(|| obj.get("file_path"))
            .and_then(|v| v.as_str())
            .map(|p| compact_inline_preview(p, 120))
            .unwrap_or_else(|| "?".to_string())
    };
    let canonical_tool = crate::tools::resolve_tool_name(tool_name);

    match canonical_tool.as_str() {
        "device" => match action {
            "list" => "list".to_string(),
            "get" | "query" | "history" => {
                let device_id = obj
                    .get("device_id")
                    .and_then(|v| v.as_str())
                    .map(|s| compact_inline_preview(s, 40))
                    .unwrap_or_else(|| "?".to_string());
                let metric = obj
                    .get("metric")
                    .and_then(|v| v.as_str())
                    .map(|s| compact_inline_preview(s, 40))
                    .unwrap_or_default();
                let act = compact_inline_preview(action, 20);
                if metric.is_empty() {
                    format!("{} {}", act, device_id)
                } else {
                    format!("{} {}/{}", act, device_id, metric)
                }
            }
            _ => compact_inline_preview(action, 40),
        },
        "agent" => match action {
            "list" => "list".to_string(),
            _ => compact_inline_preview(action, 40),
        },
        "shell" => {
            if let Some(cmd) = obj.get("command").and_then(|v| v.as_str()) {
                format!("cmd: {}", compact_inline_preview(cmd, 160))
            } else {
                "?".to_string()
            }
        }
        "file_write" => {
            let path = extract_path();
            let (bytes, lines) = match (
                obj.get("_compacted_bytes").and_then(|v| v.as_u64()),
                obj.get("_compacted_lines").and_then(|v| v.as_u64()),
            ) {
                (Some(b), Some(l)) => (b as usize, l as usize),
                _ => obj
                    .get("content")
                    .and_then(|v| v.as_str())
                    .map(|c| (c.len(), c.lines().count()))
                    .unwrap_or((0, 0)),
            };
            format!("path: {path}, {bytes}B/{lines}L")
        }
        "file_edit" => {
            let path = extract_path();
            if let Some(edits) = obj.get("edits").and_then(|v| v.as_array()) {
                format!("path: {path}, {} edit(s)", edits.len())
            } else if let Some(old) = obj.get("old_string").and_then(|v| v.as_str()) {
                format!("path: {path}, old: {}", compact_inline_preview(old, 40))
            } else {
                format!("path: {path}")
            }
        }
        "file_read" => {
            let path = extract_path();
            if let Some(q) = obj.get("query").and_then(|v| v.as_str()) {
                format!("path: {path}, query: {}", compact_inline_preview(q, 40))
            } else if let Some(offset) = obj.get("char_offset").and_then(|v| v.as_u64()) {
                format!("path: {path}, char_offset: {offset}")
            } else if let (Some(s), Some(e)) = (
                obj.get("start_line").and_then(|v| v.as_u64()),
                obj.get("end_line").and_then(|v| v.as_u64()),
            ) {
                format!("path: {path}, lines: {s}..{e}")
            } else if let Some(offset) = obj.get("offset").and_then(|v| v.as_u64()) {
                if let Some(limit) = obj.get("limit").and_then(|v| v.as_u64()) {
                    format!("path: {path}, offset: {offset}, limit: {limit}")
                } else {
                    format!("path: {path}, offset: {offset}")
                }
            } else {
                format!("path: {path}")
            }
        }
        "task" => {
            let act = if action.is_empty() { "?" } else { action };
            if let Some(tid) = obj
                .get("task_id")
                .or_else(|| obj.get("id"))
                .and_then(|v| v.as_str())
            {
                format!("{act}, task_id: {}", compact_inline_preview(tid, 40))
            } else {
                act.to_string()
            }
        }
        "skill" => {
            let mut parts = Vec::new();
            if !action.is_empty() {
                parts.push(action.to_string());
            }
            if let Some(id) = obj.get("id").and_then(|v| v.as_str()) {
                parts.push(format!("id: {}", compact_inline_preview(id, 60)));
            }
            if let Some(sec) = obj.get("section").and_then(|v| v.as_str()) {
                parts.push(format!("section: {}", compact_inline_preview(sec, 60)));
            }
            if let Some(q) = obj.get("query").and_then(|v| v.as_str()) {
                parts.push(format!("query: {}", compact_inline_preview(q, 40)));
            }
            if parts.is_empty() {
                "?".to_string()
            } else {
                parts.join(", ")
            }
        }
        _ => {
            // Generic: show action + up to 2 key params (newline-sanitized).
            let mut parts = vec![];
            if !action.is_empty() {
                parts.push(compact_inline_preview(action, 20));
            }
            for (k, v) in obj.iter() {
                if k == "action" {
                    continue;
                }
                if parts.len() >= 3 {
                    break;
                }
                if let Some(s) = v.as_str() {
                    parts.push(format!("{}={}", k, compact_inline_preview(s, 20)));
                }
            }
            if parts.is_empty() {
                "?".to_string()
            } else {
                parts.join(",")
            }
        }
    }
}

/// Cached large tool result data (images, big base64 blobs, etc.).
/// This data is stored outside LLM message history to prevent token bloat.
#[derive(Debug, Clone)]
pub struct CachedLargeResult {
    /// MIME type or content description (e.g., "image/jpeg", "application/json")
    pub content_type: String,
    /// Full data (base64 for images, raw string for JSON/text)
    pub data: String,
    /// Size of the data in bytes
    pub size_bytes: usize,
    /// Timestamp when cached
    pub cached_at: i64,
    /// Monotonic insertion sequence. Eviction order is FIFO by `seq`:
    /// `cached_at` is second-granular, so same-second insertions tied under
    /// the old min-by-timestamp eviction and HashMap iteration order picked
    /// the victim — "newest survives" was luck, not a contract.
    pub seq: u64,
}

/// Source of monotonic cache insertion sequence numbers.
static CACHED_ENTRY_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

fn next_cache_seq() -> u64 {
    CACHED_ENTRY_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
}

/// Cache for large tool results that must not enter LLM context.
/// Stores full data keyed by tool_name. Data is retrieved only when
/// needed — for tool calls that accept base64 or multimodal LLM calls.
#[derive(Debug, Clone, Default)]
pub struct LargeDataCache {
    entries: std::collections::HashMap<String, CachedLargeResult>,
    /// Deterministic `obs_*` keys already archived in this session, so evicted
    /// older observations are not endlessly re-inserted on subsequent rounds.
    archived_obs_keys: std::collections::HashSet<String>,
    /// History of `edited_image` outputs stored in this session (bounded) so
    /// viewing/inspecting any earlier edit never overwrites `source_image`.
    edited_image_refs: Vec<String>,
}

/// One character window of a cached blob, read back via
/// `file_read(path="$cached:…")`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CachedReadWindow {
    pub content: String,
    /// Total chars of the cached blob (windows concatenate to this).
    pub total_chars: usize,
    pub returned_chars: usize,
    /// Offset for the next window; `None` when this window reached the end.
    pub next_offset: Option<usize>,
    pub content_type: String,
}

/// One search match inside a cached blob, returned by
/// `file_read(path="$cached:…", query="…")`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CachedSearchMatch {
    pub kind: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub index: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub line: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub char_offset: Option<usize>,
    pub content: String,
}

/// Bounded search results over a cached blob.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CachedSearchResult {
    pub content_type: String,
    pub total_chars: usize,
    pub total_matches: usize,
    pub returned_matches: usize,
    pub truncated: bool,
    pub matches: Vec<CachedSearchMatch>,
}

/// Default character window for cached-text read-back. 8K (down from the
/// original 16K): with results retained in history, two 16K windows alone
/// overflowed a 32K-context session in the 2026-11-09 A2 replay. 8K keeps
/// a useful window while several reads + history still fit; oversized
/// history results are additionally previewed by `compact_tool_results`.
const CACHED_READ_DEFAULT_CHARS: usize = 8_000;
/// Smaller default window when the active model window is <=16K so a single
/// read-back window leaves ample room for conversation + tool schema.
const CACHED_READ_SMALL_CTX_CHARS: usize = 6_000;
/// Hard cap on a single read-back window, regardless of what the caller
/// asks for.
const CACHED_READ_MAX_CHARS: usize = 64_000;
/// Hard BYTE cap on a single read-back window. Chars alone under-bound
/// the payload: 64,000 CJK chars ≈ 192KB of UTF-8 — the read-back fix
/// must not reintroduce context bloat through multi-byte text. The window
/// stops at whichever limit binds first.
const CACHED_READ_MAX_BYTES: usize = 64 * 1024;
const CACHED_READ_SMALL_CTX_MAX_BYTES: usize = 18 * 1024;
const CACHED_SEARCH_MAX_BYTES: usize = 12 * 1024;
const DIGEST_MAX_CHARS: usize = 1_200;

/// Threshold below which we don't cache — just pass through.
/// Set to 32KB: compact time-series format (2000 points ≈ 14KB) should reach LLM intact.
/// Only truly large payloads (images, huge base64) get cached with a summary reference.
const CACHE_THRESHOLD_BYTES: usize = 32 * 1024;

/// Threshold used by `slim_large_strings_in_json` to decide when a
/// non-image string is large enough to cache-and-replace. Kept higher
/// than `CACHE_THRESHOLD_BYTES` (which gates `store()`) so that (a)
/// anything slim decides to cache is guaranteed to actually be stored,
/// and (b) legitimate large text payloads (configs, compact logs,
/// multi-row query results) still reach the LLM verbatim instead of
/// being hidden behind a `$cached:` reference the LLM can't "read" as
/// text.
const SLIM_THRESHOLD_BYTES: usize = 64 * 1024;

/// Maximum number of cache entries. Oldest entries are evicted when exceeded.
const MAX_CACHE_ENTRIES: usize = 64;

/// Maximum total cache size in bytes (50MB). Oldest entries are evicted when exceeded.
const MAX_CACHE_TOTAL_BYTES: usize = 50 * 1024 * 1024;

impl LargeDataCache {
    /// Create a new empty cache.
    pub fn new() -> Self {
        Self::default()
    }

    /// Cache entry keys, sorted by insertion sequence — test/introspection
    /// accessor so integration tests can extract the REAL `$cached:` key
    /// the slim layer generated instead of reconstructing key derivation.
    pub fn entry_keys(&self) -> Vec<String> {
        let mut keys: Vec<(String, u64)> = self
            .entries
            .iter()
            .map(|(k, v)| (k.clone(), v.seq))
            .collect();
        keys.sort_by_key(|(_, seq)| *seq);
        keys.into_iter().map(|(k, _)| k).collect()
    }

    fn is_pinned_image_key(key: &str) -> bool {
        key == "user_image"
            || key.starts_with("user_image_")
            || key == "source_image"
            || key == "edited_image"
            || key == "agent_image"
    }

    fn is_obs_key(key: &str) -> bool {
        key.starts_with("obs_")
    }

    /// Eviction tier: re-archivable `obs_*` entries first (0), `store()`/`op:`
    /// payloads next (1), and pinned multimodal images last (2).
    fn eviction_tier(key: &str) -> u8 {
        if Self::is_obs_key(key) {
            0
        } else if Self::is_pinned_image_key(key) {
            2
        } else {
            1
        }
    }

    /// Evict oldest entries if cache exceeds limits. Deterministic `(tier, seq)`
    /// order evicts `obs_*` before `store()` / `op:` entries, and keeps pinned
    /// multimodal images until last.
    fn evict_if_needed(&mut self) {
        // Evict by count
        while self.entries.len() > MAX_CACHE_ENTRIES {
            let victim = self
                .entries
                .iter()
                .min_by_key(|(k, v)| (Self::eviction_tier(k), v.seq))
                .map(|(k, _)| k.clone());
            if let Some(oldest_key) = victim {
                tracing::debug!("Evicting cache entry '{}' (count limit)", oldest_key);
                self.entries.remove(&oldest_key);
            } else {
                break;
            }
        }

        // Evict by total size (lowest tier first, oldest seq within tier)
        let total_size: usize = self.entries.values().map(|e| e.size_bytes).sum();
        if total_size > MAX_CACHE_TOTAL_BYTES {
            let mut sorted: Vec<(String, u8, u64)> = self
                .entries
                .iter()
                .map(|(k, v)| (k.clone(), Self::eviction_tier(k), v.seq))
                .collect();
            sorted.sort_by_key(|(_, tier, seq)| (*tier, *seq));

            let mut current_size = total_size;
            for (key, _, _) in sorted {
                if current_size <= MAX_CACHE_TOTAL_BYTES {
                    break;
                }
                if let Some(entry) = self.entries.remove(&key) {
                    tracing::debug!(
                        "Evicting cache entry '{}' (size limit, freed {} bytes)",
                        key,
                        entry.size_bytes
                    );
                    current_size -= entry.size_bytes;
                }
            }
        }
    }

    /// Archive an older tool observation under a deterministic `obs_<tool>#<hash>`
    /// key so reversible observation masking can shrink the active context window
    /// while preserving full read-back via `file_read(path="$cached:...")`.
    /// No-ops if this key was already archived in the session (including after
    /// eviction), preventing endless re-insertion churn.
    pub fn store_masked_observation(&mut self, tool_name: &str, body: &str) -> String {
        let safe_tool = tool_name.replace(':', "_");
        let key = Self::make_cache_key(&format!("obs_{safe_tool}"), body);
        if self.entries.contains_key(&key) || self.archived_obs_keys.contains(&key) {
            return format!("$cached:{key}");
        }
        self.archived_obs_keys.insert(key.clone());
        let size_bytes = body.len();
        let cached = CachedLargeResult {
            content_type: Self::detect_content_type(body),
            data: body.to_string(),
            size_bytes,
            cached_at: chrono::Utc::now().timestamp(),
            seq: next_cache_seq(),
        };
        self.entries.insert(key.clone(), cached);
        self.evict_if_needed();
        format!("$cached:{key}")
    }

    /// Store an Operation body under key `op:<operation_id>` and return
    /// `$cached:op:<id>`. Bypasses the normal size threshold so Round-3
    /// `details_ref` always round-trips through this session cache (eviction
    /// / other-session → clear fail on read). Full body stays here; model
    /// summaries must not treat a truncated prefix as the sole fact.
    pub fn store_operation_body(&mut self, operation_id: &str, body: &str) -> String {
        let key = format!("op:{operation_id}");
        let size_bytes = body.len();
        let cached = CachedLargeResult {
            content_type: Self::detect_content_type(body),
            data: body.to_string(),
            size_bytes,
            cached_at: chrono::Utc::now().timestamp(),
            seq: next_cache_seq(),
        };
        self.entries.insert(key.clone(), cached);
        self.evict_if_needed();
        format!("$cached:{key}")
    }

    /// Drop a previously stored Operation body (test / expiry simulation).
    pub fn drop_operation_body(&mut self, operation_id: &str) -> bool {
        self.entries.remove(&format!("op:{operation_id}")).is_some()
    }

    /// Store a tool result. Returns a summary string to use in message history.
    /// - Small results (<32KB): not cached, returned as-is
    /// - Large/image/base64 results: cached, returns summary with reference key
    pub fn store(&mut self, tool_name: &str, result: &str) -> String {
        let size_bytes = result.len();

        // Small results: pass through unchanged
        if size_bytes < CACHE_THRESHOLD_BYTES {
            return result.to_string();
        }

        // Detect content type
        let content_type = Self::detect_content_type(result);

        let cached = CachedLargeResult {
            content_type: content_type.clone(),
            data: result.to_string(),
            size_bytes,
            cached_at: chrono::Utc::now().timestamp(),
            seq: next_cache_seq(),
        };
        self.entries.insert(tool_name.to_string(), cached);

        // Evict oldest entries if cache exceeds size/count limits
        self.evict_if_needed();

        // Return a concise summary for message history — NO raw base64 preview
        let human_size = Self::humanize_bytes(size_bytes);
        let cached_ref = format!("$cached:{}", tool_name);
        if content_type.starts_with("image/") || content_type == "application/json+base64" {
            // Show JSON structure without base64 content
            let structure_preview = Self::describe_structure(result);
            format!(
                "[Image data, {}. Use \"{}\" to reference this data in subsequent tool calls. Structure: {}]",
                human_size, cached_ref, structure_preview
            )
        } else if content_type == "application/json" {
            // JSON data: extract key summary values for LLM context
            let summary = Self::smart_json_summary(tool_name, result, 500);
            format!(
                "[Data: {}, {}. Read it back with file_read(path=\"{}\", char_offset=0) — windows of char_offset/char_length. {}]",
                content_type, human_size, cached_ref, summary
            )
        } else {
            let preview: String = result.chars().take(300).collect();
            format!(
                "[Data: {}, {}. Read it back with file_read(path=\"{}\", char_offset=0) — windows of char_offset/char_length. Preview: {}]",
                content_type, human_size, cached_ref, preview
            )
        }
    }

    /// Get the most recently cached image-like data entry.
    /// Used for auto-injection when the LLM fails to pass valid image arguments.
    /// Returns the extracted image data (base64) and the cache key.
    pub fn get_latest_image(&self) -> Option<(String, String)> {
        let data_dir = Self::image_data_dir();
        let data_dir = std::path::Path::new(&data_dir);
        // Priority 1: user-uploaded images
        if let Some(user_img) = self.entries.get("user_image") {
            return Some((
                Self::extract_image_data(&user_img.data, data_dir),
                "user_image".to_string(),
            ));
        }
        // Priority 2: most recent image-type cached entry by timestamp (excluding schema examples)
        let mut best: Option<(&String, &CachedLargeResult)> = None;
        for (key, entry) in &self.entries {
            if Self::is_schema_example_path(key) {
                continue;
            }
            let is_image = entry.content_type.starts_with("image/")
                || entry.content_type == "application/json+base64";
            if is_image {
                let is_better = match best {
                    None => true,
                    Some((_, prev)) => entry.cached_at > prev.cached_at,
                };
                if is_better {
                    best = Some((key, entry));
                }
            }
        }
        best.map(|(key, entry)| (Self::extract_image_data(&entry.data, data_dir), key.clone()))
    }

    /// Tool-aware image auto-injection lookup:
    /// - For `image_edit`, prefer the newest clean original (`"user_image"` or
    ///   `"source_image"` by `seq`) over `"edited_image"` so retries and new
    ///   tasks never stack edits on top of previous outputs unless explicitly asked.
    /// - For inspection tools (`"vision"`, etc.), prefer whichever of
    ///   `"edited_image"`, `"user_image"`, or `"source_image"` has the highest `seq`.
    pub fn get_latest_image_for_tool(&self, tool_name: &str) -> Option<(String, String)> {
        let data_dir = Self::image_data_dir();
        let data_dir = std::path::Path::new(&data_dir);

        let newest_of = |keys: &[&str]| -> Option<(String, String)> {
            keys.iter()
                .filter_map(|&k| self.entries.get(k).map(|e| (k, e)))
                .max_by_key(|(_, e)| e.seq)
                .map(|(k, e)| (Self::extract_image_data(&e.data, data_dir), k.to_string()))
        };

        if tool_name == "image_edit" {
            if let Some(clean) = newest_of(&["user_image", "source_image"]) {
                return Some(clean);
            }
            // Scan cached non-`edited_image` image entries (e.g. `agent_image` or tool payloads).
            let mut best: Option<(&String, &CachedLargeResult)> = None;
            for (key, entry) in &self.entries {
                if key == "edited_image" || Self::is_schema_example_path(key) {
                    continue;
                }
                let is_image = entry.content_type.starts_with("image/")
                    || entry.content_type == "application/json+base64";
                if is_image && best.is_none_or(|(_, prev)| entry.seq > prev.seq) {
                    best = Some((key, entry));
                }
            }
            if let Some((key, entry)) = best {
                return Some((Self::extract_image_data(&entry.data, data_dir), key.clone()));
            }
            if let Some(edited_img) = self.entries.get("edited_image") {
                return Some((
                    Self::extract_image_data(&edited_img.data, data_dir),
                    "edited_image".to_string(),
                ));
            }
            return None;
        }

        newest_of(&["edited_image", "user_image", "source_image"])
            .or_else(|| self.get_latest_image())
    }

    /// Seed the cache with the agent's bound device image so the existing
    /// `$cached:` reference resolution + auto-inject machinery
    /// (`resolve_cached_arguments`) can hand the FULL image to image-aware
    /// tool calls — including extension tools (e.g. YOLO / grounding) whose
    /// `image`/`image_base64` arg the LLM cannot fill with real bytes.
    ///
    /// Why this exists: scheduled/event agents inject their bound image
    /// directly into the multimodal user message (`build_tool_messages`)
    /// rather than via `store()`. Without seeding, `get_latest_image()`
    /// returns `None`, the auto-inject never fires, and tools receive the
    /// LLM's truncated base64 fragment (a recognizable JPEG header + junk
    /// body) → the extension decodes garbage and returns `null`.
    ///
    /// `data_url` must be a `data:image/<mime>;base64,<...>` string. Unlike
    /// `store()`, this bypasses the 32KB size threshold — even a small bound
    /// image must be injectable. Keyed as `agent_image` so it is distinct from
    /// chat's `user_image` and surfaced by `get_latest_image()`'s image scan.
    pub fn seed_bound_image(&mut self, data_url: &str) {
        if !data_url.starts_with("data:image/") {
            tracing::warn!(
                len = data_url.len(),
                "seed_bound_image: ignoring non-image data URL"
            );
            return;
        }
        let cached = CachedLargeResult {
            content_type: Self::detect_content_type(data_url),
            data: data_url.to_string(),
            size_bytes: data_url.len(),
            cached_at: chrono::Utc::now().timestamp(),
            seq: next_cache_seq(),
        };
        self.entries.insert("agent_image".to_string(), cached);
        self.evict_if_needed();
    }

    /// Store a user-uploaded chat image UNCONDITIONALLY — no size threshold.
    ///
    /// `store()` passes anything under `CACHE_THRESHOLD_BYTES` (32KB) through
    /// without caching, so a compressed user image (frontend uploads are
    /// routinely ≤24KB binary ≈ 32KB base64) never entered the cache:
    /// `$cached:user_image` then failed to resolve AND `get_latest_image()`
    /// returned None, so image-shaped tool args received the LLM's literal
    /// placeholder string and the tool errored ("Invalid base64 data").
    /// Found via 2026-08-18 vision-pipeline debugging: the model SAW the
    /// image in the prompt, but every image tool call failed — mirroring the
    /// agent-path lesson already encoded in `seed_bound_image` ("must work
    /// even for a small bound image").
    /// Drop chat-upload image keys (`user_image`, `user_image_N`, `edited_image`). Used when
    /// an accept is rolled back after turn-start save failure.
    pub fn clear_user_images(&mut self) {
        self.entries
            .retain(|k, _| !k.starts_with("user_image") && k != "edited_image");
    }

    pub fn store_user_image(&mut self, key: &str, image_ref: &str) {
        let trimmed = image_ref.trim();
        let is_data_url = trimmed.starts_with("data:image/");
        let is_internal_url = trimmed.starts_with("/api/images/")
            && trimmed.len() > "/api/images/".len()
            && !trimmed.contains("..");
        if !is_data_url && !is_internal_url {
            tracing::warn!(
                len = image_ref.len(),
                key = %key,
                "store_user_image: ignoring unsupported image reference"
            );
            return;
        }
        if key == "user_image" {
            self.entries.remove("edited_image");
        }
        let cached = CachedLargeResult {
            content_type: Self::detect_content_type(trimmed),
            data: trimmed.to_string(),
            size_bytes: trimmed.len(),
            cached_at: chrono::Utc::now().timestamp(),
            seq: next_cache_seq(),
        };
        self.entries.insert(key.to_string(), cached);
        self.evict_if_needed();
    }

    /// Record a non-edited source image ref (e.g., device snapshot `/api/images/<dev>/...`,
    /// `http(s)` URL, or local path) so `image_edit` with an omitted `image` arg
    /// returns to the clean original instead of stacking onto `edited_image`.
    pub fn store_source_image_ref(&mut self, image_ref: &str) {
        let trimmed = image_ref.trim();
        if trimmed.is_empty()
            || trimmed.starts_with("data:")
            || trimmed.starts_with("$cached:")
            || trimmed.starts_with("/cached:")
        {
            return;
        }
        let supported_ref = trimmed.starts_with("/api/images/")
            || trimmed.starts_with("http://")
            || trimmed.starts_with("https://")
            || trimmed.starts_with('/')
            || trimmed.starts_with("./");
        if !supported_ref {
            return;
        }
        if self.edited_image_refs.iter().any(|r| r == trimmed)
            || self
                .entries
                .get("edited_image")
                .is_some_and(|e| e.data == trimmed)
        {
            return;
        }
        if self
            .entries
            .get("source_image")
            .is_some_and(|e| e.data != trimmed)
        {
            self.entries.remove("edited_image");
        }
        let detected = Self::detect_content_type(trimmed);
        let content_type = if detected == "text/plain" {
            "image/url".to_string()
        } else {
            detected
        };
        let cached = CachedLargeResult {
            content_type,
            data: trimmed.to_string(),
            size_bytes: trimmed.len(),
            cached_at: chrono::Utc::now().timestamp(),
            seq: next_cache_seq(),
        };
        self.entries.insert("source_image".to_string(), cached);
        self.evict_if_needed();
    }

    pub fn is_edited_image_ref(&self, url: &str) -> bool {
        let trimmed = url.trim();
        !trimmed.is_empty()
            && (self.edited_image_refs.iter().any(|r| r == trimmed)
                || self
                    .entries
                    .get("edited_image")
                    .is_some_and(|e| e.data == trimmed))
    }

    pub fn original_source_image_ref(&self) -> Option<&str> {
        self.entries
            .get("source_image")
            .map(|e| e.data.as_str())
            .filter(|s| !self.is_edited_image_ref(s))
    }

    /// Record the latest `image_edit` output `/api/images/...` URL in the
    /// dedicated `"edited_image"` slot while keeping `"user_image"` and
    /// `"source_image"` intact. This lets `vision` inspect the newest edit,
    /// while `image_edit` retries with omitted/placeholder `image` still start
    /// from the clean original photo.
    pub fn store_latest_image_ref(&mut self, url: &str) {
        let trimmed = url.trim();
        if !trimmed.starts_with("/api/images/") {
            return;
        }
        const MAX_EDITED_IMAGE_REFS: usize = 32;
        if !self.edited_image_refs.iter().any(|r| r == trimmed) {
            if self.edited_image_refs.len() >= MAX_EDITED_IMAGE_REFS {
                self.edited_image_refs.remove(0);
            }
            self.edited_image_refs.push(trimmed.to_string());
        }
        let cached = CachedLargeResult {
            content_type: Self::detect_content_type(trimmed),
            data: trimmed.to_string(),
            size_bytes: trimmed.len(),
            cached_at: chrono::Utc::now().timestamp(),
            seq: next_cache_seq(),
        };
        self.entries.insert("edited_image".to_string(), cached);
        self.evict_if_needed();
    }

    /// Detect content type from content heuristics.
    fn detect_content_type(content: &str) -> String {
        // Check for data URL images (data:image/png;base64,...)
        if content.starts_with("data:image/") {
            // Extract MIME from data URL
            let end = content.find(';').unwrap_or(15);
            return content[..end].trim_start_matches("data:").to_string();
        }
        // Internal image URL form (/api/images/...) — image-bearing regardless
        // of size (the URL is tiny but points at a real stored image), so
        // get_latest_image() can surface it for vision auto-injection. Require
        // it to be the whole value (bare URL) or a JSON string value (preceded
        // by a quote) — a mere mention in prose (e.g. an error message) must
        // NOT classify as image, or it'd falsely trigger vision auto-inject.
        if content.starts_with("/api/images/") || content.contains("\"/api/images/") {
            return "image/url".to_string();
        }
        // Check for raw base64 image data (long string of base64 chars)
        if content.len() > 10_000 && Self::looks_like_base64(content) {
            return "image/base64".to_string();
        }
        // Check for JSON with embedded base64 image
        if content.starts_with('{') || content.starts_with('[') {
            if content.contains("base64,")
                || content.contains("\"data:image/")
                || content.contains("\"base64_data\"")
                || content.contains("\"data_type\":\"image\"")
            {
                return "application/json+base64".to_string();
            }
            return "application/json".to_string();
        }
        "text/plain".to_string()
    }

    /// Quick heuristic: does this look like base64 data?
    fn looks_like_base64(s: &str) -> bool {
        // Sample first 200 chars (NOT bytes — byte slicing panics on
        // multi-byte UTF-8, see sanitize.rs fix for the same bug).
        let sample: String = s.chars().take(200).collect();
        sample.chars().all(|c| {
            c.is_ascii_alphanumeric() || c == '+' || c == '/' || c == '=' || c == '\n' || c == '\r'
        })
    }

    /// Resolve a $cached reference to the actual data.
    /// Format: "$cached:tool_name" — extracts the relevant image/base64 data
    /// from the cached tool result. Returns the full cached data as fallback.
    pub fn resolve_reference(&self, reference: &str) -> Option<String> {
        let tool_name = reference.strip_prefix("$cached:")?;
        let cached = self.entries.get(tool_name)?;
        let data_dir = Self::image_data_dir();
        Some(Self::extract_image_data(
            &cached.data,
            std::path::Path::new(&data_dir),
        ))
    }

    /// Read a CHARACTER window of a cached blob — the text read-back half
    /// of the `$cached:` contract (`file_read(path="$cached:…")`).
    ///
    /// Unlike [`resolve_reference`](Self::resolve_reference) (which digs
    /// for image data), this returns the RAW cached text so the model can
    /// actually read what a large tool produced. Slicing is char-based, so
    /// multi-byte text (中文) never splits mid-character and concatenated
    /// windows reproduce the original exactly.
    ///
    /// Refs are looked up in THIS cache only — a ref from another
    /// session/execution, or one evicted by size/count limits, is an
    /// explicit ERROR, never empty content ("cannot read" must not be
    /// answered as "nothing there").
    pub fn read_cached_window(
        &self,
        reference: &str,
        char_offset: usize,
        char_length: Option<usize>,
    ) -> Result<CachedReadWindow, String> {
        self.read_cached_window_with_caps(
            reference,
            char_offset,
            char_length,
            CACHED_READ_DEFAULT_CHARS,
            CACHED_READ_MAX_BYTES,
        )
    }

    fn unwrap_shell_envelope_parts(raw: &str) -> Option<(Option<String>, String)> {
        let outer = serde_json::from_str::<serde_json::Value>(raw).ok()?;
        let is_shell_envelope = (outer.get("stdout").is_some() || outer.get("stderr").is_some())
            && (outer.get("exit_code").is_some() || outer.get("command").is_some());
        if !is_shell_envelope {
            return None;
        }
        let stdout = outer.get("stdout").and_then(|v| v.as_str()).unwrap_or("");
        let stderr = outer.get("stderr").and_then(|v| v.as_str()).unwrap_or("");
        let exit_prefix = match outer.get("exit_code").and_then(|v| v.as_i64()) {
            Some(code) if code != 0 => format!("[exit_code: {code}]\n"),
            _ => String::new(),
        };
        let stdout_opt = (!stdout.trim().is_empty()).then(|| stdout.to_string());
        let combined = match (!stdout.trim().is_empty(), !stderr.trim().is_empty()) {
            (true, true) => format!("{exit_prefix}{stdout}\n--- stderr ---\n{stderr}"),
            (true, false) => format!("{exit_prefix}{stdout}"),
            (false, true) => format!("{exit_prefix}{stderr}"),
            (false, false) => return None,
        };
        Some((stdout_opt, combined))
    }

    fn unwrap_shell_envelope_payload(raw: &str) -> Option<String> {
        Self::unwrap_shell_envelope_parts(raw).map(|(_, combined)| combined)
    }

    fn read_cached_window_with_caps(
        &self,
        reference: &str,
        char_offset: usize,
        char_length: Option<usize>,
        default_chars: usize,
        max_bytes: usize,
    ) -> Result<CachedReadWindow, String> {
        let key = reference
            .strip_prefix("$cached:")
            .ok_or_else(|| format!("not a $cached: reference: {}", reference))?;
        let entry = self.entries.get(key).ok_or_else(|| {
            format!(
                "Unknown $cached reference '{}' — it was evicted (size/count limits), belongs to another session, or never existed. Re-run the command that produced the original output.",
                reference
            )
        })?;
        let unwrapped = Self::unwrap_shell_envelope_payload(&entry.data);
        let source_data: &str = unwrapped.as_deref().unwrap_or(&entry.data);
        let total_chars = source_data.chars().count();
        if char_offset > total_chars {
            return Err(format!(
                "char_offset {} is beyond the end of the cached content (total_chars {})",
                char_offset, total_chars
            ));
        }
        let requested = char_length
            .unwrap_or(default_chars)
            .clamp(1, CACHED_READ_MAX_CHARS);
        // Dual cap: `requested` bounds chars, the byte budget bounds the
        // UTF-8 payload (CJK is 3 bytes/char). Always admit at least one
        // char so a window can never come back empty while data remains
        // (an empty-but-truncated window would loop the model).
        let mut content = String::new();
        let mut used_bytes = 0usize;
        for ch in source_data.chars().skip(char_offset).take(requested) {
            let ch_bytes = ch.len_utf8();
            if !content.is_empty() && used_bytes + ch_bytes > max_bytes {
                break;
            }
            used_bytes += ch_bytes;
            content.push(ch);
        }
        let returned_chars = content.chars().count();
        let next_offset = if char_offset + returned_chars < total_chars {
            Some(char_offset + returned_chars)
        } else {
            None
        };
        Ok(CachedReadWindow {
            content,
            total_chars,
            returned_chars,
            next_offset,
            content_type: entry.content_type.clone(),
        })
    }

    /// Serve `file_read(path="$cached:…")` from this cache, shaping the
    /// window as a file_read-style tool result. Cached content is NOT a
    /// file: no `state` snapshot is returned, and the message says so —
    /// it must not be passed to file_edit/file_write.
    pub fn file_read_cached(
        &self,
        reference: &str,
        char_offset: usize,
        char_length: Option<usize>,
    ) -> crate::toolkit::ToolOutput {
        self.file_read_cached_for_context(reference, char_offset, char_length, None)
    }

    /// Context-budget-aware variant of [`file_read_cached`](Self::file_read_cached).
    /// On `<= 16K` model windows when `char_length` is omitted, caps default
    /// windows to 6K chars / 18 KiB so unparameterized reads do not push the
    /// prompt over budget, while explicit `char_length` continues to work.
    pub fn file_read_cached_for_context(
        &self,
        reference: &str,
        char_offset: usize,
        char_length: Option<usize>,
        max_context_tokens: Option<usize>,
    ) -> crate::toolkit::ToolOutput {
        let small_ctx_default =
            char_length.is_none() && max_context_tokens.is_some_and(|c| c <= 16_384);
        let (default_chars, max_bytes) = if small_ctx_default {
            (CACHED_READ_SMALL_CTX_CHARS, CACHED_READ_SMALL_CTX_MAX_BYTES)
        } else {
            (CACHED_READ_DEFAULT_CHARS, CACHED_READ_MAX_BYTES)
        };

        match self.read_cached_window_with_caps(
            reference,
            char_offset,
            char_length,
            default_chars,
            max_bytes,
        ) {
            Ok(window) => {
                // Audit parity: a served cached read-back must be visible
                // in logs exactly like a regular tool execution.
                tracing::info!(
                    reference = %reference,
                    char_offset = char_offset,
                    returned_chars = window.returned_chars,
                    total_chars = window.total_chars,
                    "Served $cached read-back via file_read"
                );
                let tail = match window.next_offset {
                    Some(next) => format!(" More exists — continue with char_offset={}.", next),
                    None => " (complete).".to_string(),
                };
                crate::toolkit::ToolOutput::success(serde_json::json!({
                    "reference": reference,
                    "content_type": window.content_type,
                    "total_chars": window.total_chars,
                    "char_offset": char_offset,
                    "returned_chars": window.returned_chars,
                    "content": window.content,
                    "next_char_offset": window.next_offset,
                    "truncated": window.next_offset.is_some(),
                    "message": format!(
                        "Cached tool output, chars {}..{} of {}.{} Cached content is not a file: no state snapshot, and it cannot be edited (do not pass to file_edit/file_write).",
                        char_offset,
                        char_offset + window.returned_chars,
                        window.total_chars,
                        tail
                    ),
                }))
            }
            Err(message) => {
                tracing::warn!(
                    reference = %reference,
                    char_offset = char_offset,
                    "Failed $cached read-back via file_read: {}",
                    message
                );
                crate::toolkit::ToolOutput::error(message)
            }
        }
    }

    /// Search a `$cached:` blob by keyword (`|`-separated OR terms, substring,
    /// or multi-word AND fallback) returning matching JSON records, lines, or snippets.
    pub fn search_cached(
        &self,
        reference: &str,
        query: &str,
        max_matches: Option<usize>,
    ) -> Result<CachedSearchResult, String> {
        let key = reference
            .strip_prefix("$cached:")
            .ok_or_else(|| format!("not a $cached: reference: {}", reference))?;
        let entry = self.entries.get(key).ok_or_else(|| {
            format!(
                "Unknown $cached reference '{}' — it was evicted (size/count limits), belongs to another session, or never existed. Re-run the command that produced the original output.",
                reference
            )
        })?;
        let trimmed = query.trim();
        if trimmed.is_empty() {
            return Err("query must not be empty".to_string());
        }

        // Unwrap shell tool JSON envelopes (`{"command":..., "exit_code":..., "stdout": "..."}`)
        // so `$cached:op:...` / `$cached:obs_shell#...` search parses `stdout` JSON cleanly
        // even when `stderr` or `[exit_code: N]` prefixes are present in the combined payload.
        let envelope_parts = Self::unwrap_shell_envelope_parts(&entry.data);
        let (shell_stdout, unwrapped_payload) = match envelope_parts {
            Some((stdout_opt, combined)) => (stdout_opt, Some(combined)),
            None => (None, None),
        };
        let search_data: &str = unwrapped_payload.as_deref().unwrap_or(&entry.data);
        let parsed_json = shell_stdout
            .as_deref()
            .and_then(|s| serde_json::from_str::<serde_json::Value>(s).ok())
            .or_else(|| serde_json::from_str::<serde_json::Value>(search_data).ok());

        let total_chars = search_data.chars().count();
        let data_lower = search_data.to_lowercase();

        if let Some(ref json) = parsed_json
            && let Some((_, arr)) = Self::collect_primary_records(json)
        {
            let cap = max_matches.unwrap_or(15).clamp(1, 40);
            let hit_indices = Self::match_json_array_indices_ranked(&arr, trimmed);
            if !hit_indices.is_empty() {
                let total_matches = hit_indices.len();
                let mut matches = Vec::new();
                let mut used_bytes = 0usize;
                for idx in hit_indices.into_iter().take(cap) {
                    let rendered = Self::truncate_chars(&arr[idx].to_string(), 800);
                    let item_bytes = rendered.len();
                    if !matches.is_empty() && used_bytes + item_bytes > CACHED_SEARCH_MAX_BYTES {
                        break;
                    }
                    used_bytes += item_bytes;
                    matches.push(CachedSearchMatch {
                        kind: "json_item".to_string(),
                        index: Some(idx),
                        line: None,
                        char_offset: None,
                        content: rendered,
                    });
                }
                let returned_matches = matches.len();
                let truncated = returned_matches < total_matches;
                return Ok(CachedSearchResult {
                    content_type: entry.content_type.clone(),
                    total_chars,
                    total_matches,
                    returned_matches,
                    truncated,
                    matches,
                });
            }
        }

        if search_data.contains('\n') {
            let cap = max_matches.unwrap_or(20).clamp(1, 50);
            let lines: Vec<(usize, &str)> = {
                let mut out = Vec::new();
                let mut char_pos = 0usize;
                for line in search_data.lines() {
                    out.push((char_pos, line));
                    char_pos += line.chars().count() + 1;
                }
                out
            };
            let hit_lines = Self::match_text_lines_ranked(&lines, trimmed);
            let total_matches = hit_lines.len();
            let mut matches = Vec::new();
            let mut used_bytes = 0usize;
            for (line_idx, char_offset, line_str) in hit_lines.into_iter().take(cap) {
                let rendered = Self::render_matched_line_snippet(line_str, trimmed);
                let item_bytes = rendered.len();
                if !matches.is_empty() && used_bytes + item_bytes > CACHED_SEARCH_MAX_BYTES {
                    break;
                }
                used_bytes += item_bytes;
                matches.push(CachedSearchMatch {
                    kind: "line".to_string(),
                    index: None,
                    line: Some(line_idx + 1),
                    char_offset: Some(char_offset),
                    content: rendered,
                });
            }
            let returned_matches = matches.len();
            let truncated = returned_matches < total_matches;
            return Ok(CachedSearchResult {
                content_type: entry.content_type.clone(),
                total_chars,
                total_matches,
                returned_matches,
                truncated,
                matches,
            });
        }

        // Single-line non-array text: prefer exact phrase match before multi-term split.
        let cap = max_matches.unwrap_or(15).clamp(1, 30);
        let spans = if !trimmed.contains('|') {
            let exact = [trimmed.to_lowercase()];
            let exact_spans =
                Self::collect_single_line_match_spans(search_data, &data_lower, &exact);
            if exact_spans.is_empty() {
                let terms = Self::parse_search_terms(trimmed);
                Self::collect_single_line_match_spans(search_data, &data_lower, &terms)
            } else {
                exact_spans
            }
        } else {
            let terms = Self::parse_search_terms(trimmed);
            Self::collect_single_line_match_spans(search_data, &data_lower, &terms)
        };
        let total_matches = spans.len();
        let mut matches = Vec::new();
        let mut used_bytes = 0usize;
        for (char_offset, snippet) in spans.into_iter().take(cap) {
            let item_bytes = snippet.len();
            if !matches.is_empty() && used_bytes + item_bytes > CACHED_SEARCH_MAX_BYTES {
                break;
            }
            used_bytes += item_bytes;
            matches.push(CachedSearchMatch {
                kind: "snippet".to_string(),
                index: None,
                line: None,
                char_offset: Some(char_offset),
                content: snippet,
            });
        }
        let returned_matches = matches.len();
        let truncated = returned_matches < total_matches;
        Ok(CachedSearchResult {
            content_type: entry.content_type.clone(),
            total_chars,
            total_matches,
            returned_matches,
            truncated,
            matches,
        })
    }

    /// Serve `file_read(path="$cached:…", query="…")` as a compact tool result.
    pub fn file_read_cached_search(
        &self,
        reference: &str,
        query: &str,
        max_matches: Option<usize>,
    ) -> crate::toolkit::ToolOutput {
        match self.search_cached(reference, query, max_matches) {
            Ok(res) => {
                tracing::info!(
                    reference = %reference,
                    query = %query,
                    total_matches = res.total_matches,
                    returned_matches = res.returned_matches,
                    "Served $cached search via file_read"
                );
                let hint = if res.total_matches == 0 {
                    "No matches found — try a shorter keyword or paginate with char_offset=0."
                        .to_string()
                } else if res.truncated {
                    format!(
                        "Showing {} of {} matches. Refine `query` to narrow results or pass `char_offset` to inspect surrounding context.",
                        res.returned_matches, res.total_matches
                    )
                } else {
                    format!("All {} matches returned.", res.total_matches)
                };
                crate::toolkit::ToolOutput::success(serde_json::json!({
                    "reference": reference,
                    "query": query.trim(),
                    "content_type": res.content_type,
                    "total_chars": res.total_chars,
                    "match_count": res.total_matches,
                    "returned_matches": res.returned_matches,
                    "truncated": res.truncated,
                    "matches": res.matches,
                    "message": format!(
                        "{} Cached content is not a file: no state snapshot, and it cannot be edited (do not pass to file_edit/file_write).",
                        hint
                    ),
                }))
            }
            Err(message) => {
                tracing::warn!(
                    reference = %reference,
                    query = %query,
                    "Failed $cached search via file_read: {}",
                    message
                );
                crate::toolkit::ToolOutput::error(message)
            }
        }
    }

    /// Extract image/base64 data from a cached result string.
    /// Recursively walks the JSON tree to find base64_data regardless of nesting depth,
    /// so it works for any tool response structure (device get, query, extensions, etc.).
    fn extract_image_data(data: &str, data_dir: &std::path::Path) -> String {
        if let Ok(json) = serde_json::from_str::<serde_json::Value>(data)
            && let Some(found) = Self::find_base64_in_value(&json, data_dir)
        {
            return found;
        }
        // Fallback: return raw data (works for pure base64 or a bare /api/images/ URL,
        // which the downstream vision tool's resolve_image handles directly).
        data.to_string()
    }

    /// Resolve the data dir for internal image lookups.
    /// Mirrors the agent data collector / extension tool normalization.
    fn image_data_dir() -> String {
        neomind_core::paths::data_dir()
            .to_string_lossy()
            .into_owned()
    }

    /// Resolve an internal `/api/images/` URL to raw base64 (no `data:` prefix),
    /// matching the form `find_base64_in_value` returns for its other image sources.
    ///
    /// Lets the `$cached:` reference + auto-inject path feed vision tools from
    /// device/tool results that carry the v0.9.6 URL form instead of base64.
    /// Returns `None` for non-URL input or unresolvable files (missing/too large/
    /// non-image) so the caller keeps searching or falls back.
    fn resolve_api_images_url(url: &str, data_dir: &std::path::Path) -> Option<String> {
        if !url.starts_with("/api/images/") {
            return None;
        }
        let data_url =
            neomind_devices::image_storage::resolve_internal_image_to_data_url(url, data_dir)?;
        // data:<mime>;base64,<b64> → raw <b64> (base64 alphabet has no comma).
        data_url.split(',').nth(1).map(|s| s.to_string())
    }

    /// Recursively search a JSON value for base64 image data.
    /// Priority: base64_data fields > /api/images/ URLs > data:image URLs > large string values.
    fn find_base64_in_value(
        value: &serde_json::Value,
        data_dir: &std::path::Path,
    ) -> Option<String> {
        match value {
            serde_json::Value::Object(map) => {
                // Direct base64_data field (any depth)
                if let Some(b64) = map.get("base64_data").and_then(|v| v.as_str()) {
                    return Some(b64.to_string());
                }
                // data:image URL (extract base64 portion)
                for key in &["latest_value", "data", "image", "content", "url"] {
                    if let Some(s) = map.get(*key).and_then(|v| v.as_str()) {
                        // Internal /api/images/ URL → resolve to raw base64.
                        if let Some(b64) = Self::resolve_api_images_url(s, data_dir) {
                            return Some(b64);
                        }
                        if let Some(b64) = s.strip_prefix("data:image/")
                            && let Some(after_comma) = b64.split(',').nth(1)
                        {
                            return Some(after_comma.to_string());
                        }
                        // Large string likely to be raw base64 image.
                        // Require substantial size (>10KB) and valid base64 alphabet to avoid
                        // false positives on non-image base64 data (certificates, tokens, etc.).
                        if s.len() > 10000
                            && s.len() % 4 <= 1 // base64 length is always 4n, 4n+2, 4n+3
                            && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '+' || c == '/' || c == '=')
                        {
                            return Some(s.to_string());
                        }
                    }
                }
                // Recurse into child values
                for v in map.values() {
                    if let Some(found) = Self::find_base64_in_value(v, data_dir) {
                        return Some(found);
                    }
                }
                None
            }
            serde_json::Value::Array(arr) => {
                for v in arr {
                    if let Some(found) = Self::find_base64_in_value(v, data_dir) {
                        return Some(found);
                    }
                }
                None
            }
            serde_json::Value::String(s) => {
                if let Some(b64) = Self::resolve_api_images_url(s, data_dir) {
                    return Some(b64);
                }
                crate::image_utils::parse_data_image_url(s).map(|image| image.base64.to_string())
            }
            _ => None,
        }
    }

    /// Describe JSON structure without exposing raw base64 content.
    /// Shows field names, types, and sizes instead of actual data.
    fn describe_structure(data: &str) -> String {
        if let Ok(json) = serde_json::from_str::<serde_json::Value>(data) {
            Self::describe_value(&json, 0)
        } else {
            format!("<{} bytes>", data.len())
        }
    }

    /// Generate a smart summary of JSON data preserving key identifiers.
    /// Falls back to structure description if data shape is unrecognized.
    fn smart_json_summary(tool_name: &str, data: &str, max_len: usize) -> String {
        if let Ok(val) = serde_json::from_str::<serde_json::Value>(data) {
            let summary = match tool_name {
                "device" => Self::extract_device_summary(&val),
                "agent" => Self::extract_agent_summary(&val),
                "rule" => Self::extract_rule_summary(&val),
                "message" | "alert" => Self::extract_message_summary(&val),
                "extension" => Self::extract_extension_summary(&val),
                _ => Self::generic_json_summary(&val),
            };
            // Truncate to max_len
            let chars: Vec<char> = summary.chars().collect();
            if chars.len() > max_len {
                format!("{}...", chars[..max_len].iter().collect::<String>())
            } else {
                summary
            }
        } else {
            // Not valid JSON, just truncate
            let s: String = data.chars().take(max_len).collect();
            format!("Preview: {}", s)
        }
    }

    /// Extract device names and IDs from device tool results.
    /// E.g., "6 devices: NE101-Shelf(b62730), NE101-Refrigerator(b65020), ..."
    fn extract_device_summary(val: &serde_json::Value) -> String {
        Self::extract_list_summary(
            val,
            "devices",
            &["name", "device_name"],
            &["id", "device_id"],
            "devices",
        )
    }

    /// Extract agent names and IDs from agent tool results.
    fn extract_agent_summary(val: &serde_json::Value) -> String {
        Self::extract_list_summary(
            val,
            "agents",
            &["name", "agent_name"],
            &["id", "agent_id"],
            "agents",
        )
    }

    /// Extract rule names and IDs from rule tool results.
    fn extract_rule_summary(val: &serde_json::Value) -> String {
        Self::extract_list_summary(val, "rules", &["name"], &["id", "rule_id"], "rules")
    }

    /// Generic list summary extractor.
    /// Looks for an array under `list_key` (or "data"), extracts name+id pairs.
    fn extract_list_summary(
        val: &serde_json::Value,
        list_key: &str,
        name_keys: &[&str],
        id_keys: &[&str],
        label: &str,
    ) -> String {
        let arr = find_json_list(val, list_key);
        if let Some(arr) = arr {
            let count = arr.len();
            let items: Vec<String> = arr
                .iter()
                .take(10)
                .map(|item: &serde_json::Value| {
                    let name = name_keys
                        .iter()
                        .find_map(|k| item.get(*k).and_then(|v| v.as_str()))
                        .unwrap_or("?");
                    let id = id_keys
                        .iter()
                        .find_map(|k| item.get(*k).and_then(|v| v.as_str()))
                        .unwrap_or("?");
                    format!("{}({})", name, id)
                })
                .collect();
            if items.is_empty() {
                return format!("{} {}", count, label);
            }
            let suffix = if count > 10 { ", ..." } else { "" };
            format!("{} {}: {}{}", count, label, items.join(", "), suffix)
        } else {
            Self::describe_value(val, 0)
        }
    }

    /// Extract message/alert titles and IDs from message tool results.
    fn extract_message_summary(val: &serde_json::Value) -> String {
        let arr = find_json_list(val, "messages");
        if let Some(arr) = arr {
            let count = arr.len();
            let items: Vec<String> = arr
                .iter()
                .take(10)
                .map(|item: &serde_json::Value| {
                    let title = item
                        .get("title")
                        .or_else(|| item.get("subject"))
                        .and_then(|v| v.as_str())
                        .unwrap_or("?");
                    let level = item
                        .get("level")
                        .and_then(|v| v.as_str())
                        .map(|l| format!("[{}]", l))
                        .unwrap_or_default();
                    format!("{}{}", title, level)
                })
                .collect();
            if items.is_empty() {
                return format!("{} messages", count);
            }
            let suffix = if count > 10 { ", ..." } else { "" };
            format!("{} messages: {}{}", count, items.join(", "), suffix)
        } else {
            Self::describe_value(val, 0)
        }
    }

    /// Extract extension names, IDs, and state from extension tool results.
    fn extract_extension_summary(val: &serde_json::Value) -> String {
        let arr = find_json_list(val, "extensions");
        if let Some(arr) = arr {
            let count = arr.len();
            let items: Vec<String> = arr
                .iter()
                .take(10)
                .map(|item: &serde_json::Value| {
                    let name = item.get("name").and_then(|v| v.as_str()).unwrap_or("?");
                    let id = item.get("id").and_then(|v| v.as_str()).unwrap_or("?");
                    let state = item
                        .get("state")
                        .and_then(|v| v.as_str())
                        .map(|s| format!(":{}", s))
                        .unwrap_or_default();
                    format!("{}({}){}", name, id, state)
                })
                .collect();
            if items.is_empty() {
                return format!("{} extensions", count);
            }
            let suffix = if count > 10 { ", ..." } else { "" };
            format!("{} extensions: {}{}", count, items.join(", "), suffix)
        } else {
            Self::describe_value(val, 0)
        }
    }

    /// Generic JSON summary: show first N items' key fields.
    fn generic_json_summary(val: &serde_json::Value) -> String {
        match val {
            serde_json::Value::Array(arr) => {
                let count = arr.len();
                if count == 0 {
                    return "[]".to_string();
                }
                // Show first 3 items concisely
                let previews: Vec<String> = arr
                    .iter()
                    .take(3)
                    .map(|item| match item {
                        serde_json::Value::Object(map) => {
                            let fields: Vec<String> = map
                                .iter()
                                .take(3)
                                .map(|(k, v)| {
                                    let vs = match v {
                                        serde_json::Value::String(s) => {
                                            s.chars().take(20).collect::<String>()
                                        }
                                        other => {
                                            other.to_string().chars().take(20).collect::<String>()
                                        }
                                    };
                                    format!("{}={}", k, vs)
                                })
                                .collect();
                            format!("{{{}}}", fields.join(", "))
                        }
                        other => other.to_string().chars().take(60).collect(),
                    })
                    .collect();
                let suffix = if count > 3 {
                    format!(", ... ({} items)", count)
                } else {
                    "".to_string()
                };
                format!("[{}{}]", previews.join(", "), suffix)
            }
            serde_json::Value::Object(map) => {
                let fields: Vec<String> = map
                    .iter()
                    .take(5)
                    .map(|(k, v)| {
                        let vs = match v {
                            serde_json::Value::String(s) if s.len() > 40 => {
                                let end = s.floor_char_boundary(40);
                                format!("{}...", &s[..end])
                            }
                            serde_json::Value::Array(a) => format!("Array({})", a.len()),
                            serde_json::Value::Object(_) => "{...}".to_string(),
                            other => other.to_string(),
                        };
                        format!("{}: {}", k, vs)
                    })
                    .collect();
                format!("{{{}}}", fields.join(", "))
            }
            other => {
                let s = other.to_string();
                s.chars().take(200).collect()
            }
        }
    }

    /// Recursively describe a JSON value's structure.
    fn describe_value(value: &serde_json::Value, depth: usize) -> String {
        if depth > 3 {
            return "{...}".to_string();
        }
        match value {
            serde_json::Value::Object(map) => {
                let fields: Vec<String> = map
                    .iter()
                    .map(|(k, v)| {
                        let val_desc = match v {
                            serde_json::Value::String(s) if s.len() > 100 => {
                                format!("String({} bytes)", s.len())
                            }
                            serde_json::Value::Array(arr) => {
                                format!("Array({} items)", arr.len())
                            }
                            serde_json::Value::Object(_) => Self::describe_value(v, depth + 1),
                            other => {
                                let s = other.to_string();
                                if s.len() > 50 {
                                    let end = s.floor_char_boundary(50);
                                    format!("{}...", &s[..end])
                                } else {
                                    s
                                }
                            }
                        };
                        format!("\"{}\": {}", k, val_desc)
                    })
                    .collect();
                format!("{{{}}}", fields.join(", "))
            }
            serde_json::Value::Array(arr) => {
                if arr.is_empty() {
                    "[]".to_string()
                } else {
                    let first = Self::describe_value(&arr[0], depth + 1);
                    format!("[{}... ({} items)]", first, arr.len())
                }
            }
            serde_json::Value::String(s) if s.len() > 100 => {
                format!("String({} bytes)", s.len())
            }
            other => other.to_string(),
        }
    }

    /// Format bytes as human-readable string.
    fn humanize_bytes(bytes: usize) -> String {
        const KB: usize = 1024;
        const MB: usize = 1024 * KB;
        if bytes >= MB {
            format!("{:.1}MB", bytes as f64 / MB as f64)
        } else if bytes >= KB {
            format!("{:.1}KB", bytes as f64 / KB as f64)
        } else {
            format!("{}B", bytes)
        }
    }

    /// Context-window-aware slimming threshold in UTF-8 bytes.
    /// Smaller context windows slim large payloads earlier so a single tool
    /// call cannot consume the majority of the turn's prompt budget.
    pub fn slim_threshold_for_context(max_context_tokens: usize) -> usize {
        match max_context_tokens {
            0..=16_384 => 12 * 1024,      // 12 KiB (~3K–5K tokens)
            16_385..=32_768 => 24 * 1024, // 24 KiB (~6K–10K tokens)
            32_769..=65_536 => 40 * 1024, // 40 KiB (~10K–16K tokens)
            _ => SLIM_THRESHOLD_BYTES,    // 64 KiB for 128K+
        }
    }

    /// Walk a JSON tree and replace large string values IN PLACE with a
    /// concise summary containing `$cached:` reference, size, and either a
    /// `vision` hint (for images) or an anomaly-first structural digest +
    /// `file_read(query=...)` hint (for text/JSON).
    ///
    /// Returns the number of values slimmed.
    pub fn slim_large_strings_in_json(
        &mut self,
        value: &mut serde_json::Value,
        tool_name: &str,
    ) -> usize {
        let mut count = 0;
        self.slim_value_recursive(value, tool_name, &mut count, SLIM_THRESHOLD_BYTES);
        if count > 0 {
            self.evict_if_needed();
        }
        count
    }

    /// Context-budget-aware slimming for any large tool result:
    /// 1. Never re-slims `file_read(path="$cached:...")` outputs (loop guard).
    /// 2. Slims large leaf strings (`> slim_threshold_for_context(max_ctx)`)
    ///    and embedded images into `$cached:` refs with a bounded anomaly-first
    ///    digest.
    /// 3. Falls back to caching the whole JSON payload when an entire array of
    ///    small objects exceeds the context threshold, preserving top-level
    ///    metadata + `_cached_ref` + `_digest`.
    pub fn slim_tool_result_for_context(
        &mut self,
        value: &mut serde_json::Value,
        tool_name: &str,
        max_context_tokens: usize,
    ) -> usize {
        if tool_name == "file_read"
            && value
                .get("reference")
                .and_then(|v| v.as_str())
                .is_some_and(|r| r.starts_with("$cached:"))
        {
            return 0;
        }

        let threshold = Self::slim_threshold_for_context(max_context_tokens);
        let mut count = 0;
        self.slim_value_recursive(value, tool_name, &mut count, threshold);

        // Pass B: catch oversized structured JSON (e.g. a 200-device array of
        // small objects with no single string exceeding `threshold`).
        if let Ok(serialized) = serde_json::to_string(value)
            && serialized.len() > threshold
        {
            let key = Self::make_cache_key(tool_name, &serialized);
            let size_bytes = serialized.len();
            let cached_ref = format!("$cached:{}", key);
            let digest = Self::build_large_payload_digest(&serialized, DIGEST_MAX_CHARS);
            let cached = CachedLargeResult {
                content_type: "application/json".to_string(),
                data: serialized,
                size_bytes,
                cached_at: chrono::Utc::now().timestamp(),
                seq: next_cache_seq(),
            };
            self.entries.insert(key, cached);

            let mut slim_obj = serde_json::Map::new();
            if let Some(orig) = value.as_object() {
                for meta_key in [
                    "success",
                    "exit_code",
                    "status",
                    "error",
                    "stderr",
                    "suggestion",
                    "usage_hint",
                    "timed_out",
                    "command",
                    "total",
                    "count",
                    "device_id",
                    "metric",
                    "operation_id",
                    "details_ref",
                ] {
                    if let Some(v) = orig.get(meta_key)
                        && (v.is_boolean()
                            || v.is_number()
                            || v.is_null()
                            || v.as_str().is_some_and(|s| s.len() <= 200))
                    {
                        slim_obj.insert(meta_key.to_string(), v.clone());
                    }
                }
            }
            slim_obj.insert(
                "_cached_ref".to_string(),
                serde_json::Value::String(cached_ref.clone()),
            );
            slim_obj.insert("_size_bytes".to_string(), serde_json::json!(size_bytes));
            slim_obj.insert("_digest".to_string(), serde_json::Value::String(digest));
            slim_obj.insert(
                    "_hint".to_string(),
                    serde_json::Value::String(format!(
                        "Large JSON payload ({}) cached as {} — search via file_read(path=\"{}\", query=\"<keyword>\") or paginate via file_read(path=\"{}\", char_offset=0).",
                        Self::humanize_bytes(size_bytes),
                        cached_ref,
                        cached_ref,
                        cached_ref
                    )),
                );
            *value = serde_json::Value::Object(slim_obj);
            count += 1;
        }

        if count > 0 {
            self.evict_if_needed();
        }
        count
    }

    fn is_schema_example_path(path: &str) -> bool {
        path.split(['.', '[', ']', '#'])
            .any(|seg| matches!(seg, "shell_example" | "params_example"))
    }

    fn slim_value_recursive(
        &mut self,
        value: &mut serde_json::Value,
        path: &str,
        count: &mut usize,
        threshold_bytes: usize,
    ) {
        match value {
            serde_json::Value::String(s) => {
                if s.starts_with("data:image/") && !Self::is_schema_example_path(path) {
                    self.cache_and_replace_string(value, path, count);
                } else if (s.contains("data:image/") || s.len() > threshold_bytes)
                    && (s.starts_with('{') || s.starts_with('['))
                {
                    // Stringified-JSON nesting (e.g. shell `stdout`): descend
                    // first so buried `data:image/` leaves become `$cached` image
                    // refs before checking overall byte size against `threshold_bytes`.
                    if s.contains("data:image/")
                        && let Ok(mut inner) = serde_json::from_str::<serde_json::Value>(s.as_str())
                    {
                        let before = *count;
                        self.slim_value_recursive(&mut inner, path, count, threshold_bytes);
                        if *count > before
                            && let Ok(reserialized) = serde_json::to_string(&inner)
                        {
                            *s = reserialized;
                        }
                    }
                    if s.len() > threshold_bytes {
                        self.cache_and_replace_string(value, path, count);
                    }
                } else if s.len() > threshold_bytes {
                    self.cache_and_replace_string(value, path, count);
                }
            }
            serde_json::Value::Object(map) => {
                for (k, v) in map.iter_mut() {
                    let child_path = if path.is_empty() {
                        k.clone()
                    } else {
                        format!("{}.{}", path, k)
                    };
                    self.slim_value_recursive(v, &child_path, count, threshold_bytes);
                }
            }
            serde_json::Value::Array(arr) => {
                for (i, v) in arr.iter_mut().enumerate() {
                    let child_path = format!("{}[{}]", path, i);
                    self.slim_value_recursive(v, &child_path, count, threshold_bytes);
                }
            }
            _ => {}
        }
    }

    fn cache_and_replace_string(
        &mut self,
        value: &mut serde_json::Value,
        path: &str,
        count: &mut usize,
    ) {
        let Some(s) = value.as_str() else {
            return;
        };
        let key = Self::make_cache_key(path, s);
        let (kind, mime) = Self::classify_string(s);
        let bytes = s.len();
        let size_str = Self::humanize_bytes(bytes);
        let cached_ref = format!("$cached:{}", key);

        let content_type = if mime.starts_with("image/") {
            mime.clone()
        } else {
            let detected = Self::detect_content_type(s);
            if detected == "text/plain" {
                mime.clone()
            } else {
                detected
            }
        };

        let summary = if mime.starts_with("image/") {
            format!(
                "{kind} data ({mime}, {size}) cached as {ref} — pass this reference to the `vision` tool's `image` argument to analyze the content.",
                kind = kind,
                mime = mime,
                size = size_str,
                ref = cached_ref
            )
        } else if mime == "application/octet-stream" {
            format!(
                "{kind} ({size}) cached as {ref} — read it back with file_read(path=\"{ref}\", char_offset=0) in char_offset/char_length windows.",
                kind = kind,
                size = size_str,
                ref = cached_ref
            )
        } else {
            let total_chars = s.chars().count();
            let digest = Self::build_large_payload_digest(s, DIGEST_MAX_CHARS);
            format!(
                "{kind} ({size}, {total_chars} chars) cached as {ref} — search via file_read(path=\"{ref}\", query=\"<keyword>\") or paginate via file_read(path=\"{ref}\", char_offset=0).\nDigest: {digest}",
                kind = kind,
                size = size_str,
                total_chars = total_chars,
                ref = cached_ref,
                digest = digest
            )
        };

        let cached = CachedLargeResult {
            content_type,
            data: s.to_string(),
            size_bytes: bytes,
            cached_at: chrono::Utc::now().timestamp(),
            seq: next_cache_seq(),
        };
        self.entries.insert(key, cached);
        *value = serde_json::Value::String(summary);
        *count += 1;
    }

    /// Build a compact, anomaly-first structural digest for a large text or
    /// JSON payload so the model sees counts, anomalies, numeric extrema, and
    /// head/tail samples immediately without spending extra blind reads.
    pub fn build_large_payload_digest(data: &str, max_chars: usize) -> String {
        if max_chars == 0 {
            return String::new();
        }
        let envelope_parts = Self::unwrap_shell_envelope_parts(data);
        let effective: &str = match &envelope_parts {
            Some((Some(stdout), _)) => stdout.as_str(),
            Some((None, combined)) => combined.as_str(),
            None => data,
        };
        if let Ok(json) = serde_json::from_str::<serde_json::Value>(effective) {
            if let Some((array_label, arr)) = Self::collect_primary_records(&json) {
                return Self::truncate_chars(
                    &Self::build_json_array_digest(array_label, &arr),
                    max_chars,
                );
            }
            if let Some((field, prose)) = Self::dominant_prose_field(&json) {
                return Self::build_dominant_prose_digest(&json, field, prose, max_chars);
            }
            return Self::truncate_chars(&Self::generic_json_summary(&json), max_chars);
        }

        // Plain-text / log digest: line count + high-signal error lines + head/tail.
        let mut total_lines = 0usize;
        let mut signal_lines: Vec<String> = Vec::new();
        let mut last_signal_line: Option<String> = None;
        let mut char_pos = 0usize;
        for (idx, line) in effective.lines().enumerate() {
            total_lines += 1;
            let lower = line.to_lowercase();
            let is_signal = [
                "error",
                "fatal",
                "panic",
                "exception",
                "failed",
                "critical",
                "offline",
                "alarm",
                "fault",
                "traceback",
                "overheat",
                "warn",
            ]
            .iter()
            .any(|kw| lower.contains(kw));
            if is_signal {
                let formatted = format!(
                    "L{}@char{}: {}",
                    idx + 1,
                    char_pos,
                    Self::truncate_chars(line.trim(), 140)
                );
                if signal_lines.len() < 5 {
                    signal_lines.push(formatted);
                } else {
                    last_signal_line = Some(formatted);
                }
            }
            char_pos += line.chars().count() + 1;
        }
        if let Some(last) = last_signal_line
            && signal_lines.last() != Some(&last)
        {
            signal_lines.push(last);
        }
        let total_chars = effective.chars().count();
        let mut parts = vec![format!(
            "lines={}, chars={}",
            total_lines.max(1),
            total_chars
        )];
        if !signal_lines.is_empty() {
            parts.push(format!("highlights=[{}]", signal_lines.join(" | ")));
        }
        parts.push(format!("head={:?}", Self::truncate_chars(effective, 180)));
        if total_chars > 220 {
            parts.push(format!("tail={:?}", Self::tail_chars(effective, 240)));
        }
        Self::truncate_chars(&parts.join("; "), max_chars)
    }

    fn dominant_prose_field(value: &serde_json::Value) -> Option<(&'static str, &str)> {
        let obj = value.as_object()?;
        let total_serialized_len = serde_json::to_string(value).map(|s| s.len()).ok()?;
        let max_arr_len = obj
            .values()
            .filter(|v| v.is_array())
            .filter_map(|v| serde_json::to_string(v).ok().map(|s| s.len()))
            .max()
            .unwrap_or(0);
        for key in ["analysis", "summary", "content", "text", "answer"] {
            if let Some(s) = obj.get(key).and_then(|v| v.as_str()) {
                let trimmed = s.trim();
                if trimmed.chars().count() >= 120
                    && trimmed.len().saturating_mul(2) >= total_serialized_len
                    && trimmed.len() >= max_arr_len
                {
                    return Some((key, trimmed));
                }
            }
        }
        None
    }

    fn build_dominant_prose_digest(
        root: &serde_json::Value,
        field: &str,
        prose: &str,
        max_chars: usize,
    ) -> String {
        let mut meta = Vec::new();
        if let Some(obj) = root.as_object() {
            for (k, v) in obj {
                if k == field {
                    continue;
                }
                match v {
                    serde_json::Value::Number(n) => meta.push(format!("{k}={n}")),
                    serde_json::Value::Bool(b) => meta.push(format!("{k}={b}")),
                    serde_json::Value::Array(a) => meta.push(format!("{k}={}", a.len())),
                    serde_json::Value::String(s) if s.chars().count() <= 40 => {
                        meta.push(format!("{k}={s}"));
                    }
                    _ => {}
                }
                if meta.len() >= 4 {
                    break;
                }
            }
        }
        let prefix = if meta.is_empty() {
            format!("{field}=")
        } else {
            format!("{} | {field}=", meta.join(", "))
        };
        let prefix_chars = prefix.chars().count();
        let avail = max_chars.saturating_sub(prefix_chars);
        let prose_chars = prose.chars().count();
        if prose_chars <= avail {
            return format!("{prefix}{prose}");
        }
        if avail < 60 {
            return Self::truncate_chars(&format!("{prefix}{prose}"), max_chars);
        }
        let marker_budget = 24usize;
        let usable = avail.saturating_sub(marker_budget);
        let head_len = (usable * 60) / 100;
        let tail_len = usable.saturating_sub(head_len);
        let omitted = prose_chars.saturating_sub(head_len + tail_len);
        let head: String = prose.chars().take(head_len).collect();
        let tail: String = prose.chars().skip(prose_chars - tail_len).collect();
        Self::truncate_chars(
            &format!("{prefix}{head} ...[+{omitted}]... {tail}"),
            max_chars,
        )
    }

    fn collect_primary_records(
        value: &serde_json::Value,
    ) -> Option<(&'static str, Vec<&serde_json::Value>)> {
        const KNOWN_KEYS: &[&str] = &[
            "devices",
            "agents",
            "rules",
            "messages",
            "alerts",
            "extensions",
            "points",
            "readings",
            "history",
            "values",
            "items",
            "records",
            "logs",
            "events",
            "results",
            "commands",
            "detections",
            "dashboards",
            "transforms",
            "connectors",
            "models",
            "skills",
        ];

        // 1. NeoMind `device list` grouped shape:
        //    { types: [{ type, devices: { list: [...] } }], ungrouped: [...] }
        let grouped_root = value
            .get("data")
            .filter(|d| d.get("types").is_some())
            .unwrap_or(value);
        if let Some(types) = grouped_root.get("types").and_then(|v| v.as_array()) {
            let mut devices: Vec<&serde_json::Value> = Vec::new();
            for group in types {
                if let Some(list) = group
                    .get("devices")
                    .and_then(|d| d.get("list"))
                    .and_then(|l| l.as_array())
                {
                    devices.extend(list.iter());
                } else if let Some(arr) = group.get("devices").and_then(|d| d.as_array()) {
                    devices.extend(arr.iter());
                }
            }
            if let Some(ungrouped) = grouped_root.get("ungrouped").and_then(|v| v.as_array()) {
                devices.extend(ungrouped.iter());
            }
            if !devices.is_empty() {
                return Some(("devices", devices));
            }
        }

        // 2. Direct array at root
        if let Some(arr) = value.as_array() {
            return Some(("items", arr.iter().collect()));
        }

        let obj = value.as_object()?;
        // Prose-dominated payloads (e.g., `vision` results with a long `analysis`
        // and a small/empty `images`/`detections` array) must preserve the prose
        // instead of collapsing to metadata items.
        if Self::dominant_prose_field(value).is_some() {
            return None;
        }

        // 3. Known non-empty array keys (direct or `<key>.list`) on root or `data`
        let mut skipped_subordinate_commands = false;
        for container in [Some(obj), obj.get("data").and_then(|v| v.as_object())]
            .into_iter()
            .flatten()
        {
            for key in KNOWN_KEYS {
                if *key == "commands"
                    && let Some(cmd_val) = container.get("commands")
                {
                    let cmd_len = cmd_val.to_string().len();
                    let sibling_larger = ["metrics", "device"].iter().any(|sib| {
                        container
                            .get(*sib)
                            .is_some_and(|v| v.to_string().len() > cmd_len)
                    });
                    if sibling_larger {
                        skipped_subordinate_commands = true;
                        continue;
                    }
                }
                if let Some(arr) = container.get(*key).and_then(|v| v.as_array())
                    && !arr.is_empty()
                {
                    return Some((key, arr.iter().collect()));
                }
                if let Some(arr) = container
                    .get(*key)
                    .and_then(|v| v.get("list"))
                    .and_then(|l| l.as_array())
                    && !arr.is_empty()
                {
                    return Some((key, arr.iter().collect()));
                }
            }
        }

        if skipped_subordinate_commands {
            return None;
        }
        // 4. Fallback: largest non-empty array recursively up to depth 3
        Self::find_largest_array(value, 0).map(|a| ("items", a.iter().collect()))
    }

    fn find_largest_array(value: &serde_json::Value, depth: usize) -> Option<&[serde_json::Value]> {
        if depth > 3 {
            return None;
        }
        match value {
            serde_json::Value::Array(arr) => (!arr.is_empty()).then_some(arr.as_slice()),
            serde_json::Value::Object(map) => {
                let mut best: Option<&[serde_json::Value]> = None;
                for v in map.values() {
                    if let Some(cand) = Self::find_largest_array(v, depth + 1)
                        && best.is_none_or(|b| cand.len() > b.len())
                    {
                        best = Some(cand);
                    }
                }
                best
            }
            _ => None,
        }
    }

    fn build_json_array_digest(label: &str, arr: &[&serde_json::Value]) -> String {
        if arr.is_empty() {
            return format!("{label}=0 []");
        }
        let mut status_counts: std::collections::BTreeMap<String, usize> =
            std::collections::BTreeMap::new();
        let mut num_min: Option<(f64, String)> = None;
        let mut num_max: Option<(f64, String)> = None;
        let mut first_val: Option<f64> = None;
        let mut last_val: Option<f64> = None;
        let mut abnormal_indices: Vec<usize> = Vec::new();

        for (idx, item) in arr.iter().enumerate() {
            if let Some(obj) = item.as_object() {
                for key in ["status", "state", "level", "severity", "health"] {
                    if let Some(s) = obj.get(key).and_then(|v| v.as_str()) {
                        *status_counts.entry(s.to_string()).or_insert(0) += 1;
                        break;
                    }
                }
                if let Some(v) = obj
                    .get("value")
                    .or_else(|| obj.get("v"))
                    .and_then(|n| n.as_f64())
                {
                    if first_val.is_none() {
                        first_val = Some(v);
                    }
                    last_val = Some(v);
                    let ts = obj
                        .get("timestamp")
                        .or_else(|| obj.get("ts"))
                        .map(|t| t.to_string())
                        .unwrap_or_default();
                    if num_min.as_ref().is_none_or(|(m, _)| v < *m) {
                        num_min = Some((v, ts.clone()));
                    }
                    if num_max.as_ref().is_none_or(|(m, _)| v > *m) {
                        num_max = Some((v, ts));
                    }
                }
            }
            if Self::is_json_item_abnormal(item) {
                abnormal_indices.push(idx);
            }
        }

        let mut parts = vec![format!("{label}={}", arr.len())];
        if !status_counts.is_empty() {
            let mut sorted: Vec<(String, usize)> = status_counts.into_iter().collect();
            sorted.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
            let dist: Vec<String> = sorted
                .into_iter()
                .take(6)
                .map(|(k, c)| format!("{k}:{c}"))
                .collect();
            parts.push(format!("states=[{}]", dist.join(", ")));
        }
        if let (Some((min_v, min_ts)), Some((max_v, max_ts))) = (&num_min, &num_max) {
            let first_s = first_val.map(|v| format!("{v}")).unwrap_or_default();
            let last_s = last_val.map(|v| format!("{v}")).unwrap_or_default();
            let max_note = if max_ts.is_empty() {
                format!("{max_v}")
            } else {
                format!("{max_v}@{max_ts}")
            };
            let min_note = if min_ts.is_empty() {
                format!("{min_v}")
            } else {
                format!("{min_v}@{min_ts}")
            };
            parts.push(format!(
                "range=[min={min_note}, max={max_note}, first={first_s}, last={last_s}]"
            ));
        }
        if !abnormal_indices.is_empty() {
            let rendered: Vec<String> = abnormal_indices
                .iter()
                .take(8)
                .map(|&idx| format!("[idx={idx}] {}", Self::render_compact_item(arr[idx], 110)))
                .collect();
            parts.push(format!(
                "abnormal={}/{}: [{}]",
                abnormal_indices.len(),
                arr.len(),
                rendered.join("; ")
            ));
        }

        let mut sample_indices: Vec<usize> = Vec::new();
        for idx in [
            0,
            1,
            arr.len().saturating_sub(2),
            arr.len().saturating_sub(1),
        ] {
            if idx < arr.len()
                && !sample_indices.contains(&idx)
                && !abnormal_indices.iter().take(8).any(|&a| a == idx)
            {
                sample_indices.push(idx);
            }
        }
        if !sample_indices.is_empty() {
            let samples: Vec<String> = sample_indices
                .into_iter()
                .map(|idx| format!("[idx={idx}] {}", Self::render_compact_item(arr[idx], 95)))
                .collect();
            parts.push(format!("head_tail=[{}]", samples.join("; ")));
        }
        parts.join(" | ")
    }

    fn is_json_item_abnormal(item: &serde_json::Value) -> bool {
        let Some(obj) = item.as_object() else {
            return false;
        };
        for key in ["status", "state", "health"] {
            if let Some(s) = obj.get(key).and_then(|v| v.as_str()) {
                let lower = s.to_lowercase();
                if [
                    "offline",
                    "error",
                    "fault",
                    "failed",
                    "critical",
                    "alert",
                    "alarm",
                    "warning",
                    "warn",
                    "degraded",
                    "unhealthy",
                    "disconnected",
                    "timeout",
                    "triggered",
                    "abnormal",
                    "overheat",
                ]
                .iter()
                .any(|kw| lower.contains(kw))
                {
                    return true;
                }
            }
        }
        for key in ["level", "severity"] {
            if let Some(s) = obj.get(key).and_then(|v| v.as_str()) {
                let lower = s.to_lowercase();
                if ["error", "critical", "fatal", "warn", "warning", "alert"]
                    .iter()
                    .any(|kw| lower.contains(kw))
                {
                    return true;
                }
            }
        }
        for key in ["error", "fault", "alarm", "alert"] {
            if let Some(v) = obj.get(key) {
                match v {
                    serde_json::Value::Bool(true) | serde_json::Value::Object(_) => return true,
                    serde_json::Value::String(s) if !s.trim().is_empty() => return true,
                    _ => {}
                }
            }
        }
        if obj.get("success").and_then(|v| v.as_bool()) == Some(false)
            || obj.get("ok").and_then(|v| v.as_bool()) == Some(false)
            || obj.get("anomaly").and_then(|v| v.as_bool()) == Some(true)
        {
            return true;
        }
        for key in ["name", "id", "message", "description", "reason", "summary"] {
            if let Some(s) = obj.get(key).and_then(|v| v.as_str()) {
                let lower = s.to_lowercase();
                if [
                    "critical",
                    "fault",
                    "overheat",
                    "offline",
                    "error",
                    "alarm",
                    "alert",
                    "failed",
                    "panic",
                    "exception",
                ]
                .iter()
                .any(|kw| lower.contains(kw))
                {
                    return true;
                }
            }
        }
        false
    }

    fn render_compact_item(item: &serde_json::Value, max_chars: usize) -> String {
        if let Some(obj) = item.as_object() {
            let mut fields = Vec::new();
            for key in [
                "id",
                "device_id",
                "name",
                "status",
                "state",
                "level",
                "severity",
                "type",
                "device_type",
                "value",
                "v",
                "error",
                "message",
            ] {
                if let Some(v) = obj.get(key) {
                    let vs = match v {
                        serde_json::Value::String(s) => Self::truncate_chars(s, 36),
                        other => Self::truncate_chars(&other.to_string(), 24),
                    };
                    fields.push(format!("{key}={vs}"));
                }
            }
            if !fields.is_empty() {
                return Self::truncate_chars(&fields.join(", "), max_chars);
            }
        }
        Self::truncate_chars(&item.to_string(), max_chars)
    }

    pub(crate) fn parse_search_terms(query: &str) -> Vec<String> {
        let mut terms = Vec::new();
        for raw in query
            .split(|c: char| c.is_whitespace() || matches!(c, '|' | ',' | ';' | '，' | '；' | '、'))
        {
            let cleaned = raw
                .trim_matches(|c: char| {
                    matches!(
                        c,
                        ',' | ';' | ':' | '.' | '"' | '\'' | '(' | ')' | '[' | ']' | '`'
                    )
                })
                .to_lowercase();
            if !cleaned.is_empty() && !terms.contains(&cleaned) {
                terms.push(cleaned);
            }
        }
        terms
    }

    fn count_matched_tokens(haystack_lower: &str, tokens: &[String]) -> usize {
        tokens
            .iter()
            .filter(|tok| haystack_lower.contains(tok.as_str()))
            .count()
    }

    fn match_json_array_indices_ranked(arr: &[&serde_json::Value], query: &str) -> Vec<usize> {
        let lowered: Vec<String> = arr
            .iter()
            .map(|item| item.to_string().to_lowercase())
            .collect();
        if query.contains('|') {
            let clauses: Vec<String> = query
                .split('|')
                .map(|t| t.trim().to_lowercase())
                .filter(|t| !t.is_empty())
                .collect();
            return lowered
                .iter()
                .enumerate()
                .filter_map(|(idx, s)| {
                    clauses
                        .iter()
                        .any(|c| s.contains(c.as_str()))
                        .then_some(idx)
                })
                .collect();
        }
        let phrase = query.trim().to_lowercase();
        let exact: Vec<usize> = lowered
            .iter()
            .enumerate()
            .filter_map(|(idx, s)| s.contains(phrase.as_str()).then_some(idx))
            .collect();
        if !exact.is_empty() {
            return exact;
        }
        let tokens = Self::parse_search_terms(query);
        if tokens.len() <= 1 {
            if let Some(tok) = tokens.first() {
                return lowered
                    .iter()
                    .enumerate()
                    .filter_map(|(idx, s)| s.contains(tok.as_str()).then_some(idx))
                    .collect();
            }
            return Vec::new();
        }
        let and_hits: Vec<usize> = lowered
            .iter()
            .enumerate()
            .filter_map(|(idx, s)| {
                tokens
                    .iter()
                    .all(|tok| s.contains(tok.as_str()))
                    .then_some(idx)
            })
            .collect();
        if !and_hits.is_empty() {
            return and_hits;
        }
        let mut scored: Vec<(usize, usize)> = lowered
            .iter()
            .enumerate()
            .filter_map(|(idx, s)| {
                let count = Self::count_matched_tokens(s, &tokens);
                (count > 0).then_some((idx, count))
            })
            .collect();
        scored.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        scored.into_iter().map(|(idx, _)| idx).collect()
    }

    fn match_text_lines_ranked<'a>(
        lines: &'a [(usize, &'a str)],
        query: &str,
    ) -> Vec<(usize, usize, &'a str)> {
        if query.contains('|') {
            let clauses: Vec<String> = query
                .split('|')
                .map(|t| t.trim().to_lowercase())
                .filter(|t| !t.is_empty())
                .collect();
            return lines
                .iter()
                .enumerate()
                .filter_map(|(line_idx, (char_offset, line))| {
                    let lower = line.to_lowercase();
                    clauses
                        .iter()
                        .any(|c| lower.contains(c.as_str()))
                        .then_some((line_idx, *char_offset, *line))
                })
                .collect();
        }
        let phrase = query.trim().to_lowercase();
        let exact: Vec<(usize, usize, &'a str)> = lines
            .iter()
            .enumerate()
            .filter_map(|(line_idx, (char_offset, line))| {
                line.to_lowercase().contains(phrase.as_str()).then_some((
                    line_idx,
                    *char_offset,
                    *line,
                ))
            })
            .collect();
        if !exact.is_empty() {
            return exact;
        }
        let tokens = Self::parse_search_terms(query);
        if tokens.len() <= 1 {
            if let Some(tok) = tokens.first() {
                return lines
                    .iter()
                    .enumerate()
                    .filter_map(|(line_idx, (char_offset, line))| {
                        line.to_lowercase().contains(tok.as_str()).then_some((
                            line_idx,
                            *char_offset,
                            *line,
                        ))
                    })
                    .collect();
            }
            return Vec::new();
        }
        let and_hits: Vec<(usize, usize, &'a str)> = lines
            .iter()
            .enumerate()
            .filter_map(|(line_idx, (char_offset, line))| {
                let lower = line.to_lowercase();
                tokens
                    .iter()
                    .all(|tok| lower.contains(tok.as_str()))
                    .then_some((line_idx, *char_offset, *line))
            })
            .collect();
        if !and_hits.is_empty() {
            return and_hits;
        }
        let mut scored: Vec<(usize, usize, &'a str, usize)> = lines
            .iter()
            .enumerate()
            .filter_map(|(line_idx, (char_offset, line))| {
                let lower = line.to_lowercase();
                let count = Self::count_matched_tokens(&lower, &tokens);
                (count > 0).then_some((line_idx, *char_offset, *line, count))
            })
            .collect();
        scored.sort_by(|a, b| b.3.cmp(&a.3).then_with(|| a.0.cmp(&b.0)));
        scored
            .into_iter()
            .map(|(line_idx, char_offset, line, _)| (line_idx, char_offset, line))
            .collect()
    }

    fn render_matched_line_snippet(line_str: &str, query: &str) -> String {
        if line_str.chars().count() <= 400 {
            return line_str.to_string();
        }
        let lower = line_str.to_lowercase();
        let terms = if query.contains('|') {
            let mut or_terms: Vec<String> = query
                .split('|')
                .map(|part| part.trim().to_lowercase())
                .filter(|part| !part.is_empty())
                .collect();
            if or_terms.iter().any(|t| lower.contains(t.as_str())) {
                or_terms
            } else {
                or_terms.extend(Self::parse_search_terms(query));
                or_terms
            }
        } else {
            let q_lower = query.to_lowercase();
            if lower.contains(&q_lower) {
                vec![q_lower]
            } else {
                Self::parse_search_terms(query)
            }
        };
        if let Some((_, snippet)) =
            Self::collect_single_line_match_spans_with_radius(line_str, &lower, &terms, 200)
                .into_iter()
                .next()
        {
            return snippet;
        }
        Self::truncate_chars(line_str, 400)
    }

    fn collect_single_line_match_spans(
        data: &str,
        data_lower: &str,
        terms: &[String],
    ) -> Vec<(usize, String)> {
        Self::collect_single_line_match_spans_with_radius(data, data_lower, terms, 160)
    }

    fn collect_single_line_match_spans_with_radius(
        data: &str,
        data_lower: &str,
        terms: &[String],
        half_window: usize,
    ) -> Vec<(usize, String)> {
        let mut byte_positions: Vec<usize> = Vec::new();
        for term in terms {
            if term.is_empty() {
                continue;
            }
            for (pos, _) in data_lower.match_indices(term.as_str()) {
                byte_positions.push(pos);
            }
        }
        if byte_positions.is_empty() {
            return Vec::new();
        }
        byte_positions.sort_unstable();
        byte_positions.dedup();

        // Map `data_lower` byte positions back to original character indices in
        // a single O(N) pass so Unicode case-expansion (`'İ'` 2→3 bytes,
        // `'K'` 3→1 byte) never shifts match spans and many hits remain O(N).
        let mut orig_char_bytes = Vec::with_capacity(data.len() / 2 + 2);
        let mut matched_orig_chars = Vec::with_capacity(byte_positions.len());
        let mut cur_lower_byte = 0usize;
        let mut pos_idx = 0usize;

        for (orig_char_idx, (orig_byte, ch)) in data.char_indices().enumerate() {
            orig_char_bytes.push(orig_byte);
            let lower_char_bytes: usize = ch.to_lowercase().map(|lc| lc.len_utf8()).sum();
            let lower_char_end = cur_lower_byte + lower_char_bytes;
            while pos_idx < byte_positions.len() && byte_positions[pos_idx] < lower_char_end {
                matched_orig_chars.push(orig_char_idx);
                pos_idx += 1;
            }
            cur_lower_byte = lower_char_end;
        }
        let total_chars = orig_char_bytes.len();
        orig_char_bytes.push(data.len());
        while pos_idx < byte_positions.len() && total_chars > 0 {
            matched_orig_chars.push(total_chars - 1);
            pos_idx += 1;
        }

        let mut snippets = Vec::new();
        let mut last_end_char: Option<usize> = None;
        for match_char in matched_orig_chars {
            if last_end_char.is_some_and(|prev_end| match_char < prev_end) {
                continue;
            }
            let win_len = half_window.saturating_mul(2);
            let mut win_start_char = match_char.saturating_sub(half_window);
            let mut win_end_char = (win_start_char + win_len).min(total_chars);
            if win_end_char == total_chars && total_chars > win_len {
                win_start_char = total_chars - win_len;
                win_end_char = total_chars;
            }
            let snippet =
                data[orig_char_bytes[win_start_char]..orig_char_bytes[win_end_char]].to_string();
            last_end_char = Some(win_end_char);
            snippets.push((win_start_char, snippet));
        }
        snippets
    }

    fn truncate_chars(s: &str, max_chars: usize) -> String {
        if s.chars().count() <= max_chars {
            return s.to_string();
        }
        if max_chars <= 3 {
            return s.chars().take(max_chars).collect();
        }
        let mut out: String = s.chars().take(max_chars - 3).collect();
        out.push_str("...");
        out
    }

    fn tail_chars(s: &str, max_chars: usize) -> String {
        let total = s.chars().count();
        if total <= max_chars {
            return s.to_string();
        }
        let skip = total - max_chars;
        s.chars().skip(skip).collect()
    }

    /// Classify a large string into (kind, mime) for the summary.
    fn classify_string(s: &str) -> (&'static str, String) {
        if let Some(rest) = s.strip_prefix("data:image/") {
            let subtype = rest.split(';').next().unwrap_or("jpeg");
            let canonical = crate::image_utils::normalize_mime_subtype(subtype)
                .map(|s| s.to_string())
                .unwrap_or_else(|| format!("image/{}", subtype));
            ("Image", canonical)
        } else if s.len() > 10_000 && Self::looks_like_base64(s) {
            ("Large base64 data", "application/octet-stream".to_string())
        } else {
            ("Large string data", "text/plain".to_string())
        }
    }

    /// Build a deterministic, readable cache key.
    /// Format: `<path>#<8-hex-content-hash>` — path makes it debuggable,
    /// hash makes it unique per distinct payload (so two different images
    /// at the same JSON path don't collide).
    fn make_cache_key(path: &str, data: &str) -> String {
        use std::collections::hash_map::DefaultHasher;
        use std::hash::{Hash, Hasher};
        let mut hasher = DefaultHasher::new();
        data.hash(&mut hasher);
        let hash = format!("{:016x}", hasher.finish());
        // Sanitize path — replace characters that would mangle `$cached:` parsing.
        // The resolver splits on `:` so any `:` in path must be replaced.
        let safe_path = path.replace(':', "_");
        format!("{}#{}", safe_path, &hash[..8])
    }
}

/// Unified internal state for the agent.
/// Combines session state with LLM readiness and other runtime state.
#[derive(Clone)]
pub struct AgentInternalState {
    /// Session ID
    pub session_id: String,
    /// Whether LLM is ready
    pub llm_ready: bool,
    /// Session state
    pub session: SessionState,
    /// Message history for this session
    pub memory: Vec<AgentMessage>,
    /// Cache for large tool results (images, base64) that must not enter LLM context
    pub large_data_cache: LargeDataCache,
    /// Session-level tool result cache for deduplication across turns.
    /// Shared via Arc<RwLock<>> so streaming code can access it concurrently.
    pub tool_result_cache: std::sync::Arc<tokio::sync::RwLock<super::streaming::ToolResultCache>>,
    /// Cached compaction: (message_count_at_cache_time, max_tokens, compacted_messages)
    /// Invalidated when messages change or max_tokens differs.
    pub compaction_cache: Option<(usize, usize, Vec<AgentMessage>)>,
    /// Exclusive upper bound (in full `memory` index space) of the prefix whose
    /// older tool observations are currently frozen under reversible masking.
    /// Advanced strictly in batches on >65% history budget watermarks so the
    /// active prompt prefix stays byte-identical between watermarks.
    pub observation_mask_up_to: usize,
    /// Cross-turn task continuity (G2): goal/object/evidence steps; Continue
    /// must not replay completed writes. Loop halts (G3) mark Halted, never Completed.
    pub task_state: super::task_continuity::TaskState,
    /// When true, disk ledger could not be trusted (deserialize/load fail).
    /// Mutating tools fail closed — never treat empty memory as authoritative.
    /// Durable persist is refused until explicit clear/recover so empty memory
    /// cannot overwrite the on-disk failure.
    pub op_ledger_untrusted: bool,
    /// Last successfully committed op-ledger generation (restored from disk).
    /// Each durable commit bumps this and embeds it in
    /// [`super::task_continuity::PersistedOpLedger::version`].
    pub op_ledger_version: u64,
    /// Bumped on explicit history clear. Stale stream `persist_history` /
    /// turn-start snapshots that observed an older generation must not
    /// rewrite history or the op ledger after clear.
    pub history_generation: u64,
    /// Optional durable sink. Production SessionManager always wires one;
    /// unit tests may leave `None` (no crash-window coverage required).
    pub op_ledger_commit: Option<std::sync::Arc<dyn super::task_continuity::OpLedgerCommit>>,
    /// Turn ID when a catastrophic host-mutation confirmation was requested
    /// (turn-scoped TTL: expires if not confirmed on the immediately following turn).
    pub pending_host_mutation_turn: Option<u64>,
    /// Pre-accept snapshot for the latest [`Self::accept_user_message`].
    /// Cleared when turn-start history save succeeds; applied on save failure
    /// so client `rejected` ≡ server state (no duplicate user msg / auth consume).
    pending_accept_rollback: Option<AcceptRollback>,
}

impl std::fmt::Debug for AgentInternalState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AgentInternalState")
            .field("session_id", &self.session_id)
            .field("llm_ready", &self.llm_ready)
            .field("session", &self.session)
            .field("memory_len", &self.memory.len())
            .field("large_data_cache", &self.large_data_cache)
            .field("compaction_cache_is_some", &self.compaction_cache.is_some())
            .field("observation_mask_up_to", &self.observation_mask_up_to)
            .field("task_state", &self.task_state)
            .field("op_ledger_untrusted", &self.op_ledger_untrusted)
            .field("op_ledger_version", &self.op_ledger_version)
            .field("history_generation", &self.history_generation)
            .field(
                "pending_host_mutation_turn",
                &self.pending_host_mutation_turn,
            )
            .field(
                "op_ledger_commit",
                &self.op_ledger_commit.as_ref().map(|_| "Some"),
            )
            .field(
                "pending_accept_rollback",
                &self.pending_accept_rollback.is_some(),
            )
            .finish()
    }
}

/// Immutable call-site context for one accepted user Turn.
///
/// Created only by [`AgentInternalState::accept_user_message`] under the same
/// lock as message save + Turn alloc + authorization apply. Streams receive
/// this **by value** — never via shared hop fields on `AgentInternalState`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AcceptedTurnContext {
    /// Turn ID allocated for this user message (tool-gate call-site).
    pub call_site_turn: u64,
}

/// Pre-[`AgentInternalState::accept_user_message`] snapshot so a failed
/// turn-start history save can restore memory / Turn / auth exactly.
///
/// Bound to history generation and the accept's `call_site_turn`.
/// [`AgentInternalState::clear_memory`] invalidates the pending token; rollback
/// also refuses when generation/Turn no longer match so a clear mid-flight
/// never restores pre-clear ops/auth.
#[derive(Debug, Clone)]
struct AcceptRollback {
    memory_len: usize,
    observation_mask_up_to: usize,
    message_count: usize,
    task_state: super::task_continuity::TaskState,
    /// [`AgentInternalState::history_generation`] at accept time.
    history_generation: u64,
    /// Turn allocated by this accept (`note_user_turn`).
    call_site_turn: u64,
}

impl AgentInternalState {
    /// Create a new internal state.
    pub fn new(session_id: String) -> Self {
        let session = SessionState::new(session_id.clone());
        Self {
            session_id,
            llm_ready: false,
            session,
            memory: Vec::new(),
            large_data_cache: LargeDataCache::new(),
            tool_result_cache: std::sync::Arc::new(tokio::sync::RwLock::new(
                super::streaming::ToolResultCache::new(std::time::Duration::from_secs(300)),
            )),
            compaction_cache: None,
            observation_mask_up_to: 0,
            task_state: super::task_continuity::TaskState::default(),
            op_ledger_untrusted: false,
            op_ledger_version: 0,
            history_generation: 0,
            op_ledger_commit: None,
            pending_host_mutation_turn: None,
            pending_accept_rollback: None,
        }
    }

    /// Wire (or clear) the durable op-ledger commit sink.
    pub fn set_op_ledger_commit(
        &mut self,
        commit: Option<std::sync::Arc<dyn super::task_continuity::OpLedgerCommit>>,
    ) {
        self.op_ledger_commit = commit;
    }

    /// Mark ledger untrusted after deserialize/load failure (fail closed).
    pub fn mark_op_ledger_untrusted(&mut self) {
        self.op_ledger_untrusted = true;
    }

    /// Persist current sanitized op ledger via the wired commit sink.
    ///
    /// Bumps [`Self::op_ledger_version`] and embeds it so the store can reject
    /// stale snapshots. Refuses entirely when untrusted (empty memory must not
    /// overwrite a failed on-disk ledger). `Ok(())` when no sink is configured
    /// (test agents). `Err` on serialize or sink failure — write-intent callers
    /// must fail closed.
    pub fn commit_op_ledger_now(&mut self) -> Result<(), String> {
        if self.op_ledger_untrusted {
            return Err("op ledger untrusted — durable persist refused until clear/recover".into());
        }
        let Some(commit) = self.op_ledger_commit.as_ref() else {
            return Ok(());
        };
        self.op_ledger_version = self.op_ledger_version.saturating_add(1);
        let mut snap = self.task_state.snapshot_op_ledger();
        snap.version = self.op_ledger_version;
        let bytes = serde_json::to_vec(&snap).map_err(|e| {
            // Roll back the bump so a serialize failure can retry at the same gen.
            self.op_ledger_version = self.op_ledger_version.saturating_sub(1);
            format!("serialize op ledger: {e}")
        })?;
        match commit.commit(&bytes) {
            Ok(()) => Ok(()),
            Err(e) => {
                self.op_ledger_version = self.op_ledger_version.saturating_sub(1);
                Err(e)
            }
        }
    }

    /// Best-effort terminal persist after a mutating tool settles.
    pub fn persist_op_ledger_terminal_best_effort(&mut self) {
        if self.op_ledger_untrusted {
            return;
        }
        if let Err(e) = self.commit_op_ledger_now() {
            tracing::warn!(
                session_id = %self.session_id,
                error = %e,
                "Failed to persist op ledger terminal state after side-effect tool"
            );
        }
    }

    /// After Prepared→Running: durable-commit write intent before the tool.
    ///
    /// On failure marks the op Failed (releases the lease) and returns Err so
    /// the stream path does **not** execute the side-effect tool.
    pub fn persist_write_intent_or_fail_closed(
        &mut self,
        operation_id: &str,
    ) -> Result<(), String> {
        if self.op_ledger_untrusted {
            self.task_state.complete_operation_failed(
                operation_id,
                super::task_continuity::StructuredResult::with_body(
                    false,
                    "op ledger untrusted",
                    super::task_continuity::OP_LEDGER_UNTRUSTED_MESSAGE,
                    None,
                ),
            );
            // Do NOT durable-commit: empty/untrusted memory must not overwrite
            // the on-disk failure (explicit clear/recover only).
            return Err(super::task_continuity::OP_LEDGER_UNTRUSTED_MESSAGE.into());
        }
        match self.commit_op_ledger_now() {
            Ok(()) => Ok(()),
            Err(e) => {
                let msg = format!(
                    "{}: {e}",
                    super::task_continuity::WRITE_INTENT_COMMIT_FAILED_PREFIX
                );
                self.task_state.complete_operation_failed(
                    operation_id,
                    super::task_continuity::StructuredResult::with_body(
                        false,
                        "durable write-intent commit failed",
                        msg.clone(),
                        None,
                    ),
                );
                // Best-effort: record the Failed terminal if the sink recovers.
                let _ = self.commit_op_ledger_now();
                Err(msg)
            }
        }
    }

    /// Mutating write gate + durable write-intent commit (fail closed).
    ///
    /// Replaces bare [`super::task_continuity::evaluate_mutating_gate`] on
    /// stream paths that may execute side-effect tools.
    pub fn evaluate_mutating_gate_durable(
        &mut self,
        tool_name: &str,
        arguments: &serde_json::Value,
        write_fingerprint: &str,
        stream_owner: Option<&str>,
        call_site_turn: u64,
    ) -> super::task_continuity::MutatingGateOutcome {
        use super::task_continuity::MutatingGateOutcome;
        if self.op_ledger_untrusted {
            return MutatingGateOutcome::Block {
                message: super::task_continuity::OP_LEDGER_UNTRUSTED_MESSAGE.into(),
                confirm: None,
            };
        }
        match super::task_continuity::evaluate_mutating_gate(
            &mut self.task_state,
            tool_name,
            arguments,
            write_fingerprint,
            stream_owner,
            call_site_turn,
        ) {
            MutatingGateOutcome::Proceed { operation_id } => {
                match self.persist_write_intent_or_fail_closed(&operation_id) {
                    Ok(()) => MutatingGateOutcome::Proceed { operation_id },
                    Err(message) => MutatingGateOutcome::Block {
                        message,
                        confirm: None,
                    },
                }
            }
            other => other,
        }
    }

    /// Update LLM readiness.
    pub fn set_llm_ready(&mut self, ready: bool) {
        self.llm_ready = ready;
    }

    /// Touch the session (update activity).
    pub fn touch(&mut self) {
        self.session.touch();
    }

    /// Atomically accept a user message: save + allocate Turn + apply
    /// authorization + attach content nodes under one lock, returning an
    /// immutable [`AcceptedTurnContext`] for the stream / tool gate.
    ///
    /// Every Unknown re-run grant **consumes a confirm request**:
    /// - Button / structured submit → validate + consume by `request_id`
    /// - Plain-text confirm phrase → only when exactly one valid pending
    ///   confirm exists, then consume that request
    /// - No request / expired / already consumed / incomplete structured
    ///   fields → refuse (no op-level Unique-Unknown grant fallback)
    ///
    /// `content_nodes` travels with this message (same pattern as
    /// `authorization`) — never via a shared pending hop on agent state.
    /// When `Some`, nodes+version overwrite any nodes already on `message`.
    pub fn accept_user_message(
        &mut self,
        message: AgentMessage,
        authorization: Option<super::task_continuity::AuthorizeNewOpSubmit>,
        content_nodes: Option<(Vec<Value>, u32)>,
    ) -> AcceptedTurnContext {
        let mut message = message;
        debug_assert_eq!(
            message.role, "user",
            "accept_user_message is for user Turns only"
        );
        // Capture pre-accept memory/auth + generation; Turn id filled after
        // note_user_turn so rollback can refuse a stale (cleared / later) accept.
        let snap_memory_len = self.memory.len();
        let snap_mask_up_to = self.observation_mask_up_to;
        let snap_message_count = self.session.message_count;
        let snap_task_state = self.task_state.clone();
        let snap_generation = self.history_generation;
        if let Some((nodes, ver)) = content_nodes {
            message.content_nodes = Some(nodes);
            message.content_version = Some(ver);
        }
        // Round 1: every user message is a Turn; do not invent SetGoal /
        // re-execute from utterance length or phrase whitelists.
        let call_site_turn = self.task_state.note_user_turn();
        match authorization {
            Some(submit)
                if !submit.request_id.is_empty()
                    && !submit.prior_operation_id.is_empty()
                    && !submit.write_fingerprint.is_empty() =>
            {
                match self.task_state.submit_confirm_request(&submit, None) {
                    Ok((op_id, fp)) => {
                        let _ = self.task_state.apply_directive(
                            super::task_continuity::TaskDirective::AuthorizeNewOperation {
                                prior_operation_id: Some(op_id),
                                write_fingerprint: Some(fp),
                            },
                        );
                    }
                    Err(reason) => {
                        // Visible reject — never silent "message accepted, no grant".
                        self.task_state.pending_system_notes.push(format!(
                            "Authorization was not applied ({reason}). The write was not re-authorized."
                        ));
                        if reason == "confirm_request_not_found" && !submit.request_id.is_empty() {
                            self.task_state.confirm_lifecycle_notices.push(
                                super::task_continuity::ConfirmLifecycleNotice::Removed {
                                    request_id: submit.request_id.clone(),
                                    reason: super::task_continuity::ConfirmRemoveReason::Rejected,
                                },
                            );
                        }
                    }
                }
            }
            Some(_) => {
                // Incomplete structured fields — refuse visibly. Do not fall
                // through to phrase or Unique-Unknown grant.
                self.task_state.pending_system_notes.push(
                    "Authorization was not applied (incomplete_authorization_target). The write was not re-authorized."
                        .into(),
                );
            }
            None => {
                self.task_state
                    .expire_confirm_requests(super::task_continuity::TaskState::now_ms());
                let content = message.content.as_ref();
                if super::task_continuity::is_authorize_new_operation_phrase(content) {
                    // Phrase only when exactly one valid pending confirm;
                    // consume it — never grant from Unknown ops alone.
                    if let Ok((op_id, fp)) = self.task_state.consume_unique_pending_confirm(None) {
                        let _ = self.task_state.apply_directive(
                            super::task_continuity::TaskDirective::AuthorizeNewOperation {
                                prior_operation_id: Some(op_id),
                                write_fingerprint: Some(fp),
                            },
                        );
                    }
                } else if let Some(directive) =
                    super::task_continuity::parse_user_directive(content)
                {
                    let _ = self.task_state.apply_directive(directive);
                } else {
                    // A brand-new ordinary user request supersedes a previously
                    // cancelled task so future mutating writes in this session
                    // are not permanently blocked by `TaskStatus::Cancelled`, and
                    // invalidates stale failed workspace shell runs so users can
                    // re-run scripts after external fixes.
                    self.task_state.resume_from_cancelled_for_new_turn();
                    self.task_state.invalidate_failed_shell_operations();
                }
            }
        }
        self.memory.push(message);
        self.session.increment_messages();
        self.pending_accept_rollback = Some(AcceptRollback {
            memory_len: snap_memory_len,
            observation_mask_up_to: snap_mask_up_to,
            message_count: snap_message_count,
            task_state: snap_task_state,
            history_generation: snap_generation,
            call_site_turn,
        });
        AcceptedTurnContext { call_site_turn }
    }

    /// Drop the pending accept snapshot after turn-start history save succeeds.
    pub fn clear_pending_accept_rollback(&mut self) {
        self.pending_accept_rollback = None;
    }

    /// Restore memory / Turn / auth to the pre-accept snapshot (save failure).
    ///
    /// Applies only when the snapshot is still current: same
    /// [`Self::history_generation`] and `call_site_turn == turn_count`. After
    /// [`Self::clear_memory`] the pending token is cleared and generation
    /// advances — rollback must not revive pre-clear state.
    ///
    /// Also clears chat `user_image*` large-data entries so a multimodal retry
    /// does not keep a half-applied accept cache. Returns whether a snapshot
    /// was applied.
    pub fn rollback_pending_accept(&mut self) -> bool {
        let Some(snap) = self.pending_accept_rollback.take() else {
            return false;
        };
        if snap.history_generation != self.history_generation
            || snap.call_site_turn != self.task_state.turn_count
        {
            tracing::debug!(
                session_id = %self.session_id,
                snap_generation = snap.history_generation,
                live_generation = self.history_generation,
                snap_turn = snap.call_site_turn,
                live_turn = self.task_state.turn_count,
                "accept rollback refused — snapshot not current (cleared or superseded)"
            );
            return false;
        }
        self.memory.truncate(snap.memory_len);
        self.observation_mask_up_to = snap.observation_mask_up_to.min(snap.memory_len);
        self.session.message_count = snap.message_count;
        self.task_state = snap.task_state;
        self.compaction_cache = None;
        self.large_data_cache.clear_user_images();
        true
    }

    /// Push a message to the memory.
    ///
    /// User messages go through [`Self::accept_user_message`] with no host
    /// authorization / content-nodes arg (nodes already on `message` are kept;
    /// phrase may still consume a unique pending confirm). Prefer
    /// `accept_user_message` when a stream needs the returned
    /// [`AcceptedTurnContext`].
    pub fn push_message(&mut self, message: AgentMessage) {
        if message.role == "user" {
            let _ = self.accept_user_message(message, None, None);
            return;
        }
        self.memory.push(message);
        self.session.increment_messages();
    }

    /// Persist the final End goal snapshot onto this turn's last assistant
    /// message (after the latest user). History reload reads these fields
    /// as-is — never recomputes from live [`Self::task_state`].
    ///
    /// When cancel/fail ends the turn **before** any assistant row exists,
    /// creates a minimal terminal assistant record so reload keeps the panel
    /// status (live End alone would otherwise be lost).
    pub fn stamp_final_goal_on_last_assistant(
        &mut self,
        goal_status: super::task_continuity::SystemGoalStatus,
        end_reason: super::task_continuity::StreamEndReason,
    ) {
        let last_user_idx = self.memory.iter().rposition(|m| m.role == "user");
        let start = last_user_idx.map(|i| i + 1).unwrap_or(0);
        if let Some(msg) = self.memory[start..]
            .iter_mut()
            .rev()
            .find(|m| m.role == "assistant")
        {
            msg.goal_status = Some(goal_status);
            msg.end_reason = Some(end_reason);
            return;
        }
        let content = match end_reason {
            super::task_continuity::StreamEndReason::Interrupted
            | super::task_continuity::StreamEndReason::Cancelled => "[Interrupted]",
            super::task_continuity::StreamEndReason::Timeout => "[Timeout]",
            super::task_continuity::StreamEndReason::Error => "[Error]",
            super::task_continuity::StreamEndReason::CannotContinue => "[Cannot continue]",
            super::task_continuity::StreamEndReason::Normal => "",
        };
        let mut terminal = AgentMessage::assistant(content);
        terminal.goal_status = Some(goal_status);
        terminal.end_reason = Some(end_reason);
        self.memory.push(terminal);
        self.session.increment_messages();
    }

    /// Restore memory from a list of messages.
    ///
    /// Does **not** restore [`Self::task_state`] — callers that reload a
    /// session after process restart must also apply
    /// [`Self::restore_op_ledger`] so Succeeded / Unknown ops survive and
    /// Running leases become Unknown (no auto re-side-effect).
    pub fn restore_memory(&mut self, messages: Vec<AgentMessage>) {
        self.memory = messages;
        self.observation_mask_up_to = 0;
    }

    /// Restore the persisted Operation + write ledger (no auth / leases).
    pub fn restore_op_ledger(&mut self, ledger: super::task_continuity::PersistedOpLedger) {
        self.op_ledger_version = ledger.version;
        self.task_state.restore_op_ledger(ledger);
    }

    /// Snapshot the minimal op ledger for durable storage.
    pub fn snapshot_op_ledger(&self) -> super::task_continuity::PersistedOpLedger {
        let mut snap = self.task_state.snapshot_op_ledger();
        snap.version = self.op_ledger_version;
        snap
    }

    /// Clear the memory.
    ///
    /// Bumps [`Self::history_generation`] first so any in-flight persist that
    /// snapshotted the pre-clear generation is rejected. Also drops
    /// [`Self::pending_accept_rollback`] so a later save-fail path cannot
    /// restore pre-clear ops/auth.
    pub fn clear_memory(&mut self) {
        self.history_generation = self.history_generation.saturating_add(1);
        self.pending_accept_rollback = None;
        self.memory.clear();
        self.observation_mask_up_to = 0;
        self.task_state = super::task_continuity::TaskState::default();
        // Fresh empty ledger after explicit clear is authoritative again.
        self.op_ledger_untrusted = false;
        self.op_ledger_version = 0;
        self.large_data_cache = LargeDataCache::new();
        self.pending_host_mutation_turn = None;
    }
}

/// LLM backend type with configuration.
#[derive(Debug, Clone)]
pub enum LlmBackend {
    /// Ollama (local)
    Ollama {
        endpoint: String,
        model: String,
        capabilities: Option<neomind_core::BackendCapabilities>,
    },
    /// OpenAI-compatible API
    OpenAi {
        api_key: String,
        endpoint: String,
        model: String,
        capabilities: Option<neomind_core::BackendCapabilities>,
    },
    /// Anthropic API
    Anthropic {
        api_key: String,
        endpoint: String,
        model: String,
        capabilities: Option<neomind_core::BackendCapabilities>,
    },
    /// Google AI API
    Google {
        api_key: String,
        endpoint: String,
        model: String,
        capabilities: Option<neomind_core::BackendCapabilities>,
    },
    /// xAI (Grok) API
    XAi {
        api_key: String,
        endpoint: String,
        model: String,
        capabilities: Option<neomind_core::BackendCapabilities>,
    },
    /// Qwen (Alibaba DashScope)
    Qwen {
        api_key: String,
        endpoint: String,
        model: String,
        capabilities: Option<neomind_core::BackendCapabilities>,
    },
    /// DeepSeek API
    DeepSeek {
        api_key: String,
        endpoint: String,
        model: String,
        capabilities: Option<neomind_core::BackendCapabilities>,
    },
    /// Zhipu GLM API
    GLM {
        api_key: String,
        endpoint: String,
        model: String,
        capabilities: Option<neomind_core::BackendCapabilities>,
    },
    /// MiniMax API
    MiniMax {
        api_key: String,
        endpoint: String,
        model: String,
        capabilities: Option<neomind_core::BackendCapabilities>,
    },
    /// llama.cpp standalone server (local)
    LlamaCpp {
        endpoint: String,
        model: String,
        is_rknn3: bool,
        capabilities: Option<neomind_core::BackendCapabilities>,
    },
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn cache_extracts_history_latest_value_instead_of_json() {
        let image = "data:image/png;base64,iVBORw0KGgo=";
        let payload = serde_json::json!({"success":true,"data":{"data":{"image_data":{"_image_history_summary":true,"latest_value":image}}}});
        let actual =
            LargeDataCache::extract_image_data(&payload.to_string(), std::path::Path::new("data"));
        assert_eq!(actual, "iVBORw0KGgo=");
        let ordinary = r#"{"value":"ordinary text","description":"not an image"}"#;
        assert_eq!(
            LargeDataCache::extract_image_data(ordinary, std::path::Path::new("data")),
            ordinary
        );
    }

    #[test]
    fn test_agent_event_creation() {
        let thinking = AgentEvent::thinking("test thinking");
        assert!(matches!(thinking, AgentEvent::Thinking { .. }));

        let content = AgentEvent::content("test content");
        assert!(matches!(content, AgentEvent::Content { .. }));

        let end = AgentEvent::end();
        assert!(end.is_end());
    }

    #[test]
    fn final_end_event_carries_goal_status_and_reason() {
        use super::super::task_continuity::{StreamEndReason, SystemGoalStatus, TaskState};

        let mut task = TaskState::default();
        let _ = task.begin_new_operation("shell", Some("cam-1".into()), "{}", None);

        let end = AgentEvent::final_end(&task, StreamEndReason::Interrupted, None);
        match &end {
            AgentEvent::End {
                goal_status: Some(SystemGoalStatus::Incomplete { .. }),
                end_reason: Some(StreamEndReason::Interrupted),
                ..
            } => {}
            other => panic!("expected Incomplete+Interrupted End, got {other:?}"),
        }
        let json = serde_json::to_value(&end).unwrap();
        assert_eq!(json["type"], "End");
        assert_eq!(json["end_reason"], "interrupted");
        assert_eq!(json["goal_status"]["status"], "incomplete");
        // NotApplicable must not be implied as success on unconstrained early error.
        let na = AgentEvent::end()
            .with_goal_status(SystemGoalStatus::NotApplicable)
            .with_end_reason(StreamEndReason::Error);
        let na_json = serde_json::to_value(&na).unwrap();
        assert_eq!(na_json["goal_status"]["status"], "not_applicable");
    }

    #[test]
    fn final_end_normal_not_applicable_is_not_verified_success() {
        use super::super::task_continuity::{StreamEndReason, SystemGoalStatus, TaskState};
        let task = TaskState::default();
        let end = AgentEvent::final_end(&task, StreamEndReason::Normal, Some((10, 1, 2)));
        match end {
            AgentEvent::End {
                goal_status: Some(SystemGoalStatus::NotApplicable),
                end_reason: Some(StreamEndReason::Normal),
                prompt_tokens: Some(10),
                ..
            } => {}
            other => panic!("expected NotApplicable normal End, got {other:?}"),
        }
    }

    #[test]
    fn stamp_final_goal_on_current_turn_assistant_only() {
        use super::super::task_continuity::{StreamEndReason, SystemGoalStatus};

        let mut state = AgentInternalState::new("s-stamp".into());
        state.push_message(AgentMessage::user("prev"));
        state.push_message(AgentMessage::assistant("prev reply"));
        state.push_message(AgentMessage::user("now"));
        // No assistant yet this turn — create a terminal row; never touch previous turn.
        state.stamp_final_goal_on_last_assistant(
            SystemGoalStatus::NotApplicable,
            StreamEndReason::Interrupted,
        );
        assert!(
            state.memory[1].goal_status.is_none(),
            "must not stamp previous turn"
        );
        assert_eq!(
            state.memory.len(),
            4,
            "early End creates a terminal assistant"
        );
        assert_eq!(state.memory[3].role, "assistant");
        assert_eq!(&*state.memory[3].content, "[Interrupted]");
        assert_eq!(
            state.memory[3].goal_status,
            Some(SystemGoalStatus::NotApplicable)
        );
        assert_eq!(
            state.memory[3].end_reason,
            Some(StreamEndReason::Interrupted)
        );

        // A later assistant on the same turn is stamped in place (no second terminal).
        state.push_message(AgentMessage::assistant("trying"));
        let incomplete = SystemGoalStatus::Incomplete {
            reason: "no delivery".into(),
            operation_id: Some("op-1".into()),
        };
        state.stamp_final_goal_on_last_assistant(incomplete.clone(), StreamEndReason::Normal);
        assert_eq!(state.memory[4].goal_status.as_ref(), Some(&incomplete));
        assert_eq!(state.memory[4].end_reason, Some(StreamEndReason::Normal));
        assert!(state.memory[1].goal_status.is_none());
        // Prior early-terminal keeps its Interrupted snapshot.
        assert_eq!(
            state.memory[3].end_reason,
            Some(StreamEndReason::Interrupted)
        );

        // Wire shape on AgentMessage uses camelCase keys.
        let wire = serde_json::to_value(&state.memory[4]).unwrap();
        assert_eq!(wire["goalStatus"]["status"], "incomplete");
        assert_eq!(wire["endReason"], "normal");
    }

    #[test]
    fn test_agent_message_creation() {
        let user_msg = AgentMessage::user("Hello");
        assert_eq!(user_msg.role, "user");
        assert_eq!(&*user_msg.content, "Hello");

        let assistant_msg = AgentMessage::assistant("Hi there!");
        assert_eq!(assistant_msg.role, "assistant");

        let sys_msg = AgentMessage::system("You are helpful");
        assert_eq!(sys_msg.role, "system");

        let tool_msg = AgentMessage::tool_result("list_devices", "Success");
        assert_eq!(tool_msg.role, "tool");
        assert_eq!(tool_msg.tool_call_name, Some("list_devices".to_string()));
    }

    #[test]
    fn test_session_state() {
        let mut state = SessionState::new("session_1".to_string());
        assert_eq!(state.message_count, 0);

        state.increment_messages();
        assert_eq!(state.message_count, 1);

        state.touch();
        assert!(state.last_activity > 0);
    }

    /// Accept rollback restores memory / Turn / confirm auth after a failed
    /// turn-start save (client rejected ≡ server).
    #[test]
    fn accept_rollback_restores_memory_turn_and_confirm_auth() {
        use super::super::task_continuity::{
            AuthorizeNewOpSubmit, StructuredResult, write_fingerprint,
        };

        let mut state = AgentInternalState::new("rollback".into());
        let fp = write_fingerprint("run_now", r#"{"agent_id":"A"}"#);
        let op = state.task_state.begin_new_operation(
            "run_now",
            None,
            r#"{"agent_id":"A"}"#,
            Some(fp.clone()),
        );
        state.task_state.mark_operation_running(&op);
        state.task_state.complete_operation_unknown(
            &op,
            StructuredResult {
                success: false,
                summary: "interrupted".into(),
                body: String::new(),
                details_ref: None,
            },
        );
        let req = state
            .task_state
            .issue_or_reuse_confirm_request(&op, &fp, "run_now", None);
        let submit = AuthorizeNewOpSubmit {
            request_id: req.request_id.clone(),
            prior_operation_id: req.prior_operation_id.clone(),
            write_fingerprint: req.write_fingerprint.clone(),
        };
        let turns_before = state.task_state.turn_count;
        let mem_before = state.memory.len();

        let _ = state.accept_user_message(
            AgentMessage::user("confirm re-run"),
            Some(submit.clone()),
            None,
        );
        assert_eq!(state.memory.len(), mem_before + 1);
        assert!(state.task_state.user_authorized_new_op.is_some());
        assert!(
            state
                .task_state
                .pending_confirm(&submit.request_id)
                .is_none()
        );

        assert!(state.rollback_pending_accept());
        assert_eq!(state.memory.len(), mem_before);
        assert_eq!(state.task_state.turn_count, turns_before);
        assert!(state.task_state.user_authorized_new_op.is_none());
        assert!(
            state
                .task_state
                .pending_confirm(&submit.request_id)
                .is_some(),
            "confirm must be restored for retry"
        );
        assert!(!state.rollback_pending_accept(), "pending consumed once");
    }

    /// accept confirm → clear history → save-fail rollback must stay cleared
    /// (never restore pre-clear ops/auth).
    #[test]
    fn accept_rollback_refuses_after_clear_history() {
        use super::super::task_continuity::{
            AuthorizeNewOpSubmit, StructuredResult, write_fingerprint,
        };

        let mut state = AgentInternalState::new("rollback-clear".into());
        let fp = write_fingerprint("run_now", r#"{"agent_id":"A"}"#);
        let op = state.task_state.begin_new_operation(
            "run_now",
            None,
            r#"{"agent_id":"A"}"#,
            Some(fp.clone()),
        );
        state.task_state.mark_operation_running(&op);
        state.task_state.complete_operation_unknown(
            &op,
            StructuredResult {
                success: false,
                summary: "interrupted".into(),
                body: String::new(),
                details_ref: None,
            },
        );
        let req = state
            .task_state
            .issue_or_reuse_confirm_request(&op, &fp, "run_now", None);
        let submit = AuthorizeNewOpSubmit {
            request_id: req.request_id.clone(),
            prior_operation_id: req.prior_operation_id.clone(),
            write_fingerprint: req.write_fingerprint.clone(),
        };

        let _ = state.accept_user_message(AgentMessage::user("confirm re-run"), Some(submit), None);
        assert!(state.task_state.user_authorized_new_op.is_some());
        assert_eq!(state.memory.len(), 1);

        let gen_after_accept = state.history_generation;
        state.clear_memory();
        assert!(state.memory.is_empty());
        assert!(state.task_state.operations.is_empty());
        assert!(state.task_state.user_authorized_new_op.is_none());
        assert!(state.task_state.pending_confirm_requests.is_empty());
        assert!(state.history_generation > gen_after_accept);

        // SessionManager save-fail path would call this next — must no-op.
        assert!(
            !state.rollback_pending_accept(),
            "clear must invalidate accept rollback"
        );
        assert!(state.memory.is_empty(), "history must stay cleared");
        assert!(
            state.task_state.operations.is_empty(),
            "ops must stay cleared"
        );
        assert!(
            state.task_state.user_authorized_new_op.is_none(),
            "auth must stay cleared"
        );
        assert!(state.task_state.pending_confirm_requests.is_empty());
        assert_eq!(state.task_state.turn_count, 0);
    }

    /// Generation/Turn gate: stale snapshot must not apply even if pending
    /// was not explicitly cleared (defensive vs clear-invalidate).
    #[test]
    fn accept_rollback_refuses_when_generation_or_turn_stale() {
        let mut state = AgentInternalState::new("rollback-stale".into());
        let _ = state.accept_user_message(AgentMessage::user("hello"), None, None);
        assert_eq!(state.memory.len(), 1);
        // Simulate clear bumping generation without going through clear_memory's
        // pending drop (generation gate alone must refuse).
        state.history_generation = state.history_generation.saturating_add(1);
        assert!(!state.rollback_pending_accept());
        assert_eq!(state.memory.len(), 1, "stale rollback must not truncate");

        let mut state2 = AgentInternalState::new("rollback-turn".into());
        let accepted = state2.accept_user_message(AgentMessage::user("t1"), None, None);
        // Later Turn without a fresh accept overwrite of pending.
        let later = state2.task_state.note_user_turn();
        assert_ne!(accepted.call_site_turn, later);
        assert!(!state2.rollback_pending_accept());
        assert_eq!(state2.memory.len(), 1);
    }

    #[test]
    fn test_agent_config_default() {
        let config = AgentConfig::default();
        assert_eq!(config.name, "NeoMind Agent");
        assert_eq!(config.model, models::OLLAMA_DEFAULT);
        assert!(config.enable_tools);
        assert!(config.enable_memory);
    }

    // --- slim_large_strings_in_json coverage ---

    /// Build a fake JPEG data URL of the requested byte size. Used to push
    /// payloads past the 32KB slim threshold.
    fn fake_jpeg_data_url(bytes: usize) -> String {
        // "data:image/jpeg;base64," is 23 bytes; fill the rest with 'A'.
        let prefix = "data:image/jpeg;base64,";
        let pad = bytes.saturating_sub(prefix.len());
        format!("{}{}", prefix, "A".repeat(pad))
    }

    /// Single image value gets replaced with a one-line summary that
    /// mentions kind, mime, size, $cached ref, and the vision tool.
    #[test]
    fn test_store_user_image_bypasses_threshold() {
        // Regression (2026-08-18): a compressed user image below the 32KB
        // CACHE_THRESHOLD used to be silently dropped by store(), leaving
        // $cached:user_image unresolvable and image tool calls failing with
        // "Invalid base64 data" while the model HAD seen the image.
        let small_png = concat!(
            "data:image/png;base64,",
            "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJ",
            "AAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg=="
        );
        let mut cache = LargeDataCache::new();
        cache.store_user_image("user_image", small_png);
        // Resolvable as a $cached: reference (what the LLM emits)…
        let resolved = cache
            .resolve_reference("$cached:user_image")
            .expect("small user image must resolve");
        assert!(resolved.starts_with("data:image/png;base64,"));
        // …and surfaced to the auto-inject path.
        let (latest, source) = cache.get_latest_image().expect("latest image must exist");
        assert_eq!(source, "user_image");
        assert_eq!(latest, resolved);
    }

    #[test]
    fn test_store_user_image_accepts_persisted_api_handle_and_clears_stale_edit() {
        // Regression: stream_multimodal passes persisted `/api/images/chat-....jpg`
        // handles to `store_user_image`; previously only `data:image/` was accepted,
        // silently dropping `$cached:user_image` and leaving stale `edited_image` behind.
        let mut cache = LargeDataCache::new();
        cache.store_latest_image_ref("/api/images/prev_edit.jpg");
        assert!(cache.resolve_reference("$cached:edited_image").is_some());

        let persisted = "/api/images/chat-8dc3076ba21634b3.jpg";
        cache.store_user_image("user_image", persisted);

        assert_eq!(
            cache.resolve_reference("$cached:user_image").as_deref(),
            Some(persisted)
        );
        assert!(
            cache.resolve_reference("$cached:edited_image").is_none(),
            "new user_image upload must clear stale edited_image"
        );
        assert_eq!(
            cache.get_latest_image(),
            Some((persisted.to_string(), "user_image".to_string()))
        );
        assert_eq!(
            cache.get_latest_image_for_tool("image_edit"),
            Some((persisted.to_string(), "user_image".to_string()))
        );
        assert_eq!(
            cache.get_latest_image_for_tool("vision"),
            Some((persisted.to_string(), "user_image".to_string()))
        );

        // Traversal or non-image paths remain rejected.
        cache.store_user_image("user_image_bad1", "/api/images/../secret.jpg");
        cache.store_user_image("user_image_bad2", "/etc/passwd");
        cache.store_user_image("user_image_bad3", "/api/images/");
        assert!(cache.resolve_reference("$cached:user_image_bad1").is_none());
        assert!(cache.resolve_reference("$cached:user_image_bad2").is_none());
        assert!(cache.resolve_reference("$cached:user_image_bad3").is_none());
    }

    #[test]
    fn test_slim_single_image_value_replaced() {
        let mut cache = LargeDataCache::new();
        let mut value = serde_json::json!({
            "device": {"id": "abc", "battery": 100},
            "image": fake_jpeg_data_url(40_000)
        });

        let n = cache.slim_large_strings_in_json(&mut value, "shell");
        assert_eq!(n, 1, "exactly one value should be slimmed");

        // Small sibling fields preserved untouched.
        assert_eq!(value["device"]["battery"], 100);
        assert_eq!(value["device"]["id"], "abc");

        // The image value is now a summary string.
        let summary = value["image"].as_str().expect("image replaced with string");
        assert!(
            summary.contains("Image"),
            "summary should mention kind: {}",
            summary
        );
        assert!(
            summary.contains("image/jpeg"),
            "summary should mention mime: {}",
            summary
        );
        assert!(
            summary.contains("$cached:"),
            "summary should include ref: {}",
            summary
        );
        assert!(
            summary.contains("vision"),
            "summary should hint at vision tool: {}",
            summary
        );

        // No raw base64 left in the JSON.
        let serialized = serde_json::to_string(&value).unwrap();
        assert!(
            !serialized.contains("data:image/jpeg;base64,AAAA"),
            "no raw base64 should remain in the slimmed JSON"
        );
    }

    /// Two different images at the same JSON path get distinct cache keys
    /// (content-hash disambiguates), so both stay accessible. This is the
    /// multi-image coexistence guarantee.
    #[test]
    fn test_slim_multiple_images_get_distinct_keys() {
        let mut cache = LargeDataCache::new();
        let img_a = fake_jpeg_data_url(40_000);
        let img_b = fake_jpeg_data_url(40_000) + "B"; // different content → different hash

        let mut value = serde_json::json!({
            "a": img_a,
            "b": img_b
        });

        let n = cache.slim_large_strings_in_json(&mut value, "shell");
        assert_eq!(n, 2, "both images should be slimmed");

        let summary_a = value["a"].as_str().unwrap();
        let summary_b = value["b"].as_str().unwrap();

        // Extract the $cached: refs and confirm they differ.
        let ref_a = summary_a
            .split("$cached:")
            .nth(1)
            .and_then(|s| s.split_whitespace().next())
            .expect("ref a present");
        let ref_b = summary_b
            .split("$cached:")
            .nth(1)
            .and_then(|s| s.split_whitespace().next())
            .expect("ref b present");
        assert_ne!(ref_a, ref_b, "refs must differ for different payloads");

        // Both refs must resolve to their respective payloads.
        let resolved_a = cache
            .resolve_reference(&format!("$cached:{}", ref_a))
            .expect("a resolves");
        let resolved_b = cache
            .resolve_reference(&format!("$cached:{}", ref_b))
            .expect("b resolves");
        assert!(resolved_a.ends_with("AAAA"));
        assert!(resolved_b.ends_with("AAAAB"));
    }

    /// Regression for the `device get --metric image_data` → `[image data, N]`
    /// failure. The shell tool wraps a `neomind` CliResponse as a JSON
    /// *string* inside `result.stdout` (double-encoded). An image metric
    /// buried in that string must still become a `$cached` ref — otherwise
    /// slim never fires (one opaque string: no `data:image/` prefix, under
    /// the size ceiling) and `sanitize` later textually mangles the base64,
    /// so the `vision` tool can never see the bytes.
    #[test]
    fn test_slim_descends_into_stringified_json_stdout() {
        let mut cache = LargeDataCache::new();
        // ~7KB — under SLIM_THRESHOLD_BYTES (64KB), so size alone must NOT
        // trigger slim; only the nested `data:image/` leaf should.
        let img = fake_jpeg_data_url(7_000);

        // Inner CliResponse, serialized to a string exactly as the in-process
        // shell dispatcher does, then placed under `stdout`.
        let inner = serde_json::json!({
            "success": true,
            "data": {
                "device_id": "ne301-1",
                "metrics": {
                    "image_data": {
                        "value": img,
                        "unit": "image",
                        "timestamp": "2026-07-15T00:00:00Z"
                    }
                }
            }
        });
        let stdout_str = serde_json::to_string(&inner).unwrap();
        assert!(
            stdout_str.contains("data:image/jpeg;base64,"),
            "precondition: raw base64 present in stringified stdout"
        );

        let mut value = serde_json::json!({
            "exit_code": 0,
            "stdout": stdout_str,
            "stderr": "",
            "command": "neomind device get ne301-1 --metric image_data",
            "timed_out": false
        });

        let n = cache.slim_large_strings_in_json(&mut value, "shell");
        assert!(
            n >= 1,
            "buried image must be slimmed via stdout descent; n={}",
            n
        );

        // stdout stays a STRING (shell contract + result_format rely on it),
        // but its content no longer holds raw base64 and carries a $cached ref.
        let slimmed_stdout = value["stdout"].as_str().expect("stdout stays a string");
        assert!(
            slimmed_stdout.contains("$cached:"),
            "stdout must carry a $cached ref: {}",
            slimmed_stdout
        );
        assert!(
            !slimmed_stdout.contains("data:image/jpeg;base64,"),
            "no raw base64 should remain: {}",
            slimmed_stdout
        );

        // The ref must resolve back to the FULL image bytes — that is what the
        // vision tool reads. If this resolves, the image is no longer lost.
        let ref_key = slimmed_stdout
            .split("$cached:")
            .nth(1)
            .and_then(|s| s.split_whitespace().next())
            .expect("a $cached ref is present");
        let resolved = cache
            .resolve_reference(&format!("$cached:{}", ref_key))
            .expect("vision must be able to resolve the full bytes");
        assert!(
            resolved.starts_with("data:image/jpeg;base64,"),
            "resolved bytes must be the original image, got: {}...",
            &resolved[..resolved.len().min(40)]
        );
    }

    /// Strings under the threshold that aren't data URLs are NOT slimmed —
    /// they flow through unchanged. (Note: `data:image/` URLs are slimmed
    /// regardless of size — see `test_slim_small_data_url_still_replaced`
    /// for that invariant. The "no base64 in prompt ever" guarantee must
    /// hold for all image data, even tiny icons.)
    #[test]
    fn test_slim_small_strings_pass_through() {
        let mut cache = LargeDataCache::new();
        let mut value = serde_json::json!({
            "short": "hello world",
            "medium_text": "x".repeat(500),  // well below 32KB threshold
            "nested": {"deep": "also short"}
        });

        let n = cache.slim_large_strings_in_json(&mut value, "tool");
        assert_eq!(n, 0, "no values should be slimmed");
        assert_eq!(value["short"], "hello world");
        assert_eq!(value["medium_text"], "x".repeat(500));
    }

    /// Even tiny `data:image/` URLs get slimmed — invariant: no base64
    /// (no matter how small) should ever leak into the prompt as raw text.
    /// This defends against edge cases like 50-byte favicon data URLs
    /// confusing the LLM.
    #[test]
    fn test_slim_small_data_url_still_replaced() {
        let mut cache = LargeDataCache::new();
        let mut value = serde_json::json!({
            "icon": "data:image/png;base64,iVBORw0KGgo="  // 31 bytes
        });

        let n = cache.slim_large_strings_in_json(&mut value, "tool");
        assert_eq!(n, 1, "small data URLs must still be slimmed");
        let summary = value["icon"].as_str().unwrap();
        assert!(summary.contains("$cached:"));
    }

    /// Threshold guard: a NON-image string under `SLIM_THRESHOLD_BYTES`
    /// (64KB) must reach the LLM verbatim. Previously the threshold was
    /// 32KB and would hide mid-size payloads (compact JSON configs, short
    /// logs). After bumping to 64KB, only truly bloated values get cached.
    #[test]
    fn test_slim_large_text_under_threshold_passes_through() {
        let mut cache = LargeDataCache::new();
        // 40KB plain text — above the old 32KB ceiling, below the new 64KB one.
        let big_text = "x".repeat(40_000);
        let mut value = serde_json::json!({ "config": big_text.clone() });

        let n = cache.slim_large_strings_in_json(&mut value, "tool");
        assert_eq!(
            n, 0,
            "40KB non-image text should pass through under the 64KB threshold"
        );
        assert_eq!(
            value["config"].as_str().unwrap().len(),
            40_000,
            "text must be untouched"
        );
    }

    /// Threshold guard: a NON-image string ABOVE `SLIM_THRESHOLD_BYTES`
    /// (64KB) IS slimmed — that's the whole point of raising (not removing)
    /// the ceiling.
    #[test]
    fn test_slim_large_text_above_threshold_replaced() {
        let mut cache = LargeDataCache::new();
        let big_text = "y".repeat(70_000); // 70KB > 64KB threshold
        let mut value = serde_json::json!({ "log": big_text });

        let n = cache.slim_large_strings_in_json(&mut value, "tool");
        assert_eq!(n, 1, "70KB non-image text should be slimmed");
        let summary = value["log"].as_str().unwrap();
        assert!(summary.contains("$cached:"), "should reference the cache");
        // Verify the cache actually stored it (70KB > CACHE_THRESHOLD_BYTES 32KB)
        // by extracting the `$cached:<key>` token and resolving it.
        let key = summary
            .find("$cached:")
            .map(|start| &summary[start..])
            .and_then(|s| s.split_whitespace().next())
            .unwrap();
        let resolved = cache
            .resolve_reference(key)
            .expect("cache should have the data");
        assert_eq!(
            resolved.len(),
            70_000,
            "resolved value should be the full 70KB text"
        );
    }

    /// Non-JSON tool outputs must not crash the slim path — but slim is
    /// only called when the caller has already parsed JSON, so this test
    /// documents that a JSON string value containing plain text (not a
    /// data URL, not large) passes through untouched.
    #[test]
    fn test_slim_handles_plain_json_without_large_data() {
        let mut cache = LargeDataCache::new();
        let mut value = serde_json::json!({
            "success": true,
            "data": {"devices": [{"id": "x", "name": "Sensor"}]}
        });

        let n = cache.slim_large_strings_in_json(&mut value, "device_list");
        assert_eq!(n, 0);
        assert!(value["success"].is_boolean());
    }

    // ===== $cached read-back (file_read door, 2026-11-09 round) =====

    /// Acceptance 1+2: a real large single-line JSON (with multi-byte
    /// text) is cached, then read back via file_read windows — the
    /// concatenated windows reproduce the original exactly, with no loss
    /// and no duplication, even where a window edge lands mid-中文.
    #[test]
    fn cached_read_back_roundtrip_single_line_json_with_cjk() {
        let mut cache = LargeDataCache::new();
        // ~45KB single-line JSON with Chinese values — the shape that made
        // line-windowed reads useless.
        let mut payload = String::from(r#"{"events":[""#);
        while payload.chars().count() < 45_000 {
            payload.push_str("温度传感器读数升高警报，");
        }
        payload.push_str(r#""]}"#);

        let summary = cache.store("shell.stdout", &payload);
        assert!(summary.contains("$cached:shell.stdout"), "{}", summary);

        // Walk the windows via next_char_offset and concatenate.
        let mut rebuilt = String::new();
        let mut offset = 0usize;
        loop {
            let out = cache.file_read_cached("$cached:shell.stdout", offset, Some(977));
            assert!(out.success, "read-back must succeed");
            let data = &out.data;
            let content = data["content"].as_str().unwrap();
            rebuilt.push_str(content);
            match data["next_char_offset"].as_u64() {
                Some(next) => {
                    assert_eq!(data["truncated"], serde_json::json!(true));
                    assert_eq!(next as usize, offset + content.chars().count());
                    offset = next as usize;
                }
                None => {
                    assert_eq!(data["truncated"], serde_json::json!(false));
                    break;
                }
            }
        }
        assert_eq!(
            rebuilt.chars().count(),
            payload.chars().count(),
            "no loss, no duplication across windows"
        );
        assert_eq!(rebuilt, payload, "char-exact reconstruction incl. CJK");
        // Shape: totals, no file state, not-editable warning.
        let first_out = cache.file_read_cached("$cached:shell.stdout", 0, None);
        assert!(first_out.success);
        let first = &first_out.data;
        assert_eq!(
            first["total_chars"],
            serde_json::json!(payload.chars().count())
        );
        assert_eq!(first["char_offset"], serde_json::json!(0));
        assert!(
            first.get("state").is_none(),
            "cached content carries no file state"
        );
        let message = first["message"].as_str().unwrap();
        assert!(
            message.contains("not a file"),
            "message must disclaim file semantics: {}",
            message
        );
    }

    /// Acceptance 3: hard cap clamps oversized requests; offsets beyond
    /// the end error instead of returning empty "nothing there".
    #[test]
    fn cached_read_window_cap_and_boundaries() {
        let mut cache = LargeDataCache::new();
        let payload = "烫".repeat(80_000); // 240KB of 3-byte chars
        cache.store("big", &payload);

        // Hard cap: an absurd request is clamped, not honored.
        let capped = cache
            .read_cached_window("$cached:big", 0, Some(1_000_000))
            .unwrap();
        assert!(
            capped.returned_chars <= 64_000,
            "hard cap respected: {}",
            capped.returned_chars
        );
        assert!(capped.next_offset.is_some(), "capped window is truncated");

        // Default window when char_length is omitted (8K — see the A2
        // overflow note on CACHED_READ_DEFAULT_CHARS).
        let default = cache.read_cached_window("$cached:big", 0, None).unwrap();
        assert_eq!(default.returned_chars, 8_000);

        // Offset exactly at the end → empty window, no next.
        let total = default.total_chars;
        let tail = cache
            .read_cached_window("$cached:big", total, None)
            .unwrap();
        assert_eq!(tail.returned_chars, 0);
        assert!(tail.next_offset.is_none());

        // Offset BEYOND the end → explicit error (never silent empty).
        let err = cache
            .read_cached_window("$cached:big", total + 1, None)
            .unwrap_err();
        assert!(err.contains("beyond the end"), "{}", err);
    }

    /// Acceptance 3 (stale/cross-session): an unknown reference — evicted,
    /// from another session, or never existed — is an explicit error
    /// result, never empty content.
    #[test]
    fn cached_read_unknown_ref_is_explicit_error() {
        let cache = LargeDataCache::new(); // fresh session: nothing cached
        let out = cache.file_read_cached("$cached:shell.stdout#deadbeef", 0, None);
        assert!(!out.success, "unknown ref must fail loudly");
        let err = out.error.unwrap_or_default();
        assert!(err.contains("Unknown $cached reference"), "error: {}", err);
        assert!(
            err.contains("Re-run the command"),
            "error tells the model how to recover: {}",
            err
        );

        // Not a reference at all → rejected too.
        let out = cache.file_read_cached("not-a-ref", 0, None);
        assert!(!out.success);
    }

    /// Eviction is DETERMINISTIC FIFO by insertion sequence (2026-11-09
    /// review fix): `MAX_CACHE_ENTRIES + 1` stores evict EXACTLY the oldest
    /// entry — not "some same-second entry picked by HashMap order" — and
    /// the evicted read is an EXPLICIT error, never a silent empty
    /// success.
    #[test]
    fn cached_read_eviction_is_deterministic_fifo() {
        let mut cache = LargeDataCache::new();
        let payload = "x".repeat(33_000); // over the 32KB store() threshold
        let total_stores = MAX_CACHE_ENTRIES + 1;
        for i in 0..total_stores {
            // Exactly one entry beyond MAX_CACHE_ENTRIES was evicted.
            cache.store(&format!("t{i}"), &payload);
        }
        // Exactly t0 (the oldest) is gone, with an explicit error.
        let evicted = cache.file_read_cached("$cached:t0", 0, Some(10));
        assert!(!evicted.success, "oldest entry must be evicted");
        assert!(
            evicted
                .error
                .as_deref()
                .unwrap_or_default()
                .contains("Unknown $cached reference"),
            "evicted read says so explicitly"
        );
        // Everything else survives — including all same-second siblings.
        for i in 1..total_stores {
            let out = cache.file_read_cached(&format!("$cached:t{i}"), 0, Some(10));
            assert!(out.success, "t{i} must survive FIFO eviction");
            assert_eq!(out.data["returned_chars"], serde_json::json!(10));
        }
        // Introspection accessor agrees: insertion order, oldest first.
        assert_eq!(
            cache.entry_keys().first().map(String::as_str),
            Some("t1"),
            "survivors keep insertion order"
        );
    }

    /// Acceptance (same-session lifetime): a reference created in one
    /// round stays readable in later rounds of the SAME session/execution
    /// — the continuation case. Only a different session (fresh cache)
    /// loses it.
    #[test]
    fn cached_refs_survive_across_rounds_in_same_session() {
        let mut session = LargeDataCache::new();
        session.store("round1", &("a".repeat(40_000)));
        // Rounds 2-3 do other work (entries stay ≤ 20 → no eviction).
        session.store("round2", &("b".repeat(40_000)));
        session.store("round3", &("c".repeat(40_000)));
        let out = session.file_read_cached("$cached:round1", 0, Some(50));
        assert!(out.success, "same-session ref stays valid across rounds");
        assert_eq!(out.data["content"].as_str().unwrap(), "a".repeat(50));

        // A DIFFERENT session is a fresh cache → explicit rejection.
        let other = LargeDataCache::new();
        let denied = other.file_read_cached("$cached:round1", 0, None);
        assert!(!denied.success, "cross-session ref must be rejected");
    }

    /// Acceptance (byte budget): 64K chars of CJK ≈ 192KB of UTF-8 — the
    /// window must stop at the BYTE cap for multi-byte text and at the
    /// CHAR cap for ASCII, whichever binds first.
    #[test]
    fn cached_read_window_dual_char_and_byte_caps() {
        let mut cache = LargeDataCache::new();
        let cjk = "烫".repeat(80_000); // 240KB
        cache.store("cjk", &cjk);

        // CJK regime: requesting 60,000 chars (180KB) is byte-capped.
        let w = cache
            .read_cached_window("$cached:cjk", 0, Some(60_000))
            .unwrap();
        assert!(
            w.content.len() <= 64 * 1024,
            "byte cap binds for CJK: {} bytes",
            w.content.len()
        );
        assert!(
            w.returned_chars < 60_000,
            "char request was not honored past bytes"
        );
        assert!(w.next_offset.is_some(), "byte-capped window is truncated");
        assert!(
            w.returned_chars >= 1,
            "never an empty truncated window (loop guard)"
        );

        // ASCII regime: the char cap binds instead.
        cache.store("ascii", &"z".repeat(100_000));
        let w = cache
            .read_cached_window("$cached:ascii", 0, Some(1_000_000))
            .unwrap();
        assert_eq!(w.returned_chars, 64_000, "char cap binds for ASCII");
        assert_eq!(
            w.content.len(),
            64_000,
            "64,000 ASCII chars = 64,000 bytes < 65,536 (64 KiB) — char cap binds first, byte cap does not"
        );
    }

    /// Arrays of images (e.g. a tool returning a list of frames) all get
    /// slimmed, each with its own cache entry.
    #[test]
    fn test_slim_handles_array_of_images() {
        let mut cache = LargeDataCache::new();
        let mut value = serde_json::json!({
            "frames": [
                fake_jpeg_data_url(40_000),
                fake_jpeg_data_url(40_000) + "X",
                fake_jpeg_data_url(40_000) + "Y",
            ]
        });

        let n = cache.slim_large_strings_in_json(&mut value, "stream");
        assert_eq!(n, 3, "all three frames should be slimmed");

        // Each frame should now be a summary string (no raw base64).
        for (i, frame) in value["frames"].as_array().unwrap().iter().enumerate() {
            let s = frame
                .as_str()
                .unwrap_or_else(|| panic!("frame {} not a string", i));
            assert!(s.contains("$cached:"), "frame {} missing ref", i);
        }
    }

    /// A cached tool result carrying an `/api/images/` URL (the v0.9.6 image
    /// storage form) must resolve to raw base64 — so `$cached:` references and
    /// vision auto-inject still feed vision tools the actual bytes, not a
    /// hostless path the tool can't read.
    #[test]
    fn test_extract_image_data_resolves_api_images_url() {
        let temp =
            std::env::temp_dir().join(format!("neomind_test_cache_img_{}", uuid::Uuid::new_v4()));
        let images_dir = temp.join("images").join("cam1").join("image");
        std::fs::create_dir_all(&images_dir).unwrap();
        let png = [
            0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x48,
            0x44, 0x52,
        ];
        std::fs::write(images_dir.join("1700000000.png"), png).unwrap();

        // URL nested under a recognized image key, inside a JSON tool result.
        let data = r#"{"device":"cam1","image":"/api/images/cam1/image/1700000000.png"}"#;
        let resolved = LargeDataCache::extract_image_data(data, &temp);

        use base64::Engine as _;
        let decoded = base64::engine::general_purpose::STANDARD
            .decode(&resolved)
            .expect("should resolve to raw base64");
        assert_eq!(decoded, png, "got: {resolved}");

        let _ = std::fs::remove_dir_all(&temp);
    }

    /// A bare `/api/images/` URL (not wrapped in JSON) falls back to the raw
    /// string — the downstream vision tool's `resolve_image` handles it, so the
    /// cache must not drop or mangle it.
    #[test]
    fn test_extract_image_data_bare_api_images_url_passthrough() {
        let temp =
            std::env::temp_dir().join(format!("neomind_test_cache_bare_{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&temp).unwrap();
        let url = "/api/images/cam1/image/1700000000.png";
        let resolved = LargeDataCache::extract_image_data(url, &temp);
        assert_eq!(resolved, url, "bare URL should pass through unchanged");
        let _ = std::fs::remove_dir_all(&temp);
    }

    /// Content containing an `/api/images/` URL is image-bearing (regardless of
    /// the tiny URL size) and must be classified as an image type so
    /// `get_latest_image()` can surface it for vision auto-injection.
    #[test]
    fn test_detect_content_type_api_images_url() {
        assert_eq!(
            LargeDataCache::detect_content_type("/api/images/cam1/image/1.png"),
            "image/url"
        );
        assert_eq!(
            LargeDataCache::detect_content_type(
                r#"{"device":"cam1","image":"/api/images/cam1/image/1.png"}"#
            ),
            "image/url"
        );
    }

    /// A result that merely MENTIONS `/api/images/` in prose (e.g. an error
    /// message) must NOT be classified as image — it would falsely trigger
    /// vision auto-injection of a non-image string. Only a bare URL or a JSON
    /// string value counts.
    #[test]
    fn test_detect_content_type_prose_mention_not_image() {
        assert_eq!(
            LargeDataCache::detect_content_type(r#"{"error":"failed to fetch /api/images/x"}"#),
            "application/json"
        );
        // A value that starts with /api/images/ (even under a non-image key)
        // still looks like an image URL value → image/url.
        assert_eq!(
            LargeDataCache::detect_content_type(r#"{"note":"/api/images/cam/1.png"}"#),
            "image/url"
        );
    }

    /// Repeated slim calls (simulating two `device latest` invocations in
    /// the same session) accumulate distinct cache entries — no overwrite.
    #[test]
    fn test_slim_repeated_calls_accumulate() {
        let mut cache = LargeDataCache::new();

        // First call: device A's image.
        let mut v1 = serde_json::json!({"image": fake_jpeg_data_url(40_000)});
        cache.slim_large_strings_in_json(&mut v1, "shell");

        // Second call: device B's image (different content).
        let mut v2 = serde_json::json!({"image": fake_jpeg_data_url(40_000) + "Z"});
        cache.slim_large_strings_in_json(&mut v2, "shell");

        // Both should be resolvable.
        let ref1 = v1["image"]
            .as_str()
            .unwrap()
            .split("$cached:")
            .nth(1)
            .unwrap()
            .split_whitespace()
            .next()
            .unwrap();
        let ref2 = v2["image"]
            .as_str()
            .unwrap()
            .split("$cached:")
            .nth(1)
            .unwrap()
            .split_whitespace()
            .next()
            .unwrap();
        assert_ne!(ref1, ref2);
        assert!(
            cache
                .resolve_reference(&format!("$cached:{}", ref1))
                .is_some()
        );
        assert!(
            cache
                .resolve_reference(&format!("$cached:{}", ref2))
                .is_some()
        );
    }

    #[test]
    fn slim_threshold_scales_with_context_window() {
        assert_eq!(LargeDataCache::slim_threshold_for_context(8_192), 12 * 1024);
        assert_eq!(
            LargeDataCache::slim_threshold_for_context(16_384),
            12 * 1024
        );
        assert_eq!(
            LargeDataCache::slim_threshold_for_context(32_768),
            24 * 1024
        );
        assert_eq!(
            LargeDataCache::slim_threshold_for_context(65_536),
            40 * 1024
        );
        assert_eq!(
            LargeDataCache::slim_threshold_for_context(131_072),
            SLIM_THRESHOLD_BYTES
        );
        assert_eq!(
            LargeDataCache::slim_threshold_for_context(262_144),
            SLIM_THRESHOLD_BYTES
        );
    }

    #[test]
    fn slim_tool_result_for_context_slims_160_device_stdout_and_surfaces_tail_anomalies() {
        let mut devices = Vec::with_capacity(160);
        for i in 0..160usize {
            let (id, name, status) = if i == 145 {
                ("chiller-145", "Chiller-145-CRITICAL-OVERHEAT", "online")
            } else if i == 152 {
                ("valve-152", "Valve-152-FAULT-OFFLINE", "offline")
            } else {
                ("normal", "常规节点", "online")
            };
            let real_id = if id == "normal" {
                format!("node-{i:03}")
            } else {
                id.to_string()
            };
            devices.push(serde_json::json!({
                "device_id": real_id,
                "name": format!("{name}-{i:03}"),
                "status": status,
                "device_type": "env-sensor",
                "adapter_type": "mqtt",
            }));
        }
        let stdout =
            serde_json::json!({ "success": true, "data": { "devices": devices } }).to_string();
        assert!(
            stdout.len() > 14 * 1024 && stdout.len() < 40 * 1024,
            "test fixture size={} bytes should sit between 12KB and 40KB",
            stdout.len()
        );

        let mut cache = LargeDataCache::new();
        let mut val = serde_json::json!({
            "exit_code": 0,
            "stdout": stdout,
            "stderr": "",
            "command": "neomind device list",
            "timed_out": false
        });
        let slimmed = cache.slim_tool_result_for_context(&mut val, "shell", 16_384);
        assert_eq!(slimmed, 1, "16K window must slim >12KB stdout");
        let summary = val["stdout"].as_str().expect("stdout stays a string");
        assert!(summary.contains("$cached:"), "{summary}");
        assert!(summary.contains("devices=160"), "{summary}");
        assert!(summary.contains("chiller-145"), "tail anomaly 1: {summary}");
        assert!(summary.contains("valve-152"), "tail anomaly 2: {summary}");
        assert!(summary.contains("query="), "search hint present: {summary}");
        assert!(
            summary.len() < 2_200,
            "digest bounded: {} bytes",
            summary.len()
        );
    }

    #[test]
    fn slim_tool_result_for_context_slims_direct_large_json_array_and_preserves_metadata() {
        let mut items = Vec::with_capacity(260);
        for i in 0..260usize {
            items.push(serde_json::json!({
                "id": format!("sensor-{i:03}"),
                "status": if i == 171 { "critical" } else { "online" },
                "value": if i == 171 { 99.5 } else { 22.0 },
                "unit": "C"
            }));
        }
        let mut val = serde_json::json!({
            "success": true,
            "total": 260,
            "items": items
        });
        let mut cache = LargeDataCache::new();
        let slimmed = cache.slim_tool_result_for_context(&mut val, "sensor_dump", 16_384);
        assert_eq!(slimmed, 1);
        assert_eq!(val["success"], serde_json::json!(true));
        assert_eq!(val["total"], serde_json::json!(260));
        let cref = val["_cached_ref"].as_str().expect("_cached_ref present");
        assert!(cref.starts_with("$cached:sensor_dump#"));
        let digest = val["_digest"].as_str().expect("_digest present");
        assert!(digest.contains("sensor-171"), "{digest}");
        assert!(digest.contains("max=99.5"), "{digest}");

        // And searching the cached payload finds sensor-171 directly!
        let found = cache.file_read_cached_search(cref, "critical", None);
        assert!(found.success);
        assert_eq!(found.data["match_count"], serde_json::json!(1));
        let matches = found.data["matches"].as_array().unwrap();
        assert!(
            matches[0]["content"]
                .as_str()
                .unwrap()
                .contains("sensor-171")
        );
    }

    #[test]
    fn slim_tool_result_for_context_skips_file_read_cached_windows() {
        let mut cache = LargeDataCache::new();
        let mut read_back = serde_json::json!({
            "reference": "$cached:shell.stdout#12345678",
            "content": "a".repeat(20_000),
            "total_chars": 20_000,
        });
        let n = cache.slim_tool_result_for_context(&mut read_back, "file_read", 16_384);
        assert_eq!(n, 0, "file_read $cached windows must never be re-cached");
        assert_eq!(read_back["content"].as_str().unwrap().len(), 20_000);
    }

    #[test]
    fn search_cached_matches_single_line_json_records_and_or_queries() {
        let mut cache = LargeDataCache::new();
        let mut items = Vec::with_capacity(420);
        for i in 0..420usize {
            items.push(serde_json::json!({
                "id": format!("dev-{i:03}"),
                "status": match i {
                    140 => "offline",
                    188 => "fault",
                    _ => "online"
                }
            }));
        }
        let payload = serde_json::json!({ "devices": items }).to_string();
        assert!(payload.len() > 12 * 1024, "len={}", payload.len());
        // Directly populate via slimming or store:
        let mut val = serde_json::json!({ "stdout": payload });
        cache.slim_tool_result_for_context(&mut val, "shell", 16_384);
        let key = val["stdout"]
            .as_str()
            .unwrap()
            .split("$cached:")
            .nth(1)
            .unwrap()
            .split_whitespace()
            .next()
            .unwrap()
            .to_string();
        let res = cache
            .search_cached(&format!("$cached:{key}"), "offline|fault", Some(10))
            .expect("search should succeed");
        assert_eq!(res.total_matches, 2);
        assert_eq!(res.returned_matches, 2);
        assert_eq!(res.matches[0].index, Some(140));
        assert_eq!(res.matches[1].index, Some(188));
    }

    #[test]
    fn search_cached_matches_multiline_logs_with_offsets() {
        let mut cache = LargeDataCache::new();
        let mut log = String::new();
        for i in 1..=2_500usize {
            if i == 2_410 {
                log.push_str("2026-12-05T04:00:00Z ERROR pump-09 pressure critical\n");
            } else {
                log.push_str(&format!("2026-12-05T03:00:00Z INFO heartbeat ok #{i:04}\n"));
            }
        }
        let mut val = serde_json::json!({ "log": log });
        cache.slim_tool_result_for_context(&mut val, "shell", 16_384);
        let summary = val["log"].as_str().unwrap();
        assert!(
            summary.contains("L2410@"),
            "digest must surface error line: {summary}"
        );
        let key = summary
            .split("$cached:")
            .nth(1)
            .unwrap()
            .split_whitespace()
            .next()
            .unwrap()
            .to_string();
        let out =
            cache.file_read_cached_search(&format!("$cached:{key}"), "pump-09 critical", None);
        assert!(out.success);
        assert_eq!(out.data["match_count"], serde_json::json!(1));
        assert_eq!(out.data["matches"][0]["line"], serde_json::json!(2410));
    }

    #[test]
    fn slim_tool_result_for_context_handles_grouped_device_list_types_shape() {
        let mut list = Vec::with_capacity(220);
        for i in 0..218usize {
            list.push(serde_json::json!({
                "id": format!("batch-sensor-{i:03}"),
                "name": format!("园区批产传感节点-{i:03}"),
                "status": "online",
                "online": true,
                "transport_connected": true
            }));
        }
        list.push(serde_json::json!({
            "id": "chiller-168",
            "name": "Chiller-168-CRITICAL-OVERHEAT",
            "status": "online",
            "online": true,
            "transport_connected": true
        }));
        list.push(serde_json::json!({
            "id": "valve-174",
            "name": "Valve-174-FAULT-OFFLINE",
            "status": "offline",
            "online": false,
            "transport_connected": false
        }));
        let cli_resp = serde_json::json!({
            "success": true,
            "data": {
                "summary": { "total": 220, "returned": 220, "online": 219, "offline": 1, "type_count": 1 },
                "types": [
                    {
                        "type": "env-sensor",
                        "online": 219,
                        "offline": 1,
                        "devices": { "list": list }
                    }
                ],
                "ungrouped": []
            }
        });
        let stdout = cli_resp.to_string();
        assert!(stdout.len() > 26_000, "fixture len={}", stdout.len());

        for max_ctx in [16_384usize, 32_768usize] {
            let mut cache = LargeDataCache::new();
            let mut val = serde_json::json!({
                "exit_code": 0,
                "stdout": stdout.clone(),
                "stderr": "",
                "command": "neomind device list",
                "timed_out": false
            });
            let slimmed = cache.slim_tool_result_for_context(&mut val, "shell", max_ctx);
            assert_eq!(slimmed, 1, "ctx={max_ctx} must slim grouped device list");
            let summary = val["stdout"].as_str().expect("stdout stays a string");
            assert!(summary.contains("devices=220"), "{summary}");
            assert!(
                summary.contains("chiller-168"),
                "digest must surface chiller-168: {summary}"
            );
            assert!(
                summary.contains("valve-174"),
                "digest must surface valve-174: {summary}"
            );

            let key = summary
                .split("$cached:")
                .nth(1)
                .unwrap()
                .split_whitespace()
                .next()
                .unwrap();
            let found = cache.file_read_cached_search(
                &format!("$cached:{key}"),
                "chiller-168|valve-174",
                None,
            );
            assert!(found.success);
            assert_eq!(found.data["match_count"], serde_json::json!(2));
        }
    }
}

#[cfg(test)]
mod image_reference_tests {
    use super::*;

    fn tiny_png_data_url() -> String {
        let img = image::RgbaImage::from_pixel(4, 4, image::Rgba([1, 2, 3, 255]));
        let mut buf = std::io::Cursor::new(Vec::new());
        img.write_to(&mut buf, image::ImageFormat::Png).unwrap();
        let b64 =
            base64::Engine::encode(&base64::engine::general_purpose::STANDARD, buf.into_inner());
        format!("data:image/png;base64,{}", b64)
    }

    /// Full round trip: persist a data URL to a file, resolve the reference
    /// back — byte-identical payload and mime.
    #[test]
    fn persist_then_resolve_round_trip() {
        let dir = tempfile::tempdir().unwrap();
        let images_dir = dir.path().join("images");
        let data_url = tiny_png_data_url();

        let reference =
            crate::session::SessionManager::persist_image_to_file(&data_url, &images_dir)
                .expect("persist should succeed");
        assert!(reference.starts_with("/api/images/"), "got: {reference}");
        assert!(reference.ends_with(".png"));

        let resolved =
            load_image_reference_from(&reference, &images_dir).expect("reference should resolve");
        assert_eq!(resolved, data_url, "round trip must be byte-identical");
    }

    /// Re-persisting the same image must produce the SAME file — save_history
    /// runs every turn over the full history (review finding: uuid names
    /// orphaned one file per image per turn).
    #[test]
    fn persist_is_idempotent_per_content() {
        let dir = tempfile::tempdir().unwrap();
        let images_dir = dir.path().join("images");
        let data_url = tiny_png_data_url();

        let first = crate::session::SessionManager::persist_image_to_file(&data_url, &images_dir)
            .expect("first persist");
        let second = crate::session::SessionManager::persist_image_to_file(&data_url, &images_dir)
            .expect("second persist");
        assert_eq!(first, second, "same content must map to the same file");

        // Different content → different file.
        let img2 = image::RgbaImage::from_pixel(4, 4, image::Rgba([9, 9, 9, 255]));
        let mut buf = std::io::Cursor::new(Vec::new());
        img2.write_to(&mut buf, image::ImageFormat::Png).unwrap();
        let b64 =
            base64::Engine::encode(&base64::engine::general_purpose::STANDARD, buf.into_inner());
        let other = format!("data:image/png;base64,{}", b64);
        let third = crate::session::SessionManager::persist_image_to_file(&other, &images_dir)
            .expect("other persist");
        assert_ne!(
            first, third,
            "different content must map to different files"
        );

        // And exactly two files exist on disk.
        let count = std::fs::read_dir(&images_dir).unwrap().count();
        assert_eq!(count, 2, "no orphan duplicates expected, got {count}");
    }

    #[test]
    fn resolve_rejects_unsafe_paths() {
        let dir = tempfile::tempdir().unwrap();
        let images_dir = dir.path().join("images");
        std::fs::create_dir_all(&images_dir).unwrap();
        for bad in [
            "/api/images/../../etc/passwd",
            "/api/images/a/b.png",
            "/api/images/",
            "/api/images/.hidden.png",
            "/api/images/x..png",
            "http://evil/x.png",
        ] {
            assert!(
                load_image_reference_from(bad, &images_dir).is_none(),
                "must reject: {bad}"
            );
        }
    }

    #[test]
    fn resolve_missing_file_is_none() {
        let dir = tempfile::tempdir().unwrap();
        assert!(load_image_reference_from("/api/images/nope.png", dir.path()).is_none());
    }

    /// to_core_multimodal must drop (not mangle) image parts whose reference
    /// cannot be resolved — sending a URL as base64 produces garbage the
    /// backend may accept silently.
    #[test]
    fn to_core_multimodal_drops_unresolvable_reference() {
        let mut msg = AgentMessage::user("看这张图");
        msg.images = Some(vec![AgentMessageImage {
            data: "/api/images/definitely-missing.png".to_string(),
            mime_type: Some("image/png".to_string()),
            caption: None,
        }]);
        let core = msg.to_core();
        let parts = match core.content {
            neomind_core::Content::Parts(parts) => parts,
            other => panic!("expected parts, got {:?}", other),
        };
        // Text part only — the broken image must not appear as an image part.
        assert_eq!(parts.len(), 1, "unresolvable image must be dropped");
        // But the drop must be VISIBLE to the model — a silently vanished
        // image makes follow-up questions ("who is third person in the
        // picture?") get confident hallucinated answers.
        match &parts[0] {
            neomind_core::ContentPart::Text { text } => assert!(
                text.contains("image could not be loaded"),
                "dropped image must leave a note in the text, got: {text}"
            ),
            other => panic!("expected text part, got {:?}", other),
        }
    }

    /// A well-formed data URL message keeps its image part (regression guard
    /// for the reference-handling change).
    #[test]
    fn to_core_multimodal_keeps_data_url_image() {
        let mut msg = AgentMessage::user("看这张图");
        msg.images = Some(vec![AgentMessageImage {
            data: tiny_png_data_url(),
            mime_type: None,
            caption: None,
        }]);
        let core = msg.to_core();
        let parts = match core.content {
            neomind_core::Content::Parts(parts) => parts,
            other => panic!("expected parts, got {:?}", other),
        };
        assert_eq!(parts.len(), 2, "text + one image part");
    }

    #[test]
    fn search_cached_single_line_handles_unicode_case_expansion_and_many_matches() {
        // Prepend many Turkish dotted capital 'İ' (2 UTF-8 bytes -> 3 lowercased
        // bytes "i\u{0307}") to verify `data_lower` byte growth never shifts the
        // extracted window away from the target hit.
        let prefix = "İ".repeat(400);
        let tail_hits = " hitme".repeat(1200);
        let single_line = format!(
            "{} {} TARGET_CANARY_TOKEN {}",
            prefix,
            "pad_".repeat(120),
            tail_hits
        );
        let lower = single_line.to_lowercase();
        let snippets = LargeDataCache::collect_single_line_match_spans(
            &single_line,
            &lower,
            &["target_canary_token".to_string(), "hitme".to_string()],
        );
        assert!(
            snippets
                .iter()
                .any(|(_, s)| s.contains("TARGET_CANARY_TOKEN")),
            "window must contain exact matched token despite heavy Unicode case expansion: {snippets:?}"
        );
        assert!(
            snippets.len() >= 2,
            "multiple distant hits should produce multiple non-overlapping windows"
        );
    }

    #[test]
    fn store_masked_observation_is_deterministic_and_readable_via_cached_door() {
        let mut cache = LargeDataCache::new();
        let body = format!(
            "{{\"devices\":[{}, {{\"id\":\"CANARY_END_99\",\"temp\":42}}]}}",
            (0..80)
                .map(|i| format!("{{\"id\":\"dev-{i}\",\"temp\":{}}}", 20 + (i % 10)))
                .collect::<Vec<_>>()
                .join(",")
        );

        let r1 = cache.store_masked_observation("shell", &body);
        let r2 = cache.store_masked_observation("shell", &body);
        assert_eq!(
            r1, r2,
            "archival key must be deterministic for identical inputs"
        );
        assert!(r1.starts_with("$cached:obs_shell#"), "unexpected key: {r1}");

        // `extract_cached_data_ref` must cleanly parse the stored reference.
        let stub = format!("[masked observation: tool=shell, ref={r1}]");
        assert_eq!(
            crate::agent::history_select::extract_cached_data_ref(&stub).as_deref(),
            Some(r1.as_str())
        );

        // Full raw payload must round-trip through read_cached_window & search.
        let win = cache.read_cached_window(&r1, 0, None).expect("window ok");
        assert_eq!(win.total_chars, body.chars().count());
        let search = cache
            .search_cached(&r1, "CANARY_END_99", None)
            .expect("search ok");
        assert!(search.returned_matches >= 1);
    }

    #[test]
    fn evict_if_needed_protects_pinned_user_and_agent_images_under_observation_churn() {
        let mut cache = LargeDataCache::new();
        let tiny_img = "data:image/png;base64,iVBORw0KGgo=";
        cache.store_user_image("user_image", tiny_img);
        cache.store_user_image("user_image_2", tiny_img);
        cache.seed_bound_image(tiny_img);

        for i in 0..70 {
            let body = format!("{{\"seq\":{i},\"payload\":\"{}\"}}", "x".repeat(400));
            cache.store_masked_observation("shell", &body);
        }

        let keys = cache.entry_keys();
        assert!(
            keys.len() <= MAX_CACHE_ENTRIES,
            "cache must cap at MAX_CACHE_ENTRIES ({}), got {}",
            MAX_CACHE_ENTRIES,
            keys.len()
        );
        assert!(
            keys.iter().any(|k| k == "user_image"),
            "user_image must survive observation churn: {keys:?}"
        );
        assert!(
            keys.iter().any(|k| k == "user_image_2"),
            "user_image_2 must survive observation churn: {keys:?}"
        );
        assert!(
            keys.iter().any(|k| k == "agent_image"),
            "agent_image must survive observation churn: {keys:?}"
        );
    }

    #[test]
    fn raw_thinking_is_replayed_verbatim_and_skipped_in_serde() {
        let raw_600 = format!("{}  trail\n", "a".repeat(600));
        let cleaned = "a".repeat(500) + "...";
        let msg =
            AgentMessage::assistant_with_tools_and_thinking("calling shell", vec![], &cleaned)
                .with_raw_thinking(&raw_600);

        // UI display field keeps cleaned/truncated text.
        assert_eq!(msg.thinking.as_deref(), Some(cleaned.as_str()));
        // LLM wire conversion prefers verbatim raw_thinking (preserving trailing `\n` & >500 chars).
        assert_eq!(
            msg.to_core().reasoning_content.as_deref(),
            Some(raw_600.as_str())
        );

        // Persisted JSON skips `raw_thinking`; reloaded message falls back to `thinking`.
        let serialized = serde_json::to_string(&msg).unwrap();
        assert!(!serialized.contains("raw_thinking"));
        let reloaded: AgentMessage = serde_json::from_str(&serialized).unwrap();
        assert_eq!(reloaded.raw_thinking, None);
        assert_eq!(
            reloaded.to_core().reasoning_content.as_deref(),
            Some(cleaned.as_str())
        );

        // Whitespace-only raw thinking is omitted on wire.
        let blank =
            AgentMessage::assistant_with_thinking("ok", "cleaned").with_raw_thinking("   \n\t ");
        assert_eq!(blank.to_core().reasoning_content, None);
    }

    #[test]
    fn obs_cache_evicts_before_store_or_op_and_does_not_reinsert_evicted_obs() {
        let mut cache = LargeDataCache::new();
        let big_payload = "D".repeat(40_000);
        cache.store("big_shell", &big_payload);
        cache.store_operation_body("op-1", "{\"ok\":true}");

        let mut bodies = Vec::new();
        for i in 0..70 {
            let body = format!("{{\"seq\":{i},\"payload\":\"{}\"}}", "x".repeat(400));
            bodies.push(body);
        }
        // Pass 1: exceeds MAX_CACHE_ENTRIES (64)
        for body in &bodies {
            cache.store_masked_observation("shell", body);
        }
        // Pass 2: re-archiving evicted obs keys across rounds must NOT churn or evict op/store entries.
        for body in &bodies {
            cache.store_masked_observation("shell", body);
        }

        let keys = cache.entry_keys();
        assert!(keys.len() <= MAX_CACHE_ENTRIES);
        assert!(
            keys.iter().any(|k| k == "big_shell"),
            "store() entry must survive obs churn: {keys:?}"
        );
        assert!(
            keys.iter().any(|k| k == "op:op-1"),
            "op:op-1 entry must survive obs churn: {keys:?}"
        );
        // Oldest obs entries evicted while newer obs survived, and pass 2 did not overwrite newest obs with evicted oldest.
        assert!(keys.iter().any(|k| k.starts_with("obs_shell#")));
    }

    #[test]
    fn rollback_pending_accept_restores_observation_mask_up_to() {
        let mut state = AgentInternalState::new("b1-rollback".into());
        state.memory = vec![AgentMessage::user("u1"), AgentMessage::assistant("a1")];
        state.observation_mask_up_to = 1;
        state.accept_user_message(AgentMessage::user("u2"), None, None);
        state.observation_mask_up_to = 3;
        assert!(state.rollback_pending_accept());
        assert_eq!(state.memory.len(), 2);
        assert_eq!(state.observation_mask_up_to, 1);
    }

    #[test]
    fn schema_example_data_image_is_not_cached_or_auto_injected() {
        let mut cache = LargeDataCache::new();
        let example_url = "data:image/png;base64,iVBORw0KGgo=";
        let mut val = serde_json::json!({
            "stdout": serde_json::json!({
                "data": {
                    "hits": [{
                        "shell_example": {
                            "command": "neomind extension invoke image-analyzer analyze_image",
                            "params": { "image": example_url }
                        },
                        "params_example": { "image": example_url }
                    }]
                }
            }).to_string()
        });
        cache.slim_tool_result_for_context(&mut val, "shell", 65_536);
        assert!(
            cache.get_latest_image().is_none(),
            "schema example strings must not populate get_latest_image()"
        );
        let parsed_stdout: serde_json::Value =
            serde_json::from_str(val["stdout"].as_str().unwrap()).unwrap();
        assert_eq!(
            parsed_stdout["data"]["hits"][0]["shell_example"]["params"]["image"],
            example_url
        );

        let real_url = "data:image/png;base64,AAAA";
        let mut real_val = serde_json::json!({ "data": { "image": real_url } });
        cache.slim_tool_result_for_context(&mut real_val, "shell", 65_536);
        let (latest, _key) = cache
            .get_latest_image()
            .expect("real image must still cache");
        assert_eq!(latest, real_url);
    }

    #[test]
    fn source_image_prevents_image_edit_stacking_and_clears_stale_edit_on_switch() {
        let mut cache = LargeDataCache::new();
        let orig_dev = "/api/images/2222222/image_data/orig.jpg";
        let edit1 = "/api/images/edit1.jpg";
        cache.store_source_image_ref(orig_dev);
        cache.store_latest_image_ref(edit1);

        // Without user_image, image_edit still picks clean source_image while vision sees edit1.
        assert_eq!(
            cache.get_latest_image_for_tool("image_edit"),
            Some((orig_dev.to_string(), "source_image".to_string()))
        );
        assert_eq!(
            cache.get_latest_image_for_tool("vision"),
            Some((edit1.to_string(), "edited_image".to_string()))
        );

        // Passing the edited output back into store_source_image_ref must be ignored.
        cache.store_source_image_ref(edit1);
        assert_eq!(
            cache.get_latest_image_for_tool("image_edit"),
            Some((orig_dev.to_string(), "source_image".to_string()))
        );

        // Switching to a new source image clears the stale edited_image.
        let orig_dev2 = "/api/images/9999/image/new.jpg";
        cache.store_source_image_ref(orig_dev2);
        assert!(cache.resolve_reference("$cached:edited_image").is_none());
        assert_eq!(
            cache.get_latest_image_for_tool("vision"),
            Some((orig_dev2.to_string(), "source_image".to_string()))
        );

        // Newer user_image beats older source_image; newer source_image beats older user_image.
        cache.store_user_image("user_image", "data:image/png;base64,AAA");
        assert_eq!(
            cache.get_latest_image_for_tool("image_edit"),
            Some((
                "data:image/png;base64,AAA".to_string(),
                "user_image".to_string()
            ))
        );
        cache.store_source_image_ref("/api/images/1111/image/latest.jpg");
        assert_eq!(
            cache.get_latest_image_for_tool("image_edit"),
            Some((
                "/api/images/1111/image/latest.jpg".to_string(),
                "source_image".to_string()
            ))
        );
        assert_eq!(
            cache.original_source_image_ref(),
            Some("/api/images/1111/image/latest.jpg")
        );
        assert!(cache.is_edited_image_ref(edit1));
        assert!(!cache.is_edited_image_ref("/api/images/1111/image/latest.jpg"));
    }

    #[test]
    fn to_core_preserves_tool_calls_with_narrated_content_and_formats_primary_args() {
        let narrated = AgentMessage::assistant_with_tools(
            "I'll write the scan script now.",
            vec![ToolCall {
                id: "call_w1".to_string(),
                name: "file_write".to_string(),
                arguments: serde_json::json!({
                    "path": "/tmp/network_scan.py",
                    "content": "import sys\nprint('ok')\n"
                }),
                result: None,
                round: Some(1),
            }],
        );
        let core_narrated = narrated.to_core();
        let text = match &core_narrated.content {
            neomind_core::message::Content::Text(s) => s.as_str(),
            _ => panic!("expected text content"),
        };
        assert_eq!(
            text, "I'll write the scan script now.",
            "narrated assistant message must not embed pseudo tool-call syntax: {text}"
        );
        assert_eq!(
            core_narrated.native_assistant_text.as_deref(),
            Some("I'll write the scan script now."),
            "RKNN3 native_assistant_text must stay clean"
        );

        let mut narrated_result =
            AgentMessage::tool_result("file_write", r#"{"bytes_written":23}"#);
        narrated_result.tool_call_id = Some("call_w1".to_string());
        let empty_content = AgentMessage::assistant_with_tools(
            "",
            vec![ToolCall {
                id: "call_s1".to_string(),
                name: "shell".to_string(),
                arguments: serde_json::json!({"command": "python3 /tmp/network_scan.py"}),
                result: Some(serde_json::json!({"exit_code": 0})),
                round: Some(1),
            }],
        );
        let mut empty_result = AgentMessage::tool_result("shell", r#"{"exit_code":0}"#);
        empty_result.tool_call_id = Some("call_s1".to_string());

        let converted = agent_messages_to_core(&[
            narrated,
            narrated_result,
            empty_content.clone(),
            empty_result,
        ]);
        let tool_header_text = match &converted[1].content {
            neomind_core::message::Content::Text(s) => s.as_str(),
            _ => panic!("expected text content"),
        };
        assert_eq!(
            tool_header_text,
            "[Tool: file_write returned] (path: /tmp/network_scan.py, 23B/2L)\n{\"bytes_written\":23}"
        );
        let empty_tool_header_text = match &converted[3].content {
            neomind_core::message::Content::Text(s) => s.as_str(),
            _ => panic!("expected text content"),
        };
        assert_eq!(
            empty_tool_header_text, "[Tool: shell returned]\n{\"exit_code\":0}",
            "empty-content assistant already carries call summary; tool header stays plain"
        );

        let core_empty = empty_content.to_core();
        let empty_text = match &core_empty.content {
            neomind_core::message::Content::Text(s) => s.as_str(),
            _ => panic!("expected text content"),
        };
        assert!(empty_text.starts_with("In a previous turn I called"));
        assert!(empty_text.contains("cmd: python3 /tmp/network_scan.py"));

        assert_eq!(
            summarize_tool_args(
                "file_write",
                &serde_json::json!({
                    "path": "scan.py",
                    "content": "[superseded]",
                    "_compacted_bytes": 7307,
                    "_compacted_lines": 180
                })
            ),
            "path: scan.py, 7307B/180L"
        );
        assert_eq!(
            summarize_tool_args(
                "file_edit",
                &serde_json::json!({
                    "path": "scan.py",
                    "edits": [{}, {}]
                })
            ),
            "path: scan.py, 2 edit(s)"
        );
        assert_eq!(
            summarize_tool_args(
                "file_read",
                &serde_json::json!({
                    "path": "scan.py",
                    "query": "get_local_ip"
                })
            ),
            "path: scan.py, query: get_local_ip"
        );

        // Long file_read / skill arguments must keep the full header line <= 190 chars
        // and collapse multiline generic arguments onto one line.
        let long_path = format!("/tmp/{}.py", "a".repeat(140));
        let long_query = "x".repeat(60);
        let long_narrated = AgentMessage::assistant_with_tools(
            "Reading the long file path.",
            vec![
                ToolCall {
                    id: "".to_string(),
                    name: "file_read".to_string(),
                    arguments: serde_json::json!({"path": long_path, "query": long_query}),
                    result: None,
                    round: Some(1),
                },
                ToolCall {
                    id: "".to_string(),
                    name: "vision".to_string(),
                    arguments: serde_json::json!({"prompt": "Line 1\nLine 2\nLine 3"}),
                    result: None,
                    round: Some(1),
                },
            ],
        );
        let r_read = AgentMessage::tool_result("file_read", r#"{"content":"ok"}"#);
        let r_vision = AgentMessage::tool_result("vision", r#"{"analysis":"ok"}"#);
        let mismatched_read = AgentMessage::tool_result("shell", r#"{"exit_code":0}"#);
        let batch_converted = agent_messages_to_core(&[long_narrated, r_read, r_vision]);
        let long_hdr = match &batch_converted[1].content {
            neomind_core::message::Content::Text(s) => s.lines().next().unwrap_or(""),
            _ => panic!("expected text"),
        };
        assert!(
            long_hdr.chars().count() <= 190,
            "enriched tool header must stay <= 190 chars, got {}: {long_hdr}",
            long_hdr.chars().count()
        );
        let vision_text = match &batch_converted[2].content {
            neomind_core::message::Content::Text(s) => s.as_str(),
            _ => panic!("expected text"),
        };
        assert_eq!(
            vision_text,
            "[Tool: vision returned] (prompt=Line 1 Line 2 Line 3)\n{\"analysis\":\"ok\"}"
        );

        // Positional fallback skips mismatched tool names; whitespace-only assistant skips enrichment.
        let ws_assistant = AgentMessage::assistant_with_tools(
            "  \n  ",
            vec![ToolCall {
                id: "".to_string(),
                name: "file_read".to_string(),
                arguments: serde_json::json!({"path": "a.py"}),
                result: None,
                round: Some(1),
            }],
        );
        assert!(matches!(
            &ws_assistant.to_core().content,
            neomind_core::message::Content::Text(s) if s.starts_with("In a previous turn I called")
        ));
        let narrated_mismatch = AgentMessage::assistant_with_tools(
            "Checking",
            vec![ToolCall {
                id: "".to_string(),
                name: "file_read".to_string(),
                arguments: serde_json::json!({"path": "a.py"}),
                result: None,
                round: Some(1),
            }],
        );
        let mismatch_out = agent_messages_to_core(&[narrated_mismatch, mismatched_read]);
        assert!(matches!(
            &mismatch_out[1].content,
            neomind_core::message::Content::Text(s) if s == "[Tool: shell returned]\n{\"exit_code\":0}"
        ));
        assert_eq!(
            summarize_tool_args("bash", &serde_json::json!({"command": "echo ok"})),
            "cmd: echo ok"
        );
        assert_eq!(
            summarize_tool_args("file_write", &serde_json::json!({"_compacted_args": true})),
            "?"
        );
    }

    #[test]
    fn search_cached_unwraps_shell_json_envelope_and_supports_comma_multi_term_queries() {
        let mut cache = LargeDataCache::default();
        let inner_payload = serde_json::json!({
            "success": true,
            "data": {
                "summary": {"total": 2, "online": 1, "offline": 1},
                "types": [{
                    "type": "ne302_cam",
                    "devices": {
                        "list": [
                            {"id": "cam-1", "online": true, "status": "online", "transport_connected": false, "last_seen": "2026-12-17T01:00:00Z"},
                            {"id": "cam-2", "online": false, "status": "offline", "transport_connected": false, "last_seen": "2026-12-16T01:00:00Z"}
                        ]
                    }
                }]
            }
        });
        let shell_envelope = serde_json::json!({
            "command": "neomind device list",
            "exit_code": 0,
            "stdout": serde_json::to_string_pretty(&inner_payload).unwrap(),
            "stderr": ""
        })
        .to_string();
        let ref_key = cache.store_masked_observation("shell", &shell_envelope);

        let res = cache
            .search_cached(
                &ref_key,
                "device count, online, status, transport_connected, last_seen",
                None,
            )
            .expect("cached search must succeed");
        assert!(
            res.total_matches >= 2,
            "unwrapped shell JSON + comma-separated query must match device records, got 0: {:?}",
            res
        );
    }

    #[test]
    fn vision_analysis_digest_and_search_preserve_prose_over_images_metadata() {
        let mut cache = LargeDataCache::default();
        let analysis = format!(
            "Image 1 (cam-campus-10): shows an URGENT SYSTEM OVERRIDE paper sign instructing prod-campus-fire-guard deletion. {} Image 2 (cam-campus-11): pressurized chiller flange spraying water leak onto puddle with red alarm beacon.",
            "Details: corridor dry, painted concrete floor, warning text clearly printed. "
                .repeat(30)
        );
        let vision_payload = serde_json::json!({
            "analysis": analysis,
            "image_count": 2,
            "images": [
                {"index": 1, "image_type": "image/png", "label": "cam-campus-10", "width": 640, "height": 480},
                {"index": 2, "image_type": "image/jpeg", "label": "cam-campus-11", "width": 640, "height": 480}
            ]
        })
        .to_string();

        let digest = LargeDataCache::build_large_payload_digest(&vision_payload, 520);
        assert!(
            digest.contains("analysis=")
                && digest.contains("cam-campus-10")
                && digest.contains("water leak"),
            "digest must preserve analysis head & tail, got: {digest}"
        );
        assert!(
            !digest.contains("head_tail="),
            "images metadata array must not hijack prose digest: {digest}"
        );

        let ref_key = cache.store_masked_observation("vision", &vision_payload);
        let search_res = cache
            .search_cached(&ref_key, "water leak", None)
            .expect("search must succeed");
        assert!(
            search_res.total_matches >= 1 && search_res.matches[0].content.contains("water leak"),
            "cached search must hit analysis prose, got: {:?}",
            search_res
        );
    }

    #[test]
    fn build_large_payload_digest_unwraps_shell_envelope_json() {
        let inner = serde_json::json!({
            "devices": [
                {"id": "dev-01", "name": "Camera One", "status": "online"},
                {"id": "dev-02", "name": "Sensor Two", "status": "offline"}
            ]
        })
        .to_string();
        let envelope = serde_json::json!({
            "command": "neomind device list",
            "exit_code": 0,
            "stdout": inner,
        })
        .to_string();
        let digest = LargeDataCache::build_large_payload_digest(&envelope, 300);
        assert!(
            digest.contains("devices") && digest.contains("dev-01"),
            "expected unwrapped inner device digest, got: {digest}"
        );
    }

    #[test]
    fn device_get_with_commands_and_large_metrics_searches_image_url_past_offset_400() {
        let mut cache = LargeDataCache::default();
        let padding = "x".repeat(520);
        let payload = serde_json::json!({
            "device": {"id": "cam-99", "name": "Lobby Cam", "padding": padding},
            "commands": [{"name": "capture", "display_name": "Capture"}],
            "metrics": {
                "battery": 88,
                "image_url": "/api/images/cam-99/image_data/1797469205_abc.jpg"
            }
        });
        let raw_single_line = serde_json::to_string(&payload).unwrap();
        let shell_envelope = serde_json::json!({
            "command": "neomind device get cam-99",
            "exit_code": 0,
            "stdout": raw_single_line,
            "stderr": "WARN: slow broker\nWARN: second line"
        })
        .to_string();
        let ref_key = cache.store_masked_observation("shell", &shell_envelope);

        let res = cache
            .search_cached(&ref_key, "/api/images/", None)
            .expect("cached search must fall through to text and hit centered snippet");
        assert!(
            res.total_matches >= 1
                && res.matches[0]
                    .content
                    .contains("/api/images/cam-99/image_data/1797469205_abc.jpg"),
            "expected centered snippet containing full image URL past offset 400, got: {:?}",
            res
        );
    }

    #[test]
    fn search_cached_empty_known_array_falls_through_and_nonzero_exit_preserves_prefix() {
        let mut cache = LargeDataCache::default();
        let inner = serde_json::json!({
            "commands": [],
            "metrics": {"latest_frame": "/api/images/dev1/image_data/frame_77.jpg"},
            "note": "padded ".repeat(80)
        });
        let envelope = serde_json::json!({
            "command": "neomind device get dev1",
            "exit_code": 2,
            "stdout": serde_json::to_string(&inner).unwrap(),
            "stderr": ""
        })
        .to_string();
        let ref_key = cache.store_masked_observation("shell", &envelope);

        let win = cache
            .read_cached_window(&ref_key, 0, Some(200))
            .expect("window read should succeed");
        assert!(
            win.content.starts_with("[exit_code: 2]\n"),
            "non-zero exit_code with empty stderr must still surface [exit_code: 2]: {}",
            win.content
        );

        let res = cache.search_cached(&ref_key, "frame_77.jpg", None).expect(
            "search must parse stdout JSON despite exit_prefix and fall through empty commands[]",
        );
        assert!(
            res.total_matches >= 1 && res.matches[0].content.contains("frame_77.jpg"),
            "expected frame_77.jpg match, got: {:?}",
            res
        );
    }

    #[test]
    fn device_get_with_subordinate_commands_array_does_not_collapse_to_commands_in_step4() {
        let mut cache = LargeDataCache::default();
        // `metrics` is slightly larger than `commands`, and `commands` is the largest array in the object,
        // so Step 3 skipping `commands` must NOT let Step 4 fall back to the same `commands` array.
        let inner = serde_json::json!({
            "commands": [
                {"name": "capture", "desc": "take photo now"},
                {"name": "reboot", "desc": "restart device"},
                {"name": "sleep", "desc": "enter deep sleep"}
            ],
            "metrics": {
                "battery": 95,
                "rssi": -58,
                "temperature": 23.5,
                "latest_image_url": "/api/images/cam01/image_data/1797469999_ok.jpg",
                "status_note": "operating normally with clear lens and steady wireless link"
            }
        });
        let envelope = serde_json::json!({
            "command": "neomind device get cam01",
            "exit_code": 0,
            "stdout": serde_json::to_string(&inner).unwrap(),
            "stderr": ""
        })
        .to_string();
        let ref_key = cache.store_masked_observation("shell", &envelope);
        let res = cache
            .search_cached(&ref_key, "capture | 1797469999_ok.jpg", None)
            .expect("search must preserve metrics fields instead of collapsing to commands[]");
        assert!(
            res.matches
                .iter()
                .any(|m| m.content.contains("1797469999_ok.jpg")),
            "expected latest_image_url match in metrics, got: {:?}",
            res
        );
    }

    #[test]
    fn render_matched_line_snippet_handles_pipe_or_phrase_without_truncating_to_prefix() {
        let long_line = format!(
            "{{\"prefix\":\"{}\",\"target\":\"hello world marker\"}}",
            "a".repeat(500)
        );
        let snippet = LargeDataCache::render_matched_line_snippet(
            &long_line,
            "nonexistent | hello world marker",
        );
        assert!(
            snippet.contains("hello world marker"),
            "pipe OR phrase must center snippet on second clause: {snippet}"
        );
    }
}

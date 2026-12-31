//! Host-injected ports for LLM, tools, vision, and image fetch.

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use tokio_util::sync::CancellationToken;

use crate::error::{AgentError, Result};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CapabilityClass {
    ReadOnly,
    SideEffect,
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct OperationCapability {
    pub class: CapabilityClass,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scope: Option<String>,
    pub idempotent: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LlmBackendCapabilities {
    pub multimodal: bool,
    pub tools: bool,
    pub model: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LlmImage {
    /// Raw base64 payload (without `data:...;base64,` prefix) when `mime_type` is `Some`,
    /// or an image URL (`/api/images/...`, `http(s)://...`) when `mime_type` is `None`.
    pub data: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mime_type: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
}

/// One prior execution turn passed as chat-style multi-turn context.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConversationTurn {
    pub user: String,
    pub assistant: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LlmRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_id: Option<String>,
    pub backend_id: Option<String>,
    pub system: String,
    pub user: String,
    pub tools_enabled: bool,
    /// When `tools_enabled` is true: `Some(list)` restricts tool calling to those
    /// names (non-empty); `None` allows all enabled tools (`ToolPolicy::Unrestricted`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub allowed_tools: Option<Vec<String>>,
    /// Optional command allowlist for command-capable tools (e.g. `shell`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub allowed_commands: Vec<String>,
    /// When true, request grammar-constrained JSON object output on tool-less synthesis turns.
    #[serde(default)]
    pub expect_json: bool,
    /// Optional JSON Schema enforcing the exact output field types (e.g.
    /// `boolean`, `enum`, `Score` numeric range, `BoundedInt` integer range)
    /// whenever the main LLM synthesizes structured output without System One.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub json_schema: Option<serde_json::Value>,
    /// When true, this is a dry-run/test execution; side-effect tools must be rejected.
    #[serde(default)]
    pub dry_run: bool,
    /// When true, the agent already has managed external notification delivery
    /// configured (`notify.channels` non-empty with `on_complete` or `on_alert`).
    /// Autonomous tool loops must block manual `neomind message send` so runs
    /// never double-deliver or broadcast to unauthorized channels.
    #[serde(default)]
    pub managed_notify_enabled: bool,
    /// Sliding multi-turn task history from recent formal runs (oldest → newest).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub history_turns: Vec<ConversationTurn>,
    /// Multimodal image attachments extracted from evidence / caller input.
    /// Kept out of the text prompt so base64 payloads never tokenize into
    /// hundreds of thousands of text tokens.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub images: Vec<LlmImage>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LlmResponse {
    pub text: String,
    #[serde(default)]
    pub alert_criteria_met: bool,
    /// Tool calls executed inside the LLM port's multi-round loop.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tool_calls: Vec<crate::model::ToolCallTrace>,
}

#[async_trait]
pub trait LlmPort: Send + Sync {
    async fn resolve_backend(&self, backend_id: Option<&str>) -> Result<LlmBackendCapabilities>;

    async fn complete(&self, request: LlmRequest, cancel: CancellationToken)
    -> Result<LlmResponse>;
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolFilter {
    pub allowed: Option<Vec<String>>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolSpec {
    pub name: String,
    pub description: String,
    pub capability: OperationCapability,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolInvocation {
    pub name: String,
    pub arguments: serde_json::Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub extension_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub operation: Option<String>,
}

#[derive(Debug, Clone, Default)]
pub struct ToolExecContext {
    pub dry_run: bool,
    pub execution_id: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolOutput {
    pub ok: bool,
    pub value: serde_json::Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[async_trait]
pub trait ToolRegistryPort: Send + Sync {
    fn list_definitions(&self, filter: &ToolFilter) -> Vec<ToolSpec>;

    fn inspect_capability(&self, call: &ToolInvocation) -> OperationCapability;

    async fn execute(&self, call: ToolInvocation, ctx: &ToolExecContext) -> Result<ToolOutput>;
}

/// Host adapter that reads authorized extension/device inputs for InputPipeline.
#[async_trait]
pub trait SourceReadPort: Send + Sync {
    async fn read_extension(
        &self,
        extension_id: &str,
        operation: &str,
        params: &serde_json::Value,
        timeout_secs: u32,
    ) -> Result<SourceReadResult>;

    async fn read_device_metric(
        &self,
        device_id: &str,
        field: &str,
        params: &serde_json::Value,
        timeout_secs: u32,
    ) -> Result<SourceReadResult>;

    /// Read a published upstream AI output metric (`ai:{agent_id}:{field}`).
    async fn read_upstream_ai(
        &self,
        agent_id: &str,
        field: &str,
        _params: &serde_json::Value,
        _timeout_secs: u32,
    ) -> Result<SourceReadResult> {
        Err(AgentError::Source {
            key: format!("ai:{agent_id}:{field}"),
            reason: "upstream AI source reader not configured".into(),
        })
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SourceReadResult {
    pub source_id: String,
    pub binding_proof: String,
    pub observed_at: Option<i64>,
    pub valid_window: Option<(i64, i64)>,
    pub value: serde_json::Value,
}

/// Notification delivery port (host wires real channels; tests use FakeReceiver).
#[async_trait]
pub trait NotifyPort: Send + Sync {
    async fn deliver(
        &self,
        channel: &str,
        subject: &str,
        body: &str,
        execution_id: &str,
    ) -> Result<()>;

    /// Deliver with explicit outreach-gate bypass control (e.g. when `on_complete`
    /// is enabled and deduplicated into `on_alert`, or for `on_failure`).
    async fn deliver_with_options(
        &self,
        channel: &str,
        subject: &str,
        body: &str,
        execution_id: &str,
        _bypass_outreach_gate: bool,
    ) -> Result<()> {
        self.deliver(channel, subject, body, execution_id).await
    }

    /// Deliver with explicit control over whether an in-app message row should
    /// also be persisted (set `persist_in_app = false` for channels `1..N` in a
    /// multi-channel fan-out so one execution creates at most one in-app message).
    async fn deliver_with_persistence(
        &self,
        channel: &str,
        subject: &str,
        body: &str,
        execution_id: &str,
        bypass_outreach_gate: bool,
        _persist_in_app: bool,
    ) -> Result<()> {
        self.deliver_with_options(channel, subject, body, execution_id, bypass_outreach_gate)
            .await
    }
}

/// What a successful controlled-action invoke actually proves.
///
/// Broker/extension acceptance is **not** a device acknowledgment — only
/// [`SideEffectReceipt::Confirmed`] may be surfaced as "device executed".
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SideEffectReceipt {
    /// Gateway / extension / adapter accepted the request; device ACK absent.
    Accepted,
    /// Device explicitly acknowledged (or physical effect verified).
    Confirmed,
}

/// Device/extension write port for controlled actions.
#[async_trait]
pub trait SideEffectPort: Send + Sync {
    async fn invoke(
        &self,
        destination: &str,
        action: &str,
        params: &serde_json::Value,
        execution_id: &str,
    ) -> Result<SideEffectReceipt>;
}

/// Clock port for deterministic tests.
pub trait ClockPort: Send + Sync {
    fn now_ms(&self) -> i64;
}

pub struct SystemClock;

impl ClockPort for SystemClock {
    fn now_ms(&self) -> i64 {
        chrono::Utc::now().timestamp_millis()
    }
}

pub struct FixedClock {
    pub now_ms: std::sync::atomic::AtomicI64,
}

impl FixedClock {
    pub fn new(now_ms: i64) -> Self {
        Self {
            now_ms: std::sync::atomic::AtomicI64::new(now_ms),
        }
    }

    pub fn set(&self, now_ms: i64) {
        self.now_ms
            .store(now_ms, std::sync::atomic::Ordering::SeqCst);
    }
}

impl ClockPort for FixedClock {
    fn now_ms(&self) -> i64 {
        self.now_ms.load(std::sync::atomic::Ordering::SeqCst)
    }
}

/// No-op LLM used when ToolPolicy::Disabled and single-pass summarises locally.
pub struct LocalBriefLlm;

#[async_trait]
impl LlmPort for LocalBriefLlm {
    async fn resolve_backend(&self, _backend_id: Option<&str>) -> Result<LlmBackendCapabilities> {
        Ok(LlmBackendCapabilities {
            multimodal: false,
            tools: false,
            model: "local-brief".into(),
        })
    }

    async fn complete(
        &self,
        request: LlmRequest,
        _cancel: CancellationToken,
    ) -> Result<LlmResponse> {
        // Deterministic single-pass: echo structured evidence into a brief.
        // Never treat a bare "OVERLOAD" substring as positive (negations).
        let alert = crate::runner::alert_from_model_text(&request.user);
        Ok(LlmResponse {
            text: request.user,
            alert_criteria_met: alert,
            tool_calls: Vec::new(),
        })
    }
}

/// Reject-all tool registry (ToolPolicy::Disabled path).
pub struct DisabledTools;

#[async_trait]
impl ToolRegistryPort for DisabledTools {
    fn list_definitions(&self, _filter: &ToolFilter) -> Vec<ToolSpec> {
        vec![]
    }

    fn inspect_capability(&self, _call: &ToolInvocation) -> OperationCapability {
        OperationCapability {
            class: CapabilityClass::Unknown,
            scope: None,
            idempotent: false,
        }
    }

    async fn execute(&self, call: ToolInvocation, _ctx: &ToolExecContext) -> Result<ToolOutput> {
        Err(AgentError::ToolRejected(format!(
            "tools disabled; refused {}",
            call.name
        )))
    }
}

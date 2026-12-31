//! AI Agents handlers for user-defined automation agents.

use axum::{
    Json,
    extract::{Path, Query, State},
};
use serde_json::{Value, json};
use std::sync::Arc;

use neomind_agent::llm_backends::get_instance_manager;
use neomind_ai_agent::error::AgentError;
use neomind_ai_agent::model::{
    AgentSpec, AgentSpecDraft, AgentSpecPatch, EffectivePlan, RunResponse,
};
use neomind_ai_agent::service::plan_from_spec;
use neomind_storage::{
    AgentExecutionRecord, AgentMemory, AgentRecordStore, AgentStatus, ExecutionStatus, UserMessage,
};

/// Map a store error to a response WITHOUT lying about the status: a
/// NotFound (e.g. "Agent X not found") is a 404, not a 500 — third-party
/// consumers branch on status codes.
fn store_error_to_response(context: &str, e: neomind_storage::Error) -> ErrorResponse {
    match e {
        neomind_storage::Error::NotFound(msg) => {
            ErrorResponse::not_found(format!("{context}: {msg}"))
        }
        other => ErrorResponse::internal(format!("{context}: {other}")),
    }
}

fn map_agent_error(e: AgentError) -> ErrorResponse {
    match e {
        AgentError::NotFound(id) => ErrorResponse::not_found(format!("Agent {id}")),
        AgentError::InvalidConfig(m) => ErrorResponse::validation(m),
        AgentError::Busy => ErrorResponse::conflict("agent is busy"),
        AgentError::NotRunnable(s) => ErrorResponse::bad_request(format!("agent is {s}")),
        AgentError::ToolRejected(m) => ErrorResponse::bad_request(m),
        AgentError::Source { key, reason } => {
            ErrorResponse::bad_request(format!("source {key}: {reason}"))
        }
        other => ErrorResponse::internal(other.to_string()),
    }
}

/// Per-channel readiness diagnostic surfaced on agent spec, plan preview, and dry-run responses.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct ChannelReadinessDto {
    pub channel: String,
    /// `"ready"` | `"disabled"` | `"not_found"` | `"no_bound_chats"`
    pub status: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

/// Envelope returned by create and update endpoints.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct AgentSpecResponse {
    pub agent: AgentSpec,
    pub effective_plan: EffectivePlan,
    /// Non-fatal configuration warnings (e.g. unknown/disabled notify channel,
    /// tool policy paired with a backend that does not support tool calling).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
    /// Per-channel readiness diagnostics for `agent.notify.channels`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub channel_readiness: Vec<ChannelReadinessDto>,
}

/// Preview request — static plan only.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct AgentPlanPreviewRequest {
    pub draft: AgentSpecDraft,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct AgentPlanPreviewResponse {
    pub effective_plan: EffectivePlan,
    pub dry_run: bool,
    /// Runtime configuration warnings checked against current server state.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
    /// Per-channel readiness diagnostics for `draft.notify.channels`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub channel_readiness: Vec<ChannelReadinessDto>,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct ExplainLastResponse {
    pub agent_id: String,
    pub explanation: String,
}

use super::{
    ServerState,
    common::{HandlerResult, ok},
};
use crate::models::ErrorResponse;

/// Ensure the agent runtime has `id` loaded.
async fn require_agent(
    state: &ServerState,
    id: &str,
) -> Result<Arc<crate::ai_agent_runtime::HostedAiAgentRuntime>, ErrorResponse> {
    let rt = state.require_clean_slate().await?;
    rt.ensure_loaded(id)
        .map_err(|e| ErrorResponse::not_found(format!("Agent not found: {id} ({e})")))?;
    Ok(rt)
}

// ============================================================================
// Helper functions for enum serialization
// ============================================================================

/// Convert ExecutionStatus to PascalCase string (matching existing API contract).
fn execution_status_to_string(status: &ExecutionStatus) -> &'static str {
    match status {
        ExecutionStatus::Running => "Running",
        ExecutionStatus::Completed => "Completed",
        ExecutionStatus::Failed => "Failed",
        ExecutionStatus::Partial => "Partial",
    }
}

// ============================================================================
// DTOs for API requests/responses
// ============================================================================

/// Agent memory for API responses.
#[derive(Debug, serde::Serialize)]
struct AgentMemoryDto {
    journal: ExecutionJournalDto,
    knowledge_files: Vec<KnowledgeFileRefDto>,
    updated_at: String,
}

/// Execution journal for API responses.
#[derive(Debug, serde::Serialize)]
struct ExecutionJournalDto {
    records: Vec<ExecutionRecordDto>,
    max_records: usize,
}

/// Execution record for API responses.
#[derive(Debug, serde::Serialize)]
struct ExecutionRecordDto {
    timestamp: String,
    execution_id: String,
    outcome: String,
    action_taken: String,
    success: bool,
}

/// Knowledge file reference for API responses.
#[derive(Debug, serde::Serialize)]
struct KnowledgeFileRefDto {
    name: String,
    description: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    content: Option<String>,
    created_at: String,
    updated_at: String,
}

/// Agent execution record for API responses.
#[derive(Debug, serde::Serialize)]
struct AgentExecutionDto {
    id: String,
    agent_id: String,
    timestamp: String,
    trigger_type: String,
    status: String,
    duration_ms: u64,
    /// The run's conclusion, inline: list readers answering "what did the
    /// agent last conclude" (CLI `agent latest-execution`, chat via shell)
    /// must not need a second round-trip per record to see it.
    conclusion: String,
    /// Structured JSON fields (V2 OutputContract projection), when present.
    #[serde(skip_serializing_if = "Option::is_none")]
    structured_result: Option<serde_json::Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    confidence: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<String>,
    /// What the run was given (counts and names), or why it was skipped.
    #[serde(skip_serializing_if = "Option::is_none")]
    input_summary: Option<ExecutionInputSummaryDto>,
    /// Explicit skip reason when status is Skipped (mirrors input_summary.skip_reason).
    #[serde(skip_serializing_if = "Option::is_none")]
    skip_reason: Option<String>,
    /// Alert verdict evaluated on this run (`criteria_met` | `criteria_not_met` | `insufficient_evidence`).
    #[serde(skip_serializing_if = "Option::is_none")]
    alert_verdict: Option<String>,
    #[serde(skip_serializing_if = "is_zero_usize")]
    tool_calls_count: usize,
    #[serde(skip_serializing_if = "is_zero_usize")]
    tool_calls_failed: usize,
    #[serde(skip_serializing_if = "is_zero_usize")]
    notifications_sent: usize,
    #[serde(skip_serializing_if = "is_zero_usize")]
    notifications_failed: usize,
    #[serde(skip_serializing_if = "is_zero_usize")]
    actions_count: usize,
}

/// Data collected for API responses.
#[derive(Debug, serde::Serialize)]
struct DataCollectedDto {
    source: String,
    data_type: String,
    values: serde_json::Value,
    timestamp: i64,
}

/// Reasoning step for API responses.
#[derive(Debug, serde::Serialize)]
struct ReasoningStepDto {
    step_number: u32,
    description: String,
    step_type: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    input: Option<String>,
    output: String,
    // Omitted when the step reported none: the frontend guards on `undefined`,
    // and a `null` would slip past `!== undefined` and render as 0%.
    #[serde(skip_serializing_if = "Option::is_none")]
    confidence: Option<f32>,
}

/// Decision for API responses.
#[derive(Debug, serde::Serialize)]
struct DecisionDto {
    decision_type: String,
    description: String,
    action: String,
    rationale: String,
    expected_outcome: String,
}

/// Decision process for API responses.
#[derive(Debug, serde::Serialize)]
struct DecisionProcessDto {
    situation_analysis: String,
    data_collected: Vec<DataCollectedDto>,
    reasoning_steps: Vec<ReasoningStepDto>,
    decisions: Vec<DecisionDto>,
    conclusion: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    confidence: Option<f32>,
    /// Why the run stopped (storage already has this; empty when unset).
    /// Surfaced for the execution evidence panel — missing evidence must read
    /// as unknown on the UI, not as inventing a success path.
    #[serde(skip_serializing_if = "String::is_empty")]
    stop_reason: String,
    /// Summed LLM tokens for the run when reported; 0 means unreported.
    #[serde(skip_serializing_if = "is_zero_u64")]
    tokens_used: u64,
}

fn is_zero_u64(v: &u64) -> bool {
    *v == 0
}

fn is_zero_usize(v: &usize) -> bool {
    *v == 0
}

/// Execution result for API responses.
#[derive(Debug, serde::Serialize)]
struct ExecutionResultDto {
    actions_executed: Vec<ActionExecutedDto>,
    #[serde(skip_serializing_if = "Option::is_none")]
    report: Option<String>,
    notifications_sent: Vec<NotificationSentDto>,
    summary: String,
    success_rate: f32,
}

/// Action executed for API responses.
#[derive(Debug, serde::Serialize)]
struct ActionExecutedDto {
    action_type: String,
    target: String,
    description: String,
    success: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    parameters: Option<serde_json::Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    result: Option<String>,
}

/// Notification sent for API responses.
#[derive(Debug, serde::Serialize)]
struct NotificationSentDto {
    channel: String,
    recipient: String,
    message: String,
    sent_at: i64,
    success: bool,
    /// True when the notification was intentionally skipped by alert/confirmation gating
    /// rather than failing to deliver.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    gated: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<String>,
}

/// Detailed agent execution record with full decision process.
#[derive(Debug, serde::Serialize)]
struct AgentExecutionDetailDto {
    id: String,
    agent_id: String,
    timestamp: String,
    trigger_type: String,
    status: String,
    duration_ms: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<String>,
    /// What the run was given (counts and names), or why it was skipped.
    #[serde(skip_serializing_if = "Option::is_none")]
    input_summary: Option<ExecutionInputSummaryDto>,
    #[serde(skip_serializing_if = "Option::is_none")]
    skip_reason: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    decision_process: Option<DecisionProcessDto>,
    #[serde(skip_serializing_if = "Option::is_none")]
    result: Option<ExecutionResultDto>,
}

/// Resource request in the new unified format.
#[derive(utoipa::ToSchema, Debug, serde::Deserialize, serde::Serialize)]
pub struct ResourceRequest {
    pub resource_id: String,
    pub resource_type: String,
    pub name: String,
    #[serde(default)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub config: Option<serde_json::Value>,
}

/// Metric selection in create request.
#[derive(utoipa::ToSchema, Debug, serde::Deserialize)]
pub struct MetricSelectionRequest {
    pub device_id: String,
    pub metric_name: String,
    pub display_name: String,
    /// Data collection configuration for this metric
    #[serde(default)]
    pub config: Option<serde_json::Value>,
}

/// Command selection in create request.
#[derive(utoipa::ToSchema, Debug, serde::Deserialize)]
pub struct CommandSelectionRequest {
    pub device_id: String,
    pub command_name: String,
    pub display_name: String,
    pub parameters: serde_json::Value,
}

/// Agent schedule in create request.
#[derive(utoipa::ToSchema, Debug, serde::Deserialize)]
pub struct AgentScheduleRequest {
    pub schedule_type: String,
    #[serde(default)]
    pub interval_seconds: Option<u64>,
    #[serde(default)]
    pub cron_expression: Option<String>,
    #[serde(default)]
    pub event_filter: Option<String>,
    #[serde(default)]
    pub timezone: Option<String>,
}

/// Resource in update request (new format).
#[derive(utoipa::ToSchema, Debug, serde::Deserialize)]
pub struct AgentResourceRequest {
    pub resource_id: String,
    pub resource_type: String, // "Device", "Metric", "Command", etc.
    pub name: String,
    #[serde(default)]
    pub config: Option<serde_json::Value>,
}

/// Request body for triggering an agent execution.
#[derive(utoipa::ToSchema, Debug, serde::Deserialize)]
pub struct ExecuteAgentRequest {
    #[serde(default)]
    pub trigger_type: Option<String>,
    #[serde(default)]
    pub event_data: Option<serde_json::Value>,
    /// Text input from the caller (e.g., "Analyze temperature", "Identify objects in this image")
    #[serde(default)]
    pub input: Option<String>,
    /// Structured data from the caller (e.g., {"image_base64": "..."})
    #[serde(default)]
    pub data: Option<serde_json::Value>,
    /// When true, run an authorized dry-run / structured test instead of a
    /// formal invoke (no formal history / notify for the clean-slate path).
    #[serde(default)]
    pub dry_run: bool,
}

// ============================================================================
// Conversion functions
// ============================================================================

/// Lightweight input summary for API responses: what a run was given.
#[derive(Debug, serde::Serialize)]
struct ExecutionInputSummaryDto {
    metrics_collected: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    image_extracted: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    image_source_field: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    vision_path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    skip_reason: Option<String>,
    /// Distinct source IDs / keys collected during this run (capped for compactness).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    sources: Vec<String>,
    /// Declared input requirement keys that were missing during collection.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    missing_keys: Vec<String>,
}

impl From<AgentExecutionRecord> for AgentExecutionDto {
    fn from(record: AgentExecutionRecord) -> Self {
        let skip_reason = record
            .input_summary
            .as_ref()
            .and_then(|s| s.skip_reason.clone());
        let (notifications_sent, notifications_failed, actions_count) = record
            .result
            .as_ref()
            .map(|r| {
                let sent = r.notifications_sent.iter().filter(|n| n.success).count();
                let failed = r.notifications_sent.iter().filter(|n| !n.success).count();
                (sent, failed, r.actions_executed.len())
            })
            .unwrap_or((0, 0, 0));
        Self {
            id: record.id,
            agent_id: record.agent_id,
            timestamp: format_datetime(record.timestamp),
            trigger_type: record.trigger_type,
            status: execution_status_to_string(&record.status).to_string(),
            duration_ms: record.duration_ms,
            conclusion: record.decision_process.conclusion,
            structured_result: None,
            confidence: record.decision_process.confidence,
            error: record.error,
            input_summary: record.input_summary.map(|s| ExecutionInputSummaryDto {
                metrics_collected: s.metrics_collected,
                image_extracted: s.image_extracted,
                image_source_field: s.image_source_field,
                vision_path: s.vision_path,
                skip_reason: s.skip_reason,
                sources: Vec::new(),
                missing_keys: Vec::new(),
            }),
            skip_reason,
            alert_verdict: None,
            tool_calls_count: 0,
            tool_calls_failed: 0,
            notifications_sent,
            notifications_failed,
            actions_count,
        }
    }
}

fn execution_row_status_str(
    status: &neomind_storage::agent_store::AgentExecutionStatus,
) -> &'static str {
    match status {
        neomind_storage::agent_store::AgentExecutionStatus::Completed => "Completed",
        neomind_storage::agent_store::AgentExecutionStatus::Partial => "Partial",
        neomind_storage::agent_store::AgentExecutionStatus::Skipped => "Skipped",
        neomind_storage::agent_store::AgentExecutionStatus::Failed => "Failed",
    }
}

fn trigger_fallback_from_spec(trigger: &neomind_storage::agent_store::TriggerSpec) -> &'static str {
    match trigger {
        neomind_storage::agent_store::TriggerSpec::Cron { .. }
        | neomind_storage::agent_store::TriggerSpec::Interval { .. } => "schedule",
        neomind_storage::agent_store::TriggerSpec::Event { .. } => "event",
        neomind_storage::agent_store::TriggerSpec::Manual => "manual",
    }
}

/// Resolve trigger label for an execution row.
///
/// Prefer persisted `trigger_source`; otherwise fall back to the agent's current
/// trigger kind (best-effort for rows written before provenance was stored).
fn execution_row_trigger_type(
    record: &neomind_storage::agent_store::AgentExecutionRow,
    agent_trigger: Option<&neomind_storage::agent_store::TriggerSpec>,
) -> String {
    if record.is_probe {
        return "probe".into();
    }
    if record.dry_run {
        return "dry_run".into();
    }
    if let Some(src) = record
        .trigger_source
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return src.to_string();
    }
    agent_trigger
        .map(trigger_fallback_from_spec)
        .unwrap_or("schedule")
        .to_string()
}

/// Project execution evidence JSON into the list/card `input_summary` chip fields.
fn input_summary_from_evidence(evidence: &serde_json::Value) -> Option<ExecutionInputSummaryDto> {
    let items = evidence.get("items").and_then(|v| v.as_array());
    let skip_reason = evidence
        .get("skip_reason")
        .and_then(|v| v.as_str())
        .map(|s| s.to_string());
    let missing_keys: Vec<String> = evidence
        .get("missing_keys")
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|v| v.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default();

    let mut metrics_collected = 0usize;
    let mut image_extracted: Option<bool> = None;
    let mut image_source_field: Option<String> = None;
    let mut vision_path: Option<String> = None;
    let mut sources: Vec<String> = Vec::new();

    if let Some(items) = items {
        for item in items {
            if let Some(src) = item
                .get("source_id")
                .or_else(|| item.get("key"))
                .and_then(|v| v.as_str())
                .filter(|s| !s.is_empty())
                && sources.len() < 12
                && !sources.iter().any(|existing| existing == src)
            {
                sources.push(src.to_string());
            }
            let detail = item.get("detail");
            let kind = detail
                .and_then(|d| d.get("kind"))
                .and_then(|k| k.as_str())
                .unwrap_or("");
            match kind {
                "vision" => {
                    image_extracted = Some(true);
                    if image_source_field.is_none() {
                        image_source_field = detail
                            .and_then(|d| d.get("image_source_field"))
                            .and_then(|v| v.as_str())
                            .map(|s| s.to_string());
                    }
                    if vision_path.is_none() {
                        vision_path = detail
                            .and_then(|d| d.get("vision_path"))
                            .and_then(|v| v.as_str())
                            .map(|s| s.to_string());
                    }
                    metrics_collected = metrics_collected.saturating_add(1);
                }
                "time_series" => {
                    let points = detail
                        .and_then(|d| d.get("points"))
                        .and_then(|p| p.as_u64())
                        .unwrap_or(1) as usize;
                    metrics_collected = metrics_collected.saturating_add(points.max(1));
                }
                "structured" | "text" => {
                    metrics_collected = metrics_collected.saturating_add(1);
                }
                _ => {
                    // Unknown / missing detail still counts as an observation row.
                    metrics_collected = metrics_collected.saturating_add(1);
                }
            }
        }
    }

    if metrics_collected == 0
        && image_extracted.is_none()
        && image_source_field.is_none()
        && vision_path.is_none()
        && skip_reason.is_none()
        && sources.is_empty()
        && missing_keys.is_empty()
    {
        return None;
    }

    Some(ExecutionInputSummaryDto {
        metrics_collected,
        image_extracted,
        image_source_field,
        vision_path,
        skip_reason,
        sources,
        missing_keys,
    })
}

fn data_collected_from_evidence(evidence: &serde_json::Value) -> Vec<DataCollectedDto> {
    let Some(items) = evidence.get("items").and_then(|v| v.as_array()) else {
        return Vec::new();
    };
    items
        .iter()
        .map(|item| {
            let source = item
                .get("source_id")
                .or_else(|| item.get("key"))
                .and_then(|v| v.as_str())
                .unwrap_or("unknown")
                .to_string();
            let timestamp = item
                .get("observed_at")
                .or_else(|| item.get("fetched_at"))
                .and_then(|v| v.as_i64())
                .unwrap_or(0);
            let detail = item.get("detail");
            let kind = detail
                .and_then(|d| d.get("kind"))
                .and_then(|k| k.as_str())
                .unwrap_or("unknown");
            let (data_type, values) = match kind {
                "vision" => (
                    "vision".to_string(),
                    json!({
                        "image_source_field": detail.and_then(|d| d.get("image_source_field")),
                        "vision_path": detail.and_then(|d| d.get("vision_path")),
                    }),
                ),
                "time_series" => (
                    "timeseries".to_string(),
                    json!({
                        "points": detail.and_then(|d| d.get("points")),
                        "value": detail.and_then(|d| d.get("value")),
                    }),
                ),
                "structured" => (
                    "structured".to_string(),
                    detail
                        .and_then(|d| d.get("value"))
                        .cloned()
                        .unwrap_or(json!({})),
                ),
                "text" => (
                    "text".to_string(),
                    json!({
                        "text": detail.and_then(|d| d.get("text")),
                    }),
                ),
                other => (other.to_string(), detail.cloned().unwrap_or(json!({}))),
            };
            DataCollectedDto {
                source,
                data_type,
                values,
                timestamp,
            }
        })
        .collect()
}

fn is_gated_delivery(fingerprint: &str, reason: &str) -> bool {
    if fingerprint.ends_with(":gated")
        || fingerprint.ends_with(":forbidden")
        || fingerprint.ends_with(":blocked")
    {
        return true;
    }
    let lower = reason.trim().to_ascii_lowercase();
    lower == "alert criteria not met"
        || lower.contains("alert criteria not met")
        || lower.contains("pending_confirmation")
        || lower == "insufficient evidence"
        || lower.contains("forbids controlled actions")
        || lower == "depends_on not fresh"
}

fn dto_from_execution_row(
    record: neomind_storage::agent_store::AgentExecutionRow,
    agent_trigger: Option<&neomind_storage::agent_store::TriggerSpec>,
) -> AgentExecutionDto {
    let duration_ms = record.finished_at.saturating_sub(record.started_at).max(0) as u64;
    let conclusion = record
        .conclusion
        .clone()
        .or(record.brief_text.clone())
        .unwrap_or_default();
    let confidence = record
        .structured_result
        .as_ref()
        .and_then(|v| v.get("confidence"))
        .and_then(|c| c.as_f64())
        .map(|f| f as f32);
    let input_summary = input_summary_from_evidence(&record.evidence);
    let skip_reason = input_summary.as_ref().and_then(|s| s.skip_reason.clone());
    let trigger_type = execution_row_trigger_type(&record, agent_trigger);
    let tool_calls_count = record.tool_calls.len();
    let tool_calls_failed = record.tool_calls.iter().filter(|tc| !tc.success).count();
    let mut notifications_sent = 0usize;
    let mut notifications_failed = 0usize;
    let mut actions_count = 0usize;
    for del in &record.deliveries {
        let dest = del.destination.as_str();
        let fp = del.action_fingerprint.as_str();
        let is_gated = match &del.state {
            neomind_storage::agent_store::DeliveryState::Rejected { reason } => {
                is_gated_delivery(fp, reason)
            }
            _ => fp.ends_with(":gated") || fp.ends_with(":forbidden") || fp.ends_with(":blocked"),
        };
        if dest.starts_with("device:") || dest.starts_with("extension:") {
            if !is_gated {
                actions_count += 1;
            }
        } else {
            match &del.state {
                neomind_storage::agent_store::DeliveryState::Accepted
                | neomind_storage::agent_store::DeliveryState::Confirmed => {
                    notifications_sent += 1;
                }
                neomind_storage::agent_store::DeliveryState::Rejected { .. } if is_gated => {
                    // Intentionally gated by policy — do not count as a delivery failure.
                }
                neomind_storage::agent_store::DeliveryState::Rejected { .. }
                | neomind_storage::agent_store::DeliveryState::OutcomeUnknown { .. }
                | neomind_storage::agent_store::DeliveryState::IntentPending => {
                    notifications_failed += 1;
                }
            }
        }
    }
    AgentExecutionDto {
        id: record.id,
        agent_id: record.agent_id,
        timestamp: format_datetime(record.finished_at / 1000),
        trigger_type,
        status: execution_row_status_str(&record.status).into(),
        duration_ms,
        conclusion,
        structured_result: record.structured_result,
        confidence,
        error: record.error,
        input_summary,
        skip_reason,
        alert_verdict: record.alert_verdict,
        tool_calls_count,
        tool_calls_failed,
        notifications_sent,
        notifications_failed,
        actions_count,
    }
}

fn detail_dto_from_execution_row(
    record: neomind_storage::agent_store::AgentExecutionRow,
    agent_trigger: Option<&neomind_storage::agent_store::TriggerSpec>,
) -> AgentExecutionDetailDto {
    let duration_ms = record.finished_at.saturating_sub(record.started_at).max(0) as u64;
    let conclusion = record
        .conclusion
        .clone()
        .or(record.brief_text.clone())
        .unwrap_or_default();
    let confidence = record
        .structured_result
        .as_ref()
        .and_then(|v| v.get("confidence"))
        .and_then(|c| c.as_f64())
        .map(|f| f as f32);
    let input_summary = input_summary_from_evidence(&record.evidence);
    let data_collected = data_collected_from_evidence(&record.evidence);
    let reasoning_steps: Vec<ReasoningStepDto> = record
        .tool_calls
        .iter()
        .enumerate()
        .map(|(idx, tc)| ReasoningStepDto {
            step_number: (idx + 1) as u32,
            description: format!(
                "Round {}: call tool '{}' ({}ms)",
                tc.round + 1,
                tc.name,
                tc.duration_ms
            ),
            step_type: if tc.success {
                "tool_call".into()
            } else {
                "error".into()
            },
            input: Some(tc.arguments.to_string()),
            output: tc
                .error
                .clone()
                .filter(|e| !e.is_empty())
                .unwrap_or_else(|| tc.result_preview.clone()),
            confidence: None,
        })
        .collect();
    let mut actions_executed = Vec::new();
    let mut gated_action_indices = std::collections::HashSet::new();
    let mut notifications_sent = Vec::new();
    for del in &record.deliveries {
        let dest = del.destination.as_str();
        let fp = del.action_fingerprint.as_str();
        let (success, gated, state_desc) = match &del.state {
            neomind_storage::agent_store::DeliveryState::Accepted => {
                (true, false, "Accepted".to_string())
            }
            neomind_storage::agent_store::DeliveryState::Confirmed => {
                (true, false, "Confirmed".to_string())
            }
            neomind_storage::agent_store::DeliveryState::Rejected { reason } => {
                let gated = is_gated_delivery(fp, reason);
                (
                    false,
                    gated,
                    if gated {
                        format!("Gated: {reason}")
                    } else {
                        format!("Rejected: {reason}")
                    },
                )
            }
            neomind_storage::agent_store::DeliveryState::OutcomeUnknown { reason } => {
                (false, false, format!("OutcomeUnknown: {reason}"))
            }
            neomind_storage::agent_store::DeliveryState::IntentPending => {
                (false, false, "IntentPending".to_string())
            }
        };
        if dest.starts_with("device:") || dest.starts_with("extension:") {
            if gated {
                gated_action_indices.insert(actions_executed.len());
            }
            actions_executed.push(ActionExecutedDto {
                action_type: if dest.starts_with("device:") {
                    "device_command".into()
                } else {
                    "extension_command".into()
                },
                target: dest.into(),
                description: fp.into(),
                success,
                parameters: None,
                result: Some(state_desc),
            });
        } else {
            notifications_sent.push(NotificationSentDto {
                channel: dest.into(),
                // Do not duplicate `channel` into `recipient` (avoids "IM → IM" noise in UI).
                recipient: String::new(),
                message: conclusion.clone(),
                sent_at: record.finished_at / 1000,
                success,
                gated,
                error: if success { None } else { Some(state_desc) },
            });
        }
    }
    let active_actions: Vec<&ActionExecutedDto> = actions_executed
        .iter()
        .enumerate()
        .filter_map(|(idx, a)| (!gated_action_indices.contains(&idx)).then_some(a))
        .collect();
    let active_notifications: Vec<&NotificationSentDto> =
        notifications_sent.iter().filter(|n| !n.gated).collect();
    let total_ops = active_actions.len() + active_notifications.len();
    let ok_ops = active_actions.iter().filter(|a| a.success).count()
        + active_notifications.iter().filter(|n| n.success).count();
    let success_rate = if total_ops == 0 {
        1.0
    } else {
        ok_ops as f32 / total_ops as f32
    };
    let trigger_type = execution_row_trigger_type(&record, agent_trigger);
    let skip_reason = input_summary.as_ref().and_then(|s| s.skip_reason.clone());
    AgentExecutionDetailDto {
        id: record.id,
        agent_id: record.agent_id,
        timestamp: format_datetime(record.finished_at / 1000),
        trigger_type,
        status: execution_row_status_str(&record.status).into(),
        duration_ms,
        error: record.error,
        input_summary,
        skip_reason,
        decision_process: Some(DecisionProcessDto {
            situation_analysis: String::new(),
            data_collected,
            reasoning_steps,
            decisions: Vec::new(),
            conclusion: conclusion.clone(),
            confidence,
            stop_reason: String::new(),
            tokens_used: 0,
        }),
        result: Some(ExecutionResultDto {
            actions_executed,
            report: record.brief_text,
            notifications_sent,
            summary: conclusion,
            success_rate,
        }),
    }
}

impl From<AgentExecutionRecord> for AgentExecutionDetailDto {
    fn from(record: AgentExecutionRecord) -> Self {
        let skip_reason = record
            .input_summary
            .as_ref()
            .and_then(|s| s.skip_reason.clone());
        Self {
            id: record.id,
            agent_id: record.agent_id,
            timestamp: format_datetime(record.timestamp),
            trigger_type: record.trigger_type,
            status: execution_status_to_string(&record.status).to_string(),
            duration_ms: record.duration_ms,
            error: record.error,
            input_summary: record.input_summary.map(|s| ExecutionInputSummaryDto {
                metrics_collected: s.metrics_collected,
                image_extracted: s.image_extracted,
                image_source_field: s.image_source_field,
                vision_path: s.vision_path,
                skip_reason: s.skip_reason,
                sources: Vec::new(),
                missing_keys: Vec::new(),
            }),
            skip_reason,
            decision_process: Some(DecisionProcessDto {
                situation_analysis: record.decision_process.situation_analysis,
                data_collected: record
                    .decision_process
                    .data_collected
                    .into_iter()
                    .map(|d| DataCollectedDto {
                        source: d.source,
                        data_type: d.data_type,
                        values: d.values,
                        timestamp: d.timestamp,
                    })
                    .collect(),
                reasoning_steps: record
                    .decision_process
                    .reasoning_steps
                    .into_iter()
                    .map(|s| ReasoningStepDto {
                        step_number: s.step_number,
                        description: s.description,
                        step_type: s.step_type,
                        input: s.input,
                        output: s.output,
                        confidence: s.confidence,
                    })
                    .collect(),
                decisions: record
                    .decision_process
                    .decisions
                    .into_iter()
                    .map(|d| DecisionDto {
                        decision_type: d.decision_type,
                        description: d.description,
                        action: d.action,
                        rationale: d.rationale,
                        expected_outcome: d.expected_outcome,
                    })
                    .collect(),
                conclusion: record.decision_process.conclusion,
                confidence: record.decision_process.confidence,
                stop_reason: record.decision_process.stop_reason,
                tokens_used: record.decision_process.tokens_used,
            }),
            result: record.result.map(|r| ExecutionResultDto {
                actions_executed: r
                    .actions_executed
                    .into_iter()
                    .map(|a| ActionExecutedDto {
                        action_type: a.action_type,
                        target: a.target,
                        description: a.description,
                        success: a.success,
                        parameters: if a
                            .parameters
                            .as_object()
                            .map(|o| !o.is_empty())
                            .unwrap_or(false)
                        {
                            Some(a.parameters)
                        } else {
                            None
                        },
                        result: a.result,
                    })
                    .collect(),
                report: r.report.map(|rep| rep.content),
                notifications_sent: r
                    .notifications_sent
                    .into_iter()
                    .map(|n| NotificationSentDto {
                        channel: n.channel,
                        recipient: n.recipient,
                        message: n.message,
                        sent_at: n.sent_at,
                        success: n.success,
                        gated: false,
                        error: None,
                    })
                    .collect(),
                summary: r.summary,
                success_rate: r.success_rate,
            }),
        }
    }
}

fn format_datetime(ts: i64) -> String {
    chrono::DateTime::from_timestamp(ts, 0)
        .map(|dt| dt.to_rfc3339())
        .unwrap_or_else(|| "Invalid date".to_string())
}

// ============================================================================
// Handler implementations
// ============================================================================

/// List all AI Agents (full or summary via ?view=summary).
#[derive(serde::Deserialize)]
pub struct ListAgentsQuery {
    /// When "summary", return lightweight {id, name, status} only.
    view: Option<String>,
}

#[utoipa::path(
    get,
    path = "/api/agents",
    tag = "agents",
    params(
        ("view" = Option<String>, Query, description = "summary = lightweight rows"),
    ),
    responses(
        (status = 200, description = "User-defined agents"),
    )
)]
pub async fn list_agents(
    State(state): State<ServerState>,
    Query(query): Query<ListAgentsQuery>,
) -> HandlerResult<Value> {
    let rt = state.require_clean_slate().await?;
    let rows = rt.list();

    if query.view.as_deref() == Some("summary") {
        let summaries: Vec<Value> = rows
            .into_iter()
            .map(|(agent, _plan)| {
                let status = rt
                    .runtime_status(&agent.id)
                    .map(|s| format!("{s:?}"))
                    .unwrap_or_else(|| "Active".into());
                json!({
                    "id": agent.id,
                    "name": agent.name,
                    "status": status,
                })
            })
            .collect();
        let count = summaries.len();
        return ok(json!({
            "schema": "agent-contract/v2",
            "agents": summaries,
            "count": count,
        }));
    }

    let agents: Vec<Value> = rows
        .into_iter()
        .map(|(agent, effective_plan)| {
            let status = rt
                .runtime_status(&agent.id)
                .map(|s| format!("{s:?}"))
                .unwrap_or_else(|| "Active".into());
            let stats = rt.runtime_stats_json(&agent.id);
            let mut row = serde_json::to_value(&agent).unwrap_or_else(|_| json!({}));
            if let Some(obj) = row.as_object_mut() {
                obj.insert("status".into(), json!(status));
                obj.insert("stats".into(), stats);
                obj.insert(
                    "effective_plan".into(),
                    serde_json::to_value(&effective_plan).unwrap_or(json!({})),
                );
                obj.insert("schema".into(), json!("agent-contract/v2"));
                // Chat card aliases derived from AgentSpec (no AiAgent map).
                let output_fields: Vec<String> =
                    agent.output.fields.iter().map(|f| f.name.clone()).collect();
                obj.insert("output_fields".into(), json!(output_fields));
                let execution_mode = if agent.output.publish {
                    "structured"
                } else if matches!(
                    agent.tool_policy,
                    neomind_ai_agent::model::ToolPolicy::Unrestricted
                ) {
                    "free"
                } else {
                    "focused"
                };
                obj.insert("execution_mode".into(), json!(execution_mode));
                // Chat/list card aliases (ISO-ish seconds stay as numbers; UI tolerates both).
                obj.insert(
                    "execution_count".into(),
                    obj.get("stats")
                        .and_then(|s| s.get("total_runs"))
                        .cloned()
                        .unwrap_or(json!(0)),
                );
                obj.insert(
                    "success_count".into(),
                    obj.get("stats")
                        .and_then(|s| s.get("successful_runs"))
                        .cloned()
                        .unwrap_or(json!(0)),
                );
                obj.insert(
                    "error_count".into(),
                    obj.get("stats")
                        .and_then(|s| s.get("failed_runs"))
                        .cloned()
                        .unwrap_or(json!(0)),
                );
                obj.insert(
                    "last_execution_at".into(),
                    obj.get("stats")
                        .and_then(|s| s.get("last_execution_at"))
                        .cloned()
                        .unwrap_or(json!(null)),
                );
                obj.insert(
                    "avg_duration_ms".into(),
                    obj.get("stats")
                        .and_then(|s| s.get("avg_duration_ms"))
                        .cloned()
                        .unwrap_or(json!(0)),
                );
                obj.insert(
                    "error".into(),
                    obj.get("stats")
                        .and_then(|s| s.get("error_message"))
                        .cloned()
                        .unwrap_or(json!(null)),
                );
                if let Some(latest_out) = latest_structured_output_for_agent(&rt, &agent.id) {
                    obj.insert("latest_output".into(), latest_out);
                }
            }
            row
        })
        .collect();
    let count = agents.len();
    ok(json!({
        "schema": "agent-contract/v2",
        "agents": agents,
        "count": count,
    }))
}

/// Get an AI Agent by ID.
#[utoipa::path(
    get,
    path = "/api/agents/{id}",
    tag = "agents",
    params(
        ("id" = String, Path, description = "Agent id"),
    ),
    responses(
        (status = 200, description = "One agent"),
        (status = 404, description = "Not found"),
    )
)]
pub async fn get_agent(
    State(state): State<ServerState>,
    Path(id): Path<String>,
) -> HandlerResult<Value> {
    let rt = state.require_clean_slate().await?;
    rt.ensure_loaded(&id)
        .map_err(|e| ErrorResponse::not_found(format!("Agent not found: {id} ({e})")))?;
    let (agent, effective_plan) = rt
        .get(&id)
        .map_err(|e| ErrorResponse::not_found(format!("Agent not found: {id} ({e})")))?;
    let status = rt
        .runtime_status(&id)
        .map(|s| format!("{s:?}"))
        .unwrap_or_else(|| "Active".into());
    let stats = rt.runtime_stats_json(&id);
    let mut row = serde_json::to_value(&agent).unwrap_or_else(|_| json!({}));
    if let Some(obj) = row.as_object_mut() {
        obj.insert("status".into(), json!(status));
        obj.insert("stats".into(), stats.clone());
        obj.insert(
            "effective_plan".into(),
            serde_json::to_value(&effective_plan).unwrap_or(json!({})),
        );
        obj.insert("schema".into(), json!("agent-contract/v2"));
        let output_fields: Vec<String> =
            agent.output.fields.iter().map(|f| f.name.clone()).collect();
        obj.insert("output_fields".into(), json!(output_fields));
        let execution_mode = if agent.output.publish {
            "structured"
        } else if matches!(
            agent.tool_policy,
            neomind_ai_agent::model::ToolPolicy::Unrestricted
        ) {
            "free"
        } else {
            "focused"
        };
        obj.insert("execution_mode".into(), json!(execution_mode));
        obj.insert(
            "execution_count".into(),
            stats.get("total_runs").cloned().unwrap_or(json!(0)),
        );
        obj.insert(
            "success_count".into(),
            stats.get("successful_runs").cloned().unwrap_or(json!(0)),
        );
        obj.insert(
            "error_count".into(),
            stats.get("failed_runs").cloned().unwrap_or(json!(0)),
        );
        obj.insert(
            "last_execution_at".into(),
            stats
                .get("last_execution_at")
                .cloned()
                .unwrap_or(json!(null)),
        );
        obj.insert(
            "avg_duration_ms".into(),
            stats.get("avg_duration_ms").cloned().unwrap_or(json!(0)),
        );
        obj.insert(
            "error".into(),
            stats.get("error_message").cloned().unwrap_or(json!(null)),
        );
        if let Some(latest_out) = latest_structured_output_for_agent(&rt, &id) {
            obj.insert("latest_output".into(), latest_out);
        }
        let (channel_readiness, warnings) = evaluate_readiness_and_warnings(&state, &agent).await;
        if !channel_readiness.is_empty() {
            obj.insert("channel_readiness".into(), json!(channel_readiness));
        }
        if !warnings.is_empty() {
            obj.insert("warnings".into(), json!(warnings));
        }
    }
    ok(row)
}

fn latest_durable_execution_row(
    rt: &crate::ai_agent_runtime::HostedAiAgentRuntime,
    store: &neomind_storage::AgentRecordStore,
    agent_id: &str,
) -> Option<neomind_storage::agent_store::AgentExecutionRow> {
    let mem_rt = rt.service.store.get_runtime(agent_id).ok();
    let durable_rt = store.get_runtime(agent_id).ok().flatten();
    let last_exec_id = mem_rt
        .as_ref()
        .and_then(|r| r.stats.last_execution_id.clone())
        .or_else(|| {
            durable_rt
                .as_ref()
                .and_then(|r| r.stats.last_execution_id.clone())
        });
    if let Some(exec_id) = last_exec_id
        && let Ok(Some(row)) = store.get_execution(&exec_id)
    {
        return Some(row);
    }
    // Only scan `list_formal_executions` when runtime stats prove the agent has
    // actually executed before (e.g. migrated pre-1.4.0 agents where `last_execution_id`
    // was None). Brand-new 0-run agents return `None` in O(1) without scanning redb.
    let ever_ran = mem_rt
        .as_ref()
        .is_some_and(|r| r.stats.total_runs > 0 || r.stats.last_execution_at.is_some())
        || durable_rt
            .as_ref()
            .is_some_and(|r| r.stats.total_runs > 0 || r.stats.last_execution_at.is_some());
    if !ever_ran {
        return None;
    }
    store
        .list_formal_executions(agent_id)
        .ok()?
        .into_iter()
        .next()
}

fn format_durable_row_explanation(
    row: &neomind_storage::agent_store::AgentExecutionRow,
    on_complete: bool,
) -> String {
    let status_label = execution_row_status_str(&row.status);
    let mut lines = vec![format!("Status: {status_label} ({})", row.id)];
    if let Some(items) = row.evidence.get("items").and_then(|v| v.as_array())
        && !items.is_empty()
    {
        let sources: Vec<String> = items
            .iter()
            .filter_map(|item| {
                let key = item
                    .get("key")
                    .or_else(|| item.get("source_id"))?
                    .as_str()?;
                let q = match item.get("quality") {
                    Some(q) if q.as_str() == Some("fresh") => "fresh",
                    Some(q) if q.as_str() == Some("stale") => "stale",
                    Some(q) if q.as_str() == Some("missing") => "missing",
                    _ => "error",
                };
                Some(format!("{key} ({q})"))
            })
            .collect();
        if !sources.is_empty() {
            lines.push(format!("Inputs: {}", sources.join(", ")));
        }
    }
    if let Some(missing) = row.evidence.get("missing_keys").and_then(|v| v.as_array()) {
        let keys: Vec<&str> = missing.iter().filter_map(|v| v.as_str()).collect();
        if !keys.is_empty() {
            lines.push(format!("Missing: {}", keys.join(", ")));
        }
    }
    if !row.tool_calls.is_empty() {
        let names: Vec<&str> = row.tool_calls.iter().map(|t| t.name.as_str()).collect();
        lines.push(format!(
            "Tools: {} ({} call{})",
            names.join(" -> "),
            row.tool_calls.len(),
            if row.tool_calls.len() == 1 { "" } else { "s" }
        ));
    }
    if matches!(
        row.status,
        neomind_storage::agent_store::AgentExecutionStatus::Skipped
    ) {
        let reason = row
            .evidence
            .get("skip_reason")
            .and_then(|v| v.as_str())
            .or(row.error.as_deref())
            .unwrap_or("skipped");
        lines.push(format!("Skip reason: {reason}"));
    } else if let Some(err) = row.error.as_deref().filter(|s| !s.is_empty()) {
        lines.push(format!("Error: {err}"));
    } else {
        if let Some(sr) = row
            .structured_result
            .as_ref()
            .filter(|v| !v.as_object().is_some_and(|m| m.is_empty()))
        {
            lines.push(format!("Output: {sr}"));
        }
        if let Some(c) = row
            .conclusion
            .as_deref()
            .or(row.brief_text.as_deref())
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            let preview: String = c.chars().take(240).collect();
            lines.push(format!("Summary: {preview}"));
        }
    }
    let notify_n = row
        .deliveries
        .iter()
        .filter(|d| d.action_fingerprint.starts_with("on_"))
        .count();
    let verdict_label = match row.alert_verdict.as_deref() {
        Some("criteria_met") => "alert criteria met",
        Some("criteria_not_met") => "no alert triggered",
        Some("insufficient_evidence") => "insufficient evidence",
        _ => "no alert evaluation",
    };
    if notify_n > 0 {
        lines.push(format!("Notification: sent ({notify_n}, {verdict_label})"));
    } else if !on_complete {
        lines.push(format!(
            "Notification: not sent ({verdict_label}; completion notify off)"
        ));
    } else {
        lines.push(format!("Notification: not sent ({verdict_label})"));
    }
    lines.join("\n")
}

fn latest_structured_output_for_agent(
    rt: &crate::ai_agent_runtime::HostedAiAgentRuntime,
    agent_id: &str,
) -> Option<Value> {
    if let Some(sr) = rt
        .latest_formal(agent_id)
        .and_then(|e| e.structured_result)
        .filter(|v| v.as_object().is_some_and(|m| !m.is_empty()))
    {
        return Some(sr);
    }
    if let Some(store) = &rt.durable.store
        && let Some(row) = latest_durable_execution_row(rt, store, agent_id)
        && let Some(sr) = row
            .structured_result
            .filter(|v| v.as_object().is_some_and(|m| !m.is_empty()))
    {
        return Some(sr);
    }
    None
}

fn transient_spec_from_draft(draft: AgentSpecDraft) -> AgentSpec {
    let now = chrono::Utc::now().timestamp_millis();
    AgentSpec {
        id: "preview".into(),
        name: draft.name,
        description: draft.description,
        user_prompt: draft.user_prompt,
        llm_backend_id: neomind_core::builtin_llm::manifest::normalize_builtin_instance_id_opt(
            draft.llm_backend_id,
        ),
        preset: draft.preset,
        trigger: draft.trigger,
        pacing: draft.pacing,
        input: draft.input,
        tool_policy: draft.tool_policy,
        output: draft.output,
        notify: draft.notify,
        controlled_actions: draft.controlled_actions,
        config_version: 0,
        created_at: now,
        updated_at: now,
    }
}

/// Build a transient AgentSpec (`config_version = 0`) for static preview without save.
pub fn preview_draft(draft: AgentSpecDraft) -> Result<AgentPlanPreviewResponse, String> {
    let spec = transient_spec_from_draft(draft);
    let plan = plan_from_spec(&spec);
    if plan.external_read_counts.total() != 0 {
        return Err("static preview must not perform external reads".into());
    }
    Ok(AgentPlanPreviewResponse {
        effective_plan: plan,
        dry_run: false,
        warnings: Vec::new(),
        channel_readiness: Vec::new(),
    })
}

/// POST /api/agents/plan-preview — static EffectivePlan, zero external reads.
pub async fn plan_preview(
    State(state): State<ServerState>,
    Json(mut req): Json<AgentPlanPreviewRequest>,
) -> HandlerResult<AgentPlanPreviewResponse> {
    populate_missing_event_inputs(&mut req.draft);
    let spec = transient_spec_from_draft(req.draft);
    let plan = plan_from_spec(&spec);
    if plan.external_read_counts.total() != 0 {
        return Err(ErrorResponse::bad_request(
            "static preview must not perform external reads",
        ));
    }
    let (channel_readiness, warnings) = evaluate_readiness_and_warnings(&state, &spec).await;
    ok(AgentPlanPreviewResponse {
        effective_plan: plan,
        dry_run: false,
        warnings,
        channel_readiness,
    })
}

/// GET /api/agents/schema — contract descriptor for editor / CLI discovery.
pub async fn agent_schema() -> HandlerResult<Value> {
    ok(serde_json::json!({
        "schema": "agent-contract/v2",
        "schema_version_runtime": neomind_storage::schema::CURRENT_SCHEMA_VERSION,
        "schema_version_target": neomind_storage::schema::CURRENT_SCHEMA_VERSION,
        "fields": {
            "llm_backend_id": "Optional backend id on AgentSpec / Draft / Patch — HostLlmPort resolves it (omit/null = active backend).",
            "output.fields": "Named structured JSON keys extracted after each run into execution.structured_result",
            "output.publish": "When true, publishes each fresh structured field as ai:{agent_id}:{field} via VirtualMetricPublisher with execution_id provenance",
            "execution.structured_result": "Persisted JSON object on AgentExecutionRecord / RunResponse.execution"
        },
        "operations": {
            "schema": "GET /api/agents/schema",
            "plan_preview": "POST /api/agents/plan-preview",
            "create": "POST /api/agents",
            "list": "GET /api/agents",
            "get": "GET /api/agents/:id",
            "update": "PUT /api/agents/:id",
            "delete": "DELETE /api/agents/:id",
            "invoke": "POST /api/agents/:id/invoke",
            "dry_run": "POST /api/agents/:id/dry-run",
            "explain_last": "GET /api/agents/:id/explain-last",
            "latest_execution": "GET /api/agents/:id/latest-execution"
        }
    }))
}

/// Count live, allowlisted IM chat targets that `ImChannel::send` would reach right now.
async fn count_active_im_targets(state: &ServerState) -> usize {
    let router = state.im_router.read().await.clone();
    let Some(router) = router else {
        return 0;
    };
    neomind_messages::im_bridge::channel::collect_active_targets(&router)
        .await
        .map(|targets| targets.len())
        .unwrap_or(0)
}

/// Inspect per-channel delivery readiness AND collect non-fatal configuration warnings
/// in a single pass (one channel-registry read + at most one IM session scan).
async fn evaluate_readiness_and_warnings(
    state: &ServerState,
    spec: &AgentSpec,
) -> (Vec<ChannelReadinessDto>, Vec<String>) {
    let mut warnings = Vec::new();
    let mut readiness = Vec::new();

    // Note: `on_failure: true` with `channels: []` is the intentional default
    // ("QUIET_NOTIFY" — record failure alerts in-app without external spam), so
    // only warn when explicit completion or alert push triggers have no channels.
    if (spec.notify.on_complete || spec.notify.on_alert) && spec.notify.channels.is_empty() {
        warnings.push(
            "Notification trigger is enabled, but notify.channels is empty; no external channel delivery will occur."
                .into(),
        );
    }

    if !spec.controlled_actions.is_empty()
        && !spec.notify.on_alert
        && !spec.input.requirements.is_empty()
    {
        warnings.push(
            "Controlled actions are configured with notify.on_alert=false: physical/extension commands will execute on EVERY completed run (not only when alert criteria are met). For conditional monitor+control agents, set `--notify '{\"channels\":[...],\"on\":\"alert\"}'` (or `on_alert: true`)."
                .into(),
        );
    }

    if let Some(vision_warning) = evaluate_vision_backend_warning(state, spec).await {
        warnings.push(vision_warning);
    }

    if !spec.notify.channels.is_empty() {
        let registry = state.core.message_manager.channels().await;
        let guard = registry.read().await;
        let infos = guard.list_info().await;
        drop(guard);

        let available: Vec<&str> = infos.iter().map(|c| c.name.as_str()).collect();
        readiness.reserve(spec.notify.channels.len());
        let mut cached_im_targets: Option<usize> = None;

        for ch in &spec.notify.channels {
            match infos.iter().find(|c| c.name == *ch) {
                None => {
                    let detail = if available.is_empty() {
                        warnings.push(format!(
                            "Notification channel '{ch}' is not configured (no channels configured). Run `neomind message channel-list` and update `--notify`."
                        ));
                        "Channel is not configured (no notification channels configured)"
                            .to_string()
                    } else {
                        warnings.push(format!(
                            "Notification channel '{ch}' is not configured (available: {}). Run `neomind message channel-list` and update `--notify` with an exact channel name.",
                            available.join(", ")
                        ));
                        format!(
                            "Channel is not configured (available: {})",
                            available.join(", ")
                        )
                    };
                    readiness.push(ChannelReadinessDto {
                        channel: ch.clone(),
                        status: "not_found".into(),
                        detail: Some(detail),
                    });
                }
                Some(info) if !info.enabled => {
                    warnings.push(format!(
                        "Notification channel '{ch}' is currently disabled and will not deliver messages until enabled."
                    ));
                    readiness.push(ChannelReadinessDto {
                        channel: ch.clone(),
                        status: "disabled".into(),
                        detail: Some("Channel is disabled and will not deliver messages".into()),
                    });
                }
                Some(_) if ch == neomind_messages::im_bridge::channel::IM_CHANNEL_NAME => {
                    let active_chats = match cached_im_targets {
                        Some(n) => n,
                        None => {
                            let n = count_active_im_targets(state).await;
                            cached_im_targets = Some(n);
                            n
                        }
                    };
                    if active_chats == 0 {
                        warnings.push(
                            "Notification channel 'IM' has no bound active IM chats yet; messages will only appear in-app until a Telegram/Feishu chat is bound."
                                .into(),
                        );
                        readiness.push(ChannelReadinessDto {
                            channel: ch.clone(),
                            status: "no_bound_chats".into(),
                            detail: Some(
                                "No active bound IM chats yet; alerts only appear in-app until a Telegram/Feishu chat is bound"
                                    .into(),
                            ),
                        });
                    } else {
                        readiness.push(ChannelReadinessDto {
                            channel: ch.clone(),
                            status: "ready".into(),
                            detail: Some(format!("{active_chats} active bound IM chat(s)")),
                        });
                    }
                }
                Some(_) => {
                    readiness.push(ChannelReadinessDto {
                        channel: ch.clone(),
                        status: "ready".into(),
                        detail: None,
                    });
                }
            }
        }
    }

    if !matches!(spec.tool_policy, neomind_ai_agent::ToolPolicy::Disabled)
        && let Ok(manager) = neomind_agent::get_instance_manager()
    {
        let instance_opt = match spec.llm_backend_id.as_deref() {
            Some(id) if id != "default" => manager.get_instance(id),
            _ => manager.get_active_instance(),
        };
        if let Some(inst) = instance_opt
            && !inst.capabilities.supports_tools
        {
            warnings.push(format!(
                        "Resolved LLM backend '{}' ({}) does not support tool calling; tools will be skipped at runtime (use --no-tools or select a tool-capable backend via --llm-backend).",
                        inst.id, inst.model
                    ));
        }
    }

    (readiness, warnings)
}

/// Attach additive dry-run observability fields (`input_summary`, `notify_preview`,
/// `controlled_actions_preview`, `warnings`) onto a serialized `RunResponse` JSON object.
async fn enrich_dry_run_response(
    state: &ServerState,
    spec: &AgentSpec,
    resp: &RunResponse,
) -> Value {
    let mut val = serde_json::to_value(resp).unwrap_or_else(|_| {
        json!({
            "agent_id": spec.id,
            "dry_run": resp.dry_run,
        })
    });
    let (channels, warnings) = evaluate_readiness_and_warnings(state, spec).await;

    let input_summary = resp.execution.as_ref().and_then(|exec| {
        let ev_val = serde_json::to_value(&exec.evidence).ok()?;
        input_summary_from_evidence(&ev_val)
    });

    // Simulate formal side-effect gating (mirrors neomind-ai-agent side_effects/mod.rs).
    let (would_notify, triggers_matched, notify_reason) = if let Some(exec) =
        resp.execution.as_ref()
    {
        let policy = &spec.notify;
        if policy.pending_confirmation {
            (
                false,
                Vec::<&str>::new(),
                "Blocked: notify.pending_confirmation is true".to_string(),
            )
        } else if policy.channels.is_empty() {
            (
                false,
                Vec::new(),
                "No notification channels configured".to_string(),
            )
        } else if exec.is_probe {
            (
                false,
                Vec::new(),
                "Probe runs do not send notifications".into(),
            )
        } else {
            let mut matched = Vec::new();
            let mut gate_notes = Vec::new();
            let status_completed = matches!(
                exec.status,
                neomind_ai_agent::model::ExecutionStatus::Completed
                    | neomind_ai_agent::model::ExecutionStatus::Partial
            );
            if policy.on_complete && status_completed {
                matched.push("on_complete");
            }
            if policy.on_alert {
                let fresh = neomind_ai_agent::side_effects::deps_fresh(
                    &exec.evidence,
                    &policy.alert_depends_on,
                );
                let criteria_met = matches!(
                    exec.alert_verdict,
                    Some(neomind_ai_agent::model::AlertVerdict::CriteriaMet)
                );
                if fresh && criteria_met {
                    matched.push("on_alert");
                } else if !fresh {
                    gate_notes.push("alert evidence is stale or missing");
                } else {
                    gate_notes.push("alert criteria not met");
                }
            }
            if policy.on_failure
                && matches!(
                    exec.status,
                    neomind_ai_agent::model::ExecutionStatus::Failed
                )
            {
                matched.push("on_failure");
            }

            if !matched.is_empty() {
                let not_ready: Vec<&str> = channels
                    .iter()
                    .filter(|c| c.status != "ready")
                    .map(|c| c.channel.as_str())
                    .collect();
                let mut reason = format!(
                    "Would notify via {} ({})",
                    policy.channels.join(", "),
                    matched.join(", ")
                );
                if !not_ready.is_empty() {
                    reason.push_str(&format!(
                        " — channel(s) not ready: {}",
                        not_ready.join(", ")
                    ));
                }
                (true, matched, reason)
            } else if matches!(
                exec.status,
                neomind_ai_agent::model::ExecutionStatus::Skipped
            ) {
                (
                    false,
                    matched,
                    "Skipped: execution was skipped before inference".to_string(),
                )
            } else if matches!(
                exec.status,
                neomind_ai_agent::model::ExecutionStatus::Failed
            ) {
                (
                    false,
                    matched,
                    "Execution failed and on_failure notification is disabled".to_string(),
                )
            } else if !gate_notes.is_empty() {
                (false, matched, format!("Gated: {}", gate_notes.join("; ")))
            } else if !policy.on_complete && !policy.on_alert && !policy.on_failure {
                (
                    false,
                    matched,
                    "No notification triggers enabled (on_complete/on_alert/on_failure are all false)"
                        .to_string(),
                )
            } else {
                (
                    false,
                    matched,
                    format!(
                        "No notification trigger matched for status {:?}",
                        exec.status
                    ),
                )
            }
        }
    } else {
        (
            false,
            Vec::new(),
            "No execution record returned".to_string(),
        )
    };

    let (would_trigger_actions, actions_gated_reason) = if spec.controlled_actions.is_empty() {
        (Vec::<String>::new(), None::<String>)
    } else if let Some(exec) = resp.execution.as_ref() {
        let status_ok = matches!(
            exec.status,
            neomind_ai_agent::model::ExecutionStatus::Completed
                | neomind_ai_agent::model::ExecutionStatus::Partial
        );
        if !status_ok {
            (
                Vec::new(),
                Some(format!(
                    "Controlled actions gated because execution status is {:?}",
                    exec.status
                )),
            )
        } else if spec.notify.on_alert
            && !matches!(
                exec.alert_verdict,
                Some(neomind_ai_agent::model::AlertVerdict::CriteriaMet)
            )
        {
            (
                Vec::new(),
                Some("Controlled actions gated because alert criteria were not met".into()),
            )
        } else {
            let mut ready_actions = Vec::new();
            let mut blocked_actions = Vec::new();
            for action in &spec.controlled_actions {
                if neomind_ai_agent::side_effects::deps_fresh(&exec.evidence, &action.depends_on) {
                    ready_actions.push(format!("{} -> {}", action.name, action.destination));
                } else {
                    blocked_actions.push(action.name.clone());
                }
            }
            let gated_reason = if blocked_actions.is_empty() {
                None
            } else {
                Some(format!(
                    "Gated due to stale/missing evidence: {}",
                    blocked_actions.join(", ")
                ))
            };
            (ready_actions, gated_reason)
        }
    } else {
        (Vec::new(), Some("No execution record returned".into()))
    };

    if let Some(obj) = val.as_object_mut() {
        if let Some(summary) = input_summary {
            obj.insert("input_summary".into(), json!(summary));
        }
        obj.insert(
            "notify_preview".into(),
            json!({
                "would_notify": would_notify,
                "triggers_matched": triggers_matched,
                "reason": notify_reason,
                "channels": channels,
            }),
        );
        obj.insert(
            "controlled_actions_preview".into(),
            json!({
                "would_trigger": would_trigger_actions,
                "gated_reason": actions_gated_reason,
            }),
        );
        if !warnings.is_empty() {
            obj.insert("warnings".into(), json!(warnings));
        }
    }
    val
}

fn is_vision_field_name(name: &str) -> bool {
    let lower = name.trim().to_ascii_lowercase();
    matches!(
        lower.as_str(),
        "image"
            | "img"
            | "frame"
            | "snapshot"
            | "photo"
            | "picture"
            | "camera_image"
            | "capture"
            | "jpeg"
            | "png"
    ) || lower.ends_with("_image")
        || lower.ends_with("_frame")
        || lower.ends_with("_snapshot")
}

async fn requirements_require_vision(
    state: &ServerState,
    requirements: &[neomind_ai_agent::model::InputRequirement],
) -> bool {
    use neomind_ai_agent::model::{InputModality, InputSourceRef};
    for req in requirements {
        if matches!(req.result_type, InputModality::Image) {
            return true;
        }
        match &req.source {
            InputSourceRef::DeviceMetric { device_id, field } => {
                if is_vision_field_name(field) {
                    return true;
                }
                if let Ok((_, tpl)) = state
                    .devices
                    .service
                    .get_device_with_template(device_id)
                    .await
                    && tpl.metrics.iter().any(|m| {
                        m.name == *field
                            && matches!(m.data_type, neomind_devices::MetricDataType::Binary)
                    })
                {
                    return true;
                }
            }
            InputSourceRef::WholeDevice { device_id } => {
                if let Ok((cfg, tpl)) = state
                    .devices
                    .service
                    .get_device_with_template(device_id)
                    .await
                {
                    let dev_type_lower = cfg.device_type.to_ascii_lowercase();
                    let has_cam_category = tpl.categories.iter().any(|c| {
                        let lc = c.to_ascii_lowercase();
                        lc.contains("vision") || lc.contains("camera")
                    });
                    let has_img_metric = tpl.metrics.iter().any(|m| is_vision_field_name(&m.name));
                    if dev_type_lower.contains("camera")
                        || dev_type_lower.contains("vision")
                        || has_cam_category
                        || has_img_metric
                    {
                        return true;
                    }
                }
            }
            _ => {}
        }
    }
    false
}

/// True when an agent spec's shape can execute on System One's L0 vision
/// fast-path (`ToolPolicy::Disabled`, no controlled actions, 1..=8 L0 fields).
fn spec_eligible_for_sysone_vision_fastpath(spec: &AgentSpec) -> bool {
    use neomind_ai_agent::model::{OutputFieldType, ToolPolicy};
    if !matches!(spec.tool_policy, ToolPolicy::Disabled) || !spec.controlled_actions.is_empty() {
        return false;
    }
    if spec.output.fields.is_empty() || spec.output.fields.len() > 8 {
        return false;
    }
    spec.output.fields.iter().all(|f| match &f.field_type {
        Some(OutputFieldType::Boolean) => true,
        Some(OutputFieldType::Enum(vals)) => vals.len() >= 2 && vals.len() <= 12,
        Some(OutputFieldType::Score(levels)) => levels.len() >= 2 && levels.len() <= 10,
        Some(OutputFieldType::BoundedInt([lo, hi])) => *hi > *lo && (*hi - *lo) <= 127,
        _ => false,
    })
}

/// Check vision backend readiness for any created or updated camera/image agent
/// without an explicit `llm_backend_id`.
async fn evaluate_vision_backend_warning(state: &ServerState, spec: &AgentSpec) -> Option<String> {
    if spec.llm_backend_id.is_some()
        || !requirements_require_vision(state, &spec.input.requirements).await
    {
        return None;
    }
    let manager = get_instance_manager().ok()?;
    if let Some(active) = manager.get_active_instance()
        && active.capabilities.supports_multimodal
    {
        return None;
    }
    let has_vlm = manager
        .list_instances()
        .iter()
        .any(crate::agent_ports::is_usable_vlm_instance);
    if has_vlm {
        return None;
    }
    let has_vision_decision =
        neomind_agent::llm_backends::backends::systemone::resolve_shared_decision_runtime()
            .is_some_and(|rt| {
                rt.capabilities().supports_vision
                    && neomind_core::decision::is_d1_capable_runtime(rt.as_ref())
            });
    if has_vision_decision && spec_eligible_for_sysone_vision_fastpath(spec) {
        return Some(
            "Agent uses System One visual fast-path without a general VLM backend: dry-runs, /api/images/ URLs, and low-certainty fallbacks still require a multimodal LLM or VLM companion.".to_string(),
        );
    }
    Some(
        "Agent binds camera/image input, but the active LLM backend does not support multimodal vision and no VLM backend is configured.".to_string(),
    )
}

/// Derive concrete `device`/`extension`/`ai` `InputRequirement`s from an event
/// trigger's `filter` (object or stringified JSON object with `sources`/`any`/
/// `all` or flat `device_id`).
fn derive_event_input_requirements(
    trigger: &neomind_ai_agent::model::TriggerSpec,
) -> Vec<neomind_ai_agent::model::InputRequirement> {
    use neomind_ai_agent::model::{
        FreshnessPolicy, InputModality, InputRequirement, InputSourceRef, MissingPolicy,
        TriggerSpec,
    };
    let TriggerSpec::Event { filter } = trigger else {
        return Vec::new();
    };
    let owned_obj;
    let obj = match filter {
        Value::Object(map) => map,
        Value::String(raw) => match serde_json::from_str::<Value>(raw.trim()) {
            Ok(Value::Object(map)) => {
                owned_obj = map;
                &owned_obj
            }
            _ => return Vec::new(),
        },
        _ => return Vec::new(),
    };

    let mut requirements = Vec::new();
    let mut seen_keys = std::collections::HashSet::new();
    let mut seen_sources = std::collections::HashSet::new();

    let mut push_source = |source_type: &str, id: &str, field: Option<&str>| {
        let id = id.trim();
        if id.is_empty() || id.eq_ignore_ascii_case("all") || id == "*" {
            return;
        }
        let field_norm = field.map(str::trim).filter(|f| !f.is_empty() && *f != "*");
        let dedup = format!(
            "{}:{}:{}",
            source_type.to_ascii_lowercase(),
            id,
            field_norm.unwrap_or("*")
        );
        if !seen_sources.insert(dedup) {
            return;
        }
        let (base_key, source, operation, result_type) =
            match source_type.to_ascii_lowercase().as_str() {
                "device" => match field_norm {
                    Some(f) => (
                        format!("{id}:{f}"),
                        InputSourceRef::DeviceMetric {
                            device_id: id.to_string(),
                            field: f.to_string(),
                        },
                        None,
                        InputModality::Metric,
                    ),
                    None => (
                        id.to_string(),
                        InputSourceRef::WholeDevice {
                            device_id: id.to_string(),
                        },
                        None,
                        InputModality::StructuredJson,
                    ),
                },
                "extension" => (
                    match field_norm {
                        Some(op) => format!("ext:{id}:{op}"),
                        None => format!("ext:{id}"),
                    },
                    InputSourceRef::ExtensionInstance { id: id.to_string() },
                    field_norm.map(str::to_string),
                    InputModality::StructuredJson,
                ),
                "ai" | "agent" => {
                    let f = field_norm.unwrap_or("*");
                    (
                        format!("ai:{id}:{f}"),
                        InputSourceRef::UpstreamAi {
                            agent_id: id.to_string(),
                            field: f.to_string(),
                        },
                        None,
                        InputModality::StructuredJson,
                    )
                }
                _ => return,
            };

        let mut key = base_key.clone();
        let mut suffix = 2usize;
        while !seen_keys.insert(key.clone()) {
            key = format!("{base_key}_{suffix}");
            suffix += 1;
        }
        requirements.push(InputRequirement {
            key,
            source,
            operation,
            params: serde_json::json!({}),
            timeout_secs: 10,
            result_type,
            freshness: FreshnessPolicy::Any,
            on_missing: MissingPolicy::ReportStale,
            auth_scope: None,
        });
    };

    if let Some(dev_id) = obj.get("device_id").and_then(|v| v.as_str()) {
        let field = obj.get("field").and_then(|v| v.as_str());
        push_source("device", dev_id, field);
    }
    for key in ["sources", "any", "all"] {
        if let Some(arr) = obj.get(key).and_then(|v| v.as_array()) {
            for entry in arr {
                let Some(eobj) = entry.as_object() else {
                    continue;
                };
                let stype = eobj
                    .get("type")
                    .or_else(|| eobj.get("source_type"))
                    .and_then(|v| v.as_str())
                    .unwrap_or("device");
                let id = eobj
                    .get("id")
                    .or_else(|| eobj.get("device_id"))
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                let field = eobj
                    .get("field")
                    .or_else(|| eobj.get("metric"))
                    .and_then(|v| v.as_str());
                push_source(stype, id, field);
            }
        }
    }

    requirements
}

/// When an event-triggered draft names concrete `device`/`extension`/`ai`
/// sources in `trigger.filter` (`sources`/`any`/`all` or flat `device_id`) but
/// leaves `input.requirements` empty, auto-populate matching input requirements
/// so event-driven agents actually receive the triggering device's data/images.
fn populate_missing_event_inputs(draft: &mut AgentSpecDraft) {
    if !draft.input.requirements.is_empty() {
        return;
    }
    draft.input.requirements = derive_event_input_requirements(&draft.trigger);
}

/// Same auto-derivation for `PUT /api/agents/{id}` when updating an agent's
/// trigger to an event filter while effective `input.requirements` is empty
/// (never clobbering existing non-empty inputs).
fn populate_missing_event_inputs_for_patch(patch: &mut AgentSpecPatch, existing_has_inputs: bool) {
    let Some(trigger) = patch.trigger.as_ref() else {
        return;
    };
    let effective_empty = match patch.input.as_ref() {
        Some(inp) => inp.requirements.is_empty(),
        None => !existing_has_inputs,
    };
    if !effective_empty {
        return;
    }
    let derived = derive_event_input_requirements(trigger);
    if !derived.is_empty() {
        patch.input = Some(neomind_ai_agent::model::InputContract {
            requirements: derived,
        });
    }
}

/// Reject decision-only (`/v1/systemone`) companion backends when configured
/// as an AI-Agent's `llm_backend_id`, since `get_runtime()` refuses them and
/// every execution would deterministically fail.
fn reject_decision_only_llm_backend(backend_id: Option<&str>) -> Result<(), ErrorResponse> {
    let Some(raw) = backend_id.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(());
    };
    if crate::builtin_llm::handlers::is_decision_instance_id(raw) {
        return Err(ErrorResponse::bad_request(format!(
            "Backend '{raw}' is a System One decision companion (/v1/systemone) and cannot be used as an AI-Agent chat/VLM backend"
        )));
    }
    if let Ok(manager) = get_instance_manager()
        && let Some(inst) = manager.get_instance(raw)
        && inst.capabilities.is_decision_only()
    {
        return Err(ErrorResponse::bad_request(format!(
            "Backend '{raw}' is a decision-only (/v1/systemone) backend and cannot be used as an AI-Agent chat/VLM backend"
        )));
    }
    Ok(())
}

/// Create a new AI Agent.
#[utoipa::path(
    post,
    path = "/api/agents",
    tag = "agents",
    request_body = Value,
    responses(
        (status = 200, description = "Agent created"),
    )
)]
pub async fn create_agent(
    State(state): State<ServerState>,
    Json(mut draft): Json<AgentSpecDraft>,
) -> HandlerResult<AgentSpecResponse> {
    reject_decision_only_llm_backend(draft.llm_backend_id.as_deref())?;
    let rt = state.require_clean_slate().await?;
    populate_missing_event_inputs(&mut draft);
    let (agent, effective_plan) = rt.create(draft).map_err(map_agent_error)?;
    let (channel_readiness, warnings) = evaluate_readiness_and_warnings(&state, &agent).await;
    ok(AgentSpecResponse {
        agent,
        effective_plan,
        warnings,
        channel_readiness,
    })
}

/// Update an AI Agent.
#[utoipa::path(
    put,
    path = "/api/agents/{id}",
    tag = "agents",
    params(
        ("id" = String, Path, description = "Agent id"),
    ),
    request_body = Value,
    responses(
        (status = 200, description = "Agent updated"),
        (status = 404, description = "Not found"),
    )
)]
pub async fn update_agent(
    State(state): State<ServerState>,
    Path(id): Path<String>,
    Json(mut patch): Json<AgentSpecPatch>,
) -> HandlerResult<AgentSpecResponse> {
    if let Some(Some(ref backend_id)) = patch.llm_backend_id {
        reject_decision_only_llm_backend(Some(backend_id.as_str()))?;
    }
    let rt = state.require_clean_slate().await?;
    if patch.trigger.is_some() {
        let existing_has_inputs = rt
            .get(&id)
            .map(|(spec, _)| !spec.input.requirements.is_empty())
            .unwrap_or(false);
        populate_missing_event_inputs_for_patch(&mut patch, existing_has_inputs);
    }
    let (agent, effective_plan) = rt.update(&id, patch).map_err(map_agent_error)?;
    let (channel_readiness, warnings) = evaluate_readiness_and_warnings(&state, &agent).await;
    ok(AgentSpecResponse {
        agent,
        effective_plan,
        warnings,
        channel_readiness,
    })
}

/// POST /api/agents/:id/dry-run — execute a non-persisted dry run.
pub async fn dry_run_agent(
    State(state): State<ServerState>,
    Path(id): Path<String>,
) -> HandlerResult<Value> {
    let rt = require_agent(&state, &id).await?;
    let (spec, _) = rt.get(&id).map_err(map_agent_error)?;
    let resp = rt.dry_run(&id).await.map_err(map_agent_error)?;
    ok(enrich_dry_run_response(&state, &spec, &resp).await)
}

/// GET /api/agents/:id/explain-last — human-readable explanation of the last run.
pub async fn explain_last_agent(
    State(state): State<ServerState>,
    Path(id): Path<String>,
) -> HandlerResult<ExplainLastResponse> {
    let rt = require_agent(&state, &id).await?;
    let mut explanation = rt.explain_last(&id).map_err(map_agent_error)?;
    // Post-restart fallback: InMemoryAgentStore does not hydrate formal_history on boot,
    // so read the latest durable row via runtime.stats.last_execution_id (or formal list).
    if explanation == "No formal execution yet." {
        let on_complete = rt
            .get(&id)
            .map(|(s, _)| s.notify.on_complete)
            .unwrap_or(false);
        if let Some(store) = &rt.durable.store
            && let Some(row) = latest_durable_execution_row(&rt, store, &id)
        {
            explanation = format_durable_row_explanation(&row, on_complete);
        }
    }
    ok(ExplainLastResponse {
        agent_id: id,
        explanation,
    })
}

/// GET /api/agents/:id/latest-execution — full formal execution record including `structured_result`.
pub async fn latest_execution_agent(
    State(state): State<ServerState>,
    Path(id): Path<String>,
) -> HandlerResult<Value> {
    let rt = require_agent(&state, &id).await?;
    let agent_trigger = rt
        .durable
        .store
        .as_ref()
        .and_then(|s| s.get_spec(&id).ok().flatten().map(|sp| sp.trigger));

    // Prefer durable row so pre- and post-restart schemas match `AgentExecutionDetail`
    // while retaining raw fields (`started_at`, `finished_at`, `evidence`) for CLI callers.
    if let Some(store) = &rt.durable.store
        && let Some(row) = latest_durable_execution_row(&rt, store, &id)
    {
        let mut val = serde_json::to_value(&row).unwrap_or(json!({}));
        let detail = detail_dto_from_execution_row(row, agent_trigger.as_ref());
        if let Some(obj) = val.as_object_mut() {
            obj.insert("timestamp".into(), json!(detail.timestamp));
            obj.insert("trigger_type".into(), json!(detail.trigger_type));
            obj.insert("status".into(), json!(detail.status));
            obj.insert("duration_ms".into(), json!(detail.duration_ms));
            if let Some(summary) = detail.input_summary {
                obj.insert("input_summary".into(), json!(summary));
            }
            if let Some(sr) = detail.skip_reason {
                obj.insert("skip_reason".into(), json!(sr));
            }
            if let Some(dp) = detail.decision_process {
                obj.insert("decision_process".into(), json!(dp));
            }
            if let Some(res) = detail.result {
                obj.insert("result".into(), json!(res));
            }
        }
        return ok(val);
    }
    if let Some(exec) = rt.latest_formal(&id) {
        let mut val = serde_json::to_value(&exec).unwrap_or(json!({}));
        let status_pascal = match exec.status {
            neomind_ai_agent::model::ExecutionStatus::Completed => "Completed",
            neomind_ai_agent::model::ExecutionStatus::Partial => "Partial",
            neomind_ai_agent::model::ExecutionStatus::Skipped => "Skipped",
            neomind_ai_agent::model::ExecutionStatus::Failed => "Failed",
        };
        let duration_ms = exec.finished_at.saturating_sub(exec.started_at).max(0) as u64;
        let ev_opt = val.get("evidence").cloned();
        if let Some(obj) = val.as_object_mut() {
            obj.insert("status".into(), json!(status_pascal));
            obj.insert(
                "timestamp".into(),
                json!(format_datetime(exec.finished_at / 1000)),
            );
            obj.insert("duration_ms".into(), json!(duration_ms));
            if let Some(ev) = ev_opt
                && let Some(summary) = input_summary_from_evidence(&ev)
            {
                if let Some(ref sr) = summary.skip_reason {
                    obj.insert("skip_reason".into(), json!(sr));
                }
                obj.insert("input_summary".into(), json!(summary));
            }
        }
        return ok(val);
    }
    Err(ErrorResponse::not_found(format!(
        "No formal execution for agent {id}"
    )))
}

/// Delete an AI Agent.
#[utoipa::path(
    delete,
    path = "/api/agents/{id}",
    tag = "agents",
    params(
        ("id" = String, Path, description = "Agent id"),
    ),
    responses(
        (status = 200, description = "Agent deleted"),
        (status = 404, description = "Not found"),
    )
)]
pub async fn delete_agent(
    State(state): State<ServerState>,
    Path(id): Path<String>,
) -> HandlerResult<Value> {
    let rt = require_agent(&state, &id).await?;
    // Drop from clean-slate hot set first so Cron/Event ticks stop immediately.
    let _ = rt.delete(&id);

    state
        .agents
        .agent_store
        .delete_agent(&id)
        .await
        .map_err(|e| ErrorResponse::internal(format!("Failed to delete agent: {}", e)))?;

    // Clean up agent memory files (knowledge files, custom files).
    // Note: There is a small race window if the agent is mid-execution.
    // This is acceptable because:
    // - The agent was already unscheduled (no future executions)
    // - A running execution holds Arc<AiAgent> in memory and will complete
    //   using its in-memory snapshot; file I/O failures are logged, not fatal
    // - The directory removal is best-effort (non-critical)

    // Clean up agent memory files (knowledge files, custom files)
    if let Err(e) = state.agents.system_memory_store.clean_agent_dir(&id) {
        tracing::warn!(agent_id = %id, "Failed to clean agent memory dir: {}", e);
    }

    tracing::info!("Deleted AI Agent: {}", id);

    ok(json!({
        "ok": true,
    }))
}

/// Execute an AI Agent immediately (async — returns execution_id right away).
#[utoipa::path(
    post,
    path = "/api/agents/{id}/execute",
    tag = "agents",
    params(
        ("id" = String, Path, description = "Agent id"),
    ),
    request_body = ExecuteAgentRequest,
    responses(
        (status = 200, description = "Synchronous agent run; result returned"),
        (status = 404, description = "Not found"),
    )
)]
pub async fn execute_agent(
    State(state): State<ServerState>,
    Path(id): Path<String>,
    Json(request): Json<ExecuteAgentRequest>,
) -> HandlerResult<Value> {
    const MAX_INPUT_SIZE: usize = 100_000; // 100KB
    if let Some(ref input) = request.input
        && input.len() > MAX_INPUT_SIZE
    {
        return Err(ErrorResponse::bad_request(format!(
            "Input too large: {} bytes (max {})",
            input.len(),
            MAX_INPUT_SIZE
        )));
    }
    if let Some(ref data) = request.data {
        let serialized_len = serde_json::to_vec(data).map(|v| v.len()).unwrap_or(0);
        if serialized_len > MAX_INPUT_SIZE {
            return Err(ErrorResponse::bad_request(format!(
                "Data payload too large: {} bytes (max {})",
                serialized_len, MAX_INPUT_SIZE
            )));
        }
    }

    let rt = require_agent(&state, &id).await?;
    let (spec, _plan) = rt.get(&id).map_err(map_agent_error)?;
    let runtime_rec = rt.durable.mem.get_runtime(&id).map_err(map_agent_error)?;
    let agent_name = spec.name.clone();

    let caller = if request.input.is_some() || request.data.is_some() {
        Some(neomind_ai_agent::CallerInput {
            content: request.input.clone(),
            data: request.data.clone(),
            source: Some("api".into()),
        })
    } else {
        None
    };

    // Honor `dry_run: true` synchronously with zero side effects rather than spawning a formal run.
    if request.dry_run {
        let resp = rt
            .dry_run_with_caller(&id, caller)
            .await
            .map_err(map_agent_error)?;
        return ok(enrich_dry_run_response(&state, &spec, &resp).await);
    }

    // Pre-flight admission checks so Paused/Stopped/Busy agents fail immediately instead
    // of returning a false 200 Executing that leaves the UI stuck waiting for WS events.
    if matches!(
        runtime_rec.status,
        neomind_ai_agent::AgentStatus::Paused | neomind_ai_agent::AgentStatus::Stopped
    ) {
        return Err(map_agent_error(neomind_ai_agent::AgentError::NotRunnable(
            format!("{:?}", runtime_rec.status),
        )));
    }
    if rt.coordinator.state.is_in_flight(&id) {
        return Err(map_agent_error(neomind_ai_agent::AgentError::Busy));
    }

    let execution_id = format!("exec_{}", &uuid::Uuid::new_v4().to_string()[..8]);
    let eid_clone = execution_id.clone();
    let aid_clone = id.clone();

    tokio::spawn(async move {
        tracing::info!(
            execution_id = %eid_clone,
            agent_id = %aid_clone,
            "Background agent execution started"
        );
        match rt
            .submit_with_caller_and_id(
                &aid_clone,
                neomind_ai_agent::SubmitSource::Manual,
                caller,
                Some(eid_clone.clone()),
            )
            .await
        {
            Ok(resp) => {
                tracing::info!(
                    execution_id = %resp.execution.as_ref().map(|e| e.id.as_str()).unwrap_or("-"),
                    agent_id = %aid_clone,
                    "Background agent execution completed"
                );
            }
            Err(e) => {
                tracing::error!(
                    execution_id = %eid_clone,
                    agent_id = %aid_clone,
                    error = %e,
                    "Background agent execution failed"
                );
            }
        }
    });

    ok(json!({
        "execution_id": execution_id,
        "agent_id": id,
        "agent_name": agent_name,
        "status": "Executing",
    }))
}

/// Dry-run a structured (L0) agent: collect + one inference, publish nothing
/// (no telemetry, no events, no journal, no budget count). Editor 试跑 preview.
#[utoipa::path(
    post,
    path = "/api/agents/{id}/test",
    tag = "agents",
    params(
        ("id" = String, Path, description = "Agent id"),
    ),
    responses(
        (status = 200, description = "Dry-run result: rendered context, schema-validated fields, raw model text, attempt count"),
        (status = 400, description = "Agent is not structured, or has no output schema"),
        (status = 404, description = "Agent not found"),
    )
)]
pub async fn test_agent(
    State(state): State<ServerState>,
    Path(id): Path<String>,
) -> HandlerResult<serde_json::Value> {
    let rt = require_agent(&state, &id).await?;
    let (spec, _) = rt.get(&id).map_err(map_agent_error)?;

    let resp = rt.dry_run(&id).await.map_err(map_agent_error)?;

    ok(enrich_dry_run_response(&state, &spec, &resp).await)
}

/// Dry-run WITHOUT an agent: builds a transient structured agent from the
/// request and runs one inference. Nothing is persisted — the editor's
/// 保存前试跑. New-format resources only (preview is a new API).
#[derive(utoipa::ToSchema, Debug, serde::Deserialize)]
pub struct TestPreviewRequest {
    /// The instruction (what to extract / judge)
    pub user_prompt: String,
    /// Execution mode for the transient agent. Omitted = structured (the
    /// original dry-run); "free"/"focused" preview a reasoning run instead —
    /// the contract step included, so the whole derived shape is testable
    /// before saving.
    #[serde(default)]
    pub execution_mode: Option<String>,
    #[serde(default)]
    pub resources: Vec<AgentResourceRequest>,
    #[serde(default)]
    pub output_schema: Option<Vec<neomind_storage::OperatorField>>,
    #[serde(default)]
    pub operator_config: Option<neomind_storage::OperatorConfig>,
    #[serde(default)]
    pub llm_backend_id: Option<String>,
    /// Tool gating for the preview run. Without it a restricted agent
    /// previews against the FULL tool set — preview and reality disagree.
    #[serde(default)]
    pub tool_config: Option<neomind_storage::AgentToolConfig>,
    /// Optional full AgentSpecDraft for high-fidelity pre-save dry-run.
    #[serde(default)]
    pub draft: Option<AgentSpecDraft>,
}

#[utoipa::path(
    post,
    path = "/api/agents/test-preview",
    tag = "agents",
    request_body = TestPreviewRequest,
    responses(
        (status = 200, description = "Dry-run result for the transient agent"),
        (status = 400, description = "No output schema given"),
    )
)]
pub async fn test_agent_preview(
    State(state): State<ServerState>,
    Json(request): Json<TestPreviewRequest>,
) -> HandlerResult<serde_json::Value> {
    use neomind_ai_agent::model::{
        AgentSpecDraft, FreshnessPolicy, InputContract, InputModality, InputRequirement,
        InputSourceRef, MissingPolicy, OutputContract, OutputField, PacingPolicy, ToolPolicy,
        TriggerSpec,
    };

    let _mode_label = request
        .execution_mode
        .clone()
        .unwrap_or_else(|| "focused".into());

    let draft = if let Some(mut supplied) = request.draft {
        // Preview runs are always manual & non-publishing so they stay side-effect free.
        supplied.name = if supplied.name.trim().is_empty() {
            "Preview".into()
        } else {
            supplied.name
        };
        supplied.trigger = TriggerSpec::Manual;
        supplied.output.publish = false;
        supplied
    } else {
        // Map preview resources → InputContract (no AiAgent / ingest).
        let mut requirements = Vec::new();
        for (i, r) in request.resources.iter().enumerate() {
            let key = if r.name.is_empty() {
                format!("r{i}")
            } else {
                r.name.clone()
            };
            let (source, operation) = match r.resource_type.as_str() {
                "device" | "Device" => (
                    InputSourceRef::WholeDevice {
                        device_id: r
                            .resource_id
                            .strip_prefix("device:")
                            .unwrap_or(&r.resource_id)
                            .to_string(),
                    },
                    None,
                ),
                "metric" | "Metric" => {
                    let clean = r
                        .resource_id
                        .strip_prefix("device:")
                        .unwrap_or(&r.resource_id);
                    let mut parts = clean.splitn(2, ':');
                    let device_id = parts.next().unwrap_or(clean).to_string();
                    let field = parts.next().unwrap_or("value").to_string();
                    (InputSourceRef::DeviceMetric { device_id, field }, None)
                }
                "extension" | "Extension" | "extension_metric" | "ExtensionMetric"
                | "extension_tool" | "ExtensionTool" => {
                    let clean = r
                        .resource_id
                        .strip_prefix("extension:")
                        .unwrap_or(&r.resource_id);
                    let (id, op) = match clean.split_once(':') {
                        Some((ext, op)) if !op.is_empty() => {
                            (ext.to_string(), Some(op.to_string()))
                        }
                        _ => (clean.to_string(), None),
                    };
                    (InputSourceRef::ExtensionInstance { id }, op)
                }
                _ => (
                    InputSourceRef::WholeDevice {
                        device_id: r
                            .resource_id
                            .strip_prefix("device:")
                            .unwrap_or(&r.resource_id)
                            .to_string(),
                    },
                    None,
                ),
            };
            requirements.push(InputRequirement {
                key,
                source,
                operation,
                params: r.config.clone().unwrap_or_else(|| json!({})),
                auth_scope: None,
                timeout_secs: 10,
                result_type: InputModality::StructuredJson,
                freshness: FreshnessPolicy::Any,
                on_missing: MissingPolicy::ReportStale,
            });
        }

        let tool_policy = match request.tool_config.as_ref() {
            Some(tc) if !tc.enabled => ToolPolicy::Disabled,
            Some(tc) if !tc.allowed_tools.is_empty() => ToolPolicy::Scoped {
                allowed_tools: tc.allowed_tools.clone(),
                allowed_commands: vec![],
            },
            _ => ToolPolicy::Unrestricted,
        };

        let output = if let Some(schema) = request.output_schema.as_ref() {
            OutputContract {
                fields: schema
                    .iter()
                    .map(|f| {
                        let field_type = match &f.field_type {
                            neomind_storage::OperatorFieldType::Number => {
                                Some(neomind_ai_agent::model::OutputFieldType::Number)
                            }
                            neomind_storage::OperatorFieldType::Text => {
                                Some(neomind_ai_agent::model::OutputFieldType::Text)
                            }
                            neomind_storage::OperatorFieldType::Boolean => {
                                Some(neomind_ai_agent::model::OutputFieldType::Boolean)
                            }
                            neomind_storage::OperatorFieldType::Enum(vals) => {
                                Some(neomind_ai_agent::model::OutputFieldType::Enum(vals.clone()))
                            }
                            neomind_storage::OperatorFieldType::Score(levels) => Some(
                                neomind_ai_agent::model::OutputFieldType::Score(levels.clone()),
                            ),
                            neomind_storage::OperatorFieldType::BoundedInt(range) => {
                                Some(neomind_ai_agent::model::OutputFieldType::BoundedInt(*range))
                            }
                        };
                        OutputField {
                            name: f.name.clone(),
                            depends_on: vec![],
                            description: f.description.clone(),
                            field_type,
                            write_targets: vec![],
                        }
                    })
                    .collect(),
                publish: false,
            }
        } else {
            OutputContract::default()
        };

        AgentSpecDraft {
            name: "Preview".into(),
            description: None,
            user_prompt: request.user_prompt,
            llm_backend_id: neomind_core::builtin_llm::manifest::normalize_builtin_instance_id_opt(
                request.llm_backend_id,
            ),
            preset: None,
            trigger: TriggerSpec::Manual,
            pacing: PacingPolicy::default(),
            input: InputContract { requirements },
            tool_policy,
            output,
            notify: Default::default(),
            controlled_actions: vec![],
        }
    };

    reject_decision_only_llm_backend(draft.llm_backend_id.as_deref())?;
    let rt = state.require_clean_slate().await?;
    let now_ms = chrono::Utc::now().timestamp_millis();
    let preview_id = format!(
        "preview_{}",
        &uuid::Uuid::new_v4().simple().to_string()[..8]
    );
    let preview_spec = neomind_ai_agent::AgentSpec {
        id: preview_id.clone(),
        name: draft.name,
        description: draft.description,
        user_prompt: draft.user_prompt,
        llm_backend_id: neomind_core::builtin_llm::manifest::normalize_builtin_instance_id_opt(
            draft.llm_backend_id,
        ),
        preset: draft.preset,
        trigger: TriggerSpec::Manual,
        pacing: draft.pacing,
        input: draft.input,
        tool_policy: draft.tool_policy,
        output: draft.output,
        notify: draft.notify,
        controlled_actions: draft.controlled_actions,
        config_version: 1,
        created_at: now_ms,
        updated_at: now_ms,
    };
    let resp = rt
        .dry_run_ephemeral(preview_spec.clone())
        .await
        .map_err(map_agent_error)?;

    ok(enrich_dry_run_response(&state, &preview_spec, &resp).await)
}

/// Invoke an AI Agent synchronously — waits for execution to complete and returns results.
#[utoipa::path(
    post,
    path = "/api/agents/{id}/invoke",
    tag = "agents",
    params(
        ("id" = String, Path, description = "Agent id"),
    ),
    request_body = ExecuteAgentRequest,
    responses(
        (status = 200, description = "Agent invoked via the tool interface"),
        (status = 404, description = "Not found"),
    )
)]
pub async fn invoke_agent(
    State(state): State<ServerState>,
    Path(id): Path<String>,
    Json(request): Json<ExecuteAgentRequest>,
) -> HandlerResult<Value> {
    // Validate input & structured data payload sizes to prevent resource exhaustion
    const MAX_INPUT_SIZE: usize = 100_000; // 100KB
    if let Some(ref input) = request.input
        && input.len() > MAX_INPUT_SIZE
    {
        return Err(ErrorResponse::bad_request(format!(
            "Input too large: {} bytes (max {})",
            input.len(),
            MAX_INPUT_SIZE
        )));
    }
    if let Some(ref data) = request.data {
        let serialized_len = serde_json::to_vec(data).map(|v| v.len()).unwrap_or(0);
        if serialized_len > MAX_INPUT_SIZE {
            return Err(ErrorResponse::bad_request(format!(
                "Data payload too large: {} bytes (max {})",
                serialized_len, MAX_INPUT_SIZE
            )));
        }
    }

    let rt = require_agent(&state, &id).await?;
    let spec_opt = rt.get(&id).ok().map(|(s, _)| s);
    let agent_name = spec_opt
        .as_ref()
        .map(|s| s.name.clone())
        .unwrap_or_else(|| id.clone());
    let dry_run = request.dry_run;
    let run_agent_id = id.clone();
    let rt_run = rt.clone();
    // This-turn ask text must reach the model prompt for this invoke only.
    let caller = if request.input.is_some() || request.data.is_some() {
        Some(neomind_ai_agent::CallerInput {
            content: request.input.clone(),
            data: request.data.clone(),
            source: Some("api".into()),
        })
    } else {
        None
    };

    // Pre-allocate execution_id for formal runs so a 60s background fallback
    // returns the exact execution_id the caller can poll.
    let prealloc_exec_id = format!("exec_{}", &uuid::Uuid::new_v4().to_string()[..8]);
    let eid_for_task = prealloc_exec_id.clone();

    // Wait up to 60s for the result; longer runs keep going in background.
    let handle = tokio::spawn(async move {
        if dry_run {
            rt_run.dry_run_with_caller(&run_agent_id, caller).await
        } else {
            rt_run
                .submit_with_caller_and_id(
                    &run_agent_id,
                    neomind_ai_agent::SubmitSource::Manual,
                    caller,
                    Some(eid_for_task),
                )
                .await
        }
    });
    let timeout = std::time::Duration::from_secs(60);
    let result = tokio::time::timeout(timeout, handle).await;

    match result {
        Ok(Ok(Ok(resp))) => {
            if dry_run && let Some(ref spec) = spec_opt {
                return ok(enrich_dry_run_response(&state, spec, &resp).await);
            }
            ok(serde_json::to_value(resp).unwrap_or_else(|_| {
                json!({
                    "agent_id": id,
                    "agent_name": agent_name,
                    "dry_run": dry_run,
                })
            }))
        }
        Ok(Ok(Err(e))) => Err(map_agent_error(e)),
        Ok(Err(join_err)) => Err(ErrorResponse::internal(format!(
            "Agent '{}' execution task panicked: {}",
            agent_name, join_err
        ))),
        Err(_elapsed) => {
            if dry_run {
                ok(json!({
                    "agent_id": id,
                    "agent_name": agent_name,
                    "dry_run": true,
                    "status": "Executing",
                    "still_executing": true,
                    "message": "Dry-run exceeded 60s and is finishing in the background (dry-runs are not persisted to execution history).",
                }))
            } else {
                ok(json!({
                    "execution_id": prealloc_exec_id,
                    "agent_id": id,
                    "agent_name": agent_name,
                    "status": "Executing",
                    "still_executing": true,
                    "message": "Execution is still running in the background and will complete with a full record.",
                    "poll_execution": format!("/api/agents/{}/executions?limit=1", id),
                    "poll_command": format!("neomind agent executions {} --limit 1", id),
                }))
            }
        }
    }
}

#[derive(Debug, Default, serde::Deserialize)]
pub struct PaginationQuery {
    pub limit: Option<usize>,
    pub offset: Option<usize>,
}

/// Get execution history for an agent.
#[utoipa::path(
    get,
    path = "/api/agents/{id}/executions",
    tag = "agents",
    params(
        ("id" = String, Path, description = "Agent id"),
    ),
    responses(
        (status = 200, description = "Execution history of an agent"),
        (status = 404, description = "Not found"),
    )
)]
pub async fn get_agent_executions(
    State(state): State<ServerState>,
    Path(id): Path<String>,
    axum::extract::Query(q): axum::extract::Query<PaginationQuery>,
) -> HandlerResult<Value> {
    let _rt = require_agent(&state, &id).await?;
    let limit = q.limit.unwrap_or(50).clamp(1, 200);
    let offset = q.offset.unwrap_or(0);

    let dtos: Vec<AgentExecutionDto> =
        match AgentRecordStore::from_arc(state.agents.agent_store.db()) {
            Ok(store) => {
                let agent_trigger = store.get_spec(&id).ok().flatten().map(|s| s.trigger);
                match store.list_formal_executions(&id) {
                    Ok(rows) => rows
                        .into_iter()
                        .skip(offset)
                        .take(limit)
                        .map(|row| dto_from_execution_row(row, agent_trigger.as_ref()))
                        .collect(),
                    Err(e) => {
                        tracing::warn!("Failed to query executions for agent {}: {}", id, e);
                        Vec::new()
                    }
                }
            }
            Err(e) => {
                tracing::warn!("Failed to open AgentRecordStore for executions: {}", e);
                Vec::new()
            }
        };

    ok(json!({
        "agent_id": id,
        "executions": dtos,
        "count": dtos.len(),
    }))
}

/// Get a specific execution record.
#[utoipa::path(
    get,
    path = "/api/agents/{id}/executions/{execution_id}",
    tag = "agents",
    params(
        ("id" = String, Path, description = "Agent id"),
        ("execution_id" = String, Path, description = "Execution id"),
    ),
    responses(
        (status = 200, description = "One execution record"),
        (status = 404, description = "Not found"),
    )
)]
pub async fn get_execution(
    State(state): State<ServerState>,
    Path((id, execution_id)): Path<(String, String)>,
) -> HandlerResult<Value> {
    if let Ok(record_store) = AgentRecordStore::from_arc(state.agents.agent_store.db())
        && let Ok(Some(row)) = record_store.get_execution(&execution_id)
    {
        if row.agent_id != id {
            return Err(ErrorResponse::not_found(format!(
                "Execution {execution_id} not found for agent {id}"
            )));
        }
        let agent_trigger = record_store
            .get_spec(&row.agent_id)
            .ok()
            .flatten()
            .map(|s| s.trigger);
        let structured = row.structured_result.clone();
        let deliveries = row.deliveries.clone();
        let tool_calls = row.tool_calls.clone();
        let alert_verdict = row.alert_verdict.clone();
        let config_version = row.config_version;
        let dry_run = row.dry_run;
        let stale_config = row.stale_config;
        let brief_text = row.brief_text.clone();
        let list = dto_from_execution_row(row.clone(), agent_trigger.as_ref());
        let detail = detail_dto_from_execution_row(row, agent_trigger.as_ref());
        // AgentExecutionDetail extends list fields; keep conclusion, structured_result,
        // deliveries, tool_calls, and alert_verdict at the top level for CLI and modal consumers.
        let mut payload = json!({
            "id": detail.id,
            "agent_id": detail.agent_id,
            "timestamp": detail.timestamp,
            "trigger_type": detail.trigger_type,
            "status": detail.status,
            "duration_ms": detail.duration_ms,
            "config_version": config_version,
            "dry_run": dry_run,
            "stale_config": stale_config,
            "conclusion": list.conclusion,
            "structured_result": structured,
            "alert_verdict": alert_verdict,
            "deliveries": deliveries,
            "tool_calls": tool_calls,
            "confidence": list.confidence,
            "error": detail.error,
            "input_summary": detail.input_summary,
            "decision_process": detail.decision_process,
            "result": detail.result,
        });
        if let (Some(bt), Some(obj)) = (brief_text, payload.as_object_mut()) {
            obj.insert("brief_text".into(), json!(bt));
        }
        if let (Some(sr), Some(obj)) = (list.skip_reason, payload.as_object_mut()) {
            obj.insert("skip_reason".into(), json!(sr));
        }
        return ok(payload);
    }

    let store = &state.agents.agent_store;

    // Direct lookup by execution ID — avoids fetching 100 records
    let execution = store
        .get_execution(&execution_id)
        .await
        .map_err(|e| ErrorResponse::internal(format!("Failed to get execution: {}", e)))?
        .ok_or_else(|| {
            ErrorResponse::not_found(format!("Execution not found: {}", execution_id))
        })?;
    if execution.agent_id != id {
        return Err(ErrorResponse::not_found(format!(
            "Execution {execution_id} not found for agent {id}"
        )));
    }

    let dto = AgentExecutionDetailDto::from(execution);

    ok(json!(dto))
}

/// Request body for batch execution details.
#[derive(utoipa::ToSchema, Debug, serde::Deserialize)]
pub struct BatchExecutionIds {
    pub ids: Vec<String>,
}

/// Batch get execution details — eliminates N+1 API calls from the frontend.
///
/// POST /api/agents/{id}/executions/details
/// Body: { "ids": ["exec-id-1", "exec-id-2", ...] }
///
/// Returns a map of execution_id -> execution detail.
#[utoipa::path(
    post,
    path = "/api/agents/{id}/executions/details",
    tag = "agents",
    params(
        ("id" = String, Path, description = "Agent id"),
    ),
    request_body = BatchExecutionIds,
    responses(
        (status = 200, description = "Execution records for a list of ids"),
        (status = 404, description = "Not found"),
    )
)]
pub async fn batch_get_executions(
    State(state): State<ServerState>,
    Path(id): Path<String>,
    Json(body): Json<BatchExecutionIds>,
) -> HandlerResult<Value> {
    // Cap batch size to prevent abuse
    const MAX_BATCH_SIZE: usize = 50;
    if body.ids.len() > MAX_BATCH_SIZE {
        return Err(ErrorResponse::bad_request(format!(
            "Too many execution IDs: {} (max {})",
            body.ids.len(),
            MAX_BATCH_SIZE
        )));
    }

    let record_store = AgentRecordStore::from_arc(state.agents.agent_store.db()).ok();
    let agent_trigger = record_store
        .as_ref()
        .and_then(|store| store.get_spec(&id).ok().flatten().map(|s| s.trigger));

    let mut details = serde_json::Map::new();
    let mut missing: Vec<String> = Vec::new();

    for exec_id in &body.ids {
        if let Some(store) = record_store.as_ref() {
            match store.get_execution(exec_id) {
                Ok(Some(row)) => {
                    if row.agent_id != id {
                        continue;
                    }
                    let structured = row.structured_result.clone();
                    let deliveries = row.deliveries.clone();
                    let tool_calls = row.tool_calls.clone();
                    let alert_verdict = row.alert_verdict.clone();
                    let config_version = row.config_version;
                    let dry_run = row.dry_run;
                    let stale_config = row.stale_config;
                    let brief_text = row.brief_text.clone();
                    let list = dto_from_execution_row(row.clone(), agent_trigger.as_ref());
                    let detail = detail_dto_from_execution_row(row, agent_trigger.as_ref());
                    let mut payload = json!(detail);
                    if let Some(obj) = payload.as_object_mut() {
                        obj.insert("config_version".into(), json!(config_version));
                        obj.insert("dry_run".into(), json!(dry_run));
                        obj.insert("stale_config".into(), json!(stale_config));
                        obj.insert("conclusion".into(), json!(list.conclusion));
                        obj.insert("structured_result".into(), json!(structured));
                        obj.insert("alert_verdict".into(), json!(alert_verdict));
                        obj.insert("deliveries".into(), json!(deliveries));
                        obj.insert("tool_calls".into(), json!(tool_calls));
                        obj.insert("confidence".into(), json!(list.confidence));
                        if let Some(bt) = brief_text {
                            obj.insert("brief_text".into(), json!(bt));
                        }
                    }
                    details.insert(exec_id.clone(), payload);
                    continue;
                }
                Ok(None) => {}
                Err(e) => {
                    tracing::warn!("batch_get_executions: lookup failed for {}: {}", exec_id, e);
                }
            }
        }
        missing.push(exec_id.clone());
    }

    // Legacy fallback for any IDs not present in V2 (mixed history).
    if !missing.is_empty() {
        let store = state.agents.agent_store.clone();
        let semaphore = Arc::new(tokio::sync::Semaphore::new(5));
        let futures: Vec<_> = missing
            .into_iter()
            .map(|exec_id| {
                let store = store.clone();
                let sem = semaphore.clone();
                async move {
                    let _permit = sem.acquire().await;
                    let result = store.get_execution(&exec_id).await;
                    (exec_id, result)
                }
            })
            .collect();

        let results = futures::future::join_all(futures).await;
        for (exec_id, result) in results {
            match result {
                Ok(Some(record)) => {
                    if record.agent_id != id {
                        continue;
                    }
                    let dto = AgentExecutionDetailDto::from(record);
                    details.insert(exec_id, json!(dto));
                }
                Ok(None) => {
                    // Execution not found — skip
                }
                Err(e) => {
                    tracing::warn!("batch_get_executions: failed to get {}: {}", exec_id, e);
                }
            }
        }
    }

    ok(json!({
        "agent_id": id,
        "details": details,
    }))
}

/// Update agent status.
#[utoipa::path(
    post,
    path = "/api/agents/{id}/status",
    tag = "agents",
    params(
        ("id" = String, Path, description = "Agent id"),
    ),
    request_body = serde_json::Value,
    responses(
        (status = 200, description = "Agent enabled/disabled"),
        (status = 404, description = "Not found"),
    )
)]
pub async fn set_agent_status(
    State(state): State<ServerState>,
    Path(id): Path<String>,
    Json(request): Json<Value>,
) -> HandlerResult<Value> {
    let status_str = request
        .get("status")
        .and_then(|v| v.as_str())
        .ok_or_else(|| ErrorResponse::bad_request("Missing status field"))?;

    let normalized_status = status_str.trim().to_ascii_lowercase();
    let new_status = match normalized_status.as_str() {
        "active" => AgentStatus::Active,
        "paused" => AgentStatus::Paused,
        "error" => AgentStatus::Error,
        _ => {
            return Err(ErrorResponse::bad_request(format!(
                "Invalid status: {}",
                status_str
            )));
        }
    };

    let rt = require_agent(&state, &id).await?;
    let cs_status = neomind_ai_agent::storage_bridge::status_from_storage(new_status);
    rt.set_agent_status(&id, cs_status)
        .map_err(map_agent_error)?;

    tracing::debug!("Updated AI Agent {} status to: {:?}", id, cs_status);

    ok(json!({
        "id": id,
        "status": format!("{cs_status:?}"),
    }))
}

/// Get agent memory.
#[utoipa::path(
    get,
    path = "/api/agents/{id}/memory",
    tag = "agents",
    params(
        ("id" = String, Path, description = "Agent id"),
    ),
    responses(
        (status = 200, description = "Memory entries of an agent"),
        (status = 404, description = "Not found"),
    )
)]
pub async fn get_agent_memory(
    State(state): State<ServerState>,
    Path(id): Path<String>,
) -> HandlerResult<Value> {
    let _rt = require_agent(&state, &id).await?;
    let record_store = AgentRecordStore::from_arc(state.agents.agent_store.db())
        .map_err(|e| ErrorResponse::internal(format!("Agent record store: {e}")))?;
    let memory = record_store
        .get_memory(&id)
        .map_err(|e| ErrorResponse::internal(format!("Failed to get memory: {e}")))?
        .unwrap_or_default();
    let memory_store = &state.agents.system_memory_store;
    let mut seen_names = std::collections::HashSet::new();
    let mut knowledge_files: Vec<KnowledgeFileRefDto> = memory
        .knowledge_files
        .iter()
        .map(|f| {
            seen_names.insert(f.name.clone());
            let content = memory_store
                .read_agent_custom_file(&id, &f.name)
                .unwrap_or_default();
            KnowledgeFileRefDto {
                name: f.name.clone(),
                description: f.description.clone(),
                content: Some(content),
                created_at: format_datetime(f.created_at),
                updated_at: format_datetime(f.updated_at),
            }
        })
        .collect();
    if let Ok(disk_files) = memory_store.list_agent_custom_files(&id) {
        let now_iso = format_datetime(chrono::Utc::now().timestamp());
        for (name, _) in disk_files {
            if seen_names.contains(&name) {
                continue;
            }
            let content = memory_store
                .read_agent_custom_file(&id, &name)
                .unwrap_or_default();
            knowledge_files.push(KnowledgeFileRefDto {
                name,
                description: String::new(),
                content: Some(content),
                created_at: now_iso.clone(),
                updated_at: now_iso.clone(),
            });
        }
    }
    let dto = AgentMemoryDto {
        journal: ExecutionJournalDto {
            records: memory
                .journal
                .records
                .iter()
                .map(|r| ExecutionRecordDto {
                    timestamp: format_datetime(r.timestamp),
                    execution_id: r.execution_id.clone(),
                    outcome: r.outcome.clone(),
                    action_taken: r.action_taken.clone(),
                    success: r.success,
                })
                .collect(),
            max_records: memory.journal.max_records,
        },
        knowledge_files,
        updated_at: format_datetime(memory.updated_at),
    };
    ok(json!(dto))
}

/// Clear agent memory.
#[utoipa::path(
    delete,
    path = "/api/agents/{id}/memory",
    tag = "agents",
    params(
        ("id" = String, Path, description = "Agent id"),
    ),
    responses(
        (status = 200, description = "Agent memory cleared"),
        (status = 404, description = "Not found"),
    )
)]
pub async fn clear_agent_memory(
    State(state): State<ServerState>,
    Path(id): Path<String>,
) -> HandlerResult<Value> {
    let _rt = require_agent(&state, &id).await?;
    let record_store = AgentRecordStore::from_arc(state.agents.agent_store.db())
        .map_err(|e| ErrorResponse::internal(format!("Agent record store: {e}")))?;
    record_store
        .save_memory(&id, &AgentMemory::default())
        .map_err(|e| ErrorResponse::internal(format!("Failed to clear memory: {e}")))?;
    if let Err(e) = state.agents.system_memory_store.clean_agent_dir(&id) {
        tracing::warn!(agent_id = %id, "Failed to clean agent memory dir on clear: {}", e);
    }
    tracing::info!("Cleared memory for AI Agent: {}", id);
    ok(json!({ "ok": true }))
}

/// Get agent statistics.
#[utoipa::path(
    get,
    path = "/api/agents/{id}/stats",
    tag = "agents",
    params(
        ("id" = String, Path, description = "Agent id"),
    ),
    responses(
        (status = 200, description = "Run counters of an agent"),
        (status = 404, description = "Not found"),
    )
)]
pub async fn get_agent_stats(
    State(state): State<ServerState>,
    Path(id): Path<String>,
) -> HandlerResult<Value> {
    let rt = require_agent(&state, &id).await?;
    let stats = rt.runtime_stats_json(&id);
    let total_runs = stats.get("total_runs").cloned().unwrap_or(json!(0));
    let successful_runs = stats.get("successful_runs").cloned().unwrap_or(json!(0));
    let failed_runs = stats.get("failed_runs").cloned().unwrap_or(json!(0));
    ok(json!({
        // Legacy aliases preserved for backward compatibility
        "total_executions": total_runs,
        "successful_executions": successful_runs,
        "failed_executions": failed_runs,
        "avg_duration_ms": stats.get("avg_duration_ms").cloned().unwrap_or(json!(0)),
        "last_duration_ms": stats.get("last_duration_ms").cloned().unwrap_or(json!(null)),
        // Full V2 runtime telemetry
        "total_runs": total_runs,
        "successful_runs": successful_runs,
        "failed_runs": failed_runs,
        "partial_runs": stats.get("partial_runs").cloned().unwrap_or(json!(0)),
        "runs_today": stats.get("runs_today").cloned().unwrap_or(json!(0)),
        "quota_day": stats.get("quota_day").cloned().unwrap_or(json!(null)),
        "skipped_daily_limit": stats.get("skipped_daily_limit").cloned().unwrap_or(json!(0)),
        "skipped_permit_timeout": stats.get("skipped_permit_timeout").cloned().unwrap_or(json!(0)),
        "consecutive_failures": stats.get("consecutive_failures").cloned().unwrap_or(json!(0)),
        "last_execution_at": stats.get("last_execution_at").cloned().unwrap_or(json!(null)),
        "last_execution_id": stats.get("last_execution_id").cloned().unwrap_or(json!(null)),
        "error_message": stats.get("error_message").cloned().unwrap_or(json!(null)),
    }))
}

// ============================================================================
// User Message Endpoints
// ============================================================================

/// Request body for adding a user message.
#[derive(utoipa::ToSchema, Debug, serde::Deserialize)]
pub struct AddUserMessageRequest {
    /// Message content
    content: String,
    /// Optional message type/tag
    #[serde(skip_serializing_if = "Option::is_none")]
    message_type: Option<String>,
}

/// Bound one operator note. The last 20 notes are replayed into EVERY later run of the
/// agent (`## Operator Notes`, the tag rendered as `[tag]`), and the endpoint is also
/// reachable by holders of an *interactive* share link — an unbounded body there is a
/// prompt-flood lever, not just storage.
fn validate_user_message(content: &str, message_type: Option<&str>) -> Result<(), String> {
    const MAX_CONTENT_CHARS: usize = 4_000;
    const MAX_TYPE_CHARS: usize = 32;
    if content.trim().is_empty() {
        return Err("Message content must not be empty".into());
    }
    let content_chars = content.chars().count();
    if content_chars > MAX_CONTENT_CHARS {
        return Err(format!(
            "Message content is too long ({content_chars} chars; max {MAX_CONTENT_CHARS})"
        ));
    }
    if let Some(tag) = message_type
        && (tag.chars().count() > MAX_TYPE_CHARS || tag.chars().any(char::is_control))
    {
        return Err(format!(
            "message_type must be at most {MAX_TYPE_CHARS} characters and contain no control characters"
        ));
    }
    Ok(())
}

/// DTO for user message in responses.
#[derive(Debug, serde::Serialize)]
pub struct UserMessageDto {
    id: String,
    timestamp: i64,
    content: String,
    message_type: Option<String>,
}

impl From<UserMessage> for UserMessageDto {
    fn from(msg: UserMessage) -> Self {
        Self {
            id: msg.id,
            timestamp: msg.timestamp,
            content: msg.content,
            message_type: msg.message_type,
        }
    }
}

/// Add a user message to an agent.
///
/// POST /api/agents/{id}/messages
#[utoipa::path(
    post,
    path = "/api/agents/{id}/messages",
    tag = "agents",
    params(
        ("id" = String, Path, description = "Agent id"),
    ),
    request_body = AddUserMessageRequest,
    responses(
        (status = 200, description = "User message added"),
        (status = 404, description = "Not found"),
    )
)]
pub async fn add_user_message(
    State(state): State<ServerState>,
    Path(id): Path<String>,
    Json(request): Json<AddUserMessageRequest>,
) -> HandlerResult<Value> {
    if let Err(msg) = validate_user_message(&request.content, request.message_type.as_deref()) {
        return Err(ErrorResponse::bad_request(msg));
    }
    let store = &state.agents.agent_store;

    let message = store
        .add_user_message(&id, request.content, request.message_type)
        .await
        .map_err(|e| store_error_to_response("Failed to add message", e))?;

    tracing::debug!("Added user message {} to agent {}", message.id, id);

    ok(json!(UserMessageDto::from(message)))
}

/// Get user messages for an agent.
///
/// GET /api/agents/{id}/messages
#[utoipa::path(
    get,
    path = "/api/agents/{id}/messages",
    tag = "agents",
    params(
        ("id" = String, Path, description = "Agent id"),
    ),
    responses(
        (status = 200, description = "Custom user messages of an agent"),
        (status = 404, description = "Not found"),
    )
)]
pub async fn get_user_messages(
    State(state): State<ServerState>,
    Path(id): Path<String>,
    axum::extract::Query(q): axum::extract::Query<PaginationQuery>,
) -> HandlerResult<Value> {
    let store = &state.agents.agent_store;
    let limit = q.limit.unwrap_or(50).clamp(1, 200);

    let messages = store
        .get_user_messages(&id, Some(limit))
        .await
        .map_err(|e| store_error_to_response("Failed to get messages", e))?;

    ok(json!(
        messages
            .into_iter()
            .map(UserMessageDto::from)
            .collect::<Vec<_>>()
    ))
}

/// Delete a specific user message.
///
/// DELETE /api/agents/{id}/messages/{message_id}
#[utoipa::path(
    delete,
    path = "/api/agents/{id}/messages/{message_id}",
    tag = "agents",
    params(
        ("id" = String, Path, description = "Agent id"),
        ("message_id" = String, Path, description = "Message id"),
    ),
    responses(
        (status = 200, description = "One user message removed"),
        (status = 404, description = "Not found"),
    )
)]
pub async fn delete_user_message(
    State(state): State<ServerState>,
    Path((id, message_id)): Path<(String, String)>,
) -> HandlerResult<Value> {
    let store = &state.agents.agent_store;

    let deleted = store
        .delete_user_message(&id, &message_id)
        .await
        .map_err(|e| store_error_to_response("Failed to delete message", e))?;

    if !deleted {
        return Err(ErrorResponse::not_found(format!(
            "Message not found: {}",
            message_id
        )));
    }

    tracing::debug!("Deleted user message {} from agent {}", message_id, id);

    ok(json!({ "ok": true }))
}

/// Clear all user messages for an agent.
///
/// DELETE /api/agents/{id}/messages
#[utoipa::path(
    delete,
    path = "/api/agents/{id}/messages",
    tag = "agents",
    params(
        ("id" = String, Path, description = "Agent id"),
    ),
    responses(
        (status = 200, description = "All user messages removed"),
        (status = 404, description = "Not found"),
    )
)]
pub async fn clear_user_messages(
    State(state): State<ServerState>,
    Path(id): Path<String>,
) -> HandlerResult<Value> {
    let store = &state.agents.agent_store;

    let count = store
        .clear_user_messages(&id)
        .await
        .map_err(|e| store_error_to_response("Failed to clear messages", e))?;

    tracing::debug!("Cleared {} user messages from agent {}", count, id);

    ok(json!({
        "ok": true,
        "count": count,
    }))
}

// ============================================================================
// Cron Expression Validation
// ============================================================================

/// Request to validate a cron expression.
#[derive(utoipa::ToSchema, Debug, serde::Deserialize)]
pub struct ValidateCronRequest {
    /// Cron expression to validate (e.g., "0 8 * * *")
    pub expression: String,
    /// Optional timezone (IANA format, e.g., "Asia/Shanghai")
    #[serde(skip_serializing_if = "Option::is_none")]
    pub timezone: Option<String>,
}

/// Response from cron validation.
#[derive(Debug, serde::Serialize)]
pub struct ValidateCronResponse {
    /// Whether the expression is valid
    pub valid: bool,
    /// Error message if invalid
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// Next 5 execution times (if valid)
    #[serde(skip_serializing_if = "Option::is_none")]
    pub next_executions: Option<Vec<String>>,
    /// Human-readable description
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

/// Validate a cron expression.
///
/// POST /api/agents/validate-cron
#[utoipa::path(
    post,
    path = "/api/agents/validate-cron",
    tag = "agents",
    request_body = ValidateCronRequest,
    responses(
        (status = 200, description = "Cron expression validated (next fires returned)"),
    )
)]
pub async fn validate_cron_expression(
    State(_state): State<ServerState>,
    Json(request): Json<ValidateCronRequest>,
) -> HandlerResult<Value> {
    use chrono::Utc;
    use chrono_tz::Tz;
    use cron::Schedule;
    use std::str::FromStr;

    let normalized = neomind_core::cron::normalize(&request.expression);
    let schedule = match Schedule::from_str(&normalized) {
        Ok(s) => s,
        Err(e) => {
            return ok(json!(ValidateCronResponse {
                valid: false,
                error: Some(e.to_string()),
                next_executions: None,
                description: None,
            }));
        }
    };

    let tz_str = request.timezone.as_deref().unwrap_or("UTC");
    let now = Utc::now();
    let datetime = match tz_str.parse::<Tz>() {
        Ok(tz) => now.with_timezone(&tz).fixed_offset(),
        Err(_) => now.fixed_offset(),
    };

    let mut next_executions = Vec::with_capacity(5);
    let mut upcoming = schedule.after(&datetime);
    for _ in 0..5 {
        if let Some(next) = upcoming.next() {
            next_executions.push(
                next.with_timezone(&Utc)
                    .format("%Y-%m-%d %H:%M:%S UTC")
                    .to_string(),
            );
        } else {
            break;
        }
    }

    ok(json!(ValidateCronResponse {
        valid: true,
        error: None,
        next_executions: Some(next_executions),
        description: describe_cron_expression(&request.expression),
    }))
}

/// Validate that an LLM backend is available and working.
///
/// POST /api/agents/validate-llm
#[utoipa::path(
    post,
    path = "/api/agents/validate-llm",
    tag = "agents",
    request_body = ValidateLlmRequest,
    responses(
        (status = 200, description = "Backend reachable and usable"),
    )
)]
pub async fn validate_llm_backend(
    State(_state): State<ServerState>,
    Json(request): Json<ValidateLlmRequest>,
) -> HandlerResult<Value> {
    let manager = get_instance_manager().map_err(|e| ErrorResponse::internal(e.to_string()))?;

    // Determine which backend to test
    let backend_id = if let Some(id) = &request.backend_id {
        id.clone()
    } else {
        // Use the active backend
        let active = manager.get_active_instance().ok_or_else(|| {
            ErrorResponse::bad_request(
                "No LLM backend configured. Please add an LLM backend first.".to_string(),
            )
        })?;
        active.id.clone()
    };

    // Reject decision-only companions upfront: test_connection() probes
    // /v1/systemone and returns success, but get_runtime() refuses them for
    // chat/agent execution.
    if crate::builtin_llm::handlers::is_decision_instance_id(&backend_id)
        || manager
            .get_instance(&backend_id)
            .is_some_and(|inst| inst.capabilities.is_decision_only())
    {
        return ok(json!({
            "valid": false,
            "error": format!(
                "Backend '{backend_id}' is a decision-only (/v1/systemone) backend and cannot be used as an AI-Agent chat/VLM backend"
            ),
        }));
    }

    // Test the connection
    let test_result = manager.test_connection(&backend_id).await;

    match test_result {
        Ok(res) if res.success => {
            // Get backend info
            let instances = manager.list_instances();
            if let Some(backend) = instances.iter().find(|b| b.id == backend_id) {
                ok(json!({
                    "valid": true,
                    "backend_name": backend.name,
                    "model": backend.model,
                }))
            } else {
                ok(json!({
                    "valid": true,
                    "backend_name": "unknown",
                    "model": "unknown",
                }))
            }
        }
        Ok(res) => ok(json!({
            "valid": false,
            "error": res
                .error
                .unwrap_or_else(|| "Backend connection test failed".to_string()),
        })),
        Err(e) => ok(json!({
            "valid": false,
            "error": e.to_string(),
        })),
    }
}

/// Request body for validating an LLM backend.
#[derive(utoipa::ToSchema, Debug, serde::Deserialize)]
pub struct ValidateLlmRequest {
    /// Backend ID to validate (if not specified, validates the active/default backend)
    #[serde(skip_serializing_if = "Option::is_none")]
    pub backend_id: Option<String>,
}

/// Provide a human-readable description of a cron expression.
fn describe_cron_expression(expr: &str) -> Option<String> {
    let parts: Vec<&str> = expr.split_whitespace().collect();

    // Support both 5-field and 6-field cron formats
    let fields = if parts.len() >= 6 {
        // 6-field format: sec min hour day month weekday
        &parts[1..] // Skip seconds field
    } else {
        &parts[..]
    };

    if fields.len() < 5 {
        return Some(format!("Custom cron: {}", expr));
    }

    let (minute, hour, day, month, weekday) =
        (fields[0], fields[1], fields[2], fields[3], fields[4]);

    // Check for common patterns
    match (minute, hour, day, month, weekday) {
        ("0", "*", "*", "*", "*") => Some("Every hour at minute 0".to_string()),
        ("*", "*", "*", "*", "*") => Some("Every minute".to_string()),
        ("0", "0", "*", "*", "*") => Some("Daily at midnight".to_string()),
        ("0", "8", "*", "*", "*") => Some("Daily at 8:00 AM".to_string()),
        ("0", "*/6", "*", "*", "*") => Some("Every 6 hours".to_string()),
        ("0", "*/12", "*", "*", "*") => Some("Every 12 hours".to_string()),
        ("0", "0", "*", "*", "0") => Some("Weekly on Sunday at midnight".to_string()),
        ("0", "0", "*", "*", "1") => Some("Weekly on Monday at midnight".to_string()),
        ("0", "0", "1", "*", "*") => Some("Monthly on the 1st at midnight".to_string()),
        ("0", "0", "1", "1", "*") => Some("Yearly on January 1st at midnight".to_string()),
        _ => Some(format!("Custom cron: {}", expr)),
    }
}

// ============================================================================
// Available Resources API
// ============================================================================

/// Get available resources for an agent.
///
/// This endpoint returns all devices, metrics, and extensions that an agent
/// can potentially use for its operations.
///
/// GET /api/agents/:id/available-resources
#[utoipa::path(
    get,
    path = "/api/agents/{id}/available-resources",
    tag = "agents",
    params(
        ("id" = String, Path, description = "Agent id"),
    ),
    responses(
        (status = 200, description = "Devices/metrics/tools an agent may reference"),
        (status = 404, description = "Not found"),
    )
)]
pub async fn get_available_resources(
    State(state): State<ServerState>,
    Path(id): Path<String>,
) -> HandlerResult<Value> {
    let _rt = require_agent(&state, &id).await?;

    // Collect available devices
    let devices = state.devices.service.list_devices();
    let device_statuses = state.devices.service.get_all_device_statuses().await;

    let mut device_resources = Vec::new();
    for device in devices {
        let status = device_statuses
            .get(&device.device_id)
            .cloned()
            .unwrap_or_default();
        let is_connected = status.is_connected_within(
            state
                .devices
                .service
                .effective_offline_timeout(&device.device_id),
        );

        device_resources.push(json!({
            "id": device.device_id,
            "name": device.name,
            "type": device.device_type,
            "status": if is_connected { "connected" } else { "disconnected" },
        }));
    }

    // Collect available extensions
    let loaded_extensions = state.extensions.runtime.list().await;
    let mut extension_resources = Vec::new();

    for ext in loaded_extensions {
        // Get extension metadata
        let metadata = &ext.metadata;

        // Collect metrics from extension
        let mut metrics = Vec::new();
        for metric in &ext.metrics {
            metrics.push(json!({
                "name": metric.name,
                "display_name": metric.display_name,
                "data_type": format!("{:?}", metric.data_type),
                "unit": metric.unit,
            }));
        }

        extension_resources.push(json!({
            "id": metadata.id,
            "name": metadata.name,
            "version": metadata.version,
            "description": metadata.description,
            "metrics": metrics,
            "state": "Loaded",
        }));
    }

    ok(json!({
        "devices": device_resources,
        "extensions": extension_resources,
    }))
}

// ============================================================================
// Agent tools — read-only catalog
// ============================================================================

/// List all tools currently registered on the server's ToolRegistry.
///
/// Read-only — agent runtime tool composition is not modified. The frontend uses
/// this to render a "Tools" tab on the agent detail page so operators and
/// integrators can see what an agent can actually call.
///
/// Each item includes a derived `source` field:
/// - `"built-in"`   — shipped with the server, compiled into the binary
/// - `"extension"`  — contributed by an installed `.nep` package
/// - `"custom"`     — reserved for the future HTTP-tool feature (name prefix `custom:`)
#[utoipa::path(
    get,
    path = "/api/agents/tools",
    tag = "agents",
    responses(
        (status = 200, description = "Server tool registry (read-only catalog)"),
    )
)]
pub async fn list_agent_tools(State(state): State<ServerState>) -> HandlerResult<Value> {
    let registry_opt = state.agents.session_manager.get_tool_registry().await;

    let tools: Vec<Value> = match registry_opt {
        None => Vec::new(),
        Some(registry) => {
            let disabled_names = registry.disabled_names();
            registry
                .definitions()
                .into_iter()
                .map(|def| {
                    let source = if def.namespace.is_some() {
                        "extension"
                    } else {
                        "built-in"
                    };
                    json!({
                        "name": def.name,
                        "description": def.description,
                        "source": source,
                        "namespace": def.namespace,
                        "category": format!("{:?}", def.category),
                        "parameters": def.parameters,
                        "deprecated": def.deprecated,
                        "version": def.version,
                        "disabled": disabled_names.contains(&def.name),
                    })
                })
                .collect()
        }
    };

    let count = tools.len();
    ok(json!({
        "tools": tools,
        "count": count,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use neomind_ai_agent::model::{ToolPolicy, daily_brief_draft};

    #[test]
    fn user_message_bounds_content_and_tag() {
        assert!(
            validate_user_message(
                "Check pump-3 pressure before opening the valve",
                Some("hint")
            )
            .is_ok()
        );
        assert!(validate_user_message("无标签也可以", None).is_ok());
        assert!(validate_user_message(&"a".repeat(4_000), None).is_ok());

        assert!(validate_user_message("   ", None).is_err(), "blank note");
        assert!(
            validate_user_message(&"字".repeat(4_001), None).is_err(),
            "over the content cap (chars, not bytes)"
        );
        assert!(
            validate_user_message("ok", Some(&"t".repeat(33))).is_err(),
            "tag too long"
        );
        assert!(
            validate_user_message("ok", Some("sys\ntem")).is_err(),
            "control char in tag"
        );
    }

    #[test]
    fn daily_brief_plan_preview_has_zero_external_reads() {
        let draft = daily_brief_draft("weather_cn", "tariff_tou", "test-channel");
        let preview = preview_draft(draft).unwrap();
        assert_eq!(preview.effective_plan.external_read_counts.weather, 0);
        assert_eq!(preview.effective_plan.external_read_counts.tariff, 0);
        assert!(matches!(
            preview.effective_plan.tool_policy,
            ToolPolicy::Disabled
        ));
        assert_eq!(
            preview.effective_plan.timezone.as_deref(),
            Some("Asia/Shanghai")
        );
        let enc = serde_json::to_value(&preview).unwrap();
        assert_eq!(enc["dry_run"], false);
        assert!(
            enc["effective_plan"]["authorized_reads"]
                .as_array()
                .unwrap()
                .len()
                >= 2
        );
    }

    #[test]
    fn gated_delivery_predicate_ignores_english_words_containing_gated() {
        assert!(is_gated_delivery("shutoff:gated", "alert criteria not met"));
        assert!(is_gated_delivery(
            "on_alert:exec_1",
            "Alert criteria not met"
        ));
        assert!(is_gated_delivery(
            "on_complete:exec_1",
            "pending_confirmation"
        ));
        assert!(is_gated_delivery(
            "on_alert:exec_1",
            "insufficient evidence"
        ));
        assert!(is_gated_delivery(
            "shutoff:forbidden",
            "execution status Skipped forbids controlled actions"
        ));
        assert!(is_gated_delivery("shutoff:blocked", "depends_on not fresh"));

        // Real delivery failures containing words like "delegated" / "aggregated" must NOT match!
        assert!(!is_gated_delivery(
            "on_complete:exec_1",
            "upstream webhook delegated request failed: 502"
        ));
        assert!(!is_gated_delivery(
            "shutoff:device:valve-1",
            "aggregated gateway timeout"
        ));
    }

    #[test]
    fn detail_dto_excludes_gated_actions_and_deduplicates_recipient() {
        use neomind_storage::agent_store::{
            ActionDeliveryRecord, AgentExecutionRow, AgentExecutionStatus, DeliveryState,
        };
        let row = AgentExecutionRow {
            id: "exec_test".into(),
            agent_id: "ag_1".into(),
            config_version: 1,
            status: AgentExecutionStatus::Completed,
            started_at: 1_000,
            finished_at: 1_250,
            is_probe: false,
            dry_run: false,
            trigger_source: Some("schedule".into()),
            stale_config: None,
            evidence: json!({"items": [], "missing_keys": []}),
            deliveries: vec![
                ActionDeliveryRecord {
                    execution_id: "exec_test".into(),
                    destination: "device:valve-1".into(),
                    action_fingerprint: "shutoff:gated".into(),
                    depends_on: vec![],
                    idempotent: true,
                    state: DeliveryState::Rejected {
                        reason: "alert criteria not met".into(),
                    },
                },
                ActionDeliveryRecord {
                    execution_id: "exec_test".into(),
                    destination: "IM".into(),
                    action_fingerprint: "on_complete:exec_test".into(),
                    depends_on: vec![],
                    idempotent: true,
                    state: DeliveryState::Accepted,
                },
            ],
            tool_calls: vec![],
            brief_text: None,
            conclusion: Some("All nominal".into()),
            structured_result: None,
            error: None,
            alert_verdict: Some("criteria_not_met".into()),
        };

        let list_dto = dto_from_execution_row(row.clone(), None);
        assert_eq!(
            list_dto.actions_count, 0,
            "gated action must not inflate actions_count"
        );
        assert_eq!(list_dto.notifications_sent, 1);
        assert_eq!(list_dto.notifications_failed, 0);

        let detail = detail_dto_from_execution_row(row, None);
        let res = detail.result.expect("result present");
        assert_eq!(
            res.success_rate, 1.0,
            "gated action must not penalize success_rate"
        );
        assert_eq!(res.notifications_sent[0].channel, "IM");
        assert_eq!(res.notifications_sent[0].recipient, "");

        // Skipped run with `:forbidden` controlled action receipt must serialize skip_reason
        // on AgentExecutionDetailDto and keep success_rate = 1.0 / actions_count = 0.
        let skipped_row = AgentExecutionRow {
            id: "exec_skip".into(),
            agent_id: "ag_1".into(),
            config_version: 1,
            status: AgentExecutionStatus::Skipped,
            started_at: 2_000,
            finished_at: 2_010,
            is_probe: false,
            dry_run: false,
            trigger_source: Some("event".into()),
            stale_config: None,
            evidence: json!({"items": [], "missing_keys": [], "skip_reason": "no_usable_event_data"}),
            deliveries: vec![ActionDeliveryRecord {
                execution_id: "exec_skip".into(),
                destination: "device:valve-1".into(),
                action_fingerprint: "shutoff:forbidden".into(),
                depends_on: vec![],
                idempotent: true,
                state: DeliveryState::Rejected {
                    reason: "execution status Skipped forbids controlled actions".into(),
                },
            }],
            tool_calls: vec![],
            brief_text: None,
            conclusion: None,
            structured_result: None,
            error: None,
            alert_verdict: None,
        };
        let skip_list = dto_from_execution_row(skipped_row.clone(), None);
        assert_eq!(skip_list.actions_count, 0);
        let skip_detail = detail_dto_from_execution_row(skipped_row, None);
        assert_eq!(
            skip_detail.skip_reason.as_deref(),
            Some("no_usable_event_data")
        );
        assert_eq!(skip_detail.result.unwrap().success_rate, 1.0);
    }

    #[test]
    fn is_vision_field_name_matches_camera_metrics() {
        assert!(is_vision_field_name("image"));
        assert!(is_vision_field_name("Frame"));
        assert!(is_vision_field_name("gate_snapshot"));
        assert!(is_vision_field_name("front_camera_image"));
        assert!(!is_vision_field_name("temperature"));
        assert!(!is_vision_field_name("door_open"));
    }

    #[test]
    fn populate_missing_event_inputs_binds_concrete_sources_and_preserves_explicit() {
        use neomind_ai_agent::model::{
            InputContract, InputSourceRef, NotifyPolicy, OutputContract, PacingPolicy, ToolPolicy,
            TriggerSpec,
        };

        let mut draft = AgentSpecDraft {
            name: "cam-event".into(),
            description: None,
            user_prompt: "Inspect camera 9999".into(),
            trigger: TriggerSpec::Event {
                filter: json!({
                    "sources": [
                        {"type": "device", "id": "9999"},
                        {"type": "device", "id": "all"},
                        {"type": "device", "id": "sensor-1", "field": "temp"}
                    ]
                }),
            },
            pacing: PacingPolicy::default(),
            input: InputContract::default(),
            tool_policy: ToolPolicy::Disabled,
            output: OutputContract::default(),
            notify: NotifyPolicy::default(),
            controlled_actions: vec![],
            llm_backend_id: None,
            preset: None,
        };
        populate_missing_event_inputs(&mut draft);
        assert_eq!(draft.input.requirements.len(), 2);
        assert!(matches!(
            &draft.input.requirements[0].source,
            InputSourceRef::WholeDevice { device_id } if device_id == "9999"
        ));
        assert!(matches!(
            &draft.input.requirements[1].source,
            InputSourceRef::DeviceMetric { device_id, field } if device_id == "sensor-1" && field == "temp"
        ));

        // Explicit non-empty inputs must not be overwritten or appended to.
        let prev_len = draft.input.requirements.len();
        populate_missing_event_inputs(&mut draft);
        assert_eq!(draft.input.requirements.len(), prev_len);

        // Stringified JSON event filters also auto-derive inputs, and update
        // patches derive inputs when existing requirements are empty while
        // preserving non-empty existing bindings.
        let mut patch = AgentSpecPatch {
            trigger: Some(TriggerSpec::Event {
                filter: json!(r#"{"sources":[{"type":"device","id":"cam-99"}]}"#),
            }),
            ..Default::default()
        };
        populate_missing_event_inputs_for_patch(&mut patch, false);
        assert_eq!(patch.input.as_ref().map(|i| i.requirements.len()), Some(1));
        assert!(matches!(
            &patch.input.as_ref().unwrap().requirements[0].source,
            InputSourceRef::WholeDevice { device_id } if device_id == "cam-99"
        ));

        let mut keep_existing = AgentSpecPatch {
            trigger: Some(TriggerSpec::Event {
                filter: json!({"sources": [{"type": "device", "id": "cam-99"}]}),
            }),
            ..Default::default()
        };
        populate_missing_event_inputs_for_patch(&mut keep_existing, true);
        assert!(keep_existing.input.is_none());
    }
}

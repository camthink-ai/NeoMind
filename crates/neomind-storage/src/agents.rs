//! AI Agent storage for persistent autonomous agents.
//!
//! This module provides storage for AI Agents that:
//! - Execute periodically or based on events
//! - Maintain persistent memory across executions
//! - Record decision processes for verification
//! - Handle errors gracefully for long-running stability

use redb::{Database, ReadableTable, TableDefinition};
use serde::{Deserialize, Serialize};

use std::sync::Arc;

use crate::Error;

// Tables for agent storage
const AGENT_EXECUTIONS_TABLE: TableDefinition<&str, &[u8]> =
    TableDefinition::new("agent_executions");
#[cfg(test)]
const AGENT_MEMORY_TABLE: TableDefinition<&str, &[u8]> = TableDefinition::new("agent_memory");

/// Per-instance test hook state for deterministic RMW interleaving tests.
/// Cloned stores share the hook (same Arc); separate stores are isolated.
/// Only present in test builds; production builds compile it away.
#[cfg(test)]
pub type SharedTestHook = std::sync::Arc<std::sync::Mutex<TestHookState>>;

#[cfg(test)]
#[derive(PartialEq, Clone, Copy, Default)]
pub enum TestHookState {
    #[default]
    Disarmed,
    Armed,
    Paused,
}

/// AI Agent store for persisting autonomous agents.
pub struct AgentStore {
    /// Shared redb database backing the five-table agent layout.
    db: Arc<Database>,
    /// Per-instance deterministic-interleaving test hook (test builds only).
    /// Arc-cloned stores share the hook; separate stores are isolated.
    #[cfg(test)]
    pub(crate) test_hook: SharedTestHook,
}

impl AgentStore {
    /// Shared redb handle — used to open [`crate::agent_store::AgentRecordStore`]
    /// on the same `agents.redb` without a second file.
    pub fn db(&self) -> Arc<Database> {
        self.db.clone()
    }
}

/// An AI Agent definition.
///
/// Represents a user-created autonomous agent that monitors devices,
/// analyzes data, and takes actions based on natural language requirements.
/// The agent maintains a persistent conversation history across executions.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AiAgent {
    /// Unique agent ID
    pub id: String,
    /// Agent name
    pub name: String,
    /// User-provided description (optional)
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// User's natural language description of requirements
    pub user_prompt: String,
    /// Optional LLM backend ID for this agent (uses default if not specified)
    #[serde(skip_serializing_if = "Option::is_none")]
    pub llm_backend_id: Option<String>,
    /// AI-generated understanding of the requirements
    pub parsed_intent: Option<ParsedIntent>,
    /// Selected resources (devices, metrics, commands)
    pub resources: Vec<AgentResource>,
    /// Schedule configuration
    pub schedule: AgentSchedule,
    /// Agent status
    pub status: AgentStatus,
    /// Priority for execution (0-255, higher = more priority)
    #[serde(default = "default_priority")]
    pub priority: u8,
    /// Creation timestamp
    pub created_at: i64,
    /// Last update timestamp
    pub updated_at: i64,
    /// Last execution timestamp
    pub last_execution_at: Option<i64>,
    /// Execution statistics
    pub stats: AgentStats,
    /// Persistent memory across executions
    pub memory: AgentMemory,
    /// Conversation history — kept for backward compat deserialization, no longer written to.
    #[serde(default)]
    pub conversation_history: Vec<serde_json::Value>,
    /// User messages sent between executions
    #[serde(default)]
    pub user_messages: Vec<UserMessage>,
    /// Compressed summary of old conversation turns — kept for backward compat, no longer written to.
    #[serde(default)]
    pub conversation_summary: Option<String>,
    /// How many recent turns to include in LLM context
    #[serde(default = "default_context_window")]
    pub context_window_size: usize,
    /// DEPRECATED (dead field, 2026-08-26): written nowhere meaningful — the
    /// executor unconditionally uses tool-calling when the LLM supports it
    /// (`should_use_tools` ignores this flag), and it is absent from the API
    /// DTOs and UI. Kept ONLY for bincode compatibility with rows already in
    /// `agents.redb` (removing a mid-struct field desyncs every stored agent);
    /// physically remove alongside the next storage migration. Always false.
    #[serde(default)]
    pub enable_tool_chaining: bool,
    /// Maximum chain depth (prevents infinite loops)
    #[serde(default = "default_max_chain_depth")]
    pub max_chain_depth: usize,
    /// Tool configuration for function calling mode
    #[serde(default)]
    pub tool_config: Option<AgentToolConfig>,
    /// Execution mode: focused (single-pass with bound resources) or free (multi-round tool calling)
    #[serde(default)]
    pub execution_mode: ExecutionMode,
    /// Error message (if status is error)
    pub error_message: Option<String>,
    /// Custom system prompt override (replaces default IoT role prompt)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub system_prompt: Option<String>,
    /// Maximum number of automatic retries for transient execution failures (default: 0 = no retry)
    #[serde(default)]
    pub max_retries: u32,
    /// Current consecutive failure count (reset to 0 on success)
    #[serde(default)]
    pub consecutive_failures: u32,
    /// Structured-mode (L0) output contract: fields published as
    /// `ai:{agent_id}:{field}`. None for Focused/Free agents.
    /// Tail-appended with serde defaults — existing bincode rows decode
    /// unchanged (same pattern as `enable_tool_chaining`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_schema: Option<Vec<OperatorField>>,
    /// Structured-mode (L0) runtime tuning (debounce / budget / circuit
    /// breaker). None for Focused/Free agents.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub operator_config: Option<OperatorConfig>,
    /// Memory axis (2026-09-22): Tool = stateless per run, Assistant =
    /// carry the recent-execution narrative. None = mode-derived default
    /// (Structured→Tool, Free/Focused→Assistant). Tail-appended, serde
    /// defaulted — existing rows decode unchanged.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub memory_mode: Option<MemoryMode>,
    /// Explicit notification routing; None keeps legacy behavior
    /// (intent-keyword alerts) untouched.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notify: Option<AgentNotify>,
    /// Per-run LLM token budget (prompt + completion, summed across every
    /// LLM call of one execution). `None` = uncapped (historical default).
    /// When the budget is hit the tool loop stops with stop reason
    /// `token-budget` and Phase 2 synthesizes a conclusion from the results
    /// collected so far. Counts backend-reported usage only — backends that
    /// report no usage never trip it. The other guardrails count the wrong
    /// units for cost: rounds, seconds and calls-per-day all stay green
    /// while a cloud-backed event agent burns tokens every cooldown window.
    /// Tail-appended with serde defaults — existing rows decode unchanged.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_tokens_per_run: Option<u64>,
}

/// Tool configuration for AI Agent function calling mode.
#[derive(utoipa::ToSchema, Debug, Clone, Serialize, Deserialize)]
pub struct AgentToolConfig {
    /// Whether tool mode is enabled (default true). When false, the agent gets
    /// NO tools (forced to text-only responses).
    #[serde(default = "default_true")]
    pub enabled: bool,
    /// Allowed tool names (empty = all available tools)
    #[serde(default)]
    pub allowed_tools: Vec<String>,
}

/// Serde default helper: `true`. Used by `AgentToolConfig::enabled` so clients
/// can omit it (tools on by default) instead of getting a 400 "missing field".
fn default_true() -> bool {
    true
}

/// Default value for context window size.
fn default_context_window() -> usize {
    10
}

/// How many tool rounds a Focused agent may take in one run, when the caller
/// does not say. Public so the API layer defaults to the same number instead of
/// carrying its own copy — it used to be 3 there and 5 here, both calling
/// themselves "the default".
pub const DEFAULT_MAX_CHAIN_DEPTH: usize = 10;

fn default_max_chain_depth() -> usize {
    DEFAULT_MAX_CHAIN_DEPTH
}

/// Default value for agent priority.
fn default_priority() -> u8 {
    128 // Middle priority (0-255 range)
}

/// Parsed intent from user's natural language description.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ParsedIntent {
    /// Intent type
    pub intent_type: IntentType,
    /// Target metrics to monitor
    pub target_metrics: Vec<String>,
    /// Conditions to evaluate
    pub conditions: Vec<String>,
    /// Actions to take
    pub actions: Vec<String>,
    /// Confidence in parsing (0-1)
    pub confidence: f32,
}

/// Type of intent extracted from user prompt.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum IntentType {
    /// Monitor and alert on conditions
    Monitoring,
    /// Generate periodic reports
    ReportGeneration,
    /// Analyze data for anomalies
    AnomalyDetection,
    /// Execute control commands
    Control,
    /// Complex multi-step automation
    Automation,
}

/// A resource selected by the agent.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AgentResource {
    /// Resource type
    pub resource_type: ResourceType,
    /// Resource ID (device_id, metric_name, etc.)
    pub resource_id: String,
    /// Display name
    pub name: String,
    /// Additional configuration
    pub config: serde_json::Value,
}

/// Type of resource.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ResourceType {
    Device,
    Metric,
    Command,
    DataStream,
    ExtensionTool,
    ExtensionMetric,
}

/// Agent schedule configuration.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgentSchedule {
    /// Schedule type
    pub schedule_type: ScheduleType,
    /// Cron expression (for Cron type)
    pub cron_expression: Option<String>,
    /// Interval in seconds (for Interval type)
    pub interval_seconds: Option<u64>,
    /// Event filter (for Event type)
    pub event_filter: Option<String>,
    /// Timezone for schedule
    pub timezone: Option<String>,
}

/// One source inside a structured `EventFilter` (M2-1).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EventSource {
    /// Source kind as the trigger path names it: "device" | "extension" | ...
    #[serde(rename = "type")]
    pub source_type: String,
    /// Concrete source id, or "all" to match every source of this type.
    #[serde(default)]
    pub id: String,
    /// Metric/output field; None matches any field on the source.
    #[serde(default)]
    pub field: Option<String>,
}

/// Structured event filter (M2-1) — the polymorphic view over the stored
/// `event_filter` string. `any` fires on the first matching source (what the
/// legacy shape has always meant); `all` fires only once every listed source
/// has been seen inside `within_secs`.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct EventFilter {
    /// Fires when ANY of these sources reports. Aliased from the legacy
    /// `sources` key so saved agents keep matching exactly as before.
    #[serde(default, alias = "sources")]
    pub any: Vec<EventSource>,
    /// Fires only when ALL of these sources have reported.
    #[serde(default)]
    pub all: Vec<EventSource>,
    /// Aggregation window for `all`, in seconds. `None` = the default
    /// window (`DEFAULT_ALL_WINDOW_SECS`, currently 300s) — NOT "no
    /// window": a literal no-window `all` could only fire when every
    /// source arrived in the SAME event, which the event-by-event
    /// evaluation can never observe.
    #[serde(default)]
    pub within_secs: Option<u64>,
}

/// Aggregation state for one agent's `all` window (M2-1). Held in memory by
/// the trigger path, one entry per agent — never persisted.
#[derive(Debug, Clone, PartialEq)]
pub struct WindowState {
    /// When the window opened — the first source hit that started the clock.
    pub opened_at: i64,
    /// Indexes into `EventFilter::all` already seen inside the window.
    pub seen: Vec<usize>,
}

/// What one event does to an `all` window.
#[derive(Debug, Clone, PartialEq)]
pub enum WindowOutcome {
    /// Not a trigger yet; carry this state forward.
    Pending(Option<WindowState>),
    /// Every source matched inside the window — fire, and clear the window.
    Fire,
}

/// Default window for an `all` filter that omits `within_secs` — see
/// [`EventFilter::observe`]. Five minutes: long enough for multi-sensor
/// bursts to align, short enough not to bridge unrelated events.
const DEFAULT_ALL_WINDOW_SECS: u32 = 300;

impl EventFilter {
    /// Fold one event into the `all` window and decide whether it completes.
    pub fn observe(
        &self,
        state: Option<&WindowState>,
        source_type: &str,
        source_id: &str,
        field: &str,
        now: i64,
    ) -> WindowOutcome {
        // An `all` filter without an explicit window used to be a SILENT DEAD
        // TRIGGER: the None window carried no partial hits between events, so
        // the AND could only complete if a single event matched every spec —
        // in practice never. Default it to a short window so AND filters
        // compose without an explicit within_secs; `any`-only filters keep
        // the "same instant, same event" reading of None.
        let effective_window = if self.all.is_empty() {
            self.within_secs
        } else {
            Some(self.within_secs.unwrap_or(DEFAULT_ALL_WINDOW_SECS as u64))
        };

        let live = match effective_window {
            None => None,
            Some(window) => match state {
                // An expired window is dead. Reviving it would let a late
                // hit complete an AND whose sources never actually overlapped.
                Some(s) if now - s.opened_at > window as i64 => None,
                carried => carried,
            },
        };

        let mut seen = live.map(|s| s.seen.clone()).unwrap_or_default();
        let opened_at = live.map(|s| s.opened_at).unwrap_or(now);

        for (index, spec) in self.all.iter().enumerate() {
            if spec.matches_event(source_type, source_id, field) && !seen.contains(&index) {
                seen.push(index);
            }
        }

        if !self.all.is_empty() && seen.len() == self.all.len() {
            return WindowOutcome::Fire;
        }

        // Nothing to carry forward: either there is no window at all, or this
        // event matched none of the sources (a window only exists once
        // something has hit it — an empty one would be pruned state that
        // looks like an open window).
        if effective_window.is_none() || seen.is_empty() {
            return WindowOutcome::Pending(None);
        }

        WindowOutcome::Pending(Some(WindowState { opened_at, seen }))
    }
}

impl EventSource {
    /// Does this configured source match one concrete event?
    ///
    /// Semantics are the pre-M2 trigger path's, case for case — including the
    /// wildcard's early return, which the tests pin deliberately.
    pub fn matches_event(&self, source_type: &str, source_id: &str, field: &str) -> bool {
        if self.source_type != source_type {
            return false;
        }
        // "all" is the wildcard the editor offers for "any source of this
        // type". It answers before the field is consulted: the old path
        // returned here too, so a wildcard that also names a field still
        // matches every field.
        if self.id == "all" {
            return true;
        }
        // An empty id is ambiguous, not a wildcard.
        if self.id.is_empty() || self.id != source_id {
            return false;
        }
        // A configured field must match exactly; no field matches any.
        match self.field.as_deref() {
            Some(f) if !f.is_empty() => f == field,
            _ => true,
        }
    }
}

impl AgentSchedule {
    /// Parse the stored `event_filter` string into a structured filter.
    ///
    /// The column keeps its `Option<String>` type on purpose: it is the
    /// on-disk contract with every agent already in `agents.redb`.
    /// `None` means "no filter / unparseable" and callers then fall back to
    /// the resource bindings, exactly as before.
    pub fn parsed_event_filter(&self) -> Option<EventFilter> {
        let value: serde_json::Value = serde_json::from_str(self.event_filter.as_deref()?).ok()?;

        // A non-empty sources shape (the legacy `sources` key, or the new
        // `any`/`all` ones) wins outright — the trigger path has always
        // consulted `event_type` only when no sources are configured.
        let has_sources = ["any", "all", "sources"].iter().any(|key| {
            value
                .get(*key)
                .and_then(|v| v.as_array())
                .is_some_and(|sources| !sources.is_empty())
        });
        if has_sources {
            return serde_json::from_value(value).ok();
        }

        // The pre-`sources` shape names its source in `event_type`/`device_id`
        // instead of a sources array. Translate it rather than let it fall
        // through: a filter that parses into "no sources" is an agent that
        // silently never fires.
        let (source_type, id) = match value.get("event_type").and_then(|v| v.as_str()) {
            Some("device.metric") => ("device", value.get("device_id")),
            Some("extension.output") => ("extension", value.get("extension_id")),
            _ => return None,
        };
        let id = id.and_then(|v| v.as_str())?;

        Some(EventFilter {
            any: vec![EventSource {
                source_type: source_type.to_string(),
                id: id.to_string(),
                field: None,
            }],
            all: Vec::new(),
            within_secs: None,
        })
    }
}

/// Schedule type.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ScheduleType {
    /// Event-triggered execution
    Event,
    /// Cron-based schedule
    Cron,
    /// Fixed interval
    Interval,
    /// Manual-only task: never auto-scheduled by the scheduler; runs any
    /// number of times via manual invoke/execute (or delegation, e.g.
    /// chat's run_agent), and shows `AgentStatus::Completed` while idle
    /// after a successful run (Completed is a ready-state, not terminal —
    /// re-invoking always works). First-class form of what the frontend
    /// used to encode as the `interval_seconds: 0` hack.
    Manual,
}

/// Agent status.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AgentStatus {
    /// Agent is active and running
    Active,
    /// Paused by user
    Paused,
    /// Stopped
    Stopped,
    /// In error state
    Error,
    /// Executing
    Executing,
    /// A manual (`ScheduleType::Manual`) task finished its latest run. Not
    /// auto-scheduled; manual invoke always works and re-Completes.
    Completed,
}

/// Agent execution mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum ExecutionMode {
    /// Focused mode — user-defined scope, single-pass analysis with bound resources
    #[default]
    #[serde(rename = "focused", alias = "chat")]
    Focused,
    /// Free mode — LLM freely explores with full tool access, multi-round reasoning
    #[serde(rename = "free", alias = "react")]
    Free,
    /// Structured mode (L0 operator, 2026-09) — single constrained inference:
    /// no intent/situation preamble, no tool loop; input data sources in,
    /// schema-validated fields out, published as `ai:{agent_id}:{field}`.
    /// Appended LAST: bincode encodes variants by index, so Focused=0 / Free=1
    /// rows in agents.redb keep decoding unchanged.
    #[serde(rename = "structured")]
    Structured,
}

/// One output field of a Structured-mode agent's schema.
#[derive(utoipa::ToSchema, Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct OperatorField {
    /// Field name (becomes the metric name in `ai:{agent_id}:{name}`)
    pub name: String,
    /// Value type; `Enum` restricts the model to the listed values
    pub field_type: OperatorFieldType,
    /// Unit shown by dashboards (e.g. "℃", "件")
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unit: Option<String>,
    /// Field semantics, injected into the prompt so the model knows what to emit
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

/// Allowed value types for [`OperatorField`].
/// Appended LAST so existing rows in `agents.redb` decode unchanged.
#[derive(utoipa::ToSchema, Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "type", content = "values")]
pub enum OperatorFieldType {
    Number,
    Text,
    Boolean,
    Enum(Vec<String>),
    /// Ordered rubric levels (lowest first) for System One `score` fast-path.
    Score(Vec<String>),
    /// Constrained integer `[min, max]` (`step = 1`, `max - min <= 127` for System One `number`).
    BoundedInt([i64; 2]),
}

/// Runtime tuning for a Structured-mode agent (L0). All costs are bounded:
/// debounce caps frequency, budget caps daily volume, the failure threshold
/// trips the circuit breaker (agent degrades: keeps last values, marked stale).
#[derive(utoipa::ToSchema, Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct OperatorConfig {
    /// Inputs are merged: at most one inference per `debounce_secs` (default 30)
    #[serde(default = "default_operator_debounce")]
    pub debounce_secs: u32,
    /// Daily inference cap; None = uncapped (local models) — exceeded pauses
    /// the agent until the next day
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_calls_per_day: Option<u32>,
    /// Per-inference timeout (default 60s — L0 is a single call, not the
    /// 300s agent loop)
    #[serde(default = "default_operator_timeout")]
    pub timeout_secs: u32,
    /// Consecutive failures before the circuit breaker opens (default 3)
    #[serde(default = "default_operator_failure_threshold")]
    pub consecutive_failure_threshold: u8,
    /// Event-trigger cooldown: minimum seconds between two admitted
    /// event-triggered runs of this agent, measured from the previous
    /// admission. `None` = the platform default (60s); `Some(0)` = on-demand
    /// (an idle agent admits the next event immediately — the executor's
    /// one-run-at-a-time guard is the only backpressure). Applies to every
    /// execution mode; the re-entrancy guard still forbids overlap.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub event_cooldown_secs: Option<u32>,
}

impl OperatorConfig {
    /// The cooldown to enforce on the event-trigger path for this config.
    pub fn effective_event_cooldown_secs(&self) -> i64 {
        self.event_cooldown_secs
            .unwrap_or(DEFAULT_EVENT_COOLDOWN_SECS) as i64
    }
}

/// Event-trigger cooldown when `OperatorConfig::event_cooldown_secs` is
/// unset. Historical value: 60s kept agents to one run per minute even when
/// a run finished in seconds, so fast agents idled while data flowed past.
pub const DEFAULT_EVENT_COOLDOWN_SECS: u32 = 60;

/// Explicit notification routing (2026-09-23). Replaces the old
/// keyword-sniffing on decision text: the user picks the channels and when
/// to notify; the executor routes accordingly. Channels are names from the
/// messages domain (`listMessageChannels`).
#[derive(utoipa::ToSchema, Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum NotifyOn {
    /// Notify only when a run FAILS (the ops heartbeat — silence is health).
    #[default]
    Failure,
    /// Notify after every run (watch-style: each verdict is worth reading).
    Always,
    /// The operator decides per-run at the source: no routed notification is
    /// built, AND the legacy keyword path is suppressed too. That second half
    /// matters — otherwise "let the agent decide" still produced a keyword-
    /// sniffed alert, which is the very thing an agent that speaks for itself
    /// is replacing.
    ///
    /// The agent's own judgement reaches the operator through the tools it
    /// already has (`neomind message send`), so a run that finds something
    /// worth saying says it, and a run that does not stays quiet.
    ///
    /// Appended LAST: agents.redb holds JSON, so a row written before this
    /// variant existed simply never decodes to it.
    Judgment,
}

/// Per-agent notification routing.
#[derive(utoipa::ToSchema, Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct AgentNotify {
    /// Channel names to deliver to. Empty = config present but nowhere to
    /// send (valid; effectively muted).
    #[serde(default)]
    pub channels: Vec<String>,
    #[serde(default)]
    pub on: NotifyOn,
}

/// How much history an agent carries into each run (2026-09-22 review —
/// the memory axis made explicit, docs/designs/002 §3.5).
///
/// Scope of "stateless" (Tool): the JOURNAL NARRATIVE and knowledge-file
/// AUTO-INIT are skipped — nothing that describes *past runs* enters the
/// prompt. What still applies to a Tool agent: the user's standing
/// instructions (`user_messages`) and knowledge files it has explicitly
/// created via the memory tool (both are standards, not history — see
/// `build_history_context`). If the product ever wants Tool to mean
/// "fully blank slate", that is a change to `build_history_context`, not
/// to this enum.
#[derive(utoipa::ToSchema, Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum MemoryMode {
    /// Stateless tool:每次只看当前输入 + instructed standard. No journal
    /// narrative, no knowledge-file preload into the *prompt* — the agent
    /// behaves like a scanner. Journal still RECORDS (for humans + the
    /// detail page); corrections still apply (they encode the user's
    /// standards, not past events). Cheapest, most predictable.
    #[default]
    Tool,
    /// Assistant with history: 每次运行带上最近执行的结果叙事（journal
    /// timeline），能说"比上次更差"这类判断。排查/汇总/自由发挥必须有它。
    Assistant,
}

impl MemoryMode {
    /// What an agent runs in when it carries no explicit override: a scanner
    /// (structured) has nothing to learn from past runs, so carrying their
    /// narrative is pure cost; everything that reasons across turns does.
    pub fn derived_for(execution_mode: ExecutionMode) -> Self {
        match execution_mode {
            ExecutionMode::Structured => MemoryMode::Tool,
            ExecutionMode::Focused | ExecutionMode::Free => MemoryMode::Assistant,
        }
    }
}

impl AiAgent {
    /// Resolve the memory axis for this agent — an explicit choice wins,
    /// otherwise it follows the execution mode.
    pub fn effective_memory_mode(&self) -> MemoryMode {
        self.memory_mode
            .unwrap_or_else(|| MemoryMode::derived_for(self.execution_mode))
    }
}

fn default_operator_debounce() -> u32 {
    30
}
fn default_operator_timeout() -> u32 {
    60
}
fn default_operator_failure_threshold() -> u8 {
    3
}

/// Agent execution statistics.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct AgentStats {
    /// Total executions
    pub total_executions: u64,
    /// Successful executions
    pub successful_executions: u64,
    /// Failed executions
    pub failed_executions: u64,
    /// Average execution duration in milliseconds
    pub avg_duration_ms: u64,
    /// Last execution duration in milliseconds
    pub last_duration_ms: Option<u64>,
}

/// Agent memory: execution journal + knowledge file index.
///
/// Keeps it simple — journal stores recent execution outcomes,
/// knowledge_files tracks markdown files the agent creates via the memory tool.
/// Old fields (short_term, long_term, baselines, task_profile) are accepted
/// via `#[serde(default)]` for backward compat and silently ignored.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgentMemory {
    /// Execution journal — recent execution records
    #[serde(default)]
    pub journal: ExecutionJournal,
    /// Knowledge files created by the agent via memory tool
    #[serde(default)]
    pub knowledge_files: Vec<KnowledgeFileRef>,
    /// Last memory update
    #[serde(default = "default_timestamp")]
    pub updated_at: i64,
}

/// A single execution record in the journal.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExecutionRecord {
    pub timestamp: i64,
    pub execution_id: String,
    /// Brief outcome description (≤300 chars)
    pub outcome: String,
    /// Actions taken (≤150 chars), e.g. "sent alert" / "no action"
    pub action_taken: String,
    pub success: bool,
    /// Why the run ended — `StopReason::label()` from the tool loop
    /// (e.g. "max-rounds", "stuck", "natural-completion"). Empty for legacy
    /// records or paths without a tool loop. Lets the agent learn stop reasons
    /// across executions.
    #[serde(default)]
    pub stop_reason: String,
}

/// Execution journal — FIFO ring buffer of recent execution records.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExecutionJournal {
    pub records: Vec<ExecutionRecord>,
    #[serde(default = "default_journal_limit")]
    pub max_records: usize,
}

impl Default for ExecutionJournal {
    fn default() -> Self {
        Self {
            records: Vec::new(),
            max_records: default_journal_limit(),
        }
    }
}

/// Reference to a knowledge file created by the agent.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct KnowledgeFileRef {
    /// File name (without path), e.g. "device-patterns"
    pub name: String,
    /// Brief description (≤100 chars), written by LLM at creation time
    pub description: String,
    pub created_at: i64,
    pub updated_at: i64,
}

fn default_timestamp() -> i64 {
    chrono::Utc::now().timestamp()
}

fn default_journal_limit() -> usize {
    // 20 (was 10): failed runs are the key learning signal, and a FIFO of 10
    // meant an old failure was evicted before a run that could have learned
    // from it. Bigger window = more history for the failure-prioritized
    // injection (context.rs).
    20
}

impl Default for AgentMemory {
    fn default() -> Self {
        Self {
            journal: ExecutionJournal::default(),
            knowledge_files: Vec::new(),
            updated_at: default_timestamp(),
        }
    }
}

/// User message sent to an agent between executions.
///
/// Users can send messages to agents during the gap between executions
/// to provide additional context, corrections, or updates.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UserMessage {
    /// Unique message ID
    pub id: String,
    /// Timestamp when the message was sent
    pub timestamp: i64,
    /// The message content from the user
    pub content: String,
    /// Optional message type/tag for categorization
    pub message_type: Option<String>,
}

/// Lightweight input summary for an execution: counts and a field name,
/// never values or image bytes.
///
/// Stored on [`AgentExecutionRecord`] — NOT on the journal's
/// [`ExecutionRecord`] — so nothing here is fed back into later prompts.
/// T4 2026-11-24: eleven camera runs were recorded as successful although
/// the model had never received the picture, and nothing in their records
/// showed it.
#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq, Eq)]
pub struct ExecutionInputSummary {
    /// Observation rows the run was given: the metrics and images the world
    /// reported — not the collector's placeholders, the agent's memory, or
    /// device metadata.
    pub metrics_collected: usize,
    /// Whether an image was read and attached to the run.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image_extracted: Option<bool>,
    /// The metric that carried the image, when one did.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image_source_field: Option<String>,
    /// How images reached the model: `inline_multimodal` or `vision_tool`
    /// for a run that took the tool path (`none` there without images).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vision_path: Option<String>,
    /// Why the run was skipped for lack of input — `event_image_unreadable`,
    /// `report_image_unreadable` or `no_usable_event_data`. The sentence is
    /// in the record's summary.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skip_reason: Option<String>,
}

/// Agent execution record with full decision process.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgentExecutionRecord {
    /// Unique execution ID
    pub id: String,
    /// Agent ID
    pub agent_id: String,
    /// Execution timestamp
    pub timestamp: i64,
    /// Trigger type (schedule, event, manual)
    pub trigger_type: String,
    /// Execution status
    pub status: ExecutionStatus,
    /// AI decision process with reasoning steps
    pub decision_process: DecisionProcess,
    /// Execution result
    pub result: Option<ExecutionResult>,
    /// Duration in milliseconds
    pub duration_ms: u64,
    /// Error message if failed
    pub error: Option<String>,
    /// What the run was given — see [`ExecutionInputSummary`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input_summary: Option<ExecutionInputSummary>,
}

/// Execution status.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ExecutionStatus {
    /// Running
    Running,
    /// Completed successfully
    Completed,
    /// Failed
    Failed,
    /// Partially completed
    Partial,
}

/// AI decision process with full reasoning trace.
///
/// This provides transparency into how the AI made its decisions,
/// enabling verification and debugging of agent behavior.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DecisionProcess {
    /// Initial understanding of the situation
    pub situation_analysis: String,
    /// Data collected for decision making
    pub data_collected: Vec<DataCollected>,
    /// Step-by-step reasoning
    pub reasoning_steps: Vec<ReasoningStep>,
    /// Decisions made
    pub decisions: Vec<Decision>,
    /// Final conclusion
    pub conclusion: String,
    /// Confidence level (0-1), as the model reported it. `None` when it did
    /// not report one — a missing claim rather than an invented default, since
    /// 002 §4.2 gates behaviour on this number. `default` keeps the records
    /// written before the field existed readable.
    #[serde(default)]
    pub confidence: Option<f32>,
    /// Why the tool loop ended (StopReason label); threaded to the journal so
    /// the agent can learn from prior stop reasons. Empty when no loop ran.
    #[serde(default)]
    pub stop_reason: String,
    /// LLM tokens consumed by this run (prompt + completion, summed across
    /// calls) when the backend reported usage. `0` means unreported, not
    /// "free" — read alongside the agent's `max_tokens_per_run` for budget
    /// auditing.
    #[serde(default)]
    pub tokens_used: u64,
}

/// Data collected for decision making.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DataCollected {
    /// Data source
    pub source: String,
    /// Data type
    pub data_type: String,
    /// Collected values
    pub values: serde_json::Value,
    /// Timestamp
    pub timestamp: i64,
}

/// A single reasoning step in the decision process.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReasoningStep {
    /// Step number
    pub step_number: u32,
    /// Step description
    pub description: String,
    /// Step type (analysis, comparison, inference, etc.)
    pub step_type: String,
    /// Input data for this step
    pub input: Option<String>,
    /// Output of this step
    pub output: String,
    /// Confidence in this step (0-1). `None` where nothing actually produced
    /// one — the same rule as [`DecisionProcess::confidence`].
    #[serde(default)]
    pub confidence: Option<f32>,
}

/// A decision made during execution.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Decision {
    /// Decision type
    pub decision_type: String,
    /// Decision description
    pub description: String,
    /// Chosen action
    pub action: String,
    /// Rationale
    pub rationale: String,
    /// Expected outcome
    pub expected_outcome: String,
}

/// Execution result with actions taken.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExecutionResult {
    /// Actions executed
    pub actions_executed: Vec<ActionExecuted>,
    /// Generated report (if any)
    pub report: Option<GeneratedReport>,
    /// Notifications sent
    pub notifications_sent: Vec<NotificationSent>,
    /// Summary of execution
    pub summary: String,
    /// Success rate (0-1)
    pub success_rate: f32,
}

/// An action that was executed.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ActionExecuted {
    /// Action type
    pub action_type: String,
    /// Action description
    pub description: String,
    /// Target of the action
    pub target: String,
    /// Parameters
    pub parameters: serde_json::Value,
    /// Success status
    pub success: bool,
    /// Result or error
    pub result: Option<String>,
}

/// A generated report.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GeneratedReport {
    /// Report type
    pub report_type: String,
    /// Report content (markdown)
    pub content: String,
    /// Data included
    pub data_summary: Vec<DataSummary>,
    /// Generated at timestamp
    pub generated_at: i64,
}

/// Summary of data included in report.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DataSummary {
    /// Data source
    pub source: String,
    /// Metric name
    pub metric: String,
    /// Data points count
    pub count: usize,
    /// Statistical summary
    pub statistics: serde_json::Value,
}

/// A notification that was sent.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NotificationSent {
    /// Notification channel
    pub channel: String,
    /// Recipient
    pub recipient: String,
    /// Message
    pub message: String,
    /// Sent timestamp
    pub sent_at: i64,
    /// Success status
    pub success: bool,
}

/// Query filter for agents.
#[derive(Debug, Clone, Default)]
pub struct AgentFilter {
    /// Filter by status
    pub status: Option<AgentStatus>,
    /// Filter by schedule type
    pub schedule_type: Option<ScheduleType>,
    /// Filter by creation time range (start)
    pub start_time: Option<i64>,
    /// Filter by creation time range (end)
    pub end_time: Option<i64>,
    /// Maximum number of results
    pub limit: Option<usize>,
    /// Offset for pagination
    pub offset: Option<usize>,
}

/// Query filter for execution records.
#[derive(Debug, Clone, Default)]
pub struct ExecutionFilter {
    /// Filter by agent ID
    pub agent_id: Option<String>,
    /// Filter by execution status
    pub status: Option<ExecutionStatus>,
    /// Filter by start time
    pub start_time: Option<i64>,
    /// Filter by end time
    pub end_time: Option<i64>,
    /// Maximum number of results
    pub limit: Option<usize>,
    /// Offset for pagination
    pub offset: Option<usize>,
}

impl AgentStore {
    /// Open or create an agent store at the given path.
    pub fn open<P: AsRef<std::path::Path>>(path: P) -> Result<Arc<Self>, Error> {
        Self::from_db(Database::create(path)?)
    }

    /// An in-memory agent store.
    ///
    /// Genuinely in memory. It used to create a real redb file in the temp
    /// directory and never remove it, so every call — and the test suite makes
    /// thousands — left ~1.5 MB behind for good.
    pub fn memory() -> Result<Arc<Self>, Error> {
        Self::from_db(
            Database::builder()
                .create_with_backend(redb::backends::InMemoryBackend::new())
                .map_err(|e| Error::Storage(e.to_string()))?,
        )
    }

    fn from_db(db: Database) -> Result<Arc<Self>, Error> {
        // Read-only rollback guard BEFORE mutating any tables so newer databases
        // are rejected untouched without stamping prematurely.
        if let Some(stored) = crate::schema::read_version(&db)
            .map_err(|e| Error::Storage(format!("schema version: {e}")))?
            && stored > crate::schema::AGENTS_SCHEMA_VERSION
        {
            return Err(Error::Storage(format!(
                "schema version: database schema version {stored} is NEWER than this build supports ({}). \
                     The data was written by a newer NeoMind — upgrade the server instead of rolling back \
                     (opening it now would silently destroy newer-format rows on the next save).",
                crate::schema::AGENTS_SCHEMA_VERSION
            )));
        }

        // Automatically migrate any residual legacy `agents` table into the
        // five-table layout and delete the legacy table in the same write txn.
        if crate::agent_store::has_legacy_agents_table(&db).unwrap_or(false) {
            crate::agent_migration::migrate_legacy_agents_table(&db)
                .map_err(|e| Error::Storage(format!("legacy agents migration: {e}")))?;
        }
        // Stamp v2 only AFTER migration succeeds.
        crate::schema::check_or_stamp_version(&db, crate::schema::AGENTS_SCHEMA_VERSION)
            .map_err(|e| Error::Storage(format!("schema version: {e}")))?;
        let db = Arc::new(db);
        crate::agent_store::ensure_agent_tables(&db)?;
        crate::agent_store::migrate_legacy_builtin_backend_ids(&db)?;

        Ok(Arc::new(Self {
            db,
            #[cfg(test)]
            test_hook: std::sync::Arc::new(std::sync::Mutex::new(
                crate::agents::TestHookState::Disarmed,
            )),
        }))
    }

    /// Test-only: park this call while it holds the write transaction,
    /// enabling deterministic interleaving tests. No-op in production.
    #[cfg(test)]
    fn test_hook_point(&self) {
        let mut guard = self.test_hook.lock().unwrap();
        if *guard == crate::agents::TestHookState::Armed {
            *guard = crate::agents::TestHookState::Paused;
            // Wake any waiter that's looking for Paused.
            // We use a spin-wait here (test-only, bounded by release()).
            while *guard == crate::agents::TestHookState::Paused {
                drop(guard);
                std::thread::yield_now();
                guard = self.test_hook.lock().unwrap();
            }
        }
        *guard = crate::agents::TestHookState::Disarmed;
    }

    /// Update agent status.
    pub async fn update_agent_status(
        &self,
        id: &str,
        status: AgentStatus,
        error_message: Option<String>,
    ) -> Result<(), Error> {
        let store = crate::agent_store::AgentRecordStore::from_arc(self.db.clone())?;
        let now = chrono::Utc::now().timestamp();
        #[cfg(test)]
        self.test_hook_point();
        store.apply_runtime_status(id, status, error_message, now)?;
        Ok(())
    }

    /// Update agent consecutive failure count.
    pub async fn update_agent_consecutive_failures(
        &self,
        id: &str,
        consecutive_failures: u32,
    ) -> Result<(), Error> {
        let store = crate::agent_store::AgentRecordStore::from_arc(self.db.clone())?;
        if let Some(mut rt) = store.get_runtime(id)? {
            rt.stats.consecutive_failures = consecutive_failures;
            rt.updated_at = chrono::Utc::now().timestamp();
            store.set_runtime(&rt)?;
        }
        Ok(())
    }

    /// Update agent memory after execution.
    pub async fn update_agent_memory(&self, id: &str, memory: AgentMemory) -> Result<(), Error> {
        let store = crate::agent_store::AgentRecordStore::from_arc(self.db.clone())?;
        // Single write transaction checking spec existence + writing memory
        // so a concurrent delete cannot leave an orphan memory row.
        #[cfg(test)]
        store.apply_memory_with_hook(id, &memory, || self.test_hook_point())?;
        #[cfg(not(test))]
        store.apply_memory_if_exists(id, &memory)?;
        Ok(())
    }

    /// Update agent stats after execution.
    pub async fn update_agent_stats(
        &self,
        id: &str,
        success: bool,
        duration_ms: u64,
    ) -> Result<(), Error> {
        let store = crate::agent_store::AgentRecordStore::from_arc(self.db.clone())?;
        let now = chrono::Utc::now().timestamp();
        #[cfg(test)]
        self.test_hook_point();
        // Single-write conditional field update — never rewrites status,
        // so a concurrent pause cannot be revived by a stale stats settle.
        store.apply_runtime_stats_tick(id, success, duration_ms, now)?;
        Ok(())
    }

    /// Delete an agent by ID.
    pub async fn delete_agent(&self, id: &str) -> Result<(), Error> {
        let store = crate::agent_store::AgentRecordStore::from_arc(self.db.clone())?;
        let _ = store.delete_agent_rows(id)?;
        Ok(())
    }

    /// Save an execution record.
    pub async fn save_execution(&self, execution: &AgentExecutionRecord) -> Result<(), Error> {
        let write_txn = self.db.begin_write()?;
        #[cfg(test)]
        self.test_hook_point();
        {
            let mut table = write_txn.open_table(AGENT_EXECUTIONS_TABLE)?;

            let value =
                serde_json::to_vec(execution).map_err(|e| Error::Serialization(e.to_string()))?;

            table.insert(execution.id.as_str(), value.as_slice())?;
        }
        write_txn.commit()?;
        Ok(())
    }

    /// Get an execution record by ID.
    pub async fn get_execution(&self, id: &str) -> Result<Option<AgentExecutionRecord>, Error> {
        let read_txn = self.db.begin_read()?;
        let table = match read_txn.open_table(AGENT_EXECUTIONS_TABLE) {
            Ok(t) => t,
            Err(redb::TableError::TableDoesNotExist(_)) => return Ok(None),
            Err(e) => return Err(e.into()),
        };

        match table.get(id)? {
            Some(bytes) => {
                let execution: AgentExecutionRecord = serde_json::from_slice(bytes.value())
                    .map_err(|e| Error::Serialization(e.to_string()))?;
                Ok(Some(execution))
            }
            None => Ok(None),
        }
    }

    /// Get the most recent execution record for an agent.
    pub async fn get_latest_execution(
        &self,
        agent_id: &str,
    ) -> Result<Option<AgentExecutionRecord>, Error> {
        let filter = ExecutionFilter {
            agent_id: Some(agent_id.to_string()),
            ..Default::default()
        };
        let mut executions = self.query_executions(filter).await?;
        // Sort by timestamp descending and return the first
        executions.sort_by_key(|e| std::cmp::Reverse(e.timestamp));
        Ok(executions.into_iter().next())
    }

    /// Query execution records with filters.
    pub async fn query_executions(
        &self,
        filter: ExecutionFilter,
    ) -> Result<Vec<AgentExecutionRecord>, Error> {
        let read_txn = self.db.begin_read()?;
        let table = match read_txn.open_table(AGENT_EXECUTIONS_TABLE) {
            Ok(t) => t,
            Err(redb::TableError::TableDoesNotExist(_)) => return Ok(Vec::new()),
            Err(e) => return Err(e.into()),
        };

        let mut executions = Vec::new();

        for item in table.iter()? {
            let (_id, bytes) = item?;
            let execution: AgentExecutionRecord = match serde_json::from_slice(bytes.value()) {
                Ok(v) => v,
                Err(e) => {
                    tracing::warn!("Skipping corrupted execution record {}: {}", _id.value(), e);
                    continue;
                }
            };

            if self.matches_execution_filter(&execution, &filter) {
                executions.push(execution);
            }
        }

        // Sort by timestamp descending
        executions.sort_by_key(|e| std::cmp::Reverse(e.timestamp));

        // Apply pagination
        if let Some(offset) = filter.offset {
            if offset < executions.len() {
                executions = executions.into_iter().skip(offset).collect();
            } else {
                executions.clear();
            }
        }

        if let Some(limit) = filter.limit {
            executions.truncate(limit);
        }

        Ok(executions)
    }

    /// Get recent executions for an agent.
    pub async fn get_agent_executions(
        &self,
        agent_id: &str,
        limit: usize,
    ) -> Result<Vec<AgentExecutionRecord>, Error> {
        self.query_executions(ExecutionFilter {
            agent_id: Some(agent_id.to_string()),
            limit: Some(limit),
            ..Default::default()
        })
        .await
    }

    /// Delete old execution records (handles both V2 `AgentExecutionRow` and legacy V1 `AgentExecutionRecord`).
    pub async fn cleanup_executions(&self, older_than: i64) -> Result<usize, Error> {
        let (older_than_secs, older_than_ms) = if older_than >= 1_000_000_000_000 {
            (older_than / 1000, older_than)
        } else {
            (older_than, older_than.saturating_mul(1000))
        };

        let read_txn = self.db.begin_read()?;
        let table = match read_txn.open_table(AGENT_EXECUTIONS_TABLE) {
            Ok(t) => t,
            Err(redb::TableError::TableDoesNotExist(_)) => return Ok(0),
            Err(e) => return Err(e.into()),
        };

        let mut to_remove: Vec<String> = Vec::new();
        for item in table.iter()? {
            let (id, bytes) = item?;
            // Try V2 `AgentExecutionRow` first (timestamps in milliseconds).
            if let Ok(row) =
                serde_json::from_slice::<crate::agent_store::AgentExecutionRow>(bytes.value())
            {
                let finished_ms = if row.finished_at > 0 && row.finished_at < 1_000_000_000_000 {
                    row.finished_at.saturating_mul(1000)
                } else {
                    row.finished_at
                };
                if finished_ms > 0 && finished_ms < older_than_ms {
                    to_remove.push(id.value().to_string());
                }
                continue;
            }
            // Fallback: legacy V1 `AgentExecutionRecord` (timestamp in seconds).
            if let Ok(execution) = serde_json::from_slice::<AgentExecutionRecord>(bytes.value()) {
                if execution.timestamp > 0 && execution.timestamp < older_than_secs {
                    to_remove.push(id.value().to_string());
                }
                continue;
            }
            // Never blindly delete unrecognized records — preserve data and log.
            tracing::warn!(
                execution_id = %id.value(),
                "Skipping unrecognized execution record during periodic cleanup"
            );
        }
        drop(table);
        drop(read_txn);

        if to_remove.is_empty() {
            return Ok(0);
        }

        let write_txn = self.db.begin_write()?;
        #[cfg(test)]
        self.test_hook_point();
        {
            let mut table = write_txn.open_table(AGENT_EXECUTIONS_TABLE)?;
            for key in &to_remove {
                table.remove(key.as_str())?;
            }
        }
        write_txn.commit()?;

        Ok(to_remove.len())
    }

    /// Check if an execution matches the given filter.
    fn matches_execution_filter(
        &self,
        execution: &AgentExecutionRecord,
        filter: &ExecutionFilter,
    ) -> bool {
        if let Some(agent_id) = &filter.agent_id
            && &execution.agent_id != agent_id
        {
            return false;
        }

        if let Some(status) = filter.status
            && execution.status != status
        {
            return false;
        }

        if let Some(start_time) = filter.start_time
            && execution.timestamp < start_time
        {
            return false;
        }

        if let Some(end_time) = filter.end_time
            && execution.timestamp > end_time
        {
            return false;
        }

        true
    }

    // ========== User Message Methods ==========

    /// Maximum number of user messages to keep.
    const MAX_USER_MESSAGES: usize = 50;

    /// Add a user message to an agent.
    pub async fn add_user_message(
        &self,
        agent_id: &str,
        content: String,
        message_type: Option<String>,
    ) -> Result<UserMessage, Error> {
        let store = crate::agent_store::AgentRecordStore::from_arc(self.db.clone())?;
        store.add_user_message(agent_id, content, message_type, Self::MAX_USER_MESSAGES)
    }

    /// Get user messages for an agent.
    pub async fn get_user_messages(
        &self,
        agent_id: &str,
        limit: Option<usize>,
    ) -> Result<Vec<UserMessage>, Error> {
        let store = crate::agent_store::AgentRecordStore::from_arc(self.db.clone())?;
        store.get_user_messages_checked(agent_id, limit)
    }

    /// Delete a specific user message.
    pub async fn delete_user_message(
        &self,
        agent_id: &str,
        message_id: &str,
    ) -> Result<bool, Error> {
        let store = crate::agent_store::AgentRecordStore::from_arc(self.db.clone())?;
        store.delete_user_message(agent_id, message_id)
    }

    /// Clear all user messages for an agent.
    pub async fn clear_user_messages(&self, agent_id: &str) -> Result<usize, Error> {
        let store = crate::agent_store::AgentRecordStore::from_arc(self.db.clone())?;
        store.clear_user_messages(agent_id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent_store::{
        AgentRecordStore, AgentRuntimeRecord, AgentRuntimeStats, AgentSpecRecord, InputContract,
        NotifyPolicy, OutputContract, PacingPolicy, ToolPolicy, TriggerSpec,
    };

    fn test_store() -> Arc<AgentStore> {
        AgentStore::memory().unwrap()
    }

    fn record_store(store: &AgentStore) -> Arc<AgentRecordStore> {
        AgentRecordStore::from_arc(store.db()).unwrap()
    }

    fn seed_agent(store: &AgentStore, id: &str, name: &str) {
        let rs = record_store(store);
        let now = chrono::Utc::now().timestamp();
        let spec = AgentSpecRecord {
            id: id.to_string(),
            name: name.to_string(),
            description: None,
            user_prompt: "check".to_string(),
            llm_backend_id: None,
            preset: None,
            trigger: TriggerSpec::Interval { every_secs: 300 },
            pacing: PacingPolicy::default(),
            input: InputContract::default(),
            tool_policy: ToolPolicy::Disabled,
            output: OutputContract::default(),
            notify: NotifyPolicy::default(),
            controlled_actions: vec![],
            config_version: 1,
            created_at: now,
            updated_at: now,
        };
        let rt = AgentRuntimeRecord {
            agent_id: id.to_string(),
            status: AgentStatus::Active,
            stats: AgentRuntimeStats::default(),
            error_message: None,
            next_probe_at: None,
            updated_at: now,
        };
        rs.save_spec(&spec).unwrap();
        rs.set_runtime(&rt).unwrap();
        rs.save_memory(id, &AgentMemory::default()).unwrap();
    }

    /// Minimal agent for the memory-mode derivation tests.
    fn memory_mode_fixture(
        execution_mode: ExecutionMode,
        memory_mode: Option<MemoryMode>,
    ) -> AiAgent {
        AiAgent {
            id: "agent-m".to_string(),
            name: "fixture".to_string(),
            description: None,
            user_prompt: "p".to_string(),
            llm_backend_id: None,
            parsed_intent: None,
            resources: vec![],
            schedule: AgentSchedule {
                schedule_type: ScheduleType::Interval,
                cron_expression: None,
                interval_seconds: Some(300),
                event_filter: None,
                timezone: None,
            },
            status: AgentStatus::Active,
            priority: 128,
            created_at: 0,
            updated_at: 0,
            last_execution_at: None,
            stats: AgentStats::default(),
            memory: AgentMemory::default(),
            conversation_history: vec![],
            user_messages: vec![],
            conversation_summary: None,
            context_window_size: 10,
            enable_tool_chaining: false,
            max_chain_depth: 3,
            tool_config: None,
            execution_mode,
            error_message: None,
            system_prompt: None,
            max_retries: 0,
            consecutive_failures: 0,
            output_schema: None,
            operator_config: None,
            memory_mode,
            notify: None,
            max_tokens_per_run: None,
        }
    }

    #[test]
    fn effective_memory_mode_derives_tool_for_structured_agents() {
        let agent = memory_mode_fixture(ExecutionMode::Structured, None);
        assert_eq!(agent.effective_memory_mode(), MemoryMode::Tool);
    }

    #[test]
    fn effective_memory_mode_derives_assistant_for_the_rest() {
        for mode in [ExecutionMode::Focused, ExecutionMode::Free] {
            let agent = memory_mode_fixture(mode, None);
            assert_eq!(
                agent.effective_memory_mode(),
                MemoryMode::Assistant,
                "mode {mode:?} should carry history by default"
            );
        }
    }

    #[test]
    fn effective_memory_mode_honours_an_explicit_override() {
        let pinned_stateless = memory_mode_fixture(ExecutionMode::Free, Some(MemoryMode::Tool));
        assert_eq!(pinned_stateless.effective_memory_mode(), MemoryMode::Tool);

        let pinned_history =
            memory_mode_fixture(ExecutionMode::Structured, Some(MemoryMode::Assistant));
        assert_eq!(
            pinned_history.effective_memory_mode(),
            MemoryMode::Assistant
        );
    }

    #[test]
    fn boot_auto_migrates_and_deletes_legacy_agents_table() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("legacy_agents.redb");
        {
            let db = Database::create(&path).unwrap();
            let write = db.begin_write().unwrap();
            {
                let mut table = write
                    .open_table(crate::agent_store::LEGACY_AGENTS_TABLE)
                    .unwrap();
                let mut legacy = memory_mode_fixture(ExecutionMode::Focused, None);
                legacy.id = "legacy-1".into();
                legacy.name = "Legacy Monitor".into();
                let bytes = serde_json::to_vec(&legacy).unwrap();
                table.insert("legacy-1", bytes.as_slice()).unwrap();
            }
            write.commit().unwrap();
        }

        let store = AgentStore::open(&path).unwrap();
        assert!(
            !crate::agent_store::has_legacy_agents_table(&store.db()).unwrap(),
            "legacy agents table must be deleted on startup"
        );
        let rs = record_store(&store);
        let spec = rs
            .get_spec("legacy-1")
            .unwrap()
            .expect("migrated spec must exist");
        assert_eq!(spec.name, "Legacy Monitor");
        let rt = rs
            .get_runtime("legacy-1")
            .unwrap()
            .expect("migrated runtime must exist");
        assert_eq!(rt.status, AgentStatus::Active);
    }

    #[tokio::test]
    async fn test_update_agent_status() {
        let store = test_store();
        seed_agent(&store, "agent-1", "Test Agent");
        store
            .update_agent_status("agent-1", AgentStatus::Paused, None)
            .await
            .unwrap();

        let rt = record_store(&store)
            .get_runtime("agent-1")
            .unwrap()
            .unwrap();
        assert_eq!(rt.status, AgentStatus::Paused);
    }

    #[tokio::test]
    async fn test_save_and_get_execution() {
        let store = test_store();

        let execution = AgentExecutionRecord {
            id: "exec-1".to_string(),
            agent_id: "agent-1".to_string(),
            timestamp: chrono::Utc::now().timestamp(),
            trigger_type: "schedule".to_string(),
            status: ExecutionStatus::Completed,
            decision_process: DecisionProcess {
                situation_analysis: "Temperature is normal".to_string(),
                data_collected: vec![],
                reasoning_steps: vec![],
                decisions: vec![],
                conclusion: "No action needed".to_string(),
                confidence: Some(0.95),
                stop_reason: String::new(),
                tokens_used: 0,
            },
            result: None,
            duration_ms: 150,
            error: None,
            input_summary: None,
        };

        store.save_execution(&execution).await.unwrap();
        let retrieved = store.get_execution("exec-1").await.unwrap().unwrap();
        assert_eq!(retrieved.id, "exec-1");
        assert_eq!(retrieved.agent_id, "agent-1");
    }

    #[tokio::test]
    async fn test_agent_memory_persistence() {
        let store = test_store();
        seed_agent(&store, "agent-1", "Learning Agent");

        let mut memory = AgentMemory::default();
        memory.journal.records.push(ExecutionRecord {
            timestamp: 1000,
            execution_id: "exec-1".into(),
            outcome: "Temperature normal".into(),
            action_taken: "no action".into(),
            success: true,
            stop_reason: String::new(),
        });

        store
            .update_agent_memory("agent-1", memory.clone())
            .await
            .unwrap();

        let retrieved = record_store(&store).get_memory("agent-1").unwrap().unwrap();
        assert_eq!(retrieved.journal.records.len(), 1);
        assert_eq!(retrieved.journal.records[0].outcome, "Temperature normal");
    }

    #[tokio::test]
    async fn test_stats_tracking() {
        let store = test_store();
        seed_agent(&store, "agent-1", "Stats Agent");

        store
            .update_agent_stats("agent-1", true, 200)
            .await
            .unwrap();

        let rt = record_store(&store)
            .get_runtime("agent-1")
            .unwrap()
            .unwrap();
        assert_eq!(rt.stats.total_runs, 1);
        assert_eq!(rt.stats.successful_runs, 1);
        assert_eq!(rt.stats.avg_duration_ms, 200);

        store
            .update_agent_stats("agent-1", false, 100)
            .await
            .unwrap();

        let rt = record_store(&store)
            .get_runtime("agent-1")
            .unwrap()
            .unwrap();
        assert_eq!(rt.stats.total_runs, 2);
        assert_eq!(rt.stats.failed_runs, 1);
        assert_eq!(rt.stats.avg_duration_ms, 150);
    }

    fn memory_row_present(store: &AgentStore, id: &str) -> bool {
        let txn = store.db.begin_read().unwrap();
        let table = txn.open_table(AGENT_MEMORY_TABLE).unwrap();
        table.get(id).unwrap().is_some()
    }

    fn arm_hook(store: &AgentStore) {
        *store.test_hook.lock().unwrap() = crate::agents::TestHookState::Armed;
    }

    fn wait_hook_paused(store: &AgentStore) {
        loop {
            if *store.test_hook.lock().unwrap() == crate::agents::TestHookState::Paused {
                return;
            }
            std::thread::yield_now();
        }
    }

    fn release_hook(store: &AgentStore) {
        *store.test_hook.lock().unwrap() = crate::agents::TestHookState::Disarmed;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn stats_concurrent_counts_both_kept() {
        let store = test_store();
        let id = "stats-concurrent";
        seed_agent(&store, id, id);
        let (sa, sb) = (store.clone(), store.clone());
        let barrier = std::sync::Arc::new(tokio::sync::Barrier::new(2));
        let (b1, b2) = (barrier.clone(), barrier.clone());
        let ta = tokio::spawn(async move {
            b1.wait().await;
            sa.update_agent_stats(id, true, 10).await.unwrap();
        });
        let tb = tokio::spawn(async move {
            b2.wait().await;
            sb.update_agent_stats(id, true, 20).await.unwrap();
        });
        let _ = tokio::join!(ta, tb);
        let rt = record_store(&store)
            .get_runtime(id)
            .unwrap()
            .expect("runtime");
        assert_eq!(rt.stats.total_runs, 2, "both stats ticks must apply");
        assert_eq!(rt.stats.successful_runs, 2);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn stats_settle_does_not_revive_pause() {
        let store = test_store();
        let id = "stats-no-revive";
        seed_agent(&store, id, id);

        arm_hook(&store);
        let s_stats = store.clone();
        let stats_task = tokio::spawn(async move {
            s_stats.update_agent_stats(id, true, 5).await.unwrap();
        });
        wait_hook_paused(&store);
        store
            .update_agent_status(id, AgentStatus::Paused, None)
            .await
            .unwrap();
        release_hook(&store);
        stats_task.await.unwrap();

        let rt = record_store(&store)
            .get_runtime(id)
            .unwrap()
            .expect("runtime");
        assert_eq!(
            rt.status,
            AgentStatus::Paused,
            "stats settle must not rewrite status back to Active"
        );
        assert_eq!(rt.stats.total_runs, 1);
        assert_eq!(rt.stats.successful_runs, 1);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn agent_rmw_race_delete_vs_status_no_resurrection() {
        let store = test_store();
        let rs = record_store(&store);
        let mut resurrections = 0u32;
        for i in 0..300 {
            let id = format!("race-status-{i}");
            seed_agent(&store, &id, &id);
            let (sa, sb) = (store.clone(), store.clone());
            let (ida, idb) = (id.clone(), id.clone());
            let barrier = std::sync::Arc::new(tokio::sync::Barrier::new(2));
            let (b1, b2) = (barrier.clone(), barrier.clone());
            let ta = tokio::spawn(async move {
                b1.wait().await;
                sa.update_agent_status(&ida, AgentStatus::Executing, None)
                    .await
                    .unwrap();
            });
            let tb = tokio::spawn(async move {
                b2.wait().await;
                sb.delete_agent(&idb).await.unwrap();
            });
            let _ = tokio::join!(ta, tb);
            if rs.get_spec(&id).unwrap().is_some() {
                resurrections += 1;
            }
        }
        assert_eq!(
            resurrections, 0,
            "delete must be durable: {resurrections}/300 delete-vs-status races resurrected"
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn agent_rmw_race_delete_vs_stats_no_resurrection() {
        let store = test_store();
        let rs = record_store(&store);
        let mut resurrections = 0u32;
        for i in 0..200 {
            let id = format!("race-stats-{i}");
            seed_agent(&store, &id, &id);
            let (sa, sb) = (store.clone(), store.clone());
            let (ida, idb) = (id.clone(), id.clone());
            let barrier = std::sync::Arc::new(tokio::sync::Barrier::new(2));
            let (b1, b2) = (barrier.clone(), barrier.clone());
            let ta = tokio::spawn(async move {
                b1.wait().await;
                sa.update_agent_stats(&ida, true, 7).await.unwrap();
            });
            let tb = tokio::spawn(async move {
                b2.wait().await;
                sb.delete_agent(&idb).await.unwrap();
            });
            let _ = tokio::join!(ta, tb);
            if rs.get_spec(&id).unwrap().is_some() {
                resurrections += 1;
            }
        }
        assert_eq!(
            resurrections, 0,
            "{resurrections}/200 delete-vs-stats races resurrected"
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn agent_rmw_race_delete_vs_memory_no_resurrection_and_no_orphan() {
        let store = test_store();
        let rs = record_store(&store);
        let mut resurrections = 0u32;
        let mut orphans = 0u32;
        for i in 0..200 {
            let id = format!("race-mem-{i}");
            seed_agent(&store, &id, &id);
            let mem = AgentMemory {
                updated_at: 42,
                ..AgentMemory::default()
            };
            let (sa, sb) = (store.clone(), store.clone());
            let (ida, idb) = (id.clone(), id.clone());
            let barrier = std::sync::Arc::new(tokio::sync::Barrier::new(2));
            let (b1, b2) = (barrier.clone(), barrier.clone());
            let ta = tokio::spawn(async move {
                b1.wait().await;
                sa.update_agent_memory(&ida, mem).await.unwrap();
            });
            let tb = tokio::spawn(async move {
                b2.wait().await;
                sb.delete_agent(&idb).await.unwrap();
            });
            let _ = tokio::join!(ta, tb);
            let exists = rs.get_spec(&id).unwrap().is_some();
            if exists {
                resurrections += 1;
            }
            if !exists && memory_row_present(&store, &id) {
                orphans += 1;
            }
        }
        assert_eq!(
            resurrections, 0,
            "{resurrections}/200 delete-vs-memory races resurrected"
        );
        assert_eq!(
            orphans, 0,
            "{orphans}/200 delete-vs-memory races left an orphan memory row"
        );
    }

    #[tokio::test]
    async fn agent_rmw_mechanism_documented_stale_reinsert_resurrects() {
        let store = test_store();
        let rs = record_store(&store);
        let id = "mech-1";
        seed_agent(&store, id, id);

        let stale = rs.get_spec(id).unwrap().unwrap();
        store.delete_agent(id).await.unwrap();
        assert!(rs.get_spec(id).unwrap().is_none());
        rs.save_spec(&stale).unwrap();
        assert!(
            rs.get_spec(id).unwrap().is_some(),
            "stale-snapshot re-insert resurrects — the fixed functions must never do this"
        );
    }

    #[tokio::test]
    async fn agent_rmw_status_normal_and_missing() {
        let store = test_store();
        let rs = record_store(&store);
        seed_agent(&store, "s-1", "s-1");
        store
            .update_agent_status("s-1", AgentStatus::Paused, Some("boom".into()))
            .await
            .unwrap();
        let rt = rs.get_runtime("s-1").unwrap().unwrap();
        assert_eq!(rt.status, AgentStatus::Paused);
        assert_eq!(rt.error_message.as_deref(), Some("boom"));

        store
            .update_agent_status("ghost", AgentStatus::Active, None)
            .await
            .unwrap();
        assert!(rs.get_spec("ghost").unwrap().is_none());
        assert!(rs.get_runtime("ghost").unwrap().is_none());
    }

    #[tokio::test]
    async fn agent_rmw_stats_normal_and_missing() {
        let store = test_store();
        let rs = record_store(&store);
        seed_agent(&store, "st-1", "st-1");
        for _ in 0..3 {
            store.update_agent_stats("st-1", true, 10).await.unwrap();
        }
        let rt = rs.get_runtime("st-1").unwrap().unwrap();
        assert_eq!(rt.stats.total_runs, 3);
        assert_eq!(rt.stats.successful_runs, 3);
        assert_eq!(rt.stats.last_duration_ms, Some(10));

        store.update_agent_stats("ghost", true, 5).await.unwrap();
        assert!(rs.get_spec("ghost").unwrap().is_none());
        assert!(rs.get_runtime("ghost").unwrap().is_none());
    }

    #[tokio::test]
    async fn agent_rmw_memory_normal_missing_and_consistency() {
        let store = test_store();
        let rs = record_store(&store);
        seed_agent(&store, "m-1", "m-1");
        let mem = AgentMemory {
            updated_at: 42,
            ..AgentMemory::default()
        };
        store.update_agent_memory("m-1", mem).await.unwrap();
        assert_eq!(rs.get_memory("m-1").unwrap().unwrap().updated_at, 42);
        assert!(memory_row_present(&store, "m-1"));

        store
            .update_agent_memory("ghost", AgentMemory::default())
            .await
            .unwrap();
        assert!(rs.get_spec("ghost").unwrap().is_none());
        assert!(!memory_row_present(&store, "ghost"));

        store.delete_agent("m-1").await.unwrap();
        assert!(!memory_row_present(&store, "m-1"));
        store
            .update_agent_memory("m-1", AgentMemory::default())
            .await
            .unwrap();
        assert!(rs.get_spec("m-1").unwrap().is_none());
        assert!(!memory_row_present(&store, "m-1"));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn agent_rmw_deterministic_update_holds_txn_then_delete_wins_status() {
        let store = test_store();
        let rs = record_store(&store);
        seed_agent(&store, "d-st", "d-st");
        arm_hook(&store);
        let su = store.clone();
        let up = tokio::spawn(async move {
            su.update_agent_status("d-st", AgentStatus::Executing, None)
                .await
                .unwrap();
        });
        tokio::task::spawn_blocking({
            let s = store.clone();
            move || wait_hook_paused(&s)
        })
        .await
        .unwrap();
        let sd = store.clone();
        let del = tokio::spawn(async move {
            sd.delete_agent("d-st").await.unwrap();
        });
        release_hook(&store);
        up.await.unwrap();
        del.await.unwrap();
        assert!(
            rs.get_spec("d-st").unwrap().is_none(),
            "delete queued behind the update transaction must still win"
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn agent_rmw_deterministic_update_holds_txn_then_delete_wins_memory() {
        let store = test_store();
        let rs = record_store(&store);
        seed_agent(&store, "d-mem", "d-mem");
        arm_hook(&store);
        let su = store.clone();
        let up = tokio::spawn(async move {
            su.update_agent_memory(
                "d-mem",
                AgentMemory {
                    updated_at: 77,
                    ..AgentMemory::default()
                },
            )
            .await
            .unwrap();
        });
        tokio::task::spawn_blocking({
            let s = store.clone();
            move || wait_hook_paused(&s)
        })
        .await
        .unwrap();
        let sd = store.clone();
        let del = tokio::spawn(async move {
            sd.delete_agent("d-mem").await.unwrap();
        });
        release_hook(&store);
        up.await.unwrap();
        del.await.unwrap();
        assert!(rs.get_spec("d-mem").unwrap().is_none());
        assert!(
            !memory_row_present(&store, "d-mem"),
            "related memory table must be empty after the delete wins"
        );
    }

    #[tokio::test]
    async fn agent_rmw_deterministic_delete_committed_first_no_recreate() {
        let store = test_store();
        let rs = record_store(&store);
        seed_agent(&store, "d-first", "d-first");
        store.delete_agent("d-first").await.unwrap();
        assert!(rs.get_spec("d-first").unwrap().is_none());

        store
            .update_agent_status("d-first", AgentStatus::Executing, None)
            .await
            .unwrap();
        store.update_agent_stats("d-first", true, 5).await.unwrap();
        store
            .update_agent_memory(
                "d-first",
                AgentMemory {
                    updated_at: 99,
                    ..AgentMemory::default()
                },
            )
            .await
            .unwrap();

        assert!(
            rs.get_spec("d-first").unwrap().is_none(),
            "no update path may re-create the agent row after a committed delete"
        );
        assert!(
            !memory_row_present(&store, "d-first"),
            "no update path may re-create the related memory row"
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn agent_rmw_concurrent_updates_no_field_loss() {
        let store = test_store();
        let rs = record_store(&store);
        seed_agent(&store, "c-1", "c-1");
        let mut handles = vec![];
        for i in 0..10u64 {
            let s = store.clone();
            handles.push(tokio::spawn(async move {
                s.update_agent_stats("c-1", i % 2 == 0, i + 1)
                    .await
                    .unwrap();
            }));
        }
        for _ in 0..5 {
            let s = store.clone();
            handles.push(tokio::spawn(async move {
                s.update_agent_status("c-1", AgentStatus::Paused, None)
                    .await
                    .unwrap();
            }));
        }
        for at in [101i64, 102, 103] {
            let s = store.clone();
            handles.push(tokio::spawn(async move {
                s.update_agent_memory(
                    "c-1",
                    AgentMemory {
                        updated_at: at,
                        ..AgentMemory::default()
                    },
                )
                .await
                .unwrap();
            }));
        }
        for h in handles {
            h.await.unwrap();
        }
        let rt = rs.get_runtime("c-1").unwrap().unwrap();
        let mem = rs.get_memory("c-1").unwrap().unwrap();
        assert_eq!(rt.stats.total_runs, 10, "no stats update may be lost");
        assert_eq!(rt.stats.successful_runs, 5);
        assert_eq!(rt.status, AgentStatus::Paused);
        assert!(
            [101i64, 102, 103].contains(&mem.updated_at),
            "memory must hold exactly one of the written values, got {}",
            mem.updated_at
        );
    }
}

/// `EventFilter` structured (M2-1) — the polymorphic parse layer.
///
/// The stored `event_filter` column stays an `Option<String>`; this module is
/// what makes it polymorphic, so every shape already in `agents.redb` keeps
/// working. Change these tests only when the on-disk shape changes.
#[cfg(test)]
mod event_filter_tests {
    use super::*;

    /// An `all` filter WITHOUT an explicit `within_secs` used to be a silent
    /// dead trigger: the None window discarded partial hits on every event,
    /// so the AND could only complete if one single event matched every
    /// spec. The default window makes it compose across events.
    #[test]
    fn all_filter_without_window_completes_across_events() {
        let src = |id: &str| EventSource {
            source_type: "device".to_string(),
            id: id.to_string(),
            field: Some("temp".to_string()),
        };
        let filter = EventFilter {
            any: vec![],
            all: vec![src("dev-a"), src("dev-b")],
            within_secs: None,
        };

        let t0: i64 = 1_700_000_000;
        let first = filter.observe(None, "device", "dev-a", "temp", t0);
        assert!(
            matches!(first, WindowOutcome::Pending(Some(_))),
            "partial hit must carry over under the default window: {first:?}"
        );

        let state = match first {
            WindowOutcome::Pending(Some(s)) => Some(s),
            _ => None,
        };
        let second = filter.observe(state.as_ref(), "device", "dev-b", "temp", t0 + 10);
        assert!(
            matches!(second, WindowOutcome::Fire),
            "the completing event must fire the AND: {second:?}"
        );
    }

    /// Boundary: the completing event lands EXACTLY at the window edge
    /// (opened_at + 300) — inside, the AND completes. One second later the
    /// window is dead and the same event opens a fresh one instead.
    #[test]
    fn all_filter_default_window_boundary_is_inclusive_then_dead() {
        let src = |id: &str| EventSource {
            source_type: "device".to_string(),
            id: id.to_string(),
            field: Some("temp".to_string()),
        };
        let filter = EventFilter {
            any: vec![],
            all: vec![src("a"), src("b")],
            within_secs: None,
        };
        let t0: i64 = 1_700_000_000;
        let first = filter.observe(None, "device", "a", "temp", t0);
        let state = match first {
            WindowOutcome::Pending(Some(s)) => s,
            other => panic!("expected window, got {other:?}"),
        };
        // Exactly at the edge (expiry check is `> window`): completes.
        assert!(matches!(
            filter.observe(
                Some(&state),
                "device",
                "b",
                "temp",
                t0 + DEFAULT_ALL_WINDOW_SECS as i64
            ),
            WindowOutcome::Fire
        ));
        // One second past: dead — the same hit re-opens instead of firing.
        let late = filter.observe(
            Some(&state),
            "device",
            "b",
            "temp",
            t0 + DEFAULT_ALL_WINDOW_SECS as i64 + 1,
        );
        assert!(
            matches!(late, WindowOutcome::Pending(Some(ref s)) if s.seen.len() == 1),
            "expired window must not complete: {late:?}"
        );
    }

    /// The default window still expires: sources arriving past it must not
    /// complete an AND whose hits never actually overlapped.
    #[test]
    fn all_filter_default_window_expires() {
        let src = |id: &str| EventSource {
            source_type: "device".to_string(),
            id: id.to_string(),
            field: Some("temp".to_string()),
        };
        let filter = EventFilter {
            any: vec![],
            all: vec![src("dev-a"), src("dev-b")],
            within_secs: None,
        };

        let t0: i64 = 1_700_000_000;
        let first = filter.observe(None, "device", "dev-a", "temp", t0);
        let state = match first {
            WindowOutcome::Pending(Some(s)) => Some(s),
            other => panic!("expected pending window, got {other:?}"),
        };
        // Arrives past the 300s default — the window is dead, a fresh one
        // opens carrying only this hit.
        let late = filter.observe(
            state.as_ref(),
            "device",
            "dev-b",
            "temp",
            t0 + DEFAULT_ALL_WINDOW_SECS as i64 + 60,
        );
        assert!(
            matches!(late, WindowOutcome::Pending(Some(_))),
            "an expired default window must not complete: {late:?}"
        );
    }

    fn schedule_with(filter: &str) -> AgentSchedule {
        AgentSchedule {
            schedule_type: ScheduleType::Event,
            cron_expression: None,
            interval_seconds: None,
            event_filter: Some(filter.to_string()),
            timezone: None,
        }
    }

    /// The shape the web editor has been writing since before this change
    /// (`AgentEditorFullScreen.tsx` builds `{sources:[{type,id,field}]}`).
    /// It must keep parsing to exactly the same source triples, or every
    /// event agent already saved silently stops firing.
    #[test]
    fn legacy_sources_shape_parses_to_any() {
        let s = schedule_with(
            r#"{"sources":[{"type":"device","id":"cam-01","field":"occupied"},{"type":"device","id":"gate","field":"reserved"}]}"#,
        );

        let f = s
            .parsed_event_filter()
            .expect("the legacy sources shape must parse");

        assert_eq!(f.any.len(), 2);
        assert_eq!(f.any[0].source_type, "device");
        assert_eq!(f.any[0].id, "cam-01");
        assert_eq!(f.any[0].field.as_deref(), Some("occupied"));
        assert_eq!(f.any[1].id, "gate");
        assert_eq!(f.any[1].field.as_deref(), Some("reserved"));
        assert!(
            f.all.is_empty(),
            "the legacy shape carries no AND semantics"
        );
        assert_eq!(f.within_secs, None);
    }

    /// The pre-`sources` shape, still present in older rows. Today it matches
    /// through a dedicated branch in the trigger path; once matching runs off
    /// the parsed filter, a shape that "parses" into an empty filter turns
    /// the agent into one that silently never fires — the worst failure mode
    /// this feature has. So it must translate into an equivalent source.
    #[test]
    fn legacy_event_type_shape_parses_to_an_equivalent_source() {
        let f = schedule_with(r#"{"event_type":"device.metric","device_id":"sensor-01"}"#)
            .parsed_event_filter()
            .expect("the legacy event_type shape must parse");

        assert_eq!(f.any.len(), 1, "an empty filter would never fire");
        assert_eq!(f.any[0].source_type, "device");
        assert_eq!(f.any[0].id, "sensor-01");
        assert_eq!(
            f.any[0].field, None,
            "the legacy shape names no field, so it matches any field"
        );
    }

    #[test]
    fn new_any_and_all_shapes_parse_with_their_window() {
        let f = schedule_with(
            r#"{"any":[{"type":"device","id":"cam-01","field":"occupied"}],"all":[{"type":"device","id":"cam-01","field":"occupied"},{"type":"extension","id":"booking","field":"reserved"}],"within_secs":1200}"#,
        )
        .parsed_event_filter()
        .expect("the new shape must parse");

        assert_eq!(f.any.len(), 1);
        assert_eq!(f.any[0].field.as_deref(), Some("occupied"));
        assert_eq!(f.all.len(), 2);
        assert_eq!(f.all[1].source_type, "extension");
        assert_eq!(f.all[1].id, "booking");
        assert_eq!(f.within_secs, Some(1200));
    }

    /// An `all` entry without a field matches any field of that source.
    #[test]
    fn source_without_a_field_matches_any_field() {
        let f = schedule_with(r#"{"all":[{"type":"device","id":"cam-01"}]}"#)
            .parsed_event_filter()
            .expect("must parse");

        assert_eq!(f.all[0].field, None);
    }

    /// Nothing recognised must yield `None`, never an empty filter: `None`
    /// sends the caller down the resource-binding fallback (today's
    /// behaviour), whereas an empty filter would match nothing at all and
    /// turn the agent into one that silently never fires.
    #[test]
    fn unrecognised_filters_fall_back_instead_of_matching_nothing() {
        for raw in [
            r#"{"foo":1}"#,
            r#"{"event_type":"something.else","device_id":"x"}"#,
            r#"{"sources":[]}"#,
            r#"{"any":[],"all":[]}"#,
            "not json at all",
        ] {
            assert!(
                schedule_with(raw).parsed_event_filter().is_none(),
                "expected None (fall back to resources) for {raw}"
            );
        }
    }

    fn source(source_type: &str, id: &str, field: Option<&str>) -> EventSource {
        EventSource {
            source_type: source_type.to_string(),
            id: id.to_string(),
            field: field.map(str::to_string),
        }
    }

    /// The predicate every `any`/`all` decision runs through. Its semantics
    /// are read straight off the pre-M2 trigger path
    /// (`matches_data_source_filter`'s sources branch), so this test is the
    /// equivalence contract: a change here changes which agents fire.
    #[test]
    fn source_requires_the_exact_triple() {
        let cam = source("device", "cam-01", Some("occupied"));

        assert!(
            cam.matches_event("device", "cam-01", "occupied"),
            "the same triple must match"
        );
        assert!(
            !cam.matches_event("device", "cam-01", "temperature"),
            "a different field on the same source must not match"
        );
        assert!(
            !cam.matches_event("device", "cam-02", "occupied"),
            "a different source must not match"
        );
        assert!(
            !cam.matches_event("extension", "cam-01", "occupied"),
            "a different source type must not match"
        );
    }

    /// `id: "all"` is the wildcard the editor offers for "any source of this
    /// type".
    #[test]
    fn id_all_matches_every_source_of_its_type() {
        let any_device = source("device", "all", Some("occupied"));

        assert!(any_device.matches_event("device", "cam-99", "occupied"));
        assert!(
            !any_device.matches_event("extension", "cam-99", "occupied"),
            "the wildcard is scoped to its own source type"
        );
    }

    /// Pre-M2 behaviour, pinned deliberately rather than left as an
    /// accident: the old path returned on `id == "all"` *before* consulting
    /// the field, so a wildcard with a field set still matches every field.
    #[test]
    fn id_all_short_circuits_the_field_check() {
        let any_device = source("device", "all", Some("occupied"));

        assert!(
            any_device.matches_event("device", "cam-99", "temperature"),
            "id=all ignores the configured field (pre-M2 behaviour)"
        );
    }

    /// A source with no field matches any field reported by that source.
    #[test]
    fn a_source_without_a_field_matches_any_field() {
        let open = source("device", "cam-01", None);

        assert!(open.matches_event("device", "cam-01", "temperature"));
        assert!(open.matches_event("device", "cam-01", "occupied"));
    }

    /// An empty id is ambiguous — the old path skipped such entries rather
    /// than treating them as a wildcard.
    #[test]
    fn an_empty_id_never_matches() {
        let empty = source("device", "", None);

        assert!(!empty.matches_event("device", "cam-01", "temperature"));
    }

    // ---- the `all` window state machine (M2-1) ----

    fn filter_with_all(
        sources: &[(&str, &str, Option<&str>)],
        within_secs: Option<u64>,
    ) -> EventFilter {
        EventFilter {
            any: Vec::new(),
            all: sources.iter().map(|(t, i, f)| source(t, i, *f)).collect(),
            within_secs,
        }
    }

    /// Unwrap a Pending outcome, failing loudly if the filter fired.
    fn pending(outcome: WindowOutcome) -> Option<WindowState> {
        match outcome {
            WindowOutcome::Pending(state) => state,
            WindowOutcome::Fire => panic!("expected Pending, got Fire"),
        }
    }

    fn two_source_filter() -> EventFilter {
        filter_with_all(
            &[
                ("device", "cam-01", Some("occupied")),
                ("extension", "booking", Some("reserved")),
            ],
            Some(1200),
        )
    }

    /// The whole point of M2: "occupancy AND not-booked" must not fire on
    /// either source alone — that is exactly what today's OR-only filter
    /// does, and the reason this feature exists.
    #[test]
    fn all_fires_only_once_every_source_is_seen() {
        let f = two_source_filter();

        let first = pending(f.observe(None, "device", "cam-01", "occupied", 1_000));

        let second = f.observe(first.as_ref(), "extension", "booking", "reserved", 1_010);
        assert!(
            matches!(second, WindowOutcome::Fire),
            "both sources inside the window must fire"
        );
    }

    /// A source arriving after the window must NOT complete the AND — those
    /// two hits never actually happened together. It opens a fresh window.
    #[test]
    fn a_source_past_the_window_restarts_instead_of_firing() {
        let f = two_source_filter(); // within_secs = 1200
        let opened = pending(f.observe(None, "device", "cam-01", "occupied", 1_000));

        // 1300s later — outside the 1200s window.
        let outcome = f.observe(opened.as_ref(), "extension", "booking", "reserved", 2_300);

        let state = pending(outcome).expect("a late source opens a fresh window");
        assert_eq!(
            state.opened_at, 2_300,
            "the clock restarts from the late hit"
        );
        assert_eq!(
            state.seen,
            vec![1],
            "only the late hit is in the new window"
        );
    }

    /// An expired window is dropped rather than revived: otherwise it lingers
    /// for the life of the process and can be completed by an unrelated event
    /// hours later.
    #[test]
    fn an_expired_window_is_dropped_instead_of_revived() {
        let f = two_source_filter();
        let opened = pending(f.observe(None, "device", "cam-01", "occupied", 1_000));

        // Unrelated, and long past the window.
        let after = f.observe(opened.as_ref(), "device", "cam-01", "temperature", 9_999);

        assert_eq!(pending(after), None, "the expired window must be gone");
    }

    /// `within_secs: None` reads as "the same instant, the same event"
    /// (design 001 §5.2.2): nothing carries between events, so the AND must
    /// be satisfiable by one event alone or not at all.
    #[test]
    fn without_a_window_the_all_gets_the_default_window() {
        // Contract change (chain review M-C2-1): an `all` filter without an
        // explicit window used to carry NOTHING between events — a documented
        // but practically unreachable semantics (the AND could only complete
        // if one single event matched every spec), i.e. a silent dead
        // trigger for any real multi-source setup. It now defaults to
        // DEFAULT_ALL_WINDOW_SECS; explicit windows are unchanged, and the
        // single-event-satisfies-everything case still fires immediately.
        let two_separate = filter_with_all(
            &[
                ("device", "cam-01", Some("occupied")),
                ("extension", "booking", Some("reserved")),
            ],
            None,
        );
        let alone = two_separate.observe(None, "device", "cam-01", "occupied", 1_000);
        assert!(
            pending(alone).is_some(),
            "partial hits carry over under the default window"
        );

        // One event that satisfies every entry (exact + wildcard) still
        // fires immediately — the default window only ADDS a way to
        // complete, never delays an already-complete match.
        let one_event = filter_with_all(
            &[
                ("device", "cam-01", Some("occupied")),
                ("device", "all", None),
            ],
            None,
        );
        assert!(
            matches!(
                one_event.observe(None, "device", "cam-01", "occupied", 1_000),
                WindowOutcome::Fire
            ),
            "a single event satisfying every entry must fire"
        );
    }

    /// Records written before 1.3.4 carry no `input_summary`; they must still
    /// load, and the field must stay absent from what they serialize back to.
    #[test]
    fn execution_record_without_input_summary_still_deserializes() {
        let legacy = r#"{
            "id": "exec-legacy", "agent_id": "agent-1", "timestamp": 1700000000,
            "trigger_type": "event", "status": "completed",
            "decision_process": {
                "situation_analysis": "", "data_collected": [], "reasoning_steps": [],
                "decisions": [], "conclusion": "ok", "confidence": null,
                "stop_reason": "", "tokens_used": 0
            },
            "result": null, "duration_ms": 12, "error": null
        }"#;
        let record: AgentExecutionRecord =
            serde_json::from_str(legacy).expect("a pre-1.3.4 record loads");
        assert_eq!(record.input_summary, None);
        let back = serde_json::to_value(&record).expect("re-serialize");
        assert!(back.get("input_summary").is_none(), "{back}");
    }
}

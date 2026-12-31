//! LLM interface for the Agent.
//!
//! This module provides a simple LLM wrapper with concurrency limits
//! and integration with the LlmBackendInstanceManager for dynamic backend switching.

use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Instant;

use futures::Stream;
use tokio::sync::RwLock;

use neomind_core::{
    Message,
    config::agent_env_vars,
    llm::backend::{LlmError, LlmInput, LlmRuntime},
};

use crate::agent::tokenizer::estimate_tokens;

// Import the unified error type
use crate::error::NeoMindError;
// Import the Result type alias
use crate::error::Result as AgentResult;

/// Re-export the instance manager types for convenience
pub use crate::llm_backends::{
    BackendTypeDefinition, LlmBackendInstanceManager, get_instance_manager,
};

/// Default concurrent LLM request limit.
/// Note: This constant is kept for backward compatibility but the actual default
/// is loaded from environment variable AGENT_CONCURRENT_LIMIT with fallback to 3.
pub const DEFAULT_CONCURRENT_LIMIT: usize = 3;

/// Simple atomic-based concurrency limiter.
///
/// This is simpler than using a semaphore for streams because it doesn't
/// have lifetime issues with permits.
#[derive(Clone)]
struct ConcurrencyLimiter {
    current: Arc<AtomicUsize>,
    max: Arc<AtomicUsize>, // Make max AtomciUsize for dynamic adjustment
    base_max: usize,       // Original configured max
}

impl ConcurrencyLimiter {
    fn new(max: usize) -> Self {
        Self {
            current: Arc::new(AtomicUsize::new(0)),
            max: Arc::new(AtomicUsize::new(max)),
            base_max: max,
        }
    }

    /// Try to acquire a permit. Returns Some(permit) if successful, None if at limit.
    fn try_acquire(&self) -> Option<ConcurrencyPermit> {
        // Update dynamic limit before acquiring
        self.update_dynamic_limit();

        let max = self.max.load(Ordering::Relaxed);
        let mut current = self.current.load(Ordering::Relaxed);
        loop {
            if current >= max {
                return None;
            }
            match self.current.compare_exchange_weak(
                current,
                current + 1,
                Ordering::Relaxed,
                Ordering::Relaxed,
            ) {
                Ok(_) => {
                    return Some(ConcurrencyPermit {
                        limiter: self.current.clone(),
                    });
                }
                Err(new_current) => current = new_current,
            }
        }
    }

    /// Acquire a permit, waiting until one is available.
    async fn acquire(&self) -> ConcurrencyPermit {
        loop {
            if let Some(permit) = self.try_acquire() {
                return permit;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    }

    /// Update the dynamic concurrency limit based on system load.
    ///
    /// This adjusts the maximum concurrent requests based on:
    /// - System memory usage
    /// - CPU load
    /// - Current utilization
    fn update_dynamic_limit(&self) {
        let utilization = self.current.load(Ordering::Relaxed) as f64 / self.base_max as f64;

        // Get system memory (in bytes)
        let memory_available = get_available_memory_bytes();
        let memory_gb = memory_available as f64 / (1024.0 * 1024.0 * 1024.0);

        // Calculate dynamic limit based on system conditions
        let dynamic_max = if memory_gb < 1.0 {
            // Low memory: reduce concurrency
            (self.base_max as f64 * 0.5).max(1.0) as usize
        } else if memory_gb < 2.0 {
            // Medium-low memory
            (self.base_max as f64 * 0.75).max(1.0) as usize
        } else if utilization > 0.8 {
            // High utilization: reduce slightly
            (self.base_max as f64 * 0.85).max(1.0) as usize
        } else {
            // Good conditions: use configured max
            self.base_max
        };

        self.max.store(dynamic_max, Ordering::Relaxed);
    }
}

/// Get available memory in bytes.
/// Returns a conservative estimate to avoid over-committing.
fn get_available_memory_bytes() -> usize {
    // Target 2GB minimum free memory for healthy operation
    // On systems with more memory, allow higher concurrency
    #[cfg(target_os = "linux")]
    {
        // Try to read from /proc/meminfo
        if let Ok(info) = std::fs::read_to_string("/proc/meminfo") {
            for line in info.lines() {
                if line.starts_with("MemAvailable:") {
                    let parts: Vec<&str> = line.split_whitespace().collect();
                    if parts.len() >= 2
                        && let Ok(kb) = parts[1].parse::<usize>()
                    {
                        return kb * 1024;
                    }
                }
            }
        }
        // Fallback: assume 2GB available
        2 * 1024 * 1024 * 1024
    }

    #[cfg(target_os = "macos")]
    {
        // On macOS, use sysctl to get memory info
        // For simplicity, return a conservative estimate
        4 * 1024 * 1024 * 1024 // Assume 4GB available
    }

    #[cfg(target_os = "windows")]
    {
        // On Windows, use GlobalMemoryStatusEx
        // For simplicity, return a conservative estimate
        4 * 1024 * 1024 * 1024 // Assume 4GB available
    }

    #[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
    {
        // Unknown platform: conservative estimate
        2 * 1024 * 1024 * 1024
    }
}

/// A permit that releases when dropped.
struct ConcurrencyPermit {
    limiter: Arc<AtomicUsize>,
}

impl Drop for ConcurrencyPermit {
    fn drop(&mut self) {
        self.limiter.fetch_sub(1, Ordering::Relaxed);
    }
}

/// Process-wide count of in-flight FOREGROUND chat requests (any session,
/// any LlmInterface instance). Background LLM work — memory extraction,
/// summarization — consults this before firing on the SAME shared local
/// backend: a background call landing mid-turn queues behind / steals decode
/// from the user's stream on a small llama-server (observed 2026-10-14: a
/// 34s extraction overlapped the next turn's generation and the following
/// turns returned empty content after retry).
pub static FOREGROUND_CHAT_INFLIGHT: AtomicUsize = AtomicUsize::new(0);

/// Unix-epoch milliseconds at which the most recent foreground chat guard
/// finished (`0` when no foreground chat has completed in this process).
/// Used alongside [`FOREGROUND_CHAT_INFLIGHT`] by background jobs (such as
/// session memory extraction) to give single-slot local runtimes a cooldown
/// window before scheduling extra requests.
pub static LAST_FOREGROUND_CHAT_END_MS: std::sync::atomic::AtomicU64 =
    std::sync::atomic::AtomicU64::new(0);

fn now_unix_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// Milliseconds elapsed since the last foreground chat completed (`u64::MAX`
/// if a foreground chat is currently active or none has completed yet).
pub fn foreground_chat_idle_ms() -> u64 {
    if FOREGROUND_CHAT_INFLIGHT.load(Ordering::Relaxed) > 0 {
        return 0;
    }
    let last = LAST_FOREGROUND_CHAT_END_MS.load(Ordering::Relaxed);
    if last == 0 {
        return u64::MAX;
    }
    now_unix_ms().saturating_sub(last)
}

/// RAII guard for [`FOREGROUND_CHAT_INFLIGHT`]. Acquire alongside the
/// concurrency permit at every foreground entry point; the guard's lifetime
/// must mirror the permit's (function scope for blocking chat, stream scope
/// for streaming).
struct ForegroundChatGuard;

impl ForegroundChatGuard {
    fn acquire() -> Self {
        FOREGROUND_CHAT_INFLIGHT.fetch_add(1, Ordering::Relaxed);
        ForegroundChatGuard
    }
}

impl Drop for ForegroundChatGuard {
    fn drop(&mut self) {
        FOREGROUND_CHAT_INFLIGHT.fetch_sub(1, Ordering::Relaxed);
        LAST_FOREGROUND_CHAT_END_MS.store(now_unix_ms(), Ordering::Relaxed);
    }
}

/// Wrapper stream that holds a concurrency permit.
///
/// This ensures the permit is held for the entire lifetime of the stream,
/// releasing it only when the stream is dropped.
struct PermitStream<S> {
    inner: S,
    _permit: ConcurrencyPermit,
}

impl<S> PermitStream<S> {
    fn new(inner: S, permit: ConcurrencyPermit) -> Self {
        Self {
            inner,
            _permit: permit,
        }
    }
}

impl<S: Stream + Unpin> Stream for PermitStream<S> {
    type Item = S::Item;

    fn poll_next(
        mut self: Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<Option<Self::Item>> {
        Pin::new(&mut self.inner).poll_next(cx)
    }
}

/// Adaptive prompt-budget in tokens for `max_ctx`:
/// - small windows (`< 32K`) keep conservative generation percentages (`45%–70%`);
/// - large windows (`>= 64K`) cap the generation reserve at `16K` (`<= 22%` / `20%`)
///   so 64K gets ~78% (~51K) and 128K gets ~87.5% (~114.6K) instead of wasting 36K+.
pub(crate) fn prompt_budget_tokens(max_ctx: usize, thinking: bool) -> usize {
    if max_ctx < 8192 {
        (max_ctx * if thinking { 45 } else { 50 }) / 100
    } else if max_ctx < 16384 {
        (max_ctx * if thinking { 55 } else { 60 }) / 100
    } else if max_ctx < 32768 {
        (max_ctx * if thinking { 65 } else { 70 }) / 100
    } else if max_ctx < 65536 {
        (max_ctx * if thinking { 75 } else { 78 }) / 100
    } else {
        let reserve = ((max_ctx * if thinking { 22 } else { 20 }) / 100).min(16_384);
        max_ctx.saturating_sub(reserve)
    }
}

// Keep the thinking-disable guard strictly above `prompt_budget_tokens(max_context, true)`
// across every tier (`8K..128K+`) so normal multi-turn sessions never lose thinking.
fn long_prompt_thinking_threshold(max_context: usize) -> usize {
    18_000usize.max(prompt_budget_tokens(max_context, true).saturating_add(max_context / 50))
}

/// Transient skill context for the current turn.
///
/// Tracks which skill ids have already been loaded so re-loading the same skill
/// (a common LLM pattern when stuck in a retry loop) doesn't duplicate the body
/// in the system prompt. Distinct skill ids accumulate under
/// [`skill_bodies_token_budget`] so 15+ full guides cannot zero history budget.
#[derive(Default)]
struct TransientSkillContext {
    loaded_ids: std::collections::HashSet<(String, Option<String>)>,
    /// Per-key ACTUAL injection state for every guide/section loaded THIS turn —
    /// complete and unbounded (the source of truth for duplicate loads).
    /// Kept separately from the display ring: a guide evicted from `recent`
    /// by the 8-entry cap still has its true state here, so a repeat request
    /// cannot misreport an in-context body as "not in context".
    turn_states: std::collections::HashMap<(String, Option<String>), RecentSkillState>,
    body: String,
    /// Display-only usage record of the most recent guides, kept ACROSS user
    /// turns (the bodies themselves are cleared at each turn boundary).
    /// Bounded ring; never consulted for load-state decisions.
    recent: std::collections::VecDeque<RecentSkillLoad>,
}

/// One entry of the cross-turn "recently used guides" record.
///
/// `state` records what ACTUALLY entered the skill block on the load that
/// put this entry here — full / partial (truncated) / skipped. A duplicate
/// load request must never upgrade the recorded state (the body was not
/// re-appended), and the note shown to the model must never claim a guide is
/// fully in context when the shared budget skipped or truncated it away.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RecentSkillState {
    /// The whole body entered the skill block.
    Full,
    /// Only a truncated prefix entered.
    Partial,
    /// Nothing entered (budget exhausted before this load).
    Skipped,
}

#[derive(Debug, Clone)]
struct RecentSkillLoad {
    key: String,
    state: RecentSkillState,
}

/// How many recent-guide entries the usage note keeps.
const RECENT_SKILL_MEMORY: usize = 8;

/// Refresh the bounded recent-usage record: update-or-push the key at the
/// back, trim to [`RECENT_SKILL_MEMORY`].
fn touch_recent(
    recent: &mut std::collections::VecDeque<RecentSkillLoad>,
    key: &str,
    state: RecentSkillState,
) {
    if let Some(pos) = recent.iter().position(|r| r.key == key) {
        recent.remove(pos);
    }
    recent.push_back(RecentSkillLoad {
        key: key.to_string(),
        state,
    });
    while recent.len() > RECENT_SKILL_MEMORY {
        recent.pop_front();
    }
}

/// The model-facing "recently used guides" usage note. Deliberately explicit
/// that entries are a USAGE RECORD — guide text is in context only when the
/// per-entry state says so; skipped/truncated loads are never claimed as
/// fully present. Rendered whenever any guide was consulted, INCLUDING while
/// other bodies are in the block: a later load the budget skipped must still
/// be visible as "not in context" in the very same request.
fn recent_skill_note(recent: &std::collections::VecDeque<RecentSkillLoad>) -> Option<String> {
    if recent.is_empty() {
        return None;
    }
    let mut lines = String::from(
        "## Recently Used Guides\nUsage record only — a guide's full text is in context only \
         when marked retained. Reload with the skill tool if you need its content.\n",
    );
    for entry in recent.iter().rev() {
        let state = match entry.state {
            RecentSkillState::Full => "retained above",
            RecentSkillState::Partial => "partially retained (truncated)",
            RecentSkillState::Skipped => "not in context",
        };
        lines.push_str(&format!("- {} ({})\n", entry.key, state));
    }
    Some(lines)
}

/// Total estimated-token budget for skill bodies injected into one system
/// prompt. **Pinned + transient share this single cap** on the production
/// assemble path ([`build_skill_injection_block`]) — they must not each get a
/// full budget or a large pin set plus a mid-turn skill load can still zero
/// history (plan §12 P1 / T4 production symptom).
///
/// Scales with the model window (`ctx/8`), clamped to `[2_000, 6_000]`:
/// - 8K → 2K, 32K → 4K, 64K+ → 6K.
///
/// Enough for a few full guides; not enough for the whole builtin catalog.
/// Independent of per-skill `token_budget` metadata and auto-match
/// [`crate::skills::TokenBudgetConfig`].
pub(crate) fn skill_bodies_token_budget(max_context: usize) -> usize {
    (max_context / 8).clamp(2_000, 6_000)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SkillBodyAppendOutcome {
    Full,
    Truncated,
    Skipped,
    /// The same guide key was already injected this turn — nothing appended.
    /// Only produced by the session-level skill-context setter, never by the
    /// budget planner itself.
    AlreadyPresent,
}

/// Plan the next skill-body fragment under a total token budget.
///
/// `existing` is the already-accumulated body (no leading separator). Returns
/// `(outcome, piece)` where `piece` includes the `\n\n` separator when needed
/// and is empty on [`SkillBodyAppendOutcome::Skipped`].
pub(crate) fn plan_skill_body_append(
    existing: &str,
    content: &str,
    budget_tokens: usize,
) -> (SkillBodyAppendOutcome, String) {
    use crate::agent::tokenizer::{estimate_tokens, truncate_to_tokens};

    if content.is_empty() {
        return (SkillBodyAppendOutcome::Skipped, String::new());
    }
    let used = if existing.is_empty() {
        0
    } else {
        estimate_tokens(existing)
    };
    let sep = if existing.is_empty() { "" } else { "\n\n" };
    let sep_tokens = if sep.is_empty() {
        0
    } else {
        estimate_tokens(sep)
    };
    let remaining = budget_tokens.saturating_sub(used.saturating_add(sep_tokens));
    // Keep a tiny floor so we don't inject a useless stub.
    if remaining < 32 {
        return (SkillBodyAppendOutcome::Skipped, String::new());
    }
    let need = estimate_tokens(content);
    if need <= remaining {
        return (SkillBodyAppendOutcome::Full, format!("{sep}{content}"));
    }
    let truncated = truncate_to_tokens(
        content,
        remaining.saturating_sub(estimate_tokens("\n…[skill truncated: total skill budget]")),
    );
    if truncated.trim().is_empty() {
        return (SkillBodyAppendOutcome::Skipped, String::new());
    }
    (
        SkillBodyAppendOutcome::Truncated,
        format!("{sep}{truncated}\n…[skill truncated: total skill budget]"),
    )
}

/// Production-path skill injection: pinned guides first, then transient
/// skill-tool bodies, under **one** [`skill_bodies_token_budget`].
///
/// Earlier P1 capped each source independently, so a large pin set plus a
/// mid-turn load could still inject ~2× the budget into the system prompt.
pub(crate) fn build_skill_injection_block(
    pinned_chunks: &[(String, String)],
    transient_body: Option<&str>,
    budget_tokens: usize,
) -> String {
    let mut combined = String::new();
    for (skill_id, chunk) in pinned_chunks {
        let (outcome, piece) = plan_skill_body_append(&combined, chunk, budget_tokens);
        match outcome {
            SkillBodyAppendOutcome::Skipped => {
                tracing::warn!(
                    skill_id = %skill_id,
                    budget_tokens,
                    "pinned skill skipped: shared skill body budget exhausted"
                );
                break;
            }
            SkillBodyAppendOutcome::Truncated => {
                tracing::warn!(
                    skill_id = %skill_id,
                    budget_tokens,
                    "pinned skill truncated to fit shared skill body budget"
                );
                combined.push_str(&piece);
                break;
            }
            SkillBodyAppendOutcome::Full => combined.push_str(&piece),
            // plan_skill_body_append never returns this; exhaustive for the
            // session-level variant.
            SkillBodyAppendOutcome::AlreadyPresent => {}
        }
    }
    if let Some(body) = transient_body
        && !body.trim().is_empty()
    {
        let chunk = format!(
            "## Skill Reference\nCommands in this skill are canonical — use them exactly; don't guess subcommand names.\n\n{body}"
        );
        let (outcome, piece) = plan_skill_body_append(&combined, &chunk, budget_tokens);
        match outcome {
            SkillBodyAppendOutcome::Skipped => {
                tracing::warn!(
                    budget_tokens,
                    "transient skill reference skipped: shared skill body budget exhausted"
                );
            }
            SkillBodyAppendOutcome::Truncated => {
                tracing::warn!(
                    budget_tokens,
                    "transient skill reference truncated to fit shared skill body budget"
                );
                combined.push_str(&piece);
            }
            SkillBodyAppendOutcome::Full => combined.push_str(&piece),
            SkillBodyAppendOutcome::AlreadyPresent => {}
        }
    }
    combined
}

/// Snapshot of a session's active LLM backend binding so ephemeral per-turn
/// `backend_id` overrides can restore the exact prior runtime, model, and
/// request defaults without re-probing or mutating the session permanently.
#[derive(Clone)]
pub(crate) struct LlmBackendBindingSnapshot {
    llm: Option<Arc<dyn LlmRuntime>>,
    model: Option<String>,
    backend_defaults: Option<BackendRequestDefaults>,
}

/// Credential-free request defaults captured from the backend selected for a session.
#[derive(Clone)]
pub(crate) struct BackendRequestDefaults {
    /// Id of the instance this snapshot was captured from. A later edit of
    /// that backend uses it to refresh exactly the sessions still holding
    /// this snapshot (sessions bound elsewhere keep their own settings).
    backend_id: String,
    params: (f32, f32, usize, usize),
    thinking: (Option<bool>, Option<neomind_core::ThinkingEffort>),
    thinking_is_integral: bool,
}

impl From<&neomind_storage::LlmBackendInstance> for BackendRequestDefaults {
    fn from(instance: &neomind_storage::LlmBackendInstance) -> Self {
        Self {
            backend_id: instance.id.clone(),
            params: (
                instance.temperature,
                instance.top_p,
                instance.top_k,
                instance.max_tokens,
            ),
            thinking: (Some(instance.thinking_enabled), instance.thinking_effort),
            thinking_is_integral: instance.is_builtin && instance.thinking_is_integral,
        }
    }
}

/// Structured per-request history truncation snapshot (S1).
///
/// Overwritten on every LLM request (never accumulated across ReAct rounds),
/// and replaced by the final successful attempt when a request triggers
/// overflow retry (`compact` / `minimal`), with `measured_prompt_tokens`
/// bound to that same attempt.
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TruncationSnapshot {
    /// Messages evicted by the outer context window builder (measured from
    /// unsummarized `filtered` messages before summary system-message insertion).
    pub outer_dropped: usize,
    /// Messages evicted by the inner `select_history_for_prompt` selector
    /// (or overflow retry fallback).
    pub inner_dropped: usize,
    /// Estimated tokens of the history before trimming.
    pub estimated_before: usize,
    /// Provider-billed `prompt_tokens` from the SAME attempt, if reported.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub measured_prompt_tokens: Option<u32>,
}

impl TruncationSnapshot {
    pub fn total_dropped(&self) -> usize {
        self.outer_dropped.saturating_add(self.inner_dropped)
    }

    pub fn has_truncation(&self) -> bool {
        self.total_dropped() > 0
    }
}

/// Detailed token budget breakdown computed for conversation history selection.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct HistoryBudgetBreakdown {
    pub available_tokens: usize,
    pub prompt_budget: usize,
    pub tool_overhead_tokens: usize,
    pub template_overhead_tokens: usize,
    pub system_tokens: usize,
    pub user_tokens: usize,
    pub reserved: usize,
}

/// Simple LLM chat interface.
///
/// This is a lightweight wrapper around LLM runtime with concurrency limiting.
/// It can operate in two modes:
/// 1. Direct runtime mode - Uses a manually set LLM runtime (backward compatible)
/// 2. Instance manager mode - Uses LlmBackendInstanceManager for dynamic backend switching
#[derive(Clone)]
pub struct LlmInterface {
    /// The LLM runtime backend (used in direct mode, stored as Arc for compatibility).
    llm: Arc<RwLock<Option<Arc<dyn LlmRuntime>>>>,
    /// Optional instance manager for dynamic backend switching.
    instance_manager: Option<Arc<LlmBackendInstanceManager>>,
    /// Model name.
    model: Arc<RwLock<Option<String>>>,
    /// Temperature.
    temperature: f32,
    /// Top-p sampling.
    top_p: f32,
    /// Top-k sampling (0 = disabled).
    top_k: usize,
    /// Max tokens.
    max_tokens: usize,
    /// Default system prompt (wrapped for dynamic updates).
    system_prompt: Arc<RwLock<String>>,
    /// Session-scoped suffix appended by the streaming chat prompt builder
    /// (page-scoped focus). Kept separate from `system_prompt` — the
    /// streaming builder assembles its own slim-template prompt and only
    /// injects this suffix, never the full legacy prompt.
    system_prompt_suffix: Arc<RwLock<Option<String>>>,
    /// Tool definitions for function calling.
    tool_definitions: Arc<RwLock<Vec<neomind_core::llm::backend::ToolDefinition>>>,
    /// System prompt cache to avoid rebuilding on every request.
    /// Stores (tools_hash, prompt) to invalidate when tools change.
    system_prompt_cache: Arc<RwLock<Option<(String, String)>>>,
    /// Hash of cached tool definitions for invalidation.
    cached_tools_hash: Arc<RwLock<Option<String>>>,
    /// Concurrency limiter.
    limiter: ConcurrencyLimiter,
    /// Whether to use instance manager for runtime retrieval.
    use_instance_manager: Arc<AtomicUsize>,
    /// Whether thinking mode is enabled (for direct mode when not using instance manager).
    /// Defaults to false for faster responses.
    thinking_enabled: Arc<RwLock<Option<bool>>>,
    /// Optional per-turn upper cap on per-round reasoning tokens.
    reasoning_budget_cap: Arc<RwLock<Option<i32>>>,
    /// Optional per-turn upper cap on output tokens (`GenerationParams.max_tokens`).
    max_tokens_cap: Arc<RwLock<Option<usize>>>,
    backend_defaults: Arc<RwLock<Option<BackendRequestDefaults>>>,
    temperature_override: Arc<RwLock<Option<f32>>>,
    /// Last prompt token count from the most recent stream response.
    /// Updated in-band when the stream completes.
    last_prompt_tokens: Arc<tokio::sync::Mutex<Option<u32>>>,
    /// Last finish reason reported by the most recent stream response (e.g.
    /// `FinishReason::Length` on token-limit truncation).
    last_finish_reason: Arc<tokio::sync::Mutex<Option<neomind_core::llm::backend::FinishReason>>>,
    /// Structured tool calls emitted directly via `StreamEvent::ToolCall`
    /// during the most recent `generate_stream_events` call (`P2-1`).
    last_stream_tool_calls: Arc<tokio::sync::Mutex<Vec<crate::agent::ToolCall>>>,
    /// Last *raw* (uncalibrated) full-prompt estimate paired with the next
    /// measured `prompt_eval` observation (S3-3 EWMA calibration).
    last_raw_prompt_estimate: Arc<tokio::sync::Mutex<Option<usize>>>,
    /// Calibrated estimate for the most recently dispatched stream prompt.
    last_dispatched_calibrated_estimate: Arc<std::sync::atomic::AtomicUsize>,
    /// Per backend/model EWMA correction factors for prompt token estimates.
    prompt_calibration:
        Arc<tokio::sync::RwLock<crate::agent::token_calibration::PromptTokenCalibration>>,
    /// Sticky turn-level flag: true once any request attempt in this turn
    /// actually omitted history. Later zero-drop requests must NOT clear it
    /// until [`Self::take_truncation_snapshot`] at turn end (WS tip +
    /// auto-summarize gate).
    history_truncated: Arc<std::sync::atomic::AtomicBool>,
    /// Outer context-window eviction counts staged by `build_for_llm` /
    /// `prepare_turn_history_and_budget` immediately before the next LLM call.
    /// Consumed when that LLM request records its per-request snapshot.
    pending_outer_truncation: Arc<std::sync::Mutex<(usize, usize)>>,
    /// Per-request structured truncation snapshot for the most recent LLM
    /// request attempt (overwritten each request / overflow retry) — including
    /// zero-drop attempts.
    last_truncation: Arc<std::sync::Mutex<Option<TruncationSnapshot>>>,
    /// Last request attempt in this turn that actually omitted history
    /// (`total_dropped() > 0`). Persists across later zero-drop requests so
    /// the end tip / auto-summarize still report the omit counts + usage.
    last_omit_truncation: Arc<std::sync::Mutex<Option<TruncationSnapshot>>>,
    /// Set when the streaming context window (outer builder) evicted the
    /// newest complete tool group under hard budget. The inner history
    /// selector inspects the ALREADY-TRIMMED window, so its survives-check
    /// would vacuously pass; the assemble gate consumes this flag (only on
    /// tool-capable requests) to refuse tools instead of continuing a
    /// feedback-less tool loop.
    history_window_dropped_latest_feedback: Arc<std::sync::atomic::AtomicBool>,
    /// Set when outer hard-budget ran its one auto-recover and still could not
    /// keep latest tool feedback. End-of-turn summarization may force-compact
    /// even when the billed meter is missing/implausible (T4: usage_known=false).
    hard_budget_auto_recover_exhausted: Arc<std::sync::atomic::AtomicBool>,
    /// Last desensitized prompt archive recorded at the final LLM send
    /// boundary (roles/lengths/hashes/budget + tool-feedback survival).
    /// No auth headers / raw secrets. Take/peek for failure forensics.
    last_prompt_archive:
        Arc<tokio::sync::Mutex<Option<crate::agent::prompt_capture::DesensitizedPromptArchive>>>,
    /// Global timezone for time-aware prompts (IANA format, e.g., "Asia/Shanghai").
    /// Loaded from settings and used for all time-related context.
    global_timezone: Arc<RwLock<Option<String>>>,
    /// Skill registry for scenario-driven prompt injection.
    skill_registry: Arc<RwLock<Option<crate::skills::SharedSkillRegistry>>>,
    /// Transient skill context: skill tool results injected into system prompt during current turn.
    /// Cleared at the start of each new user message. Not stored in session history.
    /// Deduplicates by skill id so loading the same skill N times in a turn only appends once
    /// (preserves full body on first legitimate load).
    skill_context: Arc<RwLock<TransientSkillContext>>,
    /// Transient image-delegation prompt: when the active model is text-only
    /// but a vision companion described the images, this holds the FULL
    /// prompt (original message + descriptions) for the LLM while history
    /// keeps the ORIGINAL message + image attachments for display. One-shot
    /// (take semantics) — consumed by the multimodal stream/turn entry.
    /// Captions are also staged (parallel order) for persistence onto
    /// [`AgentMessageImage::caption`].
    image_delegation_prompt: Arc<RwLock<Option<String>>>,
    /// Parallel captions from the latest companion delegation (take semantics).
    image_delegation_captions: Arc<RwLock<Option<Vec<String>>>>,
    /// Per-turn session image album block (relative `/api/images/…` only).
    session_album_prompt: Arc<RwLock<Option<String>>>,
    /// Per-turn distilled session trajectory prompt block for skill authoring turns.
    skill_distill_prompt: Arc<RwLock<Option<String>>>,
    /// Pinned skill IDs selected by the user for this session.
    /// These skills are injected as full guides (not just hints) into the system prompt.
    pinned_skills: Arc<RwLock<Vec<String>>>,
    /// Cross-turn TaskState prompt section (goal / confirmed / next). Set by
    /// stream entry from `AgentInternalState.task_state.to_prompt_section()`.
    task_state_prompt: Arc<RwLock<Option<String>>>,
    /// Optional capability index providing live `### System State` device-type
    /// counts and `NEOMIND_BOUNDARY_RULES` inside `[Turn Context]` (never `messages[0]`).
    capability_index: Arc<RwLock<Option<Arc<crate::prompts::CapabilityIndex>>>>,
    /// Timestamp pinned at the start of a user turn so multi-round ReAct calls
    /// within the same turn emit an identical `## Current time` tail and keep
    /// llama.cpp KV-prefix cache hot.
    turn_timestamp: Arc<RwLock<Option<chrono::DateTime<chrono::Utc>>>>,
    /// `[Turn Context]` captured on Round 1 of a turn so subsequent ReAct rounds
    /// on `llama.cpp` native-tool backends replay the exact same `[Turn Context]`
    /// before Round 1's user message (strict append-only KV prefix, avoiding
    /// SWA cache rollbacks on models like `sparkx2.6` with `sliding_window=512`).
    pinned_turn_context: Arc<RwLock<Option<Option<String>>>>,
}

fn format_non_builtin_skills_catalog(
    skills: &[&crate::skills::Skill],
    pinned_ids: &[String],
) -> String {
    use crate::skills::types::SkillOrigin;

    let mut items: Vec<&crate::skills::Skill> = skills
        .iter()
        .copied()
        .filter(|s| {
            matches!(
                s.metadata.origin,
                SkillOrigin::User | SkillOrigin::Extension
            ) && !pinned_ids.iter().any(|p| p == &s.metadata.id)
        })
        .collect();
    if items.is_empty() {
        return String::new();
    }
    items.sort_by(|a, b| {
        let rank = |origin: &SkillOrigin| match origin {
            SkillOrigin::User => 0u8,
            SkillOrigin::Extension => 1u8,
            SkillOrigin::Builtin => 2u8,
        };
        rank(&a.metadata.origin)
            .cmp(&rank(&b.metadata.origin))
            .then_with(|| b.metadata.priority.cmp(&a.metadata.priority))
            .then_with(|| a.metadata.id.cmp(&b.metadata.id))
    });

    const MAX_ENTRIES: usize = 8;
    const MAX_DESC_CHARS: usize = 120;
    let total = items.len();
    let mut lines = vec![
        "### Installed Extension & User Skills".to_string(),
        "Load via `skill(action=\"load\", id=\"<id>\")` when a task matches:".to_string(),
    ];
    for skill in items.into_iter().take(MAX_ENTRIES) {
        let raw_desc = if skill.metadata.summary.trim().is_empty() {
            skill.metadata.description.as_str()
        } else {
            skill.metadata.summary.as_str()
        };
        let collapsed = raw_desc.split_whitespace().collect::<Vec<_>>().join(" ");
        let desc = if collapsed.chars().count() > MAX_DESC_CHARS {
            let mut s: String = collapsed.chars().take(MAX_DESC_CHARS).collect();
            s.push_str("...");
            s
        } else {
            collapsed
        };
        if desc.is_empty() {
            lines.push(format!("- {}", skill.metadata.id));
        } else {
            lines.push(format!("- {}: {}", skill.metadata.id, desc));
        }
    }
    if total > MAX_ENTRIES {
        lines.push(format!(
            "- ... (+{} more via skill search)",
            total - MAX_ENTRIES
        ));
    }
    lines.join("\n")
}

impl LlmInterface {
    /// Resolve the thinking control for a request.
    ///
    /// Priority: local override (bool) > active instance's `thinking_effort`
    /// (unified) > instance's legacy `thinking_enabled` (bool) > model default.
    pub(crate) async fn resolve_thinking_control(
        &self,
    ) -> (Option<bool>, Option<neomind_core::ThinkingEffort>) {
        let local_thinking = *self.thinking_enabled.read().await;
        if let Some(local) = local_thinking
            && (local || !self.active_thinking_is_integral().await)
        {
            // A local override pins both: effort derives from the bool,
            // except disabling thinking on integral-thinking models (e.g. LFM2.5).
            return (
                Some(local),
                Some(neomind_core::ThinkingEffort::from_bool(local)),
            );
        }
        if let Some(defaults) = self.backend_defaults.read().await.as_ref() {
            return defaults.thinking;
        }
        if self.uses_instance_manager()
            && let Some(manager) = &self.instance_manager
            && let Some(inst) = manager.get_active_instance()
        {
            return (Some(inst.thinking_enabled), inst.thinking_effort);
        }
        (None, None)
    }

    /// Whether the active backend instance is an integral-thinking model whose
    /// thinking cannot be turned off (e.g. LFM2.5).
    ///
    /// Prefer the backend bound to this session, then its instance manager.
    /// Legacy unbound interfaces fall back to the global builtin instance.
    /// A different globally active model must not change a bound session.
    async fn active_thinking_is_integral(&self) -> bool {
        if let Some(defaults) = self.backend_defaults.read().await.as_ref() {
            return defaults.thinking_is_integral;
        }
        if let Some(manager) = &self.instance_manager {
            return manager
                .get_active_instance()
                .is_some_and(|inst| inst.is_builtin && inst.thinking_is_integral);
        }
        match crate::get_instance_manager()
            .ok()
            .and_then(|m| m.get_active_instance())
        {
            Some(inst) => inst.is_builtin && inst.thinking_is_integral,
            None => false,
        }
    }

    /// Resolve the effective thinking control for a call, combining the
    /// local/instance resolution with the per-call `thinking_override`.
    ///
    /// For integral-thinking models (e.g. LFM2.5) the per-call override is
    /// IGNORED so non-chat calls (summarization, post-tool rounds) don't force
    /// thinking off — the model cannot disable it, so forcing `false` would
    /// waste the call. All other models keep the existing behavior: the
    /// override wins when present, pinning both `thinking_enabled` and the
    /// derived `thinking_effort`.
    async fn effective_thinking_control(
        &self,
        thinking_override: Option<bool>,
    ) -> (Option<bool>, Option<neomind_core::ThinkingEffort>) {
        let (enabled, effort) = self.resolve_thinking_control().await;
        // Backends prefer effort. Keep the legacy boolean consistent with it.
        let resolved = (
            effort
                .map(|e| e != neomind_core::ThinkingEffort::None)
                .or(enabled),
            effort,
        );
        if self.active_thinking_is_integral().await {
            resolved
        } else if let Some(ov) = thinking_override {
            (Some(ov), Some(neomind_core::ThinkingEffort::from_bool(ov)))
        } else {
            resolved
        }
    }

    /// Create a new LLM interface.
    pub fn new(config: ChatConfig) -> Self {
        let concurrent_limit = config.concurrent_limit;
        Self {
            llm: Arc::new(RwLock::new(None)),
            instance_manager: None,
            model: Arc::new(RwLock::new(Some(config.model))),
            temperature: config.temperature,
            top_p: config.top_p,
            top_k: config.top_k,
            max_tokens: config.max_tokens,
            system_prompt: Arc::new(RwLock::new("You are a helpful AI assistant.".to_string())),
            system_prompt_suffix: Arc::new(RwLock::new(None)),
            tool_definitions: Arc::new(RwLock::new(Vec::new())),
            system_prompt_cache: Arc::new(RwLock::new(None)),
            cached_tools_hash: Arc::new(RwLock::new(None)),
            limiter: ConcurrencyLimiter::new(concurrent_limit),
            use_instance_manager: Arc::new(AtomicUsize::new(0)),
            thinking_enabled: Arc::new(RwLock::new(
                neomind_storage::AgentDefaults::get().default_thinking_enabled,
            )), // Use backend default (from storage)
            reasoning_budget_cap: Arc::new(RwLock::new(None)),
            max_tokens_cap: Arc::new(RwLock::new(None)),
            backend_defaults: Arc::new(RwLock::new(None)),
            temperature_override: Arc::new(RwLock::new(None)),
            last_prompt_tokens: Arc::new(tokio::sync::Mutex::new(None)),
            last_finish_reason: Arc::new(tokio::sync::Mutex::new(None)),
            last_stream_tool_calls: Arc::new(tokio::sync::Mutex::new(Vec::new())),
            last_raw_prompt_estimate: Arc::new(tokio::sync::Mutex::new(None)),
            last_dispatched_calibrated_estimate: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
            prompt_calibration: Arc::new(tokio::sync::RwLock::new(
                crate::agent::token_calibration::PromptTokenCalibration::new(),
            )),
            history_truncated: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            pending_outer_truncation: Arc::new(std::sync::Mutex::new((0, 0))),
            last_truncation: Arc::new(std::sync::Mutex::new(None)),
            last_omit_truncation: Arc::new(std::sync::Mutex::new(None)),
            history_window_dropped_latest_feedback: Arc::new(std::sync::atomic::AtomicBool::new(
                false,
            )),
            hard_budget_auto_recover_exhausted: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            last_prompt_archive: Arc::new(tokio::sync::Mutex::new(None)),
            global_timezone: Arc::new(RwLock::new(None)), // Will be loaded from settings
            skill_registry: Arc::new(RwLock::new(None)),
            skill_context: Arc::new(RwLock::new(TransientSkillContext::default())),
            image_delegation_prompt: Arc::new(RwLock::new(None)),
            image_delegation_captions: Arc::new(RwLock::new(None)),
            session_album_prompt: Arc::new(RwLock::new(None)),
            skill_distill_prompt: Arc::new(RwLock::new(None)),
            pinned_skills: Arc::new(RwLock::new(Vec::new())),
            task_state_prompt: Arc::new(RwLock::new(None)),
            turn_timestamp: Arc::new(RwLock::new(None)),
            pinned_turn_context: Arc::new(RwLock::new(None)),
            capability_index: Arc::new(RwLock::new(None)),
        }
    }

    /// Create a new LLM interface with instance manager integration.
    pub fn with_instance_manager(
        config: ChatConfig,
        manager: Arc<LlmBackendInstanceManager>,
    ) -> Self {
        let concurrent_limit = config.concurrent_limit;
        Self {
            llm: Arc::new(RwLock::new(None)),
            instance_manager: Some(manager),
            model: Arc::new(RwLock::new(Some(config.model))),
            temperature: config.temperature,
            top_p: config.top_p,
            top_k: config.top_k,
            max_tokens: config.max_tokens,
            system_prompt: Arc::new(RwLock::new("You are a helpful AI assistant.".to_string())),
            system_prompt_suffix: Arc::new(RwLock::new(None)),
            tool_definitions: Arc::new(RwLock::new(Vec::new())),
            system_prompt_cache: Arc::new(RwLock::new(None)),
            cached_tools_hash: Arc::new(RwLock::new(None)),
            limiter: ConcurrencyLimiter::new(concurrent_limit),
            use_instance_manager: Arc::new(AtomicUsize::new(1)),
            thinking_enabled: Arc::new(RwLock::new(
                neomind_storage::AgentDefaults::get().default_thinking_enabled,
            )), // Will use instance manager setting
            reasoning_budget_cap: Arc::new(RwLock::new(None)),
            max_tokens_cap: Arc::new(RwLock::new(None)),
            backend_defaults: Arc::new(RwLock::new(None)),
            temperature_override: Arc::new(RwLock::new(None)),
            last_prompt_tokens: Arc::new(tokio::sync::Mutex::new(None)),
            last_finish_reason: Arc::new(tokio::sync::Mutex::new(None)),
            last_stream_tool_calls: Arc::new(tokio::sync::Mutex::new(Vec::new())),
            last_raw_prompt_estimate: Arc::new(tokio::sync::Mutex::new(None)),
            last_dispatched_calibrated_estimate: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
            prompt_calibration: Arc::new(tokio::sync::RwLock::new(
                crate::agent::token_calibration::PromptTokenCalibration::new(),
            )),
            history_truncated: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            pending_outer_truncation: Arc::new(std::sync::Mutex::new((0, 0))),
            last_truncation: Arc::new(std::sync::Mutex::new(None)),
            last_omit_truncation: Arc::new(std::sync::Mutex::new(None)),
            history_window_dropped_latest_feedback: Arc::new(std::sync::atomic::AtomicBool::new(
                false,
            )),
            hard_budget_auto_recover_exhausted: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            last_prompt_archive: Arc::new(tokio::sync::Mutex::new(None)),
            global_timezone: Arc::new(RwLock::new(None)), // Will be loaded from settings
            skill_registry: Arc::new(RwLock::new(None)),
            skill_context: Arc::new(RwLock::new(TransientSkillContext::default())),
            image_delegation_prompt: Arc::new(RwLock::new(None)),
            image_delegation_captions: Arc::new(RwLock::new(None)),
            session_album_prompt: Arc::new(RwLock::new(None)),
            skill_distill_prompt: Arc::new(RwLock::new(None)),
            pinned_skills: Arc::new(RwLock::new(Vec::new())),
            task_state_prompt: Arc::new(RwLock::new(None)),
            turn_timestamp: Arc::new(RwLock::new(None)),
            pinned_turn_context: Arc::new(RwLock::new(None)),
            capability_index: Arc::new(RwLock::new(None)),
        }
    }

    /// Attach a [`crate::prompts::CapabilityIndex`] so live device-type counts
    /// and `NEOMIND_BOUNDARY_RULES` are surfaced inside `[Turn Context]` without
    /// mutating the static `messages[0]` KV prefix.
    pub async fn set_capability_index(&self, index: Arc<crate::prompts::CapabilityIndex>) {
        *self.capability_index.write().await = Some(index);
    }

    /// Attach a [`crate::prompts::CapabilityIndex`] via builder syntax.
    pub fn with_capability_index(self, index: Arc<crate::prompts::CapabilityIndex>) -> Self {
        Self {
            capability_index: Arc::new(RwLock::new(Some(index))),
            ..self
        }
    }

    /// Set the thinking mode for direct LLM usage (when not using instance manager).
    pub async fn set_thinking_enabled(&self, enabled: bool) {
        *self.thinking_enabled.write().await = Some(enabled);
    }

    /// Get the thinking mode setting.
    pub async fn get_thinking_enabled(&self) -> Option<bool> {
        *self.thinking_enabled.read().await
    }

    /// Restore the thinking mode to a previously-saved state (including None).
    /// Used in save/restore patterns (e.g. summarization temporarily disables thinking).
    pub async fn restore_thinking_enabled(&self, enabled: Option<bool>) {
        *self.thinking_enabled.write().await = enabled;
    }

    /// Set an optional per-turn upper cap on per-round reasoning tokens.
    pub async fn set_reasoning_budget_cap(&self, cap: Option<i32>) {
        *self.reasoning_budget_cap.write().await = cap.filter(|&c| c > 0);
    }

    /// Get the current per-turn reasoning token cap, if any.
    pub async fn get_reasoning_budget_cap(&self) -> Option<i32> {
        *self.reasoning_budget_cap.read().await
    }

    /// Set an optional per-turn output token cap (`GenerationParams.max_tokens`).
    pub async fn set_max_tokens_cap(&self, cap: Option<usize>) {
        *self.max_tokens_cap.write().await = cap.filter(|&c| c > 0);
    }

    /// Get the current per-turn output token cap, if any.
    pub async fn get_max_tokens_cap(&self) -> Option<usize> {
        *self.max_tokens_cap.read().await
    }

    /// Take the last prompt token count from the most recent stream response.
    /// Returns the value and resets it to None.
    pub async fn peek_last_prompt_tokens(&self) -> Option<u32> {
        *self.last_prompt_tokens.lock().await
    }

    pub async fn take_last_prompt_tokens(&self) -> Option<u32> {
        self.last_prompt_tokens.lock().await.take()
    }

    /// Take and clear the most recent stream finish reason (if reported).
    pub async fn take_last_finish_reason(
        &self,
    ) -> Option<neomind_core::llm::backend::FinishReason> {
        self.last_finish_reason.lock().await.take()
    }

    /// Take and clear structured tool calls collected from `StreamEvent::ToolCall` (`P2-1`).
    pub async fn take_last_stream_tool_calls(&self) -> Vec<crate::agent::ToolCall> {
        std::mem::take(&mut *self.last_stream_tool_calls.lock().await)
    }

    /// Whether the active runtime supports native tool/function calling
    /// (as opposed to text-based JSON-array tool fallback).
    pub async fn supports_native_tools(&self) -> bool {
        if let Ok(runtime) = self.get_runtime().await {
            return runtime.capabilities().function_calling;
        }
        if self.uses_instance_manager()
            && let Some(manager) = &self.instance_manager
            && let Some(instance) = manager.get_active_instance()
        {
            return instance.capabilities.supports_tools;
        }
        false
    }

    /// Whether the active runtime honors per-request `reasoning_budget: 0` while
    /// preserving full prompt + tool prefix + thinking state (`llamacpp`).
    pub(crate) async fn supports_kv_preserving_summary(&self) -> bool {
        if self.tool_definitions.read().await.is_empty() {
            return false;
        }
        let Ok(runtime) = self.get_runtime().await else {
            return false;
        };
        if !runtime.capabilities().function_calling {
            return false;
        }
        runtime.backend_id().as_str() == "llamacpp"
    }

    /// Cloud/API backends that honor native `ToolChoice::None` while keeping tools
    /// in the request, without KV-preserving `reasoning_budget: 0` (currently
    /// `llamacpp`) and excluding `ollama` (which ignores `ToolChoice::None`).
    async fn supports_cloud_tool_choice_none(&self) -> bool {
        if self.tool_definitions.read().await.is_empty()
            || self.supports_kv_preserving_summary().await
        {
            return false;
        }
        let Ok(runtime) = self.get_runtime().await else {
            return false;
        };
        runtime.capabilities().function_calling && runtime.backend_id().as_str() != "ollama"
    }

    /// Whether the active runtime is a prefix-sensitive RKNN3 endpoint where KV
    /// checkpoints and direct KV rewind are unavailable, requiring strict
    /// append-only prompt growth across ReAct rounds and turns.
    pub(crate) async fn is_rknn3_append_only(&self) -> bool {
        let Ok(runtime) = self.get_runtime().await else {
            return false;
        };
        runtime.backend_id().as_str() == "llamacpp"
            && runtime.capabilities().function_calling
            && runtime.is_rknn3()
    }

    /// Whether the active runtime supports strict append-only native tool
    /// follow-up rounds (`[System, ...history]` ending directly on `role: "tool"`
    /// with Round 1's `[Turn Context]` pinned before `User_R1`).
    ///
    /// Covers both RKNN3 and local `llama-server` native-tool runtimes (avoiding
    /// large ephemeral tail churn that forces SWA models like `sparkx2.6` to
    /// rewind thousands of cached KV tokens on every ReAct round).
    pub(crate) async fn uses_append_only_tool_followup(&self) -> bool {
        let Ok(runtime) = self.get_runtime().await else {
            return false;
        };
        runtime.backend_id().as_str() == "llamacpp" && runtime.capabilities().function_calling
    }

    /// Extract only textual parts of a message, omitting synthetic `[Image: ...]`
    /// markers appended by `Content::as_text()` for multimodal `Content::Parts`.
    fn message_text_without_image_markers(content: &neomind_core::message::Content) -> String {
        match content {
            neomind_core::message::Content::Text(s) => s.clone(),
            neomind_core::message::Content::Parts(parts) => parts
                .iter()
                .filter_map(|p| match p {
                    neomind_core::message::ContentPart::Text { text } => Some(text.as_str()),
                    _ => None,
                })
                .collect::<Vec<_>>()
                .join("\n"),
        }
    }

    /// For local (non-RKNN3) `llama.cpp` native-tool runtimes that omit the
    /// ephemeral `"Original user request"` tail to keep SWA KV-cache hot, attach
    /// a compact immutable goal+language anchor onto the final tool result of
    /// each contiguous tool-result batch.
    ///
    /// Each anchor depends solely on the preceding user turn in `msgs` and the
    /// batch boundary, so earlier rounds' anchors stay byte-identical on all
    /// subsequent rounds (100% KV-prefix reuse) while keeping the user's request
    /// and language inside a 512-token sliding attention window.
    fn annotate_append_only_tool_groups_with_goal_anchor(msgs: &mut [Message]) {
        fn is_tool_result(m: &Message) -> bool {
            m.role == neomind_core::MessageRole::Tool || m.native_tool_role_name.is_some()
        }

        let len = msgs.len();
        let mut current_user_goal: Option<String> = None;
        let mut session_prefers_chinese = false;

        for idx in 1..len {
            let is_tool = is_tool_result(&msgs[idx]);
            if !is_tool {
                if msgs[idx].role == neomind_core::MessageRole::User {
                    let text = Self::message_text_without_image_markers(&msgs[idx].content);
                    let trimmed = text.trim();
                    if !trimmed.starts_with("[Turn Context]") {
                        if trimmed.is_empty() {
                            // New user turn with image-only attachment: clear prior turn's goal
                            // so Turn 1's unrelated request never bleeds onto Turn 2 tool results.
                            current_user_goal = None;
                        } else {
                            if crate::agent::text_prefers_chinese(trimmed) {
                                session_prefers_chinese = true;
                            }
                            current_user_goal = Some(trimmed.to_string());
                        }
                    }
                }
                continue;
            }

            let is_last_in_batch = idx + 1 == len || !is_tool_result(&msgs[idx + 1]);
            if !is_last_in_batch {
                continue;
            }
            let Some(ref raw_goal) = current_user_goal else {
                continue;
            };
            let collapsed: String = raw_goal.split_whitespace().collect::<Vec<_>>().join(" ");
            if collapsed.is_empty() {
                continue;
            }
            let clipped = if collapsed.chars().count() > 140 {
                let head: String = collapsed.chars().take(140).collect();
                format!("{head}…")
            } else {
                collapsed.clone()
            };
            let lang_hint = if crate::agent::text_prefers_chinese(&collapsed) {
                "reply in Chinese"
            } else if collapsed.is_ascii()
                && collapsed.chars().any(|c| c.is_ascii_alphabetic())
                && (!session_prefers_chinese || collapsed.split_whitespace().count() >= 4)
            {
                "reply in English"
            } else if session_prefers_chinese {
                "reply in Chinese"
            } else {
                "match user language"
            };
            let anchor = format!("\n\n[User request ({lang_hint}): {clipped}]");

            match &mut msgs[idx].content {
                neomind_core::message::Content::Text(text) => {
                    if !text.ends_with(&anchor) {
                        text.push_str(&anchor);
                    }
                }
                neomind_core::message::Content::Parts(parts) => {
                    let already = parts.last().is_some_and(|p| match p {
                        neomind_core::message::ContentPart::Text { text } => {
                            text.ends_with(&anchor)
                        }
                        _ => false,
                    });
                    if !already {
                        parts.push(neomind_core::message::ContentPart::Text { text: anchor });
                    }
                }
            }
        }
    }

    /// Clear any `[Turn Context]` snapshot pinned from a previous user turn.
    pub async fn clear_pinned_turn_context(&self) {
        *self.pinned_turn_context.write().await = None;
    }

    /// Remember the raw (uncalibrated) prompt estimate for the next measured
    /// `prompt_eval` observation (S3-3), plus its calibrated counterpart.
    pub async fn note_raw_prompt_estimate(&self, estimated: usize) {
        *self.last_raw_prompt_estimate.lock().await = Some(estimated);
        let calibrated = crate::agent::token_calibration::apply_calibration(
            estimated,
            self.prompt_calibration_factor().await,
        );
        self.last_dispatched_calibrated_estimate
            .store(calibrated, std::sync::atomic::Ordering::Relaxed);
    }

    /// Calibrated prompt token estimate of the most recently dispatched request.
    pub fn last_calibrated_prompt_estimate(&self) -> Option<usize> {
        let v = self
            .last_dispatched_calibrated_estimate
            .load(std::sync::atomic::Ordering::Relaxed);
        (v > 0).then_some(v)
    }

    /// Estimate raw JSON schema tokens for the tool definitions actually attached
    /// to an outbound `LlmInput` (matching `estimate_prompt_breakdown_for_turn`).
    pub(crate) fn estimate_tools_input_tokens(
        tools: Option<&[neomind_core::llm::backend::ToolDefinition]>,
    ) -> usize {
        let Some(tools) = tools else {
            return 0;
        };
        tools
            .iter()
            .map(|t| {
                let json = serde_json::json!({
                    "type": "function",
                    "function": {
                        "name": t.name,
                        "description": t.description,
                        "parameters": t.parameters,
                    }
                });
                crate::agent::tokenizer::estimate_json_schema_tokens(&json.to_string())
            })
            .sum()
    }

    /// Estimate total raw prompt tokens (messages + images + attached tools)
    /// for pairing against backend `prompt_eval` counts in S3-3 EWMA calibration.
    #[allow(dead_code)]
    pub(crate) fn estimate_raw_prompt_tokens_with_tools(
        messages: &[Message],
        tools: Option<&[neomind_core::llm::backend::ToolDefinition]>,
        max_ctx: usize,
    ) -> usize {
        Self::estimate_raw_prompt_tokens_with_tools_and_replay(messages, tools, max_ctx, false)
    }

    pub(crate) fn estimate_raw_prompt_tokens_with_tools_and_replay(
        messages: &[Message],
        tools: Option<&[neomind_core::llm::backend::ToolDefinition]>,
        max_ctx: usize,
        replay_reasoning: bool,
    ) -> usize {
        let msg_tokens = crate::agent::tokenizer::estimate_prompt_tokens_with_image_cost_and_replay(
            messages,
            "",
            "",
            crate::agent::tokenizer::image_token_estimate(max_ctx),
            replay_reasoning,
        );
        msg_tokens.saturating_add(Self::estimate_tools_input_tokens(tools))
    }

    async fn calibration_key_now(&self) -> String {
        let backend = self.bound_backend_id().await;
        let model = self.model.read().await.clone();
        crate::agent::token_calibration::calibration_key(backend.as_deref(), model.as_deref())
    }

    /// Current EWMA calibration factor for the active backend/model.
    pub async fn prompt_calibration_factor(&self) -> f64 {
        let key = self.calibration_key_now().await;
        self.prompt_calibration.read().await.factor(&key)
    }

    /// Fold a measured `prompt_eval` into the EWMA factor (does not touch
    /// `last_prompt_tokens` — stream paths own that meter).
    pub async fn observe_prompt_calibration(&self, measured: u32) {
        if !neomind_core::plausible_prompt_token_meter(measured) {
            return;
        }
        let estimated = self.last_raw_prompt_estimate.lock().await.take();
        let Some(estimated) = estimated.filter(|e| *e > 0) else {
            return;
        };
        let key = self.calibration_key_now().await;
        let factor =
            self.prompt_calibration
                .write()
                .await
                .observe(&key, measured as f64, estimated as f64);
        tracing::debug!(
            %key,
            measured,
            estimated,
            factor,
            "Updated prompt-token EWMA calibration"
        );
    }

    /// Record a measured prompt token count and update EWMA calibration.
    pub async fn record_measured_prompt_tokens(&self, measured: u32) {
        *self.last_prompt_tokens.lock().await = Some(measured);
        self.observe_prompt_calibration(measured).await;
    }

    /// Calibrated ContextUsage breakdown that never exceeds measured total.
    pub async fn calibrated_context_breakdown(
        &self,
        measured_prompt: u32,
        has_user_images: bool,
    ) -> (usize, usize) {
        let (sys, tools) = self
            .estimate_prompt_breakdown_for_turn(has_user_images)
            .await;
        crate::agent::token_calibration::fit_breakdown_to_measured(sys, tools, measured_prompt)
    }

    /// Commit a per-attempt truncation snapshot.
    ///
    /// Always overwrites the current-attempt slot (`last_truncation`). When the
    /// attempt actually omitted history, also refreshes the sticky turn-level
    /// omit snapshot and sets `history_truncated`. Zero-drop attempts leave the
    /// sticky omit + flag untouched so a later untruncated request cannot erase
    /// an earlier omit for the end tip / auto-summarize gate.
    fn commit_truncation_snapshot(&self, snap: TruncationSnapshot) {
        let truncated = snap.has_truncation();
        if let Ok(mut last) = self.last_truncation.lock() {
            *last = Some(snap.clone());
        }
        if truncated {
            if let Ok(mut omit) = self.last_omit_truncation.lock() {
                *omit = Some(snap);
            }
            self.history_truncated
                .store(true, std::sync::atomic::Ordering::SeqCst);
        }
    }

    /// Bind a plausible measured `prompt_tokens` meter onto the current
    /// attempt snapshot, and mirror it onto the sticky omit snapshot when that
    /// omit is still the current attempt (so the end tip reports usage from
    /// the omit that actually dropped history).
    fn bind_measured_prompt_tokens(&self, tokens: u32) {
        if !neomind_core::plausible_prompt_token_meter(tokens) {
            return;
        }
        let mut current_is_omit = false;
        if let Ok(mut guard) = self.last_truncation.lock()
            && let Some(snap) = guard.as_mut()
        {
            snap.measured_prompt_tokens = Some(tokens);
            current_is_omit = snap.has_truncation();
        }
        if current_is_omit
            && let Ok(mut omit) = self.last_omit_truncation.lock()
            && let Some(snap) = omit.as_mut()
        {
            snap.measured_prompt_tokens = Some(tokens);
        }
    }

    /// Stage outer context-window eviction counts right before an LLM request.
    /// Updates `last_truncation` immediately (so callers inspecting after
    /// `build_for_llm` without an LLM call still see it) AND stages the counts
    /// for the imminent inner `select_history_for_prompt` call to merge.
    pub fn record_outer_truncation(&self, outer_dropped: usize, estimated_before: usize) {
        if let Ok(mut pending) = self.pending_outer_truncation.lock() {
            *pending = (outer_dropped, estimated_before);
        }
        self.commit_truncation_snapshot(TruncationSnapshot {
            outer_dropped,
            inner_dropped: 0,
            estimated_before,
            measured_prompt_tokens: None,
        });
    }

    /// Record the per-request truncation snapshot at the inner selection
    /// boundary, combining any staged outer drop with `inner_dropped` and
    /// overwriting the current-attempt snapshot (not the sticky omit).
    fn record_request_truncation(&self, inner_dropped: usize, inner_estimated_before: usize) {
        let (outer_dropped, outer_estimated_before) = self
            .pending_outer_truncation
            .lock()
            .map(|mut p| std::mem::take(&mut *p))
            .unwrap_or((0, 0));
        self.commit_truncation_snapshot(TruncationSnapshot {
            outer_dropped,
            inner_dropped,
            estimated_before: outer_estimated_before.max(inner_estimated_before),
            measured_prompt_tokens: None,
        });
    }

    /// Take (read-and-clear) the turn-level truncation snapshot at turn end.
    /// Prefers the sticky last-omit snapshot when any request in the turn
    /// dropped history; otherwise returns the latest (possibly zero-drop)
    /// attempt. Also clears `history_truncated` and any stale pending outer.
    pub fn take_truncation_snapshot(&self) -> Option<TruncationSnapshot> {
        if let Ok(mut pending) = self.pending_outer_truncation.lock() {
            *pending = (0, 0);
        }
        let flag = self
            .history_truncated
            .swap(false, std::sync::atomic::Ordering::SeqCst);
        let omit = self
            .last_omit_truncation
            .lock()
            .ok()
            .and_then(|mut g| g.take());
        let last = self.last_truncation.lock().ok().and_then(|mut g| g.take());
        match (omit, last) {
            (Some(o), _) => Some(o),
            (None, Some(l)) => Some(l),
            (None, None) if flag => Some(TruncationSnapshot {
                outer_dropped: 1,
                inner_dropped: 0,
                estimated_before: 0,
                measured_prompt_tokens: None,
            }),
            (None, None) => None,
        }
    }

    /// Legacy boolean setter (tests / callers without counts).
    pub fn mark_history_truncated(&self) {
        self.record_outer_truncation(1, 0);
    }

    /// Legacy boolean consumer: returns true iff any request in this turn
    /// dropped >= 1 history message, and clears the snapshot.
    pub fn take_history_truncated(&self) -> bool {
        self.take_truncation_snapshot()
            .is_some_and(|s| s.has_truncation())
    }

    /// Mark that the outer context window dropped the newest complete tool
    /// group (hard-budget eviction). The next tool-capable assemble request
    /// consumes this and refuses tools.
    pub fn mark_history_window_dropped_latest_feedback(&self) {
        self.history_window_dropped_latest_feedback
            .store(true, std::sync::atomic::Ordering::SeqCst);
    }

    /// Take (read-and-clear) the outer-window feedback-drop flag. Called only
    /// on tool-capable requests so summary/no-tool requests never consume it.
    pub fn take_history_window_dropped_latest_feedback(&self) -> bool {
        self.history_window_dropped_latest_feedback
            .swap(false, std::sync::atomic::Ordering::SeqCst)
    }

    /// Mark that one hard-budget auto-recover ran and still could not keep
    /// latest tool feedback (bounded stop / no_tools path).
    pub fn mark_hard_budget_auto_recover_exhausted(&self) {
        self.hard_budget_auto_recover_exhausted
            .store(true, std::sync::atomic::Ordering::SeqCst);
    }

    /// Take (read-and-clear) the auto-recover-exhausted flag for End summarization.
    pub fn take_hard_budget_auto_recover_exhausted(&self) -> bool {
        self.hard_budget_auto_recover_exhausted
            .swap(false, std::sync::atomic::Ordering::SeqCst)
    }

    /// Peek the last desensitized send-boundary prompt archive (no take).
    pub async fn peek_last_prompt_archive(
        &self,
    ) -> Option<crate::agent::prompt_capture::DesensitizedPromptArchive> {
        self.last_prompt_archive.lock().await.clone()
    }

    /// Take the last desensitized send-boundary prompt archive.
    pub async fn take_last_prompt_archive(
        &self,
    ) -> Option<crate::agent::prompt_capture::DesensitizedPromptArchive> {
        self.last_prompt_archive.lock().await.take()
    }

    /// Tip label for observation archives (`NEOMIND_TIP_SHA` or `"runtime"`).
    fn observation_tip_sha() -> String {
        std::env::var("NEOMIND_TIP_SHA").unwrap_or_else(|_| "runtime".into())
    }

    /// Record sanitized request shape at the final LLM send boundary.
    async fn observe_send_boundary(
        &self,
        assembled_messages: &[Message],
        history_before_trim: &[Message],
        available_tokens: usize,
        tools: Option<&[neomind_core::llm::backend::ToolDefinition]>,
        boundary: &str,
    ) {
        static CAPTURE_ENABLED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        let enabled = cfg!(test)
            || *CAPTURE_ENABLED.get_or_init(|| {
                std::env::var("NEOMIND_PROMPT_CAPTURE")
                    .map(|v| matches!(v.trim(), "1" | "true" | "TRUE" | "yes"))
                    .unwrap_or(false)
            });
        if !enabled {
            return;
        }
        let tools_attached = tools.map(|t| !t.is_empty()).unwrap_or(false);
        let tool_names: Vec<String> = tools
            .map(|t| t.iter().map(|d| d.name.clone()).collect())
            .unwrap_or_default();
        let tools_count = tool_names.len();
        let history_truncated_flag = self
            .history_truncated
            .load(std::sync::atomic::Ordering::SeqCst);
        let tip_sha = Self::observation_tip_sha();
        let mut archive = crate::agent::prompt_capture::build_prompt_archive(
            crate::agent::prompt_capture::PromptArchiveInput {
                tip_sha: &tip_sha,
                assembled_messages,
                history_before_trim,
                available_tokens,
                tools_count,
                tool_names,
                tools_attached,
                history_truncated_flag,
                notes: Vec::new(),
            },
        );
        archive.notes = vec![
            format!("send_boundary={boundary}"),
            format!("tools_attached={tools_attached}"),
            format!(
                "latest_tool_feedback_survived={}",
                archive.tool_feedback.survived
            ),
            format!(
                "latest_tool_feedback_label={:?}",
                archive.tool_feedback.latest_feedback_label
            ),
        ];
        if archive.tool_feedback.interaction_present_in_history && !archive.tool_feedback.survived {
            tracing::warn!(
                boundary,
                tools_attached,
                label = ?archive.tool_feedback.latest_feedback_label,
                "send_boundary_tool_feedback_dropped"
            );
        } else {
            tracing::debug!(
                boundary,
                message_count = archive.message_count,
                select_reason = %archive.budget.select_reason,
                feedback_survived = archive.tool_feedback.survived,
                "send_boundary_prompt_observed"
            );
        }
        *self.last_prompt_archive.lock().await = Some(archive);
    }

    /// Set the global timezone for time-aware prompts.
    /// This should be loaded from the settings store on initialization and updated when settings change.
    pub async fn set_global_timezone(&self, timezone: String) {
        *self.global_timezone.write().await = Some(timezone);
        // Clear the system prompt cache so time placeholders are re-evaluated with new timezone
        *self.system_prompt_cache.write().await = None;
    }

    /// Get the current global timezone setting.
    pub async fn get_global_timezone(&self) -> Option<String> {
        self.global_timezone.read().await.clone()
    }

    /// Load global timezone from settings store and apply it.
    /// Returns the loaded timezone or default if not found.
    pub async fn load_global_timezone(&self) -> AgentResult<String> {
        use neomind_storage::SettingsStore;

        let settings_store = SettingsStore::open_default()
            .map_err(|e| NeoMindError::Llm(format!("Failed to open settings store: {}", e)))?;

        let timezone = settings_store.get_global_timezone();
        self.set_global_timezone(timezone.clone()).await;

        tracing::debug!("Loaded global timezone: {}", timezone);
        Ok(timezone)
    }

    /// Enable or disable instance manager mode.
    pub async fn set_use_instance_manager(&self, use_manager: bool) {
        self.use_instance_manager
            .store(if use_manager { 1 } else { 0 }, Ordering::Relaxed);
    }

    /// Check if instance manager mode is enabled.
    /// Returns true if the flag is set, regardless of whether the instance manager is currently available.
    pub fn uses_instance_manager(&self) -> bool {
        self.use_instance_manager.load(Ordering::Relaxed) == 1
    }

    /// Get the current LLM runtime.
    /// Priority: Direct runtime (set via configure_llm) > Instance manager active runtime
    /// This ensures that when a specific backend is configured via backendId, it takes precedence.
    pub(crate) async fn get_runtime(&self) -> AgentResult<Arc<dyn LlmRuntime>> {
        // First, check if a direct runtime is set (via configure_llm)
        // This takes precedence over instance manager to support backendId selection
        let llm_guard = self.llm.read().await;
        if let Some(runtime) = llm_guard.as_ref() {
            tracing::debug!(
                model = %runtime.model_name(),
                "get_runtime: using direct runtime from configure_llm"
            );
            return Ok(Arc::clone(runtime));
        }
        drop(llm_guard);

        tracing::debug!("get_runtime: no direct runtime, checking instance manager");

        // Fall back to instance manager if no direct runtime is set
        if self.uses_instance_manager()
            && let Some(manager) = &self.instance_manager
        {
            return manager
                .get_active_runtime()
                .await
                .map_err(|e| NeoMindError::Llm(e.to_string()));
        }

        Err(NeoMindError::Llm("LLM backend not ready".to_string()))
    }

    /// Estimate raw JSON schema tokens for the tool definitions exposed under
    /// the active profile for `(max_ctx, has_session_images, exclude_skill)`.
    ///
    /// Shared by `estimate_prompt_breakdown_for_turn` and
    /// `compute_history_budget_breakdown` so prompt overhead, ContextUsage,
    /// and history budget never disagree on which tool schemas are sent.
    async fn estimate_exposed_tools_tokens(
        &self,
        max_ctx: usize,
        has_session_images: bool,
        exclude_skill: bool,
    ) -> usize {
        // Resolve VLM availability before taking the tool-definitions lock so
        // we never nest async probes under that read guard.
        let vlm_available = self.any_vlm_available().await;
        let profile = crate::agent::tool_profile::select_tool_profile(max_ctx);
        let tools = self.tool_definitions.read().await;
        if tools.is_empty() {
            return 0;
        }
        tools
            .iter()
            .filter(|t| {
                if exclude_skill && t.name == "skill" {
                    return false;
                }
                crate::agent::tool_profile::tool_exposed_in_profile(
                    &t.name,
                    profile,
                    has_session_images,
                    vlm_available,
                )
            })
            .map(|t| {
                let json = serde_json::json!({
                    "type": "function",
                    "function": {
                        "name": t.name,
                        "description": t.description,
                        "parameters": t.parameters,
                    }
                });
                crate::agent::tokenizer::estimate_json_schema_tokens(&json.to_string())
            })
            .sum()
    }

    /// Prompt budget in tokens for `max_ctx` using the bound model's
    /// thinking capability. Shared across outer stream framing and inner
    /// history selection so both layers enforce the same ceiling.
    pub(crate) async fn prompt_budget_for_window(&self, max_ctx: usize) -> usize {
        let thinking = self
            .model
            .read()
            .await
            .as_deref()
            .map(neomind_core::llm::detect_thinking)
            .unwrap_or(false);
        prompt_budget_tokens(max_ctx, thinking)
    }

    /// Compute the full token budget breakdown for conversation history given
    /// the model's context window, active tool profile, and EWMA calibration.
    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn compute_history_budget_breakdown(
        &self,
        max_ctx: usize,
        system_prompt: &str,
        user_message: &str,
        history_msg_count: usize,
        include_tools: bool,
        has_user_images: bool,
        exclude_skill: bool,
    ) -> HistoryBudgetBreakdown {
        let prompt_budget = self.prompt_budget_for_window(max_ctx).await;

        // Estimate tool definition overhead using the exact profile-filtered
        // set and JSON-schema estimator shared with `estimate_prompt_breakdown_for_turn`.
        let raw_tool_overhead_tokens = if include_tools {
            self.estimate_exposed_tools_tokens(max_ctx, has_user_images, exclude_skill)
                .await
        } else {
            0
        };

        // Chat template overhead: ~10 tokens per message for role markers and special tokens
        let template_overhead_tokens = 10 * (history_msg_count + 2);

        // Apply EWMA calibration to system, tool, and user overhead so history
        // budget matches `estimate_prompt_breakdown_for_turn` (defaults to 1.0
        // before prompt_eval observations arrive).
        let raw_system_tokens = estimate_tokens(system_prompt);
        let factor = self.prompt_calibration_factor().await;
        let system_tokens =
            crate::agent::token_calibration::apply_calibration(raw_system_tokens, factor);
        let tool_overhead_tokens =
            crate::agent::token_calibration::apply_calibration(raw_tool_overhead_tokens, factor);
        let user_tokens = crate::agent::token_calibration::apply_calibration(
            estimate_tokens(user_message),
            factor,
        );

        let reserved =
            system_tokens + user_tokens + tool_overhead_tokens + template_overhead_tokens + 200; // additional safety margin

        let available_tokens = prompt_budget.saturating_sub(reserved);

        tracing::debug!(
            max_ctx,
            prompt_budget,
            reserved,
            available_tokens,
            tool_overhead_tokens,
            template_overhead_tokens,
            system_tokens,
            user_tokens,
            "Computed history budget (token-based)"
        );

        HistoryBudgetBreakdown {
            available_tokens,
            prompt_budget,
            tool_overhead_tokens,
            template_overhead_tokens,
            system_tokens,
            user_tokens,
            reserved,
        }
    }

    /// Compute the token budget for conversation history given the model's context window.
    ///
    /// Returns `(available_tokens, prompt_budget_tokens)` where `available_tokens` is the
    /// token budget for history messages after reserving space for everything else.
    #[allow(clippy::too_many_arguments)]
    async fn compute_history_budget(
        &self,
        max_ctx: usize,
        system_prompt: &str,
        user_message: &str,
        history_msg_count: usize,
        include_tools: bool,
        has_user_images: bool,
        exclude_skill: bool,
    ) -> (usize, usize) {
        let b = self
            .compute_history_budget_breakdown(
                max_ctx,
                system_prompt,
                user_message,
                history_msg_count,
                include_tools,
                has_user_images,
                exclude_skill,
            )
            .await;
        (b.available_tokens, b.prompt_budget)
    }

    /// Apply the shared history-budget selector and mark truncation when needed.
    ///
    /// Recent tool-call/result groups are kept atomically. A zero soft budget
    /// yields an empty kept set (never a lone early user message). Callers must
    /// pass [`selected.reason`] through
    /// [`crate::agent::history_select::tools_allowed_after_history_select`]
    /// before attaching tools.
    /// Select up to `available_tokens` of history messages, keeping tool groups
    /// atomic and delegating to `select_messages_for_history_budget_calibrated_with_replay`.
    fn select_history_for_prompt(
        &self,
        history_msgs: &[&Message],
        available_tokens: usize,
        calibration_factor: f64,
        replay_reasoning: bool,
        log_label: &str,
    ) -> crate::agent::history_select::HistorySelectResult {
        let owned: Vec<Message> = history_msgs.iter().map(|m| (*m).clone()).collect();
        let raw_total_history_tokens: usize = owned
            .iter()
            .map(|m| crate::agent::history_select::message_tokens_with_replay(m, replay_reasoning))
            .sum();
        let total_history_tokens = crate::agent::token_calibration::apply_calibration(
            raw_total_history_tokens,
            calibration_factor,
        );
        let selected =
            crate::agent::history_select::select_messages_for_history_budget_calibrated_with_replay(
                &owned,
                available_tokens,
                calibration_factor,
                replay_reasoning,
            );
        let inner_dropped = owned.len().saturating_sub(selected.messages.len());
        self.record_request_truncation(inner_dropped, total_history_tokens);
        if inner_dropped > 0 {
            tracing::info!(
                total_history_tokens,
                calibration_factor,
                kept_messages = selected.messages.len(),
                total_messages = owned.len(),
                inner_dropped,
                available_tokens,
                used_tokens = selected.used_tokens,
                reason = ?selected.reason,
                "{log_label}"
            );
        }
        selected
    }

    /// Get effective generation parameters.
    /// Bound backend defaults take precedence over the global active instance.
    /// Explicit session temperature overrides win; unbound direct runtimes use ChatConfig.
    async fn get_effective_params(&self) -> (f32, f32, usize, usize) {
        let defaults = self.backend_defaults.read().await.clone();
        let mut params = if let Some(defaults) = defaults {
            defaults.params
        } else if self.uses_instance_manager() {
            self.instance_manager
                .as_ref()
                .and_then(|manager| manager.get_active_instance())
                .map(|inst| (inst.temperature, inst.top_p, inst.top_k, inst.max_tokens))
                .unwrap_or((self.temperature, self.top_p, self.top_k, self.max_tokens))
        } else {
            (self.temperature, self.top_p, self.top_k, self.max_tokens)
        };
        if let Some(temperature) = *self.temperature_override.read().await {
            params.0 = temperature;
        }
        params
    }

    pub(crate) async fn set_backend_defaults(&self, defaults: BackendRequestDefaults) {
        *self.backend_defaults.write().await = Some(defaults);
    }

    /// Backend id this session's request-defaults snapshot was captured
    /// from, if any (None = direct runtime / unbound).
    pub(crate) async fn bound_backend_id(&self) -> Option<String> {
        self.backend_defaults
            .read()
            .await
            .as_ref()
            .map(|d| d.backend_id.clone())
    }

    pub(crate) async fn snapshot_backend_binding(&self) -> LlmBackendBindingSnapshot {
        LlmBackendBindingSnapshot {
            llm: self.llm.read().await.clone(),
            model: self.model.read().await.clone(),
            backend_defaults: self.backend_defaults.read().await.clone(),
        }
    }

    pub(crate) async fn restore_backend_binding(&self, snapshot: LlmBackendBindingSnapshot) {
        *self.llm.write().await = snapshot.llm;
        *self.model.write().await = snapshot.model;
        *self.backend_defaults.write().await = snapshot.backend_defaults;
    }

    pub(crate) async fn set_temperature_override(&self, temperature: f32) {
        *self.temperature_override.write().await = Some(temperature);
    }

    /// Set the LLM runtime (direct mode).
    pub async fn set_llm(&self, llm: Arc<dyn LlmRuntime>) {
        *self.backend_defaults.write().await = None;
        // Update the model name when setting a custom LLM
        let model_name = llm.model_name().to_string();
        *self.model.write().await = Some(model_name);
        let mut llm_guard = self.llm.write().await;
        *llm_guard = Some(llm);
    }

    /// Get the number of available permit slots.
    pub fn available_permits(&self) -> usize {
        let max = self.limiter.max.load(Ordering::Relaxed);
        let current = self.limiter.current.load(Ordering::Relaxed);
        max.saturating_sub(current)
    }

    /// Get the maximum context window size for the current LLM backend.
    ///
    /// This returns the actual context limit based on the model's capabilities.
    /// For example:
    /// - qwen3.5:4b -> 32768
    /// - llama3:8b -> 8192
    /// - deepseek-r1 -> 64000
    ///
    /// Returns a conservative default (4096) if the LLM is not ready.
    pub async fn max_context_length(&self) -> usize {
        // First, try to query the runtime directly (most accurate)
        if let Ok(runtime) = self.get_runtime().await {
            return runtime.max_context_length();
        }

        // Fall back to instance manager if runtime is not available
        if self.uses_instance_manager()
            && let Some(manager) = &self.instance_manager
            && let Some(instance) = manager.get_active_instance()
        {
            return instance.capabilities.max_context;
        }

        4_096 // Conservative default if LLM not ready
    }

    /// Resolve the absolute observation-masking token watermark cap for the
    /// active model (so small 1B–4B models start folding bulky tool outputs at
    /// ~8K tokens instead of waiting until 65% of a 64K window).
    pub async fn obs_mask_abs_cap(&self) -> Option<usize> {
        let model_name = match self.get_runtime().await {
            Ok(runtime) => runtime.model_name().to_string(),
            _ => self.model.read().await.clone().unwrap_or_default(),
        };
        crate::agent::streaming::obs_mask_abs_cap_for_model(&model_name)
    }

    /// Estimate the token overhead from system prompt + tool definitions.
    /// This is the non-history cost that must be deducted from the context window budget.
    pub async fn estimate_prompt_overhead_tokens(&self) -> usize {
        let (prompt_tokens, tools_tokens) = self.estimate_prompt_breakdown().await;
        let overhead = prompt_tokens + tools_tokens;
        tracing::debug!(
            "Prompt overhead: system_prompt={} tokens, tools={} tokens, total={} tokens",
            prompt_tokens,
            tools_tokens,
            overhead
        );
        overhead
    }

    /// Per-part prompt overhead: (system prompt tokens, tool-definition tokens).
    ///
    /// Tool tokens follow the **first-round Light/Balanced/Standard profile**
    /// for the active `max_context` (no user images), matching what a pure-text
    /// turn would expose. Image turns may add `image_edit` on top — that is
    /// accounted when [`Self::build_request_tools_input`] runs for the request.
    pub async fn estimate_prompt_breakdown(&self) -> (usize, usize) {
        self.estimate_prompt_breakdown_for_turn(false).await
    }

    /// Like [`Self::estimate_prompt_breakdown`], but applies the turn's image
    /// flag so ContextUsage / history budget match the schemas actually sent.
    pub async fn estimate_prompt_breakdown_for_turn(
        &self,
        has_user_images: bool,
    ) -> (usize, usize) {
        // System prompt: build it and measure
        let system_prompt = self.build_system_prompt_with_tools(None).await;
        let raw_prompt_tokens = crate::agent::tokenizer::estimate_tokens(&system_prompt);

        let max_context = self.max_context_length().await;
        let raw_tools_tokens = self
            .estimate_exposed_tools_tokens(max_context, has_user_images, false)
            .await;

        // Apply EWMA calibration (defaults to 1.0 — no MiniCPM unlock regression
        // until real prompt_eval observations arrive).
        let factor = self.prompt_calibration_factor().await;
        (
            crate::agent::token_calibration::apply_calibration(raw_prompt_tokens, factor),
            crate::agent::token_calibration::apply_calibration(raw_tools_tokens, factor),
        )
    }

    /// Whether the active runtime replays `Message::reasoning_content` on
    /// outbound requests (so prompt/history budgets include assistant reasoning).
    pub async fn replays_reasoning(&self) -> bool {
        self.get_runtime()
            .await
            .map(|rt| rt.replays_reasoning())
            .unwrap_or(false)
    }

    /// Check if the current LLM backend supports multimodal (vision) input.
    ///
    /// Returns true if the active backend supports image input, false otherwise.
    ///
    /// Priority: Runtime capabilities > Storage layer capabilities
    /// This ensures correct detection when user selects a specific backend via backendId.
    pub async fn supports_multimodal(&self) -> bool {
        // 1. User override is sacred — check first. If the user has explicitly
        //    set multimodal_user_override, their value wins over every other
        //    signal (runtime detection, registry, heuristic).
        if self.uses_instance_manager()
            && let Some(manager) = &self.instance_manager
            && let Some(instance) = manager.get_active_instance()
            && let Some(override_val) = instance.capabilities.multimodal_user_override
        {
            tracing::debug!(
                override_val = %override_val,
                model = %instance.model,
                "supports_multimodal: respecting user override"
            );
            return override_val;
        }

        // 2. Runtime detection (most accurate — uses /api/show for Ollama, or
        //    model-name detection for cloud providers).
        if let Ok(runtime) = self.get_runtime().await {
            let caps = runtime.capabilities();
            tracing::debug!(
                multimodal = %caps.multimodal,
                model = %runtime.model_name(),
                "supports_multimodal: checking runtime capabilities"
            );
            return caps.multimodal;
        }

        tracing::debug!("supports_multimodal: no runtime available, checking instance manager");

        // 3. Fall back to stored capabilities (instance manager).
        if self.uses_instance_manager()
            && let Some(manager) = &self.instance_manager
            && let Some(instance) = manager.get_active_instance()
        {
            tracing::debug!(
                supports_multimodal = %instance.capabilities.supports_multimodal,
                model = %instance.model,
                "supports_multimodal: using instance manager capabilities"
            );
            return instance.capabilities.supports_multimodal;
        }

        tracing::warn!("supports_multimodal: no runtime or instance available, returning false");
        false
    }

    /// Warm up the model by sending a minimal request.
    ///
    /// This eliminates the ~500ms first-request latency by triggering model loading
    /// during initialization. Should be called during application startup.
    ///
    /// # Example
    /// ```ignore
    /// // During application startup
    /// llm_interface.warmup().await?;
    /// ```
    pub async fn warmup(&self) -> AgentResult<()> {
        match self.get_runtime().await {
            Ok(runtime) => runtime
                .warmup()
                .await
                .map_err(|e| NeoMindError::Llm(e.to_string())),
            Err(e) => Err(e),
        }
    }

    /// Set the system prompt (builder pattern).
    pub fn with_system_prompt(mut self, prompt: impl Into<String>) -> Self {
        // Store the prompt in Arc<RwLock<String>>
        self.system_prompt = Arc::new(RwLock::new(prompt.into()));
        self
    }

    /// Set the streaming-path system prompt suffix (builder pattern).
    pub fn with_system_prompt_suffix(mut self, suffix: Option<String>) -> Self {
        self.system_prompt_suffix = Arc::new(RwLock::new(suffix));
        self
    }

    /// Set the streaming-path system prompt suffix (for runtime changes).
    /// Invalidates nothing — the suffix is appended after the cached base.
    pub async fn set_system_prompt_suffix(&self, suffix: Option<String>) {
        *self.system_prompt_suffix.write().await = suffix;
    }

    /// The streaming-path system prompt suffix, if set.
    pub async fn get_system_prompt_suffix(&self) -> Option<String> {
        self.system_prompt_suffix.read().await.clone()
    }

    /// Set the system prompt (for dynamic updates).
    pub async fn set_system_prompt(&self, prompt: &str) {
        *self.system_prompt.write().await = prompt.to_string();
    }

    /// Get the current system prompt.
    pub async fn get_system_prompt(&self) -> String {
        self.system_prompt.read().await.clone()
    }

    /// Set tool definitions for function calling.
    ///
    /// Tool names are automatically sanitized for OpenAI-compatible API
    /// compatibility (e.g., `test.extension:cmd` → `test_extension_cmd`).
    /// The original names are preserved in a reverse mapping for tool call routing.
    pub async fn set_tool_definitions(
        &self,
        tools: Vec<neomind_core::llm::backend::ToolDefinition>,
    ) {
        use neomind_core::llm::backend::sanitize_tool_name;

        let sanitized: Vec<neomind_core::llm::backend::ToolDefinition> = tools
            .into_iter()
            .map(|mut t| {
                t.name = sanitize_tool_name(&t.name);
                t
            })
            .collect();
        *self.tool_definitions.write().await = sanitized;
        // Invalidate system prompt cache when tools change
        self.invalidate_prompt_cache().await;
    }

    /// Get current tool definitions.
    pub async fn get_tool_definitions(&self) -> Vec<neomind_core::llm::backend::ToolDefinition> {
        self.tool_definitions.read().await.clone()
    }

    /// True when the `"vision"` tool would actually be exposed for this turn's active
    /// model capability and tool profile (prevents advising hidden `"vision"` on text-only LLMs).
    pub async fn is_vision_tool_exposed(
        &self,
        has_user_images: bool,
        has_session_images: bool,
    ) -> bool {
        let has_vision_def = {
            let tools = self.tool_definitions.read().await;
            tools.iter().any(|t| t.name == "vision")
        };
        if !has_vision_def {
            return false;
        }
        let max_context = self.max_context_length().await;
        let vlm_available = self.any_vlm_available().await;
        let profile = crate::agent::tool_profile::select_tool_profile(max_context);
        crate::agent::tool_profile::tool_exposed_in_profile_with_session_images(
            "vision",
            profile,
            has_user_images,
            has_session_images,
            vlm_available,
        )
    }

    /// Set the skill registry for scenario-driven prompt injection.
    pub async fn set_skill_registry(&self, registry: crate::skills::SharedSkillRegistry) {
        *self.skill_registry.write().await = Some(registry);
    }

    /// Get the skill registry (for external access).
    pub async fn get_skill_registry(&self) -> Option<crate::skills::SharedSkillRegistry> {
        self.skill_registry.read().await.clone()
    }

    /// Clear transient skill context (called at start of each new user message).
    /// Stage the image-delegation prompt for the NEXT multimodal turn (see
    /// the field doc). The turn entry TAKES it — staging twice before a
    /// turn simply replaces the pending prompt.
    pub async fn set_image_delegation_prompt(&self, prompt: String) {
        *self.image_delegation_prompt.write().await = Some(prompt);
    }

    /// Stage companion captions (parallel to upload order) for history persistence.
    pub async fn set_image_delegation_captions(&self, captions: Vec<String>) {
        *self.image_delegation_captions.write().await = Some(captions);
    }

    /// Take staged companion captions (one-shot).
    pub async fn take_image_delegation_captions(&self) -> Option<Vec<String>> {
        self.image_delegation_captions.write().await.take()
    }

    /// Set/replace the per-turn session album prompt block (relative paths only).
    pub async fn set_session_album_prompt(&self, block: Option<String>) {
        *self.session_album_prompt.write().await = block;
    }

    /// Set/replace the per-turn optimal-path trajectory distillation prompt
    /// block when the user explicitly requests creating/distilling a skill.
    pub async fn set_skill_distill_prompt(&self, block: Option<String>) {
        *self.skill_distill_prompt.write().await = block;
    }

    /// One-shot consume: returns the staged delegation prompt (if any) and
    /// clears it, so a missed turn can never leak the prompt into a later,
    /// unrelated message.
    pub async fn take_image_delegation_prompt(&self) -> Option<String> {
        self.image_delegation_prompt.write().await.take()
    }

    pub async fn clear_skill_context(&self) {
        // Turn boundary: drop bodies + dedup set, KEEP the recent-usage record
        // (bounded) so the next turn knows what was already consulted. All
        // entries flip to not-retained — their bodies just left the context,
        // and the usage note must never claim otherwise.
        let mut guard = self.skill_context.write().await;
        guard.loaded_ids.clear();
        guard.turn_states.clear();
        guard.body.clear();
        for entry in guard.recent.iter_mut() {
            entry.state = RecentSkillState::Skipped;
        }
    }

    fn pinned_timestamp_ttl_secs(backend_id: Option<&str>, is_rknn3: bool, max_ctx: usize) -> i64 {
        if let Ok(raw) = std::env::var("NEOMIND_PINNED_TIMESTAMP_TTL_SECS")
            && let Ok(v) = raw.trim().parse::<i64>()
            && v > 0
        {
            return v;
        }
        // Only RKNN3 gets the long TTL: its prefix-sensitive KV reuse is what
        // pays for it. Plain llama.cpp stays at 15 min so `## Current time`
        // (and relative-time requests like "after 18:00") stays accurate.
        let _ = (backend_id, max_ctx);
        if is_rknn3 { 3600 } else { 900 }
    }

    /// Pin the current UTC timestamp with a session-sticky TTL (`900s` default,
    /// `3600s` for RKNN3 backends) so consecutive turns and multi-round
    /// ReAct calls emit a byte-identical `## Current time` tail and preserve KV-prefix
    /// cache across multi-minute pauses.
    pub async fn pin_turn_timestamp(&self) {
        let (backend_id, is_rknn3, max_ctx) = match self.get_runtime().await {
            Ok(runtime) => (
                Some(runtime.backend_id().as_str().to_string()),
                runtime.is_rknn3(),
                runtime.max_context_length(),
            ),
            _ => {
                let max_ctx = self.max_context_length().await;
                (None, false, max_ctx)
            }
        };
        let ttl_secs = Self::pinned_timestamp_ttl_secs(backend_id.as_deref(), is_rknn3, max_ctx);
        let now = chrono::Utc::now();
        let mut guard = self.turn_timestamp.write().await;
        let should_refresh = match *guard {
            Some(prev) => (now - prev).num_seconds().abs() >= ttl_secs,
            None => true,
        };
        if should_refresh {
            *guard = Some(now);
        }
    }

    #[cfg(test)]
    pub(crate) async fn set_turn_timestamp_for_test(
        &self,
        timestamp: Option<chrono::DateTime<chrono::Utc>>,
    ) {
        *self.turn_timestamp.write().await = timestamp;
    }

    /// Append transient skill context (from skill tool results).
    ///
    /// Deduplicates by `(skill_id, section)`: loading a skill overview and then
    /// loading a specific reference section in the same turn are distinct entries
    /// and both survive; repeating the same `(skill_id, section)` is a no-op
    /// (first load retained). Distinct loads accumulate under
    /// [`skill_bodies_token_budget`] — later loads truncate or skip when the
    /// total would blow the fixed-prefix budget (plan §12 P1).
    pub async fn set_skill_context(&self, skill_id: String, content: String) {
        self.set_skill_context_outcome(skill_id, content).await;
    }

    /// [`Self::set_skill_context`] returning the injection outcome — the
    /// internal full/partial/skipped/already_present state (surfaced via the
    /// recent-usage note and diagnostics, not a new model-facing parameter).
    pub(crate) async fn set_skill_context_outcome(
        &self,
        skill_id: String,
        content: String,
    ) -> SkillBodyAppendOutcome {
        let (canonical_id, section) = normalize_skill_dedup_key(&skill_id, &content);
        self.set_skill_section_context_outcome(canonical_id, section, content)
            .await
    }

    /// Append transient skill context keyed explicitly by `(skill_id, section)`.
    pub(crate) async fn set_skill_section_context_outcome(
        &self,
        skill_id: String,
        section: Option<String>,
        content: String,
    ) -> SkillBodyAppendOutcome {
        // Reserve tokens already committed to pinned skills so mid-turn loads
        // cannot fill the whole shared budget before assemble merges both.
        let pinned_reserved = self.estimate_pinned_skill_tokens().await;
        let total = skill_bodies_token_budget(self.max_context_length().await);
        let budget = total.saturating_sub(pinned_reserved);
        let dedup_key = (skill_id.clone(), section.clone());
        let display_key = format_skill_dedup_display_key(&skill_id, section.as_deref());
        let mut guard = self.skill_context.write().await;
        if !guard.loaded_ids.insert(dedup_key.clone()) {
            // Already loaded this turn — skip to avoid duplicate context bloat.
            // The usage record keeps the state recorded by the ORIGINAL load
            // (a repeat request must never upgrade a partial/skipped entry to
            // "full": the body was not re-appended).
            tracing::info!(
                target: "neomind::skills",
                skill = %display_key,
                outcome = "already_present",
                "skill_inject"
            );
            let prior = guard
                .turn_states
                .get(&dedup_key)
                .copied()
                .unwrap_or(RecentSkillState::Skipped);
            touch_recent(&mut guard.recent, &display_key, prior);
            return SkillBodyAppendOutcome::AlreadyPresent;
        }
        let (outcome, piece) = plan_skill_body_append(&guard.body, &content, budget);
        let recorded_state = match outcome {
            SkillBodyAppendOutcome::Full => RecentSkillState::Full,
            SkillBodyAppendOutcome::Truncated => RecentSkillState::Partial,
            SkillBodyAppendOutcome::Skipped => RecentSkillState::Skipped,
            SkillBodyAppendOutcome::AlreadyPresent => RecentSkillState::Skipped,
        };
        let logged = match outcome {
            SkillBodyAppendOutcome::Full => "full",
            SkillBodyAppendOutcome::Truncated => {
                tracing::warn!(
                    skill_id = %display_key,
                    budget_tokens = budget,
                    "skill context truncated to fit total skill body budget"
                );
                "partial"
            }
            SkillBodyAppendOutcome::Skipped => {
                tracing::warn!(
                    skill_id = %display_key,
                    budget_tokens = budget,
                    "skill context skipped: total skill body budget exhausted"
                );
                "skipped"
            }
            SkillBodyAppendOutcome::AlreadyPresent => "already_present",
        };
        tracing::info!(
            target: "neomind::skills",
            skill = %display_key,
            outcome = logged,
            budget_tokens = budget,
            "skill_inject"
        );
        match outcome {
            SkillBodyAppendOutcome::Full | SkillBodyAppendOutcome::Truncated => {
                guard.body.push_str(&piece)
            }
            // Key stays in loaded_ids so the model cannot re-append the same
            // oversized body in a retry loop.
            SkillBodyAppendOutcome::Skipped | SkillBodyAppendOutcome::AlreadyPresent => {}
        }
        guard.turn_states.insert(dedup_key, recorded_state);
        touch_recent(&mut guard.recent, &display_key, recorded_state);
        outcome
    }

    /// Get transient skill context body (None if empty).
    pub async fn get_skill_context(&self) -> Option<String> {
        let guard = self.skill_context.read().await;
        if guard.body.is_empty() {
            None
        } else {
            Some(guard.body.clone())
        }
    }

    /// Set pinned skill IDs for this session (user-selected skills).
    pub async fn set_pinned_skills(&self, skills: Vec<String>) {
        *self.pinned_skills.write().await = skills;
    }

    /// Get pinned skill IDs for this session.
    pub async fn get_pinned_skills(&self) -> Vec<String> {
        self.pinned_skills.read().await.clone()
    }

    /// Inject / clear the TaskState prompt section for the next assemble.
    pub async fn set_task_state_prompt(&self, section: Option<String>) {
        *self.task_state_prompt.write().await = section;
    }

    /// True when the active chat backend or any non-decision VLM companion
    /// (such as `builtin-vlm-*` or a cloud multimodal backend) can perform
    /// open-ended multimodal vision analysis.
    async fn has_chat_vlm_backend(&self) -> bool {
        if self.supports_multimodal().await {
            return true;
        }
        let has_chat_vlm = |m: &crate::llm_backends::LlmBackendInstanceManager| {
            m.list_instances().iter().any(|inst| {
                inst.capabilities.supports_multimodal
                    && !inst.capabilities.is_decision_only()
                    && !inst.id.starts_with("builtin-decision-")
            })
        };
        if let Some(manager) = &self.instance_manager {
            return has_chat_vlm(manager);
        }
        crate::llm_backends::try_get_instance_manager()
            .is_some_and(|manager| has_chat_vlm(&manager))
    }

    /// True when an active, enforcing, d1-capable, non-circuit-open System One
    /// vision decision companion is available for `locate` / `questions`.
    fn has_active_sysone_vision(&self) -> bool {
        if !crate::toolkit::vision::VisionFastpathConfig::from_env()
            .mode
            .is_enforcing()
        {
            return false;
        }
        self.resolve_decision_runtime()
            .or_else(crate::llm_backends::backends::systemone::resolve_shared_decision_runtime)
            .is_some_and(|rt| {
                rt.capabilities().supports_vision
                    && neomind_core::decision::is_d1_capable_runtime(rt.as_ref())
                    && !rt.is_circuit_open()
            })
    }

    /// True when any configured backend can accept images (active multimodal
    /// backend, multimodal VLM companion such as `builtin-vlm-*`, or an active
    /// enforcing d1-capable vision System One decision runtime).
    async fn any_vlm_available(&self) -> bool {
        self.has_chat_vlm_backend().await || self.has_active_sysone_vision()
    }

    /// Resolve an active `/v1/systemone` decision runtime from the bound or
    /// global [`LlmBackendInstanceManager`], without lazily opening disk redb.
    pub fn resolve_decision_runtime(
        &self,
    ) -> Option<Arc<dyn neomind_core::decision::DecisionRuntime>> {
        if let Some(manager) = &self.instance_manager
            && let Some(rt) = manager.resolve_decision_runtime(None)
        {
            return Some(rt);
        }
        crate::llm_backends::try_get_instance_manager()
            .and_then(|m| m.resolve_decision_runtime(None))
    }

    /// Build the request-scoped tool definition list, applying optional filters
    /// and statically declaring `_new_operation` on mutating protocol tools so
    /// outbound `tools` JSON stays byte-identical across clean and post-write
    /// rounds (preserving KV-prefix cache).
    ///
    /// Adaptive gates (Stage 1 + S3-2 Dynamic Tool Profile):
    /// - Profile from `max_context`: Light (≤16K) / Balanced (<32K) / Standard.
    /// - Light defers `image_edit` (unless the turn has images) and `file_edit`.
    /// - `vision` is omitted when images are already inline OR no VLM exists.
    /// - Tools stay registered; only request exposure is gated.
    async fn build_request_tools_input(
        &self,
        attach_tools: bool,
        exclude_skill: bool,
        has_user_images: bool,
        has_session_images: bool,
    ) -> Option<Vec<neomind_core::llm::backend::ToolDefinition>> {
        if !attach_tools {
            return None;
        }
        let tools = self.tool_definitions.read().await;
        if tools.is_empty() {
            return None;
        }
        let max_context = self.max_context_length().await;
        let vlm_available = self.any_vlm_available().await;
        let profile = crate::agent::tool_profile::select_tool_profile(max_context);
        let mut available: Vec<_> = tools
            .iter()
            .filter(|t| {
                if exclude_skill && t.name == "skill" {
                    return false;
                }
                crate::agent::tool_profile::tool_exposed_in_profile_with_session_images(
                    &t.name,
                    profile,
                    has_user_images,
                    has_session_images,
                    vlm_available,
                )
            })
            .cloned()
            .collect();
        drop(tools);
        if available.is_empty() {
            return None;
        }
        // Statically advertise `_new_operation` on mutating protocol tools so
        // the outbound `tools` JSON schema never mutates mid-turn or across
        // sessions (mutating `tools` invalidates the system-prompt KV prefix at
        // ~token 1404 on llama.cpp Jinja templates, while
        // `additionalProperties: false` requires the property to be declared
        // whenever the model invokes it).
        crate::agent::task_continuity::inject_new_operation_protocol_for_all_llm_tools(
            &mut available,
        );
        Some(available)
    }

    /// Estimated tokens already committed to pinned skill chunks (same shape
    /// as the production assemble path). Used to reserve shared budget for
    /// mid-turn [`set_skill_context`] loads.
    async fn estimate_pinned_skill_tokens(&self) -> usize {
        use crate::agent::tokenizer::estimate_tokens;

        let pinned = self.pinned_skills.read().await.clone();
        if pinned.is_empty() {
            return 0;
        }
        let Some(registry) = self.skill_registry.read().await.clone() else {
            return 0;
        };
        let registry_guard = registry.read().await;
        let mut body = String::new();
        let budget = skill_bodies_token_budget(self.max_context_length().await);
        for skill_id in &pinned {
            if let Some(skill) = registry_guard.get(skill_id) {
                let chunk = format!(
                    "## Pinned Skill: {}\n{}",
                    skill.metadata.name,
                    skill.body_within_budget()
                );
                let (outcome, piece) = plan_skill_body_append(&body, &chunk, budget);
                if matches!(outcome, SkillBodyAppendOutcome::Skipped) {
                    break;
                }
                body.push_str(&piece);
                if matches!(outcome, SkillBodyAppendOutcome::Truncated) {
                    break;
                }
            }
        }
        estimate_tokens(&body)
    }

    /// Invalidate the system prompt cache.
    /// Call this when tools or configuration changes.
    pub async fn invalidate_prompt_cache(&self) {
        *self.system_prompt_cache.write().await = None;
        *self.cached_tools_hash.write().await = None;
    }

    /// Build the base system prompt (without user-specific parts).
    /// This is cached to avoid rebuilding on every request.
    async fn build_base_system_prompt(&self) -> String {
        use crate::prompts::PromptBuilder;

        let has_chat_vlm = self.has_chat_vlm_backend().await;
        let sysone_vision_only = !has_chat_vlm && self.has_active_sysone_vision();
        let supports_vision = has_chat_vlm || sysone_vision_only;
        let native_vision = self.supports_multimodal().await;
        let cache_key = format!(
            "base_prompt_v:{}:nv:{}:s1:{}",
            supports_vision, native_vision, sysone_vision_only
        );

        // Check cache first — key includes vision flags to invalidate on VLM/model change
        {
            let cache_read = self.system_prompt_cache.read().await;
            if let Some((cached_key, cached)) = cache_read.as_ref()
                && cached_key == &cache_key
            {
                return cached.clone();
            }
        }

        // Build base prompt using PromptBuilder
        let base_prompt = PromptBuilder::new()
            .with_thinking(true)
            .with_vision(supports_vision)
            .with_native_vision(native_vision)
            .with_sysone_vision_only(sysone_vision_only)
            .build_system_prompt();

        let prompt = base_prompt;

        {
            let mut cache_write = self.system_prompt_cache.write().await;
            *cache_write = Some((cache_key, prompt.clone()));
        }

        prompt
    }

    /// Build the base system prompt with current time injected.
    /// This replaces the time placeholders with actual time values using the configured global timezone.
    pub async fn build_base_system_prompt_with_time(&self, timezone: Option<&str>) -> String {
        // Get the base prompt (which contains placeholders), then resolve them.
        let base_prompt = self.build_base_system_prompt().await;
        self.inject_time_placeholders(base_prompt, timezone).await
    }

    /// Build system prompt with tool descriptions.
    /// Uses enhanced prompts from prompts module for better conversation quality.
    /// Uses cached base prompt with time placeholders replaced and adds user-specific parts.
    pub(crate) async fn build_system_prompt_with_tools(
        &self,
        user_message: Option<&str>,
    ) -> String {
        let prompt = self.assemble_system_prompt(user_message).await;
        self.inject_time_placeholders(prompt, None).await
    }

    /// Subtract the calibrated token cost of an optional `[Turn Context]` user
    /// message from the available conversation history budget.
    async fn subtract_turn_context_budget(
        &self,
        available_tokens: usize,
        turn_context: Option<&str>,
    ) -> usize {
        let Some(ctx) = turn_context else {
            return available_tokens;
        };
        let factor = self.prompt_calibration_factor().await;
        let cost = crate::agent::token_calibration::apply_calibration(estimate_tokens(ctx), factor)
            .saturating_add(10); // ~10 tokens for extra user-message role markers
        available_tokens.saturating_sub(cost)
    }

    /// Assemble session-pinned skill blocks under the shared skill-body budget.
    async fn assemble_pinned_skill_block(&self) -> String {
        if crate::skills::disabled_by_env() {
            return String::new();
        }
        let pinned = self.pinned_skills.read().await.clone();
        let mut pinned_chunks: Vec<(String, String)> = Vec::new();
        if !pinned.is_empty()
            && let Some(registry) = self.skill_registry.read().await.clone()
        {
            let registry_guard = registry.read().await;
            for skill_id in &pinned {
                if let Some(skill) = registry_guard.get(skill_id) {
                    pinned_chunks.push((
                        skill_id.clone(),
                        format!(
                            "## Pinned Skill: {}\n{}",
                            skill.metadata.name,
                            skill.body_within_budget()
                        ),
                    ));
                }
            }
        }
        let budget = skill_bodies_token_budget(self.max_context_length().await);
        build_skill_injection_block(&pinned_chunks, None, budget)
    }

    /// Assemble the session-static `messages[0]` system prefix without resolving
    /// volatile time placeholders or injecting per-turn dynamic state:
    ///   1. Static base prompt
    ///   2. Session suffix (`system_prompt_suffix`)
    ///   3. Conversation summary (`with_history_summary`, stable between compactions)
    ///
    /// Keeping turn-volatile blocks (single-shot `/skill` `## Pinned Skill:`,
    /// `## Skill Reference`, `## Active Task State`, session album, `## Current Task:`)
    /// OUT of `messages[0]` keeps `messages[0]` and all subsequent prior-turn history
    /// byte-identical across turns, preserving both token-level KV prefixes (`llama.cpp`)
    /// and message-boundary KV caches (RK1828). `inject_time_placeholders` then
    /// appends sticky `## Current time`.
    async fn assemble_static_system_prompt(&self, history: Option<&[Message]>) -> String {
        let mut prompt = self.build_base_system_prompt().await;

        if let Some(suffix) = self.system_prompt_suffix.read().await.clone()
            && !suffix.trim().is_empty()
        {
            prompt.push_str("\n\n");
            prompt.push_str(suffix.trim());
            prompt.push('\n');
        }

        Self::with_history_summary(prompt, history)
    }

    /// Collect turn-volatile context sections in fixed order:
    ///   1. Single-shot `/skill` body (`## Pinned Skill: ...`)
    ///   2. Transient skill body (`## Skill Reference`) & recent-usage note
    ///   3. Task state (`## Active Task State`)
    ///   4. Session image album
    ///   5. Optional one-shot `exclude_skill` fallback notice
    async fn assemble_turn_dynamic_sections(
        &self,
        _user_message: Option<&str>,
        exclude_skill: bool,
        pinned_block: &str,
    ) -> Vec<String> {
        let omit_ephemeral = self.is_rknn3_append_only().await;
        let mut sections: Vec<String> = Vec::new();

        if !crate::skills::disabled_by_env() {
            let trimmed_pinned = pinned_block.trim();
            if !trimmed_pinned.is_empty() {
                sections.push(trimmed_pinned.to_string());
            }
            let budget = skill_bodies_token_budget(self.max_context_length().await);
            let transient = self.get_skill_context().await;
            let transient_body_present = transient.as_deref().is_some_and(|b| !b.trim().is_empty());
            if let Some(body) = transient.as_deref()
                && !body.trim().is_empty()
            {
                let chunk = format!(
                    "## Skill Reference\nCommands in this skill are canonical — use them exactly; don't guess subcommand names.\n\n{body}"
                );
                let (outcome, piece) = plan_skill_body_append(pinned_block, &chunk, budget);
                match outcome {
                    SkillBodyAppendOutcome::Skipped => {
                        tracing::warn!(
                            budget_tokens = budget,
                            "transient skill reference skipped: shared skill body budget exhausted"
                        );
                    }
                    SkillBodyAppendOutcome::Truncated => {
                        tracing::warn!(
                            budget_tokens = budget,
                            "transient skill reference truncated to fit shared skill body budget"
                        );
                        if !piece.trim().is_empty() {
                            sections.push(piece.trim().to_string());
                        }
                    }
                    SkillBodyAppendOutcome::Full => {
                        if !piece.trim().is_empty() {
                            sections.push(piece.trim().to_string());
                        }
                    }
                    SkillBodyAppendOutcome::AlreadyPresent => {}
                }
            }
            // Cross-turn/within-turn usage note: ALWAYS rendered when any guide
            // was consulted — including while bodies are present, so a later load
            // the shared budget skipped is visible as "not in context" in the
            // very same request (review P1-2: state must reach the model, not
            // just the logs). Skip on strict append-only RKNN3 unless an active
            // transient guide body is already being attached this round.
            if !omit_ephemeral || transient_body_present {
                let recent_note = {
                    let guard = self.skill_context.read().await;
                    recent_skill_note(&guard.recent)
                };
                if let Some(note) = recent_note
                    && !note.trim().is_empty()
                {
                    sections.push(note.trim().to_string());
                }
            }
        }

        // G2 TaskState (goal / confirmed steps / next) — production path.
        // Omitted on RKNN3 append-only runtimes so persisted history stays a
        // strict prefix across ReAct rounds and turns.
        if !omit_ephemeral && let Some(section) = self.task_state_prompt.read().await.clone() {
            let trimmed = section.trim();
            if !trimmed.is_empty() {
                sections.push(trimmed.to_string());
            }
        }

        // Live device-type counts & optional NEOMIND_BOUNDARY_RULES — kept inside
        // `[Turn Context]` (never `messages[0]`) so `messages[0]` stays byte-identical
        // across turns and zero extra tokens are emitted when no devices exist.
        if !omit_ephemeral {
            if let Some(ci) = self.capability_index.read().await.clone() {
                let state_snapshot = ci.build_system_state_snapshot().await;
                let trimmed_state = state_snapshot.trim();
                if !trimmed_state.is_empty() {
                    sections.push(trimmed_state.to_string());
                }
            }
            if !crate::skills::disabled_by_env()
                && let Some(registry) = self.skill_registry.read().await.clone()
            {
                let pinned_ids = self.pinned_skills.read().await.clone();
                let catalog = {
                    let guard = registry.read().await;
                    let all_skills = guard.list();
                    format_non_builtin_skills_catalog(&all_skills, &pinned_ids)
                };
                if !catalog.is_empty() {
                    sections.push(catalog);
                }
            }
            let boundary = crate::prompts::CapabilityIndex::boundary_rules();
            let trimmed_boundary = boundary.trim();
            if !trimmed_boundary.is_empty() {
                sections.push(trimmed_boundary.to_string());
            }
        }

        // Session image album (durable /api/images/… handles + recent captions).
        if let Some(album) = self.session_album_prompt.read().await.clone() {
            let trimmed = album.trim();
            if !trimmed.is_empty() {
                sections.push(trimmed.to_string());
            }
        }

        // Per-turn trajectory distillation guide for explicit skill-authoring turns.
        if let Some(distill) = self.skill_distill_prompt.read().await.clone() {
            let trimmed = distill.trim();
            if !trimmed.is_empty() {
                sections.push(trimmed.to_string());
            }
        }

        if exclude_skill {
            sections.push(
                "For this request only, the skill tool is unavailable. Use remaining tools within the original user's scope, or answer from verified results. Do not invent missing prerequisites because guide lookup failed."
                    .to_string(),
            );
        }

        sections
    }

    /// Assemble the static `messages[0]` system prompt (with sticky time tail)
    /// and the optional trailing `[Turn Context]` user message in a single pass
    /// so `assemble_pinned_skill_block` is evaluated once per request.
    async fn assemble_prompt_parts(
        &self,
        user_message: Option<&str>,
        history: Option<&[Message]>,
        exclude_skill: bool,
    ) -> (String, Option<String>) {
        let pinned_block = self.assemble_pinned_skill_block().await;
        let assembled = self.assemble_static_system_prompt(history).await;
        let system = self.inject_time_placeholders(assembled, None).await;
        let sections = self
            .assemble_turn_dynamic_sections(user_message, exclude_skill, &pinned_block)
            .await;
        let turn_context = if sections.is_empty() {
            None
        } else {
            Some(format!("[Turn Context]\n{}", sections.join("\n\n")))
        };
        (system, turn_context)
    }

    /// Assemble session/skill context without resolving volatile time fields.
    /// Thin wrapper delegating to [`Self::assemble_system_prompt_with_history`].
    async fn assemble_system_prompt(&self, user_message: Option<&str>) -> String {
        self.assemble_system_prompt_with_history(user_message, None)
            .await
    }

    /// Assemble full single-string system prompt for budget probes and direct
    /// unit helpers (`build_system_prompt_with_tools`). Production chat paths use
    /// [`Self::assemble_prompt_parts`] so `messages[0]` stays static across turns.
    async fn assemble_system_prompt_with_history(
        &self,
        user_message: Option<&str>,
        history: Option<&[Message]>,
    ) -> String {
        let pinned_block = self.assemble_pinned_skill_block().await;
        let mut prompt = self.assemble_static_system_prompt(history).await;
        let dynamic = self
            .assemble_turn_dynamic_sections(user_message, false, &pinned_block)
            .await;
        for section in dynamic {
            prompt.push_str("\n\n");
            prompt.push_str(&section);
            prompt.push('\n');
        }
        prompt
    }

    /// History filtering intentionally discards old platform prompts. Keep the
    /// context builder's summary in the CURRENT system prompt before budgeting
    /// history, otherwise both summarized messages and their replacement vanish.
    fn with_history_summary(mut prompt: String, history: Option<&[Message]>) -> String {
        for message in history.into_iter().flatten() {
            if message.role == neomind_core::MessageRole::System {
                let text = message.content.as_text();
                if text.starts_with(crate::agent::types::CONVERSATION_SUMMARY_PREFIX) {
                    prompt.push_str("\n\n");
                    prompt.push_str(&text);
                }
            }
        }
        prompt
    }

    /// Resolve time placeholders or append `## Current time` strictly at the
    /// end of an assembled system prompt.
    ///
    /// Uses the session-sticky pinned timestamp when present so multi-round
    /// ReAct calls and consecutive turns emit a byte-identical tail and avoid
    /// invalidating the local KV-prefix cache.
    async fn inject_time_placeholders(&self, prompt: String, timezone: Option<&str>) -> String {
        use crate::prompts::{
            CURRENT_TIME_PLACEHOLDER, LOCAL_TIME_PLACEHOLDER, TIMEZONE_PLACEHOLDER,
        };

        // Reuse the pinned timestamp when available; fall back to Utc::now().
        let now = self
            .turn_timestamp
            .read()
            .await
            .unwrap_or_else(chrono::Utc::now);
        let current_time_utc = now.format("%Y-%m-%d %H:%M:%S UTC").to_string();

        // Use self.global_timezone first, then parameter, then default
        let effective_timezone = self
            .global_timezone
            .read()
            .await
            .as_ref()
            .cloned()
            .or_else(|| timezone.map(|s| s.to_string()))
            .unwrap_or_else(|| "Asia/Shanghai".to_string());

        // Parse timezone to get local time
        let tz = effective_timezone
            .parse::<chrono_tz::Tz>()
            .unwrap_or(chrono_tz::Tz::Asia__Shanghai); // Default to Shanghai on error

        let local_time = now
            .with_timezone(&tz)
            .format("%Y-%m-%d %H:%M:%S")
            .to_string();

        // Get additional time context for better LLM understanding
        let day_of_week = now.with_timezone(&tz).format("%A").to_string();
        let date_str = now.with_timezone(&tz).format("%B %d, %Y").to_string();

        // Get time period description (morning, afternoon, evening, night)
        let hour_str = now.with_timezone(&tz).format("%H").to_string();
        let hour: u32 = hour_str.parse().unwrap_or(12);
        let time_period = match hour {
            5..=11 => "Morning",
            12..=13 => "Noon",
            14..=17 => "Afternoon",
            18..=22 => "Evening",
            _ => "Night",
        };

        // Build enhanced time context
        let local_time_with_context = format!(
            "{} {} ({}{})",
            date_str, local_time, time_period, day_of_week
        );

        let has_placeholder = prompt.contains(CURRENT_TIME_PLACEHOLDER)
            || prompt.contains(LOCAL_TIME_PLACEHOLDER)
            || prompt.contains(TIMEZONE_PLACEHOLDER);

        if has_placeholder {
            prompt
                .replace(CURRENT_TIME_PLACEHOLDER, &current_time_utc)
                .replace(LOCAL_TIME_PLACEHOLDER, &local_time_with_context)
                .replace(TIMEZONE_PLACEHOLDER, &effective_timezone)
        } else {
            let trimmed = prompt.trim_end();
            format!(
                "{trimmed}\n\n## Current time\n- Current Time (UTC): {current_time_utc}\n- Local: {local_time_with_context}\n- Timezone: {effective_timezone}\n"
            )
        }
    }

    /// Update the model name.
    pub async fn update_model(&self, model: String) {
        let mut model_guard = self.model.write().await;
        *model_guard = Some(model);
    }

    /// Check if the LLM backend is ready.
    pub async fn is_ready(&self) -> bool {
        if self.uses_instance_manager()
            && let Some(manager) = &self.instance_manager
        {
            return manager.get_active_instance().is_some();
        }
        let llm_guard = self.llm.read().await;
        llm_guard.as_ref().is_some()
    }

    /// Send a chat message and get a response.
    pub async fn chat(&self, user_message: impl Into<String>) -> AgentResult<ChatResponse> {
        self.chat_internal(user_message, None, None).await
    }

    /// Send a chat message with an explicit per-call thinking override.
    ///
    /// [race-free background work] Background summarization used to mutate
    /// the interface-global thinking flag (set false -> call -> restore): a
    /// user turn started during the multi-second summary call ran with
    /// thinking silently off, a user toggle made mid-summary was clobbered
    /// by the restore, and an abort between set/restore left thinking
    /// disabled forever. A per-call override touches no shared state.
    pub async fn chat_with_thinking(
        &self,
        user_message: impl Into<String>,
        thinking_override: Option<bool>,
    ) -> AgentResult<ChatResponse> {
        self.chat_internal(user_message, None, thinking_override)
            .await
    }

    /// Tool-free, agent-prompt-free non-streaming completion for auxiliary tasks
    /// (such as conversation summarization) that must not inherit the IoT agent's
    /// system prompt or tool schemas.
    pub async fn chat_plain_with_thinking(
        &self,
        system_prompt: &str,
        user_message: impl Into<String>,
        thinking_override: Option<bool>,
    ) -> AgentResult<ChatResponse> {
        *self.last_finish_reason.lock().await = None;
        self.last_stream_tool_calls.lock().await.clear();
        let user_message = user_message.into();
        let _permit = self.limiter.acquire().await;
        let _fg_guard = ForegroundChatGuard::acquire();
        let start = Instant::now();

        let model_from_config = self.model.read().await.as_ref().cloned();
        let model = if let Some(m) = model_from_config {
            m
        } else {
            let llm_guard = self.llm.read().await;
            if let Some(ref llm) = *llm_guard {
                llm.model_name().to_string()
            } else {
                "qwen3.5:4b".to_string()
            }
        };

        let (thinking_enabled, thinking_effort) =
            self.effective_thinking_control(thinking_override).await;
        let (eff_temp, eff_top_p, eff_top_k, _static_max_tokens) =
            self.get_effective_params().await;
        let max_context = self.max_context_length().await;

        let params = neomind_core::llm::backend::GenerationParams {
            temperature: Some(eff_temp),
            top_p: Some(eff_top_p),
            top_k: Some(eff_top_k as u32),
            max_tokens: None,
            stop: None,
            frequency_penalty: None,
            presence_penalty: None,
            thinking_enabled,
            thinking_effort,
            max_context: Some(max_context),
            json_mode: None,
            json_schema: None,
            cache_prompt: Some(false), // Multi-slot servers route to aux slot; keeps Slot 0 KV intact
            reasoning_budget: None,
            grammar: None,
        };

        let messages = vec![Message::system(system_prompt), Message::user(&user_message)];
        let input = LlmInput {
            messages,
            params,
            model: Some(model),
            stream: false,
            tools: None,
            tool_choice: None,
        };

        let llm = self.get_runtime().await?;
        let output = llm
            .generate(input)
            .await
            .map_err(|e| NeoMindError::Llm(e.to_string()))?;

        let duration = start.elapsed();
        let tokens_used = output
            .usage
            .map(|u| u.completion_tokens as usize)
            .unwrap_or_else(|| output.text.split_whitespace().count());

        Ok(ChatResponse {
            text: output.text,
            tokens_used,
            duration,
            finish_reason: format!("{:?}", output.finish_reason),
            thinking: output.thinking,
        })
    }

    /// Ultra-short, non-thinking, uncached plain completion used as a semantic stop gate.
    /// Does not modify `last_finish_reason` or `last_stream_tool_calls`. On multi-slot
    /// `llama-server` instances (`total_slots >= 2`), `cache_prompt: Some(false)` routes
    /// to the auxiliary slot (`id_slot = total_slots - 1`) to keep Slot 0 KV intact;
    /// on single-slot (`--parallel 1`) servers it still overwrites Slot 0 during prefill.
    pub async fn classify_plain_short(
        &self,
        system_prompt: &str,
        user_message: impl Into<String>,
        max_tokens: usize,
    ) -> AgentResult<String> {
        self.classify_plain_short_with_grammar(system_prompt, user_message, max_tokens, None)
            .await
    }

    /// Like [`Self::classify_plain_short`], with an optional GBNF `grammar` constraint
    /// forwarded to backends that support it (e.g., `llama.cpp`).
    pub async fn classify_plain_short_with_grammar(
        &self,
        system_prompt: &str,
        user_message: impl Into<String>,
        max_tokens: usize,
        grammar: Option<&str>,
    ) -> AgentResult<String> {
        let user_message = user_message.into();
        let _permit = self.limiter.acquire().await;
        let _fg_guard = ForegroundChatGuard::acquire();

        let model_from_config = self.model.read().await.as_ref().cloned();
        let model = if let Some(m) = model_from_config {
            m
        } else {
            let llm_guard = self.llm.read().await;
            if let Some(ref llm) = *llm_guard {
                llm.model_name().to_string()
            } else {
                "qwen3.5:4b".to_string()
            }
        };

        let max_context = self.max_context_length().await;
        let params = neomind_core::llm::backend::GenerationParams {
            temperature: Some(0.0),
            top_p: Some(1.0),
            top_k: Some(1),
            max_tokens: Some(max_tokens),
            stop: None,
            frequency_penalty: None,
            presence_penalty: None,
            thinking_enabled: Some(false),
            thinking_effort: None,
            max_context: Some(max_context),
            json_mode: None,
            json_schema: None,
            cache_prompt: Some(false),
            reasoning_budget: Some(0),
            grammar: grammar.map(str::to_string),
        };

        let messages = vec![Message::system(system_prompt), Message::user(&user_message)];
        let input = LlmInput {
            messages,
            params,
            model: Some(model),
            stream: false,
            tools: None,
            tool_choice: None,
        };

        let llm = self.get_runtime().await?;
        let output = llm
            .generate(input)
            .await
            .map_err(|e| NeoMindError::Llm(e.to_string()))?;
        Ok(output.text)
    }

    /// Send a chat message with conversation history.
    pub async fn chat_with_history(
        &self,
        user_message: impl Into<String>,
        history: &[Message],
    ) -> AgentResult<ChatResponse> {
        self.chat_internal(user_message, Some(history), None).await
    }

    /// Send a multimodal message (with images) with conversation history.
    /// This is used when the user sends images along with their text.
    pub async fn chat_multimodal_with_history(
        &self,
        user_message: Message, // Can contain text + images
        history: &[Message],
    ) -> AgentResult<ChatResponse> {
        self.chat_internal_message(user_message, Some(history))
            .await
    }

    /// Internal chat implementation.
    async fn chat_internal(
        &self,
        user_message: impl Into<String>,
        history: Option<&[Message]>,
        thinking_override: Option<bool>,
    ) -> AgentResult<ChatResponse> {
        let user_message: String = user_message.into();

        // Clear transient skill context and pin timestamp for this turn
        self.clear_skill_context().await;
        self.pin_turn_timestamp().await;

        let max_ctx = self.max_context_length().await;

        // Acquire permit for concurrency limiting
        let _permit = self.limiter.acquire().await;
        let _fg_guard = ForegroundChatGuard::acquire();

        let start = Instant::now();

        let model_arc = Arc::clone(&self.model);

        // Check if we have tools registered
        let has_tools = !self.tool_definitions.read().await.is_empty();

        let (system_prompt, turn_context) = if has_tools {
            self.assemble_prompt_parts(Some(&user_message), history, false)
                .await
        } else {
            (
                Self::with_history_summary(self.system_prompt.read().await.clone(), history),
                None,
            )
        };

        // Build input outside the lock
        let model_guard = model_arc.read().await;
        let model_from_config = model_guard.as_ref().cloned();
        drop(model_guard);

        // If no model is configured, try to get it from the LLM runtime
        let model = if let Some(m) = model_from_config {
            m
        } else {
            // Try to get model name from the runtime
            let llm_guard = self.llm.read().await;
            if let Some(ref llm) = *llm_guard {
                llm.model_name().to_string()
            } else {
                // Ultimate fallback
                "qwen3.5:4b".to_string()
            }
        };

        // Get thinking control - priority: local setting > instance setting.
        let (thinking_enabled, thinking_effort) =
            self.effective_thinking_control(thinking_override).await;

        tracing::debug!(
            thinking_enabled = ?thinking_enabled,
            thinking_effort = ?thinking_effort,
            uses_instance_manager = self.uses_instance_manager(),
            "LlmInterface chat_stream_internal"
        );

        // Get effective parameters from backend instance or local config
        let (eff_temp, eff_top_p, eff_top_k, _static_max_tokens) =
            self.get_effective_params().await;

        // Don't set max_tokens — let the LLM backend use its own default.
        // Backends (Ollama, OpenAI-compatible) have their own num_predict limits.

        let params = neomind_core::llm::backend::GenerationParams {
            temperature: Some(eff_temp),
            top_p: Some(eff_top_p),
            top_k: Some(eff_top_k as u32),
            max_tokens: None,
            stop: None,
            frequency_penalty: None,
            presence_penalty: None,
            thinking_enabled,
            thinking_effort,
            max_context: Some(max_ctx),
            // Chat path — no JSON constraint (structured extraction sets this).
            json_mode: None,
            json_schema: None,
            cache_prompt: None,
            reasoning_budget: None,
            grammar: None,
        };

        let system_msg = Message::system(&system_prompt);
        let turn_context_msg = turn_context.as_deref().map(Message::user);
        let user_msg = Message::user(&user_message);

        // Build messages with history if provided, truncated to fit context window
        let mut history_reason = crate::agent::history_select::HistorySelectReason::Fits;
        let mut available_tokens_obs = 0usize;
        let mut history_before_trim: Vec<Message> = Vec::new();
        let mut selected_history: Vec<Message> = Vec::new();
        let messages = if let Some(hist) = history {
            let mut msgs = vec![system_msg];

            let history_msgs: Vec<&Message> = hist
                .iter()
                .filter(|msg| msg.role != neomind_core::MessageRole::System)
                .collect();
            history_before_trim = history_msgs.iter().map(|m| (*m).clone()).collect();

            let (available_tokens, _prompt_budget) = self
                .compute_history_budget(
                    max_ctx,
                    &system_prompt,
                    &user_message,
                    history_msgs.len(),
                    has_tools,
                    false,
                    false,
                )
                .await;
            let available_tokens = self
                .subtract_turn_context_budget(available_tokens, turn_context.as_deref())
                .await;
            available_tokens_obs = available_tokens;

            let calibration_factor = self.prompt_calibration_factor().await;
            let replay_reasoning = self.replays_reasoning().await;
            let selected = self.select_history_for_prompt(
                &history_msgs,
                available_tokens,
                calibration_factor,
                replay_reasoning,
                "Truncated conversation history to fit context window",
            );
            history_reason = selected.reason;
            selected_history = selected.messages.clone();
            msgs.extend(selected.messages);

            if let Some(ctx_msg) = turn_context_msg {
                msgs.push(ctx_msg);
            }
            msgs.push(user_msg);
            msgs
        } else {
            let mut msgs = vec![system_msg];
            if let Some(ctx_msg) = turn_context_msg {
                msgs.push(ctx_msg);
            }
            msgs.push(user_msg);
            msgs
        };

        // Outer context window (streaming layer) may have evicted the newest
        // complete tool group under hard budget — the inner survives-check
        // below inspects the already-trimmed window and would vacuously pass.
        // Consume the flag only on tool-capable requests.
        let outer_window_dropped_latest_feedback = if has_tools {
            self.take_history_window_dropped_latest_feedback()
        } else {
            false
        };
        let attach_tools = crate::agent::history_select::tools_allowed_after_history_select(
            history_reason,
            &history_before_trim,
            &selected_history,
            has_tools,
            outer_window_dropped_latest_feedback,
        );
        if has_tools && !attach_tools {
            tracing::warn!(
                reason = ?history_reason,
                outer_window_dropped_latest_feedback,
                "no_feedback_degrade_no_tools: refusing tool-enabled assemble when latest tool feedback cannot be kept"
            );
        }

        // Get tool definitions — no vision filtering here (chat_internal is
        // text-only; chat_internal_message handles image filtering separately).
        let tools_input = if attach_tools {
            let tools = self.tool_definitions.read().await;
            let result = if tools.is_empty() {
                None
            } else {
                Some(tools.clone())
            };
            drop(tools);
            result
        } else {
            None
        };

        self.observe_send_boundary(
            &messages,
            &history_before_trim,
            available_tokens_obs,
            tools_input.as_deref(),
            "chat_internal",
        )
        .await;

        let input = LlmInput {
            messages,
            params,
            model: Some(model),
            stream: false,
            tools: tools_input,
            tool_choice: None,
        };

        // Get runtime using instance manager if enabled
        let llm = self.get_runtime().await?;

        let output = llm
            .generate(input)
            .await
            .map_err(|e| NeoMindError::Llm(e.to_string()))?;

        let duration = start.elapsed();
        let tokens_used = output
            .usage
            .map(|u| u.completion_tokens as usize)
            .unwrap_or_else(|| output.text.split_whitespace().count());

        Ok(ChatResponse {
            text: output.text,
            tokens_used,
            duration,
            finish_reason: format!("{:?}", output.finish_reason),
            thinking: output.thinking,
        })
    }

    /// Internal chat implementation that accepts a Message directly (for multimodal).
    async fn chat_internal_message(
        &self,
        user_message: Message, // Can contain text + images
        history: Option<&[Message]>,
    ) -> AgentResult<ChatResponse> {
        // Clear transient skill context and pin timestamp for this turn
        self.clear_skill_context().await;
        self.pin_turn_timestamp().await;

        let max_ctx = self.max_context_length().await;

        // Acquire permit for concurrency limiting
        let _permit = self.limiter.acquire().await;
        let _fg_guard = ForegroundChatGuard::acquire();

        let start = Instant::now();

        let model_arc = Arc::clone(&self.model);

        // Check if we have tools registered
        let has_tools = !self.tool_definitions.read().await.is_empty();

        let (system_prompt, turn_context) = if has_tools {
            // Extract text from user message for dynamic intent/turn context
            let user_text = user_message.content.as_text();
            let user_text_opt = if user_text.trim().is_empty() {
                None
            } else {
                Some(user_text.as_str())
            };
            self.assemble_prompt_parts(user_text_opt, history, false)
                .await
        } else {
            (
                Self::with_history_summary(self.system_prompt.read().await.clone(), history),
                None,
            )
        };

        // Build input outside the lock
        let model_guard = model_arc.read().await;
        let model_from_config = model_guard.as_ref().cloned();
        drop(model_guard);

        // If no model is configured, try to get it from the LLM runtime
        let model = if let Some(m) = model_from_config {
            m
        } else {
            // Try to get model name from the runtime
            let llm_guard = self.llm.read().await;
            if let Some(ref llm) = *llm_guard {
                llm.model_name().to_string()
            } else {
                // Ultimate fallback
                "qwen3.5:4b".to_string()
            }
        };

        // Get thinking control - priority: local setting > instance setting.
        let (thinking_enabled, thinking_effort) = self.effective_thinking_control(None).await;

        // Get effective parameters from backend instance or local config
        let (eff_temp, eff_top_p, eff_top_k, _static_max_tokens) =
            self.get_effective_params().await;

        // Don't set max_tokens — let the LLM backend use its own default.
        // Backends (Ollama, OpenAI-compatible) have their own num_predict limits.

        let params = neomind_core::llm::backend::GenerationParams {
            temperature: Some(eff_temp),
            top_p: Some(eff_top_p),
            top_k: Some(eff_top_k as u32),
            max_tokens: None,
            stop: None,
            frequency_penalty: None,
            presence_penalty: None,
            thinking_enabled,
            thinking_effort,
            max_context: Some(max_ctx),
            // Chat path — no JSON constraint (structured extraction sets this).
            json_mode: None,
            json_schema: None,
            cache_prompt: None,
            reasoning_budget: None,
            grammar: None,
        };

        let system_msg = Message::system(&system_prompt);
        let turn_context_msg = turn_context.as_deref().map(Message::user);

        // Helper function to check if a message has empty content
        fn is_message_empty(msg: &Message) -> bool {
            use neomind_core::Content;
            match &msg.content {
                Content::Text(s) => s.is_empty(),
                Content::Parts(parts) => parts.is_empty(),
            }
        }

        // Build messages with history if provided, truncated to fit context window
        let mut history_reason = crate::agent::history_select::HistorySelectReason::Fits;
        let mut available_tokens_obs = 0usize;
        let mut history_before_trim: Vec<Message> = Vec::new();
        let mut selected_history: Vec<Message> = Vec::new();
        let messages = if let Some(hist) = history {
            let mut msgs = vec![system_msg];

            let history_msgs: Vec<&Message> = hist
                .iter()
                .filter(|msg| msg.role != neomind_core::MessageRole::System)
                .collect();
            history_before_trim = history_msgs.iter().map(|m| (*m).clone()).collect();

            let user_text = user_message.content.as_text();
            let (available_tokens, _prompt_budget) = self
                .compute_history_budget(
                    max_ctx,
                    &system_prompt,
                    &user_text,
                    history_msgs.len(),
                    has_tools,
                    user_message.has_images(),
                    false,
                )
                .await;
            let available_tokens = self
                .subtract_turn_context_budget(available_tokens, turn_context.as_deref())
                .await;
            available_tokens_obs = available_tokens;

            let calibration_factor = self.prompt_calibration_factor().await;
            let replay_reasoning = self.replays_reasoning().await;
            let selected = self.select_history_for_prompt(
                &history_msgs,
                available_tokens,
                calibration_factor,
                replay_reasoning,
                "Truncated conversation history to fit context window",
            );
            history_reason = selected.reason;
            selected_history = selected.messages.clone();
            msgs.extend(selected.messages);

            if let Some(ctx_msg) = turn_context_msg {
                msgs.push(ctx_msg);
            }
            if !is_message_empty(&user_message) {
                msgs.push(user_message);
            }
            msgs
        } else {
            let mut msgs = vec![system_msg];
            if let Some(ctx_msg) = turn_context_msg {
                msgs.push(ctx_msg);
            }
            if !is_message_empty(&user_message) {
                msgs.push(user_message);
            }
            msgs
        };

        // Outer context window (streaming layer) may have evicted the newest
        // complete tool group under hard budget — the inner survives-check
        // below inspects the already-trimmed window and would vacuously pass.
        // Consume the flag only on tool-capable requests.
        let outer_window_dropped_latest_feedback = if has_tools {
            self.take_history_window_dropped_latest_feedback()
        } else {
            false
        };
        let attach_tools = crate::agent::history_select::tools_allowed_after_history_select(
            history_reason,
            &history_before_trim,
            &selected_history,
            has_tools,
            outer_window_dropped_latest_feedback,
        );
        if has_tools && !attach_tools {
            tracing::warn!(
                reason = ?history_reason,
                outer_window_dropped_latest_feedback,
                "no_feedback_degrade_no_tools: refusing tool-enabled assemble when latest tool feedback cannot be kept"
            );
        }

        // Filter out `"vision"` via the shared profile policy.
        let has_user_images = messages.last().is_some_and(|m| m.has_images());
        let hide_vision = if attach_tools {
            let vlm_available = self.any_vlm_available().await;
            let profile = crate::agent::tool_profile::select_tool_profile(max_ctx);
            !crate::agent::tool_profile::vision_exposed_in_profile(
                profile,
                has_user_images,
                vlm_available,
            )
        } else {
            false
        };
        let tools_input = if attach_tools {
            let tools = self.tool_definitions.read().await;
            let result = if tools.is_empty() {
                None
            } else if hide_vision {
                let filtered: Vec<_> = tools
                    .iter()
                    .filter(|t| t.name != "vision")
                    .cloned()
                    .collect();
                if filtered.is_empty() {
                    None
                } else {
                    Some(filtered)
                }
            } else {
                Some(tools.clone())
            };
            drop(tools);
            result
        } else {
            None
        };

        self.observe_send_boundary(
            &messages,
            &history_before_trim,
            available_tokens_obs,
            tools_input.as_deref(),
            "chat_internal_message",
        )
        .await;

        let input = LlmInput {
            messages,
            params,
            model: Some(model),
            stream: false,
            tools: tools_input,
            tool_choice: None,
        };

        // Get runtime using instance manager if enabled
        let llm = self.get_runtime().await?;

        let output = llm
            .generate(input)
            .await
            .map_err(|e| NeoMindError::Llm(e.to_string()))?;

        let duration = start.elapsed();
        let tokens_used = output
            .usage
            .map(|u| u.completion_tokens as usize)
            .unwrap_or_else(|| output.text.split_whitespace().count());

        Ok(ChatResponse {
            text: output.text,
            tokens_used,
            duration,
            finish_reason: format!("{:?}", output.finish_reason),
            thinking: output.thinking,
        })
    }

    /// Send a chat message with streaming response, with conversation history.
    /// Thinking is controlled by the instance/user thinking_enabled setting.
    pub async fn chat_stream_with_history(
        &self,
        user_message: impl Into<String>,
        history: &[Message],
    ) -> AgentResult<Pin<Box<dyn Stream<Item = AgentResult<(String, bool)>> + Send>>> {
        self.clear_pinned_turn_context().await;
        self.pin_turn_timestamp().await;
        self.chat_stream_internal(user_message, Some(history), true, None, None)
            .await
    }

    /// Same as `chat_stream_with_history` but with an explicit thinking override.
    ///
    /// Pass `Some(false)` to disable thinking (useful for post-tool-execution rounds
    /// where thinking models waste generation budget on reasoning instead of content).
    /// Pass `None` to use the default thinking setting.
    pub async fn chat_stream_with_history_thinking(
        &self,
        user_message: impl Into<String>,
        history: &[Message],
        thinking_override: Option<bool>,
    ) -> AgentResult<Pin<Box<dyn Stream<Item = AgentResult<(String, bool)>> + Send>>> {
        self.clear_pinned_turn_context().await;
        self.pin_turn_timestamp().await;
        self.chat_stream_internal(user_message, Some(history), true, thinking_override, None)
            .await
    }

    /// Continue one user task without reclassifying tool output as a new intent.
    #[cfg(all(test, feature = "test-utils"))]
    pub(crate) async fn chat_stream_tool_followup(
        &self,
        original_request: &str,
        round_context: &str,
        history: &[Message],
        thinking_override: Option<bool>,
    ) -> AgentResult<Pin<Box<dyn Stream<Item = AgentResult<(String, bool)>> + Send>>> {
        self.chat_stream_tool_followup_with_choice_and_mode(
            original_request,
            round_context,
            history,
            thinking_override,
            None,
            true,
        )
        .await
    }

    /// Continue one user task with an optional protocol-level `ToolChoice` constraint.
    #[cfg(all(test, feature = "test-utils"))]
    #[allow(dead_code)]
    pub(crate) async fn chat_stream_tool_followup_with_choice(
        &self,
        original_request: &str,
        round_context: &str,
        history: &[Message],
        thinking_override: Option<bool>,
        tool_choice: Option<neomind_core::llm::backend::ToolChoice>,
    ) -> AgentResult<Pin<Box<dyn Stream<Item = AgentResult<(String, bool)>> + Send>>> {
        self.chat_stream_tool_followup_with_choice_and_mode(
            original_request,
            round_context,
            history,
            thinking_override,
            tool_choice,
            false,
        )
        .await
    }

    /// Continue one user task with optional `ToolChoice` and RKNN3 append-only mode.
    #[allow(dead_code)]
    pub(crate) async fn chat_stream_tool_followup_with_choice_and_mode(
        &self,
        original_request: &str,
        round_context: &str,
        history: &[Message],
        thinking_override: Option<bool>,
        tool_choice: Option<neomind_core::llm::backend::ToolChoice>,
        allow_append_only: bool,
    ) -> AgentResult<Pin<Box<dyn Stream<Item = AgentResult<(String, bool)>> + Send>>> {
        self.chat_stream_tool_followup_with_budget(
            original_request,
            round_context,
            history,
            thinking_override,
            tool_choice,
            allow_append_only,
            1,
            0,
        )
        .await
    }

    /// Continue one user task with round-decayed and turn-capped `reasoning_budget`.
    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn chat_stream_tool_followup_with_budget(
        &self,
        original_request: &str,
        round_context: &str,
        history: &[Message],
        thinking_override: Option<bool>,
        tool_choice: Option<neomind_core::llm::backend::ToolChoice>,
        allow_append_only: bool,
        tool_round: usize,
        turn_thinking_chars: usize,
    ) -> AgentResult<Pin<Box<dyn Stream<Item = AgentResult<(String, bool)>> + Send>>> {
        let message = format!(
            "Original user request:\n{original_request}\n\nTool-round context:\n{round_context}"
        );
        self.chat_stream_internal_with_opts_and_budget(
            message,
            Some(history),
            true,
            thinking_override,
            Some(original_request),
            false,
            tool_choice,
            false,
            allow_append_only,
            tool_round.max(1),
            turn_thinking_chars,
        )
        .await
    }

    /// Lightweight summary call: no tools, no thinking.
    /// Used as fallback when the ReAct loop ends without the model producing
    /// its own summary content. Without tool definitions, the model must
    /// output text instead of more tool calls.
    pub async fn chat_stream_summary(
        &self,
        user_message: impl Into<String>,
        history: &[Message],
    ) -> AgentResult<Pin<Box<dyn Stream<Item = AgentResult<(String, bool)>> + Send>>> {
        self.chat_stream_internal(user_message, Some(history), false, Some(false), None)
            .await
    }

    /// Final expression of a known task state without reclassifying an English
    /// executor directive as the user's intent or language.
    pub(crate) async fn chat_stream_summary_for_task(
        &self,
        original_request: &str,
        instruction: &str,
        history: &[Message],
        force_disable_thinking: bool,
    ) -> AgentResult<Pin<Box<dyn Stream<Item = AgentResult<(String, bool)>> + Send>>> {
        let prompt = format!(
            "Original user request:\n{original_request}\n\nFinal response instructions:\n{instruction}"
        );
        if self.supports_kv_preserving_summary().await {
            let thinking_override = if force_disable_thinking {
                Some(false)
            } else {
                None
            };
            self.chat_stream_internal_with_opts(
                prompt,
                Some(history),
                true,
                thinking_override,
                Some(original_request),
                false,
                Some(neomind_core::llm::backend::ToolChoice::None),
                true,
                false,
            )
            .await
        } else if self.supports_cloud_tool_choice_none().await {
            self.chat_stream_internal_with_opts(
                prompt,
                Some(history),
                true,
                Some(false),
                Some(original_request),
                false,
                Some(neomind_core::llm::backend::ToolChoice::None),
                true,
                false,
            )
            .await
        } else {
            self.chat_stream_internal_with_opts(
                prompt,
                Some(history),
                false,
                Some(false),
                Some(original_request),
                false,
                None,
                false,
                false,
            )
            .await
        }
    }

    /// Send a multimodal chat message (with images) with streaming response.
    /// This method accepts a Message directly, which can contain text and images.
    pub async fn chat_stream_multimodal_with_history(
        &self,
        user_message: Message, // Can contain text + images via Content::Parts
        history: &[Message],
    ) -> AgentResult<Pin<Box<dyn Stream<Item = AgentResult<(String, bool)>> + Send>>> {
        self.clear_pinned_turn_context().await;
        self.pin_turn_timestamp().await;
        self.chat_stream_internal_message(user_message, Some(history), true, false, false, None)
            .await
    }

    /// Internal streaming chat implementation that accepts a Message directly (for multimodal).
    async fn chat_stream_internal_message(
        &self,
        user_message: Message,
        history: Option<&[Message]>,
        include_tools: bool,
        _restore_thinking: bool,
        keep_full_prompt: bool,
        tool_choice: Option<neomind_core::llm::backend::ToolChoice>,
    ) -> AgentResult<Pin<Box<dyn Stream<Item = AgentResult<(String, bool)>> + Send>>> {
        // Check early before user_message is moved into the messages vec.
        *self.last_finish_reason.lock().await = None;
        self.last_stream_tool_calls.lock().await.clear();
        let has_user_images = user_message.has_images();

        let model_arc = Arc::clone(&self.model);
        let max_ctx = self.max_context_length().await;
        let _prompt_budget = (max_ctx * 50) / 100;

        // Build system prompt (with or without tools based on phase).
        // A tool-less vision turn must send the session prompt (the VLM
        // contract) rather than the platform tool catalog. The catalog is
        // what pushed MiniCPM image embeddings out of alignment.
        let tools_disabled = self.tool_definitions.read().await.is_empty();
        let (system_prompt, turn_context) = if has_user_images && tools_disabled {
            let custom = self.system_prompt.read().await.clone();
            let base = if custom.trim().is_empty() {
                self.build_base_system_prompt().await
            } else {
                custom
            };
            (Self::with_history_summary(base, history), None)
        } else if include_tools || keep_full_prompt {
            let user_text = user_message.content.as_text();
            let user_text_opt = if user_text.trim().is_empty() {
                None
            } else {
                Some(user_text.as_str())
            };
            self.assemble_prompt_parts(user_text_opt, history, false)
                .await
        } else {
            // Simple system prompt for non-tool calls
            (
                Self::with_history_summary(
                    "You are NeoMind, a helpful IoT assistant. Answer questions concisely and accurately."
                        .to_string(),
                    history,
                ),
                None,
            )
        };
        if (include_tools || keep_full_prompt) && !(has_user_images && tools_disabled) {
            *self.pinned_turn_context.write().await = Some(turn_context.clone());
        }

        // Build input outside the lock
        let model_guard = model_arc.read().await;
        let model_from_config = model_guard.as_ref().cloned();
        drop(model_guard);

        // If no model is configured, try to get it from the LLM runtime
        let model = if let Some(m) = model_from_config {
            m
        } else {
            // Try to get model name from the runtime
            let llm_guard = self.llm.read().await;
            if let Some(ref llm) = *llm_guard {
                llm.model_name().to_string()
            } else {
                // Ultimate fallback
                "qwen3.5:4b".to_string()
            }
        };

        // Get thinking control - priority: local setting > instance setting.
        let (thinking_enabled, thinking_effort) = self.effective_thinking_control(None).await;

        tracing::debug!(
            thinking_enabled = ?thinking_enabled,
            thinking_effort = ?thinking_effort,
            uses_instance_manager = self.uses_instance_manager(),
            "LlmInterface chat_stream_internal_message (multimodal)"
        );

        // Get effective parameters from backend instance or local config
        let (eff_temp, eff_top_p, eff_top_k, _static_max_tokens) =
            self.get_effective_params().await;

        // Don't set max_tokens — let the LLM backend use its own default.
        // Backends (Ollama, OpenAI-compatible) have their own num_predict limits.
        let system_msg = Message::system(&system_prompt);
        let turn_context_msg = turn_context.as_deref().map(Message::user);
        let minimal_fallback_system = Self::with_history_summary(
            "You are NeoMind, a helpful IoT assistant. Prior history was omitted due to context size limits; answer concisely using only what is directly present below.".to_string(),
            history,
        );
        let compact_fallback_system = Self::with_history_summary(
            "You are NeoMind IoT assistant. Summarize results concisely based on the tool results shown.".to_string(),
            history,
        );
        let is_msg_nonempty = |msg: &Message| -> bool {
            use neomind_core::Content;
            match &msg.content {
                Content::Text(s) => !s.is_empty(),
                Content::Parts(parts) => !parts.is_empty(),
            }
        };
        let (compact_fallback_messages, compact_has_history) = if let Some(hist) = history {
            let mut compact = vec![Message::system(&compact_fallback_system)];
            let non_system: Vec<&Message> = hist
                .iter()
                .filter(|m| m.role != neomind_core::MessageRole::System)
                .collect();
            let mut keep = non_system.len().saturating_sub(4);
            while keep < non_system.len()
                && (non_system[keep].role == neomind_core::MessageRole::Tool
                    || non_system[keep].native_tool_role_name.is_some())
            {
                keep += 1;
            }
            let kept_slice = &non_system[keep..];
            for msg in kept_slice {
                compact.push((*msg).clone());
            }
            if is_msg_nonempty(&user_message) {
                compact.push(user_message.clone());
            } else if compact.len() == 1 {
                compact.push(Message::user("Continue based on the context above."));
            }
            (compact, !kept_slice.is_empty())
        } else {
            let mut compact = vec![Message::system(&compact_fallback_system)];
            if is_msg_nonempty(&user_message) {
                compact.push(user_message.clone());
            } else {
                compact.push(Message::user("Continue based on the context above."));
            }
            (compact, false)
        };
        let mut minimal_fallback_messages: Vec<Message> =
            vec![Message::system(&minimal_fallback_system)];
        if is_msg_nonempty(&user_message) {
            minimal_fallback_messages.push(user_message.clone());
        } else {
            let last_non_sys_user = history.and_then(|h| {
                h.iter()
                    .rev()
                    .find(|m| {
                        m.role == neomind_core::MessageRole::User
                            && m.native_tool_role_name.is_none()
                            && is_msg_nonempty(m)
                    })
                    .cloned()
            });
            minimal_fallback_messages
                .push(last_non_sys_user.unwrap_or_else(|| {
                    Message::user("Please respond based on the context above.")
                }));
        }

        // Build messages with history if provided, truncated to fit context window
        let mut history_reason = crate::agent::history_select::HistorySelectReason::Fits;
        let mut available_tokens_obs = 0usize;
        let mut history_before_trim: Vec<Message> = Vec::new();
        let mut selected_history: Vec<Message> = Vec::new();
        let messages = if let Some(hist) = history {
            let mut msgs = vec![system_msg];

            let history_msgs: Vec<&Message> = hist
                .iter()
                .filter(|msg| msg.role != neomind_core::MessageRole::System)
                .collect();
            history_before_trim = history_msgs.iter().map(|m| (*m).clone()).collect();

            let user_text = user_message.content.as_text();
            let (available_tokens, _prompt_budget) = self
                .compute_history_budget(
                    max_ctx,
                    &system_prompt,
                    &user_text,
                    history_msgs.len(),
                    include_tools,
                    has_user_images,
                    false,
                )
                .await;
            let available_tokens = self
                .subtract_turn_context_budget(available_tokens, turn_context.as_deref())
                .await;
            available_tokens_obs = available_tokens;

            let calibration_factor = self.prompt_calibration_factor().await;
            let replay_reasoning = self.replays_reasoning().await;
            let selected = self.select_history_for_prompt(
                &history_msgs,
                available_tokens,
                calibration_factor,
                replay_reasoning,
                "Truncated conversation history to fit context window (multimodal stream)",
            );
            history_reason = selected.reason;
            selected_history = selected.messages.clone();
            msgs.extend(selected.messages);

            if let Some(ctx_msg) = turn_context_msg {
                msgs.push(ctx_msg);
            }
            if is_msg_nonempty(&user_message) {
                msgs.push(user_message);
            }
            msgs
        } else {
            let mut msgs = vec![system_msg];
            if let Some(ctx_msg) = turn_context_msg {
                msgs.push(ctx_msg);
            }
            if is_msg_nonempty(&user_message) {
                msgs.push(user_message);
            }
            msgs
        };

        // Outer context window (streaming layer) may have evicted the newest
        // complete tool group under hard budget — the inner survives-check
        // below inspects the already-trimmed window and would vacuously pass.
        // Consume the flag on tool-capable or full-prompt T0 turns so it never leaks.
        let outer_window_dropped_latest_feedback = if include_tools {
            self.take_history_window_dropped_latest_feedback()
        } else if keep_full_prompt {
            let _ = self.take_history_window_dropped_latest_feedback();
            false
        } else {
            false
        };
        let attach_tools = crate::agent::history_select::tools_allowed_after_history_select(
            history_reason,
            &history_before_trim,
            &selected_history,
            include_tools,
            outer_window_dropped_latest_feedback,
        );
        if include_tools && !attach_tools {
            tracing::warn!(
                reason = ?history_reason,
                outer_window_dropped_latest_feedback,
                "no_feedback_degrade_no_tools: refusing tool-enabled assemble when latest tool feedback cannot be kept"
            );
        }

        // Get tool definitions — filter out "vision" when the user message already
        // contains images; `_new_operation` is declared statically on mutating
        // protocol tools (KV-prefix stable).
        let has_session_images = has_user_images
            || messages.iter().any(|m| {
                m.role != neomind_core::MessageRole::System
                    && (m.has_images() || m.content.as_text().contains("/api/images/"))
            });
        let tools_input = self
            .build_request_tools_input(attach_tools, false, has_user_images, has_session_images)
            .await;

        let replay_reasoning = self.replays_reasoning().await;
        let calibration_factor = self.prompt_calibration_factor().await;
        let raw_prompt_est = Self::estimate_raw_prompt_tokens_with_tools_and_replay(
            &messages,
            tools_input.as_deref(),
            max_ctx,
            replay_reasoning,
        );
        self.note_raw_prompt_estimate(raw_prompt_est).await;
        let estimated_tokens =
            crate::agent::token_calibration::apply_calibration(raw_prompt_est, calibration_factor);

        let (thinking_enabled, thinking_effort) = if thinking_enabled == Some(true)
            && estimated_tokens > long_prompt_thinking_threshold(max_ctx)
        {
            tracing::info!(
                estimated_tokens,
                "Requesting dynamic thinking disable for large multimodal prompt"
            );
            self.effective_thinking_control(Some(false)).await
        } else {
            (thinking_enabled, thinking_effort)
        };
        let tool_choice_none = matches!(
            tool_choice,
            Some(neomind_core::llm::backend::ToolChoice::None)
        );
        let round_reasoning_budget = apply_reasoning_budget_cap(
            resolve_round_reasoning_budget_with_prompt_mode(
                include_tools,
                keep_full_prompt,
                false,
                thinking_enabled,
                tool_choice_none,
            ),
            *self.reasoning_budget_cap.read().await,
            thinking_enabled,
        );
        let max_tokens_cap = *self.max_tokens_cap.read().await;
        let params = neomind_core::llm::backend::GenerationParams {
            temperature: Some(eff_temp),
            top_p: Some(eff_top_p),
            top_k: Some(eff_top_k as u32),
            max_tokens: effective_max_tokens_with_reasoning(
                max_tokens_cap,
                thinking_enabled,
                round_reasoning_budget,
            ),
            stop: None,
            frequency_penalty: None,
            presence_penalty: None,
            thinking_enabled,
            thinking_effort,
            max_context: Some(max_ctx),
            json_mode: None,
            json_schema: None,
            cache_prompt: None,
            reasoning_budget: round_reasoning_budget,
            grammar: None,
        };

        self.observe_send_boundary(
            &messages,
            &history_before_trim,
            available_tokens_obs,
            tools_input.as_deref(),
            "chat_stream_internal_message",
        )
        .await;

        let input = LlmInput {
            messages,
            params,
            model: Some(model.clone()),
            stream: true,
            tools: tools_input,
            tool_choice,
        };

        // Get runtime using instance manager if enabled
        let llm = self.get_runtime().await?;

        let stream = llm
            .generate_stream_events(input)
            .await
            .map_err(|e| NeoMindError::Llm(e.to_string()))?;

        // Acquire permit for concurrency limiting and wrap stream
        let permit = self.limiter.acquire().await;
        let fg_guard = ForegroundChatGuard::acquire();
        let wrapped_stream = PermitStream::new(stream, permit);
        let retry_thinking = self.effective_thinking_control(Some(false)).await;
        let llm_retry = llm.clone();
        let limiter_retry = self.limiter.clone();
        let token_tracker = self.last_prompt_tokens.clone();
        let finish_tracker = self.last_finish_reason.clone();
        let stream_tool_tracker = self.last_stream_tool_calls.clone();
        let raw_estimate_tracker = self.last_raw_prompt_estimate.clone();
        let iface = self.clone();
        let initial_history_count = history_before_trim.len();
        let initial_est_before = estimated_tokens;

        // Convert stream with 2-stage context-overflow recovery (compact recent tool round -> minimal).
        Ok(Box::pin(async_stream::stream! {
            let _fg_guard = fg_guard; // counts as foreground until the stream ends
            let mut stream = wrapped_stream;
            let mut retry_stage: u8 = 0;
            while let Some(result) = futures::StreamExt::next(&mut stream).await {
                match result {
                    Ok(neomind_core::llm::backend::StreamEvent::Text(content)) => {
                        if !content.is_empty() {
                            yield Ok((content, false));
                        }
                    }
                    Ok(neomind_core::llm::backend::StreamEvent::Thinking(thinking)) => {
                        if !thinking.is_empty() {
                            yield Ok((thinking, true));
                        }
                    }
                    Ok(neomind_core::llm::backend::StreamEvent::Usage { prompt_tokens, .. }) => {
                        *token_tracker.lock().await = Some(prompt_tokens);
                        iface.bind_measured_prompt_tokens(prompt_tokens);
                    }
                    Ok(neomind_core::llm::backend::StreamEvent::Finish(reason)) => {
                        let mut guard = finish_tracker.lock().await;
                        if guard.is_none() || reason == neomind_core::llm::backend::FinishReason::Length {
                            *guard = Some(reason);
                        }
                    }
                    Ok(neomind_core::llm::backend::StreamEvent::ToolCall { id, name, arguments }) => {
                        stream_tool_tracker.lock().await.push(crate::agent::ToolCall {
                            id,
                            name,
                            arguments,
                            result: None,
                            round: None,
                        });
                    }
                    Err(neomind_core::llm::backend::LlmError::ContextOverflow { prompt_tokens, max_context }) => {
                        retry_stage += 1;
                        if retry_stage == 1 && !compact_has_history {
                            retry_stage = 2;
                        }
                        if retry_stage <= 2 {
                            let (retry_messages, retry_label) = if retry_stage == 1 {
                                (compact_fallback_messages.clone(), "compact (recent tool round)")
                            } else {
                                (minimal_fallback_messages.clone(), "minimal (no history)")
                            };
                            tracing::warn!(
                                prompt_tokens,
                                max_context,
                                retry_stage,
                                %retry_label,
                                "Multimodal context overflow, retrying with {} strategy",
                                retry_label
                            );
                            drop(stream);
                            stream_tool_tracker.lock().await.clear();
                            *finish_tracker.lock().await = None;
                            *token_tracker.lock().await = None;
                            let retry_kept_history = retry_messages.len().saturating_sub(2);
                            let retry_inner_dropped =
                                initial_history_count.saturating_sub(retry_kept_history);
                            iface.commit_truncation_snapshot(TruncationSnapshot {
                                outer_dropped: 0,
                                inner_dropped: retry_inner_dropped,
                                estimated_before: initial_est_before,
                                measured_prompt_tokens: None,
                            });
                            let retry_raw_est = Self::estimate_raw_prompt_tokens_with_tools_and_replay(
                                &retry_messages,
                                None,
                                max_ctx,
                                replay_reasoning,
                            );
                            *raw_estimate_tracker.lock().await = Some(retry_raw_est);
                            let retry_reasoning_budget = apply_reasoning_budget_cap(
                                resolve_round_reasoning_budget(false, false, retry_thinking.0),
                                *iface.reasoning_budget_cap.read().await,
                                retry_thinking.0,
                            );
                            let retry_max_tokens = effective_max_tokens_with_reasoning(
                                *iface.max_tokens_cap.read().await,
                                retry_thinking.0,
                                retry_reasoning_budget,
                            );
                            let retry_input = LlmInput {
                                messages: retry_messages,
                                params: neomind_core::llm::backend::GenerationParams {
                                    temperature: Some(eff_temp),
                                    top_p: Some(eff_top_p),
                                    top_k: Some(eff_top_k as u32),
                                    max_tokens: retry_max_tokens,
                                    stop: None,
                                    frequency_penalty: None,
                                    presence_penalty: None,
                                    thinking_enabled: retry_thinking.0,
                                    thinking_effort: retry_thinking.1,
                                    max_context: Some(max_ctx),
                                    json_mode: None,
                                    json_schema: None,
                                    cache_prompt: None,
                                    reasoning_budget: retry_reasoning_budget,
                                    grammar: None,
                                },
                                model: Some(model.clone()),
                                stream: true,
                                tools: None,
                                tool_choice: None,
                            };
                            let retry_permit = limiter_retry.acquire().await;
                            match llm_retry.generate_stream_events(retry_input).await {
                                Ok(retry_stream) => {
                                    stream = PermitStream::new(retry_stream, retry_permit);
                                    continue;
                                }
                                Err(retry_err) => {
                                    yield Err(NeoMindError::Llm(format!(
                                        "Context overflow retry ({}): {}",
                                        retry_label, retry_err
                                    )));
                                    break;
                                }
                            }
                        } else {
                            yield Err(NeoMindError::Llm(format!(
                                "Context exceeds model limit ({} > {}) after all retries, please shorten the conversation",
                                prompt_tokens, max_context
                            )));
                            break;
                        }
                    }
                    Err(e) => {
                        yield Err(NeoMindError::Llm(e.to_string()));
                        break;
                    }
                }
            }
        }))
    }

    /// Internal streaming chat implementation.
    async fn chat_stream_internal(
        &self,
        user_message: impl Into<String>,
        history: Option<&[Message]>,
        include_tools: bool,
        thinking_override: Option<bool>,
        task_message: Option<&str>,
    ) -> AgentResult<Pin<Box<dyn Stream<Item = AgentResult<(String, bool)>> + Send>>> {
        self.chat_stream_internal_with_opts(
            user_message,
            history,
            include_tools,
            thinking_override,
            task_message,
            false,
            None,
            false,
            false,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    async fn chat_stream_internal_with_opts(
        &self,
        user_message: impl Into<String>,
        history: Option<&[Message]>,
        include_tools: bool,
        thinking_override: Option<bool>,
        task_message: Option<&str>,
        exclude_skill: bool,
        tool_choice: Option<neomind_core::llm::backend::ToolChoice>,
        keep_full_prompt: bool,
        append_only_tool_followup: bool,
    ) -> AgentResult<Pin<Box<dyn Stream<Item = AgentResult<(String, bool)>> + Send>>> {
        let tool_round = usize::from(task_message.is_some());
        self.chat_stream_internal_with_opts_and_budget(
            user_message,
            history,
            include_tools,
            thinking_override,
            task_message,
            exclude_skill,
            tool_choice,
            keep_full_prompt,
            append_only_tool_followup,
            tool_round,
            0,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    async fn chat_stream_internal_with_opts_and_budget(
        &self,
        user_message: impl Into<String>,
        history: Option<&[Message]>,
        include_tools: bool,
        thinking_override: Option<bool>,
        task_message: Option<&str>,
        exclude_skill: bool,
        tool_choice: Option<neomind_core::llm::backend::ToolChoice>,
        keep_full_prompt: bool,
        append_only_tool_followup: bool,
        tool_round: usize,
        turn_thinking_chars: usize,
    ) -> AgentResult<Pin<Box<dyn Stream<Item = AgentResult<(String, bool)>> + Send>>> {
        *self.last_finish_reason.lock().await = None;
        self.last_stream_tool_calls.lock().await.clear();
        let user_message = user_message.into();

        let model_arc = Arc::clone(&self.model);

        // Check model context capacity for adaptive prompt sizing
        let max_ctx = self.max_context_length().await;
        let prompt_budget = self.prompt_budget_for_window(max_ctx).await;

        let use_compact_prompt = prompt_budget < 3000; // < ~3000 tokens → use compact prompt
        let skip_history = prompt_budget < 1500; // < ~1500 tokens → skip history entirely
        let skip_tools = prompt_budget < 2000; // < ~2000 tokens → no tool definitions

        tracing::info!(
            max_ctx = max_ctx,
            prompt_budget = prompt_budget,
            use_compact = use_compact_prompt,
            skip_history = skip_history,
            skip_tools = skip_tools,
            "Adaptive prompt sizing for chat_stream_internal"
        );

        let exclude_skill_turn_context = || {
            exclude_skill.then(|| {
                "[Turn Context]\nFor this request only, the skill tool is unavailable. Use remaining tools within the original user's scope, or answer from verified results. Do not invent missing prerequisites because guide lookup failed."
                    .to_string()
            })
        };

        // Build system prompt (static prefix) and per-turn dynamic context
        let append_only_llamacpp = self.uses_append_only_tool_followup().await;
        let is_rknn3_append_only = self.is_rknn3_append_only().await;
        let (system_prompt, mut turn_context) = if include_tools || keep_full_prompt {
            if use_compact_prompt {
                // Compact prompt for small context models (< 4096)
                let compact = Self::with_history_summary(
                    "You are NeoMind, a helpful IoT assistant. Answer questions concisely. \
                     You can help with device management, data queries, and automation rules. \
                     Keep responses brief."
                        .to_string(),
                    history,
                );
                (compact, exclude_skill_turn_context())
            } else {
                self.assemble_prompt_parts(
                    Some(task_message.unwrap_or(&user_message)),
                    history,
                    exclude_skill,
                )
                .await
            }
        } else {
            // Simple system prompt for non-tool summary calls
            let simple = Self::with_history_summary(
                "You are NeoMind, a helpful IoT assistant. Answer questions concisely and accurately."
                    .to_string(),
                history,
            );
            (simple, exclude_skill_turn_context())
        };
        if task_message.is_none() && (include_tools || keep_full_prompt) && !exclude_skill {
            *self.pinned_turn_context.write().await = Some(turn_context.clone());
        } else if task_message.is_some()
            && (include_tools || keep_full_prompt)
            && !use_compact_prompt
            && !exclude_skill
            && append_only_llamacpp
            && let Some(pinned) = self.pinned_turn_context.read().await.clone()
        {
            turn_context = pinned;
        }

        // Build input outside the lock
        let model_guard = model_arc.read().await;
        let model_from_config = model_guard.as_ref().cloned();
        drop(model_guard);

        // If no model is configured, try to get it from the LLM runtime
        let model = if let Some(m) = model_from_config {
            m
        } else {
            // Try to get model name from the runtime
            let llm_guard = self.llm.read().await;
            if let Some(ref llm) = *llm_guard {
                llm.model_name().to_string()
            } else {
                // Ultimate fallback
                "qwen3.5:4b".to_string()
            }
        };

        // Get thinking control - priority: thinking_override > local setting > instance setting.
        // (Explicit per-call override takes highest priority; otherwise resolve
        // local/instance — effort preferred over the legacy bool. Integral-thinking
        // models, e.g. LFM2.5, ignore the override — their thinking can't be off.)
        let (thinking_enabled, thinking_effort) =
            self.effective_thinking_control(thinking_override).await;

        tracing::debug!(
            thinking_enabled = ?thinking_enabled,
            thinking_effort = ?thinking_effort,
            uses_instance_manager = self.uses_instance_manager(),
            "LlmInterface chat_stream_internal"
        );

        let system_msg = Message::system(&system_prompt);
        let turn_context_msg = turn_context.as_deref().map(Message::user);
        let user_msg = Message::user(&user_message);

        tracing::info!(
            max_ctx,
            prompt_budget,
            "Prompt budget for chat_stream_internal (max_tokens delegated to backend)"
        );

        // Prepare fallback strategies for context overflow retry
        // Strategy 1: Compact fallback - keep user message + last tool round (if any)
        // Strategy 2: Minimal fallback - system prompt + user message only
        let compact_fallback_system = Self::with_history_summary(
            "You are NeoMind IoT assistant. Summarize results concisely based on the tool results shown.".to_string(),
            history,
        );
        let (compact_fallback_messages, compact_has_history) = if let Some(hist) = history {
            let mut compact = vec![Message::system(&compact_fallback_system)];
            // Keep only the last few messages (most recent tool round + user message)
            let non_system: Vec<&Message> = hist
                .iter()
                .filter(|m| m.role != neomind_core::MessageRole::System)
                .collect();
            // Take last 4 messages max (covers: user → assistant tool_call → tool result → assistant response),
            // advancing past any leading Tool message so Stage 1 never sends an orphan tool result.
            let mut keep = non_system.len().saturating_sub(4);
            while keep < non_system.len()
                && (non_system[keep].role == neomind_core::MessageRole::Tool
                    || non_system[keep].native_tool_role_name.is_some())
            {
                keep += 1;
            }
            let kept_slice = &non_system[keep..];
            for msg in kept_slice {
                compact.push((*msg).clone());
            }
            // Add current user message if not already present
            compact.push(Message::user(&user_message));
            (compact, !kept_slice.is_empty())
        } else {
            (
                vec![
                    Message::system(&compact_fallback_system),
                    Message::user(&user_message),
                ],
                false,
            )
        };
        // Strategy 2: Minimal fallback
        let minimal_fallback_messages = vec![
            Message::system(&compact_fallback_system),
            Message::user(&user_message),
        ];

        // On llama.cpp native-tool runtimes (both RKNN3 and local llama-server),
        // standard post-tool follow-up rounds send `[System, ...history]` ending
        // directly on `role: "tool"` instead of an ephemeral synthetic user turn
        // that gets dropped next round and forces SWA KV-cache rollbacks.
        let omit_synthetic_followup = append_only_tool_followup
            && tool_choice.is_none()
            && !exclude_skill
            && append_only_llamacpp
            && history.is_some_and(|h| {
                h.iter()
                    .rev()
                    .find(|m| m.role != neomind_core::MessageRole::System)
                    .is_some_and(|last| {
                        last.role == neomind_core::MessageRole::Tool
                            || last.native_tool_role_name.is_some()
                    })
            });

        // Build messages with history if provided, truncated to fit context window
        let mut history_reason = crate::agent::history_select::HistorySelectReason::Fits;
        let mut available_tokens_obs = 0usize;
        let mut history_before_trim: Vec<Message> = Vec::new();
        let mut selected_history: Vec<Message> = Vec::new();
        let mut drop_trailing_user = false;
        let messages = if let Some(hist) = history {
            let mut msgs = vec![system_msg];

            // Collect non-system history messages
            let history_msgs: Vec<&Message> = hist
                .iter()
                .filter(|msg| msg.role != neomind_core::MessageRole::System)
                .collect();
            history_before_trim = history_msgs.iter().map(|m| (*m).clone()).collect();

            // Use token-based budget calculation accounting for tools and template overhead
            let budget_user_msg = if omit_synthetic_followup {
                ""
            } else {
                &user_message
            };
            let (available_tokens, _prompt_budget) = self
                .compute_history_budget(
                    max_ctx,
                    &system_prompt,
                    budget_user_msg,
                    history_msgs.len(),
                    include_tools,
                    false,
                    exclude_skill,
                )
                .await;
            let available_tokens = self
                .subtract_turn_context_budget(available_tokens, turn_context.as_deref())
                .await;
            available_tokens_obs = available_tokens;

            // Group-aware selection: recent tool-call/result units stay
            // atomic; available_tokens==0 keeps nothing (never force-insert
            // the earliest user message — that produced message_count=3
            // re-query loops after large tool returns ate the soft budget).
            let calibration_factor = self.prompt_calibration_factor().await;
            let replay_reasoning = self.replays_reasoning().await;
            let selected = self.select_history_for_prompt(
                &history_msgs,
                available_tokens,
                calibration_factor,
                replay_reasoning,
                "Truncated conversation history to fit context window (group-aware)",
            );
            history_reason = selected.reason;
            selected_history = selected.messages.clone();
            drop_trailing_user = omit_synthetic_followup
                && selected_history.last().is_some_and(|last| {
                    last.role == neomind_core::MessageRole::Tool
                        || last.native_tool_role_name.is_some()
                });
            msgs.extend(selected.messages);

            let pin_turn_ctx_before_user = drop_trailing_user
                || (append_only_llamacpp
                    && !exclude_skill
                    && task_message.is_some()
                    && (include_tools || keep_full_prompt));
            if pin_turn_ctx_before_user {
                if let Some(ctx_msg) = turn_context_msg {
                    let matched_u1_idx = task_message.and_then(|req_text| {
                        let req_trimmed = req_text.trim();
                        msgs[1..].iter().rposition(|m| {
                            m.role == neomind_core::MessageRole::User
                                && m.native_tool_role_name.is_none()
                                && (m.content.as_text() == req_text
                                    || Self::message_text_without_image_markers(&m.content).trim()
                                        == req_trimmed)
                        })
                    });
                    if let Some(u1_idx) = matched_u1_idx {
                        msgs.insert(1 + u1_idx, ctx_msg);
                    } else if !drop_trailing_user {
                        msgs.push(ctx_msg);
                    } else if let Some(fallback_u_idx) = msgs[1..].iter().rposition(|m| {
                        m.role == neomind_core::MessageRole::User
                            && m.native_tool_role_name.is_none()
                            && !m
                                .content
                                .as_text()
                                .trim_start()
                                .starts_with("[Turn Context]")
                    }) {
                        msgs.insert(1 + fallback_u_idx, ctx_msg);
                    } else {
                        msgs.insert(1, ctx_msg);
                    }
                }
                if !drop_trailing_user {
                    msgs.push(user_msg);
                }
            } else {
                if let Some(ctx_msg) = turn_context_msg {
                    msgs.push(ctx_msg);
                }
                msgs.push(user_msg);
            }
            if append_only_llamacpp && !is_rknn3_append_only {
                Self::annotate_append_only_tool_groups_with_goal_anchor(&mut msgs);
            }
            msgs
        } else {
            let mut msgs = vec![system_msg];
            if let Some(ctx_msg) = turn_context_msg {
                msgs.push(ctx_msg);
            }
            msgs.push(user_msg);
            msgs
        };

        // Size the actually dispatched prompt (after group-aware history trimming)
        // for the large-prompt thinking-disable guard so raw evicted history does
        // not prematurely disable thinking on 64K multi-turn conversations.
        let replay_reasoning = self.replays_reasoning().await;
        let calibration_factor = self.prompt_calibration_factor().await;
        let turn_ctx_tokens = turn_context.as_deref().map(estimate_tokens).unwrap_or(0);
        let raw_estimated_tokens =
            crate::agent::tokenizer::estimate_prompt_tokens_with_image_cost_and_replay(
                &selected_history,
                &system_prompt,
                if drop_trailing_user {
                    ""
                } else {
                    &user_message
                },
                // Price images by the backend's REAL window: on an 8–16K
                // model a 1024/image estimate under-counts 2K-token vision
                // payloads 2×, exactly where two images eat a quarter of a
                // budget the guard believes is still roomy.
                crate::agent::tokenizer::image_token_estimate(max_ctx),
                replay_reasoning,
            )
            .saturating_add(turn_ctx_tokens);
        let estimated_tokens = crate::agent::token_calibration::apply_calibration(
            raw_estimated_tokens,
            calibration_factor,
        );

        // Safety: auto-disable thinking for very large prompts.
        // Small thinking models (2B) with large prompts (20k+ tokens) tend to
        // consume all num_predict tokens on thinking alone, producing no content.
        // Observed: qwen3.5:2b with prompt_eval=32259, eval=32768, content=0.
        let (thinking_enabled, thinking_effort) = if thinking_enabled == Some(true) {
            if estimated_tokens > long_prompt_thinking_threshold(max_ctx) {
                tracing::info!(
                    estimated_tokens,
                    hist_messages = selected_history.len(),
                    "Requesting dynamic thinking disable for large prompt"
                );
                self.effective_thinking_control(Some(false)).await
            } else {
                (thinking_enabled, thinking_effort)
            }
        } else {
            (thinking_enabled, thinking_effort)
        };

        tracing::debug!(thinking_enabled = ?thinking_enabled,
            thinking_effort = ?thinking_effort,
            "Final streaming thinking policy after dynamic budget control");

        // Get effective parameters from backend instance or local config
        let (eff_temp, eff_top_p, eff_top_k, _static_max_tokens) =
            self.get_effective_params().await;

        // Don't set max_tokens — let the LLM backend use its own default.
        // Setting a generation budget caused LLM to stop mid-tool-call JSON,
        // producing incomplete output that gets silently discarded.
        // Backends (Ollama, OpenAI-compatible) have their own num_predict limits.

        let tool_choice_none = matches!(
            tool_choice,
            Some(neomind_core::llm::backend::ToolChoice::None)
        );
        let round_reasoning_budget = apply_reasoning_budget_cap(
            resolve_round_reasoning_budget_decayed(
                include_tools,
                keep_full_prompt,
                tool_round,
                turn_thinking_chars,
                thinking_enabled,
                tool_choice_none,
            ),
            *self.reasoning_budget_cap.read().await,
            thinking_enabled,
        );

        let max_tokens_cap = *self.max_tokens_cap.read().await;
        let params = neomind_core::llm::backend::GenerationParams {
            temperature: Some(eff_temp),
            top_p: Some(eff_top_p),
            top_k: Some(eff_top_k as u32),
            max_tokens: effective_max_tokens_with_reasoning(
                max_tokens_cap,
                thinking_enabled,
                round_reasoning_budget,
            ),
            stop: None,
            frequency_penalty: None,
            presence_penalty: None,
            thinking_enabled,
            thinking_effort,
            max_context: Some(max_ctx),
            // Chat path — no JSON constraint (structured extraction sets this).
            json_mode: None,
            json_schema: None,
            cache_prompt: None,
            reasoning_budget: round_reasoning_budget,
            grammar: None,
        };

        // Outer context window (streaming layer) may have evicted the newest
        // complete tool group under hard budget — the inner survives-check
        // below inspects the already-trimmed window and would vacuously pass.
        // Consume the flag on tool-capable or full-prompt T0 turns so it never leaks.
        let outer_window_dropped_latest_feedback = if include_tools {
            self.take_history_window_dropped_latest_feedback()
        } else if keep_full_prompt {
            let _ = self.take_history_window_dropped_latest_feedback();
            false
        } else {
            false
        };
        let attach_tools = crate::agent::history_select::tools_allowed_after_history_select(
            history_reason,
            &history_before_trim,
            &selected_history,
            include_tools,
            outer_window_dropped_latest_feedback,
        );
        if include_tools && !attach_tools {
            tracing::warn!(
                reason = ?history_reason,
                outer_window_dropped_latest_feedback,
                "no_feedback_degrade_no_tools: refusing tool-enabled assemble when latest tool feedback cannot be kept"
            );
        }

        // Get tool definitions (`_new_operation` declared statically on mutating
        // protocol tools for KV-prefix stability).
        let has_session_images = messages.iter().any(|m| {
            m.role != neomind_core::MessageRole::System
                && (m.has_images() || m.content.as_text().contains("/api/images/"))
        });
        let tools_input = self
            .build_request_tools_input(attach_tools, exclude_skill, false, has_session_images)
            .await;

        let raw_prompt_est = Self::estimate_raw_prompt_tokens_with_tools_and_replay(
            &messages,
            tools_input.as_deref(),
            max_ctx,
            replay_reasoning,
        );
        self.note_raw_prompt_estimate(raw_prompt_est).await;

        self.observe_send_boundary(
            &messages,
            &history_before_trim,
            available_tokens_obs,
            tools_input.as_deref(),
            "chat_stream_internal_scoped",
        )
        .await;

        let input = LlmInput {
            messages,
            params,
            model: Some(model.clone()),
            stream: true,
            tools: tools_input,
            tool_choice,
        };

        // Get runtime using instance manager if enabled
        let llm = self.get_runtime().await?;

        let stream = llm
            .generate_stream_events(input)
            .await
            .map_err(|e| NeoMindError::Llm(e.to_string()))?;

        // Acquire permit for concurrency limiting and wrap stream
        let permit = self.limiter.acquire().await;
        let fg_guard = ForegroundChatGuard::acquire();
        let wrapped_stream = PermitStream::new(stream, permit);

        let retry_thinking = self.effective_thinking_control(Some(false)).await;
        // Prepare retry data for tiered context overflow retry
        let llm_retry = llm.clone();
        let limiter_retry = self.limiter.clone();
        let token_tracker = self.last_prompt_tokens.clone();
        let finish_tracker = self.last_finish_reason.clone();
        let stream_tool_tracker = self.last_stream_tool_calls.clone();
        let raw_estimate_tracker = self.last_raw_prompt_estimate.clone();
        let iface = self.clone();
        let initial_history_count = history_before_trim.len();
        let initial_est_before = estimated_tokens;

        // Convert stream with tiered context overflow retry
        Ok(Box::pin(async_stream::stream! {
            let _fg_guard = fg_guard; // counts as foreground until the stream ends
            let mut stream = wrapped_stream;
            let mut retry_stage: u8 = 0; // 0=initial, 1=compact retry, 2=minimal retry
            while let Some(result) = futures::StreamExt::next(&mut stream).await {
                match result {
                    Ok(neomind_core::llm::backend::StreamEvent::Text(content)) => {
                        if !content.is_empty() {
                            yield Ok((content, false));
                        }
                    }
                    Ok(neomind_core::llm::backend::StreamEvent::Thinking(thinking)) => {
                        if !thinking.is_empty() {
                            yield Ok((thinking, true));
                        }
                    }
                    Ok(neomind_core::llm::backend::StreamEvent::Usage { prompt_tokens, .. }) => {
                        *token_tracker.lock().await = Some(prompt_tokens);
                        iface.bind_measured_prompt_tokens(prompt_tokens);
                    }
                    Ok(neomind_core::llm::backend::StreamEvent::Finish(reason)) => {
                        let mut guard = finish_tracker.lock().await;
                        if guard.is_none() || reason == neomind_core::llm::backend::FinishReason::Length {
                            *guard = Some(reason);
                        }
                    }
                    Ok(neomind_core::llm::backend::StreamEvent::ToolCall { id, name, arguments }) => {
                        stream_tool_tracker.lock().await.push(crate::agent::ToolCall {
                            id,
                            name,
                            arguments,
                            result: None,
                            round: None,
                        });
                    }
                    Err(LlmError::ContextOverflow { prompt_tokens, max_context }) => {
                        retry_stage += 1;
                        if retry_stage == 1 && !compact_has_history {
                            retry_stage = 2;
                        }
                        if retry_stage <= 2 {
                            let (retry_messages, retry_label) = if retry_stage == 1 {
                                // Strategy 1: Compact - keep recent tool round
                                (compact_fallback_messages.clone(), "compact (recent tool round)")
                            } else {
                                // Strategy 2: Minimal - system + user only
                                (minimal_fallback_messages.clone(), "minimal (no history)")
                            };
                            tracing::warn!(
                                prompt_tokens,
                                max_context,
                                retry_stage,
                                %retry_label,
                                "Context overflow, retrying with {} strategy", retry_label
                            );
                            drop(stream);
                            stream_tool_tracker.lock().await.clear();
                            *finish_tracker.lock().await = None;
                            *token_tracker.lock().await = None;
                            tracing::debug!(reason = "context_overflow_recovery",
                                enabled = ?retry_thinking.0, effort = ?retry_thinking.1,
                                "Applying recovery thinking policy");
                            // Replace the truncation snapshot for this retry attempt
                            // (outer_dropped=0 because retry rebuilds from history_before_trim;
                            // inner_dropped = dropped history messages vs retry's kept history).
                            let retry_kept_history = retry_messages.len().saturating_sub(2);
                            let retry_inner_dropped = initial_history_count.saturating_sub(retry_kept_history);
                            iface.commit_truncation_snapshot(TruncationSnapshot {
                                outer_dropped: 0,
                                inner_dropped: retry_inner_dropped,
                                estimated_before: initial_est_before,
                                measured_prompt_tokens: None,
                            });
                            let retry_raw_est =
                                Self::estimate_raw_prompt_tokens_with_tools_and_replay(
                                    &retry_messages,
                                    None,
                                    max_ctx,
                                    replay_reasoning,
                                );
                            *raw_estimate_tracker.lock().await = Some(retry_raw_est);
                            let retry_reasoning_budget = apply_reasoning_budget_cap(
                                resolve_round_reasoning_budget(false, false, retry_thinking.0),
                                *iface.reasoning_budget_cap.read().await,
                                retry_thinking.0,
                            );
                            let retry_max_tokens = effective_max_tokens_with_reasoning(
                                *iface.max_tokens_cap.read().await,
                                retry_thinking.0,
                                retry_reasoning_budget,
                            );
                            let retry_input = LlmInput {
                                messages: retry_messages,
                                params: neomind_core::llm::backend::GenerationParams {
                                    temperature: Some(eff_temp),
                                    top_p: Some(eff_top_p),
                                    top_k: Some(eff_top_k as u32),
                                    max_tokens: retry_max_tokens,
                                    stop: None,
                                    frequency_penalty: None,
                                    presence_penalty: None,
                                    thinking_enabled: retry_thinking.0,
                                    thinking_effort: retry_thinking.1,
                                    max_context: Some(max_ctx),
                                    json_mode: None,
                                    json_schema: None,
                                    cache_prompt: None,
                                    reasoning_budget: retry_reasoning_budget,
                                    grammar: None,
                                },
                                model: Some(model.clone()),
                                stream: true,
                                tools: None, // Strip tools from retry to save context
                                tool_choice: None,
                            };
                            let permit2 = limiter_retry.acquire().await;
                            match llm_retry.generate_stream_events(retry_input).await {
                                Ok(fallback_stream) => {
                                    stream = PermitStream::new(fallback_stream, permit2);
                                    continue;
                                }
                                Err(e) => {
                                    yield Err(NeoMindError::Llm(format!(
                                        "Context overflow retry ({}): {}", retry_label, e
                                    )));
                                    return;
                                }
                            }
                        } else {
                            yield Err(NeoMindError::Llm(format!(
                                "Context exceeds model limit ({} > {}) after all retries, please shorten the conversation",
                                prompt_tokens, max_context
                            )));
                            return;
                        }
                    }
                    Err(e) => yield Err(NeoMindError::Llm(e.to_string())),
                }
            }
        }))
    }
}

const SKILL_SECTION_SEP: &str = "#section:";

fn parse_reasoning_budget_value(raw: Option<&str>, default_value: i32) -> Option<i32> {
    match raw {
        Some(raw) => {
            let trimmed = raw.trim().to_ascii_lowercase();
            if trimmed.is_empty() || trimmed == "unlimited" || trimmed == "off" || trimmed == "-1" {
                None
            } else {
                trimmed
                    .parse::<i32>()
                    .ok()
                    .filter(|&v| v >= 0)
                    .or(Some(default_value))
            }
        }
        None => Some(default_value),
    }
}

fn parse_reasoning_budget_env_override(var_name: &str, default_value: i32) -> Option<i32> {
    parse_reasoning_budget_value(std::env::var(var_name).ok().as_deref(), default_value)
}

pub(crate) fn resolve_round_reasoning_budget_with_prompt_mode(
    include_tools: bool,
    keep_full_prompt: bool,
    is_followup_round: bool,
    thinking_enabled: Option<bool>,
    tool_choice_none: bool,
) -> Option<i32> {
    if (tool_choice_none && (is_followup_round || !keep_full_prompt))
        || (!include_tools && !keep_full_prompt)
    {
        return parse_reasoning_budget_env_override("NEOMIND_REASONING_BUDGET_SUMMARY", 0);
    }
    resolve_round_reasoning_budget(true, is_followup_round, thinking_enabled)
}

/// Floor for decayed / turn-capped thinking-on followup budgets. Must stay
/// strictly > 0 so `llama-server` never re-triggers the `reasoning_budget: 0`
/// stray `</think>` leak spike fixed in `01e7ae27c`.
const REASONING_SANDWICH_FLOOR: i32 = 256;
const DEFAULT_REASONING_BUDGET_TURN_MAX: usize = 6144;

/// Pure Reasoning-Sandwich calculator:
/// - Summary / tool-free rounds use `summary_budget` (default `0`).
/// - Initial tool round (`tool_round == 0`) uses `initial_budget` (default `1536`).
/// - Followup rounds decay smoothly:
///   - `1..=3`: `base` (default `1024`)
///   - `4..=7`: `(base / 2).max(256).min(base)` (default `512`)
///   - `>= 8`: `(base / 4).max(256).min(base)` (default `256`)
/// - When `turn_cap` is `Some(cap)` and `turn_thinking_chars / 3 >= cap`, clamp
///   followup budget to `256.min(base)` (never `0` when `base > 0`).
#[allow(clippy::too_many_arguments)]
pub(crate) fn resolve_round_reasoning_budget_decayed_with_values(
    include_tools: bool,
    keep_full_prompt: bool,
    tool_round: usize,
    turn_thinking_chars: usize,
    thinking_enabled: Option<bool>,
    tool_choice_none: bool,
    summary_budget: Option<i32>,
    initial_budget: Option<i32>,
    followup_budget: Option<i32>,
    turn_cap: Option<usize>,
) -> Option<i32> {
    let is_followup = tool_round > 0;
    if (tool_choice_none && (is_followup || !keep_full_prompt))
        || (!include_tools && !keep_full_prompt)
    {
        return summary_budget;
    }
    if thinking_enabled == Some(false) {
        return None;
    }
    if !is_followup {
        return initial_budget;
    }
    let base = followup_budget?;
    if base <= 0 {
        return Some(base);
    }
    let decayed = if tool_round <= 3 {
        base
    } else if tool_round <= 7 {
        (base / 2).max(REASONING_SANDWICH_FLOOR).min(base)
    } else {
        (base / 4).max(REASONING_SANDWICH_FLOOR).min(base)
    };
    let consumed_tokens = turn_thinking_chars / 3;
    if let Some(cap) = turn_cap
        && consumed_tokens >= cap
    {
        REASONING_SANDWICH_FLOOR.min(base).into()
    } else {
        Some(decayed)
    }
}

fn parse_reasoning_turn_cap(raw: Option<&str>, default_value: usize) -> Option<usize> {
    match raw {
        Some(v) => {
            let trimmed = v.trim().to_ascii_lowercase();
            if trimmed.is_empty()
                || matches!(trimmed.as_str(), "0" | "off" | "none" | "unlimited" | "-1")
            {
                None
            } else {
                trimmed.parse::<usize>().ok().or(Some(default_value))
            }
        }
        None => Some(default_value),
    }
}

/// Env-configured wrapper for [`resolve_round_reasoning_budget_decayed_with_values`].
pub(crate) fn resolve_round_reasoning_budget_decayed(
    include_tools: bool,
    keep_full_prompt: bool,
    tool_round: usize,
    turn_thinking_chars: usize,
    thinking_enabled: Option<bool>,
    tool_choice_none: bool,
) -> Option<i32> {
    resolve_round_reasoning_budget_decayed_with_values(
        include_tools,
        keep_full_prompt,
        tool_round,
        turn_thinking_chars,
        thinking_enabled,
        tool_choice_none,
        parse_reasoning_budget_env_override("NEOMIND_REASONING_BUDGET_SUMMARY", 0),
        parse_reasoning_budget_env_override("NEOMIND_REASONING_BUDGET_INITIAL", 1536),
        parse_reasoning_budget_env_override("NEOMIND_REASONING_BUDGET_FOLLOWUP", 1024),
        parse_reasoning_turn_cap(
            std::env::var("NEOMIND_REASONING_BUDGET_TURN_MAX")
                .ok()
                .as_deref(),
            DEFAULT_REASONING_BUDGET_TURN_MAX,
        ),
    )
}

/// Per-round dynamic reasoning budget (Step 2C):
/// - Summary/tool-free rounds (`!include_tools`): `Some(0)`
/// - Multi-round tool followups (`include_tools && is_followup_round`): `Some(1024)`
/// - Initial tool-enabled turn (`include_tools && !is_followup_round`): `Some(1536)`
pub(crate) fn resolve_round_reasoning_budget(
    include_tools: bool,
    is_followup_round: bool,
    thinking_enabled: Option<bool>,
) -> Option<i32> {
    if !include_tools {
        return parse_reasoning_budget_env_override("NEOMIND_REASONING_BUDGET_SUMMARY", 0);
    }
    if thinking_enabled == Some(false) {
        return None;
    }
    if is_followup_round {
        parse_reasoning_budget_env_override("NEOMIND_REASONING_BUDGET_FOLLOWUP", 1024)
    } else {
        parse_reasoning_budget_env_override("NEOMIND_REASONING_BUDGET_INITIAL", 1536)
    }
}

/// Apply an optional per-turn upper cap on per-round reasoning tokens while
/// preserving summary budget `0` and explicit thinking-disabled rounds.
pub(crate) fn apply_reasoning_budget_cap(
    resolved: Option<i32>,
    cap: Option<i32>,
    thinking_enabled: Option<bool>,
) -> Option<i32> {
    if thinking_enabled == Some(false) {
        return resolved;
    }
    let Some(cap) = cap.filter(|&c| c > 0) else {
        return resolved;
    };
    match resolved {
        Some(b) if b > 0 => Some(b.min(cap)),
        Some(b) => Some(b), // preserve summary budget 0
        None => Some(cap),  // cap even when env sets unlimited
    }
}

/// Add the effective positive reasoning budget to `max_tokens` when thinking is
/// enabled so thinking tokens never starve visible answer output.
pub(crate) fn effective_max_tokens_with_reasoning(
    cap: Option<usize>,
    thinking_enabled: Option<bool>,
    reasoning_budget: Option<i32>,
) -> Option<usize> {
    let base = cap?;
    if thinking_enabled != Some(false)
        && let Some(b) = reasoning_budget.filter(|&b| b > 0)
    {
        Some(base.saturating_add(b as usize))
    } else {
        Some(base)
    }
}

fn format_skill_dedup_display_key(skill_id: &str, section: Option<&str>) -> String {
    match section {
        Some(section) if !section.is_empty() => format!("{skill_id}{SKILL_SECTION_SEP}{section}"),
        _ => skill_id.to_string(),
    }
}

/// Normalize `(skill_id, content)` into a structured `(skill_id, section_opt)`
/// dedup key. Honors either an already-encoded `id#section:title` string or a
/// JSON payload carrying `"section": "..."`, so loading an overview followed by
/// a section with the same base `skill_id` never collides.
fn normalize_skill_dedup_key(skill_id: &str, content: &str) -> (String, Option<String>) {
    if let Some((base, sec)) = skill_id.split_once(SKILL_SECTION_SEP)
        && !sec.is_empty()
    {
        return (base.to_string(), Some(sec.to_string()));
    }
    if let Ok(v) = serde_json::from_str::<serde_json::Value>(content)
        && let Some(sec) = v
            .get("section")
            .and_then(|s| s.as_str())
            .filter(|s| !s.is_empty())
    {
        return (skill_id.to_string(), Some(sec.to_string()));
    }
    (skill_id.to_string(), None)
}

/// Extract a structured `(skill_id, section_opt)` dedup key from a `skill` tool
/// result body.
pub(crate) fn extract_skill_key_from_result(result_str: &str) -> (String, Option<String>) {
    if let Ok(v) = serde_json::from_str::<serde_json::Value>(result_str) {
        if let Some(id) = v
            .get("id")
            .or_else(|| v.get("skill_id"))
            .and_then(|i| i.as_str())
        {
            let section = v
                .get("section")
                .and_then(|s| s.as_str())
                .filter(|s| !s.is_empty())
                .map(str::to_string);
            return (id.to_string(), section);
        }
        // `search` returns an array of entries — distinct skill loads shouldn't collapse,
        // so derive a stable key from the payload itself.
        if let Some(arr) = v.as_array() {
            if let Some(first) = arr.first()
                && let Some(id) = first.get("id").and_then(|i| i.as_str())
            {
                return (format!("search:{}", id), None);
            }
            return (format!("search:len:{}", result_str.len()), None);
        }
    }
    // Last-resort stable fallback: hash the content so repeated identical payloads dedup.
    use std::collections::hash_map::DefaultHasher;
    use std::hash::{Hash, Hasher};
    let mut h = DefaultHasher::new();
    result_str.hash(&mut h);
    (format!("hash:{:x}", h.finish()), None)
}

/// Extract a stable skill id from a `skill` tool result body for dedup purposes.
///
/// Skill tool `load` results are JSON like `{"id":"rule-management","name":"...","guide":"..."}`.
/// We pull `id` (or `skill_id`) out of that. If the payload isn't JSON or lacks an id
/// (e.g. `search` results, error payloads), fall back to a content-derived key so the call
/// still dedups repeated identical payloads without accidentally collapsing distinct skills.
#[cfg(test)]
pub(crate) fn extract_skill_id_from_result(result_str: &str) -> String {
    let (id, section) = extract_skill_key_from_result(result_str);
    format_skill_dedup_display_key(&id, section.as_deref())
}

/// Extract in-band token usage marker from a stream chunk.
/// Extract optional `__NEOMIND_TOKEN_PROMPT:NN__` marker from legacy text streams.
///
/// Preserves meter kinds: `Some(0)` / `Some(u32::MAX)` mean invalid
/// (reported but unusable); `None` means usage was never reported. Do not
/// collapse invalid → None — that incorrectly opens truncation auto-compact.
#[cfg(test)]
fn extract_token_marker(content: &str, is_thinking: bool) -> (String, bool, Option<u32>) {
    if is_thinking {
        return (content.to_string(), is_thinking, None);
    }
    if let Some(start) = content.find("__NEOMIND_TOKEN_PROMPT:") {
        let after = &content[start + "__NEOMIND_TOKEN_PROMPT:".len()..];
        if let Some(end) = after.find("__")
            && let Ok(tokens) = after[..end].parse::<u32>()
        {
            let clean = format!(
                "{}{}",
                &content[..start],
                &content[start + "__NEOMIND_TOKEN_PROMPT:".len() + end + 2..]
            );
            return (clean.trim().to_string(), is_thinking, Some(tokens));
        }
    }
    (content.to_string(), is_thinking, None)
}

impl Default for LlmInterface {
    fn default() -> Self {
        Self::new(ChatConfig::default())
    }
}

/// Configuration for LLM chat operations.
#[derive(Debug, Clone)]
pub struct ChatConfig {
    /// Model identifier.
    pub model: String,
    /// Temperature (0.0 to 2.0).
    pub temperature: f32,
    /// Top-p sampling.
    pub top_p: f32,
    /// Top-k sampling (0 = disabled).
    pub top_k: usize,
    /// Maximum tokens to generate.
    pub max_tokens: usize,
    /// Maximum concurrent LLM requests (default: 3).
    pub concurrent_limit: usize,
}

impl Default for ChatConfig {
    fn default() -> Self {
        let ad = neomind_storage::AgentDefaults::get();
        Self {
            model: "qwen3.5:4b".to_string(),
            temperature: std::env::var(agent_env_vars::TEMPERATURE)
                .ok()
                .and_then(|s| s.parse().ok())
                .unwrap_or(ad.default_temperature),
            top_p: std::env::var(agent_env_vars::TOP_P)
                .ok()
                .and_then(|s| s.parse().ok())
                .unwrap_or(ad.default_top_p),
            top_k: 40,
            max_tokens: agent_env_vars::max_tokens(),
            concurrent_limit: agent_env_vars::concurrent_limit(),
        }
    }
}

/// Response from a chat request.
#[derive(Debug, Clone)]
pub struct ChatResponse {
    /// Generated text.
    pub text: String,
    /// Number of tokens generated.
    pub tokens_used: usize,
    /// Time taken to generate.
    pub duration: std::time::Duration,
    /// Finish reason.
    pub finish_reason: String,
    /// Thinking content (if the model generated any).
    pub thinking: Option<String>,
}

#[cfg(all(test, feature = "test-utils"))]
#[path = "llm_request_tests.rs"]
mod request_tests;

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn recent_skill_note_survives_turn_boundary_and_stays_honest() {
        let interface = LlmInterface::new(ChatConfig::default());
        let outcome = interface
            .set_skill_context_outcome("rule-management".into(), "# guide body".repeat(20))
            .await;
        assert_eq!(outcome, SkillBodyAppendOutcome::Full);

        // While the body is present the note is rendered too, marking the
        // guide as retained (state must be visible in the same request).
        let prompt = interface.assemble_system_prompt(None).await;
        assert!(prompt.contains("# guide body"));
        assert!(
            prompt.contains("rule-management (retained above)"),
            "{prompt}"
        );

        // Turn boundary: body cleared, usage record kept, state degrades to
        // not-in-context.
        interface.clear_skill_context().await;
        assert!(interface.get_skill_context().await.is_none());
        let prompt = interface.assemble_system_prompt(None).await;
        assert!(
            prompt.contains("Recently Used Guides"),
            "usage note must appear after the turn boundary"
        );
        assert!(
            prompt.contains("rule-management (not in context)"),
            "cleared guides must be marked not-in-context, never 'retained'"
        );
        assert!(!prompt.contains("retained above"), "{prompt}");
        assert!(!prompt.contains("# guide body"), "body itself must be gone");

        // Reload in the new turn: body back AND the record says retained.
        interface
            .set_skill_context_outcome("rule-management".into(), "# guide body".repeat(20))
            .await;
        assert!(interface.get_skill_context().await.is_some());
        let prompt = interface.assemble_system_prompt(None).await;
        assert!(prompt.contains("# guide body"));
        assert!(prompt.contains("rule-management (retained above)"));
    }

    /// Review P1-2 (request-level): load A full, then exhaust the budget so B
    /// is skipped — the SAME assembled request must show A's body AND B
    /// marked "not in context".
    #[tokio::test]
    async fn skipped_load_is_visible_in_the_same_request_as_present_bodies() {
        let interface = LlmInterface::new(ChatConfig::default());
        let budget = skill_bodies_token_budget(interface.max_context_length().await);

        // A: well under budget.
        let body_a = "A-SENTINEL ".repeat(budget / 8);
        let out_a = interface
            .set_skill_context_outcome("guide-a".into(), body_a)
            .await;
        assert_eq!(out_a, SkillBodyAppendOutcome::Full);

        // B: fills the remainder (Truncated or Full — both fine).
        let body_b = "B-SENTINEL ".repeat(budget);
        interface
            .set_skill_context_outcome("guide-b".into(), body_b)
            .await;

        // C: tiny load with (near-)zero remaining budget -> Skipped.
        let out_c = interface
            .set_skill_context_outcome("guide-c".into(), "C-SENTINEL tiny".to_string())
            .await;
        if out_c == SkillBodyAppendOutcome::Full {
            // Budget math landed differently — force exhaustion with one more
            // oversized load and use D as the skipped one.
            let out_d = interface
                .set_skill_context_outcome("guide-d".into(), "D-SENTINEL tiny".to_string())
                .await;
            assert_ne!(
                out_d,
                SkillBodyAppendOutcome::Full,
                "test needs a skipped load; budget too large"
            );
        }

        let prompt = interface.assemble_system_prompt(None).await;
        assert!(prompt.contains("A-SENTINEL"), "A's body must be in context");
        // Whichever guide got skipped must be named as not-in-context in the
        // SAME request — the state reaches the model, not just the logs.
        assert!(
            prompt.contains("(not in context)"),
            "skipped guide must be listed as not in context: {prompt}"
        );
    }

    /// Deterministic filler with an exact estimated token count (review-2:
    /// budget fixtures must not depend on estimate rounding).
    fn filler_of_tokens(tokens: usize, mark: &str) -> String {
        use crate::agent::tokenizer::{estimate_tokens, truncate_to_tokens};
        let long = format!("{mark}{} ", "x".repeat(tokens * 8));
        let cut = truncate_to_tokens(&long, tokens);
        assert_eq!(estimate_tokens(&cut), tokens, "filler token count");
        cut
    }

    /// Review P1-1 (review-2 split): Full / Partial / Skipped states each
    /// survive a duplicate load — no upgrade, no body growth.
    #[tokio::test]
    async fn duplicate_load_keeps_full_partial_and_skipped_states_exactly() {
        let budget = skill_bodies_token_budget(
            LlmInterface::new(ChatConfig::default())
                .max_context_length()
                .await,
        );

        // ---- Full ----
        let f = LlmInterface::new(ChatConfig::default());
        let body = filler_of_tokens(budget / 4, "F-SENT");
        assert_eq!(
            f.set_skill_context_outcome("g-full".into(), body.clone())
                .await,
            SkillBodyAppendOutcome::Full
        );
        assert_eq!(
            f.set_skill_context_outcome("g-full".into(), body.clone())
                .await,
            SkillBodyAppendOutcome::AlreadyPresent
        );
        let prompt = f.assemble_system_prompt(None).await;
        assert!(prompt.contains("g-full (retained above)"), "{prompt}");
        assert!(prompt.matches("F-SENT").count() >= 1);

        // ---- Partial: filler leaves exactly 100 tokens, guide-p needs more ----
        let p = LlmInterface::new(ChatConfig::default());
        let pre = filler_of_tokens(budget - 100, "P-PRE");
        assert_eq!(
            p.set_skill_context_outcome("g-pre".into(), pre).await,
            SkillBodyAppendOutcome::Full
        );
        let big = filler_of_tokens(budget, "P-BIG");
        assert_eq!(
            p.set_skill_context_outcome("g-partial".into(), big.clone())
                .await,
            SkillBodyAppendOutcome::Truncated
        );
        let before = p.get_skill_context().await.unwrap();
        assert_eq!(
            p.set_skill_context_outcome("g-partial".into(), big.clone())
                .await,
            SkillBodyAppendOutcome::AlreadyPresent
        );
        assert_eq!(
            p.get_skill_context().await.unwrap(),
            before,
            "duplicate partial load must not grow the body"
        );
        let prompt = p.assemble_system_prompt(None).await;
        assert!(
            prompt.contains("g-partial (partially retained (truncated))"),
            "{prompt}"
        );

        // ---- Skipped: budget exactly consumed, then a tiny load ----
        let s = LlmInterface::new(ChatConfig::default());
        let fill = filler_of_tokens(budget, "S-FILL");
        assert_eq!(
            s.set_skill_context_outcome("g-fill".into(), fill).await,
            SkillBodyAppendOutcome::Full
        );
        let tiny = "S-TINY body".to_string();
        assert_eq!(
            s.set_skill_context_outcome("g-skipped".into(), tiny.clone())
                .await,
            SkillBodyAppendOutcome::Skipped
        );
        assert_eq!(
            s.set_skill_context_outcome("g-skipped".into(), tiny).await,
            SkillBodyAppendOutcome::AlreadyPresent
        );
        let prompt = s.assemble_system_prompt(None).await;
        assert!(prompt.contains("g-skipped (not in context)"), "{prompt}");
        assert!(!prompt.contains("S-TINY"), "{prompt}");
        assert!(
            !prompt.contains("g-skipped (retained above)")
                && !prompt.contains("g-skipped (partially retained"),
            "skipped must not upgrade: {prompt}"
        );
    }

    #[tokio::test]
    async fn duplicate_load_within_turn_reports_already_present_without_growth() {
        let interface = LlmInterface::new(ChatConfig::default());
        // One unique sentinel per body so counting proves (non-)duplication.
        let body = format!("GUIDE-SENTINEL {}", "正文".repeat(40));
        let first = interface
            .set_skill_context_outcome("agent-management".into(), body.clone())
            .await;
        let second = interface
            .set_skill_context_outcome("agent-management".into(), body.clone())
            .await;
        assert_eq!(first, SkillBodyAppendOutcome::Full);
        assert_eq!(second, SkillBodyAppendOutcome::AlreadyPresent);
        let injected = interface.get_skill_context().await.unwrap();
        assert_eq!(
            injected.matches("GUIDE-SENTINEL").count(),
            1,
            "duplicate load must not double the body"
        );
    }

    #[test]
    fn touch_recent_bounds_the_ring_and_refreshes_order() {
        let mut recent = std::collections::VecDeque::new();
        for i in 0..(RECENT_SKILL_MEMORY + 3) {
            touch_recent(&mut recent, &format!("skill-{i}"), RecentSkillState::Full);
        }
        assert_eq!(recent.len(), RECENT_SKILL_MEMORY);
        assert_eq!(recent.front().unwrap().key, "skill-3");
        // Re-touching an old entry moves it to the back with updated state.
        touch_recent(&mut recent, "skill-3", RecentSkillState::Skipped);
        assert_eq!(recent.back().unwrap().key, "skill-3");
        assert_eq!(recent.back().unwrap().state, RecentSkillState::Skipped);
    }

    #[test]
    fn extract_token_marker_preserves_implausible_meters() {
        let (clean, _, meter) = extract_token_marker("\n__NEOMIND_TOKEN_PROMPT:0__", false);
        assert!(clean.is_empty());
        assert_eq!(meter, Some(0));
        let (clean, _, meter) =
            extract_token_marker(&format!("\n__NEOMIND_TOKEN_PROMPT:{}__", u32::MAX), false);
        assert!(clean.is_empty());
        assert_eq!(meter, Some(u32::MAX));
        let (clean, _, meter) =
            extract_token_marker("answer\n__NEOMIND_TOKEN_PROMPT:1234__", false);
        assert_eq!(clean, "answer");
        assert_eq!(meter, Some(1234));
        // Composition with the bill-first gate: invalid ≠ missing.
        assert!(!neomind_core::plausible_prompt_token_meter(0));
        assert!(!neomind_core::plausible_prompt_token_meter(u32::MAX));
    }

    #[test]
    fn test_chat_config_default() {
        let config = ChatConfig::default();
        assert_eq!(config.model, "qwen3.5:4b");
        assert_eq!(config.temperature, 0.3);
        assert_eq!(config.top_p, 0.7);
        assert_eq!(config.max_tokens, 4096);
        assert_eq!(config.concurrent_limit, DEFAULT_CONCURRENT_LIMIT);
    }

    #[test]
    fn test_llm_interface_new() {
        let config = ChatConfig {
            model: "test-model".to_string(),
            temperature: 0.5,
            top_p: 0.9,
            top_k: 0,
            max_tokens: 2048,
            concurrent_limit: 2,
        };
        let interface = LlmInterface::new(config);
        assert!(!interface.uses_instance_manager());
        assert_eq!(interface.available_permits(), 2);
    }

    #[test]
    fn test_llm_interface_with_system_prompt() {
        let config = ChatConfig::default();
        let _interface = LlmInterface::new(config).with_system_prompt("You are a test assistant.");
    }

    #[test]
    fn test_extract_skill_id_from_result_load_payload() {
        let body = r#"{"id":"rule-management","name":"Rule Management","guide":"..."}"#;
        assert_eq!(extract_skill_id_from_result(body), "rule-management");
    }

    #[test]
    fn test_extract_skill_id_from_result_skill_id_field() {
        let body = r#"{"skill_id":"device-onboarding","guide":"..."}"#;
        assert_eq!(extract_skill_id_from_result(body), "device-onboarding");
    }

    #[test]
    fn test_extract_skill_id_from_result_search_array() {
        let body = r#"[{"id":"rule-management","name":"..."},{"id":"agent-management"}]"#;
        assert_eq!(extract_skill_id_from_result(body), "search:rule-management");
    }

    #[test]
    fn test_extract_skill_id_from_result_non_json_is_stable() {
        let body = "some plain text error";
        let key1 = extract_skill_id_from_result(body);
        let key2 = extract_skill_id_from_result(body);
        assert_eq!(
            key1, key2,
            "fallback must be deterministic for identical input"
        );
        assert!(key1.starts_with("hash:"));
    }

    #[tokio::test]
    async fn overview_and_reference_survive_together_without_duplicate_sections() {
        let interface = LlmInterface::new(ChatConfig::default());
        for payload in [
            r#"{"id":"rule-management","guide":"OVERVIEW_MARKER"}"#,
            r#"{"id":"rule-management","section":"Syntax","guide":"REFERENCE_MARKER"}"#,
            r#"{"id":"rule-management","section":"Syntax","guide":"REFERENCE_MARKER"}"#,
        ] {
            interface
                .set_skill_context(extract_skill_id_from_result(payload), payload.into())
                .await;
        }
        let body = interface.get_skill_context().await.unwrap();
        assert_eq!(body.matches("OVERVIEW_MARKER").count(), 1);
        assert_eq!(body.matches("REFERENCE_MARKER").count(), 1);
        interface.clear_skill_context().await;
        assert!(interface.get_skill_context().await.is_none());
    }

    #[tokio::test]
    async fn test_set_skill_context_dedups_repeated_loads() {
        let interface = LlmInterface::new(ChatConfig::default());
        let payload = r#"{"id":"rule-management","name":"Rule","guide":"RULE GUIDE"}"#;

        // First load: body is appended.
        interface
            .set_skill_context(extract_skill_id_from_result(payload), payload.to_string())
            .await;
        let after_first = interface.get_skill_context().await.expect("body present");
        assert!(after_first.contains("RULE GUIDE"));

        // Second identical load: should be a no-op (dedup).
        interface
            .set_skill_context(extract_skill_id_from_result(payload), payload.to_string())
            .await;
        let after_second = interface.get_skill_context().await.expect("body present");
        assert_eq!(
            after_first.matches("RULE GUIDE").count(),
            after_second.matches("RULE GUIDE").count(),
            "duplicate load must not re-append the body"
        );

        // A different skill id still accumulates.
        let payload2 = r#"{"id":"device-onboarding","name":"Dev","guide":"DEVICE GUIDE"}"#;
        interface
            .set_skill_context(extract_skill_id_from_result(payload2), payload2.to_string())
            .await;
        let after_third = interface.get_skill_context().await.expect("body present");
        assert!(after_third.contains("RULE GUIDE"));
        assert!(after_third.contains("DEVICE GUIDE"));

        // clear_skill_context resets everything.
        interface.clear_skill_context().await;
        assert!(interface.get_skill_context().await.is_none());
        // After clear, the same id can load again (fresh turn).
        interface
            .set_skill_context(extract_skill_id_from_result(payload), payload.to_string())
            .await;
        assert!(
            interface
                .get_skill_context()
                .await
                .expect("body present after clear")
                .contains("RULE GUIDE")
        );
    }

    #[test]
    fn skill_bodies_token_budget_scales_and_clamps() {
        assert_eq!(skill_bodies_token_budget(4_096), 2_000);
        assert_eq!(skill_bodies_token_budget(8_000), 2_000);
        assert_eq!(skill_bodies_token_budget(32_768), 4_096);
        assert_eq!(skill_bodies_token_budget(65_536), 6_000);
        assert_eq!(skill_bodies_token_budget(128_000), 6_000);
    }

    #[test]
    fn plan_skill_body_append_keeps_first_full_then_caps_total() {
        use crate::agent::tokenizer::estimate_tokens;

        let budget = 200;
        let first = "ALPHA ".repeat(40); // comfortably under budget alone
        let (o1, p1) = plan_skill_body_append("", &first, budget);
        assert_eq!(o1, SkillBodyAppendOutcome::Full);
        let mut body = p1;
        assert!(estimate_tokens(&body) <= budget);

        // Second body is large — must truncate or skip, never exceed budget.
        let second = "BETA ".repeat(400);
        let (o2, p2) = plan_skill_body_append(&body, &second, budget);
        assert_ne!(o2, SkillBodyAppendOutcome::Full);
        body.push_str(&p2);
        assert!(
            estimate_tokens(&body) <= budget + 8,
            "accumulated skill bodies must stay near the total budget (got {})",
            estimate_tokens(&body)
        );
        assert!(body.contains("ALPHA"));
        if o2 == SkillBodyAppendOutcome::Truncated {
            assert!(body.contains("skill truncated: total skill budget"));
        }

        // With budget already full, further appends skip.
        let (o3, p3) = plan_skill_body_append(&body, "GAMMA leftover", budget);
        assert_eq!(o3, SkillBodyAppendOutcome::Skipped);
        assert!(p3.is_empty());
    }

    #[tokio::test]
    async fn test_set_skill_context_caps_many_full_guides() {
        use crate::agent::tokenizer::estimate_tokens;

        let interface = LlmInterface::new(ChatConfig::default());
        // Default interface has no runtime → max_context=4096 → budget=2000.
        let budget = skill_bodies_token_budget(4_096);
        assert_eq!(budget, 2_000);

        // 15 oversized guides — without a total cap these would blow the
        // fixed prefix (T4 production symptom with 15+ builtin skills).
        for i in 0..15 {
            let guide = format!("GUIDE{i} {}", "技能正文".repeat(200));
            let payload = format!(r#"{{"id":"skill-{i}","name":"S{i}","guide":"{guide}"}}"#);
            interface
                .set_skill_context(format!("skill-{i}"), payload)
                .await;
        }
        let body = interface
            .get_skill_context()
            .await
            .expect("at least the first skill should land");
        let tokens = estimate_tokens(&body);
        assert!(
            tokens <= budget + 16,
            "15 skill loads must respect total budget {budget}, got {tokens}"
        );
        // First skill retained; not all 15 full bodies can fit.
        assert!(
            body.contains("GUIDE0")
                || body.contains("skill-0")
                || body.contains("\"id\":\"skill-0\"")
        );
        let loaded_markers = (0..15)
            .filter(|i| body.contains(&format!("GUIDE{i}")))
            .count();
        assert!(
            loaded_markers < 15,
            "expected total cap to drop some of 15 full guides, kept {loaded_markers}"
        );
    }

    #[test]
    fn build_skill_injection_block_shares_budget_across_pin_and_transient() {
        use crate::agent::tokenizer::estimate_tokens;

        let budget = 200;
        let pin = format!("## Pinned Skill: Weather\n{}", "PIN ".repeat(80));
        let transient = format!("TRANSIENT {}", "导 ".repeat(200));
        let block = build_skill_injection_block(
            &[("weather".into(), pin.clone())],
            Some(&transient),
            budget,
        );
        assert!(
            estimate_tokens(&block) <= budget + 8,
            "pin+transient must share one budget, got {}",
            estimate_tokens(&block)
        );
        assert!(block.contains("Pinned Skill: Weather"));
        // Independent budgets would keep both full bodies (~2×); shared cap
        // must truncate or drop the later transient section.
        let both_full = block.contains("PIN ")
            && block.contains("TRANSIENT")
            && !block.contains("skill truncated");
        assert!(
            !both_full || estimate_tokens(&block) <= budget + 8,
            "must not inject full pin and full transient beyond shared budget"
        );
    }

    #[tokio::test]
    async fn assemble_system_prompt_pin_plus_transient_respects_shared_budget() {
        use crate::agent::tokenizer::estimate_tokens;
        use crate::skills::SkillRegistry;

        let interface = LlmInterface::new(ChatConfig::default());
        let budget = skill_bodies_token_budget(4_096);
        assert_eq!(budget, 2_000);

        // Register an oversized pin (high per-skill metadata budget so
        // body_within_budget does not hide the total-cap bug).
        let mut registry = SkillRegistry::new();
        let pin_body = "PINBODY ".repeat(800);
        let yaml = format!(
            "---\nid: pin-big\nname: PinBig\ncategory: general\norigin: user\ntoken_budget: 8000\n---\n{pin_body}"
        );
        registry.add_user_skill(&yaml).expect("parse pin skill");
        interface
            .set_skill_registry(std::sync::Arc::new(tokio::sync::RwLock::new(registry)))
            .await;
        interface.set_pinned_skills(vec!["pin-big".into()]).await;

        // Transient load also oversized — previously each path used a full
        // budget, so assemble could inject ~4k tokens of skill bodies.
        let transient = format!("TRANS {}", "正文".repeat(800));
        interface
            .set_skill_context("transient-1".into(), transient)
            .await;

        let prompt = interface.assemble_system_prompt(None).await;
        // Extract skill region roughly: from first "## Pinned" / "## Skill".
        let skill_start = prompt
            .find("## Pinned Skill:")
            .or_else(|| prompt.find("## Skill Reference"))
            .expect("skill injection present");
        // The budget covers the skill BLOCK only — the cross-turn usage note
        // ("## Recently Used Guides") may follow it and is not skill body.
        let skill_region = match prompt[skill_start..].find("## Recently Used Guides") {
            Some(note_at) => &prompt[skill_start..skill_start + note_at],
            None => &prompt[skill_start..],
        };
        let tokens = estimate_tokens(skill_region);
        assert!(
            tokens <= budget + 32,
            "production assemble must keep pin+transient under shared budget {budget}, got {tokens}"
        );
    }

    #[tokio::test]
    async fn assemble_prompt_parts_keeps_messages0_identical_across_single_shot_skill_turns() {
        use crate::skills::SkillRegistry;

        let interface = LlmInterface::new(ChatConfig::default());
        let mut registry = SkillRegistry::new();
        let yaml = "---\nid: pin-a\nname: PinA\ncategory: general\norigin: user\ntoken_budget: 800\n---\nFollow these steps.";
        registry.add_user_skill(yaml).expect("parse pin skill");
        interface
            .set_skill_registry(std::sync::Arc::new(tokio::sync::RwLock::new(registry)))
            .await;

        interface.set_pinned_skills(vec!["pin-a".into()]).await;
        let (sys_with_skill, ctx_with_skill) = interface
            .assemble_prompt_parts(Some("/pin-a check devices"), None, false)
            .await;

        interface.set_pinned_skills(vec![]).await;
        let (sys_without_skill, ctx_without_skill) = interface
            .assemble_prompt_parts(Some("check devices"), None, false)
            .await;

        assert_eq!(
            sys_with_skill, sys_without_skill,
            "single-shot /skill must not mutate static messages[0] system prefix"
        );
        assert!(
            !sys_with_skill.contains("## Pinned Skill:"),
            "messages[0] must not embed Pinned Skill body"
        );
        let ctx_with = ctx_with_skill.expect("turn_context present when /skill selected");
        assert!(
            ctx_with.contains("## Pinned Skill: PinA") && ctx_with.contains("Follow these steps."),
            "turn_context must carry single-shot /skill body: {ctx_with}"
        );
        assert!(
            ctx_without_skill
                .as_deref()
                .is_none_or(|ctx| !ctx.contains("## Pinned Skill:")),
            "next turn without /skill must omit Pinned Skill from turn_context"
        );
    }

    #[tokio::test]
    async fn non_builtin_skills_catalog_surfaces_in_turn_context_only() {
        use crate::skills::types::{SkillCategory, SkillMetadata, SkillOrigin};
        use crate::skills::{Skill, SkillRegistry};

        let interface = LlmInterface::new(ChatConfig::default());
        let mut registry = SkillRegistry::new();
        // Builtin-only yields empty catalog (zero prompt delta).
        let (sys_builtin, ctx_builtin) = interface
            .assemble_prompt_parts(Some("hello"), None, false)
            .await;
        assert!(!sys_builtin.contains("### Installed Extension & User Skills"));
        assert!(
            ctx_builtin
                .as_deref()
                .is_none_or(|c| !c.contains("### Installed Extension & User Skills"))
        );

        // Add 2 user skills and 8 extension skills (10 total non-builtin).
        registry
            .add_user_skill(
                "---\nid: usr-pinned\nname: UsrPinned\nsummary: Pinned user skill\ncategory: general\norigin: user\npriority: 80\n---\nBody",
            )
            .expect("user skill pinned");
        registry
            .add_user_skill(
                "---\nid: usr-b\nname: UsrB\nsummary: Second user skill\ncategory: general\norigin: user\npriority: 50\n---\nBody",
            )
            .expect("user skill b");
        for i in 0..8 {
            let ext_id = format!("demo-ext-{i}");
            let skill = Skill {
                metadata: SkillMetadata {
                    id: format!("ext-{ext_id}"),
                    name: format!("Demo Ext {i}"),
                    summary: format!("Demo extension summary {i}"),
                    description: format!("Demo extension description {i}"),
                    not_for: Vec::new(),
                    aliases: Vec::new(),
                    category: SkillCategory::Extension,
                    origin: SkillOrigin::Extension,
                    priority: 60 + i as u32,
                    token_budget: 500,
                    triggers: Default::default(),
                    anti_triggers: Default::default(),
                    source_extension_id: Some(ext_id.clone()),
                },
                body: "Body".to_string(),
            };
            registry.register_extension_skills(&ext_id, vec![skill]);
        }

        interface
            .set_skill_registry(std::sync::Arc::new(tokio::sync::RwLock::new(registry)))
            .await;
        interface.set_pinned_skills(vec!["usr-pinned".into()]).await;

        let (sys, ctx) = interface
            .assemble_prompt_parts(Some("run demo"), None, false)
            .await;
        assert!(
            !sys.contains("### Installed Extension & User Skills"),
            "catalog must stay out of static messages[0]"
        );
        let ctx = ctx.expect("turn_context present");
        assert!(
            ctx.contains("### Installed Extension & User Skills"),
            "{ctx}"
        );
        assert!(
            !ctx.contains("- usr-pinned:"),
            "pinned skill must be omitted: {ctx}"
        );
        assert!(ctx.contains("- usr-b: Second user skill"), "{ctx}");
        assert!(
            ctx.contains("- ext-demo-ext-7: Demo extension summary 7"),
            "{ctx}"
        );
        assert!(
            ctx.contains("(+1 more via skill search)"),
            "expected remainder note for 9 unpinned non-builtin skills: {ctx}"
        );
        // User skill sorts before extension skill even with lower priority.
        let usr_pos = ctx.find("- usr-b:").unwrap();
        let ext_pos = ctx.find("- ext-demo-ext-7:").unwrap();
        assert!(
            usr_pos < ext_pos,
            "user skills must sort ahead of extension skills"
        );
    }

    #[test]
    fn image_delegation_prompt_is_one_shot() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        rt.block_on(async {
            let interface = LlmInterface::new(ChatConfig::default());
            assert!(interface.take_image_delegation_prompt().await.is_none());
            interface
                .set_image_delegation_prompt("combined".into())
                .await;
            // Staging twice replaces the pending prompt.
            interface
                .set_image_delegation_prompt("combined-2".into())
                .await;
            assert_eq!(
                interface.take_image_delegation_prompt().await.as_deref(),
                Some("combined-2")
            );
            // One-shot: a missed turn can never leak into a later message.
            assert!(interface.take_image_delegation_prompt().await.is_none());
        });
    }

    #[tokio::test]
    async fn test_thinking_enabled() {
        let config = ChatConfig::default();
        let interface = LlmInterface::new(config);

        // Initially None (uses backend default)
        assert_eq!(interface.get_thinking_enabled().await, None);

        // Set to true
        interface.set_thinking_enabled(true).await;
        assert_eq!(interface.get_thinking_enabled().await, Some(true));

        // Set to false
        interface.set_thinking_enabled(false).await;
        assert_eq!(interface.get_thinking_enabled().await, Some(false));
    }

    #[tokio::test]
    async fn test_tool_definitions() {
        let config = ChatConfig::default();
        let interface = LlmInterface::new(config);

        // Initially empty
        assert!(interface.get_tool_definitions().await.is_empty());

        // Set tool definitions
        let tools = vec![neomind_core::llm::backend::ToolDefinition {
            name: "test_tool".to_string(),
            description: "A test tool".to_string(),
            parameters: serde_json::json!({
                "type": "object",
                "properties": {
                    "input": {"type": "string"}
                }
            }),
        }];
        interface.set_tool_definitions(tools.clone()).await;

        let retrieved = interface.get_tool_definitions().await;
        assert_eq!(retrieved.len(), 1);
        assert_eq!(retrieved[0].name, "test_tool");
    }

    #[tokio::test]
    async fn test_use_instance_manager() {
        let config = ChatConfig::default();
        let interface = LlmInterface::new(config);

        // Initially not using instance manager
        assert!(!interface.uses_instance_manager());

        // Enable instance manager mode
        interface.set_use_instance_manager(true).await;
        assert!(interface.uses_instance_manager());

        // Disable
        interface.set_use_instance_manager(false).await;
        assert!(!interface.uses_instance_manager());
    }

    #[tokio::test]
    async fn test_update_model() {
        let config = ChatConfig {
            model: "initial-model".to_string(),
            ..Default::default()
        };
        let interface = LlmInterface::new(config);

        // Update the model
        interface.update_model("new-model".to_string()).await;
        // Model is updated internally (verified through is_ready which checks model)
    }

    #[tokio::test]
    async fn test_is_ready_without_llm() {
        let config = ChatConfig::default();
        let interface = LlmInterface::new(config);

        // Without LLM set and not using instance manager, should not be ready
        assert!(!interface.is_ready().await);
    }

    #[test]
    fn test_concurrent_limit() {
        let config = ChatConfig {
            concurrent_limit: 5,
            ..Default::default()
        };
        let interface = LlmInterface::new(config);

        assert_eq!(interface.available_permits(), 5);
    }

    #[tokio::test]
    async fn test_chat_response_structure() {
        let response = ChatResponse {
            text: "Test response".to_string(),
            tokens_used: 10,
            duration: std::time::Duration::from_millis(100),
            finish_reason: "stop".to_string(),
            thinking: None,
        };

        assert_eq!(response.text, "Test response");
        assert_eq!(response.tokens_used, 10);
        assert_eq!(response.finish_reason, "stop");
        assert!(response.thinking.is_none());
    }

    #[tokio::test]
    async fn test_chat_response_with_thinking() {
        let response = ChatResponse {
            text: "Test response".to_string(),
            tokens_used: 15,
            duration: std::time::Duration::from_millis(200),
            finish_reason: "stop".to_string(),
            thinking: Some("Let me think...".to_string()),
        };

        assert!(response.thinking.is_some());
        assert_eq!(response.thinking.as_ref().unwrap(), "Let me think...");
    }

    #[test]
    fn test_agent_error_display() {
        let err = NeoMindError::Llm("LLM not ready".to_string());
        assert!(err.to_string().contains("not ready"));

        let err = NeoMindError::Llm("test error".to_string());
        assert!(err.to_string().contains("test error"));
    }

    /// Open a throwaway store at a unique temp path (mirrors the `test_store`
    /// pattern in `instance_manager.rs`). The store layer keeps a process-global
    /// singleton keyed by path, so distinct paths yield isolated databases.
    fn test_store(tag: &str) -> Arc<neomind_storage::LlmBackendStore> {
        crate::prune_stale_temp_entries("neomind-test-", std::time::Duration::from_secs(3600));
        let path =
            std::env::temp_dir().join(format!("neomind-test-{}-{}.redb", tag, std::process::id()));
        let _ = std::fs::remove_file(&path);
        neomind_storage::LlmBackendStore::open(&path).expect("open test store")
    }

    /// Both integral-thinking tests below install a manager into the
    /// process-global `INSTANCE_MANAGER` singleton (`active_thinking_is_integral`
    /// reads the GLOBAL active instance). cargo test runs them on separate
    /// threads, so serialize them or they'd clobber each other's global.
    fn test_global_manager_serial() -> &'static std::sync::Mutex<()> {
        static LOCK: std::sync::OnceLock<std::sync::Mutex<()>> = std::sync::OnceLock::new();
        LOCK.get_or_init(|| std::sync::Mutex::new(()))
    }

    #[serial_test::serial]
    #[tokio::test]
    // The guard is held across the whole test ON PURPOSE: it serializes tests
    // that swap the process-global instance manager (test_global_manager_serial).
    #[allow(clippy::await_holding_lock)]
    async fn thinking_override_ignored_when_integral() {
        let _serial = test_global_manager_serial().lock().unwrap();
        // Active (GLOBAL) instance is an integral-thinking BUILTIN model
        // (e.g. LFM2.5) whose thinking cannot be disabled. The per-call
        // thinking_override — used by non-chat calls (summarization, post-tool
        // rounds) to force thinking off — must be IGNORED so thinking stays
        // enabled.
        let manager = Arc::new(LlmBackendInstanceManager::new(test_store("integral")));
        let mut inst = neomind_storage::LlmBackendInstance::new(
            "lfm25".to_string(),
            "LFM2.5".to_string(),
            neomind_storage::LlmBackendType::LlamaCpp,
        );
        inst.is_builtin = true;
        inst.thinking_is_integral = true;
        manager
            .upsert_instance(inst)
            .await
            .expect("upsert integral instance");
        manager.set_active("lfm25").await.expect("set active");
        crate::llm_backends::set_instance_manager(manager.clone());

        let interface = LlmInterface::with_instance_manager(ChatConfig::default(), manager);
        assert!(
            interface.active_thinking_is_integral().await,
            "integral builtin instance must be detected"
        );

        let (enabled, _effort) = interface.effective_thinking_control(Some(false)).await;
        assert_eq!(
            enabled,
            Some(true),
            "integral model must keep thinking on despite override"
        );
    }

    #[serial_test::serial]
    #[tokio::test]
    // Deliberate serialization guard (see the test above).
    #[allow(clippy::await_holding_lock)]
    async fn thinking_override_honored_when_not_integral() {
        let _serial = test_global_manager_serial().lock().unwrap();
        // Non-integral models keep existing behavior: the per-call override wins
        // (gotcha #7 — qwen/deepseek memory-extraction calls disable thinking).
        let manager = Arc::new(LlmBackendInstanceManager::new(test_store("non-integral")));
        let inst = neomind_storage::LlmBackendInstance::new(
            "qwen35".to_string(),
            "qwen3.5".to_string(),
            neomind_storage::LlmBackendType::Ollama,
        );
        manager
            .upsert_instance(inst)
            .await
            .expect("upsert non-integral instance");
        manager.set_active("qwen35").await.expect("set active");
        crate::llm_backends::set_instance_manager(manager.clone());

        let interface = LlmInterface::with_instance_manager(ChatConfig::default(), manager);
        assert!(
            !interface.active_thinking_is_integral().await,
            "non-integral instance must not be flagged integral"
        );

        let (enabled, _effort) = interface.effective_thinking_control(Some(false)).await;
        assert_eq!(
            enabled,
            Some(false),
            "non-integral model must honor the override"
        );
    }

    #[tokio::test]
    async fn current_time_is_appended_at_tail_of_assembled_system_prompt() {
        let interface = LlmInterface::new(ChatConfig::default());
        interface
            .set_system_prompt_suffix(Some("SUFFIX_MARKER_TAIL_TEST".into()))
            .await;
        interface
            .set_skill_context("rule-management".into(), "SKILL_MARKER_TAIL_TEST".into())
            .await;
        interface
            .set_task_state_prompt(Some("## Task State\nTASK_MARKER_TAIL_TEST".into()))
            .await;

        let fixed = chrono::DateTime::parse_from_rfc3339("2026-11-19T12:34:56Z")
            .unwrap()
            .with_timezone(&chrono::Utc);
        interface.set_turn_timestamp_for_test(Some(fixed)).await;

        let prompt = interface
            .build_system_prompt_with_tools(Some("list my devices"))
            .await;
        let time_pos = prompt
            .find("## Current time")
            .expect("final system prompt must include `## Current time`");
        for marker in [
            "SUFFIX_MARKER_TAIL_TEST",
            "SKILL_MARKER_TAIL_TEST",
            "TASK_MARKER_TAIL_TEST",
        ] {
            let marker_pos = prompt
                .find(marker)
                .unwrap_or_else(|| panic!("expected marker `{marker}` in prompt"));
            assert!(
                time_pos > marker_pos,
                "`## Current time` (at {time_pos}) must appear AFTER `{marker}` (at {marker_pos})"
            );
        }
        // `## Current time` must be the final section (no `## ` heading after it).
        let after_time = &prompt[time_pos + "## Current time".len()..];
        assert!(
            !after_time.contains("\n## "),
            "no section may follow `## Current time`: {after_time}"
        );
        assert!(after_time.contains("2026-11-19 12:34:56 UTC"));
    }

    #[tokio::test]
    async fn turn_pinned_timestamp_remains_stable_across_rounds() {
        let interface = LlmInterface::new(ChatConfig::default());
        let t1 = chrono::DateTime::parse_from_rfc3339("2026-11-19T08:00:00Z")
            .unwrap()
            .with_timezone(&chrono::Utc);
        interface.set_turn_timestamp_for_test(Some(t1)).await;

        let round1 = interface
            .build_system_prompt_with_tools(Some("check devices"))
            .await;
        let round2 = interface
            .build_system_prompt_with_tools(Some("check devices"))
            .await;
        assert_eq!(
            round1, round2,
            "system prompt must stay byte-identical across rounds within one turn"
        );
        assert!(round1.contains("2026-11-19 08:00:00 UTC"));

        // A new turn refreshes the pinned timestamp.
        let t2 = chrono::DateTime::parse_from_rfc3339("2026-11-19T08:05:30Z")
            .unwrap()
            .with_timezone(&chrono::Utc);
        interface.set_turn_timestamp_for_test(Some(t2)).await;
        let next_turn = interface
            .build_system_prompt_with_tools(Some("check devices"))
            .await;
        assert!(next_turn.contains("2026-11-19 08:05:30 UTC"));
    }

    #[tokio::test]
    async fn skill_dedup_key_includes_section_so_overview_never_blocks_section() {
        let interface = LlmInterface::new(ChatConfig::default());

        // 1) Load overview `(id, None)`.
        let o1 = interface
            .set_skill_section_context_outcome(
                "dashboard-management".into(),
                None,
                r#"{"id":"dashboard-management","guide":"OVERVIEW_BODY"}"#.into(),
            )
            .await;
        assert_eq!(o1, SkillBodyAppendOutcome::Full);

        // 2) Load a specific section `(id, Some("Layout"))` via direct API with
        //    the SAME base `skill_id` — must NOT be dropped as AlreadyPresent.
        let o2 = interface
            .set_skill_context_outcome(
                "dashboard-management".into(),
                r#"{"id":"dashboard-management","section":"Layout","guide":"LAYOUT_SECTION"}"#
                    .into(),
            )
            .await;
        assert_eq!(
            o2,
            SkillBodyAppendOutcome::Full,
            "loading a section after overview must not be deduped as AlreadyPresent"
        );

        // 3) Repeating the same `(id, Some("Layout"))` IS AlreadyPresent.
        let o3 = interface
            .set_skill_section_context_outcome(
                "dashboard-management".into(),
                Some("Layout".into()),
                r#"{"id":"dashboard-management","section":"Layout","guide":"LAYOUT_SECTION"}"#
                    .into(),
            )
            .await;
        assert_eq!(o3, SkillBodyAppendOutcome::AlreadyPresent);

        // 4) Loading a DIFFERENT section of the same skill still succeeds.
        let o4 = interface
            .set_skill_section_context_outcome(
                "dashboard-management".into(),
                Some("DataSource".into()),
                r#"{"id":"dashboard-management","section":"DataSource","guide":"DATASOURCE_SECTION"}"#
                    .into(),
            )
            .await;
        assert_eq!(o4, SkillBodyAppendOutcome::Full);

        let body = interface.get_skill_context().await.unwrap();
        assert_eq!(body.matches("OVERVIEW_BODY").count(), 1);
        assert_eq!(body.matches("LAYOUT_SECTION").count(), 1);
        assert_eq!(body.matches("DATASOURCE_SECTION").count(), 1);
    }

    #[tokio::test]
    async fn ewma_calibration_includes_tools_and_stays_near_one() {
        let interface = LlmInterface::new(ChatConfig::default());
        let tools = vec![
            neomind_core::llm::backend::ToolDefinition {
                name: "shell".to_string(),
                description: "Run NeoMind CLI commands and native host commands.".to_string(),
                parameters: serde_json::json!({
                    "type": "object",
                    "required": ["command"],
                    "properties": {
                        "command": { "type": "string", "description": "CLI command to run." },
                        "params": { "type": "object", "description": "Structured JSON payload." }
                    }
                }),
            },
            neomind_core::llm::backend::ToolDefinition {
                name: "memory".to_string(),
                description: "Read or update long-term user and knowledge memory.".to_string(),
                parameters: serde_json::json!({
                    "type": "object",
                    "required": ["action"],
                    "properties": {
                        "action": { "type": "string", "enum": ["read", "write", "list"] },
                        "path": { "type": "string" }
                    }
                }),
            },
        ];

        let messages = vec![
            Message::system("You are NeoMind, an edge IoT assistant."),
            Message::user("List all devices and their status."),
        ];

        let msg_only = LlmInterface::estimate_raw_prompt_tokens_with_tools(&messages, None, 8_192);
        let tool_tokens = LlmInterface::estimate_tools_input_tokens(Some(&tools));
        let with_tools =
            LlmInterface::estimate_raw_prompt_tokens_with_tools(&messages, Some(&tools), 8_192);
        assert!(tool_tokens > 50, "tool schema tokens must be non-trivial");
        assert_eq!(with_tools, msg_only + tool_tokens);

        // Simulate 10 rounds where backend measured prompt_eval matches raw messages + tools.
        // Without tool_tokens in the raw estimate, measured/est would be >>1.5x and saturate at 1.35.
        for _ in 0..10 {
            interface.note_raw_prompt_estimate(with_tools).await;
            interface
                .observe_prompt_calibration(with_tools as u32)
                .await;
        }
        let factor = interface.prompt_calibration_factor().await;
        assert!(
            (factor - 1.0).abs() < 0.05,
            "EWMA factor should stay near 1.0 when tools are included, got {factor}"
        );

        // Also verify a ~5% realistic tokenizer variance converges gently instead of hitting 1.35.
        let measured_slightly_higher = ((with_tools as f64) * 1.05).round() as u32;
        for _ in 0..10 {
            interface.note_raw_prompt_estimate(with_tools).await;
            interface
                .observe_prompt_calibration(measured_slightly_higher)
                .await;
        }
        let factor2 = interface.prompt_calibration_factor().await;
        assert!(
            (1.0..=1.10).contains(&factor2),
            "EWMA factor should track ~1.05 rather than saturating at 1.35, got {factor2}"
        );
    }

    #[tokio::test]
    async fn compute_history_budget_8k_uses_light_profile_and_avoids_zero_budget() {
        use crate::llm_backends::LlmBackendInstanceManager;
        use crate::skills::SkillRegistry;
        use crate::toolkit::{
            FileEditTool, FileReadTool, FileWriteTool, ImageEditTool, MemoryTool, ShellConfig,
            Tool, VisionConfig, VisionTool, WebFetchTool, WebSearchTool, shell::ShellTool,
            skill_tool::SkillTool,
        };
        use neomind_storage::{LlmBackendStore, MarkdownMemoryStore};
        use tokio::sync::RwLock;

        let dir = tempfile::tempdir().expect("tempdir");
        let skill_reg = Arc::new(RwLock::new(SkillRegistry::load_all(None)));
        let llm_mgr = Arc::new(LlmBackendInstanceManager::new(
            LlmBackendStore::open(dir.path().join("backends.redb")).expect("backend store"),
        ));
        let mem_store = Arc::new(RwLock::new(MarkdownMemoryStore::new(
            dir.path().join("mem_budget_8k"),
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
        assert_eq!(defs.len(), 10);

        let interface = LlmInterface::new(ChatConfig::default());
        interface.set_tool_definitions(defs).await;

        let system_prompt = interface.build_system_prompt_with_tools(None).await;
        let breakdown = interface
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

        assert!(
            breakdown.tool_overhead_tokens < 1_800,
            "8K Light profile tool_overhead_tokens must be <1800 (got {})",
            breakdown.tool_overhead_tokens
        );
        assert!(
            breakdown.available_tokens > 800,
            "8K history available_tokens must be >800, not ZeroBudget (got {}, reserved={}, prompt_budget={})",
            breakdown.available_tokens,
            breakdown.reserved,
            breakdown.prompt_budget
        );

        // Excluding `skill` on scoped rounds must reduce tool overhead cleanly.
        let without_skill = interface
            .compute_history_budget_breakdown(
                8_192,
                &system_prompt,
                "查看系统状态",
                2,
                true,
                false,
                true,
            )
            .await;
        assert!(
            without_skill.tool_overhead_tokens < breakdown.tool_overhead_tokens,
            "exclude_skill=true should reduce tool_overhead_tokens"
        );
    }

    // === S1: Per-request structured truncation snapshot tests (7 cases) ===

    #[test]
    fn s1_case1_zero_drop_does_not_flag_history_truncated() {
        let iface = LlmInterface::new(ChatConfig::default());
        iface.record_outer_truncation(0, 1200);
        iface.record_request_truncation(0, 1200);
        let snap = iface.take_truncation_snapshot().expect("snapshot recorded");
        assert_eq!(snap.outer_dropped, 0);
        assert_eq!(snap.inner_dropped, 0);
        assert_eq!(snap.total_dropped(), 0);
        assert!(!snap.has_truncation());
    }

    #[test]
    fn s1_case2_outer_and_inner_drops_combine_within_single_request() {
        let iface = LlmInterface::new(ChatConfig::default());
        iface.record_outer_truncation(2, 5000);
        iface.record_request_truncation(1, 3200);
        let snap = iface.take_truncation_snapshot().expect("snapshot");
        assert_eq!(snap.outer_dropped, 2);
        assert_eq!(snap.inner_dropped, 1);
        assert_eq!(snap.total_dropped(), 3);
        assert_eq!(snap.estimated_before, 5000);
        assert!(snap.has_truncation());
    }

    #[test]
    fn s1_case3_subsequent_request_overwrites_attempt_but_sticky_omit_persists() {
        let iface = LlmInterface::new(ChatConfig::default());
        // Request 1 dropped 3 messages
        iface.record_outer_truncation(2, 4000);
        iface.record_request_truncation(1, 3000);
        // Request 2 dropped 0 — current attempt is zero-drop, but turn tip must
        // still report request-1 omit counts (never accumulate 3+0, never clear).
        iface.record_outer_truncation(0, 1500);
        iface.record_request_truncation(0, 1500);
        assert!(
            iface
                .last_truncation
                .lock()
                .unwrap()
                .as_ref()
                .is_some_and(|s| s.total_dropped() == 0 && s.estimated_before == 1500),
            "current-attempt snapshot must be the zero-drop request"
        );
        let snap = iface.take_truncation_snapshot().expect("snapshot");
        assert_eq!(snap.outer_dropped, 2);
        assert_eq!(snap.inner_dropped, 1);
        assert_eq!(snap.total_dropped(), 3);
        assert!(snap.has_truncation());
        assert_eq!(snap.estimated_before, 4000);
    }

    #[test]
    fn s1_case3b_turn_tip_keeps_omit_after_later_untruncated_request() {
        let iface = LlmInterface::new(ChatConfig::default());
        // request2 truncated (7 dropped), then request3 untruncated
        iface.record_outer_truncation(3, 9000);
        iface.record_request_truncation(4, 8200);
        iface.bind_measured_prompt_tokens(7_400);
        iface.record_outer_truncation(0, 2100);
        iface.record_request_truncation(0, 2100);
        iface.bind_measured_prompt_tokens(1_900);
        let snap = iface.take_truncation_snapshot().expect("omit tip");
        assert_eq!(snap.total_dropped(), 7);
        assert_eq!(snap.outer_dropped, 3);
        assert_eq!(snap.inner_dropped, 4);
        assert_eq!(snap.measured_prompt_tokens, Some(7_400));
        assert!(snap.has_truncation());
    }

    #[test]
    fn s1_case4_summarized_prefix_not_counted_as_outer_dropped() {
        use crate::agent::types::AgentMessage;
        let mut history = Vec::new();
        for i in 0..8 {
            history.push(AgentMessage::user(format!("user turn {i}")));
            history.push(AgentMessage::assistant(format!("reply {i}")));
        }
        // Summary covers 0..=5 (6 messages). Remaining unsummarized fit easily.
        let built = crate::agent::streaming::build_context_window_with_summary_marked(
            &history,
            8_000,
            Some("## 任务与目标\n已完成前几轮"),
            Some(5),
        );
        assert_eq!(
            built.outer_dropped, 0,
            "summarized prefix must not be counted as outer_dropped"
        );
    }

    #[test]
    fn s1_case5_measured_prompt_tokens_binds_to_same_attempt_and_skips_implausible() {
        let iface = LlmInterface::new(ChatConfig::default());
        iface.record_outer_truncation(1, 3500);
        iface.record_request_truncation(2, 3000);
        // Implausible meters (0 / u32::MAX) must not bind
        for bad in [0u32, u32::MAX] {
            iface.bind_measured_prompt_tokens(bad);
        }
        assert_eq!(
            iface
                .last_truncation
                .lock()
                .unwrap()
                .as_ref()
                .unwrap()
                .measured_prompt_tokens,
            None
        );
        // Plausible meter binds to the same omit attempt (and sticky tip).
        iface.bind_measured_prompt_tokens(2840);
        let snap = iface.take_truncation_snapshot().expect("snapshot");
        assert_eq!(snap.measured_prompt_tokens, Some(2840));
        assert_eq!(snap.total_dropped(), 3);
    }

    #[test]
    fn s1_case6_overflow_retry_replaces_snapshot_and_clears_stale_measured() {
        let iface = LlmInterface::new(ChatConfig::default());
        // Initial attempt had outer=1, inner=0, measured=10000
        iface.record_outer_truncation(1, 12_000);
        iface.record_request_truncation(0, 11_000);
        iface.bind_measured_prompt_tokens(10_000);
        // Simulate overflow retry replacing snapshot with compact retry (kept 4 of 10 -> inner_dropped=6)
        iface.commit_truncation_snapshot(TruncationSnapshot {
            outer_dropped: 0,
            inner_dropped: 6,
            estimated_before: 12_000,
            measured_prompt_tokens: None,
        });
        let snap = iface.take_truncation_snapshot().expect("retry snapshot");
        assert_eq!(snap.outer_dropped, 0);
        assert_eq!(snap.inner_dropped, 6);
        assert_eq!(snap.measured_prompt_tokens, None);
    }

    #[test]
    fn s1_case7_take_truncation_snapshot_is_one_shot() {
        let iface = LlmInterface::new(ChatConfig::default());
        iface.record_outer_truncation(3, 9000);
        assert!(iface.take_truncation_snapshot().is_some());
        assert!(iface.take_truncation_snapshot().is_none());
        assert!(!iface.take_history_truncated());
    }

    #[test]
    fn round_reasoning_budget_scales_by_phase_and_honors_env() {
        assert_eq!(
            resolve_round_reasoning_budget(true, false, Some(true)),
            Some(1536)
        );
        assert_eq!(
            resolve_round_reasoning_budget(true, true, Some(true)),
            Some(1024)
        );
        assert_eq!(
            resolve_round_reasoning_budget(false, false, Some(false)),
            Some(0)
        );
        assert_eq!(
            resolve_round_reasoning_budget(true, false, Some(false)),
            None
        );

        assert_eq!(parse_reasoning_budget_value(Some("unlimited"), 1536), None);
        assert_eq!(parse_reasoning_budget_value(Some("off"), 1536), None);
        assert_eq!(parse_reasoning_budget_value(Some("512"), 1536), Some(512));
        assert_eq!(parse_reasoning_budget_value(None, 1536), Some(1536));
        // T0 pure-advisory keeps full prompt & initial reasoning budget while summary uses 0
        assert_eq!(
            resolve_round_reasoning_budget_with_prompt_mode(false, true, false, Some(true), false),
            Some(1536)
        );
        assert_eq!(
            resolve_round_reasoning_budget_with_prompt_mode(false, false, false, Some(true), false),
            Some(0)
        );
        assert_eq!(
            resolve_round_reasoning_budget_with_prompt_mode(true, true, true, Some(true), true),
            Some(0)
        );
        // Initial T0 pure-advisory on KV-preserving backends keeps full prompt + initial
        // reasoning budget even when `tool_choice: None` is used alongside static tools.
        assert_eq!(
            resolve_round_reasoning_budget_with_prompt_mode(true, true, false, Some(true), true),
            Some(1536)
        );
    }

    #[test]
    fn reasoning_sandwich_decays_by_round_and_clamps_turn_cap_without_zeroing() {
        let calc = |round: usize, chars: usize, followup: Option<i32>, cap: Option<usize>| {
            resolve_round_reasoning_budget_decayed_with_values(
                true,
                false,
                round,
                chars,
                Some(true),
                false,
                Some(0),
                Some(1536),
                followup,
                cap,
            )
        };
        assert_eq!(calc(0, 0, Some(1024), Some(6144)), Some(1536));
        assert_eq!(calc(1, 0, Some(1024), Some(6144)), Some(1024));
        assert_eq!(calc(3, 0, Some(1024), Some(6144)), Some(1024));
        assert_eq!(calc(4, 0, Some(1024), Some(6144)), Some(512));
        assert_eq!(calc(7, 0, Some(1024), Some(6144)), Some(512));
        assert_eq!(calc(8, 0, Some(1024), Some(6144)), Some(256));
        assert_eq!(calc(12, 0, Some(1024), Some(6144)), Some(256));
        // Turn cap reached (18432 chars / 3 = 6144 tokens) clamps to 256, never 0.
        assert_eq!(calc(2, 18_432, Some(1024), Some(6144)), Some(256));
        // Small explicit followup budget is never raised above base.
        assert_eq!(calc(8, 0, Some(192), Some(6144)), Some(192));
        assert_eq!(calc(2, 18_432, Some(192), Some(6144)), Some(192));
        // Followup = None (off/unlimited) stays None even past turn cap.
        assert_eq!(calc(8, 30_000, None, Some(6144)), None);
        // Turn cap disabled (None) decays strictly by round.
        assert_eq!(calc(2, 30_000, Some(1024), None), Some(1024));
        // Turn-cap env parser.
        assert_eq!(parse_reasoning_turn_cap(None, 6144), Some(6144));
        assert_eq!(parse_reasoning_turn_cap(Some("0"), 6144), None);
        assert_eq!(parse_reasoning_turn_cap(Some("off"), 6144), None);
        assert_eq!(parse_reasoning_turn_cap(Some("4096"), 6144), Some(4096));
    }

    #[tokio::test]
    async fn reasoning_budget_cap_clamps_and_restores() {
        assert_eq!(
            apply_reasoning_budget_cap(Some(1536), Some(256), Some(true)),
            Some(256)
        );
        assert_eq!(
            apply_reasoning_budget_cap(Some(128), Some(256), Some(true)),
            Some(128)
        );
        assert_eq!(
            apply_reasoning_budget_cap(Some(0), Some(256), Some(true)),
            Some(0)
        );
        assert_eq!(
            apply_reasoning_budget_cap(None, Some(256), Some(false)),
            None
        );
        assert_eq!(
            apply_reasoning_budget_cap(None, Some(256), Some(true)),
            Some(256)
        );
        assert_eq!(apply_reasoning_budget_cap(None, Some(256), None), Some(256));
        assert_eq!(
            apply_reasoning_budget_cap(Some(1536), None, Some(true)),
            Some(1536)
        );
        assert_eq!(
            apply_reasoning_budget_cap(Some(1536), Some(0), Some(true)),
            Some(1536)
        );

        let iface = LlmInterface::new(ChatConfig::default());
        assert_eq!(iface.get_reasoning_budget_cap().await, None);
        iface.set_reasoning_budget_cap(Some(256)).await;
        assert_eq!(iface.get_reasoning_budget_cap().await, Some(256));
        iface.set_reasoning_budget_cap(Some(0)).await;
        assert_eq!(iface.get_reasoning_budget_cap().await, None);
        iface.set_reasoning_budget_cap(Some(384)).await;
        assert_eq!(iface.get_reasoning_budget_cap().await, Some(384));
        iface.set_reasoning_budget_cap(None).await;
        assert_eq!(iface.get_reasoning_budget_cap().await, None);
    }

    #[test]
    fn effective_max_tokens_adds_reasoning_budget_only_when_thinking_enabled() {
        assert_eq!(
            effective_max_tokens_with_reasoning(None, Some(true), Some(256)),
            None
        );
        assert_eq!(
            effective_max_tokens_with_reasoning(Some(512), Some(true), Some(256)),
            Some(768)
        );
        assert_eq!(
            effective_max_tokens_with_reasoning(Some(512), None, Some(256)),
            Some(768)
        );
        assert_eq!(
            effective_max_tokens_with_reasoning(Some(512), Some(false), Some(256)),
            Some(512)
        );
        assert_eq!(
            effective_max_tokens_with_reasoning(Some(512), Some(true), Some(0)),
            Some(512)
        );
        assert_eq!(
            effective_max_tokens_with_reasoning(Some(usize::MAX), Some(true), Some(16)),
            Some(usize::MAX)
        );
    }

    #[tokio::test]
    async fn max_tokens_cap_sets_filters_zero_and_restores() {
        let iface = LlmInterface::new(ChatConfig::default());
        assert_eq!(iface.get_max_tokens_cap().await, None);
        iface.set_max_tokens_cap(Some(256)).await;
        assert_eq!(iface.get_max_tokens_cap().await, Some(256));
        iface.set_max_tokens_cap(Some(0)).await;
        assert_eq!(iface.get_max_tokens_cap().await, None);
        iface.set_max_tokens_cap(Some(512)).await;
        assert_eq!(iface.get_max_tokens_cap().await, Some(512));
        iface.set_max_tokens_cap(None).await;
        assert_eq!(iface.get_max_tokens_cap().await, None);
    }

    #[tokio::test]
    async fn backend_binding_snapshot_and_restore_roundtrips() {
        let iface = LlmInterface::new(ChatConfig {
            model: "primary-model".to_string(),
            ..Default::default()
        });
        let primary_defaults = BackendRequestDefaults {
            backend_id: "primary-backend".to_string(),
            params: (0.7, 0.9, 40, 2048),
            thinking: (Some(true), None),
            thinking_is_integral: false,
        };
        let voice_defaults = BackendRequestDefaults {
            backend_id: "fast-voice-backend".to_string(),
            params: (0.2, 0.8, 20, 512),
            thinking: (Some(false), None),
            thinking_is_integral: false,
        };
        iface.set_backend_defaults(primary_defaults).await;

        let snap = iface.snapshot_backend_binding().await;
        iface.update_model("fast-voice-model".to_string()).await;
        iface.set_backend_defaults(voice_defaults).await;
        assert_eq!(
            iface.model.read().await.as_deref(),
            Some("fast-voice-model")
        );
        assert_eq!(
            iface.bound_backend_id().await.as_deref(),
            Some("fast-voice-backend")
        );

        iface.restore_backend_binding(snap).await;
        assert_eq!(iface.model.read().await.as_deref(), Some("primary-model"));
        assert_eq!(
            iface.bound_backend_id().await.as_deref(),
            Some("primary-backend")
        );
    }

    #[tokio::test]
    async fn pin_turn_timestamp_is_sticky_within_ttl_and_refreshes_after_ttl() {
        let iface = LlmInterface::new(ChatConfig::default());
        let recent = chrono::Utc::now() - chrono::Duration::minutes(5);
        iface.set_turn_timestamp_for_test(Some(recent)).await;
        iface.pin_turn_timestamp().await;
        let kept = iface.turn_timestamp.read().await.unwrap();
        assert_eq!(
            kept, recent,
            "timestamp within 15-minute TTL must stay pinned across turns"
        );

        let stale = chrono::Utc::now() - chrono::Duration::minutes(20);
        iface.set_turn_timestamp_for_test(Some(stale)).await;
        iface.pin_turn_timestamp().await;
        let refreshed = iface.turn_timestamp.read().await.unwrap();
        assert!(
            refreshed > stale,
            "timestamp past 15-minute TTL must refresh"
        );
    }

    #[test]
    fn pinned_timestamp_ttl_extends_for_rknn3_only() {
        assert_eq!(
            LlmInterface::pinned_timestamp_ttl_secs(Some("openai"), false, 128_000),
            900
        );
        assert_eq!(
            LlmInterface::pinned_timestamp_ttl_secs(Some("llamacpp"), false, 32_768),
            900
        );
        assert_eq!(
            LlmInterface::pinned_timestamp_ttl_secs(Some("llamacpp"), true, 65_536),
            3600
        );
        assert_eq!(
            LlmInterface::pinned_timestamp_ttl_secs(Some("llamacpp"), true, 512),
            3600
        );
        assert_eq!(
            LlmInterface::pinned_timestamp_ttl_secs(Some("llamacpp"), false, 65_536),
            900
        );
        assert_eq!(
            LlmInterface::pinned_timestamp_ttl_secs(Some("llamacpp"), false, 131_072),
            900
        );
    }

    #[serial_test::serial]
    #[tokio::test]
    // The guard is held across the whole test ON PURPOSE: it serializes tests
    // that swap the process-global instance manager (test_global_manager_serial).
    #[allow(clippy::await_holding_lock)]
    async fn vlm_companion_exposes_vision_tool_and_prompt_for_text_only_active_model() {
        let _serial = test_global_manager_serial().lock().unwrap();
        let manager = Arc::new(LlmBackendInstanceManager::new(test_store("vlm-companion")));

        let mut text_model = neomind_storage::LlmBackendInstance::new(
            "text-active".to_string(),
            "Spark-X2.6".to_string(),
            neomind_storage::LlmBackendType::LlamaCpp,
        );
        text_model.model = "sparkx2.6-1.7b".to_string();
        text_model.capabilities.supports_multimodal = false;
        text_model.capabilities.supports_tools = true;
        text_model.capabilities.max_context = 65_536;
        manager
            .upsert_instance(text_model)
            .await
            .expect("upsert text-active");
        manager.set_active("text-active").await.expect("set active");

        crate::llm_backends::set_instance_manager(manager.clone());

        // Production Agent builds LlmInterface::new (self.instance_manager == None).
        let interface = LlmInterface::new(ChatConfig::default());
        interface
            .set_tool_definitions(vec![neomind_core::llm::backend::ToolDefinition {
                name: "vision".to_string(),
                description: "Analyze image via VLM".to_string(),
                parameters: serde_json::json!({
                    "type": "object",
                    "properties": {
                        "image": { "type": "string" },
                        "prompt": { "type": "string" }
                    },
                    "required": ["image", "prompt"]
                }),
            }])
            .await;

        // Before any VLM companion exists, a text-only active model must NOT
        // see `## Vision` or expose the `vision` tool.
        assert!(
            !interface.any_vlm_available().await,
            "without any multimodal model, any_vlm_available() must be false"
        );
        let no_vlm_prompt = interface.build_base_system_prompt().await;
        assert!(
            !no_vlm_prompt.contains("## Vision"),
            "without any multimodal model, base prompt must omit ## Vision"
        );
        let no_vlm_tools = interface
            .build_request_tools_input(true, false, false, false)
            .await;
        assert!(
            no_vlm_tools
                .as_ref()
                .is_none_or(|tools| !tools.iter().any(|t| t.name == "vision")),
            "without any multimodal model, vision tool must not be exposed"
        );

        // Once a VLM companion is added (without manual cache invalidation),
        // cache key + tool gating dynamically expose both `## Vision` and `vision`.
        let mut vlm_companion = neomind_storage::LlmBackendInstance::new(
            "builtin-vlm-minicpm-v".to_string(),
            "MiniCPM-V".to_string(),
            neomind_storage::LlmBackendType::LlamaCpp,
        );
        vlm_companion.model = "minicpm-v-4.7-1b".to_string();
        vlm_companion.capabilities.supports_multimodal = true;
        vlm_companion.capabilities.max_context = 32_768;
        manager
            .upsert_instance(vlm_companion)
            .await
            .expect("upsert vlm companion");

        assert!(
            interface.any_vlm_available().await,
            "global multimodal companion must make any_vlm_available() true"
        );
        let base_prompt = interface.build_base_system_prompt().await;
        assert!(
            base_prompt.contains("## Vision") && base_prompt.contains("vision(image="),
            "base prompt must expose ## Vision section when companion VLM exists: {base_prompt}"
        );
        let req_tools = interface
            .build_request_tools_input(true, false, false, false)
            .await
            .expect("tools input");
        assert!(
            req_tools.iter().any(|t| t.name == "vision"),
            "vision tool must be exposed in request tools when companion VLM exists"
        );
    }

    #[test]
    fn foreground_chat_guard_updates_inflight_and_idle_ms() {
        let before = FOREGROUND_CHAT_INFLIGHT.load(Ordering::Relaxed);
        {
            let _guard = ForegroundChatGuard::acquire();
            assert_eq!(FOREGROUND_CHAT_INFLIGHT.load(Ordering::Relaxed), before + 1);
            assert_eq!(foreground_chat_idle_ms(), 0);
        }
        assert_eq!(FOREGROUND_CHAT_INFLIGHT.load(Ordering::Relaxed), before);
        let end_ms = LAST_FOREGROUND_CHAT_END_MS.load(Ordering::Relaxed);
        assert!(end_ms > 0);
        if before == 0 {
            assert!(foreground_chat_idle_ms() < 5_000);
        }
    }
}

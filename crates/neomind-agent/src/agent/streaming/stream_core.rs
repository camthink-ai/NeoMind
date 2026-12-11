//! Core text-only streaming response processing.
//!
//! Contains the main `process_stream_events` function for text-only LLM
//! interactions with tool calling support and multi-round ReAct loop.

use std::collections::VecDeque;
use std::pin::Pin;
use std::sync::Arc;
use std::time::{Duration, Instant};

use futures::{Stream, StreamExt};

use super::{next_chunk_or_timeout, next_chunk_or_timeout_or_interrupt, StreamWait};

use super::context::ToolExecutionResult;
use super::dedup::deduplicate_tool_results;
use super::intent::{
    all_tools_were_read_only, build_agent_conclusion_redirect_with_results,
    build_device_onboarding_redirect, build_list_only_dead_end_prompt,
};
use super::resolve::resolve_cached_arguments;
use super::result_format::format_tool_results;
use super::thinking::cleanup_thinking_content;
use super::tool_detect::detect_json_tool_calls;
use super::tool_exec::{execute_tool_with_retry, shell_policy_block};
use crate::agent::staged::{IntentCategory, IntentClassifier};
use crate::agent::tool_parser::{
    is_degenerate_final_output, parse_tool_calls, remove_tool_calls_from_response,
};
use crate::agent::types::{AgentEvent, AgentInternalState, AgentMessage, ToolCall};
use neomind_llm_loop::result_sanitizer::sanitize_tool_result_for_prompt;
// No stuck-loop breaker in the chat path — the user is watching and can
// abort manually. (The scheduled-agent path brakes via cross-round dedup →
// AllDuplicate; StuckDetector was removed in 0.9.20 — it was unreachable
// behind that same dedup.)
use crate::error::{NeoMindError, Result};
use crate::llm::LlmInterface;

fn extract_tool_graph_observation(
    real_name: &str,
    result: &std::result::Result<
        crate::toolkit::tool::ToolOutput,
        crate::toolkit::error::ToolError,
    >,
) -> (bool, String) {
    let tg_ok = matches!(
        result,
        Ok(out) if crate::toolkit::tool::effective_success(real_name, out)
    );
    let tg_stdout = match result {
        Ok(out) => {
            let s_out = out
                .data
                .get("stdout")
                .and_then(|v| v.as_str())
                .filter(|s| !s.trim().is_empty());
            let s_err = out
                .data
                .get("stderr")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty());
            let err_msg = out
                .error
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty());
            if tg_ok {
                s_out
                    .map(str::to_string)
                    .unwrap_or_else(|| out.data.to_string())
            } else {
                let parts: Vec<&str> = [s_out, s_err, err_msg].into_iter().flatten().collect();
                if parts.is_empty() {
                    out.data.to_string()
                } else {
                    parts.join("\n")
                }
            }
        }
        Err(e) => e.to_string(),
    };
    (tg_ok, tg_stdout)
}

/// Configuration for stream processing safeguards
///
/// These safeguards prevent infinite loops and excessive resource usage
/// during LLM streaming operations.
///
/// The default values are synchronized with `neomind_core::llm::backend::StreamConfig`
/// to ensure consistent behavior across the system.
pub struct StreamSafeguards {
    /// Maximum time allowed for entire stream processing (default: 300s)
    ///
    /// This matches `StreamConfig::max_stream_duration_secs` and provides
    /// adequate time for complex reasoning tasks, especially with thinking models.
    pub max_stream_duration: Duration,

    /// Maximum thinking content length in characters (default: unlimited)
    ///
    /// Note: The actual thinking limit is enforced by the LLM backend's
    /// `StreamConfig::max_thinking_chars`. This field is retained for
    /// additional safety if needed.
    pub max_thinking_length: usize,

    /// Maximum content length in characters (default: unlimited)
    pub max_content_length: usize,

    /// Maximum tool call iterations per request (default: 3)
    pub max_tool_iterations: usize,

    /// Maximum consecutive similar chunks to detect loops (default: 3)
    pub max_repetition_count: usize,

    /// Heartbeat interval to keep connection alive (default: 10s)
    pub heartbeat_interval: Duration,

    /// Progress update interval during long operations (default: 5s)
    pub progress_interval: Duration,

    /// Optional interrupt signal - when set, stream should stop gracefully
    /// This allows users to interrupt long thinking processes
    pub interrupt_signal: Option<tokio::sync::watch::Receiver<bool>>,

    /// Whether the BEHAVIOURAL guards (narration nudge, list-only coercion,
    /// explore recovery) may run on this path. Default **false**: interactive
    /// chat keeps only zero-cost labels (promise backstop, completeness note)
    /// **plus** NM-250's one foreshadow bounded continue (this round ended
    /// foreshadow-only) — that recovery is independent of this flag and does
    /// **not** require that earlier rounds issued no tools.
    ///
    /// Evidence (2026-10-21 A/B, 10 cases x 2 rounds, guards on vs off): no
    /// measurable lift, a weak harm signal (the one coercion-fired case timed
    /// out in both rounds while the off arm produced a verdict), and false
    /// labels were the observable cost. Do **not** flip this whole suite on
    /// for foreshadow stalls; use the narrow foreshadow continue instead.
    /// The scheduled-agent executor (tool_loop) keeps its own nudge because
    /// nobody is there to. Re-enable the full suite only with new evidence.
    pub behavioral_guards: bool,
}

impl Default for StreamSafeguards {
    fn default() -> Self {
        Self {
            // Synchronized with StreamConfig::max_stream_duration_secs (2400s)
            // This provides adequate time for thinking models like qwen3-vl:2b
            // to complete extended reasoning before generating content.
            max_stream_duration: Duration::from_secs(2400),

            // No limit on thinking content - let the LLM backend enforce limits
            max_thinking_length: usize::MAX,

            max_content_length: usize::MAX,

            // Tool iterations limit - high limit to support complex multi-step queries
            // Actual loop uses MAX_TOOL_ITERATIONS constant; this value is for truncating
            // tool calls in a single LLM response.
            max_tool_iterations: 100,

            // Repetition detection threshold
            max_repetition_count: 3,

            // Heartbeat every 10 seconds to prevent WebSocket timeout
            heartbeat_interval: Duration::from_secs(10),

            // Progress update every 5 seconds during long operations
            progress_interval: Duration::from_secs(5),

            // No interrupt signal by default
            interrupt_signal: None,

            // Chat policy: labels only. See the field docs.
            behavioral_guards: false,
        }
    }
}

impl StreamSafeguards {
    /// Set the interrupt signal for this stream
    /// Returns a sender that can be used to trigger the interrupt
    pub fn with_interrupt_signal(mut self, rx: tokio::sync::watch::Receiver<bool>) -> Self {
        self.interrupt_signal = Some(rx);
        self
    }

    /// Opt INTO the behavioural guards (nudge / coercion / explore recovery).
    /// Chat leaves this off; it exists so the latent path stays testable and
    /// can be re-enabled with evidence.
    pub fn with_behavioral_guards(mut self, enabled: bool) -> Self {
        self.behavioral_guards = enabled;
        self
    }
}

/// Boxed stream of `(text, is_thinking)` chunks returned by the LLM backend.
pub(super) type LlmChunkStream = Pin<Box<dyn Stream<Item = Result<(String, bool)>> + Send>>;

/// Boxed stream of user-visible [`AgentEvent`] items.
pub(super) type AgentEventStream = Pin<Box<dyn Stream<Item = AgentEvent> + Send>>;

/// Mode-specific entry metadata for [`drive_react_stream`].
///
/// Text and multimodal streams differ only in how their first user message is
/// constructed and what initial progress/intent events are emitted; the entire
/// multi-round ReAct loop, two-layer gating, PreparedInvoke host context,
/// single-copy skill tracking, exploration budget, bounded foreshadow continue,
/// and tool-free empty-reply recovery are shared.
pub(super) enum InitialStreamMode {
    Text {
        intent_event: AgentEvent,
        plan_steps: Vec<(&'static str, &'static str)>,
    },
    Multimodal {
        has_images: bool,
    },
}

/// What a turn opens with.
pub(super) struct PreparedTurn {
    /// History the first request is assembled from.
    pub history_for_llm: Vec<neomind_core::Message>,
    /// Token budget the history was fitted to.
    pub effective_max: usize,
    /// The history lost its newest tool feedback even after the one
    /// auto-recover, so the first request goes out without tools. It travels
    /// with the turn — a flag on the shared `LlmInterface` would be taken by
    /// whichever session prepared or streamed next.
    pub first_call_without_feedback: bool,
}

#[inline]
pub(super) fn continuation_source_turn_id(call_site_turn: u64, has_trailing_user: bool) -> u64 {
    if has_trailing_user {
        call_site_turn.saturating_sub(1)
    } else {
        call_site_turn
    }
}

pub(super) async fn build_turn_context_and_sync_task_state(
    llm_interface: &Arc<LlmInterface>,
    internal_state: &Arc<tokio::sync::RwLock<AgentInternalState>>,
    user_message: &str,
    conversation_summary: Option<String>,
    summary_up_to_index: Option<u64>,
    call_site_turn: u64,
) -> (super::context::TurnContext, Option<String>) {
    let max_ctx_for_turn = llm_interface.max_context_length().await;
    let replay_reasoning_for_turn = llm_interface.replays_reasoning().await;
    let obs_mask_abs_cap = llm_interface.obs_mask_abs_cap().await;
    let is_continue_phrase = crate::agent::task_continuity::is_continuation_phrase(user_message);

    let (section, new_op_tools, prior_mem_len, continuation_note) = {
        let state = internal_state.read().await;
        let has_trailing_user = state
            .memory
            .last()
            .is_some_and(|m| m.role == "user" && m.content.as_ref() == user_message);
        let prior_len = state
            .memory
            .len()
            .saturating_sub(usize::from(has_trailing_user));
        let has_prior_work = prior_len > 0
            || state.task_state.goal.is_some()
            || !state.task_state.operations.is_empty();
        let is_continuation = is_continue_phrase && has_prior_work;

        let mut section = state.task_state.to_prompt_section();
        let mut cont_note = None;
        if is_continuation {
            let prior_turn = continuation_source_turn_id(call_site_turn, has_trailing_user);
            let fact = state
                .task_state
                .build_summary_goal_status_fact_block(prior_turn, false);
            let working = match (fact, section.as_deref()) {
                (Some(f), _) => f,
                (None, Some(s)) => s.to_string(),
                (None, None) => {
                    "## Continuation Context\nThe user asked to continue the unfinished request from the immediately preceding turn. Inspect the recent steps above and execute the remaining pending action or deliver the final answer without repeating completed writes.".to_string()
                }
            };
            cont_note = Some(working.clone());
            if let Some(existing) = section.as_mut() {
                if !existing.contains(&working) {
                    existing.push_str("\n\n");
                    existing.push_str(&working);
                }
            } else {
                section = Some(working);
            }
        }
        (
            section,
            state.task_state.tools_needing_new_operation_protocol(),
            if is_continuation || prior_len == 0 {
                None
            } else {
                Some(prior_len)
            },
            cont_note,
        )
    };
    llm_interface.set_task_state_prompt(section).await;
    llm_interface
        .set_new_operation_protocol_tools(new_op_tools)
        .await;

    let turn_context = super::context::TurnContext::new_with_budget_opts(
        conversation_summary,
        summary_up_to_index,
        Some((max_ctx_for_turn * 2) / 3),
        replay_reasoning_for_turn,
    )
    .with_small_model_context_opts(obs_mask_abs_cap, prior_mem_len);
    (turn_context, continuation_note)
}

/// Shared turn-history preparation and dynamic context-window budget calculation
/// used by both text and multimodal streaming entry points.
pub(super) async fn prepare_turn_history_and_budget(
    llm_interface: &Arc<LlmInterface>,
    internal_state: &Arc<tokio::sync::RwLock<AgentInternalState>>,
    user_message: &str,
    conversation_summary: Option<&str>,
    summary_up_to_index: Option<u64>,
    turn_context: &super::context::TurnContext,
    continuation_note: Option<&str>,
) -> std::result::Result<PreparedTurn, AgentEventStream> {
    let state_guard = internal_state.read().await;
    let mut history_messages = state_guard.memory.clone();
    // Album from full memory (incl. current turn) before depth drain / strip.
    let album = crate::agent::session_album::build_session_album(&history_messages);
    // Distill verified optimal trajectory from full uncompacted history on
    // explicit skill-authoring requests (always cleared on normal turns and when
    // skills are disabled via env).
    let distill_prompt = if !crate::skills::disabled_by_env()
        && crate::skills::distill::is_skill_authoring_request(user_message)
    {
        let trajectory = crate::skills::distill::distill_session_trajectory(
            &state_guard.memory,
            &state_guard.task_state.operations,
        );
        Some(crate::skills::distill::format_skill_distill_prompt(
            &trajectory,
        ))
    } else {
        None
    };
    drop(state_guard);

    if !album.is_empty() {
        let mut st = internal_state.write().await;
        for entry in &album {
            if entry.is_edited {
                st.large_data_cache.store_latest_image_ref(&entry.path);
            }
        }
        if st.large_data_cache.original_source_image_ref().is_none() {
            if let Some(orig) = album.iter().rfind(|e| !e.is_edited) {
                st.large_data_cache.store_source_image_ref(&orig.path);
            }
        }
    }

    // [dup-fix] The caller pushes the current user message into memory BEFORE
    // creating this stream, and the LLM layer appends the user message itself
    // when building the request (`msgs.push(user_msg)` in llm.rs) — drop the
    // trailing copy so prompts never carry duplicate current user messages.
    if history_messages
        .last()
        .map(|m| m.role == "user" && m.content.as_ref() == user_message)
        .unwrap_or(false)
    {
        history_messages.pop();
    }

    // === CHAT HISTORY DEPTH (configurable, /api/settings/agent) ===
    let drained = crate::agent::apply_chat_history_depth(&mut history_messages);

    // [summary alignment] shift the full-history summary index into the
    // drained window's index space.
    let summary_up_to_index =
        crate::agent::adjust_summary_index_after_drain(summary_up_to_index, drained);

    // === DYNAMIC CONTEXT WINDOW: Get model's actual capacity ===
    let max_context = llm_interface.max_context_length().await;

    llm_interface
        .set_session_album_prompt(crate::agent::session_album::format_album_prompt_block(
            &album,
            Some(max_context),
        ))
        .await;
    llm_interface.set_skill_distill_prompt(distill_prompt).await;

    // [image budget] history images are re-sent every turn; keep only recent ones
    // (≤16K windows keep 1; larger keep 2). Annotates durable handles before hydrate.
    crate::agent::strip_stale_images(&mut history_messages, Some(max_context));
    let prompt_overhead = llm_interface.estimate_prompt_overhead_tokens().await;
    let hard_effective_max = effective_history_budget(max_context, prompt_overhead);
    let inner_prompt_budget = llm_interface.prompt_budget_for_window(max_context).await;
    let calibration_factor = llm_interface.prompt_calibration_factor().await;
    let effective_max = calibrated_outer_history_budget(
        hard_effective_max,
        inner_prompt_budget,
        prompt_overhead,
        calibration_factor,
    );

    tracing::debug!(
        "Context window: model_capacity={}, prompt_overhead={}, reserve={}, hard_max={}, inner_budget={}, calibration_factor={:.3}, effective_max={} for history",
        max_context,
        prompt_overhead,
        RESERVE_FOR_RESPONSE,
        hard_effective_max,
        inner_prompt_budget,
        calibration_factor,
        effective_max
    );

    if prompt_overhead >= max_context {
        let message = format!(
            "上下文窗口不足：系统提示与工具定义约 {prompt_overhead} tokens，而模型窗口只有 {max_context} tokens。请提高上下文设置（例如 NEOMIND_BUILTIN_LLM_CTX=32768）或减少工具/技能。"
        );
        tracing::error!(max_context, prompt_overhead, "{}", message);
        {
            let mut state = internal_state.write().await;
            state.stamp_final_goal_on_last_assistant(
                crate::agent::task_continuity::SystemGoalStatus::NotApplicable,
                crate::agent::task_continuity::StreamEndReason::Error,
            );
        }
        return Err(Box::pin(async_stream::stream! {
            yield AgentEvent::Error { message };
            yield AgentEvent::end()
                .with_goal_status(
                    crate::agent::task_continuity::SystemGoalStatus::NotApplicable,
                )
                .with_end_reason(crate::agent::task_continuity::StreamEndReason::Error);
        }));
    }

    let replay_reasoning = llm_interface.replays_reasoning().await;
    {
        let mut state_guard = internal_state.write().await;
        super::context::apply_turn_observation_masking_with_opts(
            &mut history_messages,
            drained,
            conversation_summary,
            summary_up_to_index,
            effective_max,
            &mut state_guard,
            replay_reasoning,
            turn_context.obs_mask_abs_cap,
            turn_context.fold_prior_before_mem_idx,
        );
    }

    let built = super::context::build_context_window_with_summary_marked_with_opts(
        &history_messages,
        effective_max,
        conversation_summary,
        summary_up_to_index,
        Some((max_context * 2) / 3),
        replay_reasoning,
    );
    llm_interface.record_outer_truncation(built.outer_dropped, built.estimated_before);
    if built.auto_recover_attempted && built.latest_tool_feedback_dropped {
        llm_interface.mark_hard_budget_auto_recover_exhausted();
    }
    if built.latest_tool_feedback_dropped {
        llm_interface.mark_history_window_dropped_latest_feedback();
    }
    let mut history_for_llm: Vec<neomind_core::Message> =
        built.messages.iter().map(|msg| msg.to_core()).collect();
    if let Some(note) = continuation_note {
        history_for_llm.push(neomind_core::Message::system(note));
    }

    Ok(PreparedTurn {
        history_for_llm,
        effective_max,
        // Tools are refused for this first request. Say so once the stream
        // starts instead of degrading silently.
        first_call_without_feedback: built.latest_tool_feedback_dropped,
    })
}

// 7 params: the streaming entry's dependency bundle (iface/state/tools)
// plus the turn's inputs; grouping them into a struct has been rejected to
// keep the nudge_tests harness calls flat.
#[allow(clippy::too_many_arguments)]
pub async fn process_stream_events_with_safeguards(
    llm_interface: Arc<LlmInterface>,
    internal_state: Arc<tokio::sync::RwLock<AgentInternalState>>,
    tools: Arc<crate::toolkit::ToolRegistry>,
    user_message: &str,
    safeguards: StreamSafeguards,
    conversation_summary: Option<String>,
    summary_up_to_index: Option<u64>,
    // Immutable Turn from AcceptedTurnContext (same lock as message save).
    // Passed locally — never re-read from shared agent state after awaits.
    call_site_turn: u64,
) -> Result<Pin<Box<dyn Stream<Item = AgentEvent> + Send>>> {
    // New user turn: drop transient skill bodies; TaskState (goal / writes)
    // survives on AgentInternalState (accept already applied directives).
    super::super::task_continuity::begin_user_turn_clear_transient_skills(&llm_interface).await;
    let user_message = user_message.to_string();
    let (turn_context, continuation_note) = build_turn_context_and_sync_task_state(
        &llm_interface,
        &internal_state,
        &user_message,
        conversation_summary.clone(),
        summary_up_to_index,
        call_site_turn,
    )
    .await;

    // === INTENT RECOGNITION: Understand user intent before LLM call ===
    let classifier = IntentClassifier::default();
    let intent_result = classifier.classify(&user_message);

    tracing::info!(
        "Intent recognized: category={:?}, confidence={:.2}, keywords={:?}",
        intent_result.category,
        intent_result.confidence,
        intent_result.keywords
    );

    let intent_event = AgentEvent::intent(
        format!("{:?}", intent_result.category),
        intent_result.category.display_name(),
        intent_result.confidence,
        intent_result.keywords.clone(),
    );

    let plan_steps = match intent_result.category {
        IntentCategory::Device => vec![
            ("识别用户查询意图", "Intent"),
            ("获取设备列表", "Execution"),
            ("返回设备信息", "Response"),
        ],
        IntentCategory::Rule => vec![
            ("识别规则查询意图", "Intent"),
            ("获取规则列表", "Execution"),
            ("返回规则信息", "Response"),
        ],
        IntentCategory::Data => vec![
            ("识别数据查询意图", "Intent"),
            ("查询设备数据", "Execution"),
            ("返回数据结果", "Response"),
        ],
        IntentCategory::Alert => vec![
            ("识别告警查询意图", "Intent"),
            ("获取告警列表", "Execution"),
            ("返回告警信息", "Response"),
        ],
        IntentCategory::System => vec![
            ("识别系统状态意图", "Intent"),
            ("获取系统信息", "Execution"),
            ("返回系统状态", "Response"),
        ],
        IntentCategory::Help => vec![("识别帮助请求意图", "Intent"), ("提供使用说明", "Response")],
        IntentCategory::General => vec![("理解用户问题", "Intent"), ("生成回复", "Response")],
    };

    let PreparedTurn {
        history_for_llm,
        effective_max,
        first_call_without_feedback,
    } = match prepare_turn_history_and_budget(
        &llm_interface,
        &internal_state,
        &user_message,
        conversation_summary.as_deref(),
        summary_up_to_index,
        &turn_context,
        continuation_note.as_deref(),
    )
    .await
    {
        Ok(ready) => ready,
        Err(overflow_stream) => return Ok(overflow_stream),
    };

    tracing::debug!(
        "Passing {} messages from history to LLM",
        history_for_llm.len()
    );

    tracing::info!("Thinking control: respecting user/instance thinking_enabled setting directly");

    let tool_graph_on = crate::tool_graph::is_enabled();
    let intent_tier = crate::tool_graph::classify_intent_tier(&user_message, false);
    let stream_result =
        if tool_graph_on && intent_tier == crate::tool_graph::IntentTier::T0PureAdvisory {
            tracing::info!(
                ?intent_tier,
                "Tool Graph T0 gate: withholding tools per explicit user opt-out"
            );
            llm_interface
                .chat_stream_without_tools(&user_message, &history_for_llm)
                .await
        } else {
            llm_interface
                .chat_stream_with_history(&user_message, &history_for_llm)
                .await
        };

    let stream = stream_result.map_err(|e| NeoMindError::Llm(e.to_string()))?;

    Ok(drive_react_stream(
        llm_interface,
        internal_state,
        tools,
        user_message,
        stream,
        safeguards,
        turn_context,
        effective_max,
        first_call_without_feedback,
        call_site_turn,
        InitialStreamMode::Text {
            intent_event,
            plan_steps,
        },
        intent_tier,
    ))
}

/// What the user is told, once per turn, when a request had to go out
/// without its newest tool feedback: tools are then withheld so the model
/// cannot act on results it cannot see.
pub(super) fn hard_budget_degrade_note() -> &'static str {
    "Context hard-budget could not keep the latest tool feedback after one automatic compress/recover. Tools are paused for this turn so the model cannot act without feedback. Write/send status is unconfirmed unless a prior receipt exists — do not claim displayed/sent. Literal <tool_call> text is not a real call. Compact the session or continue after compression."
}

/// Unified multi-round ReAct streaming engine shared by text and multimodal chats.
#[allow(clippy::too_many_arguments)]
pub(super) fn drive_react_stream(
    llm_interface: Arc<LlmInterface>,
    internal_state: Arc<tokio::sync::RwLock<AgentInternalState>>,
    tools: Arc<crate::toolkit::ToolRegistry>,
    user_message: String,
    initial_stream: LlmChunkStream,
    safeguards: StreamSafeguards,
    turn_context: super::context::TurnContext,
    effective_max: usize,
    // See [`PreparedTurn::first_call_without_feedback`].
    first_call_without_feedback: bool,
    call_site_turn: u64,
    mode: InitialStreamMode,
    intent_tier: crate::tool_graph::IntentTier,
) -> AgentEventStream {
    Box::pin(async_stream::stream! {
        // Owner-scoped lease teardown: only THIS stream's Prepared/Running
        // ops are abandoned on interrupt/drop/timeout — never sibling turns.
        let stream_owner = super::super::task_continuity::new_stream_owner();
        let call_site_turn = call_site_turn;
        // Track distinct delete targets per domain across tool rounds in THIS turn
        // for the behavior-based bulk-delete guardrail (>= 2 distinct targets).
        let mut turn_delete_targets: std::collections::HashMap<String, Vec<String>> =
            std::collections::HashMap::new();
        // Once a bulk-delete domain is confirmed in this turn, keep it confirmed
        // across all retry/continuation tool rounds within this same turn.
        let mut turn_confirmed_bulk_domains: std::collections::HashSet<String> =
            std::collections::HashSet::new();
        // Auto-expire stale (>1 turn old) or user-cancelled PendingBulkDelete so
        // follow-up unrelated tasks never break context or get stuck.
        {
            let expired = {
                let mut st = internal_state.write().await;
                st.task_state
                    .expire_stale_pending_bulk_delete(call_site_turn, user_message.as_str())
            };
            if let Some((pending, reason)) = expired {
                yield AgentEvent::BulkDeleteConfirmCleared {
                    action_id: pending.action_id,
                    reason: reason.to_string(),
                };
            }
        }
        let has_user_images =
            matches!(&mode, InitialStreamMode::Multimodal { has_images: true });
        let lease_drop_reason = match &mode {
            InitialStreamMode::Text { .. } => "stream dropped or timed out",
            InitialStreamMode::Multimodal { .. } => "stream dropped or timed out (multimodal)",
        };
        let _stream_lease_guard = super::super::task_continuity::StreamLeaseGuard::new(
            internal_state.clone(),
            stream_owner.clone(),
            lease_drop_reason,
        );
        let stream = initial_stream;
        // Turn-scoped `(skill_id, section_opt)` tracker for single-copy skill
        // loading in conversation `tool` history.
        let turn_loaded_skills =
            std::sync::Arc::new(crate::toolkit::skill_tool::TurnLoadedSkills::new());
        let current_turn_id = internal_state.read().await.task_state.turn_count;
        // Emit confirm removals / SystemNotes from accept_user_message.
        {
            let (notices, sys_notes) = {
                let mut state = internal_state.write().await;
                (
                    state.task_state.drain_confirm_lifecycle_notices(),
                    state.task_state.drain_pending_system_notes(),
                )
            };
            for notice in notices {
                match notice {
                    super::super::task_continuity::ConfirmLifecycleNotice::Requested(
                        confirm,
                    ) => {
                        yield AgentEvent::authorize_confirm_request(&confirm);
                    }
                    super::super::task_continuity::ConfirmLifecycleNotice::Removed {
                        request_id,
                        reason,
                    } => {
                        yield AgentEvent::authorize_confirm_removed(request_id, reason);
                    }
                }
            }
            for note in sys_notes {
                yield AgentEvent::system_note(note);
            }
        }
        let mut stream = stream;
        let mut buffer = String::new();
        let mut yielded_up_to: usize = 0; // Track how much of buffer has been yielded to prevent duplication
        let mut last_loop_check_bytes: usize = 0;
        let mut stream_loop_aborted = false;
        let mut stream_aborted_on_error = false;
        let mut tool_calls_detected = false;
        let mut tool_calls: Vec<ToolCall> = Vec::new();
        let mut content_before_tools = String::new();
        let mut thinking_content = String::new();

        let mut has_content = false;
        let mut has_thinking = false;

        // === SAFEGUARD: Track stream start time for timeout ===
        let stream_start = Instant::now();
        // First-chunk arrival & long-thinking flag are reset at the start of each
        // round inside `'multi_round_loop` (lines below) so perceived-latency
        // warnings measure only that round's generation wait.

        // === KEEPALIVE: Track last event time for heartbeat ===
        #[allow(unused_assignments)]
        let mut last_event_time = Instant::now();
        let mut last_progress_time = Instant::now();
        #[allow(unused_assignments)]
        #[allow(unused_variables)]
        // === TIMEOUT WARNING FLAGS ===
        let mut timeout_warned = false;

        // === SAFEGUARD: Track recent chunks for repetition detection ===
        let mut recent_chunks: Vec<String> = Vec::new();
        const RECENT_CHUNK_WINDOW: usize = 10;

        // === SAFEGUARD: Track thinking time and content ===
        let mut thinking_start_time: Option<Instant> = None;
        let mut thinking_timeout_warned = false;
        const THINKING_TIMEOUT_SECS: u64 = 300;
        // Hard cut for a pure-thinking stall in ONE stream: zero content
        // and zero tool calls for this many seconds means the model is
        // wedged in a think-tag repetition loop. The per-chunk idle
        // timeout (max_stream_duration) never fires in that state
        // because chunks keep arriving every few seconds — there is no
        // TOTAL cap without this. (live 2026-10-27: minicpm5-2b final
        // round, 478s of thinking-only chunks, orig_len=0; llama.cpp
        // ignores request-side thinking toggles, so the model burned
        // its whole generation budget in the think channel.) Breaking
        // the consume loop funnels into the existing empty-content
        // no-thinking retry, so the user still gets an answer.
        const THINKING_STALL_ABORT_SECS: u64 = 180;
        // Per-round pure-thinking character ceiling: when a single round
        // emits > 28K thinking chars (~7K-9K reasoning tokens) with zero
        // visible content and zero tool calls, break out into the existing
        // no-thinking retry instead of burning the entire turn budget.
        // Keeps normal multi-step solution planning (~20K-26K chars) intact
        // while cutting runaway loops quickly (~31s p50 latency).
        const THINKING_STALL_ABORT_CHARS: usize = 28_000;

        // === SAFEGUARD: Track recently executed tools for multi-round context ===
        let mut recently_executed_tools: VecDeque<String> = VecDeque::new();
        // Track actual shell command strings (for list-only dead end detection)
        let mut recently_executed_commands: VecDeque<String> = VecDeque::new();
        // Mutation-flavored commands (see intent MUTATION_COMMANDS
        // phrasing) that actually SUCCEEDED this turn, kept as raw
        // command strings — the completeness note judges whether any of
        // them DELIVERED the requested (domain, action) rather than
        // whether any mutation merely happened (live round 7: widget
        // create succeeded, the requested add-to-dashboard never ran).
        let mut successful_mutations: Vec<String> = Vec::new();
        let (mut tool_graph_bb, tg_prior_tools) = {
            let st = internal_state.read().await;
            let mut bb = crate::tool_graph::EntityBlackboard::begin_turn_from(&st.tool_graph_blackboard);
            let call_site_turn_u32 = u32::try_from(call_site_turn).unwrap_or(u32::MAX);
            bb.current_turn = call_site_turn_u32;
            bb.enforce_host_confirm_turn_scope = true;
            if bb
                .pending_host_mutation_turn
                .is_some_and(|pending| call_site_turn_u32 > pending.saturating_add(1))
            {
                bb.pending_host_mutation_turn = None;
            }
            let prior_tools = st.memory.iter().any(|m| m.role == "tool");
            let prior_assistant = st.memory.iter().any(|m| m.role == "assistant");
            bb.ambiguous_write_turn = crate::tool_graph::is_enabled()
                && crate::tool_graph::assess_intent_clarity_with_history(
                    &user_message,
                    intent_tier,
                    prior_tools,
                    prior_assistant,
                ) == crate::tool_graph::IntentClarity::NeedsClarification;
            (bb, prior_tools)
        };

        // === SAFEGUARD: Track multi-round tool calling iterations ===
        let mut tool_iteration_count = 0usize;
        const MAX_TOOL_ITERATIONS: usize = 30;
        // Chat-path loop breaker: a round is a repetition only when its
        // tool calls are ALL already-seen AND its results are byte-identical
        // to the previous round. A verification poll whose result changed,
        // or any new call, resets it. Three consecutive identical-result
        // rounds = a loop; the 30-round hard cap and wall clock remain.
        const CHAT_IDENTICAL_ROUNDS_LIMIT: usize = 3;
        // Soft wall-clock budget for the tool loop. The chat WS path has no
        // total-turn timeout (only a 1200s per-event idle cap), so a
        // pathological loop grinds forever with no text answer (observed:
        // 16+ min of verify rounds). Exiting here falls through to the
        // forced-summary path below, so the user ALWAYS gets a text reply.
        // Configurable via /api/settings/agent `chat_turn_timeout_secs`
        // (Settings → Preferences); default 1800s. The original hardcoded
        // 240s cut legitimate long multi-step tasks (thinking-model rounds +
        // slow tool executions) off mid-task — the agent "stopped halfway".
        let turn_wall_clock_budget = std::time::Duration::from_secs(
            neomind_storage::AgentDefaults::get().chat_turn_timeout_secs,
        );
        let turn_started_at = Instant::now();
        // Accumulate ALL tool results across rounds for final summary
        let mut all_round_tool_results: Vec<(String, String)> = Vec::new();
        let mut has_unrecovered_tool_failure = false;
        let mut last_round_had_failed_tool_call = false;
        let mut recent_failed_tool_calls: usize = 0;
        // Every (tool + arguments) call executed this turn; a round with
        // zero NEW signatures is repetition, not exploration.
        let mut seen_tool_sigs: std::collections::HashSet<String> =
            std::collections::HashSet::new();
        let mut loop_progress = ChatLoopProgress::default();
        let mut thrash_guard = ThrashGuard::default();
        let mut skill_exploration = super::guard::SkillExplorationBudget::default();
        let mut guide_recovery_pending = false;
        let mut guide_recovery_used = false;
        let mut seen_non_skill_outcomes = std::collections::HashSet::new();
        // [identical-call reuse] Small models re-issue byte-identical calls
        // after a SUCCESS (observed: two identical image_edit calls back to
        // back — each a real execution on a 2.6B model, ~30s of pure waste).
        // For deterministic, side-effect-free tools the turn reuses the
        // prior result and tells the model so. Deliberately NOT shell /
        // device control / extension commands: re-running those may be the
        // point (retry after an external state change).
        const REUSABLE_TOOLS: &[&str] = &["image_edit", "vision"];
        let mut successful_image_edits_this_turn: usize = 0;
        let mut consecutive_unverified_image_edits: usize = 0;
        let mut this_turn_edited_urls: std::collections::HashSet<String> =
            std::collections::HashSet::new();
        let mut last_turn_edited_url: Option<String> = None;
        // #3 duplicate-call advisory: signatures of NON-reusable tools that
        // SUCCEEDED in the IMMEDIATELY PREVIOUS round. Constraints that keep
        // this safe for legitimate repeats (verified with the user):
        //   - consecutive rounds only — the check→write→verify pattern
        //     (identical reads with a write between) never matches;
        //   - previous call must have SUCCEEDED — retrying a failed call is
        //     correct and never nagged;
        //   - ADVISORY ONLY — the call still executes and its real result is
        //     returned; a note is prepended for the model to read.
        let mut last_round_success_sigs: std::collections::HashSet<String> =
            std::collections::HashSet::new();
        let executed_tool_signatures: std::sync::Arc<
            std::sync::Mutex<std::collections::HashMap<String, String>>,
        > = std::sync::Arc::new(std::collections::HashMap::new().into());
        // LOOP BREAK: per-turn failure strikes — signature → (failures,
        // last error). A small model fixated on an invented endpoint
        // (live incident: 15× `web_fetch https://api.neomind.com/...`,
        // every call failing identically) needs a deterministic stop:
        // after 2 failures of the EXACT same tool+arguments, the next
        // identical call is refused with the error text + a redirect.
        let failed_tool_signatures: std::sync::Arc<
            std::sync::Mutex<std::collections::HashMap<String, (u32, String)>>,
        > = std::sync::Arc::new(std::collections::HashMap::new().into());
        let web_search_tracker: std::sync::Arc<
            std::sync::Mutex<super::dedup::WebSearchTurnTracker>,
        > = std::sync::Arc::new(super::dedup::WebSearchTurnTracker::new().into());
        let session_prefers_chinese = {
            let mem = internal_state.read().await;
            let recent: Vec<&str> = mem
                .memory
                .iter()
                .rev()
                .filter(|m| m.role == "user")
                .map(|m| m.content.as_ref())
                .collect();
            resolve_session_prefers_chinese(&user_message, &recent)
        };
        // Track per-round thinking and content for persistence (round number → text)
        let mut round_thinking_map: std::collections::HashMap<u32, String> = std::collections::HashMap::new();
        let mut round_contents_map: std::collections::HashMap<u32, String> = std::collections::HashMap::new();
        // Accumulate ALL rounds' thinking for the message's thinking field
        let mut all_rounds_thinking = String::new();

        // Track whether an incomplete tool call JSON was suppressed
        // (LLM stopped mid-JSON, e.g. hit backend token limit)
        let mut incomplete_tool_json = false;
        let mut truncation_retries: usize = 0;
        let mut truncation_retry_pending: Option<String> = None;
        let mut forced_tool_choice_pending: Option<neomind_core::llm::backend::ToolChoice> =
            None;

        // The list-only dead-end forced continuation fires AT MOST ONCE per
        // turn. Re-injecting every round while the condition holds traps the
        // model in an investigate→contradict loop until MAX_TOOL_ITERATIONS
        // (observed: 11 rounds, no final text).
        let mut list_only_dead_end_injected = false;

        // === POST-DEAD-END READ-ONLY STREAK (at most once per turn) ===
        // If the forced continuation was already used and two more rounds
        // pass with only read-only calls, the executor is stuck in an
        // explore loop (v22 field incident 2026-10-08: round after round of
        // --help/list, prompt ballooning to ~23K until the case timed out).
        // One final "act now" directive; if that too is ignored, the
        // existing safety nets (MAX_TOOL_ITERATIONS / stream timeout) end
        // the turn as before.
        let mut post_dead_end_read_only_rounds: u32 = 0;
        let mut explore_recovery_nudged = false;
        // Round 3: count status-poll rounds that produced new evidence
        // (timed allow under progress_loop_decision).
        let mut status_poll_progress_rounds: usize = 0;

        // === PRE-INJECTION READ-ONLY STREAK (repetition gate) ===
        // Consecutive all-read-only rounds BEFORE any dead-end injection.
        // The first injection requires the streak to already be ≥1 — a
        // single exploratory list round is ID discovery, not a dead end
        // (live 2026-10-19: `device list` + `dashboard list` was the
        // correct first step of a successful flow, and the round-1
        // injection demanding a phantom action hijacked the turn for
        // 20 minutes). See the coercion evidence gates in intent.rs.
        let mut consecutive_read_only_rounds: u32 = 0;

        // === NARRATION-COLLAPSE GUARD (one retry per turn) ===
        // Small models sometimes narrate a promised action ("我现在使用
        // image_edit 工具…") WITHOUT emitting any tool call. Ending the turn
        // there hands the user a promise instead of a result (observed:
        // 0.3s turn end, then "你没有使用工具").
        //
        // Budget is ONE. The old budget of three came from the 2026-10-08
        // session (five consecutive collapses), but that showed extra
        // rounds do NOT fix a model that will not act — my 2026-10-21 run
        // reproduced it: three nudges, the model repeated the same promise
        // three times, tens of seconds per round wasted. This check is a
        // SEMANTIC guess over prose, unlike Aider/Cline's structural
        // "no edit block / no tool call" retries, so one attempt is all it
        // gets; beyond that the turn-end backstop LABELS the reply.
        const NARRATION_NUDGE_MAX: usize = 1;
        let mut narration_nudges = 0usize;
        let mut narration_nudge_pending: Option<String> = None;
        // NM-250: bounded foreshadow continues under default chat policy
        // (`behavioral_guards` off). Allows recovery after real tool progress
        // (up to 3 total per turn), while never retrying consecutive stalls.
        let mut foreshadow_continues = 0usize;
        let mut consecutive_foreshadow_stalls = 0usize;
        const FORESHADOW_CONTINUE_MAX: usize = 3;
        // Agent status question answered without `latest-execution` —
        // one bounded redirect (same policy class as foreshadow).
        let mut agent_conclusion_redirect_sent = false;
        let mut agent_conclusion_redirect_pending: Option<String> = None;
        // Guided MQTT onboarding without `device create`.
        // Budget 2: Spark sometimes ignores the first redirect and resumes
        // skill thrash (Day9 zh guided-mqtt residual).
        let mut device_onboarding_redirects = 0usize;
        // Default chat: one bounded onboarding redirect (was 2; cross-domain
        // hijack risk). Shared with foreshadow/nudge via FORCED_CONTINUE_MAX.
        const DEVICE_ONBOARDING_REDIRECT_MAX: usize = 1;
        let mut device_onboarding_redirect_pending: Option<String> = None;
        // Shared budget across redirect + foreshadow + narration nudge.
        const FORCED_CONTINUE_MAX: usize = 4;
        // Cleaned narration from the round that triggered the nudge —
        // the restore source when the nudged round degenerates (see the
        // post-nudge degenerate guard near the final save). Always the
        // LATEST narration: a second nudge overwrites it.
        let mut nudge_saved_narration: Option<String> = None;
        // Tracks the most recent transient bare-promise assistant message
        // pushed before a guard retry so it can be popped once the retry
        // resolves and never pollutes session history with stacked promises.
        let mut transient_guard_assistant: Option<String> = None;
        // The user explicitly asked for a plan/explanation only ("先不要
        // 执行", "just tell me"): a promise-shaped reply IS the requested
        // output, so neither the nudge nor the progress-report label may
        // fire — forcing execution would contradict the instruction.
        let no_execution_requested = crate::agent::user_requested_no_execution(&user_message)
            || (crate::tool_graph::is_enabled()
                && intent_tier == crate::tool_graph::IntentTier::T0PureAdvisory);
        // Greeting inputs ("你好") request no action — suppress the
        // narration label for their promise-shaped replies.
        let greeting_input = crate::agent::is_simple_greeting(&user_message);
        // Eval-only ablation switch (`NEOMIND_GUARD_MODE=off`): A/B runs use
        // it to measure the guards' net lift. Output sanitizers (degenerate
        // `[]` recovery) and safety caps stay active.
        let guards_disabled = super::guard::guards_disabled(
            std::env::var("NEOMIND_GUARD_MODE").ok().as_deref(),
        );
        // Chat policy: labels only (see StreamSafeguards::behavioral_guards).
        let behavioral_guards = safeguards.behavioral_guards;
        // True while processing the round launched by the narration
        // nudge — owns DegenerateSuppressed / NarrationNudgeOutcome /
        // DegenerateRestore bookkeeping only (not redirect rounds).
        let mut round_is_nudge = false;
        // True when this round was ordered to emit a tool-call JSON
        // array (narration nudge OR agent/device redirect). Controls
        // the leading-`[` hold-back buffer independently of nudge
        // restore bookkeeping.
        let mut round_forces_tool_array_guard = false;

        // === STATED-INTENT MISMATCH GUARD (once per turn) ===
        // The model's own narrated command promises vs what actually
        // ran (see intent::promise_tracker_step). Fires only on
        // REPETITION of a concrete promise without execution — a
        // single stated intent before prep work is legitimate and is
        // never nagged.
        let mut promised_cmd: Option<String> = None;
        let mut promise_rounds: usize = 0;
        let mut promise_directive_sent = false;
        let mut promise_directive_pending: Option<String> = None;
        let mut skill_action_exit_hint_pending: Option<String> = None;

        // User-facing guard notes for THIS turn (incomplete action,
        // guard budget spent): emitted as SystemNote events and
        // attached to the final assistant message — never merged into
        // the reply text (user feedback 2026-10-10).
        let mut turn_system_notes: Vec<String> = Vec::new();
        let mut hard_budget_degrade_note_sent = false;

        // Every guard decision lands here as a structured event, so a
        // turn can be summarized and guard hit rates aggregated instead
        // of reconstructed from prose logs after an incident.
        let mut guard_ledger = super::guard::GuardLedger::new();
        if no_execution_requested {
            guard_ledger.record(
                super::guard::GuardKind::PlanOnlySuppression,
                super::guard::GuardOutcome::Suppressed,
                0,
                "user asked for a plan",
            );
        }
        if guards_disabled {
            guard_ledger.record(
                super::guard::GuardKind::GuardsDisabled,
                super::guard::GuardOutcome::Suppressed,
                0,
                "guard_mode_off",
            );
        } else if !behavioral_guards {
            guard_ledger.record(
                super::guard::GuardKind::BehavioralGuardsOff,
                super::guard::GuardOutcome::Suppressed,
                0,
                "chat_policy",
            );
        }

        // === INTENT & PLAN / IMAGE ANALYSIS VISUALIZATION ===
        match mode {
            InitialStreamMode::Text {
                intent_event,
                plan_steps,
            } => {
                yield intent_event;
                last_event_time = Instant::now();
                for (step, stage) in &plan_steps {
                    yield AgentEvent::plan(*step, *stage);
                }
            }
            InitialStreamMode::Multimodal { has_images } => {
                if has_images {
                    yield AgentEvent::progress("正在分析图像...", "analyzing", 0);
                    last_event_time = Instant::now();
                }
            }
        }

        // The FIRST call of a turn can already open without tools: the
        // history the turn started from lost its newest tool feedback and
        // the auto-recover could not get it back. Later rounds say so in
        // the loop; without this the first round degraded silently and the
        // model just narrated tool calls (T4 follow-ups "没有发送 重试一下"
        // → "继续" answered with fake <tool_call> text).
        if first_call_without_feedback
            && !(crate::tool_graph::is_enabled()
                && intent_tier == crate::tool_graph::IntentTier::T0PureAdvisory)
        {
            hard_budget_degrade_note_sent = true;
            let note = hard_budget_degrade_note().to_string();
            turn_system_notes.push(note.clone());
            yield AgentEvent::system_note(note);
        }

        // === MULTI-ROUND TOOL CALLING LOOP ===
            // Chat path: no guard-led hard loop breaker — the user is
            // watching and can abort. Safety nets: a no-new-information
            // breaker / round budget (below), the 30-round hard cap, and
            // the stream timeout.
        // (The scheduled-agent path brakes via cross-round dedup → AllDuplicate.)
        'multi_round_loop: loop {
            // Reset per-round thinking latency tracking so multi-round ReAct turns
            // measure only the current round's generation delay instead of
            // accumulating elapsed time from prior rounds.
            let mut first_chunk_at: Option<Instant> = None;
            let mut long_thinking_warned = false;
            // Calls in THIS round whose (tool + arguments) signature has
            // not been seen yet this turn — the progress signal.
            let mut round_new_calls: usize = 0;
            let guide_recovery_this_round = guide_recovery_pending;
            guide_recovery_pending = false;
            if tool_iteration_count > 0 {
                tracing::debug!("Starting tool iteration round {}", tool_iteration_count + 1);

                // For subsequent rounds, we need a new LLM call with tools enabled.
                // Use the same budget-managed context builder as the initial call.
                let mut state_guard = internal_state.write().await;
                let mut pending_budget_note: Option<String> = None;

                let history_for_llm: Vec<neomind_core::Message> = {
                    // Build context with the same budget-managed context
                    // builder as the initial call. Outer builder may
                    // auto-recover once before marking drop.
                    let (compacted, outer_feedback_dropped) = turn_context.build_for_llm_with_masking(&mut state_guard, effective_max, &llm_interface);
                    // Keep the per-turn skill dedupe honest: a guide whose body
                    // no longer reaches the model (compacted/evicted) must be
                    // re-served in full on the next `load`, not acked.
                    if !guide_recovery_this_round {
                        turn_loaded_skills.retain_visible(
                            &crate::toolkit::skill_tool::TurnLoadedSkills::visible_guide_keys(&compacted),
                        );
                    }
                    if outer_feedback_dropped {
                        // Tool-capable request follows: feed the assemble gate so tools
                        // are refused when the newest tool feedback was evicted (the inner
                        // selector cannot see the loss). At most one user-visible note
                        // per turn — the first-call case is noted before the loop.
                        llm_interface.mark_history_window_dropped_latest_feedback();
                        if !hard_budget_degrade_note_sent {
                            hard_budget_degrade_note_sent = true;
                            let note = hard_budget_degrade_note().to_string();
                            turn_system_notes.push(note.clone());
                            pending_budget_note = Some(note);
                        }
                    }
                    compacted.iter().map(|msg| {
                        if !guide_recovery_this_round { return msg.to_core(); }
                        let mut clean = msg.clone();
                        if let Some(calls) = clean.tool_calls.as_mut() {
                            for call in calls {
                                if crate::tools::resolve_tool_name(&call.name) == "skill" { call.result = None; }
                            }
                        }
                        if clean.role == "tool" && clean.tool_call_name.as_deref() == Some("skill") {
                            clean.content = "Workflow guide already consulted; no new task evidence.".into();
                        }
                        clean.to_core()
                    }).collect::<Vec<_>>()
                };

                // Build context for subsequent rounds - tell LLM what happened before
                let recently_executed: Vec<&str> = recently_executed_tools.iter().map(|s| s.as_str()).collect();
                drop(state_guard);
                if let Some(note) = pending_budget_note {
                    yield AgentEvent::system_note(note);
                }

                // Narration-nudge bookkeeping is separate from the tool-
                // array `[` hold-back (redirects must not pollute
                // DegenerateRestore / NarrationNudgeOutcome).
                round_is_nudge = narration_nudge_pending.is_some();
                round_forces_tool_array_guard = round_is_nudge
                    || agent_conclusion_redirect_pending.is_some()
                    || device_onboarding_redirect_pending.is_some();
                let forced_continues_used = foreshadow_continues
                    + narration_nudges
                    + device_onboarding_redirects
                    + usize::from(agent_conclusion_redirect_sent);
                let mut is_generic_tool_followup = false;
                let context_msg = if guide_recovery_this_round {
                    super::guard::guide_recovery_directive().to_string()
                } else if let Some(trunc_retry) = truncation_retry_pending.take() {
                    trunc_retry
                } else if let Some(nudge) = narration_nudge_pending.take() {
                    // Narration-collapse retry: a pointed nudge replaces the
                    // generic round prompt so the model can't pattern-match
                    // its way around it.
                    nudge
                } else if let Some(directive) = promise_directive_pending.take() {
                    // Stated-intent mismatch: same principle — a pointed
                    // directive replaces the generic round prompt.
                    directive
                } else if let Some(redirect) = agent_conclusion_redirect_pending.take() {
                    // Status-question → latest-execution redirect.
                    redirect
                } else if let Some(redirect) = device_onboarding_redirect_pending.take() {
                    redirect
                } else if recently_executed.is_empty() {
                    if session_prefers_chinese {
                        format!(
                            "第 {} 轮处理：请使用中文思考并回复。如需调用多个工具，请在一次 JSON 数组中批量调用；若无需更多工具，请直接给出最终回答。",
                            tool_iteration_count + 1
                        )
                    } else {
                        format!(
                            "Round {} of processing. Call ALL needed tools in ONE batch using JSON array format. Give the final response if no more tools needed.",
                            tool_iteration_count + 1
                        )
                    }
                } else {
                    let executed_summary = if recently_executed_commands.is_empty() {
                        recently_executed.iter()
                            .map(|s| format!("- {}", s))
                            .collect::<Vec<_>>()
                            .join("\n")
                    } else {
                        recently_executed_commands.iter()
                            .map(|s| format!("- {}", s))
                            .collect::<Vec<_>>()
                            .join("\n")
                    };

                    // === "LIST-ONLY DEAD END" DETECTION ===
                    // If the user asked for an action (create/delete/control/enable/etc)
                    // but all executed tools were read-only (list/get/latest/history),
                    // inject a FORCED continuation prompt to push the LLM to complete the task.
                    // At most once per turn (see list_only_dead_end_injected).
                    let commands_ref: Vec<&str> = recently_executed_commands.iter().map(|s| s.as_str()).collect();

                    // Streak bookkeeping always runs — redirects must not
                    // skip consecutive_read_only_rounds / failure_guard.
                    let cmds: Vec<&str> =
                        recently_executed_commands.iter().map(|s| s.as_str()).collect();
                    let round_was_read_only =
                        all_tools_were_read_only(&cmds, &all_round_tool_results);
                    if list_only_dead_end_injected {
                        if round_was_read_only {
                            post_dead_end_read_only_rounds += 1;
                        } else {
                            post_dead_end_read_only_rounds = 0;
                        }
                    } else if round_was_read_only {
                        consecutive_read_only_rounds += 1;
                    } else {
                        consecutive_read_only_rounds = 0;
                    }
                    let goal_fact_block = {
                        let state_guard = internal_state.read().await;
                        state_guard
                            .task_state
                            .build_summary_goal_status_fact_block(
                                current_turn_id,
                                has_unrecovered_tool_failure,
                            )
                    };
                    let failure_guard = match goal_fact_block {
                        Some(block) => format!("\n\n{block}"),
                        None => String::new(),
                    };
                    let action_exit_guard = match skill_action_exit_hint_pending.take() {
                        Some(hint) => format!("\n\n{}", hint),
                        None => String::new(),
                    };
                    let vision_available = llm_interface
                        .is_vision_tool_exposed(
                            has_user_images,
                            tool_graph_bb.has_entity(crate::tool_graph::EntityKind::ImageUrl),
                        )
                        .await;

                    // Agent status → latest-execution redirect (default
                    // policy; independent of behavioral_guards). Prefer
                    // this over generic continuation when applicable.
                    let conclusion_redirect_msg = if guards_disabled
                        || agent_conclusion_redirect_sent
                        || forced_continues_used >= FORCED_CONTINUE_MAX
                    {
                        None
                    } else {
                        build_agent_conclusion_redirect_with_results(
                            &user_message,
                            &commands_ref,
                            &all_round_tool_results,
                        )
                    };

                    let tg_onboarding_suppressed = crate::tool_graph::is_enabled()
                        && (tool_graph_bb.completed_nodes.contains("device:drafts:list")
                            || tool_graph_bb.ambiguous_write_turn);
                    let onboarding_redirect_msg = if guards_disabled
                        || tg_onboarding_suppressed
                        || device_onboarding_redirects >= DEVICE_ONBOARDING_REDIRECT_MAX
                        || forced_continues_used >= FORCED_CONTINUE_MAX
                    {
                        None
                    } else {
                        build_device_onboarding_redirect(&user_message, &commands_ref)
                    };

                    let dead_end_msg = if guards_disabled
                        || !behavioral_guards
                        || list_only_dead_end_injected
                    {
                        None
                    } else {
                        build_list_only_dead_end_prompt(
                            &user_message,
                            &commands_ref,
                            &all_round_tool_results,
                            consecutive_read_only_rounds,
                        )
                    };

                    if let Some(redirect) = conclusion_redirect_msg {
                        agent_conclusion_redirect_sent = true;
                        // Mid-turn redirect is decided after the round
                        // flags above — enable the `[` buffer for this
                        // round so the forced tool-call array is held.
                        round_forces_tool_array_guard = true;
                        guard_ledger.record(
                            super::guard::GuardKind::AgentConclusionRedirect,
                            super::guard::GuardOutcome::Fired,
                            tool_iteration_count + 1,
                            "status_without_conclusion",
                        );
                        tracing::info!(
                            round = tool_iteration_count + 1,
                            "Agent status question without conclusion read — mid-turn redirect"
                        );
                        format!("{redirect}{failure_guard}{action_exit_guard}")
                    } else if let Some(redirect) = onboarding_redirect_msg {
                        device_onboarding_redirects += 1;
                        round_forces_tool_array_guard = true;
                        guard_ledger.record(
                            super::guard::GuardKind::DeviceOnboardingRedirect,
                            super::guard::GuardOutcome::Fired,
                            tool_iteration_count + 1,
                            "onboarding_without_create",
                        );
                        tracing::info!(
                            round = tool_iteration_count + 1,
                            n = device_onboarding_redirects,
                            "Guided device onboarding without create — mid-turn redirect"
                        );
                        format!("{redirect}{failure_guard}{action_exit_guard}")
                    } else if let Some(dead_end_msg) = dead_end_msg {
                        list_only_dead_end_injected = true;
                        guard_ledger.record(
                            super::guard::GuardKind::ListOnlyCoercion,
                            super::guard::GuardOutcome::Fired,
                            tool_iteration_count + 1,
                            "only_read_only_commands",
                        );
                        dead_end_msg
                    } else if behavioral_guards
                        && !guards_disabled
                        && post_dead_end_read_only_rounds >= 2
                        && !explore_recovery_nudged
                    {
                        explore_recovery_nudged = true;
                        guard_ledger.record(
                            super::guard::GuardKind::ExploreRecovery,
                            super::guard::GuardOutcome::Fired,
                            tool_iteration_count + 1,
                            "read_only_streak",
                        );
                        tracing::warn!(
                            "Read-only explore loop after dead-end continuation \
                             ({} consecutive rounds) — injecting act-now directive",
                            post_dead_end_read_only_rounds
                        );
                        "You have now listed the relevant CLI surface more than once but the user's action is still not performed. Do NOT call any more list/help/query tools. Either execute the actual action command now with the concrete arguments, or — only if a required value is genuinely missing — ask the user for exactly that value and end your turn.".to_string()
                    } else {
                        is_generic_tool_followup = action_exit_guard.is_empty();
                        let tg_frontier_hint = if crate::tool_graph::is_enabled() {
                            crate::tool_graph::build_frontier_hint_for_turn(
                                &user_message,
                                &mut tool_graph_bb,
                                tg_prior_tools,
                                vision_available,
                            )
                            .map(|h| format!("\n\n{h}"))
                            .unwrap_or_default()
                        } else {
                            String::new()
                        };
                        if session_prefers_chinese {
                            format!(
                                "第 {} 轮处理（请保持与用户一致的中文回复；仅依据上方已有工具结果作答，若结果不足或搜索不可用请如实说明，切勿编造或重复无效搜索）。\n\n\
                                已执行的工具（结果见上方上下文）：\n{}\n\n\
                                请先判断：是否还需要更多工具，或已可直接回答？\n\
                                - 若上方工具结果已包含所需信息 → 立即给出最终中文回复，不要再重复调用工具。\n\
                                - 若缺少只有用户能提供的信息 → 在最终回复中简洁向用户确认一次，不要猜测或反复搜索。\n\
                                - 若原始目标尚未端到端完成（预期数据未返回或资源尚未可读）→ 立即执行下一步工具调用，仅列计划不算完成。\n\
                                - 若需要调用其他工具 → 在一次 JSON 数组中批量调用：[{{\"name\":\"tool\",\"arguments\":{{...}}}}]{}{}{}",
                                tool_iteration_count + 1,
                                executed_summary,
                                failure_guard,
                                action_exit_guard,
                                tg_frontier_hint
                            )
                        } else {
                            format!(
                                "Round {} of processing.\n\n\
                                Previously executed tools (results are in context above):\n{}\n\n\
                                STOP AND THINK: Do you need MORE tools, or can you answer from the results above?\n\
                                - If tools above already returned the data you need → give the final response NOW. Do NOT call them again.\n\
                                - If information that ONLY the user can provide is missing → ask ONE concise clarifying question in your final answer; do not guess and do not keep calling tools to search for it.\n\
                                - If the original goal is NOT yet verified end-to-end (expected data not returned, created resource not yet readable) → continue with the next tool call now — a plan alone is not a completed task.\n\
                                - If you need different tools → call them in ONE batch using JSON array: [{{\"name\":\"tool\",\"arguments\":{{...}}}}]\n\
                                - Repeat a read-only call only when fresh state is needed to verify progress; otherwise use the results already in context.{}{}{}",
                                tool_iteration_count + 1,
                                executed_summary,
                                failure_guard,
                                action_exit_guard,
                                tg_frontier_hint
                            )
                        }
                    }
                };

                tracing::debug!("Multi-round context: {}", context_msg);

                // Disable thinking for post-tool-execution rounds to preserve generation
                // budget for content output. Small thinking models (qwen3.5:2b) often
                // consume all num_predict tokens on thinking, leaving content=0.
                // Skip on RKNN3 append-only endpoints where flipping `enable_thinking`
                // alters `default_system` at token 3 and breaks KV tail reuse
                // (`neomind-rkllm-server` already bounds thinking via `--reasoning-budget`).
                let thinking_override = {
                    let current_thinking = llm_interface.get_thinking_enabled().await;
                    if current_thinking == Some(true)
                        && !llm_interface.is_rknn3_append_only().await
                    {
                        tracing::info!(
                            round = tool_iteration_count + 1,
                            "Disabling thinking for post-tool round to preserve content budget"
                        );
                        Some(false)
                    } else {
                        None
                    }
                };

                let round_tool_choice = forced_tool_choice_pending.take();
                let round_stream_result = if crate::tool_graph::is_enabled()
                    && intent_tier == crate::tool_graph::IntentTier::T0PureAdvisory
                {
                    llm_interface
                        .chat_stream_without_tools(&context_msg, &history_for_llm)
                        .await
                } else if guide_recovery_this_round {
                    // Result persistence may have reattached the last guide.
                    // Clear it immediately before constructing this request.
                    llm_interface.clear_skill_context().await;
                    llm_interface.chat_stream_tool_followup_without_guides(
                        &user_message, &context_msg, &history_for_llm, thinking_override,
                    ).await
                } else {
                    llm_interface.chat_stream_tool_followup_with_choice_and_mode(
                        &user_message,
                        &context_msg,
                        &history_for_llm,
                        thinking_override,
                        round_tool_choice,
                        is_generic_tool_followup,
                    ).await
                };

                let round_stream = match round_stream_result {
                    Ok(s) => s,
                    Err(e) => {
                        tracing::error!("Round {} LLM call failed: {}", tool_iteration_count + 1, e);

                        // P1-c-4: Route backend failure through TurnPolicy + structured
                        // `any_failed_tool_call` (never string-scan `error`/`failed`/`invalid`
                        // on device field names).
                        if matches!(
                            super::turn_policy::decide_backend_error(!all_round_tool_results.is_empty()),
                            super::turn_policy::NextAction::FinalizeWithSummary {
                                reason: super::turn_policy::FinalizeReason::BackendUnavailable
                            }
                        ) {
                            let has_errors = has_unrecovered_tool_failure;

                            let fallback_base = if has_errors {
                                "The tool calls above encountered errors and the LLM failed to generate a follow-up response. \
                                Summarize what was attempted and explain the errors to the user in plain language. \
                                Suggest what the user can do next. Do NOT output any tool calls."
                            } else {
                                "The tool calls above completed but the LLM failed to generate a follow-up response. \
                                Summarize the results for the user. Do NOT output any tool calls."
                            };
                            let fallback_fact_block = {
                                let state_guard = internal_state.read().await;
                                state_guard
                                    .task_state
                                    .build_summary_goal_status_fact_block(
                                        current_turn_id,
                                        has_errors,
                                    )
                            };
                            let fallback_prompt = match fallback_fact_block {
                                Some(block) => format!("{fallback_base}\n\n{block}"),
                                None => fallback_base.to_string(),
                            };

                            let summary_history: Vec<neomind_core::Message> = {
                                let mut state_guard = internal_state.write().await;
                                let (compacted, _) = turn_context.build_for_llm_with_masking(&mut state_guard, effective_max, &llm_interface);
                                compacted.iter().map(|msg| msg.to_core()).collect()
                            };

                            let summary_result = llm_interface.chat_stream_summary_for_task(
                                &user_message,
                                &fallback_prompt,
                                &summary_history,
                            ).await;

                            match summary_result {
                                Ok(s) => {
                                    let mut summary_buf = String::new();
                                    let mut check_bytes = 0usize;
                                    let mut aborted = false;
                                    let mut pin = Box::pin(s);
                                    while let Some(chunk) =
                                        next_chunk_or_timeout(&mut pin, safeguards.max_stream_duration).await
                                    {
                                        match chunk {
                                            Ok((text, is_thinking)) => {
                                                if !is_thinking {
                                                    summary_buf.push_str(&text);
                                                    yield AgentEvent::content(text);
                                                    if summary_buf.len() >= 256
                                                        && summary_buf.len().saturating_sub(check_bytes) >= 96
                                                    {
                                                        check_bytes = summary_buf.len();
                                                        if neomind_llm_loop::narration_guard::is_repetitive_output_loop(&summary_buf) {
                                                            tracing::warn!("Mid-stream repetitive loop detected in backend-error fallback summary — aborting early");
                                                            aborted = true;
                                                            break;
                                                        }
                                                    }
                                                }
                                            }
                                            Err(_) => break,
                                        }
                                    }
                                    let cleaned_raw = remove_tool_calls_from_response(&summary_buf);
                                    let cleaned = if aborted {
                                        neomind_llm_loop::narration_guard::trim_repetitive_loop_tail_aborted(&cleaned_raw)
                                    } else {
                                        neomind_llm_loop::narration_guard::trim_repetitive_loop_tail(&cleaned_raw)
                                    };
                                    if aborted || cleaned != cleaned_raw.trim() {
                                        yield AgentEvent::TransientIntermediateEnd;
                                        if !cleaned.trim().is_empty() {
                                            yield AgentEvent::content(cleaned.clone());
                                        }
                                    }
                                    if !cleaned.trim().is_empty() {
                                        let mut state = internal_state.write().await;
                                        state.register_response(&cleaned);
                                        state.push_message(AgentMessage::assistant(&cleaned));
                                    }
                                }
                                Err(se) => {
                                    tracing::error!("Fallback summary also failed: {}", se);
                                    stream_aborted_on_error = true;
                                    yield AgentEvent::error(format!("Processing failed: {}", e));
                                }
                            }
                        } else {
                            stream_aborted_on_error = true;
                            yield AgentEvent::error(format!("Processing failed: {}", e));
                        }
                        break 'multi_round_loop;
                    }
                };

                stream = Box::pin(round_stream);
                buffer = String::new();
                yielded_up_to = 0;
                last_loop_check_bytes = 0;
                stream_loop_aborted = false;
                tool_calls.clear();
                content_before_tools = String::new();
                // Per-round stream state: the thinking-stall clock (and
                // the progress stage hints) must measure THIS round's
                // stream. The old cross-round accumulation made the 300s
                // warning fire 300s after the TURN's first thinking
                // chunk (live 2026-10-27: warned at R5+133s while that
                // stream itself was only 2m13s old), and the hard abort
                // below inherits the same per-round semantics.
                thinking_start_time = None;
                thinking_timeout_warned = false;
                thinking_content.clear();
                has_thinking = false;
                has_content = false;
                // Reset repetition tracking for the new round to prevent
                // carry-over from previous rounds causing false positives
                recent_chunks.clear();
            }

            // === PHASE 1: Stream initial response (thinking + content + tool calls) ===
            // Bounded `next()`: a zero-chunk stall (upstream LLM never yields)
            // force-breaks the round instead of hanging forever. The wait
            // is ALSO cancel-aware: on local backends the first-chunk wait
            // (slot queueing + prefill) can run a minute, and a user
            // cancel during it must not sit unprocessed until the first
            // token arrives (live 2026-10-19: 55s cancel latency, the
            // zombie request blocking the backend's only slot while every
            // retry queued behind it).
            loop {
                let result = match next_chunk_or_timeout_or_interrupt(
                    &mut stream,
                    safeguards.max_stream_duration,
                    safeguards.interrupt_signal.as_ref(),
                )
                .await
                {
                    StreamWait::Chunk(Some(item)) => item,
                    // Stream ended (or stalled past max duration) —
                    // fall through to tool-call processing below.
                    StreamWait::Chunk(None) => break,
                    StreamWait::Interrupted => {
                        tracing::info!("Stream interrupted by user");
                        {
                            let mut state = internal_state.write().await;
                            state.task_state.abandon_owned_operations_on_interrupt(
                                &stream_owner,
                                "user interrupt during stream wait",
                            );
                        }
                        yield AgentEvent::content("\n\n[Interrupted]");
                        let end_ev = {
                            let mut state = internal_state.write().await;
                            let reason =
                                crate::agent::task_continuity::StreamEndReason::Interrupted;
                            let goal = state.task_state.system_goal_status();
                            state.stamp_final_goal_on_last_assistant(goal, reason);
                            AgentEvent::final_end(&state.task_state, reason, None)
                        };
                        yield end_ev;
                        return;
                    }
                };
                if first_chunk_at.is_none() {
                    first_chunk_at = Some(Instant::now());
                }
                let elapsed = stream_start.elapsed();

                // Check timeout with early warning at 80% of max duration
                let timeout_threshold = safeguards.max_stream_duration;
                let warning_threshold = timeout_threshold.mul_f32(0.8);

                if elapsed > timeout_threshold {
                    tracing::warn!("Stream timeout ({:?} elapsed, max: {:?}), forcing completion", elapsed, timeout_threshold);
                    // Don't break here - let tool calls be processed
                    // Just log the timeout and continue to check for tool calls
                    if tool_calls_detected {
                        tracing::debug!("Timeout with tool calls detected, proceeding to execution");
                        break;
                    } else {
                        yield AgentEvent::error(format!("Request timeout ({:.1}s elapsed), completing processing...", elapsed.as_secs_f64()));
                        break;
                    }
                } else if elapsed > warning_threshold && !timeout_warned {
                    tracing::warn!("Stream approaching timeout ({:.1}s elapsed, max: {:.1}s)", elapsed.as_secs_f64(), timeout_threshold.as_secs_f64());
                    yield AgentEvent::warning(format!("Response is taking longer ({:.1}s elapsed), please wait...", elapsed.as_secs_f64()));
                    timeout_warned = true;
                }

                // Special warning for extended thinking with no content.
                // Timed from the FIRST CHUNK, not stream start: the
                // queue+prefill wait before it is backend latency, not
                // the model thinking (live 2026-10-19: this fired during
                // a 42s slot-queue wait with zero tokens generated).
                let generating_elapsed =
                    first_chunk_at.map(|t| t.elapsed()).unwrap_or_default();
                if has_thinking && !has_content
                    && generating_elapsed > Duration::from_secs(60)
                    && !long_thinking_warned
                {
                    tracing::warn!("Extended thinking detected ({:.1}s) with no content yet", generating_elapsed.as_secs_f64());
                    yield AgentEvent::warning("The model is performing deep thinking, this may take longer...".to_string());
                    long_thinking_warned = true;
                }

                // Check for interrupt signal
                // We clone the value to avoid holding the guard across await
                let is_interrupted = safeguards.interrupt_signal.as_ref().map(|rx| *rx.borrow()).unwrap_or(false);
                if is_interrupted {
                    tracing::info!("Stream interrupted by user");
                    {
                        let mut state = internal_state.write().await;
                        state.task_state.abandon_owned_operations_on_interrupt(
                            &stream_owner,
                            "user interrupt",
                        );
                    }
                    yield AgentEvent::content("\n\n[Interrupted]");
                    let end_ev = {
                        let mut state = internal_state.write().await;
                        let reason =
                            crate::agent::task_continuity::StreamEndReason::Interrupted;
                        let goal = state.task_state.system_goal_status();
                        state.stamp_final_goal_on_last_assistant(goal, reason);
                        AgentEvent::final_end(&state.task_state, reason, None)
                    };
                    yield end_ev;
                    return;
                }

                // === KEEPALIVE: Send heartbeat if no events for too long ===
                if last_event_time.elapsed() > safeguards.heartbeat_interval {
                    yield AgentEvent::heartbeat();
                    last_event_time = Instant::now();
                }

                // === PROGRESS: Send progress update during long operations ===
                if last_progress_time.elapsed() > safeguards.progress_interval {
                    let stage_name = if has_thinking && !has_content {
                        "thinking"
                    } else if tool_calls_detected {
                        "executing"
                    } else {
                        "generating"
                    };
                    let elapsed_ms = elapsed.as_millis() as u64;
                    yield AgentEvent::progress(
                        format!("{}...", match stage_name {
                            "thinking" => "Thinking",
                            "executing" => "Executing tools",
                            _ => "Generating response",
                        }),
                        stage_name,
                        elapsed_ms
                    );
                    last_progress_time = Instant::now();
                }

                match result {
                    Ok((text, is_thinking)) => {
                        if text.is_empty() {
                            continue;
                        }

                        // === SAFEGUARD: Repetition detection ===
                        recent_chunks.push(text.clone());
                        if recent_chunks.len() > RECENT_CHUNK_WINDOW {
                            recent_chunks.remove(0);
                        }

                        // NOTE: Per-chunk repetition detection removed — it caused false positives
                        // when the LLM legitimately discusses multiple devices/sensors and words
                        // like "温度", "传感器" appear many times in a normal analysis report.

                        if is_thinking {
                            // Track thinking start time
                            if thinking_start_time.is_none() {
                                thinking_start_time = Some(Instant::now());
                            }

                            // Check for thinking timeout
                            if let Some(start) = thinking_start_time {
                                let thinking_elapsed = start.elapsed();
                                if thinking_elapsed > Duration::from_secs(THINKING_TIMEOUT_SECS) && !thinking_timeout_warned {
                                    tracing::warn!(
                                        "Thinking timeout detected ({:.1}s elapsed). Model may be stuck in thinking loop.",
                                        thinking_elapsed.as_secs_f64()
                                    );
                                    yield AgentEvent::warning(
                                        "The model is taking longer than expected to think. This may indicate a complex query or the model getting stuck. Please wait...".to_string()
                                    );
                                    thinking_timeout_warned = true;
                                }

                                // Hard abort: a pure-thinking stall in THIS
                                // stream (see THINKING_STALL_ABORT_SECS).
                                // The gate excludes any stream that has
                                // produced content or a tool call — only a
                                // wedged think-loop reaches this. Breaks the
                                // chunk-consume loop; the empty buffer then
                                // flows into the empty-content no-thinking
                                // retry below, so the turn still answers.
                                if !has_content
                                    && !tool_calls_detected
                                    && (thinking_elapsed
                                        > Duration::from_secs(THINKING_STALL_ABORT_SECS)
                                        || thinking_content.chars().count()
                                            > THINKING_STALL_ABORT_CHARS)
                                {
                                    tracing::warn!(
                                        elapsed_secs = thinking_elapsed.as_secs(),
                                        thinking_chars =
                                            thinking_content.chars().count(),
                                        "Thinking-only stall: aborting the stream, falling through to the no-thinking retry"
                                    );
                                    yield AgentEvent::warning(
                                        "The model is stuck in a thinking loop — cutting it off and retrying without thinking. / 模型陷入思考循环，正在切断并以禁用思考的方式重试。".to_string()
                                    );
                                    break;
                                }
                            }

                            // No thinking limit - let the model think as much as needed
                            // First, add the new text to thinking content
                            thinking_content.push_str(&text);
                            has_thinking = true;

                            // === IMPORTANT: Check for tool calls BEFORE yielding thinking event ===
                            // Some models (like qwen3-vl:2b) output tool calls within thinking field
                            // We need to detect and extract them BEFORE sending to frontend
                            let mut text_to_yield = text.clone();
                            let thinking_with_new = thinking_content.as_str();
                            let mut had_tool_calls = false;

                            // Check for XML tool calls in thinking: <tool_calls>...</tool_calls>
                            if let Some(tool_start) = thinking_with_new.find("<tool_calls>") {
                                if let Some(rel_end) = thinking_with_new[tool_start..].find("</tool_calls>") {
                                    let tool_end = tool_start + rel_end;
                                    let tool_content = thinking_with_new[tool_start..tool_end + 13].to_string();

                                    // Parse the tool calls from thinking
                                    if let Ok((_, calls)) = parse_tool_calls(&tool_content) {
                                        if !calls.is_empty() {
                                            tool_calls_detected = true;
                                            tool_calls.extend(calls);
                                            had_tool_calls = true;
                                            // Remove tool calls from thinking content
                                            thinking_content = format!("{}{}", &thinking_with_new[..tool_start], &thinking_with_new[tool_end + 13..]);
                                            // Don't yield tool call XML as thinking content
                                            text_to_yield = String::new();
                                            tracing::debug!("Extracted {} tool calls from thinking content", tool_calls.len());
                                        }
                                    }
                                }
                            }
                            // Also check for JSON tool calls in thinking
                            else if let Some((json_start, tool_json, remaining)) = detect_json_tool_calls(thinking_with_new) {
                                if let Ok((_, calls)) = parse_tool_calls(&tool_json) {
                                    if !calls.is_empty() {
                                        tool_calls_detected = true;
                                        tool_calls.extend(calls);
                                        had_tool_calls = true;
                                        // Remove tool calls from thinking content
                                        thinking_content = format!("{}{}", &thinking_with_new[..json_start], remaining);
                                        // Don't yield tool call JSON as thinking content
                                        text_to_yield = String::new();
                                        tracing::debug!("Extracted {} JSON tool calls from thinking content", tool_calls.len());
                                    }
                                }
                            }

                            // Only yield non-empty thinking content (without tool calls)
                            if !text_to_yield.is_empty() {
                                yield AgentEvent::thinking(text_to_yield);
                            } else if had_tool_calls {
                                // If we had tool calls but no other thinking content, yield empty thinking
                                // to ensure the frontend knows thinking phase is happening
                                yield AgentEvent::thinking(String::new());
                            }
                            last_event_time = Instant::now();
                            continue;
                        }

                        // content: need to check for tool calls
                        has_content = true;
                        last_event_time = Instant::now();

                        if safeguards.max_content_length != usize::MAX
                            && content_before_tools.len() + buffer.len() + text.len() > safeguards.max_content_length
                        {
                            tracing::warn!("Content exceeded max length ({}), stopping stream", safeguards.max_content_length);
                            yield AgentEvent::error("Response too long - content limit reached".to_string());
                            break;
                        }

                        // Add text to buffer
                        buffer.push_str(&text);

                        // Check for tool calls in buffer (support both XML and JSON formats)
                        // Try JSON format first: [{"name": "tool", "arguments": {...}}]
                        let json_tool_check = detect_json_tool_calls(&buffer);
                        if let Some((json_start, tool_json, _remaining)) = json_tool_check {
                            // Found JSON tool calls - only yield content NOT already yielded
                            if json_start > yielded_up_to {
                                let new_content = &buffer[yielded_up_to..json_start];
                                if !new_content.is_empty() {
                                    content_before_tools.push_str(new_content);
                                    yield AgentEvent::content(new_content);
                                }
                            }
                            // Still track ALL content before tools for memory saving
                            let before_tool = &buffer[..json_start];
                            if before_tool.len() > content_before_tools.len() {
                                content_before_tools = before_tool.to_string();
                            }

                            // Parse the JSON tool calls
                            if let Ok((_, calls)) = parse_tool_calls(&tool_json) {
                                if !calls.is_empty() {
                                    tool_calls_detected = true;
                                    tool_calls.extend(calls);
                                }
                            }

                            // Discard remaining content after embedded tool calls.
                            // Models often fabricate tool results after outputting JSON tool calls
                            // in text — these hallucinated results should not be shown to the user.
                            // The real results will come from actual tool execution.
                            buffer.clear();
                            yielded_up_to = 0;
                        } else {
                            // No JSON tool calls detected - check for XML format
                            if let Some(tool_start) = buffer.find("<tool_calls>") {
                                // Only yield content NOT already yielded
                                if tool_start > yielded_up_to {
                                    let new_content = &buffer[yielded_up_to..tool_start];
                                    if !new_content.is_empty() {
                                        content_before_tools.push_str(new_content);
                                        yield AgentEvent::content(new_content);
                                    }
                                }
                                let before_tool = &buffer[..tool_start];
                                if before_tool.len() > content_before_tools.len() {
                                    content_before_tools = before_tool.to_string();
                                }

                                if let Some(rel_end) = buffer[tool_start..].find("</tool_calls>") {
                                    let tool_end = tool_start + rel_end;
                                    let tool_content = buffer[tool_start..tool_end + 13].to_string();
                                    // Discard remaining content after XML tool calls (same reason as JSON)
                                    buffer.clear();
                                    yielded_up_to = 0;

                                    if let Ok((_, calls)) = parse_tool_calls(&tool_content) {
                                        if !calls.is_empty() {
                                            tool_calls_detected = true;
                                            tool_calls.extend(calls);
                                        }
                                    }
                                }
                            } else {
                                // Check if buffer might contain the START of a JSON tool call.
                                // Hold back suspicious content to prevent partial JSON
                                // from being yielded before the full JSON is detected.
                                let might_be_json_start = buffer.ends_with("[{")
                                    || buffer.ends_with("{\"")
                                    || buffer.ends_with("\"name\"")
                                    || buffer.ends_with("```")
                                    || buffer.ends_with("```json")
                                    || (buffer.contains("[{\"name") && !buffer.contains("]}"))
                                    || (buffer.contains("{\"name\"") && !buffer.contains("}]}"))
                                    // Nudge/redirect round: the model was ordered to
                                    // answer with a JSON array — a leading `[` is
                                    // suspicious even before anything else arrives.
                                    || (round_forces_tool_array_guard
                                        && buffer.trim_start().starts_with('['));

                                if might_be_json_start {
                                    // Don't yield yet — wait for more chunks to determine
                                    // if this is a tool call JSON or normal text.
                                    // Find the earliest suspicious position
                                    let suspicious_pos = {
                                        let mut pos = buffer.len();
                                        if let Some(p) = buffer.rfind("[{") { pos = pos.min(p); }
                                        if let Some(p) = buffer.rfind("{\"") { pos = pos.min(p); }
                                        if let Some(p) = buffer.rfind("```") { pos = pos.min(p); }
                                        if round_forces_tool_array_guard
                                            && buffer.trim_start().starts_with('[')
                                        {
                                            if let Some(p) = buffer.find('[') { pos = pos.min(p); }
                                        }
                                        pos
                                    };
                                    if suspicious_pos > yielded_up_to {
                                        let safe_content = &buffer[yielded_up_to..suspicious_pos];
                                        if !safe_content.is_empty() {
                                            content_before_tools.push_str(safe_content);
                                            yield AgentEvent::content(safe_content);
                                        }
                                        yielded_up_to = suspicious_pos;
                                    }
                                } else if !text.is_empty() {
                                    // Safe to yield — no JSON pattern detected
                                    yield AgentEvent::content(text.clone());
                                    yielded_up_to = buffer.len();
                                }
                                if !tool_calls_detected
                                    && !text.is_empty()
                                    && buffer.len() >= 256
                                    && buffer.len().saturating_sub(last_loop_check_bytes) >= 96
                                {
                                    last_loop_check_bytes = buffer.len();
                                    if neomind_llm_loop::narration_guard::is_repetitive_output_loop(&buffer) {
                                        tracing::warn!(
                                            round = tool_iteration_count + 1,
                                            bytes = buffer.len(),
                                            chars = buffer.chars().count(),
                                            "Mid-stream repetitive prose loop detected — aborting stream early"
                                        );
                                        stream_loop_aborted = true;
                                        // Drop the active HTTP response stream immediately so single-slot
                                        // backends (RK1828 NPU / llama-server) cancel decoding before any
                                        // follow-up foreshadow_continue or summary call opens a new request.
                                        stream = Box::pin(futures::stream::empty());
                                        break;
                                    }
                                }
                            }
                        }
                    }
                    Err(e) => {
                        tracing::error!("Stream error: {}", e);
                        stream_aborted_on_error = true;
                        yield AgentEvent::error(format!("Stream error: {}", e));
                        // Drop any superseded transient bare-promise narration so a stream
                        // failure never leaves discarded narration or duplicate assistant messages.
                        {
                            let mut state = internal_state.write().await;
                            if let Some(prev) = transient_guard_assistant.take() {
                                state.pop_trailing_transient_assistant(&prev);
                            }
                        }
                        // Save partial response on error to maintain conversation context
                        // This prevents the next message from having incomplete context
                        if !buffer.is_empty() || !content_before_tools.is_empty() || !thinking_content.is_empty() {
                            let partial_content = if content_before_tools.is_empty() {
                                buffer.clone()
                            } else {
                                content_before_tools.clone()
                            };
                            // Don't persist incomplete tool-call JSON — it would poison the
                            // next turn's context (the LLM sees its own malformed JSON as a
                            // prior assistant message). Only save when it looks like real
                            // content, i.e. not a truncated {/[ fragment with tool markers.
                            let looks_incomplete_tool_json = {
                                let t = partial_content.trim();
                                (t.starts_with('{') || t.starts_with('['))
                                    && (t.contains("\"name\"")
                                        || t.contains("\"arguments\"")
                                        || t.contains("\"tool\""))
                                    && !(t.ends_with('}') || t.ends_with(']'))
                            };
                            if looks_incomplete_tool_json {
                                tracing::warn!(
                                    "Stream error with incomplete tool-call JSON in buffer ({} chars) \
                                     — not persisting to avoid context poisoning",
                                    partial_content.len()
                                );
                            } else {
                                let sanitized_partial =
                                    neomind_llm_loop::narration_guard::trim_repetitive_loop_tail(
                                        &remove_tool_calls_from_response(&partial_content),
                                    );
                                if !sanitized_partial.trim().is_empty() || !thinking_content.is_empty() {
                                    let partial_msg = if !thinking_content.is_empty() {
                                        let cleaned_thinking = cleanup_thinking_content(&thinking_content);
                                        AgentMessage::assistant_with_thinking(&sanitized_partial, &cleaned_thinking)
                                            .with_raw_thinking(&thinking_content)
                                    } else {
                                        AgentMessage::assistant(&sanitized_partial)
                                    };
                                    internal_state.write().await.push_message(partial_msg);
                                    tracing::debug!(
                                        "Saved partial response on error: {} chars content, {} chars thinking",
                                        sanitized_partial.len(),
                                        thinking_content.len()
                                    );
                                }
                            }
                        }
                        break 'multi_round_loop;
                    }
                }
            }

            if let Some(prompt_tokens) = llm_interface.peek_last_prompt_tokens().await {
                // Invalid (0/MAX) meters stay on last_prompt_tokens for End,
                // but must not paint the context ring as a real bill.
                if neomind_core::plausible_prompt_token_meter(prompt_tokens) {
                    // S3-3: fold measured prompt_eval into EWMA, then emit a
                    // calibrated breakdown that never exceeds measured total.
                    llm_interface
                        .observe_prompt_calibration(prompt_tokens)
                        .await;
                    let (system_prompt_tokens, tool_tokens) = llm_interface
                        .calibrated_context_breakdown(prompt_tokens, has_user_images)
                        .await;
                    yield AgentEvent::ContextUsage {
                        prompt_tokens,
                        system_prompt_tokens,
                        tool_tokens,
                        max_context_tokens: llm_interface.max_context_length().await,
                    };
                }
            }

            let structured_stream_calls = llm_interface.take_last_stream_tool_calls().await;
            if !structured_stream_calls.is_empty() {
                tool_calls_detected = true;
                for tc in structured_stream_calls {
                    if !tool_calls.iter().any(|existing| {
                        existing.id == tc.id
                            && existing.name == tc.name
                            && existing.arguments == tc.arguments
                    }) {
                        tool_calls.push(tc);
                    }
                }
                if !buffer.is_empty() && yielded_up_to < buffer.len() {
                    let remaining = buffer[yielded_up_to..].to_string();
                    yielded_up_to = buffer.len();
                    if !remaining.trim().is_empty() {
                        content_before_tools.push_str(&remaining);
                        yield AgentEvent::content(remaining);
                    }
                } else if content_before_tools.is_empty() && !buffer.is_empty() {
                    content_before_tools = buffer.clone();
                }
            }

            let saw_finish_length = matches!(
                llm_interface.take_last_finish_reason().await,
                Some(neomind_core::llm::backend::FinishReason::Length)
            );
            let trunc_budget = super::turn_policy::TurnBudget {
                iteration: tool_iteration_count,
                max_iterations: MAX_TOOL_ITERATIONS,
                wall_clock_exhausted: turn_started_at.elapsed() >= turn_wall_clock_budget,
                truncation_retries,
                max_truncation_retries: 1,
                narration_nudges,
                max_narration_nudges: NARRATION_NUDGE_MAX,
                foreshadow_continues,
                max_foreshadow_continues: FORESHADOW_CONTINUE_MAX,
                consecutive_foreshadow_stalls,
                device_onboarding_redirects,
                max_device_onboarding_redirects: DEVICE_ONBOARDING_REDIRECT_MAX,
                agent_conclusion_redirect_sent,
                forced_continue_max: FORCED_CONTINUE_MAX,
            };
            let trunc_policy = super::turn_policy::GuardPolicy {
                behavioral_guards,
                guards_disabled,
                no_execution_requested,
                greeting_input,
                native_tools: llm_interface.supports_native_tools().await,
                prefers_chinese: crate::agent::text_prefers_chinese(&user_message),
                task_state_primary_signal: true,
            };
            if saw_finish_length && !tool_calls_detected {
                incomplete_tool_json = true;
            }
            if let Some(super::turn_policy::NextAction::RecoverTruncated { directive }) =
                super::turn_policy::decide_truncation_recovery(
                    saw_finish_length,
                    tool_calls_detected,
                    yielded_up_to,
                    buffer.trim().chars().count(),
                    &trunc_budget,
                    &trunc_policy,
                )
            {
                truncation_retries += 1;
                tracing::warn!(
                    round = tool_iteration_count + 1,
                    "Stream hit finish_reason=length with no valid tool calls — retrying once concisely"
                );
                yield AgentEvent::progress(
                    "Retrying after truncated response...".to_string(),
                    "executing",
                    0,
                );
                tool_iteration_count += 1;
                truncation_retry_pending = Some(directive.to_string());
                incomplete_tool_json = false;
                yield AgentEvent::TransientIntermediateEnd;
                continue 'multi_round_loop;
            }

            // Release any held-back content if it turned out NOT to be a tool call.
            // If tool_calls_detected is true, the held content IS part of the tool call JSON
            // and should be discarded (it will not be displayed).
            if !tool_calls_detected && yielded_up_to < buffer.len() {
                let remaining = &buffer[yielded_up_to..];
                // Filter out incomplete tool call JSON patterns that leaked through
                // (happens when LLM hits max_tokens mid-tool-call or stream ends abruptly)
                let should_suppress = remaining.trim_start().starts_with('[')
                    && (remaining.contains("\"name\"") || remaining.contains("\"arguments\""))
                    && !remaining.trim_end().ends_with(']');
                // Nudge round whose ENTIRE output is a bare empty JSON
                // container: the model complied with "output the tool
                // calls" literally (live 2026-10-20: `[]` on screen after
                // a complete answer). Suppress it here — the post-nudge
                // degenerate guard near the final save restores the
                // pre-nudge narration as the turn's reply.
                let degenerate_nudge_output =
                    round_is_nudge && is_degenerate_final_output(remaining);
                if degenerate_nudge_output {
                    guard_ledger.record(
                        super::guard::GuardKind::DegenerateSuppressed,
                        super::guard::GuardOutcome::Fired,
                        tool_iteration_count + 1,
                        "bare_empty_container",
                    );
                    tracing::warn!(
                        len = remaining.len(),
                        "Nudge round produced only a bare empty JSON container — suppressing display; the pre-nudge narration will be restored as the final reply"
                    );
                } else if !remaining.is_empty() && !should_suppress {
                    content_before_tools.push_str(remaining);
                    yield AgentEvent::content(remaining);
                } else if should_suppress {
                    tracing::warn!(
                        "Detected incomplete tool call JSON ({} chars) — LLM stopped mid-output. \
                         Will trigger summary to guide next step.",
                        remaining.len()
                    );
                    incomplete_tool_json = true;
                }
                yielded_up_to = buffer.len();
            }

            // === Handle tool calls if detected ===
            if tool_calls_detected {
                // Real tool progress resets consecutive foreshadow stall tracking.
                consecutive_foreshadow_stalls = 0;
                // Nudge effectiveness: the retried round actually acted.
                if round_is_nudge {
                    guard_ledger.record(
                        super::guard::GuardKind::NarrationNudgeOutcome,
                        super::guard::GuardOutcome::Fired,
                        tool_iteration_count + 1,
                        "tool_call_in_nudge_round",
                    );
                    // Clear restore source once the nudge produced real
                    // tool calls — a later degenerate round must not
                    // resurrect the pre-nudge promise as the final reply.
                    nudge_saved_narration = None;
                }
                tracing::debug!("Starting tool execution round {}", tool_iteration_count + 1);

                // Send progress event to inform user about tool iteration
                let current_elapsed = stream_start.elapsed();
                yield AgentEvent::progress(
                    format!("Executing tools (round {}/{})", tool_iteration_count + 1, safeguards.max_tool_iterations),
                    "executing",
                    current_elapsed.as_millis() as u64,
                );

                if tool_calls.len() > safeguards.max_tool_iterations {
                    tracing::warn!(
                        "Too many tool calls ({}) requested, limiting to {}",
                        tool_calls.len(),
                        safeguards.max_tool_iterations
                    );
                    yield AgentEvent::error(format!(
                        "Too many tool calls requested ({}), limiting to {}",
                        tool_calls.len(),
                        safeguards.max_tool_iterations
                    ));
                    tool_calls.truncate(safeguards.max_tool_iterations);
                }
                let tool_calls_to_execute = tool_calls.clone();

                // Resolve cached data references in tool arguments and snapshot
                // the last 3 user messages for pre-execution display_url source checks.
                let (large_cache, cache, recent_user_messages) = {
                    let state = internal_state.read().await;
                    let mut users: Vec<String> = state
                        .memory
                        .iter()
                        .filter(|m| m.role == "user")
                        .map(|m| m.content.to_string())
                        .collect();
                    if users.last().map(|s| s.as_str()) != Some(user_message.as_str()) {
                        users.push(user_message.clone());
                    }
                    // Keep last 3 user messages (same window as recent protected users).
                    const RECENT_USER_MSGS: usize = 3;
                    if users.len() > RECENT_USER_MSGS {
                        let drop_n = users.len() - RECENT_USER_MSGS;
                        users.drain(0..drop_n);
                    }
                    (
                        state.large_data_cache.clone(),
                        state.tool_result_cache.clone(),
                        Arc::new(users),
                    )
                };

                // Execute tool calls with bounded concurrency (max 6 parallel)
                const MAX_TOOL_CONCURRENCY: usize = 6;

                // Collect into owned tuples to avoid lifetime issues with async_stream.
                // Carry the emission index so we can restore LLM-emission order after
                // `buffer_unordered` (which completes out of order) — the stuck
                // detector's ping-pong pattern needs chronological action order.
                // The 4th element is the `$cached:` read-back short-circuit:
                // file_read with a $cached path is served from the cache itself.
                let max_context = llm_interface.max_context_length().await;
                let tool_inputs: Vec<(usize, String, serde_json::Value, Option<crate::toolkit::ToolOutput>)> =
                    tool_calls_to_execute
                        .iter()
                        .enumerate()
                        .map(|(i, tc)| {
                            let cached_read = super::resolve::try_cached_file_read_with_context(
                                &tools,
                                &tc.name,
                                &tc.arguments,
                                &large_cache,
                                Some(max_context),
                            );
                            let mut resolved_args =
                                resolve_cached_arguments(&tc.arguments, &large_cache, &tc.name);
                            if crate::tools::resolve_tool_name(&tc.name) == "shell" {
                                crate::toolkit::shell::unwrap_nested_shell_json_args(
                                    &mut resolved_args,
                                );
                                crate::toolkit::shell::sanitize_leaked_xml_tool_fragments(
                                    &mut resolved_args,
                                );
                            }
                            (
                                i,
                                tc.name.clone(),
                                resolved_args,
                                cached_read,
                            )
                        })
                        .collect();

                // Pre-batch behavior-based bulk-delete scan:
                // Inspect ALL `neomind <domain> delete <target>` calls in this batch
                // combined with prior rounds of this turn. If >= 2 distinct targets
                // in a domain (or Turn-1 explicit bulk phrase) are attempted without
                // a 1-turn-TTL PendingBulkDelete confirmation, block the ENTIRE batch
                // before executing even the first delete and emit BulkDeleteConfirmRequest
                // for the UI confirmation card.
                let mut blocked_bulk_domains: std::collections::HashMap<String, Vec<String>> =
                    std::collections::HashMap::new();
                let mut confirmed_bulk_domains: std::collections::HashSet<String> =
                    std::collections::HashSet::new();
                if !(crate::tool_graph::is_enabled()
                    && intent_tier == crate::tool_graph::IntentTier::T0PureAdvisory)
                {
                    let latest_user = recent_user_messages.last().map(String::as_str).unwrap_or("");
                    let mut batch_by_domain: std::collections::HashMap<String, Vec<String>> =
                        std::collections::HashMap::new();
                    for (_, name, arguments, _) in &tool_inputs {
                        if crate::tools::resolve_tool_name(name) == "shell" {
                            let canonical =
                                crate::agent::task_continuity::canonicalize_tool_arguments(
                                    name, arguments,
                                );
                            if let Some(cmd) =
                                canonical.get("command").and_then(|v| v.as_str())
                            {
                                for (domain, target) in
                                    super::tool_exec::extract_all_neomind_delete_targets(cmd)
                                {
                                    let entry = batch_by_domain.entry(domain).or_default();
                                    if !target.is_empty() && !entry.contains(&target) {
                                        entry.push(target);
                                    }
                                }
                            }
                        }
                    }
                    for (domain, batch_targets) in batch_by_domain {
                        // Combine targets that ALREADY SUCCEEDED earlier in this turn
                        // with targets in THIS batch (failed 404/parse retries must
                        // never accumulate into a false-positive bulk delete).
                        let mut all_targets = turn_delete_targets
                            .get(&domain)
                            .cloned()
                            .unwrap_or_default();
                        for t in &batch_targets {
                            if !all_targets.contains(t) {
                                all_targets.push(t.clone());
                            }
                        }
                        let narrowed = super::tool_exec::user_narrowed_to_single_delete(latest_user);
                        let narrowed_single = all_targets.len() == 1
                            && !all_targets[0].is_empty()
                            && narrowed
                            && super::tool_exec::message_names_target_token(
                                latest_user,
                                &all_targets[0],
                            );
                        let narrowed_wrong_target = all_targets.len() == 1
                            && !all_targets[0].is_empty()
                            && narrowed
                            && !super::tool_exec::message_names_target_token(
                                latest_user,
                                &all_targets[0],
                            );
                        let bulk_behavior = all_targets.len() >= 2
                            || narrowed_wrong_target
                            || (!narrowed_single
                                && super::tool_exec::user_requests_bulk_delete(latest_user));
                        if !bulk_behavior {
                            continue;
                        }
                        // Also recognize explicit Turn-2 confirmation ONLY from the
                        // immediately preceding user turn (never jumping across an
                        // intervening Cancel/unrelated turn).
                        let (confirmed, pending_to_clear) =
                            if turn_confirmed_bulk_domains.contains(&domain) {
                                (true, None)
                            } else {
                                let mut st = internal_state.write().await;
                                let prev_msg = recent_user_messages
                                    .get(recent_user_messages.len().saturating_sub(2));
                                let conflict_pending = st
                                    .task_state
                                    .pending_bulk_delete
                                    .as_ref()
                                    .is_some_and(|p| p.domain != domain);
                                let turn2_same_domain = !conflict_pending
                                    && recent_user_messages.len() >= 2
                                    && super::tool_exec::user_confirms_follow_up(latest_user)
                                    && prev_msg.is_some_and(|prev| {
                                        super::tool_exec::user_requests_bulk_delete(prev)
                                            && super::tool_exec::bulk_delete_message_matches_domain(
                                                prev, &domain,
                                            )
                                    });
                                if st.task_state.is_bulk_delete_confirmed(
                                    &domain,
                                    call_site_turn,
                                    latest_user,
                                ) || turn2_same_domain
                                {
                                    (true, st.task_state.clear_pending_bulk_delete())
                                } else {
                                    (false, None)
                                }
                            };
                        if confirmed {
                            turn_confirmed_bulk_domains.insert(domain.clone());
                            confirmed_bulk_domains.insert(domain.clone());
                            if let Some(cleared) = pending_to_clear {
                                yield AgentEvent::BulkDeleteConfirmCleared {
                                    action_id: cleared.action_id,
                                    reason: "confirmed".to_string(),
                                };
                            }
                        } else {
                            let pending = {
                                let mut st = internal_state.write().await;
                                st.task_state.record_pending_bulk_delete(
                                    domain.clone(),
                                    all_targets.clone(),
                                    call_site_turn,
                                )
                            };
                            let ui_msg = if crate::agent::text_prefers_chinese(latest_user) {
                                let zh_domain = match pending.domain.as_str() {
                                    "device" => "设备",
                                    "rule" => "规则",
                                    "agent" => "智能体",
                                    "dashboard" => "仪表盘",
                                    "extension" => "扩展",
                                    "transform" => "数据转换",
                                    "message" => "消息通道",
                                    "llm" => "模型后端",
                                    other => other,
                                };
                                format!(
                                    "即将永久删除 {} 个{}资源，请确认后继续。",
                                    pending.targets.len().max(1),
                                    zh_domain
                                )
                            } else {
                                format!(
                                    "About to permanently delete {} {} resource(s). Please confirm to proceed.",
                                    pending.targets.len().max(1),
                                    pending.domain
                                )
                            };
                            yield AgentEvent::BulkDeleteConfirmRequest {
                                action_id: pending.action_id,
                                domain: pending.domain,
                                targets: pending.targets.clone(),
                                message: ui_msg,
                            };
                            blocked_bulk_domains.insert(domain, all_targets);
                        }
                    }
                }

                let reuse_map = executed_tool_signatures.clone();
                let failed_map = failed_tool_signatures.clone();
                let web_search_tracker_for_tools = web_search_tracker.clone();
                let state_for_write_gate = internal_state.clone();
                let stream_owner_for_tools = stream_owner.clone();
                let call_site_turn_for_tools = call_site_turn;
                let turn_loaded_skills_for_tools = turn_loaded_skills.clone();
                let recent_user_messages_for_tools = recent_user_messages.clone();
                let interrupt_signal_for_tools = safeguards.interrupt_signal.clone();
                let blocked_bulk_domains_for_tools = std::sync::Arc::new(blocked_bulk_domains);
                let confirmed_bulk_domains_for_tools = std::sync::Arc::new(confirmed_bulk_domains);
                let tg_user_msg_for_tools = std::sync::Arc::new(user_message.clone());

                type ToolWaveItem = (
                    usize,
                    String,
                    serde_json::Value,
                    Option<crate::toolkit::tool::ToolOutput>,
                );
                // Split same-batch prerequisite reads before Gate-3-dependent writes when a batch
                // contains both (e.g. `device get X --commands` alongside `device control X ...`)
                // so Wave 2 evaluates Gate 3 against Wave 1's fresh blackboard facts.
                let waves: Vec<Vec<ToolWaveItem>> =
                    if crate::tool_graph::is_enabled() && tool_inputs.len() > 1 {
                        let mut wave1 = Vec::new();
                        let mut wave2 = Vec::new();
                        for item in tool_inputs {
                            if crate::tool_graph::check_precondition_gate(
                                &item.1,
                                &item.2,
                                &tool_graph_bb,
                                intent_tier,
                                &user_message,
                            )
                            .is_some()
                            {
                                wave2.push(item);
                            } else {
                                wave1.push(item);
                            }
                        }
                        if !wave1.is_empty() && !wave2.is_empty() {
                            vec![wave1, wave2]
                        } else {
                            wave1.extend(wave2);
                            vec![wave1]
                        }
                    } else {
                        vec![tool_inputs]
                    };

                let total_waves = waves.len();
                let mut tool_results_executed = Vec::new();
                let mut pre_observed_indices: std::collections::HashSet<usize> =
                    std::collections::HashSet::new();

                let unverified_edits_snapshot = consecutive_unverified_image_edits;
                let last_edited_snapshot = last_turn_edited_url.clone();
                let orig_source_snapshot = internal_state
                    .read()
                    .await
                    .large_data_cache
                    .original_source_image_ref()
                    .map(str::to_string);

                for (wave_idx, wave_inputs) in waves.into_iter().enumerate() {
                    let tg_bb_for_tools = std::sync::Arc::new(tool_graph_bb.clone());
                    let tool_futures = futures::stream::iter(wave_inputs.into_iter().map(|(i, name, arguments, cached_read)| {
                    let tools_clone = tools.clone();
                    let cache_clone = cache.clone();
                    let reuse_map = reuse_map.clone();
                    let failed_map = failed_map.clone();
                    let ws_tracker = web_search_tracker_for_tools.clone();
                    let state_for_write_gate = state_for_write_gate.clone();
                    let stream_owner = stream_owner_for_tools.clone();
                    let call_site_turn = call_site_turn_for_tools;
                    let turn_loaded_skills = turn_loaded_skills_for_tools.clone();
                    let recent_user_messages = recent_user_messages_for_tools.clone();
                    let mut tool_interrupt_rx = interrupt_signal_for_tools.clone();
                    let blocked_bulk_domains = blocked_bulk_domains_for_tools.clone();
                    let confirmed_bulk_domains = confirmed_bulk_domains_for_tools.clone();
                    let tg_bb = tg_bb_for_tools.clone();
                    let tg_user_msg = tg_user_msg_for_tools.clone();
                    let last_edited_for_cap = last_edited_snapshot.clone();
                    let orig_source_for_cap = orig_source_snapshot.clone();

                    async move {
                        // `$cached:` read-back: served from the cache in
                        // full — no registry execution, no reuse bookkeeping.
                        if let Some(output) = cached_read {
                            return (
                                i,
                                name.clone(),
                                ToolExecutionResult {
                                    _name: name.clone(),
                                    arguments,
                                    result: Ok(output),
                                    operation_id: None,
                                },
                            );
                        }
                        // Enforce the request-scoped exclusion even for a model
                        // that emits an unadvertised tool in plain JSON.
                        if guide_recovery_this_round
                            && crate::tools::resolve_tool_name(&name) == "skill"
                        {
                            return (
                                i,
                                name.clone(),
                                ToolExecutionResult {
                                    _name: name.clone(),
                                    arguments: arguments.clone(),
                                    result: Err(crate::toolkit::ToolError::Execution(
                                        "The skill tool is unavailable for this recovery request. Use another available capability or answer honestly.".to_string()
                                    )),
                                    operation_id: None,
                                },
                            );
                        }
                        // Shared shell deny-list gate (blocks catastrophic commands).
                        if let Some(blocked) = shell_policy_block(&name, &arguments) {
                            return (i, name.clone(), blocked);
                        }
                        // Gate 3: Tool Graph precondition & host-safety gate.
                        if crate::tool_graph::is_enabled() {
                            if let Some(msg) = crate::tool_graph::check_precondition_gate(
                                &name,
                                &arguments,
                                &tg_bb,
                                intent_tier,
                                &tg_user_msg,
                            ) {
                                return (
                                    i,
                                    name.clone(),
                                    ToolExecutionResult {
                                        _name: name.clone(),
                                        arguments: arguments.clone(),
                                        result: Err(crate::toolkit::error::ToolError::Execution(msg)),
                                        operation_id: None,
                                    },
                                );
                            }
                        }
                        // Pre-execution display_url source check: block target self-preview
                        // when recent user messages name a different source device.
                        if let Some(blocked) = super::tool_exec::display_url_source_block(
                            &name,
                            &arguments,
                            &recent_user_messages,
                        ) {
                            return (i, name.clone(), blocked);
                        }
                        // Pre-execution bulk-delete confirmation guardrail:
                        // 1) Behavior-based batch block (zero keywords needed when >= 2 targets)
                        // 2) Fallback turn-1 phrase guard (skipped when confirmed via TaskState)
                        if crate::tools::resolve_tool_name(&name) == "shell" {
                            let canonical =
                                crate::agent::task_continuity::canonicalize_tool_arguments(
                                    &name, &arguments,
                                );
                            if let Some(cmd) =
                                canonical.get("command").and_then(|v| v.as_str())
                            {
                                for (domain, _) in
                                    super::tool_exec::extract_all_neomind_delete_targets(cmd)
                                {
                                    if let Some(targets) = blocked_bulk_domains.get(&domain) {
                                        let latest = recent_user_messages
                                            .last()
                                            .map(String::as_str)
                                            .unwrap_or("");
                                        return (
                                            i,
                                            name.clone(),
                                            super::tool_exec::bulk_delete_block_result(
                                                &name, &arguments, latest, &domain, targets,
                                            ),
                                        );
                                    }
                                    if !confirmed_bulk_domains.contains(&domain) {
                                        if let Some(blocked) =
                                            super::tool_exec::bulk_delete_confirmation_block(
                                                &name,
                                                &arguments,
                                                &recent_user_messages,
                                            )
                                        {
                                            return (i, name.clone(), blocked);
                                        }
                                    }
                                }
                            }
                        }

                        // =========================================================
                        // TWO-LAYER TOOL GATE (single canonical fingerprint):
                        //   Layer 1 (Read-Only): turn-local deterministic reuse
                        //     (`REUSABLE_TOOLS`) + `ToolResultCache` + duplicate
                        //     advisory + no-progress loop tracking.
                        //   Layer 2 (Write): `OperationLedger` (`TaskState`) owns
                        //     idempotency, InProgress lease, Unknown confirm,
                        //     Succeeded replay block, and Rejected pre-validation
                        //     exemption. `failed_tool_signatures` uses the exact
                        //     same canonical fingerprint as a consecutive real-
                        //     failure circuit breaker without preempting PreferKnown.
                        // =========================================================
                        let real_name = crate::tools::resolve_tool_name(&name);
                        let canonical_sig =
                            super::intent::canonical_tool_call_fingerprint(&name, &arguments);
                        // Failure breaker may collapse transform --code churn
                        // (see failure_circuit_fingerprint); PreferKnown /
                        // reuse / progress tracking keep full canonical_sig.
                        let failure_sig =
                            super::intent::failure_circuit_fingerprint(&name, &arguments);

                        // Layer 1a: identical-call reuse for deterministic tools.
                        // Checked before the write gate so a same-turn
                        // image_edit/vision re-call keeps the `_reused` marker
                        // instead of short-circuiting on PreferKnown.
                        let reusable = REUSABLE_TOOLS.contains(&real_name.as_str());
                        if reusable {
                            if let Some(prev) =
                                reuse_map.lock().unwrap().get(&canonical_sig).cloned()
                            {
                                if let Ok(mut v) =
                                    serde_json::from_str::<serde_json::Value>(&prev)
                                {
                                    if let Some(obj) = v.as_object_mut() {
                                        obj.insert(
                                            "_reused".into(),
                                            serde_json::json!(
                                                "identical call already executed this turn — result reused, do NOT call again with the same arguments"
                                            ),
                                        );
                                    }
                                    tracing::info!(
                                        tool = %name,
                                        "Reusing identical tool call from earlier this turn"
                                    );
                                    return (
                                        i,
                                        name.clone(),
                                        ToolExecutionResult {
                                            _name: name.clone(),
                                            arguments: arguments.clone(),
                                            result: Ok(
                                                crate::toolkit::tool::ToolOutput::success(v),
                                            ),
                                            operation_id: None,
                                        },
                                    );
                                }
                            }
                        }

                        if real_name == "image_edit" && unverified_edits_snapshot >= 3 {
                            let latest_ref = last_edited_for_cap
                                .as_deref()
                                .unwrap_or("the previously edited image");
                            let vision_target = orig_source_for_cap
                                .as_deref()
                                .or(last_edited_for_cap.as_deref())
                                .unwrap_or("/api/images/...");
                            let mut msg = format!(
                                "Blocked 4th consecutive unverified image_edit in this turn (latest output: {latest_ref}). Do NOT blindly redraw again: either return {latest_ref} to the user now, or call vision(image=\"{vision_target}\", locate=\"<target>\") first to inspect or get exact pixel coordinates before any further edit."
                            );
                            if let Some(orig) = orig_source_for_cap.as_deref() {
                                msg.push_str(&format!(" Clean original image: {orig}."));
                            }
                            return (
                                i,
                                name.clone(),
                                ToolExecutionResult {
                                    _name: name.clone(),
                                    arguments: arguments.clone(),
                                    result: Err(crate::toolkit::error::ToolError::Execution(msg)),
                                    operation_id: None,
                                },
                            );
                        }

                        // Layer 2: Write gate / OperationLedger + failure circuit breaker.
                        // NM-240: bind PreparedInvoke id to this dispatch
                        // before write-gate / execute (no global FIFO claim).
                        let mut arguments = arguments;
                        let _cap = super::super::task_continuity::attach_chat_prepared_invoke(
                            &name,
                            &mut arguments,
                        );
                        let mut tracked_operation_id: Option<String> = None;
                        if let Some(fp) =
                            super::intent::mutating_write_fingerprint(&name, &arguments)
                        {
                            use super::super::task_continuity::{
                                MutatingGateOutcome, WriteDispatch,
                            };
                            let mut state = state_for_write_gate.write().await;
                            // Never let the consecutive-failure circuit breaker
                            // preempt `OperationLedger` (InProgress / PreferKnown /
                            // Unknown confirm / Succeeded replay block). Only check
                            // the circuit breaker when the ledger would start a fresh
                            // execution (first attempt, post-Rejected retry, or
                            // explicit `_new_operation: true`) — before creating a
                            // Running lease so a refused loop leaves no orphan lease.
                            let ledger_authoritative_non_exec =
                                !super::super::task_continuity::wants_new_operation(&arguments)
                                    && !matches!(
                                        state.task_state.dispatch_mutating_write(&fp),
                                        WriteDispatch::Execute { .. }
                                    );
                            if !ledger_authoritative_non_exec {
                                if let Some((failures, last_err)) =
                                    failed_map.lock().unwrap().get(&failure_sig).cloned()
                                {
                                    if let Some(msg) = loop_break_message(failures, &last_err) {
                                        drop(state);
                                        tracing::warn!(
                                            tool = %name,
                                            failures,
                                            "Loop break: identical canonical call already failed {}× this turn — refusing to re-execute",
                                            failures
                                        );
                                        return (
                                            i,
                                            name.clone(),
                                            ToolExecutionResult {
                                                _name: name.clone(),
                                                arguments: arguments.clone(),
                                                result: Err(
                                                    crate::toolkit::error::ToolError::Execution(
                                                        msg,
                                                    ),
                                                ),
                                                operation_id: None,
                                            },
                                        );
                                    }
                                }
                            }
                            match state.evaluate_mutating_gate_durable(
                                &name,
                                &arguments,
                                &fp,
                                Some(stream_owner.as_str()),
                                call_site_turn,
                            ) {
                                MutatingGateOutcome::Proceed { operation_id } => {
                                    tracked_operation_id = Some(operation_id);
                                }
                                MutatingGateOutcome::InProgress { operation_id } => {
                                    tracing::info!(
                                        tool = %name,
                                        operation_id = %operation_id,
                                        fingerprint = %fp,
                                        "Concurrent lease: operation already Running — wait"
                                    );
                                    return (
                                        i,
                                        name.clone(),
                                        ToolExecutionResult {
                                            _name: name.clone(),
                                            arguments: arguments.clone(),
                                            result: Ok(
                                                super::super::task_continuity::in_progress_tool_output(
                                                    &operation_id,
                                                ),
                                            ),
                                            operation_id: Some(operation_id),
                                        },
                                    );
                                }
                                MutatingGateOutcome::ResumeKnown {
                                    operation_id,
                                    output,
                                } => {
                                    tracing::info!(
                                        tool = %name,
                                        operation_id = %operation_id,
                                        fingerprint = %fp,
                                        "Same-op resume: preferring known Operation result"
                                    );
                                    if !crate::toolkit::tool::effective_success(&real_name, &output) {
                                        let err_text = output
                                            .error
                                            .clone()
                                            .unwrap_or_else(|| "prefer_known failure".to_string());
                                        let loop_msg = {
                                            let mut m = failed_map.lock().unwrap();
                                            let entry = m
                                                .entry(failure_sig.clone())
                                                .or_insert((0, String::new()));
                                            entry.0 += 1;
                                            entry.1 = err_text;
                                            loop_break_message(entry.0, &entry.1)
                                        };
                                        if let Some(msg) = loop_msg {
                                            drop(state);
                                            tracing::warn!(
                                                tool = %name,
                                                "Loop break: repeated PreferKnown failed resume — stopping retry loop"
                                            );
                                            return (
                                                i,
                                                name.clone(),
                                                ToolExecutionResult {
                                                    _name: name.clone(),
                                                    arguments: arguments.clone(),
                                                    result: Err(
                                                        crate::toolkit::error::ToolError::Execution(
                                                            msg,
                                                        ),
                                                    ),
                                                    operation_id: Some(operation_id),
                                                },
                                            );
                                        }
                                    }
                                    return (
                                        i,
                                        name.clone(),
                                        ToolExecutionResult {
                                            _name: name.clone(),
                                            arguments: arguments.clone(),
                                            result: Ok(output),
                                            operation_id: Some(operation_id),
                                        },
                                    );
                                }
                                MutatingGateOutcome::Block { message, confirm: _ } => {
                                    tracing::info!(
                                        tool = %name,
                                        fingerprint = %fp,
                                        "Write gate blocked mutating tool"
                                    );
                                    return (
                                        i,
                                        name.clone(),
                                        ToolExecutionResult {
                                            _name: name.clone(),
                                            arguments: arguments.clone(),
                                            result: Err(
                                                crate::toolkit::error::ToolError::Execution(
                                                    message,
                                                ),
                                            ),
                                            operation_id: None,
                                        },
                                    );
                                }
                            }
                        } else {
                            // Read-only call: apply consecutive real-failure
                            // circuit breaker on the failure-circuit fingerprint.
                            if let Some((failures, last_err)) =
                                failed_map.lock().unwrap().get(&failure_sig).cloned()
                            {
                                if let Some(msg) = loop_break_message(failures, &last_err) {
                                    tracing::warn!(
                                        tool = %name,
                                        failures,
                                        "Loop break: identical canonical call already failed {}× this turn — refusing to re-execute",
                                        failures
                                    );
                                    return (
                                        i,
                                        name.clone(),
                                        ToolExecutionResult {
                                            _name: name.clone(),
                                            arguments: arguments.clone(),
                                            result: Err(
                                                crate::toolkit::error::ToolError::Execution(
                                                    msg,
                                                ),
                                            ),
                                            operation_id: None,
                                        },
                                    );
                                }
                            }
                        }
                        if real_name == "web_search" {
                            let ws_query = arguments
                                .get("query")
                                .and_then(|v| v.as_str())
                                .unwrap_or("");
                            if let Err(msg) = ws_tracker
                                .lock()
                                .unwrap()
                                .check_and_reserve(ws_query, session_prefers_chinese)
                            {
                                tracing::warn!(
                                    tool = %name,
                                    query = %ws_query,
                                    "web_search circuit breaker refused execution"
                                );
                                return (
                                    i,
                                    name.clone(),
                                    ToolExecutionResult {
                                        _name: name.clone(),
                                        arguments: arguments.clone(),
                                        result: Err(crate::toolkit::error::ToolError::Execution(
                                            msg,
                                        )),
                                        operation_id: None,
                                    },
                                );
                            }
                        }
                        let mut exec_args = arguments.clone();
                        super::super::task_continuity::strip_new_operation_flag(
                            &mut exec_args,
                        );
                        let exec_fut = crate::toolkit::skill_tool::with_turn_loaded_skills(
                            turn_loaded_skills,
                            execute_tool_with_retry(
                                &tools_clone,
                                &cache_clone,
                                &name,
                                exec_args,
                            ),
                        );
                        let result = if let Some(ref mut rx) = tool_interrupt_rx {
                            tokio::select! {
                                biased;
                                _ = async {
                                    if *rx.borrow() {
                                        return;
                                    }
                                    while rx.changed().await.is_ok() {
                                        if *rx.borrow() {
                                            return;
                                        }
                                    }
                                    std::future::pending::<()>().await;
                                } => {
                                    tracing::info!(tool = %name, "Tool execution aborted due to interrupt signal");
                                    Err(crate::toolkit::error::ToolError::Execution("Interrupted".to_string()))
                                }
                                res = exec_fut => res,
                            }
                        } else {
                            exec_fut.await
                        };

                        // Strike bookkeeping on failure-circuit fingerprint:
                        // real failures accumulate; a success clears strikes.
                        if real_name == "web_search" {
                            let usable_ok = matches!(
                                &result,
                                Ok(out)
                                    if crate::toolkit::tool::effective_success(&real_name, out)
                                        && !out
                                            .data
                                            .get("results")
                                            .and_then(|v| v.as_array())
                                            .is_some_and(|a| a.is_empty())
                            );
                            ws_tracker.lock().unwrap().record_outcome(usable_ok);
                        }
                        {
                            let failed_now: Option<String> = match &result {
                                Ok(out)
                                    if crate::toolkit::tool::effective_success(
                                        &real_name, out,
                                    ) =>
                                {
                                    let is_identical_noop = real_name == "file_write"
                                        && out
                                            .data
                                            .get("identical")
                                            .and_then(|v| v.as_bool())
                                            == Some(true);
                                    let mut m = failed_map.lock().unwrap();
                                    if tracked_operation_id.is_some() && !is_identical_noop {
                                        // A real state change invalidates prior failure
                                        // strikes (whereas an identical file_write no-op must not).
                                        m.clear();
                                    } else if !is_identical_noop {
                                        m.remove(&failure_sig);
                                    }
                                    None
                                }
                                Ok(out) => Some(
                                    out.error
                                        .clone()
                                        .or_else(|| {
                                            out.data
                                                .get("stderr")
                                                .and_then(|v| v.as_str())
                                                .map(str::to_string)
                                        })
                                        .unwrap_or_else(|| {
                                            "tool reported failure".to_string()
                                        }),
                                ),
                                Err(e) => Some(e.to_string()),
                            };
                            if let Some(err) = failed_now {
                                let mut m = failed_map.lock().unwrap();
                                let entry = m
                                    .entry(failure_sig.clone())
                                    .or_insert((0, String::new()));
                                entry.0 += 1;
                                entry.1 = err;
                            }
                        }
                        if reusable {
                            if let Ok(out) = &result {
                                if crate::toolkit::tool::effective_success(&real_name, out) {
                                    if let Ok(data_str) = serde_json::to_string(&out.data) {
                                        reuse_map
                                            .lock()
                                            .unwrap()
                                            .insert(canonical_sig, data_str);
                                    }
                                }
                            }
                        }
                        (
                            i,
                            name.clone(),
                            ToolExecutionResult {
                                _name: name.clone(),
                                arguments: arguments.clone(),
                                result,
                                operation_id: tracked_operation_id,
                            },
                        )
                    }
                })).buffer_unordered(MAX_TOOL_CONCURRENCY);

                // [keep-alive] Tool execution can legitimately run for minutes
                // (extension build/install, async agent exec waits). The stream
                // is otherwise silent during this phase — the chunk-loop
                // heartbeat (line ~521) only fires between stream chunks, so a
                // long tool yields NO events and WS listeners (chat UI / eval)
                // see an event gap and kill the turn. Yield heartbeats on an
                // independent timer while the tool batch runs.
                let collect_fut = tool_futures.collect::<Vec<_>>();
                tokio::pin!(collect_fut);
                let mut tool_heartbeat = tokio::time::interval(safeguards.heartbeat_interval);
                // tokio interval's first tick completes immediately — consume it
                // so the first heartbeat lands one interval in, not instantly.
                tool_heartbeat.tick().await;
                let mut batch_interrupt_rx = safeguards.interrupt_signal.clone();
                let mut wave_results: Vec<_> = loop {
                    tokio::select! {
                        biased;
                        _ = async {
                            match batch_interrupt_rx.as_mut() {
                                Some(rx) => {
                                    if *rx.borrow() {
                                        return;
                                    }
                                    while rx.changed().await.is_ok() {
                                        if *rx.borrow() {
                                            return;
                                        }
                                    }
                                    std::future::pending::<()>().await;
                                }
                                None => std::future::pending::<()>().await,
                            }
                        } => {
                            tracing::info!("Stream interrupted during tool batch");
                            {
                                let mut state = internal_state.write().await;
                                state.task_state.abandon_owned_operations_on_interrupt(
                                    &stream_owner,
                                    "user interrupt during tool batch",
                                );
                            }
                            yield AgentEvent::content("\n\n[Interrupted]");
                            let end_ev = {
                                let mut state = internal_state.write().await;
                                let reason = crate::agent::task_continuity::StreamEndReason::Interrupted;
                                let goal = state.task_state.system_goal_status();
                                state.stamp_final_goal_on_last_assistant(goal, reason);
                                AgentEvent::final_end(&state.task_state, reason, None)
                            };
                            yield end_ev;
                            return;
                        }
                        _ = tool_heartbeat.tick() => {
                            yield AgentEvent::heartbeat();
                        }
                        done = &mut collect_fut => break done,
                    }
                };
                if total_waves > 1 && wave_idx == 0 {
                    wave_results.sort_by_key(|(i, _, _)| *i);
                    for (idx, name, execution) in &wave_results {
                        let real_name = crate::tools::resolve_tool_name(name);
                        let mut obs_args = execution.arguments.clone();
                        super::super::task_continuity::strip_host_prepared_from_arguments(
                            &mut obs_args,
                        );
                        let (tg_ok, tg_stdout) =
                            extract_tool_graph_observation(&real_name, &execution.result);
                        tool_graph_bb.observe_tool_result(name, &obs_args, tg_ok, &tg_stdout);
                        pre_observed_indices.insert(*idx);
                    }
                }
                tool_results_executed.extend(wave_results);
                }
                // Restore LLM-emission order (buffer_unordered completes in arbitrary order).
                tool_results_executed.sort_by_key(|(i, _, _)| *i);

                // Emit structured confirm lifecycle events (JSON fields —
                // fingerprints may contain spaces; never text-parse).
                {
                    let notices = {
                        let mut state = internal_state.write().await;
                        state.task_state.drain_confirm_lifecycle_notices()
                    };
                    for notice in notices {
                        match notice {
                            super::super::task_continuity::ConfirmLifecycleNotice::Requested(
                                confirm,
                            ) => {
                                yield AgentEvent::authorize_confirm_request(&confirm);
                            }
                            super::super::task_continuity::ConfirmLifecycleNotice::Removed {
                                request_id,
                                reason,
                            } => {
                                yield AgentEvent::authorize_confirm_removed(request_id, reason);
                            }
                        }
                    }
                }

                // Process results
                let mut tool_calls_with_results: Vec<ToolCall> = Vec::new();
                let mut tool_call_results: Vec<(String, String)> = Vec::new();
                // Compare actual outcomes before advisory/cache-reference
                // decoration; those annotations are not new information.
                let mut round_progress_results: Vec<(String, String)> = Vec::new();
                let mut round_has_errors = false;
                let mut round_had_verified_success = false;
                let mut round_had_recovery_success = false;
                let mut round_other_progress = false;
                let mut round_had_skill = false;
                let mut round_had_help = false;
                let mut round_had_successful_mutation = false;
                let mut this_round_success_sigs: std::collections::HashSet<String> =
                    std::collections::HashSet::new();
                for (idx, name, execution) in tool_results_executed {
                    // Use arguments from the execution result (preserves per-call arguments for same-name tools)
                    // NM-247: strip host PreparedInvoke carriage before
                    // model-visible tool-call persistence / history.
                    let mut exec_arguments = execution.arguments.clone();
                    super::super::task_continuity::strip_host_prepared_from_arguments(
                        &mut exec_arguments,
                    );
                    // Unified canonical fingerprint shared across read-only
                    // loop detection, duplicate advisory, and write ledger.
                    let real_name = crate::tools::resolve_tool_name(&name);
                    let canonical_sig = super::intent::canonical_tool_call_fingerprint(
                        &name,
                        &exec_arguments,
                    );
                    let is_new_call = seen_tool_sigs.insert(canonical_sig.clone());
                    if crate::tool_graph::is_enabled() && !pre_observed_indices.contains(&idx) {
                        if let Err(crate::toolkit::error::ToolError::Execution(msg)) = &execution.result {
                            if msg.contains("Catastrophic host reset/reboot") {
                                tool_graph_bb.pending_host_mutation_turn =
                                    Some(u32::try_from(call_site_turn).unwrap_or(u32::MAX));
                            }
                        }
                        let (tg_ok, tg_stdout) =
                            extract_tool_graph_observation(&real_name, &execution.result);
                        tool_graph_bb.observe_tool_result(&name, &exec_arguments, tg_ok, &tg_stdout);
                    }
                    yield AgentEvent::tool_call_start_round(&name, exec_arguments.clone(), tool_iteration_count + 1);

                    // Mutation-flavored SHELL commands that effectively
                    // SUCCEEDED this turn, as raw strings — feeds the
                    // turn-end completeness note.
                    if real_name == "shell" {
                        if let Some(cmd) =
                            exec_arguments.get("command").and_then(|v| v.as_str())
                        {
                            if super::guard::is_shell_help_command(cmd) {
                                round_had_help = true;
                                skill_exploration.observe_shell_command(cmd);
                            }
                            if matches!(
                                &execution.result,
                                Ok(out) if crate::toolkit::tool::effective_success("shell", out)
                            ) {
                                if super::intent::is_mutation_command(cmd) {
                                    successful_mutations.push(cmd.to_string());
                                }
                                for (domain, target) in
                                    super::tool_exec::extract_all_neomind_delete_targets(cmd)
                                {
                                    let seen = turn_delete_targets.entry(domain).or_default();
                                    if !target.is_empty() && !seen.contains(&target) {
                                        seen.push(target);
                                    }
                                }
                            }
                        }
                    } else if real_name == "device_command"
                        && matches!(
                            &execution.result,
                            Ok(out) if crate::toolkit::tool::effective_success("device_command", out)
                        )
                    {
                        // Structured device_command never entered
                        // successful_mutations (shell-only), so turn-end
                        // emitted a false Delivery mismatch when the
                        // intended control already delivered.
                        if let Some(synth) =
                            synthesize_device_control_mutation(&exec_arguments)
                        {
                            successful_mutations.push(synth);
                        }
                    }
                    // Round 2: finalize Operation status + confirm steps.
                    // PreferKnown resume skips finalize (already terminal).
                    let resumed = matches!(
                        &execution.result,
                        Ok(out) if out.data.get("_operation_resume").and_then(|v| v.as_bool()) == Some(true)
                    );
                    {
                        let mut state = internal_state.write().await;
                        if crate::tool_graph::is_enabled() {
                            tool_graph_bb.merge_persistent_into(&mut state.tool_graph_blackboard);
                        }
                        if let Some(op_id) = execution.operation_id.as_deref() {
                            let in_progress = matches!(
                                &execution.result,
                                Ok(out) if out.data.get("_operation_in_progress").and_then(|v| v.as_bool()) == Some(true)
                            );
                            if !resumed && !in_progress {
                                let mut cache =
                                    std::mem::take(&mut state.large_data_cache);
                                super::super::task_continuity::finalize_operation_from_tool_result(
                                    &mut state.task_state,
                                    &mut cache,
                                    op_id,
                                    &name,
                                    &execution.result,
                                );
                                state.large_data_cache = cache;
                                // Persist terminal Succeeded/Failed/Unknown
                                // after the side-effect tool settles.
                                state.persist_op_ledger_terminal_best_effort();
                            }
                        }
                        if matches!(
                            &execution.result,
                            Ok(out) if crate::toolkit::tool::effective_success(
                                &real_name, out
                            )
                        ) {
                            let result_body = match &execution.result {
                                Ok(out) => out.data.to_string(),
                                Err(e) => e.to_string(),
                            };
                            let result_fp =
                                super::super::task_continuity::result_fingerprint(&result_body);
                            let target = super::super::task_continuity::extract_operation_target(
                                &exec_arguments,
                            );
                            let summary =
                                super::super::task_continuity::build_structured_summary(
                                    &real_name,
                                    "succeeded",
                                    &result_body,
                                    target.as_deref(),
                                    None,
                                );
                            state.task_state.confirm_step_from_tool(
                                &real_name,
                                &canonical_sig,
                                &result_fp,
                                summary,
                            );
                            let is_identical_noop_write = real_name == "file_write"
                                && execution.result.as_ref().is_ok_and(|out| {
                                    out.data.get("identical").and_then(|v| v.as_bool())
                                        == Some(true)
                                });
                            let is_host_mutating_shell = real_name == "shell"
                                && exec_arguments
                                    .get("command")
                                    .and_then(|v| v.as_str())
                                    .is_some_and(|cmd| {
                                        !cmd.trim_start().starts_with("neomind ")
                                            && super::intent::is_mutation_command(&cmd.to_lowercase())
                                    });
                            if (matches!(real_name.as_str(), "file_write" | "file_edit")
                                && !is_identical_noop_write)
                                || is_host_mutating_shell
                            {
                                state.task_state.invalidate_failed_shell_operations();
                            }
                            if let Ok(out) = &execution.result {
                                let op_id = execution.operation_id.clone();
                                state.task_state.observe_tool_result_for_goal(
                                    &real_name,
                                    &exec_arguments,
                                    &out.data,
                                    op_id.as_deref(),
                                );
                                // P2-2: if `neomind operation get <op_id>` confirmed a previously
                                // `Unknown` operation reached a terminal state (`succeeded`/`failed`),
                                // reconcile TaskState, persist the ledger, and sync `_new_operation`
                                // protocol exposure below.
                                if state.task_state.reconcile_operation_lookup_tool_result(
                                    &real_name,
                                    &exec_arguments,
                                    &out.data,
                                ) {
                                    state.persist_op_ledger_terminal_best_effort();
                                }
                            }
                        }
                    }
                    // Drain any confirm-removed notices emitted by operation reconciliation.
                    {
                        let recon_notices = internal_state
                            .write()
                            .await
                            .task_state
                            .drain_confirm_lifecycle_notices();
                        for notice in recon_notices {
                            match notice {
                                super::super::task_continuity::ConfirmLifecycleNotice::Requested(
                                    confirm,
                                ) => {
                                    yield AgentEvent::authorize_confirm_request(&confirm);
                                }
                                super::super::task_continuity::ConfirmLifecycleNotice::Removed {
                                    request_id,
                                    reason,
                                } => {
                                    yield AgentEvent::authorize_confirm_removed(request_id, reason);
                                }
                            }
                        }
                    }

                    // Duplicate-call advisory (read-only layer, canonical fingerprint):
                    // non-reusable tool, identical canonical signature, succeeded LAST
                    // round. Tag the result value; execution already happened.
                    let was_dup = !REUSABLE_TOOLS.contains(&real_name.as_str())
                        && last_round_success_sigs.contains(&canonical_sig);

                    let outcome = match &execution.result {
                        Ok(output) => serde_json::json!({
                            "success": output.success,
                            "data": output.data,
                            "error": output.error,
                        }).to_string(),
                        Err(error) => error.to_string(),
                    };
                    let succeeded = execution.result.as_ref().is_ok_and(|output|
                        crate::toolkit::tool::effective_success(
                            &real_name, output,
                        )
                    );
                    let is_skill_mutation = real_name == "skill"
                        && matches!(
                            exec_arguments.get("action").and_then(|v| v.as_str()),
                            Some("create" | "update" | "delete")
                        );
                    round_had_skill |= real_name == "skill" && !is_skill_mutation;
                    let is_identical_noop_write = real_name == "file_write"
                        && execution.result.as_ref().is_ok_and(|out| {
                            out.data.get("identical").and_then(|v| v.as_bool()) == Some(true)
                        });
                    let (
                        mut edit_input_img,
                        mut edit_stacked_same_turn,
                        mut edit_stacked_any_edit,
                        mut edit_orig_ref,
                        mut edit_is_reused,
                    ) = (String::new(), false, false, None::<String>, false);
                    if succeeded {
                        if !matches!(real_name.as_str(), "file_write" | "file_edit") {
                            round_had_verified_success = true;
                        }
                        if !is_identical_noop_write
                            && (real_name != "skill" || is_skill_mutation)
                        {
                            round_had_recovery_success = true;
                        }
                        if real_name == "image_edit" {
                            if let Ok(output) = &execution.result {
                                let is_reused = output
                                    .data
                                    .get("_reused")
                                    .is_some_and(|v| !v.is_null());
                                let input_img = exec_arguments
                                    .get("image")
                                    .and_then(|v| v.as_str())
                                    .unwrap_or("")
                                    .trim()
                                    .to_string();
                                let stacked_same_turn = !is_reused
                                    && !input_img.is_empty()
                                    && this_turn_edited_urls.contains(&input_img);
                                let src_ref = output
                                    .data
                                    .get("source_image")
                                    .and_then(|v| v.as_str())
                                    .or_else(|| {
                                        exec_arguments.get("image").and_then(|v| v.as_str())
                                    });
                                let mut state = internal_state.write().await;
                                let stacked_any_edit = stacked_same_turn
                                    || (!is_reused
                                        && !input_img.is_empty()
                                        && state.large_data_cache.is_edited_image_ref(&input_img));
                                if let Some(src) = src_ref {
                                    state.large_data_cache.store_source_image_ref(src);
                                }
                                if let Some(url) = output.data.get("url").and_then(|v| v.as_str()) {
                                    state.large_data_cache.store_latest_image_ref(url);
                                }
                                let orig_ref = state
                                    .large_data_cache
                                    .original_source_image_ref()
                                    .map(str::to_string);
                                drop(state);
                                if !is_reused {
                                    successful_image_edits_this_turn += 1;
                                    consecutive_unverified_image_edits += 1;
                                    if let Some(url) =
                                        output.data.get("url").and_then(|v| v.as_str())
                                    {
                                        this_turn_edited_urls.insert(url.to_string());
                                        last_turn_edited_url = Some(url.to_string());
                                    }
                                }
                                edit_input_img = input_img;
                                edit_stacked_same_turn = stacked_same_turn;
                                edit_stacked_any_edit = stacked_any_edit;
                                edit_orig_ref = orig_ref;
                                edit_is_reused = is_reused;
                            }
                        } else if real_name == "vision" {
                            consecutive_unverified_image_edits = 0;
                            if let Some(img_ref) =
                                exec_arguments.get("image").and_then(|v| v.as_str())
                            {
                                internal_state
                                    .write()
                                    .await
                                    .large_data_cache
                                    .store_source_image_ref(img_ref);
                            }
                        } else if real_name == "shell" {
                            if let Ok(output) = &execution.result {
                                let cmd = exec_arguments
                                    .get("command")
                                    .and_then(|v| v.as_str())
                                    .unwrap_or("");
                                if !is_bulk_shell_list_command(cmd) {
                                    if let Some(dev_img) =
                                        extract_last_device_image_url(&output.data)
                                    {
                                        internal_state
                                            .write()
                                            .await
                                            .large_data_cache
                                            .store_source_image_ref(&dev_img);
                                    }
                                }
                            }
                        }
                        if real_name == "skill" && !is_skill_mutation {
                            round_had_skill = true;
                            if let Ok(output) = &execution.result {
                                skill_exploration.observe(&exec_arguments, &output.data);
                            }
                        } else {
                            let command = exec_arguments.get("command").and_then(|v| v.as_str()).unwrap_or("");
                            // Re-reading volatile host status does not supply
                            // new vendor evidence; new telemetry/query results do.
                            let progress_key = if real_name == "shell" && super::dedup::command_similarity_key(command) == "system info" {
                                "host_system_info".to_string()
                            } else {
                                format!("{}|{}", canonical_sig, outcome)
                            };
                            round_other_progress |= seen_non_skill_outcomes.insert(progress_key);
                            round_had_successful_mutation |= (real_name == "shell" && super::intent::is_mutation_command(&command.to_lowercase()))
                                || matches!(real_name.as_str(), "run_now" | "file_write" | "file_edit" | "image_edit")
                                || is_skill_mutation;
                        }
                    }
                    round_has_errors |= !succeeded;
                    if !succeeded {
                        has_unrecovered_tool_failure = true;
                        recent_failed_tool_calls += 1;
                    }
                    let image_failure = image_failure_progress(&name, &exec_arguments, &execution.result);
                    if is_new_call && image_failure.is_none() {
                        round_new_calls += 1;
                    }
                    round_progress_results.push(image_failure.unwrap_or((canonical_sig.clone(), outcome)));

                    match execution.result {
                        Ok(output) => {
                            if crate::toolkit::tool::effective_success(&real_name, &output) {
                                this_round_success_sigs.insert(canonical_sig.clone());
                            }
                            let mut result_value = output.prompt_value();
                            if real_name == "image_edit" && succeeded && !edit_is_reused {
                                if let Some(obj) = result_value.as_object_mut() {
                                    if let Some(orig) = edit_orig_ref.as_deref() {
                                        if !orig.is_empty() && orig != edit_input_img {
                                            obj.insert(
                                                "original_source_image".into(),
                                                serde_json::json!(orig),
                                            );
                                        }
                                    }
                                    let note_text = if edit_stacked_same_turn {
                                        match edit_orig_ref.as_deref() {
                                            Some(orig) => format!(
                                                "Warning: you passed this turn's already-edited output `{edit_input_img}` into `image_edit`, stacking duplicate overlays on top of earlier edits. To start clean from the original image, pass `original_source_image`: `{orig}` (call `vision(image=\"{orig}\", locate=\"<target>\")` first for exact pixel coordinates)."
                                            ),
                                            None => format!(
                                                "Warning: you passed this turn's already-edited output `{edit_input_img}` into `image_edit`, stacking duplicate overlays on top of earlier edits. Call `vision` first to verify or restart from the clean original image."
                                            ),
                                        }
                                    } else if edit_stacked_any_edit {
                                        if let Some(orig) = edit_orig_ref.as_deref() {
                                            format!(
                                                "Note: `{edit_input_img}` is a previously edited image, NOT the original photo. Unless you intentionally meant to draw on top of that edit, redraw from the clean `original_source_image`: `{orig}` (and call `vision(image=\"{orig}\", locate=\"<target>\")` first if placing a detection box)."
                                            )
                                        } else {
                                            "Note: input appears to be a previously edited image. Unless intentionally stacking onto that edit, start from an [ORIGINAL] image instead.".to_string()
                                        }
                                    } else if successful_image_edits_this_turn >= 2 {
                                        match (
                                            output.data.get("url").and_then(|v| v.as_str()),
                                            edit_orig_ref.as_deref(),
                                        ) {
                                            (Some(out_url), Some(orig)) => format!(
                                                "This turn already produced {} edited images (latest: `{out_url}`). Do NOT blindly re-draw again — return `{out_url}` to the user, or call `vision` first to verify or locate coordinates. To redo from scratch, pass `original_source_image`: `{orig}`.",
                                                successful_image_edits_this_turn
                                            ),
                                            (_, Some(orig)) => format!(
                                                "This turn already produced {} edited images. Do NOT blindly re-draw again — return the final output URL to the user, or call `vision` first to verify it. To redo from scratch, pass `original_source_image`: `{orig}`.",
                                                successful_image_edits_this_turn
                                            ),
                                            (Some(out_url), None) => format!(
                                                "This turn already produced {} edited images (latest: `{out_url}`). Do NOT blindly re-draw again — return `{out_url}` to the user, or call `vision` first to verify it.",
                                                successful_image_edits_this_turn
                                            ),
                                            (None, None) => format!(
                                                "This turn already produced {} edited images. Do NOT blindly re-draw again — return the final output URL to the user, or call `vision` first to verify it.",
                                                successful_image_edits_this_turn
                                            ),
                                        }
                                    } else {
                                        String::new()
                                    };
                                    if !note_text.is_empty() {
                                        obj.entry("_note").or_insert(serde_json::json!(note_text));
                                    }
                                }
                            }
                            if was_dup {
                                let advisory = serde_json::json!(
                                    "you made this EXACT call (same tool + arguments) last round and it already succeeded — if you are verifying a change, state what changed; otherwise do NOT repeat it again / 你上一轮已做过完全相同的调用且已成功；若在验证改动请说明差异，否则不要重复"
                                );
                                if let Some(obj) = result_value.as_object_mut() {
                                    obj.insert("_duplicate".into(), advisory);
                                } else {
                                    result_value = serde_json::json!({
                                        "data": result_value, "_duplicate": advisory,
                                    });
                                }
                                tracing::info!(tool = %name, "Advisory: identical non-reusable call succeeded last round");
                            }
                            let result_str = result_value.to_string();

                            // Slim large strings and oversized structured payloads using the
                            // active context-window threshold: walk the JSON tree, store
                            // large values / big JSON arrays into cache under deterministic
                            // keys, and replace with `$cached:` ref + anomaly-first digest.
                            let slimmed_str = {
                                let max_context = llm_interface.max_context_length().await;
                                let mut state = internal_state.write().await;
                                match serde_json::from_str::<serde_json::Value>(&result_str) {
                                    Ok(mut v) => {
                                        let n = state.large_data_cache.slim_tool_result_for_context(
                                            &mut v,
                                            &name,
                                            max_context,
                                        );
                                        if n > 0 {
                                            tracing::debug!(
                                                tool = %name,
                                                max_context = max_context,
                                                slimmed_values = n,
                                                "Slimmed large tool payload into cache"
                                            );
                                        }
                                        serde_json::to_string(&v)
                                            .unwrap_or_else(|_| result_str.clone())
                                    }
                                    Err(_) => result_str.clone(),
                                }
                            };

                            // [stored-value sanitize] Sanitize the value that is
                            // STORED too, not just the display copy. Slimming only
                            // engages >=64KB, so data URLs / base64 between ~4KB and
                            // 64KB used to flow verbatim into every subsequent LLM
                            // round and into sessions.redb. The sanitizer strips
                            // data:image URLs and large base64 blobs to placeholders.
                            let sanitized_str = sanitize_tool_result_for_prompt(&slimmed_str);
                            let display_str = sanitized_str.clone();

                            // The call record carries the same slimmed copy as
                            // the tool message. It used to keep the raw
                            // `result_value`: nothing reads more than a
                            // 120-character preview of it, yet the whole body
                            // went into sessions.redb, into the history the
                            // browser loads, and back into memory every turn.
                            // A 273.9KB `device history` output (already a
                            // `$cached:` pointer in its tool message) left a
                            // 309,819-character string here (T4 2026-11-23).
                            // The sanitized text is normally the same JSON;
                            // if sanitizing made it unparseable, keep the
                            // slimmed value rather than fall back to raw.
                            let stored_result = serde_json::from_str::<serde_json::Value>(
                                &sanitized_str,
                            )
                            .or_else(|_| {
                                serde_json::from_str::<serde_json::Value>(&slimmed_str)
                            })
                            .unwrap_or_else(|_| result_value.clone());
                            tool_calls_with_results.push(ToolCall {
                                name: name.clone(),
                                id: String::new(),
                                arguments: exec_arguments,
                                result: Some(stored_result),
                                round: Some(tool_iteration_count + 1),
                            });

                            yield AgentEvent::tool_call_end_round(&name, &display_str, succeeded, tool_iteration_count + 1);

                            tool_call_results.push((name.clone(), sanitized_str));
                        }
                        Err(e) => {
                            let mut error_msg = format!("Tool execution failed: {}", e);
                            // Weak models sometimes emit a whole `neomind ...` command or a
                            // CLI domain as the tool name. Redirect to `shell` so they recover
                            // next round instead of looping. No-op for real tool names.
                            if let Some(hint) =
                                neomind_llm_loop::tool_parser::hallucinated_tool_hint(&name)
                            {
                                error_msg.push_str(&hint);
                            }
                            let error_value = serde_json::json!({"error": error_msg});

                            tool_calls_with_results.push(ToolCall {
                                name: name.clone(),
                                id: String::new(),
                                arguments: exec_arguments,
                                result: Some(error_value.clone()),
                                round: Some(tool_iteration_count + 1),
                            });

                            yield AgentEvent::tool_call_end_round(&name, &error_msg, false, tool_iteration_count + 1);
                            tool_call_results.push((name.clone(), error_msg));
                        }
                    }
                }

                last_round_success_sigs = this_round_success_sigs;
                if !round_has_errors && round_had_recovery_success {
                    has_unrecovered_tool_failure = false;
                    recent_failed_tool_calls = 0;
                }
                // Update recently executed tools list (for multi-round context)
                all_round_tool_results.extend(tool_call_results.iter().cloned());
                for (name, _result) in &tool_call_results {
                    if !recently_executed_tools.iter().any(|n| n == name) {
                        recently_executed_tools.push_back(name.clone());
                        if recently_executed_tools.len() > 10 {
                            recently_executed_tools.pop_front();
                        }
                        tracing::debug!("Added '{}' to recently executed tools (now: {:?})", name, recently_executed_tools);
                    }
                }
                // Track actual shell commands for list-only dead end detection
                let shell_ran_this_round = tool_calls_to_execute
                    .iter()
                    .any(|tc| tc.name == "shell");
                let mut round_shell_cmds: Vec<String> = Vec::new();
                for tc in &tool_calls_to_execute {
                    if tc.name == "shell" {
                        if let Some(cmd) = tc.arguments.get("command").and_then(|v| v.as_str()) {
                            round_shell_cmds.push(cmd.to_string());
                            recently_executed_commands.push_back(cmd.to_string());
                            if recently_executed_commands.len() > 20 {
                                recently_executed_commands.pop_front();
                            }
                        }
                    }
                }

                // [loop-steering hint] Non-aborting nudge when the model keeps
                // executing similar shell commands without converging (the
                // 2026-08-17 full eval: 19/154 cases burned their whole budget
                // circling at 9–15 consecutive similar commands). The hint is
                // appended to this round's shell tool result, so the LLM sees it
                // with the next prompt. Deliberately a HINT, not a stop — chat
                // never force-aborts (by-design; hard brakes are for scheduled
                // agents only). Fires at streak 4 and every +4 after that.
                if shell_ran_this_round {
                    if let Some((key, streak)) =
                        failing_or_similar_shell_streak(&recently_executed_commands, round_has_errors)
                    {
                        let is_neomind_cli = recently_executed_commands
                            .back()
                            .is_some_and(|c| c.trim_start().starts_with("neomind "));
                        if let Some(hint) = shell_loop_hint_for_command(
                            &key,
                            streak,
                            round_has_errors,
                            is_neomind_cli,
                        ) {
                            if let Some(last_shell) = tool_call_results
                                .iter_mut()
                                .rev()
                                .find(|(n, _)| n == "shell")
                            {
                                last_shell.1.push_str(&hint);
                                tracing::info!(
                                    "[streaming] loop-steering hint injected (streak {} of '{}', errors={})",
                                    streak, key, round_has_errors
                                );
                            }
                        }
                    }
                }

                // === STATED-INTENT MISMATCH (fires once per turn) ===
                // Rounds 25-37 of the 2026-10-10 tomato-clock session
                // each SAID "Let me use the neomind dashboard
                // add-components command" while running file_write /
                // skill load instead — every other guard passed (tools
                // were called, they were not all read-only, narration
                // was not tool-less). Compare this round's narration
                // against this round's shell commands and queue the
                // directive when repetition crosses the threshold.
                {
                    let narration = remove_tool_calls_from_response(&content_before_tools);
                    super::intent::promise_tracker_step(
                        &narration,
                        &round_shell_cmds,
                        &mut promised_cmd,
                        &mut promise_rounds,
                    );
                    if !guards_disabled
                        && super::guard::should_inject_promise_directive(
                            promise_rounds,
                            promise_directive_sent,
                        )
                    {
                        if let Some(cmd) = promised_cmd.clone() {
                            promise_directive_sent = true;
                            guard_ledger.record(
                                super::guard::GuardKind::PromiseDirective,
                                super::guard::GuardOutcome::Fired,
                                tool_iteration_count + 1,
                                "repeated_promise",
                            );
                            tracing::warn!(
                                promised = %cmd,
                                rounds = promise_rounds,
                                "Stated-intent mismatch — same command promised without execution, injecting directive"
                            );
                            promise_directive_pending = Some(
                                super::intent::build_unkept_promise_directive(
                                    &cmd,
                                    promise_rounds,
                                    &narration,
                                ),
                            );
                        }
                    }
                }

                // === UNIFIED ReAct LOOP: Save results and continue ===
                // Always save assistant+tool_calls and tool results to history,
                // then let the LLM decide in the next round whether to call more tools
                // or give the final answer.

                // Check iteration limit, wall-clock budget and duplicate detection
                let wall_clock_exhausted = turn_started_at.elapsed() >= turn_wall_clock_budget;
                if wall_clock_exhausted {
                    tracing::warn!(
                        elapsed = ?turn_started_at.elapsed(),
                        budget_secs = turn_wall_clock_budget.as_secs(),
                        rounds = tool_iteration_count + 1,
                        "Turn wall-clock budget exhausted — exiting tool loop for the final summary"
                    );
                    yield AgentEvent::progress(
                        "Time budget reached — generating final response...".to_string(),
                        "summarizing",
                        0,
                    );
                }
                // Loop signal: the SAME calls returning BYTE-IDENTICAL
                // results across rounds. A verification poll whose result
                // changed (online→offline, a new metric) or any new call
                // resets the counter — exploration and verify-after-write
                // are not loops. Only repeated no-op rounds are.
                let identical_rounds = loop_progress.observe(
                    round_new_calls, &round_progress_results,
                );
                // Round 3: status-poll with changing evidence gets a timed
                // allow; identical no-progress still halts (≠ success).
                let call_fps: Vec<String> = round_progress_results
                    .iter()
                    .map(|(sig, _)| sig.clone())
                    .collect();
                let results_changed = identical_rounds == 0;
                if results_changed
                    && call_fps
                        .iter()
                        .any(|fp| crate::agent::task_continuity::looks_like_status_poll(fp))
                {
                    status_poll_progress_rounds =
                        status_poll_progress_rounds.saturating_add(1);
                }
                // Only the *current* Operation from THIS turn if it is Unknown — never
                // let a stale Unknown from a prior turn halt every subsequent read-only turn.
                let write_unknown_op = {
                    let state = internal_state.read().await;
                    let cur = state.task_state.current_operation_id.clone();
                    state
                        .task_state
                        .operation(&cur)
                        .filter(|op| {
                            op.origin_turn_id == current_turn_id
                                && op.status == crate::agent::task_continuity::OperationStatus::Unknown
                        })
                        .map(|op| op.operation_id.clone())
                };
                let progress_decision =
                    crate::agent::task_continuity::progress_loop_decision(
                        identical_rounds,
                        CHAT_IDENTICAL_ROUNDS_LIMIT,
                        &call_fps,
                        results_changed,
                        status_poll_progress_rounds,
                        write_unknown_op.as_deref(),
                    );
                let chat_repeating = matches!(
                    progress_decision,
                    crate::agent::task_continuity::ProgressDecision::HaltNoProgress { .. }
                        | crate::agent::task_continuity::ProgressDecision::InquireUnknown { .. }
                );
                if chat_repeating {
                    // G3 / Round-3 stop: write halt reason — never leave Active.
                    {
                        let mut state = internal_state.write().await;
                        let stopped = crate::agent::task_continuity::apply_progress_stop(
                            &mut state.task_state,
                            &progress_decision,
                        );
                        debug_assert!(stopped);
                        debug_assert!(matches!(
                            state.task_state.status,
                            crate::agent::task_continuity::TaskStatus::Halted { .. }
                        ));
                    }
                    tracing::warn!(
                        rounds = tool_iteration_count + 1,
                        identical_rounds,
                        new_calls = round_new_calls,
                        ?progress_decision,
                        counts_as_task_success = false,
                        "Chat tool loop / unknown-write stop — forcing final summary (halt ≠ success)"
                    );
                    let progress_msg = match progress_decision {
                        crate::agent::task_continuity::ProgressDecision::InquireUnknown { .. } => {
                            "An operation timed out with an unknown outcome — generating final response..."
                                .to_string()
                        }
                        _ => "Repeated the same calls with no new information — generating final response..."
                            .to_string(),
                    };
                    yield AgentEvent::progress(progress_msg, "summarizing", 0);
                }
                // Read-only streak force-end: the act-now directive was
                // injected and the model STILL produced another all-
                // read-only round (production 2026-11-02: 30-round
                // list/skill cycles — advisory text does not stop a
                // looping small model). End the turn instead of granting
                // another round; the forced-summary path below produces
                // the text reply, with the honesty directive attached.
                let read_only_loop_terminated = behavioral_guards
                    && !guards_disabled
                    && explore_recovery_nudged
                    && post_dead_end_read_only_rounds >= 3;
                if read_only_loop_terminated {
                    guard_ledger.record(
                        super::guard::GuardKind::ReadOnlyStreak,
                        super::guard::GuardOutcome::Fired,
                        tool_iteration_count + 1,
                        "directive_ignored_force_end",
                    );
                    tracing::warn!(
                        consecutive_read_only = post_dead_end_read_only_rounds,
                        "Read-only loop ignored the act-now directive — forcing turn end"
                    );
                    yield AgentEvent::progress(
                        "No new information after repeated read-only calls — generating final response..."
                            .to_string(),
                        "summarizing",
                        0,
                    );
                }
                // Sync dynamic `_new_operation` schema exposure after this
                // round's operations settled in TaskState (only tools with a
                // terminal Succeeded/Failed/Unknown write expose it).
                {
                    let new_op_tools = internal_state
                        .read()
                        .await
                        .task_state
                        .tools_needing_new_operation_protocol();
                    llm_interface
                        .set_new_operation_protocol_tools(new_op_tools)
                        .await;
                }

                // Tools in a batch execute concurrently. Decide progress only
                // after ALL results, independent of their emission order.
                skill_exploration.observe_round_end(
                    round_had_skill,
                    round_had_help,
                    round_had_successful_mutation,
                );
                if round_had_successful_mutation {
                    skill_exploration = super::guard::SkillExplorationBudget::default();
                }
                let guide_stalled = round_had_skill && !round_other_progress && skill_exploration.exhausted();
                let try_guide_recovery = guide_stalled && !guide_recovery_used
                    && !wall_clock_exhausted && !chat_repeating
                    && tool_iteration_count < MAX_TOOL_ITERATIONS - 1;
                if try_guide_recovery {
                    guide_recovery_used = true;
                    guide_recovery_pending = true;
                    llm_interface.clear_skill_context().await;
                    guard_ledger.record(super::guard::GuardKind::SkillRecovery,
                        super::guard::GuardOutcome::Fired, tool_iteration_count + 1,
                        "retry_without_repeated_guide_tool");
                }
                let skill_exploration_exhausted = guide_stalled && !try_guide_recovery;
                if skill_exploration_exhausted {
                    guard_ledger.record(
                        super::guard::GuardKind::SkillExploration,
                        super::guard::GuardOutcome::Fired,
                        tool_iteration_count + 1,
                        "workflow_guide_budget_exhausted",
                    );
                    yield AgentEvent::progress(
                        "Workflow-guide exploration made no further progress — generating final response...".to_string(),
                        "summarizing", 0,
                    );
                }
                let thrash_loop_terminated = behavioral_guards
                    && !guards_disabled
                    && thrash_guard.observe_round(
                        round_has_errors,
                        round_had_verified_success,
                    );
                if thrash_loop_terminated {
                    tracing::warn!(
                        rounds = tool_iteration_count + 1,
                        consecutive_failed_rounds = thrash_guard.consecutive_failed_rounds,
                        unverified_failure_streak = thrash_guard.unverified_failure_streak,
                        "Repeated tool failures without verified progress — forcing turn end"
                    );
                    yield AgentEvent::progress(
                        "Repeated tool failures without verified progress — generating final response..."
                            .to_string(),
                        "summarizing",
                        0,
                    );
                }
                let post_obs = super::turn_policy::PostToolObservation {
                    wall_clock_exhausted,
                    chat_repeating,
                    read_only_loop_terminated,
                    try_guide_recovery,
                    skill_exploration_exhausted,
                    thrash_loop_terminated,
                    iteration_at_cap: tool_iteration_count >= MAX_TOOL_ITERATIONS - 1,
                };
                let post_decision = super::turn_policy::decide_post_tool(&post_obs);
                let force_summary = matches!(
                    post_decision,
                    super::turn_policy::NextAction::FinalizeWithSummary { .. }
                );
                let should_continue = !force_summary;
                // Pre-exhaustion action-exit hint: if the user asked for a
                // concrete mutation and the matching domain guide is already
                // in context, emit one lightweight reminder before the
                // exploration budget exhausts (helps break `skill ↔ --help`
                // stalls without modifying the system prompt).
                if should_continue && !try_guide_recovery {
                    if let Some(hint) = skill_exploration.action_exit_hint(
                        &user_message,
                        &successful_mutations,
                        no_execution_requested,
                    ) {
                        guard_ledger.record(
                            super::guard::GuardKind::SkillActionExitHint,
                            super::guard::GuardOutcome::Fired,
                            tool_iteration_count + 1,
                            "guide_loaded_exit_to_action",
                        );
                        skill_action_exit_hint_pending = Some(hint);
                    }
                }
                // === Save assistant message with tool_calls BEFORE tool results ===
                let response_to_save = if content_before_tools.is_empty() {
                    String::new()
                } else {
                    neomind_llm_loop::narration_guard::trim_repetitive_loop_tail(
                        &remove_tool_calls_from_response(&content_before_tools),
                    )
                };
                let initial_msg = if !thinking_content.is_empty() {
                    let cleaned_thinking = cleanup_thinking_content(&thinking_content);
                    AgentMessage::assistant_with_tools_and_thinking(
                        &response_to_save,
                        tool_calls_with_results.clone(),
                        &cleaned_thinking,
                    )
                    .with_raw_thinking(&thinking_content)
                } else {
                    AgentMessage::assistant_with_tools(&response_to_save, tool_calls_with_results.clone())
                };
                tracing::debug!("[streaming] Saving assistant message with {} tool_calls (round {})",
                    initial_msg.tool_calls.as_ref().map_or(0, |c| c.len()), tool_iteration_count + 1);
                {
                    let mut state = internal_state.write().await;
                    if let Some(prev) = transient_guard_assistant.take() {
                        state.pop_trailing_transient_assistant(&prev);
                    }
                    state.push_message(initial_msg);
                }

                // Save ALL tool results (including `skill`) as `tool` messages in
                // conversation history. Mid-turn `skill(load)` no longer mutates
                // the system prompt, keeping the KV-prefix cache byte-identical
                // across ReAct rounds within a turn.
                {
                    let mut state = internal_state.write().await;
                    for (tool_name, result_str) in &tool_call_results {
                        let tool_result_msg = AgentMessage::tool_result(tool_name, result_str);
                        state.push_message(tool_result_msg);
                    }
                }

                // NOTE: Mid-task compaction removed — build_context_window_with_config
                // (called above at each round) already handles LLM context trimming
                // without modifying the stored history. In-place compaction caused
                // persisted history to shrink after session switch (messages permanently
                // lost when compact_memory_mid_task modified state.memory).

                // If we should continue the ReAct loop, save round state and loop back
                if should_continue {
                    tool_iteration_count += 1;

                    // Save per-round thinking and content for persistence
                    let round_num = tool_iteration_count as u32;
                    if !thinking_content.is_empty() {
                        round_thinking_map.insert(round_num, thinking_content.clone());
                        all_rounds_thinking.push_str(&thinking_content);
                    }
                    if !content_before_tools.is_empty() {
                        let cleaned = remove_tool_calls_from_response(&content_before_tools);
                        let cleaned = cleaned.trim()
                            .trim_start_matches("```json").trim_start_matches("```")
                            .trim();
                        if !cleaned.is_empty() {
                            let is_loop = neomind_llm_loop::narration_guard::is_repetitive_output_loop(cleaned);
                            let sanitized = neomind_llm_loop::narration_guard::trim_repetitive_loop_tail(cleaned);
                            if is_loop && sanitized != cleaned {
                                yield AgentEvent::TransientIntermediateEnd;
                                if !sanitized.trim().is_empty() {
                                    yield AgentEvent::content(sanitized.clone());
                                }
                            }
                            if !sanitized.trim().is_empty() {
                                round_contents_map.insert(round_num, sanitized);
                            }
                        }
                    }

                    tool_calls_detected = false;
                    tool_calls.clear();
                    content_before_tools.clear();
                    thinking_content.clear();
                    last_round_had_failed_tool_call = round_has_errors;

                    yield AgentEvent::IntermediateEnd;
                    continue 'multi_round_loop;
                }

                // === LOOP END: iteration limit or duplicate detected ===
                // The LLM will see tool results in history on the next turn.
                // Save final round thinking for persistence.
                let last_round = (tool_iteration_count + 1) as u32;
                if !thinking_content.is_empty() {
                    let cleaned = cleanup_thinking_content(&thinking_content);
                    round_thinking_map.insert(last_round, cleaned.clone());
                    all_rounds_thinking.push_str(&cleaned);
                }

                // Convert round maps to serde_json::Value for AgentMessage
                let round_thinking_val = if !round_thinking_map.is_empty() {
                    Some(serde_json::to_value(&round_thinking_map).unwrap_or(serde_json::Value::Null))
                } else {
                    None
                };
                let round_contents_val = if !round_contents_map.is_empty() {
                    Some(serde_json::to_value(&round_contents_map).unwrap_or(serde_json::Value::Null))
                } else {
                    None
                };

                // Fallback: try a summary call when the last round had errors,
                // OR when LLM didn't produce content before tools.
                // Without tool definitions, the model must output text instead of more tool calls.
                let deduped_results = deduplicate_tool_results(&all_round_tool_results);
                // Only the LAST round's structured outcome decides the
                // summary prompt. Payload words ("error"/"invalid" as
                // device field names) are not failures; scanning all-round
                // text misclassified 30 successful reads as tool errors.
                let last_round_has_errors = round_has_errors;
                // The preamble "Let me check..." is NOT a final answer.
                // Force summary when tool errors exist, regardless of content_before_tools.
                // Chars, not bytes: `.len()` counted ~3 bytes per CJK
                // char, so a 100-char Chinese preamble (300 bytes) read
                // as a substantial answer and skipped the forced summary.
                let content_is_preamble =
                    content_before_tools.trim().chars().count() < 200;

                if force_summary || content_before_tools.is_empty() || (last_round_has_errors && content_is_preamble) {

                    // Notify user that we're generating a final response
                    if last_round_has_errors {
                        yield AgentEvent::progress(
                            "Generating final response...".to_string(),
                            "summarizing",
                            0,
                        );
                    }

                    let mut final_content = String::new();
                    // Build compact history for the summary call. Even when the
                    // guide-exploration budget is exhausted the summary still
                    // sees this turn's (masked/compacted) tool results, so the
                    // reply can report what was actually found instead of being
                    // generated from the bare user message alone.
                    if skill_exploration_exhausted {
                        llm_interface.clear_skill_context().await;
                    }
                    let summary_history: Vec<neomind_core::Message> = {
                        let mut state_guard = internal_state.write().await;
                        let (compacted, _) = turn_context.build_for_llm_with_masking(&mut state_guard, effective_max, &llm_interface);
                        compacted.iter().map(|msg| msg.to_core()).collect()
                    };

                    // Detect whether tool results contain errors to tailor the prompt
                    let has_errors = last_round_has_errors;

                    let summary_base = if skill_exploration_exhausted {
                        super::guard::guide_exploration_brief()
                    } else if force_summary {
                        super::guard::forced_summary_prompt()
                    } else if has_errors {
                        "Some tool calls above returned errors. If the user's question can \
                        already be answered from the successful results, answer it now. \
                        Otherwise explain the failure in plain language and suggest what the \
                        user can do. Do NOT output any tool calls — give a direct text response."
                    } else {
                        "Based on the tool execution results in the conversation above, \
                        answer the user's question concisely. Do NOT output any tool calls. \
                        If information that ONLY the user can provide is missing, ask ONE \
                        concise clarifying question instead of guessing."
                    };
                    let summary_fact_block = if skill_exploration_exhausted {
                        None
                    } else {
                        internal_state
                            .read()
                            .await
                            .task_state
                            .build_summary_goal_status_fact_block(
                                current_turn_id,
                                has_unrecovered_tool_failure || has_errors,
                            )
                    };
                    let summary_prompt = match summary_fact_block {
                        Some(block) => format!("{summary_base}\n\n{block}"),
                        None => summary_base.to_string(),
                    };

                    let summary_result = llm_interface.chat_stream_summary_for_task(
                        &user_message,
                        &summary_prompt,
                        &summary_history,
                    ).await;

                    let mut summary_emitted_transient = false;
                    let mut pending_ws = String::new();
                    let needs_summary_transient_reset = !content_before_tools.is_empty();
                    let mut summary_last_loop_bytes = 0usize;
                    let mut summary_loop_aborted = false;

                    match summary_result {
                        Ok(stream) => {
                            let mut pin = Box::pin(stream);
                            while let Some(chunk) =
                                next_chunk_or_timeout(&mut pin, safeguards.max_stream_duration).await
                            {
                                match chunk {
                                    Ok((text, is_thinking)) => {
                                        if !is_thinking {
                                            final_content.push_str(&text);
                                            if !skill_exploration_exhausted {
                                                if !summary_emitted_transient {
                                                    pending_ws.push_str(&text);
                                                    if !pending_ws.trim().is_empty() {
                                                        if needs_summary_transient_reset {
                                                            yield AgentEvent::TransientIntermediateEnd;
                                                        }
                                                        summary_emitted_transient = true;
                                                        yield AgentEvent::content(std::mem::take(&mut pending_ws));
                                                    }
                                                } else {
                                                    yield AgentEvent::content(text);
                                                }
                                            }
                                            if final_content.len() >= 256
                                                && final_content.len().saturating_sub(summary_last_loop_bytes) >= 96
                                            {
                                                summary_last_loop_bytes = final_content.len();
                                                if neomind_llm_loop::narration_guard::is_repetitive_output_loop(&final_content) {
                                                    tracing::warn!("Mid-stream repetitive loop detected in tool-phase summary — aborting early");
                                                    summary_loop_aborted = true;
                                                    break;
                                                }
                                            }
                                        }
                                    }
                                    Err(e) => {
                                        tracing::error!("Summary stream error: {}", e);
                                        break;
                                    }
                                }
                            }
                        }
                        Err(e) => {
                            tracing::error!("Summary call failed: {}", e);
                        }
                    }

                    if skill_exploration_exhausted {
                        // Validate before display; the fallback is a last resort,
                        // not the normal wording of every guarded turn.
                        let cleaned_raw = remove_tool_calls_from_response(&final_content);
                        let cleaned = if summary_loop_aborted {
                            neomind_llm_loop::narration_guard::trim_repetitive_loop_tail_aborted(
                                &cleaned_raw,
                            )
                        } else {
                            neomind_llm_loop::narration_guard::trim_repetitive_loop_tail(
                                &cleaned_raw,
                            )
                        };
                        final_content = if super::guard::usable_exploration_reply(&cleaned) {
                            cleaned
                        } else {
                            super::guard::guide_exploration_reply(&user_message).to_string()
                        };
                        if needs_summary_transient_reset {
                            yield AgentEvent::TransientIntermediateEnd;
                        }
                        yield AgentEvent::content(final_content.clone());
                    } else {
                        let cleaned_raw = remove_tool_calls_from_response(&final_content);
                        let cleaned_final = if summary_loop_aborted {
                            neomind_llm_loop::narration_guard::trim_repetitive_loop_tail_aborted(
                                &cleaned_raw,
                            )
                        } else {
                            neomind_llm_loop::narration_guard::trim_repetitive_loop_tail(
                                &cleaned_raw,
                            )
                        };
                        if cleaned_final.trim().is_empty() {
                            final_content = format_tool_results(&deduped_results);
                            tracing::info!(
                                "Summary call produced empty content, using formatted tool results ({} chars)",
                                final_content.len()
                            );
                            if needs_summary_transient_reset || summary_emitted_transient {
                                yield AgentEvent::TransientIntermediateEnd;
                            }
                            yield AgentEvent::content(final_content.clone());
                        } else if summary_loop_aborted
                            || cleaned_final != final_content.trim()
                            || !summary_emitted_transient
                        {
                            if needs_summary_transient_reset || summary_emitted_transient {
                                yield AgentEvent::TransientIntermediateEnd;
                            }
                            yield AgentEvent::content(cleaned_final.clone());
                            final_content = cleaned_final;
                        } else {
                            final_content = cleaned_final;
                        }
                        tracing::info!(
                            "Summary call succeeded ({} chars)",
                            final_content.len()
                        );
                    }

                    // Save as assistant message with round metadata
                    let mut final_msg = AgentMessage::assistant(&final_content);
                    final_msg.thinking = if all_rounds_thinking.is_empty() { None } else { Some(all_rounds_thinking.clone()) };
                    final_msg.round_thinking = round_thinking_val;
                    final_msg.round_contents = round_contents_val;
                    let mut state = internal_state.write().await;
                    if let Some(prev) = transient_guard_assistant.take() {
                        state.pop_trailing_transient_assistant(&prev);
                    }
                    state.register_response(&final_content);
                    state.push_message(final_msg);
                } else {
                    // LLM produced some content before tools in this last round
                    // Clean and save it as the final response
                    let cleaned_content = neomind_llm_loop::narration_guard::trim_repetitive_loop_tail(
                        &remove_tool_calls_from_response(&content_before_tools),
                    );
                    let mut final_msg = AgentMessage::assistant(&cleaned_content);
                    final_msg.thinking = if all_rounds_thinking.is_empty() { None } else { Some(all_rounds_thinking.clone()) };
                    final_msg.round_thinking = round_thinking_val;
                    final_msg.round_contents = round_contents_val;
                    let mut state = internal_state.write().await;
                    if let Some(prev) = transient_guard_assistant.take() {
                        state.pop_trailing_transient_assistant(&prev);
                    }
                    state.register_response(&cleaned_content);
                    state.push_message(final_msg);
                }

                tracing::debug!("ReAct loop completed after {} tool iterations", tool_iteration_count + 1);
            } else {
                // No tool calls - save response directly.
                // Nudge effectiveness: the retried round STILL did not act.
                if round_is_nudge {
                    guard_ledger.record(
                        super::guard::GuardKind::NarrationNudgeOutcome,
                        super::guard::GuardOutcome::Skipped,
                        tool_iteration_count + 1,
                        "no_tool_call_in_nudge_round",
                    );
                }
                let mut raw_response = buffer.clone();

                // === NARRATION-COLLAPSE / FORESHADOW CONTINUE ===
                // The model promised an action in words but emitted no tool
                // call. Intercept BEFORE the final-save path: record what it
                // said, continue once, and run another round.
                //
                // Two gates share the same recovery round:
                //   1. opt-in `behavioral_guards` narration nudge (full suite)
                //   2. NM-250 foreshadow continue — default chat policy
                //      (`behavioral_guards` off): this round ended
                //      foreshadow-only → exactly one bounded continue,
                //      even if earlier rounds already searched/listed.
                //      Does NOT enable list-only coercion / explore recovery.
                let is_narration_reply =
                    crate::agent::is_narration_without_action(&raw_response);
                let turn_budget = super::turn_policy::TurnBudget {
                    iteration: tool_iteration_count,
                    max_iterations: MAX_TOOL_ITERATIONS,
                    wall_clock_exhausted: turn_started_at.elapsed() >= turn_wall_clock_budget,
                    truncation_retries,
                    max_truncation_retries: 1,
                    narration_nudges,
                    max_narration_nudges: NARRATION_NUDGE_MAX,
                    foreshadow_continues,
                    max_foreshadow_continues: FORESHADOW_CONTINUE_MAX,
                    consecutive_foreshadow_stalls,
                    device_onboarding_redirects,
                    max_device_onboarding_redirects: DEVICE_ONBOARDING_REDIRECT_MAX,
                    agent_conclusion_redirect_sent,
                    forced_continue_max: FORCED_CONTINUE_MAX,
                };
                let cmds_for_redirect: Vec<&str> =
                    recently_executed_commands.iter().map(|s| s.as_str()).collect();
                let not_found_pause = crate::tool_graph::is_enabled()
                    && tool_graph_bb.has_not_found()
                    && successful_mutations.is_empty();
                let ambiguous_pause = crate::tool_graph::is_enabled()
                    && tool_graph_bb.ambiguous_write_turn
                    && successful_mutations.is_empty();
                let finalize_pause_allowed = ambiguous_pause || not_found_pause;
                let redirect_prompt = if guards_disabled
                    || finalize_pause_allowed
                    || turn_budget.turn_end_forced_used() >= FORCED_CONTINUE_MAX
                {
                    None
                } else {
                    build_agent_conclusion_redirect_with_results(
                        &user_message,
                        &cmds_for_redirect,
                        &all_round_tool_results,
                    )
                };
                let onboarding_prompt = if guards_disabled
                    || finalize_pause_allowed
                    || (crate::tool_graph::is_enabled()
                        && (tool_graph_bb.completed_nodes.contains("device:drafts:list")
                            || tool_graph_bb.ambiguous_write_turn))
                    || turn_budget.turn_end_forced_used() >= FORCED_CONTINUE_MAX
                {
                    None
                } else {
                    build_device_onboarding_redirect(&user_message, &cmds_for_redirect)
                };
                let has_shell_tool = llm_interface
                    .get_tool_definitions()
                    .await
                    .iter()
                    .any(|t| t.name == "shell");
                let native_tools = llm_interface.supports_native_tools().await;
                let policy_cfg = super::turn_policy::GuardPolicy {
                    behavioral_guards,
                    guards_disabled,
                    no_execution_requested,
                    greeting_input,
                    native_tools,
                    prefers_chinese: session_prefers_chinese,
                    task_state_primary_signal: true,
                };
                let trimmed_reply = raw_response.trim();
                let (ts_active_unfinished, ts_unknown_current, clear_stale_progress_loop) = {
                    let st = internal_state.read().await;
                    let has_active_op_in_turn = st.task_state.operations.iter().any(|op| {
                        op.origin_turn_id == current_turn_id
                            && matches!(
                                op.status,
                                crate::agent::task_continuity::OperationStatus::Prepared
                                    | crate::agent::task_continuity::OperationStatus::Running
                            )
                    });
                    let cur_op_id = st.task_state.current_operation_id.as_str();
                    let unknown = st.task_state.operation(cur_op_id).is_some_and(|op| {
                        op.origin_turn_id == current_turn_id
                            && op.status == crate::agent::task_continuity::OperationStatus::Unknown
                    });
                    // On a Continue follow-up turn, the carried-over Unknown op
                    // from an earlier turn must retain its `InquireUnknown`
                    // next_action rather than being pruned as stale.
                    let has_unresolved_unknown_op = st.task_state.operation(cur_op_id).is_some_and(
                        |op| op.status == crate::agent::task_continuity::OperationStatus::Unknown,
                    );
                    let mut stale = false;
                    let next_action_unfinished = st.task_state.next_action.as_ref().is_some_and(|next| {
                        stale = next.source == "progress_loop"
                            && !has_unresolved_unknown_op
                            && (!successful_mutations.is_empty()
                                || !is_narration_reply
                                || has_unrecovered_tool_failure);
                        !stale
                    });
                    let active = st.task_state.status == crate::agent::task_continuity::TaskStatus::Active
                        && (next_action_unfinished || has_active_op_in_turn);
                    (active, unknown, stale)
                };
                if clear_stale_progress_loop {
                    let mut st = internal_state.write().await;
                    if st
                        .task_state
                        .next_action
                        .as_ref()
                        .is_some_and(|n| n.source == "progress_loop")
                    {
                        st.task_state.next_action = None;
                    }
                }
                let is_clarifying_q = trimmed_reply.ends_with('?') || trimmed_reply.ends_with('？');
                let clarify_pause_allowed =
                    not_found_pause || (ambiguous_pause && is_clarifying_q);
                let undelivered_action = !guards_disabled
                    && !no_execution_requested
                    && !greeting_input
                    && !is_clarifying_q
                    && !clarify_pause_allowed
                    && !last_round_had_failed_tool_call
                    && trimmed_reply.chars().count() < 260
                    && super::intent::is_action_undelivered_with_results(
                        &user_message,
                        &cmds_for_redirect,
                        &successful_mutations,
                        &all_round_tool_results,
                    );
                let task_view = super::turn_policy::TaskStateView {
                    has_active_unfinished_op: !no_execution_requested
                        && !greeting_input
                        && !is_clarifying_q
                        && !finalize_pause_allowed
                        && (ts_active_unfinished || undelivered_action),
                    has_successful_mutations: !successful_mutations.is_empty(),
                    any_failed_tool_call: has_unrecovered_tool_failure,
                    failed_tool_calls: recent_failed_tool_calls,
                    has_unknown_current_op: ts_unknown_current,
                };
                let no_tool_obs = super::turn_policy::NoToolObservation {
                    is_narration_reply,
                    is_degenerate_output: is_degenerate_final_output(&raw_response),
                    is_repetitive_loop: stream_loop_aborted
                        || neomind_llm_loop::narration_guard::is_repetitive_output_loop(
                            &raw_response,
                        ),
                    round_is_nudge,
                    has_saved_nudge_narration: nudge_saved_narration
                        .as_deref()
                        .is_some_and(|s| !s.trim().is_empty()),
                    has_shell_tool,
                    reply_chars: trimmed_reply.chars().count(),
                    conclusion_redirect_prompt: redirect_prompt,
                    onboarding_redirect_prompt: onboarding_prompt,
                    search_breaker_tripped: web_search_tracker.lock().unwrap().tripped,
                };
                let decision = super::turn_policy::decide_no_tool(
                    &no_tool_obs,
                    &turn_budget,
                    &task_view,
                    &policy_cfg,
                    &user_message,
                    &raw_response,
                );
                let mut post_mutation_summary_requested = false;
                let mut label_allowed_from_policy = false;

                // Record ledger events except DegenerateRestore/NarrationLabel if a
                // restore triggers a fresh label evaluation on the restored text below.
                let is_restore = matches!(
                    decision.action,
                    super::turn_policy::NextAction::RestoreDegenerateNudge
                );
                for (kind, outcome, reason) in &decision.ledger_events {
                    if is_restore && matches!(kind, super::guard::GuardKind::NarrationLabel) {
                        continue;
                    }
                    if matches!(kind, super::guard::GuardKind::NarrationLabel)
                        && *outcome == super::guard::GuardOutcome::Fired
                    {
                        label_allowed_from_policy = true;
                    }
                    guard_ledger.record(*kind, *outcome, tool_iteration_count + 1, reason);
                }

                match decision.action {
                    super::turn_policy::NextAction::ForceToolRound {
                        kind,
                        tool_choice,
                        directive,
                        reason: _,
                        save_as_nudge_source,
                    } => {
                        let (progress_msg, log_msg) = match kind {
                            super::guard::GuardKind::AgentConclusionRedirect => {
                                agent_conclusion_redirect_sent = true;
                                agent_conclusion_redirect_pending = Some(directive);
                                (
                                    "Retrying — agent conclusion not read yet...",
                                    "Agent status answer without conclusion — bounded redirect once",
                                )
                            }
                            super::guard::GuardKind::DeviceOnboardingRedirect => {
                                device_onboarding_redirects += 1;
                                device_onboarding_redirect_pending = Some(directive);
                                (
                                    "Retrying — device not created yet...",
                                    "Guided onboarding answer without create — bounded redirect once",
                                )
                            }
                            super::guard::GuardKind::ForeshadowContinue => {
                                foreshadow_continues += 1;
                                consecutive_foreshadow_stalls += 1;
                                narration_nudge_pending = Some(directive);
                                (
                                    "Retrying — promised action was not executed...",
                                    "Foreshadow without tool — bounded foreshadow continue",
                                )
                            }
                            _ => {
                                narration_nudges += 1;
                                narration_nudge_pending = Some(directive);
                                (
                                    "Retrying — promised action was not executed...",
                                    "Narration without tool call — nudging once",
                                )
                            }
                        };
                        tracing::info!(
                            round = tool_iteration_count + 1,
                            chars = raw_response.chars().count(),
                            "{log_msg}"
                        );
                        yield AgentEvent::progress(
                            progress_msg.to_string(),
                            "executing",
                            0,
                        );
                        let said =
                            neomind_llm_loop::narration_guard::sanitize_repetitive_loop_for_history(
                                &remove_tool_calls_from_response(&raw_response),
                            );
                        if save_as_nudge_source {
                            nudge_saved_narration = Some(said.clone());
                        }
                        {
                            let mut state = internal_state.write().await;
                            if let Some(prev) = transient_guard_assistant.take() {
                                state.pop_trailing_transient_assistant(&prev);
                            }
                            state.push_message(AgentMessage::assistant(&said));
                        }
                        transient_guard_assistant = Some(said);
                        tool_iteration_count += 1;
                        forced_tool_choice_pending = tool_choice;
                        yield AgentEvent::TransientIntermediateEnd;
                        continue 'multi_round_loop;
                    }
                    super::turn_policy::NextAction::RestoreDegenerateNudge => {
                        if let Some(restored) = nudge_saved_narration.take() {
                            if restored.trim().is_empty() {
                                tracing::warn!(
                                    "Post-nudge round degenerated, but the saved narration cleaned to empty — falling through to the retry path"
                                );
                            } else {
                                tracing::warn!(
                                    restored_chars = restored.chars().count(),
                                    degenerate_chars = raw_response.chars().count(),
                                    "Post-nudge round degenerated to an empty JSON container — restoring the pre-nudge narration as the final reply"
                                );
                                raw_response = restored.clone();
                                if yielded_up_to > 0 {
                                    yield AgentEvent::TransientIntermediateEnd;
                                }
                                yield AgentEvent::content(restored);
                                yielded_up_to = buffer.len();
                            }
                        }
                        let label_narration =
                            crate::agent::is_narration_without_action(&raw_response);
                        label_allowed_from_policy = !guards_disabled
                            && super::guard::should_label_narration(
                                label_narration,
                                no_execution_requested,
                                greeting_input,
                            );
                        if label_narration {
                            guard_ledger.record(
                                super::guard::GuardKind::NarrationLabel,
                                if label_allowed_from_policy {
                                    super::guard::GuardOutcome::Fired
                                } else {
                                    super::guard::GuardOutcome::Suppressed
                                },
                                tool_iteration_count + 1,
                                if label_allowed_from_policy {
                                    "turn_ends_on_promise"
                                } else if guards_disabled {
                                    "guard_mode_off"
                                } else if no_execution_requested {
                                    "plan_only"
                                } else {
                                    "greeting_input"
                                },
                            );
                        }
                        post_mutation_summary_requested =
                            label_allowed_from_policy && !successful_mutations.is_empty();
                    }
                    super::turn_policy::NextAction::FinalizeWithSummary {
                        reason: super::turn_policy::FinalizeReason::PostMutationSummary,
                    } => {
                        post_mutation_summary_requested = true;
                    }
                    _ => {}
                }
                let label_allowed = label_allowed_from_policy;
                let mut recovered_foreshadow_via_summary = false;
                if post_mutation_summary_requested {
                    let summary_base = if crate::agent::text_prefers_chinese(&user_message) {
                        "工具调用阶段已结束。请严格基于上方已执行的工具结果，直接用中文简明总结已经完成的操作、关键返回数据，以及尚未验证或未完成的部分。不要承诺后续工具调用，也不要输出 JSON 或工具调用。"
                    } else {
                        "Tool execution has ended. Based strictly on the tool results already in the conversation above, concisely summarize what succeeded, the key returned data, and anything still unverified. Do NOT promise further tool calls or output JSON."
                    };
                    let fact_block = internal_state
                        .read()
                        .await
                        .task_state
                        .build_summary_goal_status_fact_block(
                            current_turn_id,
                            has_unrecovered_tool_failure,
                        );
                    let summary_prompt = match fact_block {
                        Some(block) => format!("{summary_base}\n\n{block}"),
                        None => summary_base.to_string(),
                    };
                    if let Ok((cleaned, _)) = collect_tool_free_summary(
                        &llm_interface,
                        &internal_state,
                        &turn_context,
                        effective_max,
                        8,
                        &user_message,
                        &summary_prompt,
                        &mut transient_guard_assistant,
                    )
                    .await
                    {
                        if !cleaned.trim().is_empty()
                            && !crate::agent::is_narration_without_action(&cleaned)
                        {
                            tracing::info!(
                                chars = cleaned.chars().count(),
                                mutations = successful_mutations.len(),
                                "Foreshadow stall after completed mutations recovered via tool-free summary"
                            );
                            yield AgentEvent::TransientIntermediateEnd;
                            raw_response = cleaned.clone();
                            buffer = cleaned.clone();
                            yielded_up_to = buffer.len();
                            yield AgentEvent::content(cleaned);
                            recovered_foreshadow_via_summary = true;
                            stream_loop_aborted = false;
                            incomplete_tool_json = false;
                        }
                    }
                }
                if label_allowed && !recovered_foreshadow_via_summary {
                    // NM-250: after the foreshadow continue already spent
                    // its one shot (or default chat ends foreshadow-only
                    // without asking the user to type 继续), prefer an
                    // honest "no result" note. Opt-in behavioural path
                    // keeps the legacy "Send continue" progress report.
                    let used_foreshadow_continue = foreshadow_continues > 0;
                    let default_chat_foreshadow_end =
                        !behavioral_guards && is_narration_reply;
                    let note = if used_foreshadow_continue || default_chat_foreshadow_end
                    {
                        tracing::warn!(
                            round = tool_iteration_count + 1,
                            foreshadow_continues,
                            "Turn ending on foreshadow without a result — appending no-result note"
                        );
                        super::guard::foreshadow_no_result_note(&user_message)
                    } else {
                        tracing::warn!(
                            round = tool_iteration_count + 1,
                            nudges = narration_nudges,
                            "Turn ending on an action promise with guard budget spent — appending progress note"
                        );
                        // English only (decision 2026-10-10) — one fixed
                        // language, locale-independent.
                        "The turn ended here (guard budget spent): the reply above is a progress report, not a completed result — the promised next step did NOT run. Send \"continue\" to resume from this point.".to_string()
                    };
                    yield AgentEvent::system_note(note.clone());
                    turn_system_notes.push(note);
                } else if !guards_disabled
                    && (!label_allowed || recovered_foreshadow_via_summary)
                    && !clarify_pause_allowed
                {
                    // === TURN-END ACTION-COMPLETENESS NOTE ===
                    // Live incident: a 400s turn ended with the requested
                    // "add to dashboard" NEVER executed (files written,
                    // install/add-components skipped) while the summary
                    // (>500 chars, so the promise guard's cap exempted it)
                    // framed the task as done. A follow-up run then ended
                    // with the action ATTEMPTED but every mutation FAILING
                    // — "a command ran" was not enough. Round 7 added the
                    // third shape: a DIFFERENT domain's mutation succeeded
                    // (widget create) while the requested one never ran.
                    // The predicate is now "no successful mutation
                    // DELIVERS the requested (domain, action)".
                    let cmds: Vec<&str> =
                        recently_executed_commands.iter().map(|s| s.as_str()).collect();
                    if let Some(note) =
                        super::intent::build_incomplete_action_note_with_results(
                            &user_message,
                            &cmds,
                            &successful_mutations,
                            &all_round_tool_results,
                        )
                    {
                        guard_ledger.record(
                            super::guard::GuardKind::IncompleteActionNote,
                            super::guard::GuardOutcome::Fired,
                            tool_iteration_count + 1,
                            "requested_action_not_delivered",
                        );
                        tracing::warn!(
                            "Turn ending with the requested ACTION never executed — appending completeness note"
                        );
                        yield AgentEvent::system_note(note.clone());
                        turn_system_notes.push(note);
                    }
                }

                // `buffer` holds *every* streamed chunk for this round and is the
                // complete response. `content_before_tools` is only ever assigned
                // the slice of content sitting in front of a suspected tool-call
                // by the `might_be_json_start` hold-back heuristic — so when the
                // model's answer quotes a JSON payload mid-text (e.g. a push log
                // echoed as `{"source_id": ...}` inside a markdown table cell),
                // that heuristic leaves a stale fragment behind (e.g. `":`) while
                // the real summary lives on in `buffer`. Trusting the fragment
                // over `buffer` here corrupted those summaries. Since no tool
                // call was detected this round, nothing needs excluding — use the
                // full buffer. Any residual tool-call JSON is stripped below by
                // remove_tool_calls_from_response.

                // === RECOVERY: Incomplete tool call JSON ===
                // LLM stopped mid-tool-call (e.g. backend token limit).
                // Use summary call to explain the situation and guide the user.
                if incomplete_tool_json {
                    tracing::info!(
                        round = tool_iteration_count + 1,
                        "Triggering summary for incomplete tool call JSON"
                    );
                    yield AgentEvent::progress(
                        "Generating response from partial results...".to_string(),
                        "summarizing",
                        0,
                    );

                    let summary_history: Vec<neomind_core::Message> = {
                        let mut state_guard = internal_state.write().await;
                        let (compacted, _) = turn_context.build_for_llm_with_masking(&mut state_guard, effective_max, &llm_interface);
                        compacted.iter().map(|msg| msg.to_core()).collect()
                    };

                    let deduped_results = deduplicate_tool_results(&all_round_tool_results);
                    let summary_prompt = if deduped_results.is_empty() {
                        "The previous tool call was interrupted mid-execution. \
                         Summarize what you were trying to do and ask the user \
                         if they want you to continue. \
                         Do NOT output any tool calls — give a direct text response. \
                         Speak directly to the user; never quote internal task-state headers, tool rules, or meta-notes."
                    } else {
                        "Based on the tool execution results gathered so far, \
                         provide a concise summary of what was accomplished. \
                         If the task is incomplete, explain what still needs to be done \
                         and ask the user if they want to continue. \
                         Do NOT output any tool calls — give a direct text response. \
                         Speak directly to the user; never quote internal task-state headers, tool rules, or meta-notes."
                    };

                    let summary_result = llm_interface.chat_stream_summary_for_task(
                        &user_message,
                        summary_prompt,
                        &summary_history,
                    ).await;

                    match summary_result {
                        Ok(stream) => {
                            let mut summary_content = String::new();
                            let mut emitted_transient_reset = false;
                            let mut pending_ws = String::new();
                            let mut loop_check_bytes = 0usize;
                            let mut summary_loop_aborted = false;
                            let needs_transient_reset = !raw_response.is_empty()
                                || stream_loop_aborted
                                || yielded_up_to > 0;
                            let mut pin = Box::pin(stream);
                            while let Some(chunk) =
                                next_chunk_or_timeout(&mut pin, safeguards.max_stream_duration).await
                            {
                                match chunk {
                                    Ok((text, is_thinking)) => {
                                        if !is_thinking {
                                            summary_content.push_str(&text);
                                            if !emitted_transient_reset {
                                                pending_ws.push_str(&text);
                                                if !pending_ws.trim().is_empty() {
                                                    if needs_transient_reset {
                                                        yield AgentEvent::TransientIntermediateEnd;
                                                    }
                                                    emitted_transient_reset = true;
                                                    yield AgentEvent::content(std::mem::take(&mut pending_ws));
                                                }
                                            } else {
                                                yield AgentEvent::content(text);
                                            }
                                            if summary_content.len() >= 256
                                                && summary_content.len().saturating_sub(loop_check_bytes) >= 96
                                            {
                                                loop_check_bytes = summary_content.len();
                                                if neomind_llm_loop::narration_guard::is_repetitive_output_loop(&summary_content) {
                                                    tracing::warn!("Mid-stream repetitive loop detected in incomplete_tool_json summary — aborting early");
                                                    summary_loop_aborted = true;
                                                    break;
                                                }
                                            }
                                        }
                                    }
                                    Err(e) => {
                                        tracing::error!("Incomplete JSON summary stream error: {}", e);
                                        break;
                                    }
                                }
                            }
                            if !summary_content.trim().is_empty() {
                                let cleaned_raw = remove_tool_calls_from_response(&summary_content);
                                let cleaned_summary = if summary_loop_aborted {
                                    neomind_llm_loop::narration_guard::trim_repetitive_loop_tail_aborted(
                                        &cleaned_raw,
                                    )
                                } else {
                                    neomind_llm_loop::narration_guard::trim_repetitive_loop_tail(
                                        &cleaned_raw,
                                    )
                                };
                                if cleaned_summary.trim().is_empty() {
                                    if needs_transient_reset || emitted_transient_reset {
                                        yield AgentEvent::TransientIntermediateEnd;
                                    }
                                    raw_response.clear();
                                    recovered_foreshadow_via_summary = false;
                                } else if summary_loop_aborted
                                    || cleaned_summary != summary_content.trim()
                                    || !emitted_transient_reset
                                {
                                    if needs_transient_reset || emitted_transient_reset {
                                        yield AgentEvent::TransientIntermediateEnd;
                                    }
                                    yield AgentEvent::content(cleaned_summary.clone());
                                    yielded_up_to = buffer.len();
                                    raw_response = cleaned_summary;
                                    recovered_foreshadow_via_summary =
                                        !neomind_llm_loop::narration_guard::is_repetitive_output_loop(&raw_response);
                                    if recovered_foreshadow_via_summary {
                                        stream_loop_aborted = false;
                                    }
                                } else {
                                    yielded_up_to = buffer.len();
                                    raw_response = cleaned_summary;
                                    recovered_foreshadow_via_summary =
                                        !neomind_llm_loop::narration_guard::is_repetitive_output_loop(&raw_response);
                                    if recovered_foreshadow_via_summary {
                                        stream_loop_aborted = false;
                                    }
                                }
                            }
                        }
                        Err(e) => {
                            tracing::error!("Incomplete JSON summary call failed: {}", e);
                        }
                    }
                }

                if (stream_loop_aborted
                    || neomind_llm_loop::narration_guard::is_repetitive_output_loop(&raw_response))
                    && !recovered_foreshadow_via_summary
                {
                    let cleaned_raw = remove_tool_calls_from_response(&raw_response);
                    let sanitized = if stream_loop_aborted {
                        neomind_llm_loop::narration_guard::trim_repetitive_loop_tail_aborted(
                            &cleaned_raw,
                        )
                    } else {
                        neomind_llm_loop::narration_guard::trim_repetitive_loop_tail(&cleaned_raw)
                    };
                    if sanitized.trim().is_empty() && stream_loop_aborted {
                        yield AgentEvent::TransientIntermediateEnd;
                        yielded_up_to = buffer.len();
                        raw_response.clear();
                    } else if !sanitized.is_empty() && sanitized != raw_response {
                        yield AgentEvent::TransientIntermediateEnd;
                        yield AgentEvent::content(sanitized.clone());
                        yielded_up_to = buffer.len();
                        raw_response = sanitized;
                    }
                    stream_loop_aborted = false;
                }

                // === RECOVERY: Retry without thinking when content is empty ===
                // This handles the case where thinking models consume all generation
                // budget on thinking tokens, producing no content. Retry once with
                // thinking forcefully disabled so the model outputs content directly.
                // Also covers degenerate output — fence-only (e.g. DeepSeek emitting
                // just "```" as the final answer) and bare empty JSON containers
                // (`[]`/`{}`) — treated as empty so the retry fires.
                if is_degenerate_final_output(&raw_response) {
                    let had_thinking = !thinking_content.is_empty();
                    let orig_len = raw_response.len();
                    // Blank out the degenerate buffer so the retry fully replaces it
                    // (the "```" was already streamed to the client, but the persisted
                    // assistant_message will use the retry content below).
                    raw_response.clear();
                    tracing::warn!(
                        had_thinking = had_thinking,
                        orig_len = orig_len,
                        "Stream completed with empty/fence-only content, attempting retry without thinking"
                    );

                    // Build a compact history for the tool-free summary retry
                    // (keep last few messages so the prompt stays small).
                    let retry_base = if !all_round_tool_results.is_empty() {
                        "Based on the tool execution results already in the conversation above, \
                         provide a direct and concise final answer to the user's request. \
                         Do NOT output any tool calls or JSON arrays — respond in plain text only."
                    } else {
                        "Please respond to the user's message directly and concisely in plain text. \
                         Do NOT output any tool calls or JSON arrays."
                    };
                    let retry_fact_block = internal_state
                        .read()
                        .await
                        .task_state
                        .build_summary_goal_status_fact_block(
                            current_turn_id,
                            has_unrecovered_tool_failure,
                        );
                    let retry_prompt = match retry_fact_block {
                        Some(block) => format!("{retry_base}\n\n{block}"),
                        None => retry_base.to_string(),
                    };

                    match collect_tool_free_summary(
                        &llm_interface,
                        &internal_state,
                        &turn_context,
                        effective_max,
                        6,
                        &user_message,
                        &retry_prompt,
                        &mut transient_guard_assistant,
                    )
                    .await
                    {
                        Ok((cleaned, retry_content)) => {
                            let needs_transient_reset = orig_len > 0 || yielded_up_to > 0;
                            if !cleaned.trim().is_empty() {
                                if needs_transient_reset {
                                    yield AgentEvent::TransientIntermediateEnd;
                                }
                                raw_response = cleaned.clone();
                                yielded_up_to = buffer.len();
                                yield AgentEvent::content(cleaned);
                                recovered_foreshadow_via_summary = true;
                                stream_loop_aborted = false;
                                tracing::info!(
                                    content_len = raw_response.len(),
                                    "Tool-free no-thinking recovery succeeded"
                                );
                            } else if !all_round_tool_results.is_empty() {
                                if needs_transient_reset {
                                    yield AgentEvent::TransientIntermediateEnd;
                                }
                                let deduped = deduplicate_tool_results(&all_round_tool_results);
                                let formatted = format_tool_results(&deduped);
                                tracing::warn!(
                                    formatted_len = formatted.len(),
                                    "Tool-free recovery produced empty content; falling back to formatted tool results"
                                );
                                raw_response = formatted.clone();
                                yielded_up_to = buffer.len();
                                yield AgentEvent::content(formatted);
                                recovered_foreshadow_via_summary = true;
                                stream_loop_aborted = false;
                            } else {
                                if needs_transient_reset {
                                    yield AgentEvent::TransientIntermediateEnd;
                                }
                                let retry_was_tool_calls = !retry_content.trim().is_empty();
                                tracing::warn!(
                                    thinking_chars = thinking_content.chars().count(),
                                    first_attempt_chars = orig_len,
                                    retry_chars = retry_content.chars().count(),
                                    retry_was_tool_calls,
                                    "Stream and no-thinking retry both produced no usable \
                                     content — root-cause hint: thinking_chars >> 0 means a \
                                     thinking-loop wedge against the token budget; all zeros \
                                     means the backend stalled or rejected the request shape"
                                );
                                let fallback =
                                    "Sorry, the model could not produce a response. Please retry.\n[reason: the model returned empty content after retry — the backend may be slow, over its real context limit, or rejecting the request shape]"
                                        .to_string();
                                raw_response = fallback.clone();
                                yielded_up_to = buffer.len();
                                yield AgentEvent::content(fallback);
                                recovered_foreshadow_via_summary = true;
                                stream_loop_aborted = false;
                            }
                        }
                        Err(e) => {
                            tracing::error!("Retry LLM call failed: {}", e);
                            if orig_len > 0 || yielded_up_to > 0 {
                                yield AgentEvent::TransientIntermediateEnd;
                            }
                            let fallback = if !all_round_tool_results.is_empty() {
                                let deduped = deduplicate_tool_results(&all_round_tool_results);
                                format_tool_results(&deduped)
                            } else {
                                format!(
                                    "Sorry, the model could not produce a response. Please retry.\n[error: {e}]"
                                )
                            };
                            raw_response = fallback.clone();
                            yielded_up_to = buffer.len();
                            yield AgentEvent::content(fallback);
                            recovered_foreshadow_via_summary = true;
                            stream_loop_aborted = false;
                        }
                    }
                }

                // Clean any embedded tool call JSON and truncate repetitive loop poison before saving
                let cleaned_for_save = remove_tool_calls_from_response(&raw_response);
                let response_to_save = if stream_loop_aborted && !recovered_foreshadow_via_summary {
                    neomind_llm_loop::narration_guard::trim_repetitive_loop_tail_aborted(
                        &cleaned_for_save,
                    )
                } else {
                    neomind_llm_loop::narration_guard::trim_repetitive_loop_tail(&cleaned_for_save)
                };

                let mut initial_msg = if !thinking_content.is_empty() {
                    let cleaned_thinking = cleanup_thinking_content(&thinking_content);
                    AgentMessage::assistant_with_thinking(&response_to_save, &cleaned_thinking)
                        .with_raw_thinking(&thinking_content)
                } else {
                    AgentMessage::assistant(&response_to_save)
                };
                if !turn_system_notes.is_empty() {
                    initial_msg.system_notes = Some(turn_system_notes.clone());
                }
                {
                    let mut state = internal_state.write().await;
                    if let Some(prev) = transient_guard_assistant.take() {
                        state.pop_trailing_transient_assistant(&prev);
                    }
                    // Register response for cross-turn repetition detection
                    state.register_response(&response_to_save);
                    state.push_message(initial_msg);
                }

                // Yield any remaining un-yielded content from buffer
                if buffer.len() > yielded_up_to {
                    let remaining = buffer[yielded_up_to..].to_string();
                    if !remaining.is_empty() {
                        yield AgentEvent::content(remaining);
                    }
                }
            }

            // Break the loop after processing
            break 'multi_round_loop;
        }

        // One structured line summarizing every guard decision this turn
        // (silent when no guard had anything to say).
        guard_ledger.emit_summary();

        // Read token usage from LLM interface (captured from Ollama backend stream)
        let prompt_tokens = llm_interface.take_last_prompt_tokens().await;
        let usage = match prompt_tokens {
            Some(pt) => {
                // Calibration may already have consumed the paired raw
                // estimate at ContextUsage time — observe is a no-op then.
                llm_interface.observe_prompt_calibration(pt).await;
                let (system_tokens, tool_tokens) = llm_interface
                    .calibrated_context_breakdown(pt, has_user_images)
                    .await;
                Some((pt, system_tokens, tool_tokens))
            }
            None => None,
        };
        // Unified End: system goal status + reason (never bare end()).
        // Stamp the same snapshot onto the turn's last assistant message
        // so history reload returns stored values as-is (no TaskState recompute).
        let end = {
            let mut state = internal_state.write().await;
            let reason = if stream_aborted_on_error {
                crate::agent::task_continuity::StreamEndReason::Error
            } else {
                match &state.task_state.status {
                    crate::agent::task_continuity::TaskStatus::Halted { .. } => {
                        crate::agent::task_continuity::StreamEndReason::CannotContinue
                    }
                    crate::agent::task_continuity::TaskStatus::Cancelled => {
                        crate::agent::task_continuity::StreamEndReason::Cancelled
                    }
                    _ => crate::agent::task_continuity::StreamEndReason::Normal,
                }
            };
            let goal = state.task_state.system_goal_status();
            if !stream_aborted_on_error {
                state.stamp_final_goal_on_last_assistant(goal, reason);
            }
            AgentEvent::final_end(&state.task_state, reason, usage)
        };
        yield end;
    })
}

/// Reserve tokens for model response generation (minimum 1024).
const RESERVE_FOR_RESPONSE: usize = 1024;

/// Run a bounded tool-free summary/recovery call (`include_tools = false`,
/// `thinking_enabled = Some(false)`) over a compact tail of conversation
/// history, popping any trailing transient bare-promise message first so
/// recovery never echoes or learns from an unfulfilled promise turn.
#[allow(clippy::too_many_arguments)]
async fn collect_tool_free_summary(
    llm_interface: &LlmInterface,
    internal_state: &Arc<tokio::sync::RwLock<AgentInternalState>>,
    turn_context: &super::context::TurnContext,
    effective_max: usize,
    max_non_system_msgs: usize,
    user_message: &str,
    summary_prompt: &str,
    transient_guard_assistant: &mut Option<String>,
) -> anyhow::Result<(String, String)> {
    let mut state_guard = internal_state.write().await;
    if let Some(prev) = transient_guard_assistant.take() {
        state_guard.pop_trailing_transient_assistant(&prev);
    }
    let keep_full_kv_history = llm_interface.supports_kv_preserving_summary().await;
    let retry_history: Vec<neomind_core::Message> = {
        let (context, _) =
            turn_context.build_for_llm_with_masking(&mut state_guard, effective_max, llm_interface);
        if keep_full_kv_history {
            context.iter().map(|m| m.to_core()).collect()
        } else {
            let non_system: Vec<&AgentMessage> = context.iter().collect();
            let keep = non_system.len().saturating_sub(max_non_system_msgs);
            context
                .iter()
                .filter(|m| m.role == "system")
                .chain(
                    non_system[keep..]
                        .iter()
                        .copied()
                        .filter(|m| m.role != "system"),
                )
                .map(|m| m.to_core())
                .collect()
        }
    };
    drop(state_guard);

    let retry_stream = llm_interface
        .chat_stream_summary_for_task(user_message, summary_prompt, &retry_history)
        .await
        .map_err(|e| anyhow::anyhow!("{e}"))?;

    let mut retry_content = String::new();
    let mut loop_check_bytes = 0usize;
    let mut summary_loop_aborted = false;
    let mut pin = Box::pin(retry_stream);
    const RETRY_IDLE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(120);
    const RETRY_TOTAL_BUDGET: std::time::Duration = std::time::Duration::from_secs(180);
    let retry_started = std::time::Instant::now();
    while let Some(chunk) = next_chunk_or_timeout(&mut pin, RETRY_IDLE_TIMEOUT).await {
        if retry_started.elapsed() >= RETRY_TOTAL_BUDGET {
            tracing::warn!(
                chars_so_far = retry_content.chars().count(),
                "No-thinking summary exceeded its total budget — using whatever arrived"
            );
            break;
        }
        match chunk {
            Ok((text, is_thinking)) => {
                if !is_thinking {
                    retry_content.push_str(&text);
                    if retry_content.len() >= 256
                        && retry_content.len().saturating_sub(loop_check_bytes) >= 96
                    {
                        loop_check_bytes = retry_content.len();
                        if neomind_llm_loop::narration_guard::is_repetitive_output_loop(
                            &retry_content,
                        ) {
                            tracing::warn!("Mid-stream repetitive loop detected in tool-free summary retry — aborting early");
                            summary_loop_aborted = true;
                            break;
                        }
                    }
                }
            }
            Err(e) => {
                tracing::error!("Retry stream error: {}", e);
                break;
            }
        }
    }

    let cleaned = match parse_tool_calls(&retry_content) {
        Ok((content, calls)) if !calls.is_empty() => {
            tracing::warn!(
                calls_count = calls.len(),
                "Tool-free summary still emitted tool JSON, stripping it"
            );
            content
        }
        _ => retry_content.clone(),
    };
    let cleaned = if summary_loop_aborted {
        neomind_llm_loop::narration_guard::trim_repetitive_loop_tail_aborted(&cleaned)
    } else {
        neomind_llm_loop::narration_guard::trim_repetitive_loop_tail(&cleaned)
    };
    Ok((cleaned, retry_content))
}

/// Build a shell-shaped mutation fingerprint from structured `device_command`
/// args so turn-end delivery notes treat it like `neomind device control …`.
fn synthesize_device_control_mutation(args: &serde_json::Value) -> Option<String> {
    let device = args
        .get("device")
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())?;
    let command = args
        .get("command")
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())?;
    Some(format!("neomind device control {device} {command}"))
}

/// History budget given the model's context capacity and the measured
/// prompt overhead (system prompt + tool definitions).
///
/// Invariant: the returned budget NEVER exceeds what actually fits —
/// `overhead + RESERVE_FOR_RESPONSE + budget <= max_context`. The old code
/// raised the budget to a hard 20%-of-context floor AFTER subtracting the
/// overhead, so on 8K-class models (where the platform prompt + tools alone
/// run 4-6K tokens) the floor re-inflated the budget past the window and
/// CONSTRUCTED an overflowing prompt every turn: llama-server 400 →
/// compact-retry ladder → tools stripped / hard "context exceeds" error.
/// The floor is now capped at the real remaining budget; a starved budget
/// (<20% of the window) is logged instead of silently exceeded.
pub(crate) fn effective_history_budget(max_context: usize, prompt_overhead: usize) -> usize {
    let raw_budget = max_context
        .saturating_sub(prompt_overhead)
        .saturating_sub(RESERVE_FOR_RESPONSE);

    let floor = ((max_context * 20) / 100).min(raw_budget);
    let effective = raw_budget.max(floor);

    if effective < (max_context * 20) / 100 {
        tracing::warn!(
            max_context,
            prompt_overhead,
            effective,
            "Context starvation: prompt overhead leaves under 20% of the window for \
             history — consider a larger context preset or a lighter prompt"
        );
    }
    effective
}

/// Align the outer streaming context builder's raw-token history cap with the
/// inner prompt budget and the active EWMA calibration factor so outer tool-result
/// slimming fires BEFORE inner group eviction kicks in.
pub(crate) fn calibrated_outer_history_budget(
    hard_effective_max: usize,
    inner_prompt_budget: usize,
    prompt_overhead: usize,
    calibration_factor: f64,
) -> usize {
    let inner_history_cap = inner_prompt_budget
        .saturating_sub(prompt_overhead)
        .saturating_sub(200);
    let calibrated_cap = if inner_history_cap > 0 {
        hard_effective_max.min(inner_history_cap)
    } else {
        hard_effective_max
    };
    let factor = calibration_factor.clamp(
        crate::agent::token_calibration::FACTOR_MIN,
        crate::agent::token_calibration::FACTOR_MAX,
    );
    ((calibrated_cap as f64) / factor).floor() as usize
}

fn is_bulk_shell_list_command(cmd: &str) -> bool {
    let actions = crate::tool_graph::catalog::parse_all_neomind_actions(cmd);
    !actions.is_empty()
        && actions.iter().all(|a| {
            matches!(
                a.subcmd.as_str(),
                "list" | "types" | "virtual-metrics" | "data-sources" | "plan-preview"
            )
        })
}

fn scan_device_image_urls_in_text(text: &str, out: &mut Vec<String>) {
    let mut idx = 0usize;
    while let Some(rel) = text[idx..].find("/api/images/") {
        let start = idx + rel;
        let tail = &text[start..];
        let end = tail
            .find(|c: char| {
                c.is_whitespace() || matches!(c, '"' | '\'' | '\\' | ',' | ')' | ']' | '}' | '`')
            })
            .unwrap_or(tail.len());
        let cand = &tail[..end];
        if let Some(valid) = crate::agent::session_album::durable_image_path(cand) {
            if valid
                .strip_prefix("/api/images/")
                .is_some_and(|rest| rest.split('/').count() == 3)
            {
                out.push(valid.to_string());
            }
        }
        idx = start + end.max(1);
    }
}

fn collect_device_image_urls_from_json(v: &serde_json::Value, out: &mut Vec<String>) {
    match v {
        serde_json::Value::String(s) => scan_device_image_urls_in_text(s, out),
        serde_json::Value::Array(arr) => {
            for item in arr {
                collect_device_image_urls_from_json(item, out);
            }
        }
        serde_json::Value::Object(map) => {
            if map.get("success").and_then(|v| v.as_bool()) == Some(false)
                || map
                    .get("exit_code")
                    .and_then(|v| v.as_i64())
                    .is_some_and(|c| c != 0)
            {
                return;
            }
            for (k, val) in map {
                if matches!(
                    k.as_str(),
                    "stderr"
                        | "error"
                        | "suggestion"
                        | "usage_hint"
                        | "_note"
                        | "command"
                        | "description"
                        | "note"
                        | "domain_index"
                        | "working_dir"
                ) {
                    continue;
                }
                if k == "stdout" {
                    if let Some(s) = val.as_str() {
                        if let Ok(inner) = serde_json::from_str::<serde_json::Value>(s) {
                            collect_device_image_urls_from_json(&inner, out);
                            continue;
                        }
                        if s.contains("\n--- ; ---\n") || s.contains("\n--- && ---\n") {
                            for seg in s
                                .split("\n--- ; ---\n")
                                .flat_map(|p| p.split("\n--- && ---\n"))
                            {
                                let seg_t = seg.trim();
                                if let Ok(inner) = serde_json::from_str::<serde_json::Value>(seg_t)
                                {
                                    collect_device_image_urls_from_json(&inner, out);
                                } else if !super::super::session_album::looks_like_failed_json_fragment(seg_t) {
                                    scan_device_image_urls_in_text(seg_t, out);
                                }
                            }
                            continue;
                        }
                        if super::super::session_album::looks_like_failed_json_fragment(s) {
                            continue;
                        }
                    }
                }
                collect_device_image_urls_from_json(val, out);
            }
        }
        _ => {}
    }
}

fn extract_last_device_image_url(data: &serde_json::Value) -> Option<String> {
    let mut found = Vec::new();
    collect_device_image_urls_from_json(data, &mut found);
    found.pop()
}

/// A new filename is not progress when the image operation still fails.
/// Keep the detailed error in history; only the loop fingerprint is normalized.
fn image_failure_progress(
    name: &str,
    arguments: &serde_json::Value,
    result: &crate::toolkit::error::Result<crate::toolkit::ToolOutput>,
) -> Option<(String, String)> {
    let real_name = crate::tools::resolve_tool_name(name);
    let image_call = matches!(real_name.as_str(), "vision" | "image_edit")
        || ["image", "image_base64", "base64_data", "image_data", "img"]
            .iter()
            .any(|key| arguments.get(key).is_some());
    if !image_call {
        return None;
    }
    let failure_kind = match result {
        Ok(output) if crate::toolkit::tool::effective_success(&real_name, output) => return None,
        Ok(_) => "tool_result_error".to_string(),
        Err(error) => format!("{:?}", std::mem::discriminant(error)),
    };
    Some((format!("image_failure:{real_name}"), failure_kind))
}

/// Fingerprint of one round's tool results as an ORDER-INDEPENDENT SET:
/// pairs are sorted before hashing, and the loop breaker compares each
/// round's set against a small ring of recent rounds. Rationale
/// (production traces 2026-11-02, T4/1.2.5): a looping small model does
/// not replay one byte-identical sequence — it re-cycles COMBINATIONS of
/// the same read-only calls (R5 {list,info,types} → R6 {info,list} →
/// R7 {list,skill,info}…), so an ordered-sequence hash never repeats and
/// the old breaker never fired. A set hash matched against a ring catches
/// the cycle; identical calls with a CHANGED result still hash differently
/// and count as progress (verification/polling).
fn tool_round_fingerprint(results: &[(String, String)]) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut sorted: Vec<&(String, String)> = results.iter().collect();
    sorted.sort();
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    for (name, result) in sorted {
        name.hash(&mut hasher);
        result.hash(&mut hasher);
    }
    hasher.finish()
}

/// How many recent round set-fingerprints the breaker remembers. Looping
/// models cycle through a handful of combinations (observed ~4), so a ring
/// of 6 covers the cycle without matching one-off re-verifications minutes
/// apart (the ring only holds the LAST 6 rounds).
const LOOP_FINGERPRINT_RING: usize = 6;

#[derive(Default)]
struct ChatLoopProgress {
    ring: std::collections::VecDeque<u64>,
    repeated_set_rounds: usize,
}

/// Detect clap CLI usage/flag-syntax errors (exit_code 2 or clap usage stderr)
/// so retrying corrected CLI flags does not increment `HaltNoProgress` (`P2-2`).
fn is_clap_usage_error_result(body: &str) -> bool {
    let has_exit_2 = body.contains("\"exit_code\":2") || body.contains("\"exit_code\": 2");
    let has_usage_marker = body.contains("Usage:")
        || body.contains("unexpected argument")
        || body.contains("unrecognized subcommand")
        || body.contains("required arguments were not provided")
        || body.contains("For more information, try '--help'");
    has_exit_2 && has_usage_marker
}

/// Return the trailing shell subcommand streak (`>= 2` when the current round
/// had errors, otherwise `>= LOOP_STREAK_THRESHOLD`).
fn failing_or_similar_shell_streak(
    commands: &std::collections::VecDeque<String>,
    round_has_errors: bool,
) -> Option<(String, usize)> {
    if !round_has_errors {
        return super::dedup::similar_command_streak(commands);
    }
    let last_key = super::dedup::command_similarity_key(commands.back()?);
    if last_key.is_empty() {
        return None;
    }
    let streak = commands
        .iter()
        .rev()
        .map(|c| super::dedup::command_similarity_key(c))
        .take_while(|k| k == &last_key)
        .count();
    (streak >= 2).then_some((last_key, streak))
}

/// Format an earlier, sharper recovery hint on failing shell streaks (`2, 4, …`)
/// and the standard exploration hint every `LOOP_STREAK_THRESHOLD` otherwise.
#[cfg_attr(not(test), allow(dead_code))]
fn shell_loop_hint(key: &str, streak: usize, round_has_errors: bool) -> Option<String> {
    shell_loop_hint_for_command(key, streak, round_has_errors, true)
}

fn shell_loop_hint_for_command(
    key: &str,
    streak: usize,
    round_has_errors: bool,
    is_neomind_cli: bool,
) -> Option<String> {
    if round_has_errors {
        if streak >= 2 && streak.is_multiple_of(2) {
            if is_neomind_cli {
                return Some(format!(
                    "\n\nLOOP HINT: {streak} consecutive failing \"{key}\" calls without succeeding. STOP guessing flags — run `neomind {key} --help` NOW to verify the required positional `<ID>` and exact options, pass JSON via shell `params` OR a single CLI flag (never both), or re-read the skill/original request."
                ));
            }
            return Some(format!(
                "\n\nLOOP HINT: {streak} consecutive failing host shell \"{key}\" calls without succeeding. STOP repeating the same command — read the stderr carefully, wrap any paths containing spaces in double quotes (or use \"$NEOMIND_DATA_DIR/...\"), check OS command availability (e.g. macOS vs Linux), or change your approach."
            ));
        }
        return None;
    }
    if streak >= super::dedup::LOOP_STREAK_THRESHOLD
        && streak.is_multiple_of(super::dedup::LOOP_STREAK_THRESHOLD)
    {
        return Some(format!(
            "\n\nLOOP HINT: you have now run {streak} similar \"{key}\" commands in a row without completing the goal. Change your approach: pick a different subcommand from the shell tool's Domain index, run `neomind <domain> --help` to see what exists, or re-read the original request and check each step's actual result before continuing."
        ));
    }
    None
}

impl ChatLoopProgress {
    /// Returns the consecutive count of "zero new calls AND this round's
    /// result-set already appeared within the recent ring" — i.e. pure
    /// re-exploration of already-seen state.
    ///
    /// Distinct clap exit-2 usage errors (`new_calls > 0` or a new error
    /// fingerprint) reset `repeated_set_rounds` (`P2-2`) so flag correction can
    /// recover, whereas repeating the IDENTICAL clap exit-2 command with
    /// `new_calls == 0` still counts toward `HaltNoProgress`.
    fn observe(&mut self, new_calls: usize, results: &[(String, String)]) -> usize {
        let fingerprint = tool_round_fingerprint(results);
        let seen_before = new_calls == 0 && self.ring.contains(&fingerprint);
        let all_clap_usage = !results.is_empty()
            && results
                .iter()
                .all(|(_, result)| is_clap_usage_error_result(result));
        if all_clap_usage && !seen_before {
            self.repeated_set_rounds = 0;
            self.ring.push_back(fingerprint);
            if self.ring.len() > LOOP_FINGERPRINT_RING {
                self.ring.pop_front();
            }
            return 0;
        }
        self.repeated_set_rounds = if seen_before {
            self.repeated_set_rounds + 1
        } else {
            0
        };
        self.ring.push_back(fingerprint);
        if self.ring.len() > LOOP_FINGERPRINT_RING {
            self.ring.pop_front();
        }
        self.repeated_set_rounds
    }
}

/// Generic consecutive-failure / script-thrashing circuit breaker.
///
/// Prevents a small model from grinding for 30 rounds rewriting broken scripts
/// (`file_write` ok → `shell` fail → `file_write` ok → `shell` fail ...) when
/// it lacks a needed capability or keeps hitting permission/environment errors.
/// Resets cleanly whenever ANY non-`file_write`/`file_edit` tool succeeds with
/// zero errors, so legitimate multi-step workflows are never interrupted.
const THRASH_CONSECUTIVE_FAILED_LIMIT: usize = 5;
const THRASH_UNVERIFIED_FAILURE_LIMIT: usize = 6;

#[derive(Default, Debug)]
struct ThrashGuard {
    consecutive_failed_rounds: usize,
    unverified_failure_streak: usize,
}

impl ThrashGuard {
    fn observe_round(&mut self, round_has_errors: bool, round_had_verified_success: bool) -> bool {
        if round_had_verified_success && !round_has_errors {
            self.consecutive_failed_rounds = 0;
            self.unverified_failure_streak = 0;
            return false;
        }
        if round_has_errors && !round_had_verified_success {
            self.consecutive_failed_rounds += 1;
            self.unverified_failure_streak += 1;
        } else if !round_has_errors {
            // Pure file_write/file_edit round without execution verification:
            // break the consecutive-error streak, but retain the cumulative
            // unverified failure streak until a real tool actually succeeds.
            self.consecutive_failed_rounds = 0;
        }
        self.consecutive_failed_rounds >= THRASH_CONSECUTIVE_FAILED_LIMIT
            || self.unverified_failure_streak >= THRASH_UNVERIFIED_FAILURE_LIMIT
    }
}

/// Loop-break decision (pure, tested): after `LOOP_BREAK_AFTER_FAILURES`
/// failures of the EXACT same tool+arguments within one turn, refuse the
/// next identical call with the last error and a redirect note. Returns the
/// message to refuse with, or None to proceed.
pub(crate) const LOOP_BREAK_AFTER_FAILURES: u32 = 2;

/// Loop guards use [`crate::toolkit::tool::effective_success`] — the shell
/// tool reports success=true with the exit code inside `data`, so guards
/// reading `ToolOutput.success` alone counted failing shell commands as
/// successes (see the helper's docs for the live incidents).
pub(crate) fn loop_break_message(failures: u32, last_err: &str) -> Option<String> {
    if failures < LOOP_BREAK_AFTER_FAILURES {
        return None;
    }
    Some(format!(
        "LOOP BREAK: this exact call has already FAILED {failures}× this turn — running it unchanged again cannot succeed. Last error: {last_err}. Change the approach NOW: fix the arguments, or switch to the right tool. Tool map: CLI-backed platform domains (dashboards, widgets, devices, rules, agents) → `shell` tool with `neomind ...` (e.g. `neomind dashboard add-components <ID> --components '<json>'`); file work → file_read/file_write/file_edit; image work → vision/image_edit; agent memory → memory. web_fetch is for EXTERNAL URLs only — the platform has no public HTTP API at external domains."
    ))
}

fn has_substantial_latin(text: &str) -> bool {
    text.split_whitespace()
        .filter(|w| w.chars().any(|c| c.is_ascii_alphabetic()))
        .count()
        >= 2
}

/// Resolve whether this turn prefers Chinese responses from the current message
/// first, falling back on short ambiguous inputs (`"继续"`, `"Why?"`) to the most
/// recent history turn with an explicit language signal.
fn resolve_session_prefers_chinese(current: &str, recent_user_messages_rev: &[&str]) -> bool {
    if crate::agent::text_prefers_chinese(current) {
        return true;
    }
    if has_substantial_latin(current) {
        return false;
    }
    for msg in recent_user_messages_rev.iter().take(5) {
        if crate::agent::text_prefers_chinese(msg) {
            return true;
        }
        if has_substantial_latin(msg) {
            return false;
        }
    }
    false
}

#[cfg(test)]
mod history_budget_tests {
    use super::*;

    #[test]
    fn thrash_guard_breaks_script_rewrite_failure_cycles_and_resets_on_success() {
        let mut g = ThrashGuard::default();
        // Alternating file_write (no error, unverified) and shell (error) must trip at 6 failures.
        for _ in 0..5 {
            assert!(!g.observe_round(true, false));
            assert!(!g.observe_round(false, false));
        }
        assert!(g.observe_round(true, false));

        // Any verified success resets the guard completely.
        assert!(!g.observe_round(false, true));
        assert_eq!(g.consecutive_failed_rounds, 0);
        assert_eq!(g.unverified_failure_streak, 0);

        // 5 consecutive failed rounds trip immediately.
        for _ in 0..4 {
            assert!(!g.observe_round(true, false));
        }
        assert!(g.observe_round(true, false));
    }

    #[test]
    fn repeated_poll_state_flip_counts_toward_loop_within_ring() {
        // Ring semantics (2026-11-02): a poll whose state flips BACK to a
        // recently-seen value still counts toward the loop budget — an
        // endless ping-pong poll is also a loop the model must exit by
        // acting or answering. A FIRST change still resets (see below).
        let mut progress = ChatLoopProgress::default();
        let pending = vec![("shell|status".into(), "pending".into())];
        let ready = vec![("shell|status".into(), "ready".into())];
        assert_eq!(progress.observe(1, &pending), 0);
        assert_eq!(progress.observe(0, &pending), 1);
        assert_eq!(progress.observe(0, &ready), 0); // first change = progress
        assert_eq!(progress.observe(0, &ready), 1);
        assert_eq!(progress.observe(0, &pending), 2); // flip-back: cycling
    }

    #[test]
    fn combination_cycles_of_same_results_are_loops() {
        // The production pattern (T4 2026-11-02, 30 rounds): the model
        // re-cycled COMBINATIONS of the same read-only calls — never one
        // byte-identical sequence, so the old consecutive-hash breaker
        // never fired. Set-hashing + the ring must catch the cycle.
        let mut progress = ChatLoopProgress::default();
        let abc = vec![
            ("shell|sysinfo".into(), "info".into()),
            ("shell|types".into(), "types".into()),
            ("shell|list".into(), "devices".into()),
        ];
        let ab = vec![
            ("shell|list".into(), "devices".into()),
            ("shell|sysinfo".into(), "info".into()),
        ];
        let abl = vec![
            ("shell|list".into(), "devices".into()),
            ("skill|load".into(), "guide".into()),
            ("shell|sysinfo".into(), "info".into()),
        ];
        assert_eq!(progress.observe(1, &abc), 0);
        assert_eq!(progress.observe(0, &ab), 0); // new combo, unseen set
        assert_eq!(progress.observe(0, &abl), 0);
        assert_eq!(progress.observe(0, &ab), 1); // ab seen within the ring
        assert_eq!(progress.observe(0, &abc), 2); // abc cycles back
        assert_eq!(progress.observe(0, &abl), 3); // abl cycles back → break
    }

    #[test]
    fn ring_forgets_old_rounds() {
        // Outside the ring window an old fingerprint no longer counts —
        // long-running verification work isn't punished for history.
        let mut progress = ChatLoopProgress::default();
        let a = vec![("shell|x".into(), "1".into())];
        let mut expected = 0;
        for i in 0..(LOOP_FINGERPRINT_RING + 2) {
            let v = vec![("shell|filler".into(), format!("f{i}"))];
            expected = progress.observe(1, &v);
        }
        assert_eq!(expected, 0);
        assert_eq!(progress.observe(0, &a), 0); // a fell out of the ring
    }

    #[test]
    fn repeated_unchanged_rounds_stop_but_new_calls_reset_progress() {
        let mut progress = ChatLoopProgress::default();
        let results = vec![("shell|status".into(), "pending".into())];
        assert_eq!(progress.observe(1, &results), 0);
        assert_eq!(progress.observe(0, &results), 1);
        assert_eq!(progress.observe(0, &results), 2);
        assert_eq!(progress.observe(0, &results), 3);
        assert_eq!(progress.observe(1, &results), 0);
    }

    /// The shell tool reports success=true with the exit code in DATA —
    /// the guards must read the exit code, or failing shell commands count
    /// as successes (live: a failed add-components got the "already
    /// succeeded last round" advisory, and the failure-strike break never
    /// armed for shell).
    #[test]
    fn effective_success_reads_shell_exit_code() {
        use crate::toolkit::tool::ToolOutput;
        // shell exit 0 → success
        let ok = ToolOutput::success(serde_json::json!({"exit_code": 0, "stdout": "fine"}));
        assert!(crate::toolkit::tool::effective_success("shell", &ok));
        // shell exit 1 → FAILURE despite ToolOutput.success==true
        let bad = ToolOutput::success(
            serde_json::json!({"exit_code": 1, "stderr": "missing field `position`"}),
        );
        assert!(!crate::toolkit::tool::effective_success("shell", &bad));
        // timed out → failure
        let t = ToolOutput::success(serde_json::json!({"exit_code": null, "timed_out": true}));
        assert!(!crate::toolkit::tool::effective_success("shell", &t));
        // non-shell tools: ToolOutput.success is authoritative
        let w = ToolOutput::success(serde_json::json!({"path": "x"}));
        assert!(crate::toolkit::tool::effective_success("file_write", &w));
        let e = ToolOutput::error("nope");
        assert!(!crate::toolkit::tool::effective_success("web_fetch", &e));
    }

    /// Successful device/API payloads contain "error"/"invalid" as FIELD
    /// names; only the structured outcome may count as a failed call.
    /// 2026-10-30: 30 rounds of successful device reads were summarized as
    /// "the tool calls above returned errors".
    #[test]
    fn tool_result_error_detection_ignores_payload_words() {
        use crate::toolkit::tool::{effective_success, ToolOutput};
        let payload = serde_json::json!({"error": "none", "status": "invalid"});
        assert!(effective_success(
            "extension_status",
            &ToolOutput::success(payload)
        ));
        assert!(effective_success(
            "shell",
            &ToolOutput::success(
                serde_json::json!({"exit_code": 0, "stdout": "error: none, invalid: 0"})
            )
        ));
        assert!(!effective_success(
            "shell",
            &ToolOutput::success(serde_json::json!({"exit_code": 1, "stderr": "boom"}))
        ));
        assert!(!effective_success(
            "extension_status",
            &ToolOutput::error("bad request")
        ));
    }

    /// The loop breaker must treat a changed tool result as progress
    /// (verification/polling), not as a repeated round.
    #[test]
    fn round_fingerprint_distinguishes_changed_results() {
        let a = vec![(
            "shell".to_string(),
            r#"{"exit_code":0,"stdout":"online"}"#.to_string(),
        )];
        let b = a.clone();
        let changed = vec![(
            "shell".to_string(),
            r#"{"exit_code":0,"stdout":"offline"}"#.to_string(),
        )];
        assert_eq!(tool_round_fingerprint(&a), tool_round_fingerprint(&b));
        assert_ne!(tool_round_fingerprint(&a), tool_round_fingerprint(&changed));
    }

    /// Loop-break state machine: one failure never breaks; the refusal
    /// carries the previous error and the shell/CLI redirect.
    #[test]
    fn rotating_image_tools_with_repeated_errors_eventually_stop() {
        let mut guard = ChatLoopProgress::default();
        for i in 0..6 {
            let name = ["vision", "ocr", "detect"][i % 3];
            let args = serde_json::json!({"image_base64":format!("/tmp/retry-{i}.jpg")});
            let result = Err(crate::toolkit::ToolError::InvalidArguments(
                "missing image".into(),
            ));
            let entry = image_failure_progress(name, &args, &result).unwrap();
            let repeats = guard.observe(0, &[entry]);
            assert_eq!(repeats, if i < 3 { 0 } else { i - 2 });
        }
    }

    #[test]
    fn repeated_image_failures_ignore_path_churn_but_success_recovers() {
        use crate::toolkit::{ToolError, ToolOutput};
        let failure = Err(ToolError::PermissionDenied("system path".into()));
        let first = image_failure_progress(
            "vision",
            &serde_json::json!({"image":"/tmp/one.jpg"}),
            &failure,
        )
        .expect("image failure must have a stable progress key");
        let second = image_failure_progress(
            "vision",
            &serde_json::json!({"image":"/tmp/two.jpg"}),
            &failure,
        )
        .unwrap();
        assert_eq!(first, second);
        let mut guard = ChatLoopProgress::default();
        assert_eq!(guard.observe(0, std::slice::from_ref(&first)), 0);
        assert_eq!(guard.observe(0, std::slice::from_ref(&second)), 1);
        assert_eq!(guard.observe(0, std::slice::from_ref(&first)), 2);
        assert_eq!(guard.observe(0, std::slice::from_ref(&second)), 3);
        let ok = Ok(ToolOutput::success(
            serde_json::json!({"analysis":"visible scene"}),
        ));
        assert!(image_failure_progress(
            "vision",
            &serde_json::json!({"image":"/api/images/device/image/good.jpg"}),
            &ok
        )
        .is_none());
        assert_eq!(
            guard.observe(1, &[("vision".into(), "visible scene".into())]),
            0
        );
        assert!(
            image_failure_progress("shell", &serde_json::json!({"command":"probe"}), &failure)
                .is_none()
        );
        let corrected_error = Err(ToolError::InvalidArguments("invalid format".into()));
        assert_ne!(
            image_failure_progress("vision", &serde_json::json!({}), &corrected_error).unwrap(),
            first
        );
    }

    #[test]
    fn loop_break_fires_only_after_repeated_failure() {
        assert!(loop_break_message(0, "err").is_none());
        assert!(loop_break_message(1, "err").is_none());
        let msg = loop_break_message(
            2,
            "error sending request for url (https://api.neomind.com/dashboards)",
        )
        .expect("2 failures must break the loop");
        assert!(msg.contains("FAILED 2"), "{msg}");
        assert!(
            msg.contains("api.neomind.com"),
            "must carry the last error: {msg}"
        );
        assert!(
            msg.contains("Tool map"),
            "must state the tool division: {msg}"
        );
        assert!(
            msg.contains("`shell` tool"),
            "must name shell for CLI domains: {msg}"
        );
        assert!(
            msg.contains("file_read/file_write/file_edit"),
            "must route file work: {msg}"
        );
        assert!(
            msg.contains("vision/image_edit"),
            "must route image work: {msg}"
        );
        assert!(msg.contains("neomind dashboard add-components"), "{msg}");
    }

    /// The regression that motivated the extraction: a 8K-class model whose
    /// platform prompt + tools overhead crosses ~5.5K tokens. The old floor
    /// forced ~1.6K of history back in, constructing a prompt larger than
    /// the window itself. The budget must respect the subtraction.
    #[test]
    fn budget_never_exceeds_remaining_capacity() {
        for (max_ctx, overhead) in [
            (8192usize, 6000usize), // the reported-bug zone
            (8192, 7100),           // overhead nearly fills the window
            (8192, 8192),           // overhead alone fills it
            (4096, 2500),           // small custom backend
            (16384, 5000),          // healthy 16K
            (131072, 6000),         // LFM-class
        ] {
            let budget = effective_history_budget(max_ctx, overhead);
            // Saturating form: when the overhead alone fills the window no
            // budget can satisfy the plain inequality — the real claim is
            // that the BUDGET never adds overflow beyond the subtraction.
            let ceiling = max_ctx
                .saturating_sub(overhead)
                .saturating_sub(RESERVE_FOR_RESPONSE);
            assert!(
                budget <= ceiling,
                "budget exceeds remaining capacity: budget={budget} ceiling={ceiling} \
                 overhead={overhead} max={max_ctx}"
            );
        }
    }

    #[test]
    fn healthy_budget_keeps_normal_arithmetic() {
        // 16K window, 5K overhead: 16384 - 5000 - 1024 = 10360.
        assert_eq!(effective_history_budget(16384, 5000), 10360);
        // The old code returned max(10360, 3276) = 10360 too — unchanged here.
    }

    #[test]
    fn starved_budget_degrades_to_zero_not_negative() {
        assert_eq!(effective_history_budget(8192, 8192), 0);
        assert_eq!(effective_history_budget(8192, 9000), 0);
    }

    #[test]
    fn overflow_free_floor_still_helps_small_overheads() {
        // Overhead small → floor (20%) is below the raw budget → no effect.
        // Overhead moderate → raw budget governs. Both directions must hold.
        let b = effective_history_budget(8192, 3000);
        assert_eq!(b, 8192 - 3000 - RESERVE_FOR_RESPONSE);
        assert!(b >= (8192 * 20) / 100);
    }

    #[test]
    fn calibrated_outer_history_budget_aligns_with_inner_and_ewma() {
        // 64K window, thinking prompt budget 51,119, overhead 2,000, EWMA 0.80:
        // hard_max = 65536 - 2000 - 1024 = 62,512;
        // inner_cap = 51119 - 2000 - 200 = 48,919;
        // calibrated raw budget = floor(48919 / 0.80) = 61,148 (< hard_max 62,512).
        let outer = calibrated_outer_history_budget(62_512, 51_119, 2_000, 0.80);
        assert_eq!(outer, 61_148);
        assert!(outer < 62_512);

        // At cold start (factor=1.0), outer aligns cleanly to inner_cap (48,919)
        // instead of waiting until 92% (62,512) so tool-result slimming fires first.
        let cold = calibrated_outer_history_budget(62_512, 51_119, 2_000, 1.0);
        assert_eq!(cold, 48_919);
    }

    #[test]
    fn clap_exit_2_usage_errors_do_not_advance_halt_no_progress() {
        let mut progress = ChatLoopProgress::default();
        let clap_err_1 = vec![(
            "shell:bad1".to_string(),
            serde_json::json!({
                "exit_code": 2,
                "stderr": "error: unexpected argument '--bad' found\n\nUsage: neomind device list"
            })
            .to_string(),
        )];
        let clap_err_2 = vec![(
            "shell:bad2".to_string(),
            serde_json::json!({
                "exit_code": 2,
                "stderr": "error: unexpected argument '--other' found\n\nUsage: neomind device list"
            })
            .to_string(),
        )];
        // Distinct clap exit-2 flag retries (active syntax exploration) do not advance the streak
        assert_eq!(progress.observe(1, &clap_err_1), 0);
        assert_eq!(progress.observe(1, &clap_err_2), 0);

        // Repeating the IDENTICAL clap exit-2 call with zero new calls DOES advance the streak
        assert_eq!(progress.observe(0, &clap_err_2), 1);
        assert_eq!(progress.observe(0, &clap_err_2), 2);

        // Non-clap identical results still count normally
        let ok_same = vec![(
            "shell:ok".to_string(),
            serde_json::json!({"exit_code": 0, "stdout": "[]"}).to_string(),
        )];
        assert_eq!(progress.observe(1, &ok_same), 0);
        assert_eq!(progress.observe(0, &ok_same), 1);
        assert_eq!(progress.observe(0, &ok_same), 2);
    }

    #[test]
    fn shell_loop_hint_fires_early_on_failing_streaks() {
        let mut cmds = std::collections::VecDeque::from([
            "neomind dashboard remove-components --id d1".to_string(),
            "neomind dashboard remove-components --ids d1".to_string(),
        ]);
        // Failing round triggers sharper syntax hint right at streak == 2
        let (key, streak) = failing_or_similar_shell_streak(&cmds, true).unwrap();
        assert_eq!(key, "dashboard remove-components");
        assert_eq!(streak, 2);
        let hint = shell_loop_hint(&key, streak, true).unwrap();
        assert!(hint.contains("neomind dashboard remove-components --help"));
        assert!(hint.contains("params"));

        // Non-failing round still waits for LOOP_STREAK_THRESHOLD (4)
        assert!(failing_or_similar_shell_streak(&cmds, false).is_none());
        cmds.push_back("neomind dashboard remove-components d1".to_string());
        assert!(shell_loop_hint(&key, 3, true).is_none());
        assert!(shell_loop_hint(&key, 3, false).is_none());
        cmds.push_back("neomind dashboard remove-components d1 --ids a".to_string());
        let (_, streak4) = failing_or_similar_shell_streak(&cmds, false).unwrap();
        assert_eq!(streak4, 4);
        assert!(shell_loop_hint(&key, streak4, false).is_some());

        // Host shell command streaks must NOT tell the model to run `neomind <host_cmd> --help`.
        let host_hint =
            shell_loop_hint_for_command("bash /Users/x/Library/Application", 2, true, false)
                .expect("host hint at streak 2");
        assert!(!host_hint.contains("neomind bash"));
        assert!(host_hint.contains("$NEOMIND_DATA_DIR"));
    }

    #[test]
    fn continuation_source_turn_id_handles_user_message_and_inline_resume() {
        // Normal user "continue" turn: the user message was appended and
        // `call_site_turn` was incremented, so prior work lives on turn - 1.
        assert_eq!(continuation_source_turn_id(5, true), 4);
        assert_eq!(continuation_source_turn_id(0, true), 0);

        // Same-turn auto-resume after inline compaction: no synthetic user
        // message is appended and `turn_count` stays at `call_site_turn`.
        assert_eq!(continuation_source_turn_id(5, false), 5);
        assert_eq!(continuation_source_turn_id(1, false), 1);
    }

    #[test]
    fn resolve_session_prefers_chinese_respects_most_recent_language_switch() {
        assert!(resolve_session_prefers_chinese(
            "继续",
            &["你好，帮我查下设备"]
        ));
        // Switching to English must not be hijacked back to Chinese by an older turn.
        assert!(!resolve_session_prefers_chinese(
            "Why?",
            &["Please explain MQTT", "你好"]
        ));
        assert!(resolve_session_prefers_chinese(
            "Why?",
            &["继续", "帮我查一下"]
        ));
        assert!(!resolve_session_prefers_chinese(
            "Reply in English only",
            &["帮我查一下"]
        ));
    }
}

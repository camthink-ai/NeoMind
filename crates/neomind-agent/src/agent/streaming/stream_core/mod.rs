//! Core text-only streaming response processing.
//!
//! Contains the main `process_stream_events` function for text-only LLM
//! interactions with tool calling support and multi-round ReAct loop.

use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use futures::{Stream, StreamExt};

use crate::agent::staged::{IntentCategory, IntentClassifier};
use crate::agent::types::{AgentEvent, AgentInternalState};
use crate::error::{NeoMindError, Result};
use crate::llm::LlmInterface;

mod final_reply;
mod loop_guards;
mod no_tool_reply;
mod round_prep;
mod state;
mod stream_phase;
mod tool_batch;
mod tool_commit;
mod turn_prep;

#[cfg(test)]
mod tests;

pub(super) use turn_prep::{
    build_turn_context_and_sync_task_state, prepare_turn_history_and_budget,
};
pub(crate) use turn_prep::{calibrated_outer_history_budget, effective_history_budget};

pub(super) enum PhaseItem<T> {
    Event(AgentEvent),
    Done(T),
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

    /// True when the outer runner initiated this stream with a synthetic
    /// continuation prompt (e.g. idle background-task auto-resume) rather than
    /// a real user turn message.
    pub synthetic_continuation: bool,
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

            synthetic_continuation: false,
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

    /// Mark this stream as a synthetic continuation turn so session language
    /// heuristics read prior user history rather than the synthetic prompt.
    pub fn with_synthetic_continuation(mut self, enabled: bool) -> Self {
        self.synthetic_continuation = enabled;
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
pub(super) fn resolve_effective_user_message(
    synthetic_continuation: bool,
    user_message: &str,
    memory: &[crate::agent::types::AgentMessage],
) -> String {
    if synthetic_continuation {
        memory
            .iter()
            .rev()
            .find(|m| m.role == "user" && !m.content.trim().is_empty())
            .map(|m| m.content.to_string())
            .unwrap_or_default()
    } else {
        user_message.to_string()
    }
}

pub(super) enum InitialStreamMode {
    Text {
        intent_event: Option<AgentEvent>,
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
    // On synthetic background-task auto-continuation turns, `user_message` is a
    // harness-generated English trigger ("while t2 is still running..."). Keep
    // that trigger only for the Round 1 prompt/token budget, while routing intent,
    // Tool Graph, Gate 3, guards, and Round 2+ `Original user request:` through
    // the latest real user turn from memory.
    let effective_user_message = if safeguards.synthetic_continuation {
        let st = internal_state.read().await;
        resolve_effective_user_message(true, &user_message, &st.memory)
    } else {
        user_message.clone()
    };
    let (turn_context, continuation_note) = build_turn_context_and_sync_task_state(
        &llm_interface,
        &internal_state,
        &effective_user_message,
        conversation_summary.clone(),
        summary_up_to_index,
        call_site_turn,
    )
    .await;

    // === INTENT RECOGNITION: Understand user intent before LLM call ===
    let (intent_event, plan_steps) = if safeguards.synthetic_continuation {
        (None, Vec::new())
    } else {
        let classifier = IntentClassifier::default();
        let intent_result = classifier.classify(&effective_user_message);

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
            IntentCategory::Help => {
                vec![("识别帮助请求意图", "Intent"), ("提供使用说明", "Response")]
            }
            IntentCategory::General => vec![("理解用户问题", "Intent"), ("生成回复", "Response")],
        };
        (Some(intent_event), plan_steps)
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
    let intent_tier =
        if safeguards.synthetic_continuation && effective_user_message.trim().is_empty() {
            crate::tool_graph::IntentTier::T1ReadOnlyTriage
        } else {
            crate::tool_graph::classify_intent_tier(&effective_user_message, false)
        };
    let stream_result = if !safeguards.synthetic_continuation
        && tool_graph_on
        && intent_tier == crate::tool_graph::IntentTier::T0PureAdvisory
    {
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
        effective_user_message,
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
    first_call_without_feedback: bool,
    call_site_turn: u64,
    mode: InitialStreamMode,
    intent_tier: crate::tool_graph::IntentTier,
) -> AgentEventStream {
    Box::pin(async_stream::stream! {
        // Owner-scoped lease teardown: only THIS stream's Prepared/Running
        // ops are abandoned on interrupt/drop/timeout — never sibling turns.
        let stream_owner = crate::agent::task_continuity::new_stream_owner();
        let lease_drop_reason = match &mode {
            InitialStreamMode::Text { .. } => "stream dropped or timed out",
            InitialStreamMode::Multimodal { .. } => "stream dropped or timed out (multimodal)",
        };
        let _stream_lease_guard = crate::agent::task_continuity::StreamLeaseGuard::new(
            internal_state.clone(),
            stream_owner.clone(),
            lease_drop_reason,
        );

        let (mut rt, init_events) = state::init_turn_state(
            llm_interface,
            internal_state,
            tools,
            user_message,
            initial_stream,
            safeguards,
            turn_context,
            effective_max,
            first_call_without_feedback,
            call_site_turn,
            mode,
            intent_tier,
            stream_owner,
        )
        .await;
        for ev in init_events {
            yield ev;
        }

        'multi_round_loop: loop {
            let prep_outcome = {
                let mut phase = round_prep::run_round_prep(&mut rt);
                let mut out = round_prep::RoundPrepOutcome::BreakLoop;
                while let Some(item) = phase.next().await {
                    match item {
                        PhaseItem::Event(ev) => yield ev,
                        PhaseItem::Done(res) => out = res,
                    }
                }
                out
            };
            if matches!(prep_outcome, round_prep::RoundPrepOutcome::BreakLoop) {
                break 'multi_round_loop;
            }

            let stream_outcome = {
                let mut phase = stream_phase::run_stream_phase(&mut rt);
                let mut out = stream_phase::StreamPhaseOutcome::BreakLoop;
                while let Some(item) = phase.next().await {
                    match item {
                        PhaseItem::Event(ev) => yield ev,
                        PhaseItem::Done(res) => out = res,
                    }
                }
                out
            };
            match stream_outcome {
                stream_phase::StreamPhaseOutcome::Proceed => {}
                stream_phase::StreamPhaseOutcome::ContinueLoop => continue 'multi_round_loop,
                stream_phase::StreamPhaseOutcome::BreakLoop => break 'multi_round_loop,
                stream_phase::StreamPhaseOutcome::ReturnEarly => return,
            }

            if rt.tool_calls_detected {
                let batch_outcome = {
                    let mut phase = tool_batch::run_tool_batch(&mut rt);
                    let mut out = tool_batch::ToolBatchOutcome::ReturnEarly;
                    while let Some(item) = phase.next().await {
                        match item {
                            PhaseItem::Event(ev) => yield ev,
                            PhaseItem::Done(res) => out = res,
                        }
                    }
                    out
                };
                let batch = match batch_outcome {
                    tool_batch::ToolBatchOutcome::Executed(b) => b,
                    tool_batch::ToolBatchOutcome::ReturnEarly => return,
                };

                let commit_outcome = {
                    let mut phase = tool_commit::run_tool_commit(&mut rt, batch);
                    let mut out = tool_commit::ToolCommitOutcome::ContinueLoop;
                    while let Some(item) = phase.next().await {
                        match item {
                            PhaseItem::Event(ev) => yield ev,
                            PhaseItem::Done(res) => out = res,
                        }
                    }
                    out
                };
                let info = match commit_outcome {
                    tool_commit::ToolCommitOutcome::ContinueLoop => continue 'multi_round_loop,
                    tool_commit::ToolCommitOutcome::LoopEnded(info) => info,
                };

                let mut end_phase = final_reply::run_tool_loop_end(&mut rt, info);
                while let Some(item) = end_phase.next().await {
                    if let PhaseItem::Event(ev) = item {
                        yield ev;
                    }
                }
                break 'multi_round_loop;
            } else {
                let no_tool_outcome = {
                    let mut phase = no_tool_reply::run_no_tool_reply(&mut rt);
                    let mut out = no_tool_reply::NoToolOutcome::BreakLoop;
                    while let Some(item) = phase.next().await {
                        match item {
                            PhaseItem::Event(ev) => yield ev,
                            PhaseItem::Done(res) => out = res,
                        }
                    }
                    out
                };
                match no_tool_outcome {
                    no_tool_reply::NoToolOutcome::ContinueLoop => continue 'multi_round_loop,
                    no_tool_reply::NoToolOutcome::BreakLoop => break 'multi_round_loop,
                }
            }
        }

        yield final_reply::build_final_end_event(&mut rt).await;
    })
}

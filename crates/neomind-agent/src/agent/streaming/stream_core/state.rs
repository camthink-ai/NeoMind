use crate::agent::types::{AgentEvent, AgentInternalState, ToolCall};
use crate::llm::LlmInterface;
use std::collections::VecDeque;
use std::sync::Arc;
use std::time::{Duration, Instant};

use super::loop_guards::ChatLoopProgress;
use super::*;

pub(super) const RECENT_CHUNK_WINDOW: usize = 10;
pub(super) const THINKING_TIMEOUT_SECS: u64 = 300;
pub(super) const THINKING_STALL_ABORT_SECS: u64 = 180;
pub(super) const THINKING_STALL_ABORT_CHARS: usize = 28_000;
pub(super) const MAX_TOOL_ITERATIONS: usize = 30;
pub(super) const CHAT_IDENTICAL_ROUNDS_LIMIT: usize = 3;
pub(super) const REUSABLE_TOOLS: &[&str] = &["image_edit", "vision"];
pub(super) const FORESHADOW_CONTINUE_MAX: usize = 3;
pub(super) const FORCED_CONTINUE_MAX: usize = 4;

pub(super) struct ReactTurnState {
    pub(super) llm_interface: Arc<LlmInterface>,
    pub(super) internal_state: Arc<tokio::sync::RwLock<AgentInternalState>>,
    pub(super) tools: Arc<crate::toolkit::ToolRegistry>,
    pub(super) user_message: String,
    pub(super) synthetic_continuation: bool,
    pub(super) safeguards: StreamSafeguards,
    pub(super) turn_context: super::super::context::TurnContext,
    pub(super) effective_max: usize,
    pub(super) call_site_turn: u64,
    pub(super) intent_tier: crate::tool_graph::IntentTier,
    pub(super) stream_owner: crate::agent::task_continuity::StreamOwnerId,
    pub(super) turn_delete_targets: std::collections::HashMap<String, Vec<String>>,
    pub(super) turn_confirmed_bulk_domains: std::collections::HashSet<String>,
    pub(super) has_user_images: bool,
    pub(super) turn_loaded_skills: std::sync::Arc<crate::toolkit::skill_tool::TurnLoadedSkills>,
    pub(super) current_turn_id: u64,
    pub(super) stream: LlmChunkStream,
    pub(super) buffer: String,
    pub(super) yielded_up_to: usize,
    pub(super) last_loop_check_bytes: usize,
    pub(super) stream_loop_aborted: bool,
    pub(super) stream_aborted_on_error: bool,
    pub(super) tool_calls_detected: bool,
    pub(super) tool_calls: Vec<ToolCall>,
    pub(super) content_before_tools: String,
    pub(super) thinking_content: String,
    pub(super) has_content: bool,
    pub(super) has_thinking: bool,
    pub(super) stream_start: Instant,
    pub(super) last_event_time: Instant,
    pub(super) last_progress_time: Instant,
    pub(super) timeout_warned: bool,
    pub(super) recent_chunks: Vec<String>,
    pub(super) thinking_start_time: Option<Instant>,
    pub(super) thinking_timeout_warned: bool,
    pub(super) recently_executed_tools: VecDeque<String>,
    pub(super) recently_executed_commands: VecDeque<String>,
    pub(super) successful_mutations: Vec<String>,
    pub(super) tool_graph_bb: crate::tool_graph::EntityBlackboard,
    pub(super) tg_prior_tools: bool,
    pub(super) tool_iteration_count: usize,
    pub(super) turn_wall_clock_budget: Duration,
    pub(super) turn_started_at: Instant,
    pub(super) all_round_tool_results: Vec<(String, String)>,
    pub(super) has_unrecovered_tool_failure: bool,
    pub(super) last_round_had_failed_tool_call: bool,
    pub(super) recent_failed_tool_calls: usize,
    pub(super) seen_tool_sigs: std::collections::HashSet<String>,
    pub(super) loop_progress: ChatLoopProgress,
    pub(super) thrash_guard: super::loop_guards::ThrashGuard,
    pub(super) skill_exploration: super::super::guard::SkillExplorationBudget,
    pub(super) guide_recovery_pending: bool,
    pub(super) guide_recovery_used: bool,
    pub(super) seen_non_skill_outcomes: std::collections::HashSet<String>,
    pub(super) successful_image_edits_this_turn: usize,
    pub(super) consecutive_unverified_image_edits: usize,
    pub(super) this_turn_edited_urls: std::collections::HashSet<String>,
    pub(super) last_turn_edited_url: Option<String>,
    pub(super) vision_image_set_counts: std::collections::HashMap<String, (usize, String)>,
    pub(super) last_round_success_sigs: std::collections::HashSet<String>,
    pub(super) executed_tool_signatures:
        std::sync::Arc<std::sync::Mutex<std::collections::HashMap<String, String>>>,
    pub(super) failed_tool_signatures:
        std::sync::Arc<std::sync::Mutex<std::collections::HashMap<String, (u32, String)>>>,
    pub(super) web_search_tracker:
        std::sync::Arc<std::sync::Mutex<super::super::dedup::WebSearchTurnTracker>>,
    pub(super) session_prefers_chinese: bool,
    pub(super) round_thinking_map: std::collections::HashMap<u32, String>,
    pub(super) round_contents_map: std::collections::HashMap<u32, String>,
    pub(super) all_rounds_thinking: String,
    pub(super) incomplete_tool_json: bool,
    pub(super) truncation_retries: usize,
    pub(super) truncation_retry_pending: Option<String>,
    pub(super) forced_tool_choice_pending: Option<neomind_core::llm::backend::ToolChoice>,
    pub(super) status_poll_progress_rounds: usize,
    pub(super) narration_nudge_pending: Option<String>,
    pub(super) foreshadow_continues: usize,
    pub(super) post_failure_foreshadow_continues: usize,
    pub(super) consecutive_foreshadow_stalls: usize,
    pub(super) transient_guard_assistant: Option<String>,
    pub(super) no_execution_requested: bool,
    pub(super) greeting_input: bool,
    pub(super) guards_disabled: bool,
    pub(super) round_is_nudge: bool,
    pub(super) round_forces_tool_array_guard: bool,
    pub(super) turn_system_notes: Vec<String>,
    pub(super) hard_budget_degrade_note_sent: bool,
    pub(super) guard_ledger: super::super::guard::GuardLedger,
    pub(super) first_chunk_at: Option<Instant>,
    pub(super) long_thinking_warned: bool,
    pub(super) round_new_calls: usize,
    pub(super) guide_recovery_this_round: bool,
    pub(super) consecutive_same_file_write: Option<(String, usize)>,
    pub(super) file_rewrite_blocks: usize,
    pub(super) total_file_writes_by_path: std::collections::HashMap<String, usize>,
    pub(super) total_file_rewrite_blocks: usize,
    pub(super) unexecuted_shell_file_writes: usize,
    pub(super) unverified_edited_file: Option<String>,
    pub(super) unverified_edit_nudges: usize,
    pub(super) had_shell_failure_before_edit: bool,
    pub(super) round_number_offset: usize,
}

impl ReactTurnState {
    pub(super) fn display_round(&self) -> usize {
        self.tool_iteration_count + 1 + self.round_number_offset
    }

    pub(super) fn original_request_for_llm(&self) -> &str {
        if !self.user_message.trim().is_empty() {
            &self.user_message
        } else if self.synthetic_continuation {
            "Continue based on the background task results above."
        } else {
            &self.user_message
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) async fn init_turn_state(
    llm_interface: Arc<LlmInterface>,
    internal_state: Arc<tokio::sync::RwLock<AgentInternalState>>,
    tools: Arc<crate::toolkit::ToolRegistry>,
    user_message: String,
    initial_stream: LlmChunkStream,
    safeguards: StreamSafeguards,
    turn_context: super::super::context::TurnContext,
    effective_max: usize,
    first_call_without_feedback: bool,
    call_site_turn: u64,
    mode: InitialStreamMode,
    intent_tier: crate::tool_graph::IntentTier,
    stream_owner: crate::agent::task_continuity::StreamOwnerId,
) -> (ReactTurnState, Vec<AgentEvent>) {
    let mut initial_events: Vec<AgentEvent> = Vec::new();
    let turn_delete_targets: std::collections::HashMap<String, Vec<String>> =
        std::collections::HashMap::new();
    let turn_confirmed_bulk_domains: std::collections::HashSet<String> =
        std::collections::HashSet::new();
    {
        let expired = {
            let mut st = internal_state.write().await;
            st.task_state
                .expire_stale_pending_bulk_delete(call_site_turn, user_message.as_str())
        };
        if let Some((pending, reason)) = expired {
            initial_events.push(AgentEvent::BulkDeleteConfirmCleared {
                action_id: pending.action_id,
                reason: reason.to_string(),
            });
        }
    }
    let has_user_images = matches!(&mode, InitialStreamMode::Multimodal { has_images: true });
    let turn_loaded_skills =
        std::sync::Arc::new(crate::toolkit::skill_tool::TurnLoadedSkills::new());
    let current_turn_id = internal_state.read().await.task_state.turn_count;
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
                crate::agent::task_continuity::ConfirmLifecycleNotice::Requested(confirm) => {
                    initial_events.push(AgentEvent::authorize_confirm_request(&confirm));
                }
                crate::agent::task_continuity::ConfirmLifecycleNotice::Removed {
                    request_id,
                    reason,
                } => {
                    initial_events.push(AgentEvent::authorize_confirm_removed(request_id, reason));
                }
            }
        }
        for note in sys_notes {
            initial_events.push(AgentEvent::system_note(note));
        }
    }
    let stream = initial_stream;
    let buffer = String::new();
    let yielded_up_to: usize = 0;
    let last_loop_check_bytes: usize = 0;
    let stream_loop_aborted = false;
    let stream_aborted_on_error = false;
    let tool_calls_detected = false;
    let tool_calls: Vec<ToolCall> = Vec::new();
    let content_before_tools = String::new();
    let thinking_content = String::new();
    let has_content = false;
    let has_thinking = false;
    let stream_start = Instant::now();
    let mut last_event_time = Instant::now();
    let last_progress_time = Instant::now();
    let timeout_warned = false;
    let recent_chunks: Vec<String> = Vec::new();
    let thinking_start_time: Option<Instant> = None;
    let thinking_timeout_warned = false;
    let recently_executed_tools: VecDeque<String> = VecDeque::new();
    let recently_executed_commands: VecDeque<String> = VecDeque::new();
    let successful_mutations: Vec<String> = Vec::new();
    let (tool_graph_bb, tg_prior_tools) = {
        let st = internal_state.read().await;
        let mut bb =
            crate::tool_graph::EntityBlackboard::begin_turn_from(&st.tool_graph_blackboard);
        bb.platform_intent_seen |= crate::tool_graph::has_platform_domain_cue(&user_message);
        bb.platform_intent_persisted |=
            crate::tool_graph::has_explicit_session_platform_cue(&user_message);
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
    let tool_iteration_count = 0usize;
    let turn_wall_clock_budget = std::time::Duration::from_secs(
        neomind_storage::AgentDefaults::get().chat_turn_timeout_secs,
    );
    let turn_started_at = Instant::now();
    let mut all_round_tool_results: Vec<(String, String)> = Vec::new();
    let mut has_unrecovered_tool_failure = false;
    let has_injected_bg_results = {
        // On idle auto-continuation (Path B), `st.memory` ends directly with
        // `[assistant(bg_*), tool(bg_*)]` and no trailing user message. Seed
        // this turn's result/failure trackers from those injected results so
        // backend-error or forced-summary fallbacks include `bg_*` accurately.
        let st = internal_state.read().await;
        let bg_floor = super::turn_prep::prior_len_excluding_unanswered_bg_results(
            &st.memory,
            st.memory.len(),
        );
        if bg_floor < st.memory.len() {
            for msg in &st.memory[bg_floor..] {
                if msg.role == "tool" {
                    let tool_name = msg
                        .tool_call_name
                        .clone()
                        .unwrap_or_else(|| "shell".to_string());
                    all_round_tool_results.push((tool_name, msg.content.to_string()));
                    if serde_json::from_str::<serde_json::Value>(msg.content.as_ref())
                        .ok()
                        .is_some_and(|v| v.get("exit_code").and_then(|c| c.as_i64()) != Some(0))
                    {
                        has_unrecovered_tool_failure = true;
                    }
                }
            }
            true
        } else {
            false
        }
    };
    let round_number_offset =
        usize::from(safeguards.synthetic_continuation && has_injected_bg_results);
    let last_round_had_failed_tool_call = false;
    let recent_failed_tool_calls: usize = 0;
    let seen_tool_sigs: std::collections::HashSet<String> = std::collections::HashSet::new();
    let loop_progress = ChatLoopProgress::default();
    let skill_exploration = super::super::guard::SkillExplorationBudget::default();
    let guide_recovery_pending = false;
    let guide_recovery_used = false;
    let seen_non_skill_outcomes = std::collections::HashSet::new();
    let successful_image_edits_this_turn: usize = 0;
    let consecutive_unverified_image_edits: usize = 0;
    let this_turn_edited_urls: std::collections::HashSet<String> = std::collections::HashSet::new();
    let last_turn_edited_url: Option<String> = None;
    let vision_image_set_counts: std::collections::HashMap<String, (usize, String)> =
        std::collections::HashMap::new();
    let last_round_success_sigs: std::collections::HashSet<String> =
        std::collections::HashSet::new();
    let executed_tool_signatures: std::sync::Arc<
        std::sync::Mutex<std::collections::HashMap<String, String>>,
    > = std::sync::Arc::new(std::collections::HashMap::new().into());
    let failed_tool_signatures: std::sync::Arc<
        std::sync::Mutex<std::collections::HashMap<String, (u32, String)>>,
    > = std::sync::Arc::new(std::collections::HashMap::new().into());
    let web_search_tracker: std::sync::Arc<
        std::sync::Mutex<super::super::dedup::WebSearchTurnTracker>,
    > = std::sync::Arc::new(super::super::dedup::WebSearchTurnTracker::new().into());
    let session_prefers_chinese = {
        let mem = internal_state.read().await;
        let recent: Vec<&str> = mem
            .memory
            .iter()
            .rev()
            .filter(|m| m.role == "user")
            .map(|m| m.content.as_ref())
            .collect();
        let current_for_lang = if safeguards.synthetic_continuation {
            ""
        } else {
            user_message.as_str()
        };
        super::loop_guards::resolve_session_prefers_chinese(current_for_lang, &recent)
    };
    let round_thinking_map: std::collections::HashMap<u32, String> =
        std::collections::HashMap::new();
    let round_contents_map: std::collections::HashMap<u32, String> =
        std::collections::HashMap::new();
    let all_rounds_thinking = String::new();
    let incomplete_tool_json = false;
    let truncation_retries: usize = 0;
    let truncation_retry_pending: Option<String> = None;
    let forced_tool_choice_pending: Option<neomind_core::llm::backend::ToolChoice> = None;
    let status_poll_progress_rounds: usize = 0;
    let narration_nudge_pending: Option<String> = None;
    let foreshadow_continues = 0usize;
    let post_failure_foreshadow_continues = 0usize;
    let consecutive_foreshadow_stalls = 0usize;
    let transient_guard_assistant: Option<String> = None;
    let no_execution_requested = crate::agent::user_requested_no_execution(&user_message)
        || (crate::tool_graph::is_enabled()
            && intent_tier == crate::tool_graph::IntentTier::T0PureAdvisory);
    let greeting_input = crate::agent::is_simple_greeting(&user_message);
    let guards_disabled =
        super::super::guard::guards_disabled(std::env::var("NEOMIND_GUARD_MODE").ok().as_deref());
    let round_is_nudge = false;
    let round_forces_tool_array_guard = false;
    let mut turn_system_notes: Vec<String> = Vec::new();
    let mut hard_budget_degrade_note_sent = false;
    let mut guard_ledger = super::super::guard::GuardLedger::new();
    if no_execution_requested {
        guard_ledger.record(
            super::super::guard::GuardKind::PlanOnlySuppression,
            super::super::guard::GuardOutcome::Suppressed,
            0,
            "user asked for a plan",
        );
    }
    if guards_disabled {
        guard_ledger.record(
            super::super::guard::GuardKind::GuardsDisabled,
            super::super::guard::GuardOutcome::Suppressed,
            0,
            "guard_mode_off",
        );
    }
    match mode {
        InitialStreamMode::Text {
            intent_event,
            plan_steps,
        } => {
            if let Some(ev) = intent_event {
                initial_events.push(ev);
                last_event_time = Instant::now();
            }
            for (step, stage) in &plan_steps {
                initial_events.push(AgentEvent::plan(*step, *stage));
            }
        }
        InitialStreamMode::Multimodal { has_images } => {
            if has_images {
                initial_events.push(AgentEvent::progress("正在分析图像...", "analyzing", 0));
                last_event_time = Instant::now();
            }
        }
    }
    if first_call_without_feedback
        && !(crate::tool_graph::is_enabled()
            && intent_tier == crate::tool_graph::IntentTier::T0PureAdvisory)
    {
        hard_budget_degrade_note_sent = true;
        let note = super::turn_prep::hard_budget_degrade_note().to_string();
        turn_system_notes.push(note.clone());
        initial_events.push(AgentEvent::system_note(note));
    }
    let synthetic_continuation = safeguards.synthetic_continuation;
    let rt = ReactTurnState {
        llm_interface,
        internal_state,
        tools,
        user_message,
        synthetic_continuation,
        safeguards,
        turn_context,
        effective_max,
        call_site_turn,
        intent_tier,
        stream_owner,
        turn_delete_targets,
        turn_confirmed_bulk_domains,
        has_user_images,
        turn_loaded_skills,
        current_turn_id,
        stream,
        buffer,
        yielded_up_to,
        last_loop_check_bytes,
        stream_loop_aborted,
        stream_aborted_on_error,
        tool_calls_detected,
        tool_calls,
        content_before_tools,
        thinking_content,
        has_content,
        has_thinking,
        stream_start,
        last_event_time,
        last_progress_time,
        timeout_warned,
        recent_chunks,
        thinking_start_time,
        thinking_timeout_warned,
        recently_executed_tools,
        recently_executed_commands,
        successful_mutations,
        tool_graph_bb,
        tg_prior_tools,
        tool_iteration_count,
        turn_wall_clock_budget,
        turn_started_at,
        all_round_tool_results,
        has_unrecovered_tool_failure,
        last_round_had_failed_tool_call,
        recent_failed_tool_calls,
        seen_tool_sigs,
        loop_progress,
        thrash_guard: super::loop_guards::ThrashGuard::default(),
        skill_exploration,
        guide_recovery_pending,
        guide_recovery_used,
        seen_non_skill_outcomes,
        successful_image_edits_this_turn,
        consecutive_unverified_image_edits,
        this_turn_edited_urls,
        last_turn_edited_url,
        vision_image_set_counts,
        last_round_success_sigs,
        executed_tool_signatures,
        failed_tool_signatures,
        web_search_tracker,
        session_prefers_chinese,
        round_thinking_map,
        round_contents_map,
        all_rounds_thinking,
        incomplete_tool_json,
        truncation_retries,
        truncation_retry_pending,
        forced_tool_choice_pending,
        status_poll_progress_rounds,
        narration_nudge_pending,
        foreshadow_continues,
        post_failure_foreshadow_continues,
        consecutive_foreshadow_stalls,
        transient_guard_assistant,
        no_execution_requested,
        greeting_input,
        guards_disabled,
        round_is_nudge,
        round_forces_tool_array_guard,
        turn_system_notes,
        hard_budget_degrade_note_sent,
        guard_ledger,
        first_chunk_at: None,
        long_thinking_warned: false,
        round_new_calls: 0,
        guide_recovery_this_round: false,
        consecutive_same_file_write: None,
        file_rewrite_blocks: 0,
        total_file_writes_by_path: std::collections::HashMap::new(),
        total_file_rewrite_blocks: 0,
        unexecuted_shell_file_writes: 0,
        unverified_edited_file: None,
        unverified_edit_nudges: 0,
        had_shell_failure_before_edit: false,
        round_number_offset,
    };
    (rt, initial_events)
}

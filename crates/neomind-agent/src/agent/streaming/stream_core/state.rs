use crate::agent::types::{AgentEvent, AgentInternalState, ToolCall};
use crate::llm::LlmInterface;
use std::collections::VecDeque;
use std::sync::Arc;
use std::time::{Duration, Instant};

use super::loop_guards::LoopGuard;
use super::*;

pub(super) const THINKING_TIMEOUT_SECS: u64 = 300;
pub(super) const THINKING_STALL_ABORT_SECS: u64 = 180;
pub(super) const THINKING_STALL_ABORT_CHARS: usize = 28_000;
pub(super) const MAX_TOOL_ITERATIONS: usize = 30;
pub(super) const CHAT_IDENTICAL_ROUNDS_LIMIT: usize = 3;
pub(super) const REUSABLE_TOOLS: &[&str] = &["image_edit", "vision"];
pub(super) const FORESHADOW_CONTINUE_MAX: usize = 4;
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
    pub(super) stream_owner: crate::agent::task_continuity::StreamOwnerId,
    pub(super) turn_delete_targets: std::collections::HashMap<String, Vec<String>>,
    pub(super) turn_confirmed_bulk_domains:
        std::collections::HashMap<String, Option<std::collections::HashSet<String>>>,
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
    pub(super) thinking_start_time: Option<Instant>,
    pub(super) thinking_timeout_warned: bool,
    pub(super) recently_executed_tools: VecDeque<String>,
    pub(super) recently_executed_commands: VecDeque<String>,
    pub(super) touched_file_paths: std::collections::HashSet<String>,
    pub(super) successful_mutations: Vec<String>,
    pub(super) tool_iteration_count: usize,
    pub(super) turn_wall_clock_budget: Duration,
    pub(super) turn_started_at: Instant,
    pub(super) all_round_tool_results: Vec<(String, String)>,
    pub(super) has_unrecovered_tool_failure: bool,
    pub(super) unrecovered_failure_was_mutating: bool,
    pub(super) last_round_had_failed_tool_call: bool,
    pub(super) last_round_hit_search_breaker: bool,
    pub(super) seen_tool_sigs: std::collections::HashSet<String>,
    pub(super) loop_guard: LoopGuard,
    pub(super) last_round_success_sigs: std::collections::HashSet<String>,
    pub(super) executed_tool_signatures:
        std::sync::Arc<std::sync::Mutex<std::collections::HashMap<String, String>>>,
    pub(super) failed_tool_signatures:
        std::sync::Arc<std::sync::Mutex<std::collections::HashMap<String, (u32, String)>>>,
    pub(super) prefer_known_failure_repeats:
        std::sync::Arc<std::sync::Mutex<std::collections::HashMap<String, usize>>>,
    pub(super) web_search_tracker:
        std::sync::Arc<std::sync::Mutex<super::super::dedup::WebSearchTurnTracker>>,
    pub(super) web_fetch_tracker:
        std::sync::Arc<std::sync::Mutex<super::super::dedup::WebFetchTurnTracker>>,
    pub(super) session_prefers_chinese: bool,
    pub(super) round_thinking_map: std::collections::HashMap<u32, String>,
    pub(super) round_contents_map: std::collections::HashMap<u32, String>,
    pub(super) all_rounds_thinking: String,
    pub(super) incomplete_tool_json: bool,
    pub(super) truncation_retries: usize,
    pub(super) truncation_retry_pending: Option<String>,
    pub(super) stream_error_retries: usize,
    pub(super) initial_running_bg_task_ids: std::collections::HashSet<String>,
    pub(super) forced_tool_choice_pending: Option<neomind_core::llm::backend::ToolChoice>,
    pub(super) narration_nudge_pending: Option<String>,
    pub(super) foreshadow_continues: usize,
    pub(super) guards_disabled: bool,
    pub(super) round_is_nudge: bool,
    pub(super) last_nudge_was_soft_stub: bool,
    pub(super) turn_system_notes: Vec<String>,
    pub(super) hard_budget_degrade_note_sent: bool,
    pub(super) guard_ledger: super::super::guard::GuardLedger,
    pub(super) first_chunk_at: Option<Instant>,
    pub(super) long_thinking_warned: bool,
    pub(super) round_new_calls: usize,
    pub(super) round_number_offset: usize,
    pub(super) image_edit_success_counts: std::collections::HashMap<String, usize>,
}

impl ReactTurnState {
    pub(super) fn effective_max_tool_iterations(&self) -> usize {
        self.safeguards
            .max_tool_rounds_override
            .filter(|&n| n > 0)
            .unwrap_or(MAX_TOOL_ITERATIONS)
    }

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

    /// Filter session-wide running background tasks down to tasks relevant to
    /// THIS turn so a stale background script left running from an earlier turn
    /// cannot suppress Stop Gate or instruct the LLM to stop early on an
    /// unrelated new task.
    pub(super) fn filter_turn_relevant_running_bg(
        &self,
        running_bg: &[crate::toolkit::shell::tasks::BackgroundTaskSnapshot],
    ) -> Vec<crate::toolkit::shell::tasks::BackgroundTaskSnapshot> {
        let called_task_tool = self
            .recently_executed_tools
            .iter()
            .any(|name| crate::tools::resolve_tool_name(name) == "task");
        filter_turn_relevant_bg_tasks(
            running_bg,
            &self.initial_running_bg_task_ids,
            self.synthetic_continuation,
            called_task_tool,
        )
    }
}

pub(super) fn filter_turn_relevant_bg_tasks(
    running_bg: &[crate::toolkit::shell::tasks::BackgroundTaskSnapshot],
    initial_running_bg_ids: &std::collections::HashSet<String>,
    synthetic_continuation: bool,
    called_task_tool_this_turn: bool,
) -> Vec<crate::toolkit::shell::tasks::BackgroundTaskSnapshot> {
    if running_bg.is_empty() {
        return Vec::new();
    }
    if synthetic_continuation || called_task_tool_this_turn {
        return running_bg.to_vec();
    }
    running_bg
        .iter()
        .filter(|task| !initial_running_bg_ids.contains(&task.id))
        .cloned()
        .collect()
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
    stream_owner: crate::agent::task_continuity::StreamOwnerId,
) -> (ReactTurnState, Vec<AgentEvent>) {
    let mut initial_events: Vec<AgentEvent> = Vec::new();
    let turn_delete_targets: std::collections::HashMap<String, Vec<String>> =
        std::collections::HashMap::new();
    let mut turn_confirmed_bulk_domains: std::collections::HashMap<
        String,
        Option<std::collections::HashSet<String>>,
    > = std::collections::HashMap::new();
    {
        let (expired, semantic_domain, cleared_events) = {
            let mut st = internal_state.write().await;
            let cleared = std::mem::take(&mut st.task_state.pending_cleared_bulk_events);
            let sem = st
                .task_state
                .semantic_bulk_confirm_turn
                .as_ref()
                .filter(|(t, _, _)| *t == call_site_turn)
                .map(|(_, d, allowed)| (d.clone(), allowed.clone()));
            // Expire older confirmation markers once past Turn N+1.
            if st
                .task_state
                .semantic_bulk_confirm_turn
                .as_ref()
                .is_some_and(|(t, _, _)| *t + 1 < call_site_turn)
            {
                st.task_state.semantic_bulk_confirm_turn = None;
            }
            let exp = if sem.is_some() || !cleared.is_empty() {
                None
            } else {
                st.task_state
                    .expire_stale_pending_bulk_delete(call_site_turn, user_message.as_str())
            };
            (exp, sem, cleared)
        };
        if let Some((domain, allowed)) = semantic_domain {
            turn_confirmed_bulk_domains.insert(domain, allowed);
        }
        for (action_id, reason) in cleared_events {
            initial_events.push(AgentEvent::BulkDeleteConfirmCleared { action_id, reason });
        }
        if let Some((pending, reason)) = expired {
            initial_events.push(AgentEvent::BulkDeleteConfirmCleared {
                action_id: pending.action_id,
                reason: reason.to_string(),
            });
        }
    }
    let has_user_images = matches!(&mode, InitialStreamMode::Multimodal { has_images: true });
    let prior_skill_authoring_pending = {
        let st = internal_state.read().await;
        crate::toolkit::skill_tool::TurnLoadedSkills::has_pending_skill_authoring_in_memory(
            &st.memory,
            &user_message,
        )
    };
    let turn_loaded_skills = std::sync::Arc::new(
        crate::toolkit::skill_tool::TurnLoadedSkills::for_turn_with_history(
            &user_message,
            prior_skill_authoring_pending,
        ),
    );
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
    let thinking_start_time: Option<Instant> = None;
    let thinking_timeout_warned = false;
    let recently_executed_tools: VecDeque<String> = VecDeque::new();
    let recently_executed_commands: VecDeque<String> = VecDeque::new();
    let successful_mutations: Vec<String> = Vec::new();
    {
        let mut st = internal_state.write().await;
        if st
            .pending_host_mutation_turn
            .is_some_and(|pending| call_site_turn > pending.saturating_add(1))
        {
            st.pending_host_mutation_turn = None;
        }
    }
    let tool_iteration_count = 0usize;
    let turn_wall_clock_budget = safeguards
        .turn_wall_clock_budget_override
        .filter(|d| !d.is_zero())
        .unwrap_or_else(|| {
            std::time::Duration::from_secs(
                neomind_storage::AgentDefaults::get().chat_turn_timeout_secs,
            )
        });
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
    let initial_running_bg_task_ids: std::collections::HashSet<String> = tools
        .get("shell")
        .and_then(|t| {
            t.try_as_any()
                .and_then(|a| a.downcast_ref::<crate::toolkit::shell::ShellTool>())
                .map(|s| {
                    s.list_running_background_tasks()
                        .into_iter()
                        .map(|task| task.id)
                        .collect()
                })
        })
        .unwrap_or_default();
    let seen_tool_sigs: std::collections::HashSet<String> = std::collections::HashSet::new();
    let loop_guard = LoopGuard::default();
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
    let web_fetch_tracker: std::sync::Arc<
        std::sync::Mutex<super::super::dedup::WebFetchTurnTracker>,
    > = std::sync::Arc::new(super::super::dedup::WebFetchTurnTracker::new().into());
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
    let narration_nudge_pending: Option<String> = None;
    let foreshadow_continues = 0usize;
    let guards_disabled =
        super::super::guard::guards_disabled(std::env::var("NEOMIND_GUARD_MODE").ok().as_deref());
    let round_is_nudge = false;
    let last_nudge_was_soft_stub = false;
    let mut turn_system_notes: Vec<String> = Vec::new();
    let mut hard_budget_degrade_note_sent = false;
    let mut guard_ledger = super::super::guard::GuardLedger::new();
    if guards_disabled {
        guard_ledger.record(
            super::super::guard::GuardKind::GuardsDisabled,
            super::super::guard::GuardOutcome::Suppressed,
            0,
            "guard_mode_off",
        );
    }
    match mode {
        InitialStreamMode::Text => {}
        InitialStreamMode::Multimodal { has_images } => {
            if has_images {
                initial_events.push(AgentEvent::progress("正在分析图像...", "analyzing", 0));
                last_event_time = Instant::now();
            }
        }
    }
    if first_call_without_feedback {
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
        thinking_start_time,
        thinking_timeout_warned,
        recently_executed_tools,
        recently_executed_commands,
        touched_file_paths: std::collections::HashSet::new(),
        successful_mutations,
        tool_iteration_count,
        turn_wall_clock_budget,
        turn_started_at,
        all_round_tool_results,
        has_unrecovered_tool_failure,
        unrecovered_failure_was_mutating: false,
        last_round_had_failed_tool_call,
        last_round_hit_search_breaker: false,
        seen_tool_sigs,
        loop_guard,
        last_round_success_sigs,
        executed_tool_signatures,
        failed_tool_signatures,
        prefer_known_failure_repeats: std::sync::Arc::new(std::sync::Mutex::new(
            std::collections::HashMap::new(),
        )),
        web_search_tracker,
        web_fetch_tracker,
        session_prefers_chinese,
        round_thinking_map,
        round_contents_map,
        all_rounds_thinking,
        incomplete_tool_json,
        truncation_retries,
        stream_error_retries: 0,
        initial_running_bg_task_ids,
        truncation_retry_pending,
        forced_tool_choice_pending,
        narration_nudge_pending,
        foreshadow_continues,
        guards_disabled,
        round_is_nudge,
        last_nudge_was_soft_stub,
        turn_system_notes,
        hard_budget_degrade_note_sent,
        guard_ledger,
        first_chunk_at: None,
        long_thinking_warned: false,
        round_new_calls: 0,
        round_number_offset,
        image_edit_success_counts: std::collections::HashMap::new(),
    };
    (rt, initial_events)
}

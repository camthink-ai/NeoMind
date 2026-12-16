//! Pure, deterministic turn-continuation policy for streaming ReAct turns (`P1-c-2`).
//!
//! Centralizes every "what should the streaming loop do next?" decision into
//! side-effect-free functions (`decide`, `decide_post_tool`,
//! `decide_truncation_recovery`) so `stream_core.rs` only observes state,
//! calls `TurnPolicy`, records ledger events, and executes the returned
//! `NextAction`.

use neomind_core::llm::backend::ToolChoice;

use super::guard::{GuardKind, GuardOutcome, should_foreshadow_continue, should_label_narration};

/// Bounded turn budget snapshot passed to [`decide`].
#[derive(Debug, Clone)]
pub(crate) struct TurnBudget {
    pub iteration: usize,
    pub max_iterations: usize,
    pub wall_clock_exhausted: bool,
    pub truncation_retries: usize,
    pub max_truncation_retries: usize,
    pub foreshadow_continues: usize,
    pub post_failure_foreshadow_continues: usize,
    pub max_foreshadow_continues: usize,
    pub consecutive_foreshadow_stalls: usize,
    pub forced_continue_max: usize,
}

impl TurnBudget {
    pub(crate) fn iteration_budget_left(&self) -> bool {
        self.iteration < self.max_iterations.saturating_sub(1)
    }

    pub(crate) fn turn_end_forced_used(&self) -> usize {
        self.foreshadow_continues
    }

    pub(crate) fn shared_continue_budget_left(&self) -> bool {
        self.turn_end_forced_used() < self.forced_continue_max
    }
}

/// Pure view of `TaskState` relevant to continuation vs termination.
#[derive(Debug, Clone, Default)]
pub(crate) struct TaskStateView {
    pub has_active_unfinished_op: bool,
    pub has_successful_mutations: bool,
    pub any_failed_tool_call: bool,
    pub failed_tool_calls: usize,
    pub has_unverified_post_run_edit: bool,
    pub file_rewrite_stalled: bool,
    pub has_running_bg_tasks: bool,
}

/// Behavioral and backend policy configuration for the current turn.
#[derive(Debug, Clone)]
pub(crate) struct GuardPolicy {
    pub guards_disabled: bool,
    pub no_execution_requested: bool,
    pub greeting_input: bool,
    pub native_tools: bool,
    /// P1-c-3 switch: when `true`, an active unfinished TaskState operation in a
    /// non-greeting, non-plan-only turn triggers `ForceToolRound` even without an
    /// `ACTION_PROMISE_PATTERNS` phrase hit, and default mode allows bounded
    /// foreshadow retries up to `max_foreshadow_continues`.
    pub task_state_primary_signal: bool,
}

/// Round-end observation when no tool calls were produced.
#[derive(Debug, Clone)]
pub(crate) struct NoToolObservation {
    pub is_narration_reply: bool,
    pub tail_promises_action: bool,
    pub is_degenerate_output: bool,
    pub is_repetitive_loop: bool,
    pub round_is_nudge: bool,
    pub reply_chars: usize,
    pub search_breaker_tripped: bool,
}

/// Round-end observation right after executing tool calls.
#[derive(Debug, Clone)]
#[allow(dead_code)]
pub(crate) struct PostToolObservation {
    pub wall_clock_exhausted: bool,
    pub chat_repeating: bool,
    pub try_guide_recovery: bool,
    pub skill_exploration_exhausted: bool,
    pub iteration_at_cap: bool,
}

/// Reason why a turn transitions to finalization/summary.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum FinalizeReason {
    BackendUnavailable,
    BudgetExhausted,
    RepeatedNoProgress,
    SkillExplorationExhausted,
    PostMutationSummary,
}

/// Canonical next-step decision returned by `TurnPolicy`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum NextAction {
    /// Continue into the next ReAct round after tool execution (or retry).
    ContinueLoop,
    /// Force another round requiring tool use to deliver unfinished work.
    ForceToolRound {
        kind: GuardKind,
        tool_choice: Option<ToolChoice>,
        directive: String,
        reason: &'static str,
    },
    /// Retry once after a `finish_reason = length` truncation without valid tool calls.
    RecoverTruncated { directive: &'static str },
    /// Terminate the loop and produce a tool-free summary / fallback explanation.
    FinalizeWithSummary { reason: FinalizeReason },
    /// Normal completion without further rounds.
    Complete,
}

/// Decision bundled with exact `guard_ledger` events to emit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PolicyDecision {
    pub action: NextAction,
    pub ledger_events: Vec<(GuardKind, GuardOutcome, &'static str)>,
}

/// Decide whether a `finish_reason = length` round with zero valid tool calls
/// should issue one concise retry (`RecoverTruncated`) or fall through to completion.
pub(crate) fn decide_truncation_recovery(
    saw_finish_length: bool,
    tool_calls_detected: bool,
    yielded_up_to: usize,
    trimmed_chars: usize,
    budget: &TurnBudget,
    policy: &GuardPolicy,
) -> Option<NextAction> {
    if !saw_finish_length || tool_calls_detected {
        return None;
    }
    let can_retry = budget.truncation_retries < budget.max_truncation_retries
        && !policy.guards_disabled
        && budget.iteration_budget_left()
        && !budget.wall_clock_exhausted
        && (yielded_up_to == 0 || trimmed_chars < 200);
    if can_retry {
        let directive = "Your previous output was truncated before completing. Emit one complete, concise tool call or a concise direct answer in the user's language.";
        Some(NextAction::RecoverTruncated { directive })
    } else {
        None
    }
}

/// Decide after a tool-execution round whether the loop should continue or force-summarize.
pub(crate) fn decide_post_tool(obs: &PostToolObservation) -> NextAction {
    if obs.skill_exploration_exhausted {
        return NextAction::FinalizeWithSummary {
            reason: FinalizeReason::SkillExplorationExhausted,
        };
    }
    if obs.chat_repeating {
        return NextAction::FinalizeWithSummary {
            reason: FinalizeReason::RepeatedNoProgress,
        };
    }
    if obs.wall_clock_exhausted || obs.iteration_at_cap {
        return NextAction::FinalizeWithSummary {
            reason: FinalizeReason::BudgetExhausted,
        };
    }
    NextAction::ContinueLoop
}

/// Decide what to do when an LLM stream failed even after backend-level retries.
pub(crate) fn decide_backend_error(has_prior_tool_results: bool) -> NextAction {
    if has_prior_tool_results {
        NextAction::FinalizeWithSummary {
            reason: FinalizeReason::BackendUnavailable,
        }
    } else {
        NextAction::Complete
    }
}

/// Decide what to do when a round finished with NO executable tool calls.
pub(crate) fn decide_no_tool(
    obs: &NoToolObservation,
    budget: &TurnBudget,
    task: &TaskStateView,
    policy: &GuardPolicy,
    user_lang_hint: &str,
    _raw_response_lang_hint: &str,
) -> PolicyDecision {
    let mut ledger_events = Vec::new();
    if task.has_running_bg_tasks
        && !task.has_unverified_post_run_edit
        && !obs.is_degenerate_output
        && !obs.is_repetitive_loop
    {
        if obs.is_narration_reply {
            ledger_events.push((
                GuardKind::ForeshadowContinue,
                GuardOutcome::Suppressed,
                "waiting_on_bg_tasks",
            ));
            ledger_events.push((
                GuardKind::NarrationLabel,
                GuardOutcome::Suppressed,
                "waiting_on_bg_tasks",
            ));
        }
        return PolicyDecision {
            action: NextAction::Complete,
            ledger_events,
        };
    }

    let iteration_budget_left = budget.iteration_budget_left();
    let wall_clock_left = !budget.wall_clock_exhausted;
    let shared_continue_budget_left = budget.shared_continue_budget_left();

    // Foreshadow-continue / TaskState unfinished-op recovery
    let unverified_edit_signal =
        task.has_unverified_post_run_edit && !obs.round_is_nudge && !obs.is_degenerate_output;
    let unfinished_signal = (policy.task_state_primary_signal
        && task.has_active_unfinished_op
        && !obs.round_is_nudge
        && !obs.is_degenerate_output)
        || unverified_edit_signal;
    let needs_action_retry = obs.is_narration_reply || unfinished_signal;

    let has_tool_failure =
        task.any_failed_tool_call || task.failed_tool_calls > 0 || obs.search_breaker_tripped;
    let repeated_failure_substantive_reply = !unfinished_signal
        && !obs.is_repetitive_loop
        && !obs.tail_promises_action
        && !task.file_rewrite_stalled
        && task.failed_tool_calls >= 2
        && obs.reply_chars >= 200;
    let post_failure_retry_exhausted = has_tool_failure
        && budget.post_failure_foreshadow_continues >= 1
        && (!unfinished_signal || task.file_rewrite_stalled || obs.is_repetitive_loop);
    let stalled_rewrite_narration =
        task.file_rewrite_stalled && obs.is_narration_reply && !unfinished_signal;
    let post_mutation_substantive_or_deep = task.has_successful_mutations
        && !unfinished_signal
        && !obs.is_repetitive_loop
        && !obs.is_degenerate_output
        && ((!obs.tail_promises_action && obs.reply_chars >= 240) || budget.iteration >= 8);
    let stall_gate = if policy.task_state_primary_signal {
        true
    } else {
        budget.consecutive_foreshadow_stalls == 0
    };
    let foreshadow_continue_allowed = !policy.guards_disabled
        && !obs.search_breaker_tripped
        && shared_continue_budget_left
        && !repeated_failure_substantive_reply
        && !post_failure_retry_exhausted
        && !stalled_rewrite_narration
        && !post_mutation_substantive_or_deep
        && should_foreshadow_continue(
            needs_action_retry,
            budget.foreshadow_continues < budget.max_foreshadow_continues && stall_gate,
            policy.no_execution_requested,
            policy.greeting_input,
            iteration_budget_left,
            wall_clock_left,
        );

    if !foreshadow_continue_allowed && obs.is_narration_reply {
        let (outcome, reason) = if policy.guards_disabled {
            (GuardOutcome::Suppressed, "guard_mode_off")
        } else if policy.no_execution_requested {
            (GuardOutcome::Suppressed, "plan_only")
        } else {
            let reason = if obs.search_breaker_tripped {
                "search_breaker_tripped"
            } else if repeated_failure_substantive_reply {
                "repeated_tool_failures"
            } else if stalled_rewrite_narration {
                "file_rewrite_stalled"
            } else if post_mutation_substantive_or_deep {
                if !obs.tail_promises_action && obs.reply_chars >= 240 {
                    "post_mutation_substantive_reply"
                } else {
                    "post_mutation_deep_round"
                }
            } else if post_failure_retry_exhausted {
                "post_failure_budget_exhausted"
            } else if !shared_continue_budget_left {
                "shared_budget_exhausted"
            } else if !stall_gate {
                "consecutive_stall"
            } else if budget.foreshadow_continues >= budget.max_foreshadow_continues {
                "budget_exhausted"
            } else if policy.greeting_input {
                "greeting_input"
            } else if !iteration_budget_left {
                "iteration_cap"
            } else {
                "wall_clock"
            };
            (GuardOutcome::Skipped, reason)
        };
        ledger_events.push((GuardKind::ForeshadowContinue, outcome, reason));
    }

    if foreshadow_continue_allowed {
        let reason = if unverified_edit_signal && !obs.is_narration_reply {
            "unverified_post_run_edit"
        } else if obs.is_narration_reply {
            "foreshadow_without_tool"
        } else {
            "active_task_unfinished_op"
        };
        ledger_events.push((GuardKind::ForeshadowContinue, GuardOutcome::Fired, reason));
        let directive = if reason == "unverified_post_run_edit" {
            "You modified a file after running/checking it earlier in this turn, and have not re-run verification since the edit. Run the verification command now, or summarize verified results in the user's language if no re-run is needed.".to_string()
        } else {
            crate::agent::narration_nudge_prompt_for_mode(user_lang_hint, policy.native_tools)
                .to_string()
        };
        let deescalate_after_failure = has_tool_failure && !unfinished_signal;
        let tool_choice = if !policy.no_execution_requested
            && !policy.greeting_input
            && !policy.guards_disabled
            && !deescalate_after_failure
            && (if reason == "unverified_post_run_edit" {
                obs.reply_chars < 200
            } else {
                !task.has_successful_mutations || task.has_active_unfinished_op
            }) {
            if reason == "unverified_post_run_edit"
                && task.file_rewrite_stalled
                && policy.native_tools
            {
                Some(ToolChoice::Named("shell".to_string()))
            } else {
                Some(ToolChoice::Required)
            }
        } else if task.file_rewrite_stalled
            && task.has_unverified_post_run_edit
            && policy.native_tools
            && !policy.no_execution_requested
            && !policy.greeting_input
            && !policy.guards_disabled
            && !deescalate_after_failure
            && obs.reply_chars < 200
        {
            Some(ToolChoice::Named("shell".to_string()))
        } else {
            None
        };
        return PolicyDecision {
            action: NextAction::ForceToolRound {
                kind: GuardKind::ForeshadowContinue,
                tool_choice,
                directive,
                reason,
            },
            ledger_events,
        };
    }

    // Turn-end narration label / post-mutation grounded summary:
    // Tighten NarrationLabel so bare first-round replies (before any continue or
    // successful mutation) are never mislabeled, while turns that exhausted a
    // foreshadow continue with an unresolved TaskState action still emit a note.
    let continue_or_mutation = budget.foreshadow_continues > 0 || task.has_successful_mutations;
    let unresolved_after_continue = budget.foreshadow_continues > 0
        && policy.task_state_primary_signal
        && task.has_active_unfinished_op
        && !task.has_successful_mutations
        && !obs.is_degenerate_output;
    let suppress_post_mutation_clean_reply =
        post_mutation_substantive_or_deep && !obs.tail_promises_action && obs.reply_chars >= 240;
    let label_allowed = !policy.guards_disabled
        && !repeated_failure_substantive_reply
        && !suppress_post_mutation_clean_reply
        && continue_or_mutation
        && should_label_narration(
            obs.is_narration_reply || unresolved_after_continue,
            policy.no_execution_requested,
            policy.greeting_input,
        );
    if obs.is_narration_reply || unresolved_after_continue {
        ledger_events.push((
            GuardKind::NarrationLabel,
            if label_allowed {
                GuardOutcome::Fired
            } else {
                GuardOutcome::Suppressed
            },
            if label_allowed {
                if obs.is_narration_reply {
                    "turn_ends_on_promise"
                } else {
                    "turn_ends_with_unfinished_action"
                }
            } else if policy.guards_disabled {
                "guard_mode_off"
            } else if repeated_failure_substantive_reply {
                "repeated_tool_failures"
            } else if suppress_post_mutation_clean_reply {
                "post_mutation_substantive_reply"
            } else if policy.no_execution_requested {
                "plan_only"
            } else if policy.greeting_input {
                "greeting_input"
            } else {
                "no_continue_attempted"
            },
        ));
    }

    if label_allowed && task.has_successful_mutations {
        return PolicyDecision {
            action: NextAction::FinalizeWithSummary {
                reason: FinalizeReason::PostMutationSummary,
            },
            ledger_events,
        };
    }

    PolicyDecision {
        action: NextAction::Complete,
        ledger_events,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn default_budget() -> TurnBudget {
        TurnBudget {
            iteration: 0,
            max_iterations: 16,
            wall_clock_exhausted: false,
            truncation_retries: 0,
            max_truncation_retries: 1,
            foreshadow_continues: 0,
            post_failure_foreshadow_continues: 0,
            max_foreshadow_continues: 2,
            consecutive_foreshadow_stalls: 0,
            forced_continue_max: 2,
        }
    }

    fn default_policy() -> GuardPolicy {
        GuardPolicy {
            guards_disabled: false,
            no_execution_requested: false,
            greeting_input: false,
            native_tools: true,
            task_state_primary_signal: false,
        }
    }

    fn no_tool_obs() -> NoToolObservation {
        NoToolObservation {
            is_narration_reply: false,
            tail_promises_action: false,
            is_degenerate_output: false,
            is_repetitive_loop: false,
            round_is_nudge: false,
            reply_chars: 0,
            search_breaker_tripped: false,
        }
    }

    #[test]
    fn post_tool_covers_all_stop_and_continue_branches() {
        let base = PostToolObservation {
            wall_clock_exhausted: false,
            chat_repeating: false,
            try_guide_recovery: false,
            skill_exploration_exhausted: false,
            iteration_at_cap: false,
        };
        assert_eq!(decide_post_tool(&base), NextAction::ContinueLoop);

        let mut skill = base.clone();
        skill.skill_exploration_exhausted = true;
        assert_eq!(
            decide_post_tool(&skill),
            NextAction::FinalizeWithSummary {
                reason: FinalizeReason::SkillExplorationExhausted
            }
        );

        let mut rep = base.clone();
        rep.chat_repeating = true;
        assert_eq!(
            decide_post_tool(&rep),
            NextAction::FinalizeWithSummary {
                reason: FinalizeReason::RepeatedNoProgress
            }
        );

        let mut wc = base;
        wc.wall_clock_exhausted = true;
        assert_eq!(
            decide_post_tool(&wc),
            NextAction::FinalizeWithSummary {
                reason: FinalizeReason::BudgetExhausted
            }
        );
    }

    #[test]
    fn no_tool_forces_foreshadow_narration_with_tool_choice_required() {
        let mut obs = no_tool_obs();
        obs.is_narration_reply = true;
        let d = decide_no_tool(
            &obs,
            &default_budget(),
            &TaskStateView::default(),
            &default_policy(),
            "帮我查设备",
            "",
        );
        assert!(matches!(
            d.action,
            NextAction::ForceToolRound {
                kind: GuardKind::ForeshadowContinue,
                tool_choice: Some(ToolChoice::Required),
                ..
            }
        ));
    }

    #[test]
    fn no_tool_never_forces_on_greeting_or_plan_only() {
        let mut obs = no_tool_obs();
        obs.is_narration_reply = true;

        let mut plan_pol = default_policy();
        plan_pol.no_execution_requested = true;
        let d1 = decide_no_tool(
            &obs,
            &default_budget(),
            &TaskStateView::default(),
            &plan_pol,
            "只给方案不执行",
            "",
        );
        assert_eq!(d1.action, NextAction::Complete);

        let mut greet_pol = default_policy();
        greet_pol.greeting_input = true;
        let d2 = decide_no_tool(
            &obs,
            &default_budget(),
            &TaskStateView::default(),
            &greet_pol,
            "你好",
            "",
        );
        assert_eq!(d2.action, NextAction::Complete);
    }

    #[test]
    fn task_state_primary_signal_forces_round_without_phrase_hit() {
        let obs = no_tool_obs();
        let mut pol = default_policy();
        pol.task_state_primary_signal = true;
        let task = TaskStateView {
            has_active_unfinished_op: true,
            ..Default::default()
        };
        let d = decide_no_tool(&obs, &default_budget(), &task, &pol, "创建设备", "");
        assert!(matches!(
            d.action,
            NextAction::ForceToolRound {
                kind: GuardKind::ForeshadowContinue,
                tool_choice: Some(ToolChoice::Required),
                reason: "active_task_unfinished_op",
                ..
            }
        ));
    }

    #[test]
    fn post_mutation_retry_skips_tool_choice_required_unless_unfinished_op() {
        let mut obs = no_tool_obs();
        obs.is_narration_reply = true;

        // Mutation already succeeded and no unfinished op -> keep ForceToolRound
        // advisory (`tool_choice: None`) so the model isn't forced into a redundant write.
        let mut_done = TaskStateView {
            has_successful_mutations: true,
            has_active_unfinished_op: false,
            ..Default::default()
        };
        let d_done = decide_no_tool(
            &obs,
            &default_budget(),
            &mut_done,
            &default_policy(),
            "创建规则",
            "",
        );
        assert!(matches!(
            d_done.action,
            NextAction::ForceToolRound {
                tool_choice: None,
                ..
            }
        ));

        // Mutation succeeded earlier, but an unfinished op remains -> require tool call.
        let mut_unfinished = TaskStateView {
            has_successful_mutations: true,
            has_active_unfinished_op: true,
            ..Default::default()
        };
        let d_unfinished = decide_no_tool(
            &obs,
            &default_budget(),
            &mut_unfinished,
            &default_policy(),
            "创建规则并绑定",
            "",
        );
        assert!(matches!(
            d_unfinished.action,
            NextAction::ForceToolRound {
                tool_choice: Some(ToolChoice::Required),
                ..
            }
        ));
    }

    #[test]
    fn truncation_recovery_fires_once_when_budget_allows() {
        let budget = default_budget();
        let pol = default_policy();
        assert!(matches!(
            decide_truncation_recovery(true, false, 0, 50, &budget, &pol),
            Some(NextAction::RecoverTruncated { .. })
        ));
        let mut exhausted = budget;
        exhausted.truncation_retries = 1;
        assert!(decide_truncation_recovery(true, false, 0, 50, &exhausted, &pol).is_none());
    }

    #[test]
    fn foreshadow_continue_converges_after_tool_failures() {
        let mut pol = default_policy();
        pol.task_state_primary_signal = true;

        // 1) >=2 failed tool calls with substantive explanation (>=200 chars): stop immediately.
        let mut obs_long = no_tool_obs();
        obs_long.is_narration_reply = true;
        obs_long.reply_chars = 240;
        let task_two_fails = TaskStateView {
            any_failed_tool_call: true,
            failed_tool_calls: 2,
            ..Default::default()
        };
        let d_stop = decide_no_tool(
            &obs_long,
            &default_budget(),
            &task_two_fails,
            &pol,
            "分析图片",
            "",
        );
        assert_eq!(d_stop.action, NextAction::Complete);
        assert!(
            d_stop.ledger_events.iter().any(|(k, o, r)| {
                *k == GuardKind::NarrationLabel
                    && *o == GuardOutcome::Suppressed
                    && *r == "repeated_tool_failures"
            }),
            "substantive explanation after >=2 failures must suppress NarrationLabel"
        );
        assert!(d_stop.ledger_events.iter().any(|(k, o, r)| {
            *k == GuardKind::ForeshadowContinue
                && *o == GuardOutcome::Skipped
                && *r == "repeated_tool_failures"
        }));

        // 2) First retry after 1 failure with short reply: allowed, but tool_choice de-escalated to None.
        let mut obs_short = no_tool_obs();
        obs_short.is_narration_reply = true;
        obs_short.reply_chars = 60;
        let task_one_fail = TaskStateView {
            any_failed_tool_call: true,
            failed_tool_calls: 1,
            ..Default::default()
        };
        let d_first = decide_no_tool(
            &obs_short,
            &default_budget(),
            &task_one_fail,
            &pol,
            "分析图片",
            "",
        );
        assert!(matches!(
            d_first.action,
            NextAction::ForceToolRound {
                kind: GuardKind::ForeshadowContinue,
                tool_choice: None,
                ..
            }
        ));

        // 3) Second foreshadow after any tool failure (`post_failure_foreshadow_continues >= 1`): stop.
        let mut budget_used_one = default_budget();
        budget_used_one.foreshadow_continues = 1;
        budget_used_one.post_failure_foreshadow_continues = 1;
        let d_second = decide_no_tool(
            &obs_short,
            &budget_used_one,
            &task_one_fail,
            &pol,
            "分析图片",
            "",
        );
        assert_eq!(d_second.action, NextAction::Complete);
        assert!(d_second.ledger_events.iter().any(|(k, o, r)| {
            *k == GuardKind::ForeshadowContinue
                && *o == GuardOutcome::Skipped
                && *r == "post_failure_budget_exhausted"
        }));

        // 4) A pre-failure foreshadow (`foreshadow_continues = 1`, `post_failure_foreshadow_continues = 0`)
        //    must NOT starve the first post-failure recovery continue.
        let mut pre_failure_spent = default_budget();
        pre_failure_spent.foreshadow_continues = 1;
        pre_failure_spent.post_failure_foreshadow_continues = 0;
        let d_post_fail_allowed = decide_no_tool(
            &obs_short,
            &pre_failure_spent,
            &task_one_fail,
            &pol,
            "运行脚本",
            "",
        );
        assert!(matches!(
            d_post_fail_allowed.action,
            NextAction::ForceToolRound {
                kind: GuardKind::ForeshadowContinue,
                tool_choice: None,
                ..
            }
        ));
    }

    #[test]
    fn repetitive_loop_abort_is_not_treated_as_repeated_failure_substantive_reply() {
        let pol = GuardPolicy {
            guards_disabled: false,
            no_execution_requested: false,
            greeting_input: false,
            native_tools: true,
            task_state_primary_signal: false,
        };
        let task_failed_with_mutations = TaskStateView {
            has_active_unfinished_op: false,
            has_successful_mutations: true,
            any_failed_tool_call: true,
            failed_tool_calls: 4,
            has_unverified_post_run_edit: false,
            ..Default::default()
        };

        // 1) Long aborted loop (`is_repetitive_loop = true`) must trigger ForeshadowContinue
        //    rather than skipping as "repeated_tool_failures".
        let mut loop_obs = no_tool_obs();
        loop_obs.is_narration_reply = true;
        loop_obs.is_repetitive_loop = true;
        loop_obs.reply_chars = 2179;
        let d_loop = decide_no_tool(
            &loop_obs,
            &default_budget(),
            &task_failed_with_mutations,
            &pol,
            "编写脚本收集系统资源并生成 md 报告",
            "",
        );
        assert!(
            matches!(
                d_loop.action,
                NextAction::ForceToolRound {
                    kind: GuardKind::ForeshadowContinue,
                    ..
                }
            ),
            "repetitive loop must not be misclassified as substantive failure explanation: {:?}",
            d_loop.action
        );

        // 2) Once post_failure_foreshadow_continues is spent after tool failures, an aborted
        //    loop must still finalize via PostMutationSummary rather than suppressing NarrationLabel.
        let mut spent_budget = default_budget();
        spent_budget.foreshadow_continues = 1;
        spent_budget.post_failure_foreshadow_continues = 1;
        let d_summary = decide_no_tool(
            &loop_obs,
            &spent_budget,
            &task_failed_with_mutations,
            &pol,
            "编写脚本收集系统资源并生成 md 报告",
            "",
        );
        assert_eq!(
            d_summary.action,
            NextAction::FinalizeWithSummary {
                reason: FinalizeReason::PostMutationSummary,
            }
        );

        // 3) Genuine non-loop substantive failure explanation (`is_repetitive_loop = false`,
        //    reply_chars >= 200) still suppresses both continue and narration label.
        loop_obs.is_repetitive_loop = false;
        let d_substantive = decide_no_tool(
            &loop_obs,
            &default_budget(),
            &task_failed_with_mutations,
            &pol,
            "编写脚本收集系统资源并生成 md 报告",
            "",
        );
        assert_eq!(d_substantive.action, NextAction::Complete);
        assert!(d_substantive.ledger_events.iter().any(|(k, o, r)| {
            *k == GuardKind::ForeshadowContinue
                && *o == GuardOutcome::Skipped
                && *r == "repeated_tool_failures"
        }));
    }

    #[test]
    fn search_breaker_tripped_deescalates_foreshadow_continue_and_suppresses_first_round_label() {
        let mut obs = no_tool_obs();
        obs.is_narration_reply = true;
        obs.search_breaker_tripped = true;
        let decision = decide_no_tool(
            &obs,
            &default_budget(),
            &TaskStateView::default(),
            &default_policy(),
            "帮我查下今天的最新新闻",
            "",
        );
        assert_eq!(decision.action, NextAction::Complete);
        assert!(decision.ledger_events.iter().any(|(k, o, r)| {
            *k == GuardKind::ForeshadowContinue
                && *o == GuardOutcome::Skipped
                && *r == "search_breaker_tripped"
        }));
        assert!(decision.ledger_events.iter().any(|(k, o, r)| {
            *k == GuardKind::NarrationLabel
                && *o == GuardOutcome::Suppressed
                && *r == "no_continue_attempted"
        }));
    }

    #[test]
    fn narration_label_does_not_fire_without_continue_or_mutation() {
        let mut obs = no_tool_obs();
        obs.is_narration_reply = true;
        let mut zero_budget = default_budget();
        zero_budget.max_foreshadow_continues = 0;
        let decision = decide_no_tool(
            &obs,
            &zero_budget,
            &TaskStateView::default(),
            &default_policy(),
            "请明确你要创建的温度阈值",
            "",
        );
        assert_eq!(decision.action, NextAction::Complete);
        assert!(decision.ledger_events.iter().any(|(k, o, r)| {
            *k == GuardKind::NarrationLabel
                && *o == GuardOutcome::Suppressed
                && *r == "no_continue_attempted"
        }));
    }

    #[test]
    fn unresolved_unfinished_op_after_continue_fires_narration_label() {
        let mut obs = no_tool_obs();
        obs.is_narration_reply = false;
        let task = TaskStateView {
            has_active_unfinished_op: true,
            ..Default::default()
        };
        let mut pol = default_policy();
        pol.task_state_primary_signal = true;

        let mut exhausted_budget = default_budget();
        exhausted_budget.foreshadow_continues = exhausted_budget.max_foreshadow_continues;
        let decision = decide_no_tool(
            &obs,
            &exhausted_budget,
            &task,
            &pol,
            "把设备 200366 的照片发送到 20545d67 显示",
            "",
        );
        assert_eq!(decision.action, NextAction::Complete);
        assert!(decision.ledger_events.iter().any(|(k, o, r)| {
            *k == GuardKind::NarrationLabel
                && *o == GuardOutcome::Fired
                && *r == "turn_ends_with_unfinished_action"
        }));

        let mut no_continue_budget = default_budget();
        no_continue_budget.max_foreshadow_continues = 0;
        let skipped = decide_no_tool(
            &obs,
            &no_continue_budget,
            &task,
            &pol,
            "把设备 200366 的照片发送到 20545d67 显示",
            "",
        );
        assert_eq!(skipped.action, NextAction::Complete);
        assert!(
            !skipped
                .ledger_events
                .iter()
                .any(|(k, _, _)| *k == GuardKind::NarrationLabel),
            "non-narration reply with no continue attempted must not emit NarrationLabel"
        );
    }

    #[test]
    fn unverified_post_run_edit_forces_verification_round_structurally() {
        let mut short_obs = no_tool_obs();
        short_obs.is_narration_reply = false;
        short_obs.reply_chars = 32;
        let task = TaskStateView {
            has_successful_mutations: true,
            has_unverified_post_run_edit: true,
            ..Default::default()
        };
        let pol = default_policy();

        // Short reply after editing previously-run file -> ForceToolRound with Required.
        let d_short = decide_no_tool(&short_obs, &default_budget(), &task, &pol, "修改后重跑", "");
        assert!(matches!(
            d_short.action,
            NextAction::ForceToolRound {
                kind: GuardKind::ForeshadowContinue,
                tool_choice: Some(ToolChoice::Required),
                reason: "unverified_post_run_edit",
                ..
            }
        ));

        // Long substantive reply (>= 200 chars) -> ForceToolRound with tool_choice: None.
        let mut long_obs = short_obs.clone();
        long_obs.reply_chars = 240;
        let d_long = decide_no_tool(&long_obs, &default_budget(), &task, &pol, "修改后重跑", "");
        assert!(matches!(
            d_long.action,
            NextAction::ForceToolRound {
                kind: GuardKind::ForeshadowContinue,
                tool_choice: None,
                reason: "unverified_post_run_edit",
                ..
            }
        ));

        // Plan-only / no_execution_requested -> never forces a tool round.
        let mut no_exec_pol = default_policy();
        no_exec_pol.no_execution_requested = true;
        let d_plan = decide_no_tool(
            &short_obs,
            &default_budget(),
            &task,
            &no_exec_pol,
            "只给方案",
            "",
        );
        assert_eq!(d_plan.action, NextAction::Complete);
    }

    #[test]
    fn running_bg_tasks_suppresses_foreshadow_and_post_mutation_summary() {
        let mut obs = no_tool_obs();
        obs.is_narration_reply = true;
        obs.reply_chars = 64;
        let pol = default_policy();
        let task = TaskStateView {
            has_successful_mutations: true,
            has_active_unfinished_op: false,
            has_running_bg_tasks: true,
            ..Default::default()
        };

        let d = decide_no_tool(
            &obs,
            &default_budget(),
            &task,
            &pol,
            "脚本已写入，t1 正在后台运行，稍后为你汇总。",
            "",
        );
        assert_eq!(d.action, NextAction::Complete);
        assert!(d.ledger_events.iter().any(|(k, o, r)| {
            *k == GuardKind::ForeshadowContinue
                && *o == GuardOutcome::Suppressed
                && *r == "waiting_on_bg_tasks"
        }));
        assert!(d.ledger_events.iter().any(|(k, o, r)| {
            *k == GuardKind::NarrationLabel
                && *o == GuardOutcome::Suppressed
                && *r == "waiting_on_bg_tasks"
        }));

        // Realistic degenerate output (not narration): returns Complete without waiting_on_bg_tasks suppression
        // so `no_tool_reply` can emit its deterministic background-waiting fallback.
        let mut deg_obs = no_tool_obs();
        deg_obs.is_degenerate_output = true;
        let d_deg = decide_no_tool(&deg_obs, &default_budget(), &task, &pol, "run", "");
        assert_eq!(d_deg.action, NextAction::Complete);
        assert!(d_deg.ledger_events.is_empty());

        // Repetitive loop falls through to ForceToolRound rather than short-circuiting.
        let mut rep_obs = obs.clone();
        rep_obs.is_repetitive_loop = true;
        let d_rep = decide_no_tool(&rep_obs, &default_budget(), &task, &pol, "run", "");
        assert_ne!(d_rep.action, NextAction::Complete);

        // Unverified post-run edit must NOT be suppressed just because an earlier bg task is running.
        let edit_task = TaskStateView {
            has_unverified_post_run_edit: true,
            ..task.clone()
        };
        let d_edit = decide_no_tool(
            &no_tool_obs(),
            &default_budget(),
            &edit_task,
            &pol,
            "check",
            "",
        );
        assert_ne!(d_edit.action, NextAction::Complete);
    }

    #[test]
    fn file_rewrite_stalled_stops_after_post_failure_retry_and_narrows_shell_choice() {
        let pol = default_policy();
        let stalled_task = TaskStateView {
            has_successful_mutations: true,
            any_failed_tool_call: true,
            failed_tool_calls: 2,
            has_unverified_post_run_edit: true,
            file_rewrite_stalled: true,
            ..Default::default()
        };

        // 1) First unverified post-run edit when rewrite-stalled narrows tool_choice to shell.
        let mut short_obs = no_tool_obs();
        short_obs.reply_chars = 48;
        let first = decide_no_tool(
            &short_obs,
            &default_budget(),
            &stalled_task,
            &pol,
            "run",
            "",
        );
        assert!(
            matches!(
                first.action,
                NextAction::ForceToolRound {
                    tool_choice: Some(ToolChoice::Named(ref t)),
                    reason: "unverified_post_run_edit",
                    ..
                } if t == "shell"
            ),
            "expected ToolChoice::Named(\"shell\"), got {:?}",
            first.action
        );

        // 2) Once post_failure_foreshadow_continues >= 1, rewrite-stalled or repetitive loop
        //    must stop forcing rounds and finalize via PostMutationSummary.
        let mut spent = default_budget();
        spent.foreshadow_continues = 1;
        spent.post_failure_foreshadow_continues = 1;
        let mut stalled_narration = short_obs;
        stalled_narration.is_narration_reply = true;
        let stopped_stall =
            decide_no_tool(&stalled_narration, &spent, &stalled_task, &pol, "run", "");
        assert_eq!(
            stopped_stall.action,
            NextAction::FinalizeWithSummary {
                reason: FinalizeReason::PostMutationSummary,
            }
        );

        let unverified_non_stalled = TaskStateView {
            file_rewrite_stalled: false,
            ..stalled_task
        };
        let mut loop_obs = no_tool_obs();
        loop_obs.is_repetitive_loop = true;
        loop_obs.is_narration_reply = true;
        let stopped_loop =
            decide_no_tool(&loop_obs, &spent, &unverified_non_stalled, &pol, "run", "");
        assert_eq!(
            stopped_loop.action,
            NextAction::FinalizeWithSummary {
                reason: FinalizeReason::PostMutationSummary,
            }
        );
    }

    #[test]
    fn tail_promise_and_rewrite_stalled_narration_are_not_treated_as_substantive_failure_reply() {
        let pol = default_policy();
        let stalled_task = TaskStateView {
            has_successful_mutations: true,
            any_failed_tool_call: true,
            failed_tool_calls: 4,
            has_unverified_post_run_edit: false,
            file_rewrite_stalled: true,
            ..Default::default()
        };
        let mut obs = no_tool_obs();
        obs.is_narration_reply = true;
        obs.tail_promises_action = true;
        obs.reply_chars = 510;

        // 1) Rewrite-stalled long tail-promise narration must NOT be misclassified as
        //    repeated_tool_failures Complete; it must skip ForeshadowContinue and finalize
        //    via PostMutationSummary.
        let stalled = decide_no_tool(
            &obs,
            &default_budget(),
            &stalled_task,
            &pol,
            "扫描局域网设备",
            "",
        );
        assert_eq!(
            stalled.action,
            NextAction::FinalizeWithSummary {
                reason: FinalizeReason::PostMutationSummary,
            }
        );
        assert!(stalled.ledger_events.iter().any(|(k, o, r)| {
            *k == GuardKind::ForeshadowContinue
                && *o == GuardOutcome::Skipped
                && *r == "file_rewrite_stalled"
        }));
        assert!(
            stalled
                .ledger_events
                .iter()
                .any(|(k, o, _)| { *k == GuardKind::NarrationLabel && *o == GuardOutcome::Fired })
        );

        // 2) Non-stalled >=200-char reply ending in a tail-promise after >=2 failures must NOT
        //    be skipped as "repeated_tool_failures".
        let non_stalled_task = TaskStateView {
            file_rewrite_stalled: false,
            failed_tool_calls: 2,
            ..stalled_task
        };
        let retried = decide_no_tool(
            &obs,
            &default_budget(),
            &non_stalled_task,
            &pol,
            "扫描局域网设备",
            "",
        );
        assert!(
            matches!(
                retried.action,
                NextAction::ForceToolRound {
                    kind: GuardKind::ForeshadowContinue,
                    reason: "foreshadow_without_tool",
                    ..
                }
            ),
            "tail-promise reply must not be treated as repeated_tool_failures: {:?}",
            retried.action
        );
    }

    #[test]
    fn post_mutation_substantive_and_deep_round_narration_stop_foreshadow_loop() {
        let mut pol = default_policy();
        pol.task_state_primary_signal = true;
        let task = TaskStateView {
            has_successful_mutations: true,
            ..Default::default()
        };

        // 1) Round 8 substantive post-mutation reply without tail promise completes directly.
        let mut r8_budget = default_budget();
        r8_budget.iteration = 7;
        let mut r8_obs = no_tool_obs();
        r8_obs.is_narration_reply = true;
        r8_obs.tail_promises_action = false;
        r8_obs.reply_chars = 793;
        let d_r8 = decide_no_tool(&r8_obs, &r8_budget, &task, &pol, "模拟数据上报", "");
        assert_eq!(d_r8.action, NextAction::Complete);
        assert!(d_r8.ledger_events.iter().any(|(k, o, r)| {
            *k == GuardKind::ForeshadowContinue
                && *o == GuardOutcome::Skipped
                && *r == "post_mutation_substantive_reply"
        }));

        // 2) Round 14 deep round with trailing promise finalizes via PostMutationSummary instead
        //    of forcing another tool round.
        let mut r14_budget = default_budget();
        r14_budget.iteration = 13;
        let mut r14_obs = no_tool_obs();
        r14_obs.is_narration_reply = true;
        r14_obs.tail_promises_action = true;
        r14_obs.reply_chars = 257;
        let d_r14 = decide_no_tool(&r14_obs, &r14_budget, &task, &pol, "模拟数据上报", "");
        assert_eq!(
            d_r14.action,
            NextAction::FinalizeWithSummary {
                reason: FinalizeReason::PostMutationSummary,
            }
        );
        assert!(d_r14.ledger_events.iter().any(|(k, o, r)| {
            *k == GuardKind::ForeshadowContinue
                && *o == GuardOutcome::Skipped
                && *r == "post_mutation_deep_round"
        }));

        // 3) Round 9+ short narration stub (< 240 chars) after mutation must NOT suppress
        //    PostMutationSummary / NarrationLabel as a substantive reply.
        let mut r9_stub_budget = default_budget();
        r9_stub_budget.iteration = 8;
        let mut r9_stub_obs = no_tool_obs();
        r9_stub_obs.is_narration_reply = true;
        r9_stub_obs.tail_promises_action = false;
        r9_stub_obs.reply_chars = 11;
        let d_stub = decide_no_tool(
            &r9_stub_obs,
            &r9_stub_budget,
            &task,
            &pol,
            "现在我来检查一下结果。",
            "",
        );
        assert_eq!(
            d_stub.action,
            NextAction::FinalizeWithSummary {
                reason: FinalizeReason::PostMutationSummary,
            }
        );
        assert!(
            d_stub
                .ledger_events
                .iter()
                .any(|(k, o, _)| { *k == GuardKind::NarrationLabel && *o == GuardOutcome::Fired })
        );
    }
}

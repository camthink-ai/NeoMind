//! Pure, deterministic turn-continuation policy for streaming ReAct turns (`P1-c-2`).
//!
//! Centralizes every "what should the streaming loop do next?" decision into
//! side-effect-free functions (`decide`, `decide_post_tool`,
//! `decide_truncation_recovery`) so `stream_core.rs` only observes state,
//! calls `TurnPolicy`, records ledger events, and executes the returned
//! `NextAction`.

use neomind_core::llm::backend::ToolChoice;

use super::guard::{
    should_foreshadow_continue, should_label_narration, should_nudge_narration,
    should_redirect_agent_conclusion, should_redirect_device_onboarding, GuardKind, GuardOutcome,
};

/// Bounded turn budget snapshot passed to [`decide`].
#[derive(Debug, Clone)]
pub(crate) struct TurnBudget {
    pub iteration: usize,
    pub max_iterations: usize,
    pub wall_clock_exhausted: bool,
    pub truncation_retries: usize,
    pub max_truncation_retries: usize,
    pub narration_nudges: usize,
    pub max_narration_nudges: usize,
    pub foreshadow_continues: usize,
    pub max_foreshadow_continues: usize,
    pub consecutive_foreshadow_stalls: usize,
    pub device_onboarding_redirects: usize,
    pub max_device_onboarding_redirects: usize,
    pub agent_conclusion_redirect_sent: bool,
    pub forced_continue_max: usize,
}

impl TurnBudget {
    pub(crate) fn iteration_budget_left(&self) -> bool {
        self.iteration < self.max_iterations.saturating_sub(1)
    }

    pub(crate) fn turn_end_forced_used(&self) -> usize {
        self.foreshadow_continues
            + self.narration_nudges
            + self.device_onboarding_redirects
            + usize::from(self.agent_conclusion_redirect_sent)
    }

    pub(crate) fn shared_continue_budget_left(&self) -> bool {
        self.turn_end_forced_used() < self.forced_continue_max
    }
}

/// Pure view of `TaskState` relevant to continuation vs termination.
#[derive(Debug, Clone, Default)]
#[allow(dead_code)]
pub(crate) struct TaskStateView {
    pub has_active_unfinished_op: bool,
    pub has_successful_mutations: bool,
    pub any_failed_tool_call: bool,
    pub failed_tool_calls: usize,
    pub has_unknown_current_op: bool,
}

/// Behavioral and backend policy configuration for the current turn.
#[derive(Debug, Clone)]
pub(crate) struct GuardPolicy {
    pub behavioral_guards: bool,
    pub guards_disabled: bool,
    pub no_execution_requested: bool,
    pub greeting_input: bool,
    pub native_tools: bool,
    pub prefers_chinese: bool,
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
    pub is_degenerate_output: bool,
    pub is_repetitive_loop: bool,
    pub round_is_nudge: bool,
    pub has_saved_nudge_narration: bool,
    pub has_shell_tool: bool,
    pub reply_chars: usize,
    pub conclusion_redirect_prompt: Option<String>,
    pub onboarding_redirect_prompt: Option<String>,
    pub search_breaker_tripped: bool,
}

/// Round-end observation right after executing tool calls.
#[derive(Debug, Clone)]
#[allow(dead_code)]
pub(crate) struct PostToolObservation {
    pub wall_clock_exhausted: bool,
    pub chat_repeating: bool,
    pub read_only_loop_terminated: bool,
    pub try_guide_recovery: bool,
    pub skill_exploration_exhausted: bool,
    pub thrash_loop_terminated: bool,
    pub iteration_at_cap: bool,
}

/// Reason why a turn transitions to finalization/summary.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(dead_code)]
pub(crate) enum FinalizeReason {
    BackendUnavailable,
    BudgetExhausted,
    RepeatedNoProgress,
    ThrashStopped,
    SkillExplorationExhausted,
    ReadOnlyLoopStopped,
    PostMutationSummary,
    DirectComplete,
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
        save_as_nudge_source: bool,
    },
    /// Retry once after a `finish_reason = length` truncation without valid tool calls.
    RecoverTruncated { directive: &'static str },
    /// Deterministic restore of pre-nudge text when nudge round emitted degenerate `[]`/`{}`.
    RestoreDegenerateNudge,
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
        Some(NextAction::RecoverTruncated {
            directive: "Your previous output was truncated before completing. Emit one complete, concise tool call or a concise direct answer.",
        })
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
    if obs.read_only_loop_terminated {
        return NextAction::FinalizeWithSummary {
            reason: FinalizeReason::ReadOnlyLoopStopped,
        };
    }
    if obs.thrash_loop_terminated {
        return NextAction::FinalizeWithSummary {
            reason: FinalizeReason::ThrashStopped,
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
    raw_response_lang_hint: &str,
) -> PolicyDecision {
    let mut ledger_events = Vec::new();
    let iteration_budget_left = budget.iteration_budget_left();
    let wall_clock_left = !budget.wall_clock_exhausted;
    let shared_continue_budget_left = budget.shared_continue_budget_left();

    // 1. Agent status conclusion redirect (read `agent latest-execution`)
    if !policy.guards_disabled && shared_continue_budget_left {
        if let Some(ref redirect) = obs.conclusion_redirect_prompt {
            if should_redirect_agent_conclusion(
                budget.agent_conclusion_redirect_sent,
                policy.no_execution_requested,
                iteration_budget_left,
                wall_clock_left,
                true,
            ) {
                ledger_events.push((
                    GuardKind::AgentConclusionRedirect,
                    GuardOutcome::Fired,
                    "status_answer_without_conclusion",
                ));
                let tool_choice = if obs.has_shell_tool {
                    Some(ToolChoice::Named("shell".to_string()))
                } else {
                    Some(ToolChoice::Required)
                };
                return PolicyDecision {
                    action: NextAction::ForceToolRound {
                        kind: GuardKind::AgentConclusionRedirect,
                        tool_choice,
                        directive: redirect.clone(),
                        reason: "status_answer_without_conclusion",
                        save_as_nudge_source: false,
                    },
                    ledger_events,
                };
            }
        }

        // 2. Device onboarding redirect (finish `device create`)
        if let Some(ref redirect) = obs.onboarding_redirect_prompt {
            if should_redirect_device_onboarding(
                budget.device_onboarding_redirects >= budget.max_device_onboarding_redirects,
                policy.no_execution_requested,
                iteration_budget_left,
                wall_clock_left,
                true,
            ) {
                ledger_events.push((
                    GuardKind::DeviceOnboardingRedirect,
                    GuardOutcome::Fired,
                    "onboarding_answer_without_create",
                ));
                let tool_choice = if obs.has_shell_tool {
                    Some(ToolChoice::Named("shell".to_string()))
                } else {
                    Some(ToolChoice::Required)
                };
                return PolicyDecision {
                    action: NextAction::ForceToolRound {
                        kind: GuardKind::DeviceOnboardingRedirect,
                        tool_choice,
                        directive: redirect.clone(),
                        reason: "onboarding_answer_without_create",
                        save_as_nudge_source: false,
                    },
                    ledger_events,
                };
            }
        }
    }

    // 3. Narration-collapse / Foreshadow-continue / TaskState unfinished-op recovery
    let unfinished_signal = policy.task_state_primary_signal
        && task.has_active_unfinished_op
        && !obs.round_is_nudge
        && !obs.is_degenerate_output;
    let needs_action_retry = obs.is_narration_reply || unfinished_signal;

    let behavioral_nudge_allowed = policy.behavioral_guards
        && !policy.guards_disabled
        && !obs.search_breaker_tripped
        && should_nudge_narration(
            needs_action_retry,
            budget.narration_nudges,
            budget.max_narration_nudges,
            policy.no_execution_requested,
            iteration_budget_left,
            wall_clock_left,
        );

    let has_tool_failure =
        task.any_failed_tool_call || task.failed_tool_calls > 0 || obs.search_breaker_tripped;
    let repeated_failure_substantive_reply = !unfinished_signal
        && !obs.is_repetitive_loop
        && task.failed_tool_calls >= 2
        && obs.reply_chars >= 200;
    let post_failure_retry_exhausted =
        !unfinished_signal && has_tool_failure && budget.foreshadow_continues >= 1;
    let stall_gate = if policy.task_state_primary_signal {
        true
    } else {
        budget.consecutive_foreshadow_stalls == 0
    };
    let foreshadow_continue_allowed = !policy.behavioral_guards
        && !policy.guards_disabled
        && !obs.search_breaker_tripped
        && shared_continue_budget_left
        && !repeated_failure_substantive_reply
        && !post_failure_retry_exhausted
        && should_foreshadow_continue(
            needs_action_retry,
            budget.foreshadow_continues < budget.max_foreshadow_continues && stall_gate,
            policy.no_execution_requested,
            policy.greeting_input,
            iteration_budget_left,
            wall_clock_left,
        );
    let nudge_allowed =
        shared_continue_budget_left && (behavioral_nudge_allowed || foreshadow_continue_allowed);

    if !nudge_allowed && obs.is_narration_reply {
        let (kind, outcome, reason) = if policy.guards_disabled {
            (
                GuardKind::NarrationNudge,
                GuardOutcome::Suppressed,
                "guard_mode_off",
            )
        } else if policy.no_execution_requested {
            (
                GuardKind::NarrationNudge,
                GuardOutcome::Suppressed,
                "plan_only",
            )
        } else if !policy.behavioral_guards {
            let reason = if obs.search_breaker_tripped {
                "search_breaker_tripped"
            } else if repeated_failure_substantive_reply {
                "repeated_tool_failures"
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
            (GuardKind::ForeshadowContinue, GuardOutcome::Skipped, reason)
        } else if obs.search_breaker_tripped {
            (
                GuardKind::NarrationNudge,
                GuardOutcome::Skipped,
                "search_breaker_tripped",
            )
        } else if budget.narration_nudges >= budget.max_narration_nudges {
            (
                GuardKind::NarrationNudge,
                GuardOutcome::Skipped,
                "budget_exhausted",
            )
        } else if !iteration_budget_left {
            (
                GuardKind::NarrationNudge,
                GuardOutcome::Skipped,
                "iteration_cap",
            )
        } else {
            (
                GuardKind::NarrationNudge,
                GuardOutcome::Skipped,
                "wall_clock",
            )
        };
        ledger_events.push((kind, outcome, reason));
    }

    if nudge_allowed {
        let (kind, reason) = if foreshadow_continue_allowed {
            let reason = if obs.is_narration_reply {
                "foreshadow_without_tool"
            } else {
                "active_task_unfinished_op"
            };
            (GuardKind::ForeshadowContinue, reason)
        } else {
            let reason = if obs.is_narration_reply {
                "promise_without_action"
            } else {
                "active_task_unfinished_op"
            };
            (GuardKind::NarrationNudge, reason)
        };
        ledger_events.push((kind, GuardOutcome::Fired, reason));
        let lang_hint = if policy.prefers_chinese {
            user_lang_hint
        } else {
            raw_response_lang_hint
        };
        let directive =
            crate::agent::narration_nudge_prompt_for_mode(lang_hint, policy.native_tools)
                .to_string();
        let deescalate_after_failure =
            foreshadow_continue_allowed && has_tool_failure && !unfinished_signal;
        let tool_choice = if !policy.no_execution_requested
            && !policy.greeting_input
            && !policy.guards_disabled
            && !deescalate_after_failure
            && (!task.has_successful_mutations || task.has_active_unfinished_op)
        {
            Some(ToolChoice::Required)
        } else {
            None
        };
        return PolicyDecision {
            action: NextAction::ForceToolRound {
                kind,
                tool_choice,
                directive,
                reason,
                save_as_nudge_source: true,
            },
            ledger_events,
        };
    }

    // 4. Degenerate nudge restore (`[]` / `{}`)
    if obs.round_is_nudge && obs.is_degenerate_output && obs.has_saved_nudge_narration {
        ledger_events.push((
            GuardKind::DegenerateRestore,
            GuardOutcome::Fired,
            "nudge_round_degenerate",
        ));
        return PolicyDecision {
            action: NextAction::RestoreDegenerateNudge,
            ledger_events,
        };
    }

    // 5. Turn-end narration label / post-mutation grounded summary
    let label_allowed = !policy.guards_disabled
        && !repeated_failure_substantive_reply
        && should_label_narration(
            obs.is_narration_reply,
            policy.no_execution_requested,
            policy.greeting_input,
        );
    if obs.is_narration_reply {
        ledger_events.push((
            GuardKind::NarrationLabel,
            if label_allowed {
                GuardOutcome::Fired
            } else {
                GuardOutcome::Suppressed
            },
            if label_allowed {
                "turn_ends_on_promise"
            } else if policy.guards_disabled {
                "guard_mode_off"
            } else if repeated_failure_substantive_reply {
                "repeated_tool_failures"
            } else if policy.no_execution_requested {
                "plan_only"
            } else {
                "greeting_input"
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
            narration_nudges: 0,
            max_narration_nudges: 1,
            foreshadow_continues: 0,
            max_foreshadow_continues: 2,
            consecutive_foreshadow_stalls: 0,
            device_onboarding_redirects: 0,
            max_device_onboarding_redirects: 1,
            agent_conclusion_redirect_sent: false,
            forced_continue_max: 2,
        }
    }

    fn default_policy() -> GuardPolicy {
        GuardPolicy {
            behavioral_guards: false,
            guards_disabled: false,
            no_execution_requested: false,
            greeting_input: false,
            native_tools: true,
            prefers_chinese: true,
            task_state_primary_signal: false,
        }
    }

    fn no_tool_obs() -> NoToolObservation {
        NoToolObservation {
            is_narration_reply: false,
            is_degenerate_output: false,
            is_repetitive_loop: false,
            round_is_nudge: false,
            has_saved_nudge_narration: false,
            has_shell_tool: true,
            reply_chars: 0,
            conclusion_redirect_prompt: None,
            onboarding_redirect_prompt: None,
            search_breaker_tripped: false,
        }
    }

    #[test]
    fn post_tool_covers_all_stop_and_continue_branches() {
        let base = PostToolObservation {
            wall_clock_exhausted: false,
            chat_repeating: false,
            read_only_loop_terminated: false,
            try_guide_recovery: false,
            skill_exploration_exhausted: false,
            thrash_loop_terminated: false,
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

        let mut ro = base.clone();
        ro.read_only_loop_terminated = true;
        assert_eq!(
            decide_post_tool(&ro),
            NextAction::FinalizeWithSummary {
                reason: FinalizeReason::ReadOnlyLoopStopped
            }
        );

        let mut thrash = base.clone();
        thrash.thrash_loop_terminated = true;
        assert_eq!(
            decide_post_tool(&thrash),
            NextAction::FinalizeWithSummary {
                reason: FinalizeReason::ThrashStopped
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

        // 3) Second foreshadow after any tool failure (`foreshadow_continues >= 1`): stop.
        let mut budget_used_one = default_budget();
        budget_used_one.foreshadow_continues = 1;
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
    }

    #[test]
    fn repetitive_loop_abort_is_not_treated_as_repeated_failure_substantive_reply() {
        let pol = GuardPolicy {
            behavioral_guards: false,
            guards_disabled: false,
            no_execution_requested: false,
            greeting_input: false,
            native_tools: true,
            prefers_chinese: true,
            task_state_primary_signal: false,
        };
        let task_failed_with_mutations = TaskStateView {
            has_active_unfinished_op: false,
            has_successful_mutations: true,
            any_failed_tool_call: true,
            failed_tool_calls: 4,
            has_unknown_current_op: false,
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

        // 2) Once foreshadow_continues is already spent after tool failures, an aborted
        //    loop must still finalize via PostMutationSummary rather than suppressing NarrationLabel.
        let mut spent_budget = default_budget();
        spent_budget.foreshadow_continues = 1;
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
    fn search_breaker_tripped_deescalates_foreshadow_continue() {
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

        // Same de-escalation when opt-in behavioral_guards is active.
        let mut behavioral_policy = default_policy();
        behavioral_policy.behavioral_guards = true;
        let decision_bg = decide_no_tool(
            &obs,
            &default_budget(),
            &TaskStateView::default(),
            &behavioral_policy,
            "帮我查下今天的最新新闻",
            "",
        );
        assert_eq!(decision_bg.action, NextAction::Complete);
        assert!(decision_bg.ledger_events.iter().any(|(k, o, r)| {
            *k == GuardKind::NarrationNudge
                && *o == GuardOutcome::Skipped
                && *r == "search_breaker_tripped"
        }));
    }
}

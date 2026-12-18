//! Pure, deterministic turn-continuation policy for streaming ReAct turns.

use neomind_core::llm::backend::ToolChoice;

use super::guard::{GuardKind, GuardOutcome, should_foreshadow_continue};

/// Bounded turn budget snapshot passed to [`decide_no_tool`] and [`decide_truncation_recovery`].
#[derive(Debug, Clone)]
pub(crate) struct TurnBudget {
    pub iteration: usize,
    pub max_iterations: usize,
    pub wall_clock_exhausted: bool,
    pub truncation_retries: usize,
    pub max_truncation_retries: usize,
    pub foreshadow_continues: usize,
    pub max_foreshadow_continues: usize,
    pub forced_continue_max: usize,
}

impl TurnBudget {
    pub(crate) fn iteration_budget_left(&self) -> bool {
        self.iteration < self.max_iterations.saturating_sub(1)
    }

    pub(crate) fn shared_continue_budget_left(&self) -> bool {
        self.foreshadow_continues < self.forced_continue_max
    }
}

/// Pure view of `TaskState` relevant to continuation vs termination.
#[derive(Debug, Clone, Default)]
pub(crate) struct TaskStateView {
    pub has_active_unfinished_op: bool,
    pub has_successful_mutations: bool,
    pub has_running_bg_tasks: bool,
}

/// Behavioral and backend policy configuration for the current turn.
#[derive(Debug, Clone)]
pub(crate) struct GuardPolicy {
    pub guards_disabled: bool,
    pub native_tools: bool,
}

/// Round-end observation when no tool calls were produced.
#[derive(Debug, Clone)]
pub(crate) struct NoToolObservation {
    pub is_degenerate_output: bool,
    pub is_repetitive_loop: bool,
    pub round_is_nudge: bool,
    pub search_breaker_tripped: bool,
}

/// Round-end observation right after executing tool calls.
#[derive(Debug, Clone)]
pub(crate) struct PostToolObservation {
    pub wall_clock_exhausted: bool,
    pub chat_repeating: bool,
    pub iteration_at_cap: bool,
}

/// Reason why a turn transitions to finalization/summary.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum FinalizeReason {
    BackendUnavailable,
    BudgetExhausted,
    RepeatedNoProgress,
}

/// Canonical next-step decision returned by `TurnPolicy`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum NextAction {
    ContinueLoop,
    ForceToolRound {
        kind: GuardKind,
        tool_choice: Option<ToolChoice>,
        directive: String,
        reason: &'static str,
    },
    RecoverTruncated {
        directive: &'static str,
    },
    FinalizeWithSummary {
        reason: FinalizeReason,
    },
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
) -> PolicyDecision {
    let mut ledger_events = Vec::new();
    if task.has_running_bg_tasks && !obs.is_degenerate_output && !obs.is_repetitive_loop {
        if task.has_active_unfinished_op {
            ledger_events.push((
                GuardKind::ForeshadowContinue,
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

    let loop_abort_recovery = obs.is_repetitive_loop
        && !obs.round_is_nudge
        && !obs.is_degenerate_output
        && !task.has_successful_mutations;
    let unfinished_signal =
        (task.has_active_unfinished_op && !obs.round_is_nudge && !obs.is_degenerate_output)
            || loop_abort_recovery;

    let foreshadow_continue_allowed = !policy.guards_disabled
        && !obs.search_breaker_tripped
        && shared_continue_budget_left
        && should_foreshadow_continue(
            unfinished_signal,
            budget.foreshadow_continues < budget.max_foreshadow_continues,
            iteration_budget_left,
            wall_clock_left,
        );

    if !foreshadow_continue_allowed && unfinished_signal {
        let (outcome, reason) = if policy.guards_disabled {
            (GuardOutcome::Suppressed, "guard_mode_off")
        } else if obs.search_breaker_tripped {
            (GuardOutcome::Skipped, "search_breaker_tripped")
        } else if !shared_continue_budget_left {
            (GuardOutcome::Skipped, "shared_budget_exhausted")
        } else if budget.foreshadow_continues >= budget.max_foreshadow_continues {
            (GuardOutcome::Skipped, "budget_exhausted")
        } else if !iteration_budget_left {
            (GuardOutcome::Skipped, "iteration_cap")
        } else {
            (GuardOutcome::Skipped, "wall_clock")
        };
        ledger_events.push((GuardKind::ForeshadowContinue, outcome, reason));
    }

    if foreshadow_continue_allowed {
        let reason = if loop_abort_recovery {
            "repetitive_loop_abort"
        } else {
            "active_task_unfinished_op"
        };
        ledger_events.push((GuardKind::ForeshadowContinue, GuardOutcome::Fired, reason));
        let directive =
            crate::agent::narration_nudge_prompt_for_mode(user_lang_hint, policy.native_tools)
                .to_string();
        let tool_choice = if !policy.guards_disabled && task.has_active_unfinished_op {
            Some(ToolChoice::Required)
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
            max_foreshadow_continues: 1,
            forced_continue_max: 2,
        }
    }

    fn default_policy() -> GuardPolicy {
        GuardPolicy {
            guards_disabled: false,
            native_tools: true,
        }
    }

    fn no_tool_obs() -> NoToolObservation {
        NoToolObservation {
            is_degenerate_output: false,
            is_repetitive_loop: false,
            round_is_nudge: false,
            search_breaker_tripped: false,
        }
    }

    #[test]
    fn post_tool_covers_stop_and_continue_branches() {
        let base = PostToolObservation {
            wall_clock_exhausted: false,
            chat_repeating: false,
            iteration_at_cap: false,
        };
        assert_eq!(decide_post_tool(&base), NextAction::ContinueLoop);

        let mut rep = base.clone();
        rep.chat_repeating = true;
        assert_eq!(
            decide_post_tool(&rep),
            NextAction::FinalizeWithSummary {
                reason: FinalizeReason::RepeatedNoProgress
            }
        );

        let mut wall = base;
        wall.wall_clock_exhausted = true;
        assert_eq!(
            decide_post_tool(&wall),
            NextAction::FinalizeWithSummary {
                reason: FinalizeReason::BudgetExhausted
            }
        );
    }

    #[test]
    fn unfinished_op_forces_round_once_then_completes() {
        let task = TaskStateView {
            has_active_unfinished_op: true,
            ..Default::default()
        };

        let d1 = decide_no_tool(
            &no_tool_obs(),
            &default_budget(),
            &task,
            &default_policy(),
            "你好",
        );
        assert!(matches!(d1.action, NextAction::ForceToolRound { .. }));

        let mut spent = default_budget();
        spent.foreshadow_continues = 1;
        let d2 = decide_no_tool(&no_tool_obs(), &spent, &task, &default_policy(), "你好");
        assert_eq!(d2.action, NextAction::Complete);
    }

    #[test]
    fn truncation_and_search_breaker_behave_cleanly() {
        let trunc =
            decide_truncation_recovery(true, false, 0, 50, &default_budget(), &default_policy());
        assert!(matches!(trunc, Some(NextAction::RecoverTruncated { .. })));

        let task = TaskStateView {
            has_active_unfinished_op: true,
            ..Default::default()
        };
        let mut obs = no_tool_obs();
        obs.search_breaker_tripped = true;
        let blocked = decide_no_tool(&obs, &default_budget(), &task, &default_policy(), "en");
        assert_eq!(blocked.action, NextAction::Complete);

        // Prose loop-abort recovery should not coerce ToolChoice::Required when there is no active unfinished op.
        let mut loop_obs = no_tool_obs();
        loop_obs.is_repetitive_loop = true;
        let loop_dec = decide_no_tool(
            &loop_obs,
            &default_budget(),
            &TaskStateView::default(),
            &default_policy(),
            "zh",
        );
        assert!(matches!(
            loop_dec.action,
            NextAction::ForceToolRound {
                tool_choice: None,
                ..
            }
        ));
    }
}

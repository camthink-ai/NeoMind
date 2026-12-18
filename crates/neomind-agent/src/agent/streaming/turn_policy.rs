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
    pub is_unexecuted_action_stub: bool,
    pub round_is_nudge: bool,
    pub search_breaker_tripped: bool,
}

fn contains_ascii_word(haystack: &str, needle: &str) -> bool {
    if needle.is_empty() {
        return false;
    }
    let bytes = haystack.as_bytes();
    let is_word = |b: u8| b.is_ascii_alphanumeric() || b == b'_';
    let mut start = 0;
    while let Some(rel) = haystack[start..].find(needle) {
        let idx = start + rel;
        let before_ok = idx == 0 || !is_word(bytes[idx - 1]);
        let after = idx + needle.len();
        let after_ok = after >= bytes.len() || !is_word(bytes[after]);
        if before_ok && after_ok {
            return true;
        }
        start = idx + needle.len();
    }
    false
}

/// Pure structural detection of Round-0 "narration stub without tool call":
/// short non-question prose (e.g. `"I'll search for..."` / `"我先查一下..."`)
/// where thinking named an executable tool, the model drifted into short
/// English on a Chinese turn, or it opened with a first-person intent stub.
pub(crate) fn is_unexecuted_action_stub(
    reply: &str,
    thinking: &str,
    user_message: &str,
    registered_tools: &[String],
) -> bool {
    let trimmed = reply.trim();
    if registered_tools.is_empty() || trimmed.is_empty() {
        return false;
    }
    let char_len = trimmed.chars().count();
    if char_len > 180
        || trimmed.lines().filter(|l| !l.trim().is_empty()).count() > 2
        || trimmed.ends_with('?')
        || trimmed.ends_with('？')
        || trimmed.contains("```")
        || trimmed.contains("\n- ")
        || trimmed.contains("\n1.")
    {
        return false;
    }

    // Signal 1: Thinking explicitly planned a tool/CLI invocation that never reached `tool_calls`.
    if thinking.contains("<tool_call>")
        || thinking.contains("neomind ")
        || registered_tools
            .iter()
            .any(|name| name.contains('_') && contains_ascii_word(thinking, name))
    {
        return true;
    }

    // Signal 2: Cross-language short EN stub emitted for a Chinese user message.
    if neomind_llm_loop::narration_guard::text_prefers_chinese(user_message)
        && !neomind_llm_loop::narration_guard::text_prefers_chinese(trimmed)
        && char_len >= 15
        && trimmed.chars().any(|c| c.is_ascii_alphabetic())
    {
        return true;
    }

    // Signal 3: Minimal first-person intent-only opener (zero domain words).
    let lower = trimmed.to_ascii_lowercase();
    let mut rest = lower.as_str();
    for ack in [
        "sure, ",
        "ok, ",
        "okay, ",
        "alright, ",
        "好的，",
        "好的,",
        "明白，",
        "明白,",
        "收到，",
        "收到,",
    ] {
        if let Some(stripped) = rest.strip_prefix(ack) {
            rest = stripped.trim_start();
            break;
        }
    }
    [
        "i'll ",
        "i will ",
        "let me ",
        "i am going to ",
        "i'm going to ",
        "我先",
        "我来",
        "我去",
        "我将",
        "让我先",
        "让我来",
        "正在为您",
        "正在帮你",
        "这就",
    ]
    .iter()
    .any(|prefix| rest.starts_with(prefix))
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
    let unexecuted_stub_recovery = budget.iteration == 0
        && obs.is_unexecuted_action_stub
        && !obs.round_is_nudge
        && !obs.is_degenerate_output
        && !task.has_successful_mutations;
    let unfinished_signal =
        (task.has_active_unfinished_op && !obs.round_is_nudge && !obs.is_degenerate_output)
            || loop_abort_recovery
            || unexecuted_stub_recovery;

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
        } else if task.has_active_unfinished_op {
            "active_task_unfinished_op"
        } else {
            "unexecuted_action_stub"
        };
        ledger_events.push((GuardKind::ForeshadowContinue, GuardOutcome::Fired, reason));
        let directive =
            crate::agent::narration_nudge_prompt_for_mode(policy.native_tools).to_string();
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

    if !policy.guards_disabled
        && budget.iteration > 0
        && obs.search_breaker_tripped
        && obs.is_unexecuted_action_stub
        && !obs.is_degenerate_output
    {
        ledger_events.push((
            GuardKind::ForeshadowContinue,
            GuardOutcome::Suppressed,
            "search_breaker_stub_finalize",
        ));
        return PolicyDecision {
            action: NextAction::FinalizeWithSummary {
                reason: FinalizeReason::RepeatedNoProgress,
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
            is_unexecuted_action_stub: false,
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

        let d1 = decide_no_tool(&no_tool_obs(), &default_budget(), &task, &default_policy());
        assert!(matches!(d1.action, NextAction::ForceToolRound { .. }));

        let mut spent = default_budget();
        spent.foreshadow_continues = 1;
        let d2 = decide_no_tool(&no_tool_obs(), &spent, &task, &default_policy());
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
        let blocked = decide_no_tool(&obs, &default_budget(), &task, &default_policy());
        assert_eq!(blocked.action, NextAction::Complete);

        // Prose loop-abort recovery should not coerce ToolChoice::Required when there is no active unfinished op.
        let mut loop_obs = no_tool_obs();
        loop_obs.is_repetitive_loop = true;
        let loop_dec = decide_no_tool(
            &loop_obs,
            &default_budget(),
            &TaskStateView::default(),
            &default_policy(),
        );
        assert!(matches!(
            loop_dec.action,
            NextAction::ForceToolRound {
                tool_choice: None,
                ..
            }
        ));
    }

    #[test]
    fn round0_unexecuted_action_stub_detection_and_policy() {
        let tools = vec![
            "shell".to_string(),
            "web_search".to_string(),
            "web_fetch".to_string(),
        ];

        // Live 09:45 #1, 09:45 #2, 09:53 #3 failures
        assert!(is_unexecuted_action_stub(
            "I'll search for relevant hospital information for depression treatment in Xiamen.",
            "The user wants me to search for hospitals near Xiamen. I should do a web search and then fetch relevant pages. Let me do that.",
            "帮我搜索下厦门附近可以治疗抑郁症的医院",
            &tools,
        ));
        assert!(is_unexecuted_action_stub(
            "I'll search for hospitals in Xiamen that treat depression, then fetch the relevant results.",
            "Let me use web_search and then web_fetch the relevant URLs.",
            "继续",
            &tools,
        ));
        assert!(is_unexecuted_action_stub(
            "I'll resend with a larger, more detailed version of the plan on the ink screen.",
            "The user wants larger text on the eink device.",
            "文字调整大一些 重新发送",
            &tools,
        ));

        // Same-language short intent stubs (EN->EN and ZH->ZH)
        assert!(is_unexecuted_action_stub(
            "I'll search for hospitals in Xiamen.",
            "",
            "Search for hospitals in Xiamen",
            &tools,
        ));
        assert!(is_unexecuted_action_stub(
            "我先查一下设备状态。",
            "",
            "查一下设备状态",
            &tools,
        ));
        assert!(is_unexecuted_action_stub(
            "好的，我来为您查询当前设备。",
            "",
            "帮我查下设备",
            &tools,
        ));

        // Casual chat, clarifying questions, short acks, and multi-line plans must NOT fire
        assert!(!is_unexecuted_action_stub(
            "好的，感觉不错，今天保持这样的状态就好。",
            "",
            "我还行",
            &tools,
        ));
        assert!(!is_unexecuted_action_stub(
            "好啊，咱们随便聊聊，不用赶时间。",
            "",
            "跟我闲聊呗",
            &tools,
        ));
        assert!(!is_unexecuted_action_stub(
            "我会一直在这里陪着你，给你提供支持的方向。",
            "",
            "我有抑郁症",
            &tools,
        ));
        assert!(!is_unexecuted_action_stub(
            "你好！有什么我可以帮您的？",
            "",
            "你好",
            &tools,
        ));
        assert!(!is_unexecuted_action_stub(
            "I'll search — which district in Xiamen?",
            "",
            "Search hospitals",
            &tools,
        ));
        assert!(!is_unexecuted_action_stub("OK", "", "收到", &tools));
        assert!(!is_unexecuted_action_stub(
            "好的，下面是排查方案：\n1. 检查设备状态。\n2. 我将在后续步骤中检查日志。",
            "",
            "只给方案不执行，告诉我怎么排查设备离线",
            &tools,
        ));

        // Policy gating: fires once on Round 0 with tool_choice: None, never on iteration > 0,
        // never when foreshadow budget spent, and never on nudge round.
        let mut stub_obs = no_tool_obs();
        stub_obs.is_unexecuted_action_stub = true;

        let d0 = decide_no_tool(
            &stub_obs,
            &default_budget(),
            &TaskStateView::default(),
            &default_policy(),
        );
        assert!(matches!(
            d0.action,
            NextAction::ForceToolRound {
                tool_choice: None,
                reason: "unexecuted_action_stub",
                ..
            }
        ));

        let mut iter1 = default_budget();
        iter1.iteration = 1;
        assert_eq!(
            decide_no_tool(
                &stub_obs,
                &iter1,
                &TaskStateView::default(),
                &default_policy(),
            )
            .action,
            NextAction::Complete
        );

        let mut spent = default_budget();
        spent.foreshadow_continues = 1;
        assert_eq!(
            decide_no_tool(
                &stub_obs,
                &spent,
                &TaskStateView::default(),
                &default_policy(),
            )
            .action,
            NextAction::Complete
        );

        let mut nudge_obs = stub_obs;
        nudge_obs.round_is_nudge = true;
        assert_eq!(
            decide_no_tool(
                &nudge_obs,
                &default_budget(),
                &TaskStateView::default(),
                &default_policy(),
            )
            .action,
            NextAction::Complete
        );
    }

    #[test]
    fn post_tool_search_breaker_stub_finalizes_with_summary() {
        let mut iter2 = default_budget();
        iter2.iteration = 2;

        let mut stub_breaker_obs = no_tool_obs();
        stub_breaker_obs.search_breaker_tripped = true;
        stub_breaker_obs.is_unexecuted_action_stub = true;

        let dec = decide_no_tool(
            &stub_breaker_obs,
            &iter2,
            &TaskStateView::default(),
            &default_policy(),
        );
        assert_eq!(
            dec.action,
            NextAction::FinalizeWithSummary {
                reason: FinalizeReason::RepeatedNoProgress
            }
        );
        assert_eq!(
            dec.ledger_events,
            vec![(
                GuardKind::ForeshadowContinue,
                GuardOutcome::Suppressed,
                "search_breaker_stub_finalize",
            )]
        );

        let mut guards_off = default_policy();
        guards_off.guards_disabled = true;
        assert_eq!(
            decide_no_tool(
                &stub_breaker_obs,
                &iter2,
                &TaskStateView::default(),
                &guards_off,
            )
            .action,
            NextAction::Complete
        );

        let mut real_summary_obs = no_tool_obs();
        real_summary_obs.search_breaker_tripped = true;
        real_summary_obs.is_unexecuted_action_stub = false;
        assert_eq!(
            decide_no_tool(
                &real_summary_obs,
                &iter2,
                &TaskStateView::default(),
                &default_policy(),
            )
            .action,
            NextAction::Complete
        );
    }
}

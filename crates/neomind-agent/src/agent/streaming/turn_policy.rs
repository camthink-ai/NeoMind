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

fn user_requests_plan_only_or_no_exec(user_message: &str) -> bool {
    let lower = user_message.to_ascii_lowercase();
    [
        "不执行",
        "不要执行",
        "别执行",
        "不用执行",
        "只给方案",
        "仅提供方案",
        "不要调用",
        "别调用",
        "plan only",
        "do not execute",
        "don't execute",
        "don't run",
        "do not run",
        "do not call",
        "don't call",
    ]
    .iter()
    .any(|kw| lower.contains(kw))
}

fn user_asks_for_translation_or_english(user_message: &str) -> bool {
    let lower = user_message.to_ascii_lowercase();
    [
        "翻译",
        "译成",
        "译为",
        "英文",
        "英语",
        "全称",
        "怎么说",
        "用英语",
        "translate",
        "in english",
    ]
    .iter()
    .any(|kw| lower.contains(kw))
}

fn user_asks_about_tool_concept(user_message: &str, registered_tools: &[String]) -> bool {
    let lower = user_message.to_ascii_lowercase();
    let asks_concept = [
        "是什么",
        "什么是",
        "有什么用",
        "干什么",
        "怎么用",
        "介绍一下",
        "解释",
        "what is",
        "explain",
        "how does",
    ]
    .iter()
    .any(|kw| lower.contains(kw));
    if !asks_concept {
        return false;
    }
    lower.contains("neomind ")
        || registered_tools.iter().any(|name| {
            name.contains('_') && contains_ascii_word(&lower, &name.to_ascii_lowercase())
        })
}

fn thinking_negates_tool_use(thinking: &str) -> bool {
    let lower = thinking.to_ascii_lowercase();
    [
        "no need to call",
        "don't call",
        "do not call",
        "not call",
        "don't need to",
        "no tool",
        "without calling",
        "不需要调用",
        "不用调用",
        "无需调用",
        "不要调用",
        "无需执行",
        "不要执行",
        "不需要工具",
        "不用工具",
    ]
    .iter()
    .any(|kw| lower.contains(kw))
}

fn reply_is_substantive_explanation(trimmed: &str, registered_tools: &[String]) -> bool {
    if trimmed.contains('：')
        || (trimmed.contains(": ") && !trimmed.contains("http://") && !trimmed.contains("https://"))
    {
        return true;
    }
    let lower = trimmed.to_ascii_lowercase();
    let starts_with_tool_or_cmd = lower.starts_with("neomind ")
        || registered_tools.iter().any(|name| {
            let nl = name.to_ascii_lowercase();
            lower.starts_with(&nl)
                && lower[nl.len()..].starts_with(|c: char| !c.is_ascii_alphanumeric() && c != '_')
        });
    starts_with_tool_or_cmd
        && ["是", "用于", "表示", "指", " is ", " means "]
            .iter()
            .any(|verb| lower.contains(verb))
}

fn is_action_intent_clause(clause: &str) -> bool {
    let lower = clause.trim().to_ascii_lowercase();
    let mut rest = lower.as_str();
    for ack in [
        "sure, ",
        "ok, ",
        "okay, ",
        "alright, ",
        "now, ",
        "now ",
        "next, ",
        "next ",
        "then ",
        "好的，",
        "好的,",
        "明白，",
        "明白,",
        "收到，",
        "收到,",
        "接下来",
        "现在",
    ] {
        if let Some(stripped) = rest.strip_prefix(ack) {
            rest = stripped.trim_start();
            break;
        }
    }

    for prefix in [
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
    ] {
        if let Some(after) = rest.strip_prefix(prefix) {
            let after = after.trim_start();
            let non_action = [
                "explain",
                "clarify",
                "summarize",
                "describe",
                "outline",
                "be happy",
                "be here",
                "always ",
                "keep ",
                "know ",
                "解释",
                "说明",
                "介绍",
                "总结",
                "回答",
                "始终",
                "一直",
                "尽量",
                "尽力",
                "知道",
                "告诉我",
                "随时",
            ]
            .iter()
            .any(|cont| after.starts_with(cont));
            return !non_action;
        }
    }

    [
        "searching ",
        "checking ",
        "looking up ",
        "fetching ",
        "querying ",
        "running ",
        "executing ",
        "sending ",
        "resending ",
    ]
    .iter()
    .any(|gerund| rest.starts_with(gerund))
}

fn is_action_stub_opener(trimmed: &str, registered_tools: &[String]) -> bool {
    if reply_is_substantive_explanation(trimmed, registered_tools) {
        return false;
    }
    if is_action_intent_clause(trimmed) {
        return true;
    }
    // Also catch two-sentence mid-turn stubs like "Created X. Now I'll enable it."
    let mut last_clause = "";
    for line in trimmed.lines() {
        let mut rest = line.trim();
        while !rest.is_empty() {
            let next_sep = [". ", "。", "! ", "！", "; ", "；"]
                .iter()
                .filter_map(|sep| rest.find(sep).map(|idx| (idx, sep.len())))
                .min_by_key(|&(idx, _)| idx);
            match next_sep {
                Some((idx, sep_len)) => {
                    let part = rest[..idx].trim();
                    if !part.is_empty() {
                        last_clause = part;
                    }
                    rest = rest[idx + sep_len..].trim_start();
                }
                None => {
                    if !rest.is_empty() {
                        last_clause = rest;
                    }
                    break;
                }
            }
        }
    }
    !last_clause.is_empty() && last_clause != trimmed && is_action_intent_clause(last_clause)
}

/// Pure structural detection of "narration stub without tool call":
/// short non-question prose (e.g. `"I'll search for..."` / `"Now I'll enable it."` /
/// `"我先查一下..."`) where thinking planned an unexecuted tool call, a Chinese turn
/// drifted into an English action stub, or the reply ended with a first-person intent stub.
pub(crate) fn is_unexecuted_action_stub(
    reply: &str,
    thinking: &str,
    user_message: &str,
    registered_tools: &[String],
) -> bool {
    let trimmed = reply.trim();
    if registered_tools.is_empty()
        || trimmed.is_empty()
        || user_requests_plan_only_or_no_exec(user_message)
    {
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

    let has_xml_tool_leak = thinking.contains("<tool_call>");
    let thinking_plans_tool = !thinking_negates_tool_use(thinking)
        && (thinking.contains("neomind ")
            || registered_tools
                .iter()
                .any(|name| name.contains('_') && contains_ascii_word(thinking, name)));
    let action_stub = is_action_stub_opener(trimmed, registered_tools);

    // Signal 1: Thinking leaked XML tool call syntax or planned a tool/CLI invocation
    // that never reached `tool_calls` (unless user asked a translation or concept question).
    if has_xml_tool_leak
        || (thinking_plans_tool
            && !user_asks_for_translation_or_english(user_message)
            && !user_asks_about_tool_concept(user_message, registered_tools)
            && !reply_is_substantive_explanation(trimmed, registered_tools))
    {
        return true;
    }

    // Signal 2: Cross-language short EN action stub emitted for a Chinese user message.
    if neomind_llm_loop::narration_guard::text_prefers_chinese(user_message)
        && !neomind_llm_loop::narration_guard::text_prefers_chinese(trimmed)
        && char_len >= 15
        && trimmed.chars().any(|c| c.is_ascii_alphabetic())
        && !user_asks_for_translation_or_english(user_message)
        && (thinking_plans_tool || action_stub)
    {
        return true;
    }

    // Signal 3: Minimal first-person intent-only or gerund action opener.
    action_stub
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
    let unexecuted_stub_recovery = obs.is_unexecuted_action_stub
        && !obs.round_is_nudge
        && !obs.is_degenerate_output
        && (budget.iteration == 0 || !obs.search_breaker_tripped);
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

        // Additional true-positive stubs: XML tool leak, thinking planning CLI + short ack, gerund progress.
        assert!(is_unexecuted_action_stub(
            "收到，正在查询中。",
            "I should emit <tool_call>{\"name\":\"shell\"}</tool_call>",
            "列出所有设备",
            &tools,
        ));
        assert!(is_unexecuted_action_stub(
            "收到，马上处理。",
            "Let's run neomind device list to inspect devices.",
            "看看有哪些设备",
            &tools,
        ));
        assert!(is_unexecuted_action_stub(
            "Checking the device status now.",
            "",
            "Check device status",
            &tools,
        ));

        // False-positive regression guards: translation, naming, concept question, negated thinking,
        // plan-only 1-line answers, and explanatory/conversational statements must NOT fire.
        assert!(!is_unexecuted_action_stub(
            "Welcome to the NeoMind edge platform.",
            "",
            "帮我把欢迎使用NeoMind边缘平台翻译成英文",
            &tools,
        ));
        assert!(!is_unexecuted_action_stub(
            "Bad Gateway (HTTP 502 error).",
            "",
            "HTTP 502 的英文全称是什么？",
            &tools,
        ));
        assert!(!is_unexecuted_action_stub(
            "Nebula Edge IoT Platform.",
            "",
            "帮我起一个英文项目名",
            &tools,
        ));
        assert!(!is_unexecuted_action_stub(
            "web_search 用于联网搜索公开网页信息。",
            "The user asks what web_search is; explain it directly without calling web_search.",
            "什么是 web_search 工具？",
            &tools,
        ));
        assert!(!is_unexecuted_action_stub(
            "这是一个通用系统设置，直接回答即可。",
            "不需要调用 web_search，直接回答概念。",
            "什么是 MQTT QoS 1？",
            &tools,
        ));
        assert!(!is_unexecuted_action_stub(
            "你可以执行 `neomind device list` 查看。",
            "Tell the user neomind device list without running it.",
            "不执行命令，只告诉我用什么命令查看设备",
            &tools,
        ));
        assert!(!is_unexecuted_action_stub(
            "我来解释一下：HTTP 502 表示上游网关错误。",
            "",
            "HTTP 502 是什么意思",
            &tools,
        ));
        assert!(!is_unexecuted_action_stub(
            "我将始终保持客观中立，随时为您提供帮助。",
            "",
            "以后请保持简明回答",
            &tools,
        ));
        assert!(!is_unexecuted_action_stub(
            "I will keep my answers concise from now on.",
            "",
            "Please keep your replies concise",
            &tools,
        ));
        assert!(!is_unexecuted_action_stub(
            "I will be happy to help whenever you're ready.",
            "",
            "Thanks",
            &tools,
        ));

        // Mid-turn 1.7B full138 stubs & live Turn 3 stub must also match.
        assert!(is_unexecuted_action_stub(
            "The connector was created successfully. Now I'll enable it as requested.",
            "",
            "创建一个名为 conn-1 的 MQTT connector,然后启用它。",
            &tools,
        ));
        assert!(is_unexecuted_action_stub(
            "I'll list the transform operations to get exact IDs before deleting.",
            "",
            "删除 c2f 转换",
            &tools,
        ));
        assert!(is_unexecuted_action_stub(
            "I'll verify c2f no longer exists by reading it back (read-only).",
            "",
            "删除 c2f 后确认不存在",
            &tools,
        ));
        assert!(is_unexecuted_action_stub(
            "The `push update` CLI doesn't accept `--url`; the correct configuration flag is `--config`. I'll re-issue it that way.",
            "",
            "Update push-2 URL",
            &tools,
        ));
        assert!(is_unexecuted_action_stub(
            "我将再做一次更具体的定向搜索，获取精神卫生机构名单和地址信息。",
            "",
            "文字调整大一些 重新查一下",
            &tools,
        ));

        // Additional closing offers must NOT fire.
        assert!(!is_unexecuted_action_stub(
            "Done! Let me know if you need anything else.",
            "",
            "Check devices",
            &tools,
        ));
        assert!(!is_unexecuted_action_stub(
            "All done. I'll be here if you need more help.",
            "",
            "Check devices",
            &tools,
        ));
        assert!(!is_unexecuted_action_stub(
            "已完成。如有需要我将随时协助。",
            "",
            "查一下设备",
            &tools,
        ));

        // Policy gating: fires once on Round 0 AND intermediate rounds (including after
        // successful mutations) with tool_choice: None, never when foreshadow budget spent,
        // and never on nudge round.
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
        let mutated_task = TaskStateView {
            has_successful_mutations: true,
            ..Default::default()
        };
        let d_mid = decide_no_tool(&stub_obs, &iter1, &mutated_task, &default_policy());
        assert!(matches!(
            d_mid.action,
            NextAction::ForceToolRound {
                tool_choice: None,
                reason: "unexecuted_action_stub",
                ..
            }
        ));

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

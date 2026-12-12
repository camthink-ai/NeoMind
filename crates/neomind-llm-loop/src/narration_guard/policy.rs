/// True when `text` contains Chinese text — the language selector for
/// model-facing guard prompts.
///
/// Any CJK ideograph counts: Chinese conversations routinely embed English
/// identifiers (`neomind dashboard add-components`), while English
/// conversations essentially never embed CJK, so "contains CJK" is the
/// reliable discriminator. One prompt language per turn matters: a prompt
/// that states the instruction in BOTH languages makes small models drift
/// into the language they read LAST (observed as English replies to Chinese
/// questions after the old bilingual nudge).
pub fn text_prefers_chinese(text: &str) -> bool {
    text.chars()
        .any(|c| matches!(c, '\u{3400}'..='\u{4dbf}' | '\u{4e00}'..='\u{9fff}'))
}

/// Phrases with which a user explicitly asks for a PLAN or EXPLANATION only —
/// "先不要执行", "只告诉我怎么做", "don't run it, just tell me". When one is
/// present the narration guard is suppressed for the turn: a promise-shaped
/// reply IS the requested output, and nudging the model into executing would
/// contradict the user's instruction (and the progress-report label would
/// mislabel a perfectly good plan as a failed turn).
const NO_EXECUTION_PATTERNS: &[&str] = &[
    // Chinese
    "不要执行",
    "别执行",
    "先不执行",
    "暂不执行",
    "方案不执行",
    "不要运行",
    "别运行",
    "不要调用",
    "不要操作",
    "不要动手",
    "不要创建或修改",
    "不要修改或删除",
    "仅方案",
    "只做方案",
    "只给方案",
    "仅给方案",
    "只提供方案",
    "先咨询",
    "仅咨询",
    "只咨询",
    "仅设计",
    "只设计",
    "不调工具",
    "不要调工具",
    "别调工具",
    "无需调用工具",
    "无需工具",
    "不用调用工具",
    "不用工具",
    "纯文字回答",
    "只回答不要操作",
    "纯方案",
    "纯咨询",
    "纯设计",
    "只告诉我",
    "只需要告诉我",
    "只说明",
    "仅说明",
    "只解释",
    "先说明",
    "先告诉我",
    // English
    "do not execute",
    "don't execute",
    "do not run",
    "don't run",
    "do not call",
    "don't call",
    "without calling tools",
    "answer in text only",
    "reply in text only",
    "text-only answer",
    "text only answer",
    "respond with text only",
    "design only",
    "architecture only",
    "conceptual only",
    "no writes",
    "without creating or modifying",
    "without executing",
    "no tools",
    "no commands",
    "no tool calls",
    "without tools",
    "don't use tools",
    "do not use tools",
    "just tell me",
    "only tell me",
    "just explain",
    "only explain",
    "don't actually",
    "do not actually",
    "no need to execute",
];

/// True when a lowercase message is creating/configuring/inspecting an Agent
/// whose prompt/behavior happens to forbid tools or prefer text-only output.
pub fn is_agent_no_tools_config_request(lower: &str) -> bool {
    let mentions_agent =
        lower.contains("agent") || lower.contains("智能体") || lower.contains("代理");
    if !mentions_agent {
        return false;
    }
    if [
        "怎么创建",
        "如何创建",
        "怎么配置",
        "如何配置",
        "how to create",
        "how to configure",
        "just explain",
        "only explain",
        "just tell me",
        "only tell me",
        "只解释",
        "仅解释",
        "只说明",
        "仅说明",
        "只告诉我",
        "只回答不要操作",
        "conceptual only",
        "architecture only",
        "design only",
        "don't actually",
        "do not actually",
        "不要操作",
    ]
    .iter()
    .any(|c| lower.contains(c))
    {
        return false;
    }
    [
        "create",
        "configure",
        "update",
        "edit",
        "modify",
        "change",
        "build",
        "make",
        "new ",
        "list",
        "show",
        "get",
        "check",
        "find",
        "which",
        "创建",
        "新建",
        "建一个",
        "配置",
        "修改",
        "更新",
        "改成",
        "设置",
        "查看",
        "列出",
        "查询",
        "查一下",
        "检查",
        "哪些",
    ]
    .iter()
    .any(|v| lower.contains(v))
}

/// True when the user's message asks for a plan/explanation WITHOUT running
/// anything. Suppresses the narration nudge, the promise backstop, the
/// turn-end completeness note, and the list-only coercion for that turn.
pub fn user_requested_no_execution(msg: &str) -> bool {
    let lower = msg.to_lowercase();
    const CONTEXTUAL_NO_TOOLS_PATTERNS: &[&str] = &[
        "no tools",
        "without tools",
        "no tool calls",
        "don't use tools",
        "do not use tools",
        "do not call",
        "don't call",
        "without calling tools",
        "answer in text only",
        "reply in text only",
        "text-only answer",
        "text only answer",
        "respond with text only",
        "不用工具",
        "无需工具",
        "无需调用工具",
        "不用调用工具",
        "不调工具",
        "不要调工具",
        "不要调用",
        "别调工具",
        "纯文字回答",
    ];
    let mut matched_non_contextual = false;
    let mut matched_contextual = false;
    for p in NO_EXECUTION_PATTERNS {
        if lower.contains(p) {
            if CONTEXTUAL_NO_TOOLS_PATTERNS.contains(p) {
                matched_contextual = true;
            } else {
                matched_non_contextual = true;
            }
        }
    }
    if matched_non_contextual {
        return true;
    }
    matched_contextual && !is_agent_no_tools_config_request(&lower)
}

/// The one-shot nudge injected when narration collapse is detected.
///
/// Decision-first: small models follow the FIRST imperative they see, so the
/// old prompt (which led with "output the tool calls as a JSON array") got
/// literal compliance — a bare `[]` — whenever no tool was actually needed
/// (live 2026-10-20: the complete capability-list answer was replaced by
/// `[]`). The branch order and the explicit empty-array ban exist so the
/// model must judge before it emits anything.
///
/// ONE language per call, chosen from the narration being corrected (see
/// [`narration_nudge_prompt`]) — never both at once.
const NARRATION_NUDGE_PROMPT_ZH_TEXT_TOOLS: &str = "你上一条回复承诺了要执行操作，但没有发出任何工具调用——这不是最终答复。请先判断：\n\
1. 如果确实需要工具才能完成用户的需求，不要重复说明计划，现在立即调用所需工具（直接发起工具调用，或仅输出工具调用数组：[{\"name\":\"工具名\",\"arguments\":{...}}]），不要输出其他解释文字。\n\
2. 如果不需要任何工具，就不要输出空数组 []，直接用文字给用户完整的最终答复。\n\
回复直接面向用户，不要在正文中复述或解释系统内部状态、工具调用规则，也不要输出“无需再调用工具”“最终答复结束”等元说明。";

const NARRATION_NUDGE_PROMPT_EN_TEXT_TOOLS: &str = "Your previous reply promised an action but emitted no tool call — that is not a final answer. Decide first:\n\
1. If a tool is genuinely required, do NOT repeat your plan — invoke the required tool now (via a direct tool call or ONLY the JSON array [{\"name\":\"...\",\"arguments\":{...}}]) with no extra prose.\n\
2. If no tool is needed, do NOT output an empty array \"[]\" — give the user the complete final answer as plain text.\n\
Address the user directly; never quote internal task-state or tool-call rules, and never append meta-notes like \"no tool call needed\" or \"final answer complete\".";

const NARRATION_NUDGE_PROMPT_ZH_NATIVE_TOOLS: &str = "你上一条回复承诺了要执行操作，但没有发出任何工具调用——这不是最终答复。请先判断：\n\
1. 如果确实需要工具才能完成用户的需求，不要重复说明计划，现在立即通过原生工具调用发起所需工具，不要输出其他解释文字。\n\
2. 如果不需要任何工具，直接用文字给用户完整的最终答复。\n\
回复直接面向用户，不要在正文中复述或解释系统内部状态、工具调用规则，也不要输出“无需再调用工具”“最终答复结束”等元说明。";

const NARRATION_NUDGE_PROMPT_EN_NATIVE_TOOLS: &str = "Your previous reply promised an action but emitted no tool call — that is not a final answer. Decide first:\n\
1. If a tool is genuinely required, do NOT repeat your plan — invoke the required tool directly via tool calling now with no extra prose.\n\
2. If no tool is needed, give the user the complete final answer as plain text.\n\
Address the user directly; never quote internal task-state or tool-call rules, and never append meta-notes like \"no tool call needed\" or \"final answer complete\".";

/// Pick the nudge prompt in the same language as `language_hint` (the
/// narration that triggered the guard), using single-format instructions
/// (`native_tools == true` omits the raw JSON-array syntax).
pub fn narration_nudge_prompt_for_mode(language_hint: &str, native_tools: bool) -> &'static str {
    let zh = text_prefers_chinese(language_hint);
    match (zh, native_tools) {
        (true, true) => NARRATION_NUDGE_PROMPT_ZH_NATIVE_TOOLS,
        (true, false) => NARRATION_NUDGE_PROMPT_ZH_TEXT_TOOLS,
        (false, true) => NARRATION_NUDGE_PROMPT_EN_NATIVE_TOOLS,
        (false, false) => NARRATION_NUDGE_PROMPT_EN_TEXT_TOOLS,
    }
}

/// Legacy compatibility wrapper (text-tools mode). Prefer
/// [`narration_nudge_prompt_for_mode`].
pub fn narration_nudge_prompt(language_hint: &str) -> &'static str {
    narration_nudge_prompt_for_mode(language_hint, false)
}

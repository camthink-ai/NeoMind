/// True when `text` contains Chinese text.
///
/// Any CJK ideograph counts: Chinese conversations routinely embed English
/// identifiers (`neomind dashboard add-components`), while English
/// conversations essentially never embed CJK, so "contains CJK" is a
/// reliable language signal for user-facing localization.
pub fn text_prefers_chinese(text: &str) -> bool {
    text.chars()
        .any(|c| matches!(c, '\u{3400}'..='\u{4dbf}' | '\u{4e00}'..='\u{9fff}'))
}

/// The one-shot nudge injected when a required action turn needs continuation.
///
/// Decision-first: small models follow the FIRST imperative they see, so leading
/// with the decision keeps the model from emitting a bare `[]` when no tool is
/// needed. Always emit pure English internal steering instructions while
/// directing the model to reply in the user's language.
const NARRATION_NUDGE_PROMPT_EN_TEXT_TOOLS: &str = "Your previous reply promised an action but emitted no tool call — that is not a final answer. Decide first:\n\
1. If a tool is genuinely required, do NOT repeat your plan — invoke the required tool now (via a direct tool call or ONLY the JSON array [{\"name\":\"...\",\"arguments\":{...}}]) with no extra prose.\n\
2. If no tool is needed, do NOT output an empty array \"[]\" — give the user the complete final answer as plain text.\n\
Reply in the same language as the user. Address the user directly; never quote internal task-state or tool-call rules, and never append meta-notes like \"no tool call needed\" or \"final answer complete\".";

const NARRATION_NUDGE_PROMPT_EN_NATIVE_TOOLS: &str = "Your previous reply promised an action but emitted no tool call — that is not a final answer. Decide first:\n\
1. If a tool is genuinely required, do NOT repeat your plan — invoke the required tool directly via tool calling now with no extra prose.\n\
2. If no tool is needed, give the user the complete final answer as plain text.\n\
Reply in the same language as the user. Address the user directly; never quote internal task-state or tool-call rules, and never append meta-notes like \"no tool call needed\" or \"final answer complete\".";

/// Pick the nudge prompt in pure English (with `native_tools == true` omitting
/// raw JSON-array syntax).
pub fn narration_nudge_prompt_for_mode(_language_hint: &str, native_tools: bool) -> &'static str {
    if native_tools {
        NARRATION_NUDGE_PROMPT_EN_NATIVE_TOOLS
    } else {
        NARRATION_NUDGE_PROMPT_EN_TEXT_TOOLS
    }
}

/// Legacy compatibility wrapper (text-tools mode). Prefer
/// [`narration_nudge_prompt_for_mode`].
pub fn narration_nudge_prompt(language_hint: &str) -> &'static str {
    narration_nudge_prompt_for_mode(language_hint, false)
}

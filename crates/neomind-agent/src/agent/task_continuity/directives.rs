use super::confirm::starts_with_explicit_bulk_confirm_prefix;
use super::*;

/// Clear temporary skill bodies at the start of a user turn.
///
/// Call from stream entry points only (not mid-turn guide-recovery clears).
/// Does **not** touch [`TaskState`] — Continue / Cancel / write-gate
/// fingerprints must survive so multi-turn tasks stay coherent without keeping
/// every skill guide forever.
pub async fn begin_user_turn_clear_transient_skills(llm: &crate::llm::LlmInterface) {
    llm.clear_skill_context().await;
    llm.clear_pinned_turn_context().await;
    llm.pin_turn_timestamp().await;
}

/// Whether `text` is a plain-text Unknown re-run confirm phrase.
///
/// Phrases alone never grant — [`AgentInternalState::accept_user_message`]
/// consumes a unique valid pending [`ConfirmRequest`] first.
pub fn is_authorize_new_operation_phrase(text: &str) -> bool {
    let lower = text.trim().to_lowercase();
    matches!(
        lower.as_str(),
        "确认重跑"
            | "允许重跑"
            | "确认再执行"
            | "authorize re-run"
            | "confirm re-run"
            | "confirm rerun"
            | "authorize new operation"
            | "yes re-run"
            | "yes, re-run"
    )
}

/// True when the user's message is a short continuation prompt (e.g. `"继续"`,
/// `"continue"`, `"接着"`, `"resume"`).
pub(crate) fn is_continuation_phrase(text: &str) -> bool {
    matches!(parse_user_directive(text), Some(TaskDirective::Continue))
}

/// True when the user's message starts with an explicit continuation cue
/// (either a bare continuation phrase or followed immediately by punctuation /
/// whitespace, such as `"继续吧，请用中文给我最终核实结果..."` or
/// `"continue, verify the report"`).
///
/// Requires a word/punctuation boundary immediately after the cue so ordinary
/// words like `"continuously"` or `"resumed"` never match.
pub(crate) fn has_continuation_lead_in(text: &str) -> bool {
    if is_continuation_phrase(text) {
        return true;
    }
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return false;
    }
    let lower = trimmed.to_lowercase();
    const CUES: &[&str] = &[
        "继续吧",
        "继续做",
        "请继续",
        "继续",
        "接着做",
        "接着",
        "please continue",
        "keep going",
        "go on",
        "continue",
        "resume",
    ];
    for cue in CUES {
        if let Some(rest) = lower.strip_prefix(cue) {
            let Some(next) = rest.chars().next() else {
                return true;
            };
            if next.is_whitespace()
                || matches!(
                    next,
                    '，' | ',' | '。' | '.' | '！' | '!' | '：' | ':' | '、' | '；' | ';'
                )
            {
                return true;
            }
        }
    }
    false
}

/// Parse a user utterance into an **explicit** control directive (`Cancel` / `Continue`) only.
pub fn parse_user_directive(text: &str) -> Option<TaskDirective> {
    let t = text.trim();
    if t.is_empty() {
        return None;
    }
    let lower = t.to_lowercase();
    if starts_with_explicit_bulk_confirm_prefix(t, &lower) {
        return None;
    }

    let bare_cancel = lower.trim_end_matches(['。', '！', '!', '.', ' ']);
    if matches!(
        bare_cancel,
        "取消"
            | "取消任务"
            | "取消操作"
            | "取消执行"
            | "取消删除"
            | "算了"
            | "停止"
            | "别做了"
            | "cancel"
            | "cancel task"
            | "cancel deletion"
            | "cancel delete"
            | "stop"
            | "abort"
            | "never mind"
            | "nevermind"
    ) {
        return Some(TaskDirective::Cancel);
    }

    let bare_continue = lower.trim_end_matches(['。', '！', '!', '.', '？', '?', '~', ' ']);
    if matches!(
        bare_continue,
        "继续"
            | "继续吧"
            | "继续做"
            | "请继续"
            | "接着"
            | "接着做"
            | "continue"
            | "go on"
            | "keep going"
            | "please continue"
            | "resume"
    ) {
        return Some(TaskDirective::Continue);
    }

    None
}

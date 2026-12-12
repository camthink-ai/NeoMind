use super::repetition::is_repetitive_narration_loop;

/// Phrases where the model PROMISES a tool action in words. Matched against
/// a text-only (no tool call) LLM round to detect the "narration collapse":
/// the model writes "我现在使用 image_edit 工具…" and the loop would
/// otherwise end the turn with that promise as the final answer (observed:
/// 0.3s turn end while the user waits for a watermarked image that never
/// comes). English patterns are lowercase — the text is lowercased before
/// matching, which leaves the Chinese patterns untouched.
///
/// Only matched against the HEAD of the reply (see [`PROMISE_HEAD_CHARS`]):
/// narration collapse LEADS with the promise; politeness closings ("随时
/// 告诉我，我来帮你实现！") live at the tail of a complete answer.
// FROZEN (P1-c-3): do not add new phrases; use TurnPolicy + TaskState signals.
pub(super) const ACTION_PROMISE_PATTERNS: &[&str] = &[
    // Chinese
    "我将使用",
    "我会使用",
    "我将调用",
    "我会调用",
    "我将执行",
    "我会执行",
    "让我使用",
    "让我调用",
    "让我执行",
    "接下来我将",
    "现在我将",
    "现在我会",
    "我将通过",
    "我会通过",
    "接着我将",
    "我将先",
    "我会先",
    "我来使用",
    "我来调用",
    // "现在 + action verb" — covers the observed "我现在使用 X 工具…" form
    "现在使用",
    "现在调用",
    "现在执行",
    "现在运行",
    // 2026-10-08 widget-task session: the small model ended FOUR turns with
    // promise-narrations none of the patterns above matched — "现在让我重新
    // 安装…到平台：", "现在最后一步：将气象站组件添加到…", "让我修正命令
    // 语法：", "现在我来将气象站组件添加到…中：". Each read as a task
    // "interruption" to the user, who had to nudge five times.
    "现在让我",
    "让我重新",
    "让我继续",
    "让我完成",
    "让我修正",
    "让我修复",
    "让我安装",
    "让我创建",
    "让我添加",
    "让我配置",
    "让我检查",
    "让我验证",
    "让我试试",
    "我来将",
    "现在我来",
    "接下来我",
    "下一步我",
    "最后一步",
    // 2026-10-19 incident session tail (reproduced via conversation replay):
    // after the dashboard was built, THREE consecutive turns answered with
    // promise-only replies none of the patterns above matched — 「我来检查
    // 仪表盘和组件的当前状态，确认是否正确绑定。」「我来帮您继续处理…
    // 首先让我了解仪表盘的可用操作…」. The table had 让我检查 but not
    // 我来检查; the nudge never fired, the user pressed 继续 twice and got
    // the same promise again — this read as the task being "interrupted".
    "我来检查",
    "我来查看",
    "我来帮",
    "我来处理",
    "我来确认",
    "让我了解",
    "首先让我",
    // 2026-11-18 NM-250: foreshadow-only weather turns used 「我来获取 /
    // 我将查询 / 我会尝试…」shapes the older table missed — auto-continue
    // and the incomplete-end label share this detector, so both missed.
    "我将尝试",
    "我会尝试",
    "我来尝试",
    "让我尝试",
    "我将获取",
    "我会获取",
    "我来获取",
    "让我获取",
    "我将查询",
    "我会查询",
    "我来查询",
    "让我查询",
    "我将拉取",
    "我会拉取",
    "我来拉取",
    "让我拉取",
    // English
    "i will use",
    "i'll use",
    "i will call",
    "i'll call",
    "i will run",
    "i'll run",
    "i will invoke",
    "i'll invoke",
    "let me use",
    "let me call",
    "let me run",
    "let me check",
    "let me look",
    "let me inspect",
    "i will check",
    "i'll check",
    // 2026-11-18 NM-250 desktop: "I'll try fetching…" / "I'll fetch…" ended
    // the turn with tools still available — table had use/run/check only.
    "i will try",
    "i'll try",
    "i will fetch",
    "i'll fetch",
    "i will get",
    "i'll get",
    "let me try",
    "let me fetch",
    "let me get",
    "i'm going to use",
    "i'm going to call",
    "i'm going to run",
    "i'm going to try",
    "i'm going to fetch",
    "i'm going to get",
    // 2026-11-21 tip overnight + T1.3 retest deep-memory-transform: foreshadow
    // turns used list/read/delete/disable/re-enable/test/query/add shapes the
    // table missed — NM-250 continue never fired, soft-asserts failed.
    "i will list",
    "i'll list",
    "let me list",
    "i will read",
    "i'll read",
    "let me read",
    "i will re-read",
    "i'll re-read",
    "let me re-read",
    "i will delete",
    "i'll delete",
    "let me delete",
    "i will disable",
    "i'll disable",
    "let me disable",
    "i will enable",
    "i'll enable",
    "let me enable",
    "i will re-enable",
    "i'll re-enable",
    "let me re-enable",
    "i will test",
    "i'll test",
    "let me test",
    "i will query",
    "i'll query",
    "let me query",
    "i will add",
    "i'll add",
    "let me add",
    "i'm going to list",
    "i'm going to read",
    "i'm going to re-read",
    "i'm going to delete",
    "i'm going to disable",
    "i'm going to enable",
    "i'm going to re-enable",
    "i'm going to test",
    "i'm going to query",
    "i'm going to add",
    // Multi-turn mutation/verification verbs observed in 1.7B eval traces
    // ("I'll remove the markdown-display component…", "I'll tweak…",
    // "Now I'll update its endpoint…", "Let me verify…").
    "i will remove",
    "i'll remove",
    "let me remove",
    "i'm going to remove",
    "i will update",
    "i'll update",
    "let me update",
    "i'm going to update",
    "i will tweak",
    "i'll tweak",
    "let me tweak",
    "i'm going to tweak",
    "i will modify",
    "i'll modify",
    "let me modify",
    "i'm going to modify",
    "i will edit",
    "i'll edit",
    "let me edit",
    "i'm going to edit",
    "i will verify",
    "i'll verify",
    "let me verify",
    "i'm going to verify",
    "i will create",
    "i'll create",
    "let me create",
    "i'm going to create",
    "i will retry",
    "i'll retry",
    "let me retry",
    "i'm going to retry",
    "i will re-run",
    "i'll re-run",
    "let me re-run",
    "i'm going to re-run",
    "我来移除",
    "我将移除",
    "我会移除",
    "让我移除",
    "我来更新",
    "我将更新",
    "我会更新",
    "让我更新",
    "我来修改",
    "我将修改",
    "我会修改",
    "让我修改",
    "我来核对",
    "我将核对",
    "我会核对",
    "让我核对",
    "我先列出",
    "我先获取",
    "我先查询",
    "我先核对",
    "我先查看",
    "我先检查",
    "我来列出",
    "我将列出",
    "我会列出",
    "让我列出",
    "我来读取",
    "我将读取",
    "我会读取",
    "让我读取",
    "我来删除",
    "我将删除",
    "我会删除",
    "让我删除",
    "我来禁用",
    "我将禁用",
    "我会禁用",
    "让我禁用",
    "我来启用",
    "我将启用",
    "我会启用",
    "让我启用",
    "我来重新启用",
    "我将重新启用",
    "我会重新启用",
    "让我重新启用",
    "我来测试",
    "我将测试",
    "我会测试",
    "让我测试",
    "我来查询",
    "我将查询",
    "我会查询",
    "让我查询",
    "我来添加",
    "我将添加",
    "我会添加",
    "让我添加",
];

/// Max narration length eligible for the nudge — a long, complete analysis
/// that merely contains "let me use" somewhere is a legitimate final answer.
pub(super) const NARRATION_MAX_CHARS: usize = 500;

/// How deep into the reply a promise pattern may sit and still count. A real
/// narration collapse opens with the promise ("我来检查仪表盘…", "Let me
/// check…"); the same words at the tail of a complete answer are a politeness
/// closing. Live 2026-10-20: a full ~300-char capability-list answer ending
/// in "随时告诉我，我来帮你一步步实现！" was misclassified, the nudge round
/// ran, and the small model answered the nudge with a bare `[]` — replacing
/// the real answer in the UI. Position, not just presence, decides.
pub(super) const PROMISE_HEAD_CHARS: usize = 120;

fn narration_has_promise_actor(text: &str) -> bool {
    let lower = text.to_lowercase();
    const ACTORS: &[&str] = &[
        "我",
        "咱",
        "让我",
        "我来",
        "我会",
        "我将",
        "我现在",
        "i ",
        "i'll",
        "i will",
        "i am going",
        "i'm going",
        "let me",
        "ok i",
        "okay i",
    ];
    ACTORS.iter().any(|a| lower.contains(a))
}

pub(super) fn english_promise_pattern_hits(lower: &str, pattern: &str) -> bool {
    // ASCII patterns need leading + trailing word boundaries so "let me add"
    // does not match "Let me address…" / "I'll list" does not match
    // "I'll listen…". Scan every hit — a false-friend earlier in the head
    // must not hide a later real promise ("Let me address that — let me add…").
    lower.match_indices(pattern).any(|(idx, _)| {
        let start_ok = if idx == 0 {
            true
        } else {
            let b = lower.as_bytes()[idx - 1];
            !b.is_ascii_alphanumeric() && b != b'_'
        };
        if !start_ok {
            return false;
        }
        let end = idx + pattern.len();
        match lower.as_bytes().get(end) {
            None => true,
            Some(b) => !b.is_ascii_alphanumeric() && *b != b'_',
        }
    })
}

const TAIL_ACTION_PROMISE_PATTERNS: &[&str] = &[
    "让我直接",
    "让我先",
    "让我使用",
    "让我调用",
    "让我执行",
    "让我创建",
    "让我添加",
    "让我查看",
    "让我检查",
    "让我查询",
    "让我修改",
    "让我更新",
    "让我删除",
    "我将使用",
    "我将调用",
    "我将执行",
    "我将通过",
    "我将创建",
    "我将添加",
    "现在我将",
    "接下来我将",
    "let me run",
    "let me call",
    "let me check",
    "let me inspect",
    "let me create",
    "let me add",
    "i'll run",
    "i will run",
    "i'll call",
    "i will call",
    "i'll create",
    "i will create",
    "i'll add",
    "i will add",
];

fn chinese_prefix_negated(text: &str, idx: usize) -> bool {
    const NEGATION_PREFIXES: &[&str] = &["不要", "不能", "无法", "没法", "不会", "无需", "不用"];
    const NEGATION_CHARS: &[char] = &['不', '没', '别', '非', '勿', '未'];
    let prefix = text[..idx].trim_end();
    prefix
        .chars()
        .next_back()
        .is_some_and(|c| NEGATION_CHARS.contains(&c))
        || NEGATION_PREFIXES.iter().any(|p| prefix.ends_with(p))
}

pub(super) fn chinese_promise_pattern_hits(text: &str, pattern: &str) -> bool {
    text.match_indices(pattern)
        .any(|(idx, _)| !chinese_prefix_negated(text, idx))
}

pub(super) fn tail_promises_next_tool_action(trimmed: &str) -> bool {
    if trimmed.chars().count() > 900 {
        return false;
    }
    let Some(last_line) = trimmed.lines().rev().find(|l| !l.trim().is_empty()) else {
        return false;
    };
    let tail_trimmed = last_line.trim();
    if tail_trimmed.ends_with('?') || tail_trimmed.ends_with('？') {
        return false;
    }
    let tail_lower = tail_trimmed.to_lowercase();
    if tail_lower.contains("是否") || tail_lower.contains("请确认") {
        return false;
    }
    const POLITE_OFFERS: &[&str] = &[
        "随时",
        "如果有",
        "如需",
        "if you",
        "feel free",
        "let me know",
        "whenever you",
    ];
    if POLITE_OFFERS.iter().any(|p| tail_lower.contains(p)) {
        return false;
    }
    if TAIL_ACTION_PROMISE_PATTERNS.iter().any(|p| {
        if p.is_ascii() {
            english_promise_pattern_hits(&tail_lower, p)
        } else {
            chinese_promise_pattern_hits(&tail_lower, p)
        }
    }) {
        return true;
    }
    has_structural_english_action_promise(&tail_lower)
        || has_structural_chinese_action_promise(tail_trimmed)
}

/// Closed set of conversational, explanatory, stative, modal, or manner-adverb
/// English words that commonly appear right after `I'll` / `Let me` in final
/// answers rather than unexecuted tool-action promises. Any other open verb
/// after an immediate first-person future modal counts as an unexecuted action
/// promise so novel verbs (`re-apply`, `redraw`, `regenerate`, ...) never
/// silently drop turns.
const ENGLISH_NON_TOOL_VERBS: &[&str] = &[
    "address",
    "always",
    "answer",
    "apologize",
    "appreciate",
    "assume",
    "be",
    "believe",
    "briefly",
    "can",
    "certainly",
    "clarify",
    "clearly",
    "conclude",
    "consider",
    "continue",
    "could",
    "definitely",
    "describe",
    "discuss",
    "do",
    "easily",
    "elaborate",
    "ensure",
    "expect",
    "explain",
    "focus",
    "give",
    "gladly",
    "guess",
    "happily",
    "have",
    "help",
    "highlight",
    "honestly",
    "hope",
    "imagine",
    "inform",
    "introduce",
    "keep",
    "know",
    "leave",
    "let",
    "listen",
    "make",
    "may",
    "mention",
    "merely",
    "might",
    "must",
    "need",
    "never",
    "no",
    "not",
    "note",
    "offer",
    "only",
    "outline",
    "pass",
    "pause",
    "point",
    "present",
    "provide",
    "re-clarify",
    "re-explain",
    "re-state",
    "re-summarise",
    "re-summarize",
    "readily",
    "really",
    "recap",
    "recommend",
    "refer",
    "remember",
    "reply",
    "respond",
    "say",
    "see",
    "shall",
    "share",
    "should",
    "show",
    "simply",
    "skip",
    "speak",
    "start",
    "state",
    "stay",
    "still",
    "stop",
    "suggest",
    "summarise",
    "summarize",
    "support",
    "take",
    "talk",
    "tell",
    "thank",
    "think",
    "truly",
    "understand",
    "wait",
    "walk",
    "want",
    "will",
    "willingly",
    "wish",
    "work",
    "would",
    "wrap",
];

pub(super) fn has_structural_english_action_promise(lower: &str) -> bool {
    let trimmed = lower.trim_end();
    if trimmed.ends_with('?') {
        return false;
    }
    const CONDITIONAL_OR_POLITE: &[&str] = &[
        "if you",
        "whenever",
        "feel free",
        "let me know",
        "should you",
        "in case",
        "happy to",
        "glad to",
        " if ",
        " when ",
        " once you",
        " unless ",
    ];
    let lead_trimmed = lower.trim_start();
    const LEADING_CONDITIONALS: &[&str] =
        &["if ", "when ", "once ", "unless ", "whenever ", "should "];
    if CONDITIONAL_OR_POLITE.iter().any(|p| lower.contains(p))
        || LEADING_CONDITIONALS
            .iter()
            .any(|p| lead_trimmed.starts_with(p))
    {
        return false;
    }
    const MODALS: &[&str] = &[
        "i'll ",
        "i will ",
        "let me ",
        "i'm going to ",
        "i am going to ",
    ];
    const FILLERS: &[&str] = &[
        "try to ",
        "go ahead and ",
        "proceed to ",
        "now ",
        "first ",
        "just ",
        "quickly ",
        "immediately ",
        "directly ",
        "also ",
        "then ",
    ];
    for modal in MODALS {
        for (idx, _) in lower.match_indices(modal) {
            if idx > 0 {
                let prev = lower.as_bytes()[idx - 1];
                if prev.is_ascii_alphanumeric() || prev == b'_' || prev == b'\'' {
                    continue;
                }
            }
            let mut rest = lower[idx + modal.len()..].trim_start();
            for _ in 0..2 {
                if let Some(filler) = FILLERS.iter().find(|f| rest.starts_with(**f)) {
                    rest = rest[filler.len()..].trim_start();
                } else {
                    break;
                }
            }
            let verb_raw: String = rest
                .chars()
                .take_while(|c| c.is_ascii_lowercase() || *c == '-')
                .collect();
            let verb = verb_raw.trim_end_matches('-');
            if verb.len() < 2
                || !verb.starts_with(|c: char| c.is_ascii_lowercase())
                || ENGLISH_NON_TOOL_VERBS.contains(&verb)
            {
                continue;
            }
            return true;
        }
    }
    false
}

/// Closed set of non-tool conversational / explanatory Chinese verbs that appear
/// after `我来` / `我将` / `让我` in normal prose answers.
const CHINESE_NON_TOOL_VERBS: &[&str] = &[
    "说明",
    "解释",
    "总结",
    "回答",
    "介绍",
    "梳理",
    "建议",
    "回复",
    "告诉",
    "保持",
    "等待",
    "暂停",
    "停止",
    "结束",
    "补充",
    "简述",
    "概括",
    "回顾",
    "明白",
    "理解",
    "知道",
    "觉得",
    "认为",
    "希望",
    "抱歉",
    "感谢",
    "注意",
    "提醒",
    "列举",
    "举例",
    "分析一下原因",
    "已经",
    "看到",
    "处于",
    "只能",
    "无法",
    "不能",
    "没有",
    "暂无",
    "收到",
];

pub(super) fn has_structural_chinese_action_promise(text: &str) -> bool {
    let trimmed = text.trim_end();
    if trimmed.ends_with('？') || trimmed.ends_with('?') {
        return false;
    }
    const POLITE_OR_DONE: &[&str] = &[
        "随时",
        "如果",
        "一旦",
        "倘若",
        "假如",
        "每当",
        "只要",
        "如需",
        "需要的话",
        "告诉我",
        "是否",
        "请确认",
        "欢迎",
        "已完成",
        "已经完成",
        "已为你",
        "已为您",
        "结果如下",
        "详情如下",
        "总结如下",
    ];
    if POLITE_OR_DONE.iter().any(|p| text.contains(p)) {
        return false;
    }
    const MODALS: &[&str] = &[
        "接下来我",
        "下面我",
        "我现在",
        "我马上",
        "我立即",
        "我立刻",
        "我来",
        "我将",
        "我会",
        "让我",
        "我先",
    ];
    const FILLERS: &[&str] = &[
        "先", "直接", "重新", "再次", "马上", "立刻", "立即", "继续", "帮您", "帮你", "为您",
        "为你", "给你", "给您", "尝试", "去", "把",
    ];
    for modal in MODALS {
        for (idx, _) in text.match_indices(modal) {
            if chinese_prefix_negated(text, idx) {
                continue;
            }
            let mut rest = text[idx + modal.len()..].trim_start();
            for _ in 0..3 {
                if let Some(filler) = FILLERS.iter().find(|f| rest.starts_with(**f)) {
                    rest = rest[filler.len()..].trim_start();
                } else {
                    break;
                }
            }
            let non_punct = rest
                .chars()
                .take_while(|c| !matches!(*c, '\n' | '\r' | '。' | '！' | '!' | '？' | '?'))
                .filter(|c| !c.is_whitespace() && !c.is_ascii_punctuation())
                .count();
            if non_punct < 2 {
                continue;
            }
            if CHINESE_NON_TOOL_VERBS.iter().any(|v| rest.starts_with(v)) {
                continue;
            }
            return true;
        }
    }
    false
}

pub(super) fn contains_cjk(s: &str) -> bool {
    s.chars()
        .any(|c| matches!(c, '\u{3400}'..='\u{4dbf}' | '\u{4e00}'..='\u{9fff}'))
}

pub(super) fn head_has_execution_promise(head: &str) -> bool {
    let lower = head.to_lowercase();
    if ACTION_PROMISE_PATTERNS.iter().any(|p| {
        if p.is_ascii() {
            english_promise_pattern_hits(&lower, p)
        } else {
            chinese_promise_pattern_hits(&lower, p)
        }
    }) {
        return true;
    }
    has_structural_english_action_promise(&lower) || has_structural_chinese_action_promise(head)
}

/// Catch longer (<= 4000 char) pseudo-execution replies where the model opens
/// with an action promise, pastes a fenced script, and closes with a prompt
/// asking/waiting for the code to be executed without invoking any tool.
fn is_fenced_code_deferral(trimmed: &str) -> bool {
    const MAX_CODE_DEFERRAL_CHARS: usize = 4000;
    if trimmed.chars().count() > MAX_CODE_DEFERRAL_CHARS {
        return false;
    }
    let Some(first_fence) = trimmed.find("```") else {
        return false;
    };
    let Some(last_fence) = trimmed.rfind("```") else {
        return false;
    };
    if last_fence <= first_fence {
        return false;
    }
    let after_fence = trimmed[last_fence + 3..].trim();
    if after_fence.is_empty() {
        return false;
    }
    let head: String = trimmed.chars().take(PROMISE_HEAD_CHARS).collect();
    if !head_has_execution_promise(&head) {
        return false;
    }
    let Some(last_line) = after_fence.lines().rev().find(|l| !l.trim().is_empty()) else {
        return false;
    };
    let tail = last_line.trim();
    if tail.ends_with('?') || tail.ends_with('？') {
        return false;
    }
    let tail_lower = tail.to_lowercase();
    const EXCLUSIONS: &[&str] = &[
        "是否",
        "请确认",
        "随时",
        "如果有",
        "如需",
        "按需",
        "可以运行",
        "if you",
        "feel free",
        "let me know",
        "whenever you",
    ];
    if EXCLUSIONS.iter().any(|p| tail_lower.contains(p)) {
        return false;
    }
    const DEFERRAL_CUES: &[&str] = &[
        "请执行",
        "执行后我会",
        "运行后我会",
        "我会查看结果",
        "查看执行结果",
        "等待执行",
        "please run",
        "please execute",
        "once executed",
        "i'll check the result",
        "i will check the result",
    ];
    DEFERRAL_CUES.iter().any(|cue| tail_lower.contains(cue))
}

pub fn is_narration_without_action(text: &str) -> bool {
    let trimmed = text.trim();
    if is_repetitive_narration_loop(trimmed) {
        return true;
    }
    if tail_promises_next_tool_action(trimmed) {
        return true;
    }
    if is_fenced_code_deferral(trimmed) {
        return true;
    }
    if trimmed.chars().count() > NARRATION_MAX_CHARS {
        return false;
    }
    // Trailing-colon heuristic: ONLY when the short reply also carries a
    // first-person / promise actor. Bare times or tip lists ending in ":"
    // must not be labelled "no result".
    if (trimmed.ends_with('：') || trimmed.ends_with(':')) && narration_has_promise_actor(trimmed)
    {
        return true;
    }
    // Complete list summaries after a successful tool round: first line may
    // still open with "I'll list…" / "我来列出…" but the body already has
    // bullet items — do not foreshadow-continue those.
    if trimmed.contains('\n')
        && (trimmed.contains("\n- ")
            || trimmed.contains("\n* ")
            || trimmed
                .lines()
                .skip(1)
                .any(|l| l.trim().starts_with(|c: char| c.is_ascii_digit())))
        && trimmed.chars().count() > 40
    {
        return false;
    }
    let head: String = trimmed.chars().take(PROMISE_HEAD_CHARS).collect();
    let lower = head.to_lowercase();
    // Single-line present-participle action announcements observed in multi-turn
    // sessions ("Re-enabling transform c2f.", "Deleting transform c2f.",
    // "The call failed. Retrying with the correct shell params approach."),
    // excluding gerund-subject / outcome sentences ("Deleting a device permanently…",
    // "Enabling TLS requires…", "Updating transform c2f succeeded.").
    if !trimmed.contains('\n') && trimmed.chars().count() <= PROMISE_HEAD_CHARS {
        const PARTICIPLE_OPENERS: &[&str] = &[
            "re-enabling ",
            "enabling ",
            "disabling ",
            "deleting ",
            "removing ",
            "updating ",
            "retrying ",
        ];
        const GERUND_OR_OUTCOME_PREDICATES: &[&str] = &[
            " succeeded",
            " failed",
            " completed",
            " is ",
            " was ",
            " are ",
            " were ",
            " requires ",
            " permanently ",
            " cannot ",
            " stops ",
            " removes ",
        ];
        if PARTICIPLE_OPENERS.iter().any(|p| {
            let clause = if lower.starts_with(p) {
                Some(lower.as_str())
            } else {
                lower.find(&format!(". {p}")).map(|idx| &lower[idx + 2..])
            };
            clause.is_some_and(|c| {
                !GERUND_OR_OUTCOME_PREDICATES
                    .iter()
                    .any(|pred| c.contains(pred))
            })
        }) {
            return true;
        }
    }
    if head_has_execution_promise(&head) {
        return true;
    }
    false
}

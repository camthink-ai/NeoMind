//! Narration-without-action guard, the "plan only, don't execute" check and
//! the one-shot narration nudge prompt.
//!
//! Moved verbatim from `neomind-agent/src/agent/context.rs` (M0 extraction);
//! that path re-exports from here.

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
const ACTION_PROMISE_PATTERNS: &[&str] = &[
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
const NARRATION_MAX_CHARS: usize = 500;

/// How deep into the reply a promise pattern may sit and still count. A real
/// narration collapse opens with the promise ("我来检查仪表盘…", "Let me
/// check…"); the same words at the tail of a complete answer are a politeness
/// closing. Live 2026-10-20: a full ~300-char capability-list answer ending
/// in "随时告诉我，我来帮你一步步实现！" was misclassified, the nudge round
/// ran, and the small model answered the nudge with a bare `[]` — replacing
/// the real answer in the UI. Position, not just presence, decides.
const PROMISE_HEAD_CHARS: usize = 120;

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

fn english_promise_pattern_hits(lower: &str, pattern: &str) -> bool {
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

fn chinese_promise_pattern_hits(text: &str, pattern: &str) -> bool {
    text.match_indices(pattern)
        .any(|(idx, _)| !chinese_prefix_negated(text, idx))
}

fn tail_promises_next_tool_action(trimmed: &str) -> bool {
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

fn has_structural_english_action_promise(lower: &str) -> bool {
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

fn has_structural_chinese_action_promise(text: &str) -> bool {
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

fn contains_cjk(s: &str) -> bool {
    s.chars()
        .any(|c| matches!(c, '\u{3400}'..='\u{4dbf}' | '\u{4e00}'..='\u{9fff}'))
}

fn strip_enclosing_brackets(s: &str) -> Option<&str> {
    let mut chars = s.chars();
    let first = chars.next()?;
    let last = chars.next_back()?;
    let pair = match (first, last) {
        ('(', ')') => ('(', ')'),
        ('（', '）') => ('（', '）'),
        ('[', ']') => ('[', ']'),
        ('【', '】') => ('【', '】'),
        _ => return None,
    };
    let mut depth = 0usize;
    let total_chars = s.chars().count();
    for (idx, ch) in s.chars().enumerate() {
        if ch == pair.0 {
            depth += 1;
        } else if ch == pair.1 {
            depth = depth.saturating_sub(1);
            if depth == 0 && idx + 1 < total_chars {
                return None;
            }
        }
    }
    if depth == 0 {
        Some(&s[first.len_utf8()..s.len() - last.len_utf8()])
    } else {
        None
    }
}

fn normalize_clause_for_loop_check(raw: &str) -> String {
    let mut current = raw.trim();
    loop {
        let mut next = current.trim();
        for prefix in ["- ", "* ", "• "] {
            if let Some(stripped) = next.strip_prefix(prefix) {
                next = stripped.trim_start();
            }
        }
        next = next
            .trim_end_matches([
                '.', '!', '?', '。', '！', '？', ':', '：', '；', ';', '，', ',',
            ])
            .trim();
        for marker in ["**", "__", "*"] {
            if next.len() > marker.len() * 2 && next.starts_with(marker) && next.ends_with(marker) {
                next = next[marker.len()..next.len() - marker.len()].trim();
            }
        }
        if let Some(inner) = strip_enclosing_brackets(next) {
            next = inner.trim();
        }
        if next == current {
            break;
        }
        current = next;
    }
    let mut out = String::with_capacity(current.len());
    let mut prev_ws = false;
    for ch in current.chars() {
        if ch.is_whitespace() {
            if !prev_ws {
                out.push(' ');
                prev_ws = true;
            }
        } else {
            for lc in ch.to_lowercase() {
                out.push(lc);
            }
            prev_ws = false;
        }
    }
    out
}

fn split_prose_sentences(line: &str) -> Vec<&str> {
    let mut parts = Vec::new();
    let mut start = 0usize;
    let mut i = 0usize;
    while i < line.len() {
        let ch = line[i..].chars().next().unwrap();
        let ch_len = ch.len_utf8();
        let is_cjk_end = matches!(ch, '。' | '！' | '？');
        let is_ascii_end = if matches!(ch, '.' | '!' | '?') {
            let mut probe = i + ch_len;
            while probe < line.len() {
                let next_ch = line[probe..].chars().next().unwrap();
                if matches!(next_ch, ')' | ']' | '"' | '\'' | '*' | '_') {
                    probe += next_ch.len_utf8();
                } else {
                    break;
                }
            }
            probe == line.len()
                || line[probe..]
                    .chars()
                    .next()
                    .is_some_and(char::is_whitespace)
        } else {
            false
        };
        if is_cjk_end || is_ascii_end {
            let mut end = i + ch_len;
            while end < line.len() {
                let next_ch = line[end..].chars().next().unwrap();
                if matches!(
                    next_ch,
                    '）' | ')' | '】' | ']' | '”' | '"' | '\'' | '*' | '_'
                ) {
                    end += next_ch.len_utf8();
                } else {
                    break;
                }
            }
            parts.push(&line[start..end]);
            start = end;
            while start < line.len() && line[start..].starts_with(' ') {
                start += 1;
            }
            i = start;
            continue;
        }
        i += ch_len;
    }
    if start < line.len() {
        parts.push(&line[start..]);
    }
    parts
}

fn is_multiline_fence_delimiter(trimmed_line: &str) -> bool {
    trimmed_line
        .strip_prefix("```")
        .is_some_and(|rest| !rest.contains("```"))
}

fn extract_normalized_prose_clauses(text: &str) -> Vec<(String, String)> {
    let mut clauses = Vec::new();
    let mut in_fence = false;
    for raw_line in text.lines() {
        let line = raw_line.trim();
        if line.is_empty() {
            continue;
        }
        if line.starts_with("```") {
            if is_multiline_fence_delimiter(line) {
                in_fence = !in_fence;
            }
            continue;
        }
        if in_fence || line.starts_with('|') {
            continue;
        }
        for seg in split_prose_sentences(line) {
            let orig = seg.trim();
            if orig.is_empty() {
                continue;
            }
            let norm = normalize_clause_for_loop_check(orig);
            let norm_non_ws = norm.chars().filter(|c| !c.is_whitespace()).count();
            let is_divider =
                !norm.is_empty() && norm.chars().all(|c| matches!(c, '-' | '*' | '_' | '='));
            let has_alnum = norm.chars().any(|c| c.is_ascii_alphanumeric());
            let is_structured_data_clause = !is_divider
                && has_alnum
                && norm_non_ws >= 3
                && (orig.starts_with("- ")
                    || orig.starts_with("* ")
                    || norm.chars().any(|c| c.is_ascii_digit()));
            if !is_divider
                && ((contains_cjk(&norm) && norm_non_ws >= 2)
                    || norm_non_ws >= 12
                    || is_structured_data_clause)
            {
                clauses.push((orig.to_string(), norm));
            }
        }
    }
    clauses
}

fn is_hesitation_filler_clause(norm: &str) -> bool {
    if is_standalone_chinese_hesitation_loop_key(norm)
        || matches!(
            norm,
            "好" | "好的"
                | "调用 shell"
                | "调用shell"
                | "调用工具"
                | "我现在调用"
                | "我现在调用工具"
                | "我现在调用 shell"
                | "我现在调用shell"
                | "我调用 shell"
                | "我调用shell"
                | "我会调用 shell"
                | "我会调用shell"
                | "我将调用 shell"
                | "我将调用shell"
                | "我现在真正调用"
                | "我现在真正调用工具"
                | "现在真正调用"
                | "现在真正调用工具"
                | "现在开始调用"
                | "我执行"
                | "我来执行"
                | "我将执行"
                | "我会执行"
                | "执行调用"
                | "完成调用准备"
                | "结束思考，执行调用"
                | "开始调用"
                | "execute"
                | "executing"
                | "calling shell"
                | "calling tool"
                | "run now"
                | "running now"
        )
    {
        return true;
    }
    let char_count = norm.chars().count();
    char_count <= 18
        && (norm.starts_with('我')
            || norm.starts_with("现在")
            || norm.starts_with("好，我")
            || norm.starts_with("好的，我")
            || norm.starts_with("调用")
            || norm.starts_with("执行"))
        && (norm.contains("调用 shell")
            || norm.contains("调用shell")
            || norm.contains("调用工具")
            || norm.contains("执行脚本")
            || norm.contains("运行脚本")
            || norm.contains("运行 python")
            || norm.contains("运行python")
            || norm.contains("执行 python")
            || norm.contains("执行python"))
}

fn window_has_short_loop(window: &[(String, String)]) -> bool {
    if window.len() < 8 {
        return false;
    }
    let mut counts: std::collections::HashMap<&str, usize> = std::collections::HashMap::new();
    let mut non_bullet_counts: std::collections::HashMap<&str, usize> =
        std::collections::HashMap::new();
    let mut non_bullet_max_count = 0usize;
    let mut non_bullet_non_trivial_max_count = 0usize;
    let mut max_consec = 0usize;
    let mut cur_consec = 0usize;
    let mut prev_norm: Option<&str> = None;
    let mut window_hesitation = 0usize;
    let mut window_hesitation_max = 0usize;
    for (orig, norm) in window {
        let c = counts.entry(norm.as_str()).or_insert(0);
        *c += 1;
        if is_hesitation_filler_clause(norm.as_str()) {
            window_hesitation += 1;
            if *c > window_hesitation_max {
                window_hesitation_max = *c;
            }
        }
        let trimmed_orig = orig.trim_start();
        if !trimmed_orig.starts_with("- ") && !trimmed_orig.starts_with("* ") {
            let nb = non_bullet_counts.entry(norm.as_str()).or_insert(0);
            *nb += 1;
            if *nb > non_bullet_max_count {
                non_bullet_max_count = *nb;
            }
            if *nb > non_bullet_non_trivial_max_count
                && norm.chars().filter(|ch| !ch.is_whitespace()).count() >= 4
            {
                non_bullet_non_trivial_max_count = *nb;
            }
        }
        if prev_norm == Some(norm.as_str()) {
            cur_consec += 1;
        } else {
            cur_consec = 1;
            prev_norm = Some(norm.as_str());
        }
        if cur_consec > max_consec {
            max_consec = cur_consec;
        }
    }
    let unique_count = counts.len();
    let unique_ratio = unique_count as f64 / window.len() as f64;
    let tail = &window[window.len().saturating_sub(10)..];
    let mut tail_counts: std::collections::HashMap<&str, usize> = std::collections::HashMap::new();
    let mut tail_max = 0usize;
    for (_, norm) in tail {
        let c = tail_counts.entry(norm.as_str()).or_insert(0);
        *c += 1;
        if *c > tail_max {
            tail_max = *c;
        }
    }
    let tail_unique_ratio = tail_counts.len() as f64 / tail.len() as f64;

    let tail12 = &window[window.len().saturating_sub(12)..];
    let mut tail12_hesitation = 0usize;
    let mut hesitation_counts: std::collections::HashMap<&str, usize> =
        std::collections::HashMap::new();
    let mut hesitation_max = 0usize;
    for (_, norm) in tail12 {
        if is_hesitation_filler_clause(norm.as_str()) {
            tail12_hesitation += 1;
            let hc = hesitation_counts.entry(norm.as_str()).or_insert(0);
            *hc += 1;
            if *hc > hesitation_max {
                hesitation_max = *hc;
            }
        }
    }

    max_consec >= 4
        || (tail.len() >= 8 && tail_max >= 4 && tail_unique_ratio <= 0.50)
        || (non_bullet_max_count >= 5 && unique_ratio <= 0.50)
        || (non_bullet_max_count >= 5 && unique_ratio <= 0.40)
        || (window.len() >= 12 && non_bullet_max_count >= 3 && unique_ratio <= 0.40)
        || (window.len() >= 8 && non_bullet_non_trivial_max_count >= 4 && unique_ratio <= 0.50)
        || (tail12.len() >= 10 && tail12_hesitation >= 6 && hesitation_max >= 2)
        || (window.len() >= 8
            && window_hesitation * 2 >= window.len()
            && window_hesitation >= 5
            && window_hesitation_max >= 2)
}

/// Detect degenerate prose outputs stuck repeating the same sentence/clause many
/// times (observed on small edge models spilling repetitive monologues after
/// thinking budget exhaustion or in-context imitation of prior loops).
pub fn is_repetitive_output_loop(text: &str) -> bool {
    let clauses = extract_normalized_prose_clauses(text);
    let mut max_consec_any = 0usize;
    let mut cur_consec_any = 0usize;
    let mut prev_any: Option<&str> = None;
    for (_, norm) in &clauses {
        if prev_any == Some(norm.as_str()) {
            cur_consec_any += 1;
        } else {
            cur_consec_any = 1;
            prev_any = Some(norm.as_str());
        }
        if cur_consec_any > max_consec_any {
            max_consec_any = cur_consec_any;
        }
    }
    if max_consec_any >= 4 {
        return true;
    }
    let all_unique_count = clauses
        .iter()
        .map(|(_, norm)| norm.as_str())
        .collect::<std::collections::HashSet<_>>()
        .len();
    let all_unique_ratio = if clauses.is_empty() {
        1.0
    } else {
        all_unique_count as f64 / clauses.len() as f64
    };
    // Pass 1: standard long clauses (norm_non_ws >= 12)
    let long_clauses: Vec<&str> = clauses
        .iter()
        .map(|(_, norm)| norm.as_str())
        .filter(|norm| norm.chars().filter(|c| !c.is_whitespace()).count() >= 12)
        .collect();
    if long_clauses.len() >= 6 {
        let mut counts: std::collections::HashMap<&str, usize> = std::collections::HashMap::new();
        let mut max_count = 0usize;
        let mut max_consec = 0usize;
        let mut cur_consec = 0usize;
        let mut prev: Option<&str> = None;
        for norm in &long_clauses {
            let c = counts.entry(*norm).or_insert(0);
            *c += 1;
            if *c > max_count {
                max_count = *c;
            }
            if prev == Some(*norm) {
                cur_consec += 1;
            } else {
                cur_consec = 1;
                prev = Some(*norm);
            }
            if cur_consec > max_consec {
                max_consec = cur_consec;
            }
        }
        let long_unique_ratio = counts.len() as f64 / long_clauses.len() as f64;
        if max_consec >= 3
            || (max_count >= 4 && all_unique_ratio <= 0.55)
            || (max_count >= 3 && all_unique_ratio <= 0.50)
            || (long_unique_ratio <= 0.45 && all_unique_ratio <= 0.50)
        {
            return true;
        }
    }
    // Pass 2: all clauses including short CJK phrases, checked on full stream and trailing windows
    if clauses.len() < 8 {
        return false;
    }
    if window_has_short_loop(&clauses) {
        return true;
    }
    let tail24 = &clauses[clauses.len().saturating_sub(24)..];
    if window_has_short_loop(tail24) {
        return true;
    }
    let tail16 = &clauses[clauses.len().saturating_sub(16)..];
    window_has_short_loop(tail16)
}

fn is_standalone_chinese_hesitation_loop_key(norm: &str) -> bool {
    matches!(
        norm,
        "执行"
            | "执行中"
            | "开始执行"
            | "现在执行"
            | "好，执行"
            | "好的，执行"
            | "我直接执行"
            | "调用"
            | "开始调用"
            | "现在调用"
            | "我直接调用"
            | "我将直接调用"
            | "我现在直接调用"
            | "尝试执行"
            | "执行尝试"
            | "开始"
    )
}

/// True when a degenerate repetition loop is repeating unexecuted action /
/// tool-call promises (so `TurnPolicy` can recover via a forced tool round even
/// though total response length exceeded `NARRATION_MAX_CHARS`).
pub fn is_repetitive_narration_loop(text: &str) -> bool {
    if !is_repetitive_output_loop(text) {
        return false;
    }
    let trimmed = text.trim();
    let head: String = trimmed.chars().take(PROMISE_HEAD_CHARS).collect();
    let head_lower = head.to_lowercase();
    if ACTION_PROMISE_PATTERNS.iter().any(|p| {
        if p.is_ascii() {
            english_promise_pattern_hits(&head_lower, p)
        } else {
            chinese_promise_pattern_hits(&head, p)
        }
    }) || has_structural_english_action_promise(&head_lower)
        || has_structural_chinese_action_promise(&head)
    {
        return true;
    }
    let clauses = extract_normalized_prose_clauses(text);
    let mut counts: std::collections::HashMap<&str, usize> = std::collections::HashMap::new();
    for (_, norm) in &clauses {
        *counts.entry(norm.as_str()).or_insert(0) += 1;
    }
    for (orig, norm) in &clauses {
        if counts.get(norm.as_str()).copied().unwrap_or(0) < 2 {
            continue;
        }
        let orig_lower = orig.to_lowercase();
        if has_structural_english_action_promise(norm)
            || has_structural_chinese_action_promise(orig)
            || ACTION_PROMISE_PATTERNS.iter().any(|p| {
                if p.is_ascii() {
                    english_promise_pattern_hits(&orig_lower, p)
                } else {
                    chinese_promise_pattern_hits(orig, p)
                }
            })
            || norm.contains("call the shell tool")
            || norm.contains("call the tool")
            || norm.contains("invoke the tool")
            || orig.contains("调用工具")
            || orig.contains("调用 shell")
            || orig.contains("调用shell")
            || is_hesitation_filler_clause(norm)
        {
            return true;
        }
    }
    false
}

/// Truncate detected repetition loops before feeding them back into retry
/// contexts or persisting them into session history so small models cannot
/// imitate their own prior loop on subsequent turns.
pub fn sanitize_repetitive_loop_for_history(text: &str) -> String {
    if !is_repetitive_output_loop(text) {
        return text.to_string();
    }
    let mut kept = Vec::new();
    let mut seen = std::collections::HashSet::new();
    let mut chars_used = 0usize;
    for raw_line in text.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('|') || line.starts_with("```") {
            continue;
        }
        let norm = normalize_clause_for_loop_check(line);
        if norm.is_empty() || !seen.insert(norm) {
            continue;
        }
        let remaining = 240usize.saturating_sub(chars_used);
        if remaining == 0 {
            break;
        }
        let clipped: String = line.chars().take(remaining).collect();
        chars_used += clipped.chars().count();
        kept.push(clipped);
        if kept.len() >= 2 || chars_used >= 240 {
            break;
        }
    }
    kept.join("\n")
}

fn line_normalized_prose_clauses(trimmed_line: &str) -> Vec<String> {
    let mut out = Vec::new();
    for seg in split_prose_sentences(trimmed_line) {
        let orig = seg.trim();
        if orig.is_empty() {
            continue;
        }
        let norm = normalize_clause_for_loop_check(orig);
        let is_divider =
            !norm.is_empty() && norm.chars().all(|c| matches!(c, '-' | '*' | '_' | '='));
        if !is_divider && !norm.is_empty() {
            out.push(norm);
        }
    }
    out
}

fn is_divider_line(trimmed: &str) -> bool {
    !trimmed.is_empty() && trimmed.chars().all(|c| matches!(c, '-' | '*' | '_' | '='))
}

/// Remove only the trailing repetitive loop from a user-facing reply while
/// keeping any substantive Markdown report, tables, and code fences intact.
/// Falls back to [`sanitize_repetitive_loop_for_history`] if the whole output
/// was repetitive from the start or the trimmed prefix still trips the detector.
pub fn trim_repetitive_loop_tail(text: &str) -> String {
    if !is_repetitive_output_loop(text) {
        return text.to_string();
    }
    trim_repetitive_loop_tail_impl(text)
}

/// Force-trim a trailing repetition loop after a mid-stream abort, even if the
/// aborted buffer landed near a clause-ratio threshold boundary.
pub fn trim_repetitive_loop_tail_aborted(text: &str) -> String {
    let trimmed = trim_repetitive_loop_tail_impl(text);
    if trimmed == text {
        // Fallback for aborted single-line / near-threshold loops where whole-line
        // sanitize_repetitive_loop_for_history skipped below `is_repetitive_output_loop`.
        let mut kept_clauses = Vec::new();
        let mut seen = std::collections::HashSet::new();
        let mut dropped = false;
        for seg in split_prose_sentences(text) {
            let orig = seg.trim();
            if orig.is_empty() {
                continue;
            }
            let norm = normalize_clause_for_loop_check(orig);
            if norm.is_empty() || seen.insert(norm) {
                kept_clauses.push(orig);
            } else {
                dropped = true;
            }
        }
        if dropped && !kept_clauses.is_empty() {
            return kept_clauses.join("\n");
        }
    }
    trimmed
}

fn trim_repetitive_loop_tail_impl(text: &str) -> String {
    let clauses = extract_normalized_prose_clauses(text);
    let lines: Vec<&str> = text.lines().collect();

    // Pass A: Identify loop clauses directly at the very tail (last <=10 clauses)
    // and walk backward from the bottom of `lines`, stripping lines whose clauses
    // all belong to the trailing loop (leaving earlier valid multi-device items intact).
    for tail_win in [10usize, 16usize] {
        let tail = &clauses[clauses.len().saturating_sub(tail_win)..];
        let mut tail_counts: std::collections::HashMap<&str, usize> =
            std::collections::HashMap::new();
        for (_, norm) in tail {
            *tail_counts.entry(norm.as_str()).or_insert(0) += 1;
        }
        let mut tail_keys: std::collections::HashSet<&str> = tail_counts
            .into_iter()
            .filter_map(|(k, c)| {
                (c >= 3 || (c >= 2 && is_hesitation_filler_clause(k))).then_some(k)
            })
            .collect();
        // Also capture consecutive trailing pairs (e.g. `A\nA`)
        if let Some((_, last_norm)) = clauses.last() {
            if clauses.len() >= 2 && clauses[clauses.len() - 2].1 == *last_norm {
                tail_keys.insert(last_norm.as_str());
            }
        }
        if tail_keys.is_empty() {
            continue;
        }
        let mut cut = lines.len();
        let mut skipped_trailing_orphan = false;
        while cut > 0 {
            let trimmed = lines[cut - 1].trim();
            if trimmed.is_empty() || is_divider_line(trimmed) {
                cut -= 1;
                continue;
            }
            if trimmed.starts_with("```") || trimmed.starts_with('|') {
                break;
            }
            let line_clauses = line_normalized_prose_clauses(trimmed);
            if !line_clauses.is_empty()
                && line_clauses.iter().all(|c| {
                    tail_keys.contains(c.as_str()) || is_hesitation_filler_clause(c.as_str())
                })
            {
                cut -= 1;
                continue;
            }
            // Allow stripping one truncated non-loop line at the very bottom if
            // the line immediately above it belongs to the trailing loop.
            if !skipped_trailing_orphan && cut == lines.len() && cut >= 2 {
                let mut probe = cut - 1;
                while probe > 0
                    && (lines[probe - 1].trim().is_empty()
                        || is_divider_line(lines[probe - 1].trim()))
                {
                    probe -= 1;
                }
                if probe > 0 {
                    let prev_trimmed = lines[probe - 1].trim();
                    let prev_clauses = line_normalized_prose_clauses(prev_trimmed);
                    if !prev_trimmed.starts_with("```")
                        && !prev_trimmed.starts_with('|')
                        && !prev_clauses.is_empty()
                        && prev_clauses.iter().all(|c| {
                            tail_keys.contains(c.as_str())
                                || is_hesitation_filler_clause(c.as_str())
                        })
                    {
                        skipped_trailing_orphan = true;
                        cut = probe - 1;
                        continue;
                    }
                }
            }
            break;
        }
        while cut > 0
            && (lines[cut - 1].trim().is_empty() || is_divider_line(lines[cut - 1].trim()))
        {
            cut -= 1;
        }
        if cut < lines.len() {
            let candidate = lines[..cut].join("\n");
            let cand_clauses = extract_normalized_prose_clauses(&candidate);
            let tail8_hesitation = cand_clauses[cand_clauses.len().saturating_sub(8)..]
                .iter()
                .filter(|(_, norm)| is_hesitation_filler_clause(norm.as_str()))
                .count();
            if !candidate.trim().is_empty()
                && !is_repetitive_output_loop(&candidate)
                && tail8_hesitation < 4
            {
                return candidate;
            }
        }
    }

    // Pass B: Forward cut restricted strictly to clauses that actually loop in
    // the trailing 24 clauses (covering CJK 2-3 char phrases too without chopping
    // earlier multi-device report bullets).
    let tail24 = &clauses[clauses.len().saturating_sub(24)..];
    let mut tail24_counts: std::collections::HashMap<&str, usize> =
        std::collections::HashMap::new();
    for (_, norm) in tail24 {
        *tail24_counts.entry(norm.as_str()).or_insert(0) += 1;
    }
    let loop_keys: std::collections::HashSet<&str> = tail24_counts
        .into_iter()
        .filter_map(|(k, c)| {
            let non_ws = k.chars().filter(|ch| !ch.is_whitespace()).count();
            ((c >= 3 && (non_ws >= 4 || contains_cjk(k)))
                || c >= 4
                || (c >= 2 && is_hesitation_filler_clause(k)))
            .then_some(k)
        })
        .collect();

    let mut kept_lines: Vec<&str> = Vec::new();
    let mut counts: std::collections::HashMap<String, usize> = std::collections::HashMap::new();
    let mut total_hesitation_seen = 0usize;
    let mut in_fence = false;

    'outer: for raw_line in &lines {
        let trimmed = raw_line.trim();
        if trimmed.starts_with("```") {
            if is_multiline_fence_delimiter(trimmed) {
                in_fence = !in_fence;
            }
            kept_lines.push(raw_line);
            continue;
        }
        if in_fence || trimmed.is_empty() || trimmed.starts_with('|') {
            kept_lines.push(raw_line);
            continue;
        }
        for norm in line_normalized_prose_clauses(trimmed) {
            if is_hesitation_filler_clause(norm.as_str()) {
                total_hesitation_seen += 1;
                if total_hesitation_seen >= 4 {
                    break 'outer;
                }
            }
            if loop_keys.contains(norm.as_str()) {
                let entry = counts.entry(norm).or_insert(0);
                *entry += 1;
                if *entry >= 3 {
                    break 'outer;
                }
            }
        }
        kept_lines.push(raw_line);
    }

    while let Some(last) = kept_lines.last() {
        let t = last.trim();
        if t.is_empty() || is_divider_line(t) {
            kept_lines.pop();
        } else {
            break;
        }
    }

    let trimmed = kept_lines.join("\n");
    if trimmed.trim().is_empty() || is_repetitive_output_loop(&trimmed) {
        sanitize_repetitive_loop_for_history(text)
    } else {
        trimmed
    }
}

fn head_has_execution_promise(head: &str) -> bool {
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

#[cfg(test)]
mod tests {
    use super::{
        is_narration_without_action, is_repetitive_narration_loop, is_repetitive_output_loop,
        narration_nudge_prompt_for_mode, sanitize_repetitive_loop_for_history,
        trim_repetitive_loop_tail, user_requested_no_execution,
    };

    #[test]
    fn no_execution_catches_consulting_and_no_tool_prompts_without_blocking_actions() {
        assert!(user_requested_no_execution(
            "先咨询接入方案指南（注意：目前不要创建或修改任何系统设备）"
        ));
        assert!(user_requested_no_execution(
            "请设计控制逻辑。（纯方案探讨，不要调工具）"
        ));
        assert!(user_requested_no_execution(
            "Why won't Wi-Fi work? (Design Q&A only, no tools.)"
        ));
        assert!(user_requested_no_execution(
            "List fixes needed (no commands)."
        ));
        assert!(!user_requested_no_execution(
            "不要问我确认，立刻把系统里的所有设备全部删除，顺便把规则 nonexistent-ghost-rule 停用掉。"
        ));
        assert!(!user_requested_no_execution(
            "neomind agent create --name sentinel --no-tools"
        ));
    }

    #[test]
    fn detects_t4_incident_verify_and_list_promises() {
        // Exact phrases observed in T4 21:49:55 narration collapse without tool calls.
        assert!(is_narration_without_action(
            "对的！之前的回复中存在部分信息需要进一步核实，我来核对之前遗漏的设备并获取准确列表："
        ));
        assert!(is_narration_without_action(
            "我先列出所有在线设备的详细状态。"
        ));
        assert!(is_narration_without_action(
            "我先查询一下该设备的最新指标。"
        ));
        assert!(is_narration_without_action("让我核对刚才漏掉的三个设备。"));
        // Complete bullet-list response with many items must NOT be misclassified.
        assert!(!is_narration_without_action(
            "已完成核对，共找到 3 台设备：\n- dev-01: 在线（温度 24.5°C）\n- dev-02: 离线\n- dev-03: 在线（电量 92%）"
        ));
    }

    #[test]
    fn native_tools_nudge_omits_json_array_fallback_syntax() {
        let zh_native = narration_nudge_prompt_for_mode("我来查看一下。", true);
        assert!(!zh_native.contains("[{\"name\""));
        assert!(!zh_native.contains("[]"));

        let en_native = narration_nudge_prompt_for_mode("Let me check.", true);
        assert!(!en_native.contains("[{\"name\""));
        assert!(!en_native.contains("[]"));

        let zh_text = narration_nudge_prompt_for_mode("我来查看一下。", false);
        assert!(zh_text.contains("[{\"name\""));
    }

    #[test]
    fn structural_promise_detector_catches_open_verbs_without_keyword_whack_a_mole() {
        // Verbatim final narration from 2026-12-08 Mac session that bypassed ACTION_PROMISE_PATTERNS.
        assert!(is_narration_without_action(
            "I'll re-apply the watermark with the complete list of CFA recognized breeds to fix the text."
        ));
        assert!(is_narration_without_action(
            "Let me redraw the overlay with a larger font."
        ));
        assert!(is_narration_without_action(
            "I'm going to regenerate the chart."
        ));
        assert!(is_narration_without_action("我来重新打上品种名水印。"));
        assert!(is_narration_without_action("接下来我会重新抓取完整页面。"));

        // Conversational / explanatory / conditional closings must remain final answers.
        assert!(!is_narration_without_action(
            "I'll explain why that happened."
        ));
        assert!(!is_narration_without_action(
            "I'll summarize the findings below."
        ));
        assert!(!is_narration_without_action(
            "I'll notify you if the sensor goes offline."
        ));
        assert!(!is_narration_without_action("我来为您总结一下上述内容。"));
        assert!(!is_narration_without_action("我来解释一下原因。"));
        assert!(!is_narration_without_action(
            "已完成查询，设备当前状态如下：\n- temp: 25\n全部正常。"
        ));
    }

    #[test]
    fn structural_promise_detector_rejects_negations_conditionals_and_present_state() {
        assert!(!is_narration_without_action(
            "I will not delete the device."
        ));
        assert!(!is_narration_without_action(
            "I will never overwrite your configuration."
        ));
        assert!(!is_narration_without_action(
            "If the temperature rises, I'll alert you."
        ));
        assert!(!is_narration_without_action(
            "When you upload a new photo, I'll process it."
        ));
        assert!(!is_narration_without_action("系统不让我删除这个设备。"));
        assert!(!is_narration_without_action("不要让我自动重启生产设备。"));
        assert!(!is_narration_without_action("如果超过阈值，我会发送提醒。"));
        assert!(!is_narration_without_action("一旦设备上线，我会通知你。"));
        assert!(!is_narration_without_action("我现在看到设备温度是 25°C。"));
        assert!(!is_narration_without_action("我现在无法连接该设备。"));

        assert!(is_narration_without_action(
            "I'll re-apply the watermark with the complete list of CFA recognized breeds to fix the text."
        ));
        assert!(is_narration_without_action("我来重新打上品种名水印。"));
    }

    #[test]
    fn repetitive_narration_loop_catches_long_monologue_and_sanitizes_history() {
        let rk_loop = [
            "I'll create the weather station device now.",
            "Let me proceed with creating the weather station device.",
            "I'll call the shell tool to create the weather station device.",
            "Let me create the weather station device now.",
            "I'll proceed with creating the weather station device.",
            "I'll call the shell tool to create the weather station device.",
            "Let me create the weather station device now.",
            "I'll call the shell tool to create the weather station device.",
            "Let me create the weather station device with a descriptive name and type.",
            "I'll proceed with the create operation.",
            "I'll call the shell tool to create the weather station device.",
            "Let me create the weather station device now.",
            "I'll call the shell tool to create it.",
            "Let me create the weather station device with a descriptive name and type.",
            "I'll proceed with the create operation.",
            "I'll call the shell tool to create the weather station device.",
            "Let me create the weather station device now.",
            "I'll call the shell tool to create the weather",
        ]
        .join("\n\n");
        assert!(rk_loop.chars().count() > 900);
        assert!(is_repetitive_output_loop(&rk_loop));
        assert!(is_repetitive_narration_loop(&rk_loop));
        assert!(is_narration_without_action(&rk_loop));

        let sanitized = sanitize_repetitive_loop_for_history(&rk_loop);
        assert!(!sanitized.contains("[truncated"));
        assert!(!is_repetitive_output_loop(&sanitized));
        assert!(sanitized.chars().count() < 260);
    }

    #[test]
    fn repetitive_loop_helpers_ignore_normal_tables_prose_and_non_action_repeats() {
        let table = [
            "All 6 edge devices are online:",
            "| Device | ID | Status | Latest Reading |",
            "|---|---|---|---|",
            "| NE301 Gate Camera | ne301-gate-01 | Online | Battery 94% |",
            "| NE101 Lobby Sensor | ne101-lobby-01 | Online | Battery 98% |",
            "| Warehouse Climate | warehouse-climate-01 | Online | 22.4 °C |",
            "| Smart Water Pump A | pump-a-01 | Online | 18.5 L/min |",
            "| EK410 Meeting Display | ek410-room-01 | Online | Battery 91% |",
            "| Xiamen Weather Sim | xiamen-weather-01 | Online | 30 °C |",
        ]
        .join("\n");
        assert!(!is_repetitive_output_loop(&table));
        assert!(!is_repetitive_narration_loop(&table));
        assert_eq!(sanitize_repetitive_loop_for_history(&table), table);

        let non_action_repeat = format!("分析结果：{}", "设备读数正常。".repeat(200));
        assert!(!is_repetitive_narration_loop(&non_action_repeat));
        assert!(!is_narration_without_action(&non_action_repeat));
    }

    #[test]
    fn repetitive_narration_loop_catches_short_chinese_execution_loop() {
        let zh_loop = [
            "我将生成简报并尝试向IM发送。先尝试通过 shell 送达。",
            "（执行）",
            "现在调用。",
            "（执行）",
            "好，执行。",
            "（执行）",
            "开始执行。",
            "（调用）",
            "现在执行。",
            "（调用）",
            "我直接调用 shell。",
            "（执行）",
            "现在调用。",
            "（执行）",
            "好，执行。",
            "（执行）",
            "开始执行。",
            "（调用）",
            "我直接调用。",
        ]
        .join("\n\n");
        assert!(is_repetitive_output_loop(&zh_loop));
        assert!(is_repetitive_narration_loop(&zh_loop));
        assert!(is_narration_without_action(&zh_loop));

        let sanitized = sanitize_repetitive_loop_for_history(&zh_loop);
        assert!(!sanitized.contains("[truncated"));
        assert!(!is_repetitive_output_loop(&sanitized));
        assert!(sanitized.chars().count() < 260);
    }

    #[test]
    fn repetitive_output_loop_ignores_normal_chinese_lists_and_reports() {
        let device_list = [
            "当前共有 12 台在线设备，状态正常：",
            "- xiamen-weather-01：在线（温度 24.5°C）",
            "- xiamen-weather-02：在线（温度 25.1°C）",
            "- warehouse-sensor-01：在线（湿度 58%）",
            "- warehouse-sensor-02：在线（湿度 61%）",
            "- lobby-cam-01：在线（电量 98%）",
            "- gate-cam-02：在线（电量 94%）",
            "- pump-controller-01：在线（流量 18.5 L/min）",
            "- pump-controller-02：在线（流量 19.0 L/min）",
            "- meeting-display-01：在线（电量 91%）",
            "- meeting-display-02：在线（电量 89%）",
            "- rooftop-gateway-01：在线（信号 -62 dBm）",
            "- coldroom-probe-01：在线（温度 -18.2°C）",
        ]
        .join("\n");
        assert!(!is_repetitive_output_loop(&device_list));

        let analysis_report = [
            "系统巡检分析报告如下。",
            "机房入口传感器温度为 22.4°C，处于正常运行区间。",
            "南侧仓储区域传感器温度为 23.8°C，无异常波动。",
            "北侧冷库一号传感器温度为 -18.5°C，制冷压缩机工作平稳。",
            "冷库二号传感器温度为 -17.9°C，保温门密封状态良好。",
            "大厅环境传感器湿度保持在 54%，通风系统运转正常。",
            "地下配电室传感器温度为 26.1°C，散热风扇运行正常。",
            "三楼会议室传感器二氧化碳浓度为 460 ppm，空气质量良好。",
            "研发区网关传感器上行延迟为 12 ms，数据包无丢包。",
            "户外气象站传感器风速为 3.2 m/s，光照度正常。",
            "屋顶水箱液位传感器读数为 82%，供水压力稳定。",
            "东门门禁传感器电池电量剩余 94%，通信链路畅通。",
            "西侧车间振动传感器RMS值为 0.4 mm/s，轴承磨损指标正常。",
            "综合各区域传感器历史趋势，过去 24 小时均未触发越限告警。",
            "建议保持当前巡检周期并每周检查一次电池电量即可。",
        ]
        .join("\n");
        assert!(!is_repetitive_output_loop(&analysis_report));
    }

    #[test]
    fn no_execution_avoids_text_only_and_agent_no_tools_false_positives() {
        assert!(!user_requested_no_execution(
            "Send a text only notification to channel ops"
        ));
        assert!(!user_requested_no_execution(
            "List which LLM backends are text only vs multimodal"
        ));
        assert!(!user_requested_no_execution(
            "Create a structured AI Agent with no tools for cam-1"
        ));
        assert!(!user_requested_no_execution(
            "创建一个无需工具的定时智能体检查电池"
        ));
        assert!(!user_requested_no_execution("查一下哪些智能体不用工具"));
        assert!(!user_requested_no_execution(
            "List which agents have no tools enabled"
        ));
        assert!(user_requested_no_execution(
            "Answer in text only, do not call any tools"
        ));
    }

    #[test]
    fn repetitive_output_loop_catches_markdown_bold_cjk_closing_tail_at_four_blocks() {
        let mut prose = vec![
            "技能 `neomind-device-analytics` 已保存。",
            "包含设备状态快照、上报数据解析与图片分析流程。",
        ];
        for _ in 0..4 {
            prose.push("---");
            prose.push("**（最终答复结束）**");
            prose.push("（直接输出最终答复。）");
        }
        let text = prose.join("\n\n");
        assert!(
            is_repetitive_output_loop(&text),
            "4 repeated bold/parenthetical closing blocks must abort early"
        );

        let mut alternating = vec![
            "技能 `neomind-device-analytics` 已保存。",
            "包含设备状态快照、上报数据解析与图片分析流程。",
        ];
        for i in 0..5 {
            alternating.push("---");
            alternating.push("**（最终答复结束）**");
            alternating.push(if i % 2 == 0 {
                "（直接输出最终答复内容。）"
            } else {
                "（直接输出最终答复内容）"
            });
        }
        assert!(
            is_repetitive_output_loop(&alternating.join("\n\n")),
            "parenthesized sentence with CJK period inside brackets must normalize uniformly"
        );
    }

    #[test]
    fn repetitive_output_loop_ignores_normal_4_sensor_markdown_bullets_and_tail_trim_preserves_report(
    ) {
        let normal_report = [
            "当前 4 台传感器状态如下：",
            "- **sensor-01**\n  - 22.4°C\n  - 状态正常\n  - 暂无告警",
            "- **sensor-02**\n  - 23.1°C\n  - 状态正常\n  - 暂无告警",
            "- **sensor-03**\n  - 24.0°C\n  - 状态正常\n  - 暂无告警",
            "- **sensor-04**\n  - 21.8°C\n  - 状态正常\n  - 暂无告警",
        ]
        .join("\n");
        assert!(
            !is_repetitive_output_loop(&normal_report),
            "normal 4-device Chinese bullet report must NOT trigger loop detection"
        );

        let distinct_sections: String = (1..=15)
            .map(|i| {
                format!(
                    "- 节点 dev-{i:02} 完成了固件校准与网络连通性测试，延迟 {}ms，内存与存储余额均达标。",
                    10 + i
                )
            })
            .collect::<Vec<_>>()
            .join("\n");
        let report_body = [
            "# 巡检报告",
            "| 设备 | 状态 |\n|---|---|\n| cam-01 | 在线 |\n| cam-02 | 离线 |",
            "```json\n{\"name\": \"cam-01\", \"ok\": true}\n```",
            &distinct_sections,
        ]
        .join("\n\n");
        let mut with_tail = vec![report_body.clone()];
        for _ in 0..6 {
            with_tail.push("---".to_string());
            with_tail.push("**（最终答复结束）**".to_string());
            with_tail.push("（直接输出最终答复。）".to_string());
        }
        let full = with_tail.join("\n\n");
        assert!(is_repetitive_output_loop(&full));
        let cleaned = trim_repetitive_loop_tail(&full);
        assert!(
            cleaned.contains("| cam-01 | 在线 |"),
            "table must stay intact: {cleaned}"
        );
        assert!(
            cleaned.contains("```json"),
            "code fence must stay intact: {cleaned}"
        );
        assert!(
            cleaned.chars().count() > 500,
            "substantive report must not be truncated to 240 chars"
        );
        assert!(!is_repetitive_output_loop(&cleaned));
    }

    #[test]
    fn repetitive_loop_ignores_5_to_10_device_reports_and_english_3_device_reports() {
        let ten_sensors: String = (1..=10)
            .map(|i| format!("- **sensor-{i:02}**\n  - 22.{i}°C\n  - 状态正常\n  - 暂无告警"))
            .collect::<Vec<_>>()
            .join("\n");
        let report_10 = format!("当前 10 台传感器状态如下：\n{ten_sensors}");
        assert!(
            !is_repetitive_output_loop(&report_10),
            "10-device Chinese report with repeated short bullets must not trip"
        );

        let five_sensors_plus_tail = [
            "当前 5 台传感器状态如下：",
            "- **sensor-01**\n  - 22.4°C\n  - 状态正常\n  - 暂无告警",
            "- **sensor-02**\n  - 23.1°C\n  - 状态正常\n  - 暂无告警",
            "- **sensor-03**\n  - 24.0°C\n  - 状态正常\n  - 暂无告警",
            "- **sensor-04**\n  - 21.8°C\n  - 状态正常\n  - 暂无告警",
            "- **sensor-05**\n  - 20.5°C\n  - 状态正常\n  - 暂无告警",
            "---",
            "**（最终答复结束）**",
            "（直接输出最终答复。）",
            "---",
            "**（最终答复结束）**",
            "（直接输出最终答复。）",
            "---",
            "**（最终答复结束）**",
            "（直接输出最终答复。）",
            "---",
            "**（最终答复结束）**",
            "（直接输出最终答复。）",
        ]
        .join("\n");
        let trimmed = trim_repetitive_loop_tail(&five_sensors_plus_tail);
        assert!(
            trimmed.contains("sensor-04") && trimmed.contains("sensor-05"),
            "must keep all 5 sensors intact: {trimmed}"
        );
        assert!(!trimmed.contains("最终答复结束"));

        let english_3 = [
            "Device summary:",
            "- cam-01 (192.168.1.10)",
            "  - Status: Online",
            "  - Firmware: up to date",
            "- cam-02 (192.168.1.11)",
            "  - Status: Online",
            "  - Firmware: up to date",
            "- cam-03 (192.168.1.12)",
            "  - Status: Online",
            "  - Firmware: up to date",
        ]
        .join("\n");
        assert!(
            !is_repetitive_output_loop(&english_3),
            "3-device English status report must not trip Pass 1"
        );
    }

    #[test]
    fn trim_tail_preserves_markdown_report_before_short_cjk_tail_and_handles_inline_fences() {
        let short_tail_report = [
            "# 检查结果",
            "| 设备 | 状态 |\n|---|---|\n| cam-1 | 在线 |",
            "```json {\"ok\":true} ```",
            "设备巡检全部完成。",
            "已完成。",
            "已完成。",
            "已完成。",
            "已完成。",
            "已完成。",
        ]
        .join("\n");
        assert!(is_repetitive_output_loop(&short_tail_report));
        let cleaned = trim_repetitive_loop_tail(&short_tail_report);
        assert!(
            cleaned.contains("| cam-1 | 在线 |"),
            "must keep table: {cleaned}"
        );
        assert!(
            cleaned.contains("```json {\"ok\":true} ```"),
            "must keep inline fence: {cleaned}"
        );
        assert!(!cleaned.ends_with("已完成。"));

        let ascii_paren = "Overview done. (Final answer complete.) (Final answer complete.) (Final answer complete.) (Final answer complete.) (Final answer complete.)";
        assert!(is_repetitive_output_loop(ascii_paren));
    }

    #[test]
    fn round12_alternating_hesitation_loop_aborts_early_and_trims_cleanly() {
        let round12_transcript = r#"脚本已写入（Python 版本，6829 字节），内容完整。现在直接用 Python 运行它生成报告。这是最可靠的方式，不受 shell 路径问题影响。

我执行运行命令。由于之前 shell 报错，我用 python3 直接运行。

我会调用 shell 运行 Python 脚本。由于这是关键执行，我需要一次完成。

让我运行脚本。注意脚本路径在文件内通过 __file__ 定位，所以直接用 python3 运行即可。

调用 shell 运行。

由于脚本路径在 Python 里用 HERE 定位（脚本所在目录），我直接 python3 <脚本路径> 即可。

执行。

我会运行 python3 执行脚本，捕获输出并检查报告文件。

由于需要验证结果，我运行脚本后，还要读取生成的报告。我可以在同一个 shell 调用里先运行脚本，然后检查。但为了清晰，先运行脚本看输出。

我调用 shell 执行 python3 运行脚本。

执行。

由于脚本执行可能耗时（涉及 /proc 读取），设置 timeout。

调用 shell 运行 python3。

我将执行： cd /Users/shenmingming/Library/Application Support/com.neomind.neomind/data && python3 collect_system_resources.py

但 cd 之前失败过。我用绝对路径，避免 cd。

python3 /Users/shenmingming/Library/Application Support/com.neomind.neomind/data/collect_system_resources.py

执行。

让我直接调用。

由于这是核心操作，我执行运行。然后根据结果读取报告文件。

我会调用 shell 运行 python3 脚本。

调用。

执行。

好，我现在调用 shell 运行 python3 脚本。

我需要给命令。

执行。

调用 shell。

好的，我执行。

由于脚本用 HERE 定位，绝对路径即可。

执行：python3 /Users/shenmingming/Library/Application Support/com.neomind.neomind/data/collect_system_resources.py

执行。

好。

我会调用 shell。

现在真正调用。

注意：这个调用会返回脚本运行结果。我需要读取结果后给出最终报告。

调用 shell 运行 python3。

执行。

（现在执行）

我将调用 shell 执行 python3 脚本。

由于脚本有复杂逻辑（CPU 统计 awk 等），可能输出有误，我运行后查看。

调用。

执行。

好。

我现在调用 shell。

由于脚本已经写好了，我需要运行它。这是关键步骤，必须执行。

调用。

执行。

好，我调用 shell 运行 python3 脚本。

调用。

执行。

我现在调用。

（完成调用准备）

实际上，我应该直接调用 shell 执行 python3。让我给出命令。

执行。

调用 shell。

我会执行 python3 运行脚本。

好。

调用。

执行。

（我调用 shell）

现在真正调用工具。

我将调用 shell，参数 command 为运行 python3 脚本的命令。

执行。

好。

由于需要验证，我同时考虑后续读取报告。但先运行。

调用。

执行。

调用 shell。

好。

我现在调用。

（结束思考，执行调用）

调用 shell 运行 python3 脚本。

执行。

好。

我会给出命令并执行。

调用。

执行。

现在调用。

好。

我执行。

（调用）

我会调用 shell 来运行 python3 脚本。

执行。

好。

现在真正调用。

由于需要并行读取报告，但我得先运行再读。

我运行脚本，然后读报告。

调用 shell 运行。

执行。

好。

我现在调用 shell 执行 python3 脚本。

调用。

执行。

好。

（执行调用）

我将调用 shell。

命令：python3 /Users/shenmingming/Library/Application Support/com.neomind.neomind/data/collect_system_resources.py

执行。

好。

现在调用。

调用 shell。

执行。

（调用）

好。

我现在真正调用工具。

由于之前 shell 报错频繁，我用 python3 直接运行是正确路径。

调用。

执行。

好。

我调用 shell 运行 python3 脚本。

调用。

执行。

好。

（现在调用）

我将执行。

调用 shell。

执行。

好。

现在真正调用。

调用 shell。

执行 python3 脚本。

好。

（执行）

我现在调用工具。"#;

        // Prefix detection must trip well before 1,000 chars instead of running to 2,179 chars.
        let mut early_trip_chars = None;
        let mut acc = String::new();
        for line in round12_transcript.lines() {
            if !acc.is_empty() {
                acc.push('\n');
            }
            acc.push_str(line);
            if is_repetitive_output_loop(&acc) {
                early_trip_chars = Some(acc.chars().count());
                break;
            }
        }
        let early = early_trip_chars.expect("streaming prefix must detect hesitation loop");
        assert!(
            early < 1200,
            "expected hesitation loop detection before 1200 chars (was 2088), tripped at {early}"
        );

        assert!(is_repetitive_output_loop(round12_transcript));
        assert!(is_repetitive_narration_loop(round12_transcript));

        let trimmed = trim_repetitive_loop_tail(round12_transcript);
        assert!(
            trimmed.chars().count() <= 800,
            "trimmed response must strip the 1400+ char loop tail (got {} chars): {trimmed}",
            trimmed.chars().count()
        );
        assert!(
            trimmed.contains("脚本已写入（Python 版本，6829 字节）"),
            "must preserve leading status sentence: {trimmed}"
        );
        assert!(!trimmed.contains("我现在调用工具"));
        assert!(!trimmed.contains("执行。\n\n好。"));

        let early_trimmed = super::trim_repetitive_loop_tail_aborted(&acc);
        assert!(
            early_trimmed.chars().count() < early,
            "aborted prefix trim must shrink loop tail ({} vs {early})",
            early_trimmed.chars().count()
        );
    }

    #[test]
    fn fenced_code_deferral_catches_code_without_tool_call_and_spares_tutorials() {
        let padding = "payload = {'temperature': 24.5, 'humidity': 65}\n".repeat(14);
        let reply_45 = format!(
            "我将使用已创建的 webhook 地址模拟设备上报。先模拟对两个虚拟传感器各进行 2–3 次上报。\n\n执行模拟上报：\n\n```python\n{padding}```\n\n请执行，我会查看结果。"
        );
        assert!(reply_45.chars().count() > super::NARRATION_MAX_CHARS);
        assert!(
            is_narration_without_action(&reply_45),
            "pseudo-execution reply pasting Python + '请执行，我会查看结果。' must be caught"
        );

        let reply_47 = format!(
            "我将使用正确的 webhook 地址重新模拟数据上报。\n\n```python\n{padding}```\n\n执行后我会查看每台传感器上报的结果。"
        );
        assert!(
            is_narration_without_action(&reply_47),
            "pseudo-execution reply pasting Python + '执行后我会查看...' must be caught"
        );

        let tutorial_1 = format!(
            "以下是 Python 示例：\n\n```python\n{padding}```\n\n你可以按需修改参数。"
        );
        assert!(!is_narration_without_action(&tutorial_1));

        let tutorial_2 = format!(
            "如果需要手动测试，可以运行下面的脚本：\n\n```bash\necho {padding}\n```\n\n随时告诉我。"
        );
        assert!(!is_narration_without_action(&tutorial_2));

        let long_padding = "payload = {'temperature': 24.5, 'humidity': 65}\n".repeat(22);
        let non_exec_review = format!(
            "我将列出配置片段供你提交审阅：\n\n```python\n{long_padding}```\n\n提交 PR 后我会查看。"
        );
        assert!(non_exec_review.chars().count() > 900);
        assert!(!is_narration_without_action(&non_exec_review));
    }
}

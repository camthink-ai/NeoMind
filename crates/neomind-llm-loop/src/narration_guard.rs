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
    let bytes = line.as_bytes();
    let mut i = 0usize;
    while i < line.len() {
        let ch = line[i..].chars().next().unwrap();
        let ch_len = ch.len_utf8();
        let is_cjk_end = matches!(ch, '。' | '！' | '？');
        let is_ascii_end = matches!(ch, '.' | '!' | '?')
            && (i + ch_len == line.len() || bytes.get(i + ch_len) == Some(&b' '));
        if is_cjk_end || is_ascii_end {
            let end = i + ch_len;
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

fn extract_normalized_prose_clauses(text: &str) -> Vec<(String, String)> {
    let mut clauses = Vec::new();
    let mut in_fence = false;
    for raw_line in text.lines() {
        let line = raw_line.trim();
        if line.is_empty() {
            continue;
        }
        if line.starts_with("```") {
            in_fence = !in_fence;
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
            if (contains_cjk(&norm) && norm_non_ws >= 2) || norm_non_ws >= 12 {
                clauses.push((orig.to_string(), norm));
            }
        }
    }
    clauses
}

fn window_has_short_loop(window: &[(String, String)]) -> bool {
    if window.len() < 10 {
        return false;
    }
    let mut counts: std::collections::HashMap<&str, usize> = std::collections::HashMap::new();
    let mut max_count = 0usize;
    for (_, norm) in window {
        let c = counts.entry(norm.as_str()).or_insert(0);
        *c += 1;
        if *c > max_count {
            max_count = *c;
        }
    }
    let unique_count = counts.len();
    max_count >= 5
        || (window.len() >= 12
            && max_count >= 3
            && (unique_count as f64 / window.len() as f64) <= 0.40)
}

/// Detect degenerate prose outputs stuck repeating the same sentence/clause many
/// times (observed on small edge models spilling repetitive monologues after
/// thinking budget exhaustion or in-context imitation of prior loops).
pub fn is_repetitive_output_loop(text: &str) -> bool {
    let clauses = extract_normalized_prose_clauses(text);
    // Pass 1: standard long clauses (norm_non_ws >= 12)
    let long_clauses: Vec<&str> = clauses
        .iter()
        .map(|(_, norm)| norm.as_str())
        .filter(|norm| norm.chars().filter(|c| !c.is_whitespace()).count() >= 12)
        .collect();
    if long_clauses.len() >= 6 {
        let mut counts: std::collections::HashMap<&str, usize> = std::collections::HashMap::new();
        let mut max_count = 0usize;
        for norm in &long_clauses {
            let c = counts.entry(*norm).or_insert(0);
            *c += 1;
            if *c > max_count {
                max_count = *c;
            }
        }
        let unique_count = counts.len();
        if max_count >= 3 || (unique_count as f64 / long_clauses.len() as f64) <= 0.45 {
            return true;
        }
    }
    // Pass 2: all clauses including short CJK phrases, checked on full stream and trailing window
    if clauses.len() < 10 {
        return false;
    }
    if window_has_short_loop(&clauses) {
        return true;
    }
    let tail = &clauses[clauses.len().saturating_sub(24)..];
    window_has_short_loop(tail)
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
            || is_standalone_chinese_hesitation_loop_key(norm)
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

pub fn is_narration_without_action(text: &str) -> bool {
    let trimmed = text.trim();
    if is_repetitive_narration_loop(trimmed) {
        return true;
    }
    if tail_promises_next_tool_action(trimmed) {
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
    if ACTION_PROMISE_PATTERNS.iter().any(|p| {
        if p.is_ascii() {
            english_promise_pattern_hits(&lower, p)
        } else {
            chinese_promise_pattern_hits(&lower, p)
        }
    }) {
        return true;
    }
    has_structural_english_action_promise(&lower) || has_structural_chinese_action_promise(&head)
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
2. 如果不需要任何工具，就不要输出空数组 []，直接用文字给用户完整的最终答复。";

const NARRATION_NUDGE_PROMPT_EN_TEXT_TOOLS: &str = "Your previous reply promised an action but emitted no tool call — that is not a final answer. Decide first:\n\
1. If a tool is genuinely required, do NOT repeat your plan — invoke the required tool now (via a direct tool call or ONLY the JSON array [{\"name\":\"...\",\"arguments\":{...}}]) with no extra prose.\n\
2. If no tool is needed, do NOT output an empty array \"[]\" — give the user the complete final answer as plain text.";

const NARRATION_NUDGE_PROMPT_ZH_NATIVE_TOOLS: &str = "你上一条回复承诺了要执行操作，但没有发出任何工具调用——这不是最终答复。请先判断：\n\
1. 如果确实需要工具才能完成用户的需求，不要重复说明计划，现在立即通过原生工具调用发起所需工具，不要输出其他解释文字。\n\
2. 如果不需要任何工具，直接用文字给用户完整的最终答复。";

const NARRATION_NUDGE_PROMPT_EN_NATIVE_TOOLS: &str = "Your previous reply promised an action but emitted no tool call — that is not a final answer. Decide first:\n\
1. If a tool is genuinely required, do NOT repeat your plan — invoke the required tool directly via tool calling now with no extra prose.\n\
2. If no tool is needed, give the user the complete final answer as plain text.";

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
        user_requested_no_execution,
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
}

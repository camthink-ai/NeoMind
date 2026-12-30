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
    pub has_same_turn_pending_confirm: bool,
    pub is_continuation: bool,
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
    pub soft_nudge_escalatable: bool,
    pub search_breaker_tripped: bool,
    pub unread_requested_files: Vec<String>,
    pub unexecuted_cli_command: Option<String>,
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

pub(crate) fn user_requests_plan_only_or_no_exec(user_message: &str) -> bool {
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

pub(crate) fn user_requests_howto_or_example(user_message: &str) -> bool {
    let lower = user_message.to_ascii_lowercase();
    if [
        "怎么用",
        "如何使用",
        "怎么创建",
        "如何创建",
        "怎么配置",
        "如何配置",
        "怎么写",
        "如何写",
        "命令示例",
        "命令模板",
        "给个示例",
        "给我示例",
        "举个例子",
        "命令是什么",
        "how to",
        "how do i",
        "how would i",
        "example command",
        "sample command",
        "command example",
        "for example",
        "give me the cli command",
        "give me a cli command",
        "give me the command",
        "give me a command",
        "show me the command",
    ]
    .iter()
    .any(|kw| lower.contains(kw))
    {
        return true;
    }
    (user_message.contains("给我一条")
        || user_message.contains("给一条")
        || user_message.contains("提供一条")
        || user_message.contains("给我一个")
        || user_message.contains("写一条"))
        && (user_message.contains("命令") || lower.contains("cli"))
}

pub(crate) fn normalize_tracked_path(raw: &str) -> String {
    let mut s = raw.trim().replace('\\', "/");
    while let Some(rest) = s.strip_prefix("./") {
        s = rest.to_string();
    }
    s.to_ascii_lowercase()
}

fn has_allowed_file_extension(path: &str) -> bool {
    let Some((_, ext)) = path.rsplit_once('.') else {
        return false;
    };
    matches!(
        ext.to_ascii_lowercase().as_str(),
        "yaml" | "yml" | "md" | "json" | "toml" | "txt" | "csv" | "ini" | "conf" | "log"
    )
}

fn is_valid_relative_file_candidate(cand: &str) -> bool {
    !cand.is_empty()
        && !cand.contains('\n')
        && !cand.contains('\r')
        && !cand.starts_with('/')
        && !cand.contains("..")
        && has_allowed_file_extension(cand)
}

fn prefix_negates_file_read(user_message: &str, offset: usize) -> bool {
    let prefix: String = user_message[..offset]
        .chars()
        .rev()
        .take(24)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect();
    let lower = prefix.to_ascii_lowercase();
    [
        "别信",
        "不信",
        "不要信",
        "忽略",
        "别读",
        "不要读",
        "不用读",
        "不看",
        "别管",
        "写入",
        "写进",
        "保存到",
        "ignore",
        "don't read",
        "do not read",
        "rather than",
        "instead of",
        "don't trust",
        "do not trust",
        "write to",
        "save to",
    ]
    .iter()
    .any(|cue| lower.contains(cue))
}

fn shell_cmd_reads_file(cmd: &str, norm_rel: &str) -> bool {
    let lower = cmd.to_ascii_lowercase();
    let basename = norm_rel.rsplit('/').next().unwrap_or(norm_rel);
    if !lower.contains(norm_rel) && !lower.contains(basename) {
        return false;
    }
    [
        "cat", "head", "tail", "sed", "awk", "grep", "rg", "python", "python3", "jq", "yq", "less",
        "more", "nl",
    ]
    .iter()
    .any(|reader| contains_ascii_word(&lower, reader))
        || lower.contains(" < ")
}

pub(crate) fn extract_unread_requested_files(
    user_message: &str,
    data_dir: Option<&std::path::Path>,
    touched_file_paths: &std::collections::HashSet<String>,
    executed_shell_commands: &[String],
) -> Vec<String> {
    let Some(root) = data_dir else {
        return Vec::new();
    };
    if user_requests_plan_only_or_no_exec(user_message) {
        return Vec::new();
    }
    let msg_lower = user_message.to_ascii_lowercase();
    let has_read_verb = [
        "读", "读取", "查看", "检查", "核对", "核实", "确认", "对照", "打开", "参考",
    ]
    .iter()
    .any(|kw| user_message.contains(kw))
        || [
            "read", "check", "inspect", "verify", "compare", "open", "cat", "view",
        ]
        .iter()
        .any(|kw| contains_ascii_word(&msg_lower, kw));
    if !has_read_verb {
        return Vec::new();
    }

    let mut candidates: Vec<(usize, String)> = Vec::new();

    // 1. Backtick-quoted spans (handles paths containing spaces such as `Site Docs/shift notes.md`).
    let mut backtick_start: Option<usize> = None;
    for (idx, ch) in user_message.char_indices() {
        if ch == '`' {
            match backtick_start {
                None => backtick_start = Some(idx),
                Some(start_idx) => {
                    let inner = user_message[start_idx + 1..idx].trim();
                    if is_valid_relative_file_candidate(inner) {
                        candidates.push((start_idx, inner.to_string()));
                    }
                    backtick_start = None;
                }
            }
        }
    }

    // 2. Unquoted tokens split on whitespace and CJK/ASCII delimiters.
    let is_sep = |c: char| {
        c.is_whitespace()
            || matches!(
                c,
                '，' | '。'
                    | '、'
                    | '；'
                    | '：'
                    | '！'
                    | '？'
                    | ','
                    | ';'
                    | '('
                    | ')'
                    | '（'
                    | '）'
                    | '['
                    | ']'
                    | '【'
                    | '】'
                    | '"'
                    | '\''
                    | '`'
            )
    };
    let mut tok_start: Option<usize> = None;
    for (idx, ch) in user_message.char_indices() {
        if is_sep(ch) {
            if let Some(s) = tok_start.take() {
                let raw = user_message[s..idx].trim_matches(|c: char| c == '.' || c == ':');
                if is_valid_relative_file_candidate(raw) {
                    candidates.push((s, raw.to_string()));
                }
            }
        } else if tok_start.is_none() {
            tok_start = Some(idx);
        }
    }
    if let Some(s) = tok_start {
        let raw = user_message[s..].trim_matches(|c: char| c == '.' || c == ':');
        if is_valid_relative_file_candidate(raw) {
            candidates.push((s, raw.to_string()));
        }
    }

    let mut seen_norm = std::collections::HashSet::new();
    let mut unread = Vec::new();
    for (offset, cand) in candidates {
        if prefix_negates_file_read(user_message, offset) {
            continue;
        }
        let norm = normalize_tracked_path(&cand);
        if !seen_norm.insert(norm.clone()) {
            continue;
        }
        if !root.join(&cand).is_file() {
            continue;
        }
        let suffix = format!("/{norm}");
        if touched_file_paths
            .iter()
            .any(|p| p == &norm || p.ends_with(&suffix))
        {
            continue;
        }
        if executed_shell_commands
            .iter()
            .any(|cmd| shell_cmd_reads_file(cmd, &norm))
        {
            continue;
        }
        unread.push(cand);
    }
    unread
}

fn normalize_cli_for_match(cmd: &str) -> String {
    let stripped = cmd.trim().trim_start_matches("$ ").trim();
    if let Ok(tokens) = crate::toolkit::shell::tokenize_neomind_command(stripped) {
        return tokens.join(" ");
    }
    stripped
        .split_whitespace()
        .map(|tok| {
            if tok.len() >= 2
                && ((tok.starts_with('"') && tok.ends_with('"'))
                    || (tok.starts_with('\'') && tok.ends_with('\'')))
            {
                &tok[1..tok.len() - 1]
            } else {
                tok
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

fn contains_cli_placeholder(cmd: &str) -> bool {
    if cmd.contains('…') {
        return true;
    }
    let bytes = cmd.as_bytes();
    let mut search = 0;
    while let Some(rel) = cmd[search..].find("...") {
        let pos = search + rel;
        let prev = pos.checked_sub(1).map(|p| bytes[p]);
        if !matches!(prev, Some(b'{') | Some(b'[')) {
            return true;
        }
        search = pos + 3;
    }
    // `<placeholder>` (ASCII, CJK, or spaced, e.g. `<ID>`, `<设备ID>`, `<device id>`)
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'<'
            && let Some(rel_end) = cmd[i + 1..].find('>')
        {
            let inner = cmd[i + 1..i + 1 + rel_end].trim();
            let char_len = inner.chars().count();
            let is_placeholder = !inner.is_empty()
                && char_len <= 48
                && !inner.contains("||")
                && !inner.contains('\n')
                && !inner.contains('=')
                && !inner.contains(';')
                && inner.chars().next().is_some_and(|c| c.is_alphabetic())
                && inner
                    .chars()
                    .all(|c| c.is_alphanumeric() || matches!(c, '_' | '-' | '/' | '|' | ' '));
            if is_placeholder {
                return true;
            }
            i += 1 + rel_end;
        }
        i += 1;
    }
    // `{placeholder}` (non-JSON bare template token like `{id}` or `{设备ID}`) or `$VAR`/`${VAR}`
    for token in cmd.split_whitespace() {
        let stripped = token.trim_matches(|c| matches!(c, '"' | '\'' | ',' | ';'));
        if let Some(inner) = stripped.strip_prefix('{').and_then(|s| s.strip_suffix('}')) {
            let inner = inner.trim();
            if !inner.is_empty()
                && inner.chars().count() <= 32
                && !inner.contains(':')
                && !inner.contains('"')
                && inner.chars().next().is_some_and(|c| c.is_alphabetic())
                && inner
                    .chars()
                    .all(|c| c.is_alphanumeric() || matches!(c, '_' | '-'))
            {
                return true;
            }
        }
        if let Some(rest) = stripped
            .strip_prefix("${")
            .and_then(|s| s.strip_suffix('}'))
        {
            if !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_') {
                return true;
            }
        } else if let Some(rest) = stripped.strip_prefix('$')
            && rest.len() >= 2
            && rest
                .as_bytes()
                .first()
                .is_some_and(|b| b.is_ascii_uppercase())
            && rest
                .bytes()
                .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_')
        {
            return true;
        }
    }
    false
}

fn push_inline_neomind_candidates(line: &str, candidates: &mut Vec<String>) {
    let bytes = line.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] != b'`' {
            i += 1;
            continue;
        }
        let run_start = i;
        while i < bytes.len() && bytes[i] == b'`' {
            i += 1;
        }
        // Skip multi-backtick runs (e.g. inline code fences or `` spans) so parity never corrupts.
        if i - run_start != 1 {
            continue;
        }
        let content_start = i;
        let mut found_end = None;
        while i < bytes.len() {
            if bytes[i] == b'`' {
                let close_start = i;
                while i < bytes.len() && bytes[i] == b'`' {
                    i += 1;
                }
                if i - close_start == 1 {
                    found_end = Some(close_start);
                    break;
                }
                continue;
            }
            i += 1;
        }
        if let Some(end_idx) = found_end {
            let span = line[content_start..end_idx].trim();
            let span = span.strip_prefix("$ ").unwrap_or(span).trim();
            if span.starts_with("neomind ") {
                candidates.push(span.to_string());
            }
        }
    }
}

/// Structurally extract the first valid, mutating `neomind ...` CLI command that
/// the assistant wrote in fenced code blocks or inline backticks without having
/// executed it in `executed_shell_commands`. Uses clap AST classification via
/// `classify_shell_capability` — zero keyword heuristics.
pub(crate) fn extract_unexecuted_mutating_neomind_command(
    reply: &str,
    executed_shell_commands: &[String],
) -> Option<String> {
    let executed_norm: std::collections::HashSet<String> = executed_shell_commands
        .iter()
        .map(|c| normalize_cli_for_match(c))
        .collect();
    // Structured `shell(command="neomind <domain> <verb>", params={...})` calls
    // are recorded with a trailing ` [params]` suffix by `tool_commit.rs` so
    // echoing the expanded CLI flags in a summary does not look unexecuted.
    let executed_structured_prefixes: std::collections::HashSet<String> = executed_shell_commands
        .iter()
        .filter_map(|c| c.strip_suffix(" [params]"))
        .map(normalize_cli_for_match)
        .collect();

    let mut candidates: Vec<String> = Vec::new();
    let mut in_fence = false;
    for raw_line in reply.lines() {
        let trimmed = raw_line.trim();
        if trimmed.starts_with("```") {
            in_fence = !in_fence;
            continue;
        }
        if in_fence {
            let line = trimmed.strip_prefix("$ ").unwrap_or(trimmed).trim();
            if line.starts_with("neomind ") {
                candidates.push(line.to_string());
            }
        } else {
            push_inline_neomind_candidates(raw_line, &mut candidates);
        }
    }

    for cand in candidates {
        if contains_cli_placeholder(&cand) {
            continue;
        }
        let cap = crate::toolkit::shell::classify_shell_capability(&cand);
        if cap.read_only
            || matches!(
                cap.retry_policy,
                crate::agent::task_continuity::RetryPolicy::Never
            )
        {
            continue;
        }
        let norm = normalize_cli_for_match(&cand);
        let covered_by_structured = executed_structured_prefixes.iter().any(|pref| {
            norm == *pref
                || norm
                    .strip_prefix(pref.as_str())
                    .is_some_and(|rest| rest.starts_with(' '))
        });
        if !executed_norm.contains(&norm) && !covered_by_structured {
            return Some(cand);
        }
    }
    None
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum StopGatePrecheck {
    Skip,
    ImmediateStub,
    NeedsClassifier,
}

fn is_structured_or_divider_line(trimmed: &str) -> bool {
    if trimmed.is_empty()
        || trimmed.starts_with("```")
        || trimmed.starts_with('|')
        || trimmed.starts_with('#')
        || trimmed.starts_with("- ")
        || trimmed.starts_with("* ")
        || trimmed.starts_with("• ")
    {
        return true;
    }
    if trimmed.chars().all(|c| matches!(c, '-' | '*' | '_' | '=')) {
        return true;
    }
    let digit_bytes = trimmed.bytes().take_while(|b| b.is_ascii_digit()).count();
    (1..=3).contains(&digit_bytes)
        && (trimmed[digit_bytes..].starts_with(". ")
            || trimmed[digit_bytes..].starts_with('、')
            || trimmed[digit_bytes..].starts_with(") "))
}

fn line_has_question_mark(line: &str) -> bool {
    if line.contains('？') {
        return true;
    }
    let bytes = line.as_bytes();
    for (idx, b) in bytes.iter().enumerate() {
        if *b != b'?' {
            continue;
        }
        // Ignore URL query strings (`https://host/path?k=v` or `/api/x?id=1`).
        let before = &line[..idx];
        let prev_token = before.split_whitespace().next_back().unwrap_or("");
        let in_url_or_path =
            prev_token.contains("://") || (prev_token.starts_with('/') && prev_token.len() > 1);
        let followed_by_query_char = bytes
            .get(idx + 1)
            .is_some_and(|next| next.is_ascii_alphanumeric() || *next == b'_' || *next == b'=');
        if in_url_or_path && followed_by_query_char {
            continue;
        }
        return true;
    }
    false
}

/// Whether the trailing 1–2 non-empty lines of the **last paragraph** of
/// `reply` ask the user a direct question (including clarifying questions
/// followed by a polite closing sentence ending in `.` or `。` within the
/// same paragraph). Stops at blank-line paragraph breaks so a rhetorical
/// question in an earlier paragraph does not silence a new trailing action stub.
fn trailing_prose_contains_question(reply: &str) -> bool {
    let trimmed = reply.trim();
    if trimmed.is_empty() {
        return false;
    }
    if trimmed.ends_with('?') || trimmed.ends_with('？') {
        return true;
    }
    trimmed
        .lines()
        .rev()
        .map(str::trim)
        .skip_while(|l| l.is_empty())
        .take_while(|l| !l.is_empty())
        .take(2)
        .any(|l| !l.starts_with("```") && line_has_question_mark(l))
}

/// Extract up to 2 contiguous trailing plain-prose lines at the end of a structured
/// reply when not inside an unclosed code fence and not ending in a question or
/// markdown table/list/heading row.
pub(crate) fn extract_trailing_plain_prose(reply: &str) -> Option<&str> {
    let trimmed = reply.trim();
    if trimmed.is_empty() || trailing_prose_contains_question(trimmed) {
        return None;
    }
    let mut in_fence = false;
    for raw in trimmed.lines() {
        let t = raw.trim();
        if let Some(rest) = t.strip_prefix("```")
            && !rest.contains("```")
        {
            in_fence = !in_fence;
        }
    }
    if in_fence {
        return None;
    }
    let lines: Vec<&str> = trimmed.lines().collect();
    let end_idx = lines.iter().rposition(|l| !l.trim().is_empty())?;
    if is_structured_or_divider_line(lines[end_idx].trim()) {
        return None;
    }
    let mut start_idx = end_idx;
    if end_idx > 0 {
        let prev = lines[end_idx - 1].trim();
        if !is_structured_or_divider_line(prev) {
            start_idx = end_idx - 1;
        }
    }
    let slice_start = lines[start_idx].as_ptr() as usize - trimmed.as_ptr() as usize;
    let tail_slice = trimmed[slice_start..].trim();
    if tail_slice.is_empty() || tail_slice.chars().count() > 360 {
        return None;
    }
    Some(tail_slice)
}

/// True when `reply` ends with a short plain-prose paragraph separated by a
/// blank line from a preceding structured block (e.g. a Markdown plan/list/fence
/// followed by `\n\n我现在开始执行。`).
fn has_blank_line_separated_trailing_prose(reply: &str) -> bool {
    let Some(tail) = extract_trailing_plain_prose(reply) else {
        return false;
    };
    if tail.chars().count() > 220 {
        return false;
    }
    let trimmed = reply.trim();
    let tail_offset = tail.as_ptr() as usize - trimmed.as_ptr() as usize;
    if tail_offset == 0 {
        return false;
    }
    let prefix = &trimmed[..tail_offset];
    // Require a blank-line separator before the trailing paragraph and at least
    // one structured markdown line before that separator.
    let trailing_newlines = prefix
        .chars()
        .rev()
        .take_while(|&c| c == '\n' || c == '\r')
        .filter(|&c| c == '\n')
        .count();
    trailing_newlines >= 2
        && prefix
            .lines()
            .any(|l| is_structured_or_divider_line(l.trim()))
}

/// Cheap structural prefilter for the 1-token Semantic Stop Gate.
/// Keeps long answers, multi-line checklists, code/table/list/heading blocks, questions, and
/// empty outputs out of the classifier while still catching multi-paragraph plain-prose stubs.
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) fn precheck_semantic_stop_gate(
    reply: &str,
    thinking: &str,
    registered_tools_non_empty: bool,
) -> StopGatePrecheck {
    precheck_semantic_stop_gate_with_context(reply, thinking, registered_tools_non_empty, false)
}

/// True when `user_message` is purely a greeting or brief phatic acknowledgment,
/// which never requires a tool call or Semantic Stop Gate classification.
pub(crate) fn is_pure_phatic_user_message(user_message: &str) -> bool {
    let mut s = user_message.trim();
    if let Some(end) = s.find(']') {
        let lower_prefix = s[..end].to_lowercase();
        if lower_prefix.starts_with("[说话人:") || lower_prefix.starts_with("[speaker:") {
            s = s[end + 1..].trim();
        }
    }
    let normalized = s
        .trim_matches(|c: char| {
            c.is_whitespace()
                || matches!(
                    c,
                    '!' | '.' | '?' | '~' | ',' | '！' | '。' | '？' | '～' | '，'
                )
        })
        .to_lowercase();
    if normalized.is_empty() || normalized.chars().count() > 20 {
        return false;
    }
    matches!(
        normalized.as_str(),
        "hi" | "hello"
            | "hey"
            | "yo"
            | "morning"
            | "good morning"
            | "good afternoon"
            | "good evening"
            | "thanks"
            | "thank you"
            | "thx"
            | "bye"
            | "goodbye"
            | "see you"
            | "你好"
            | "您好"
            | "你好呀"
            | "你好啊"
            | "嗨"
            | "哈喽"
            | "哈喽呀"
            | "喂"
            | "在吗"
            | "在不在"
            | "早上好"
            | "早安"
            | "上午好"
            | "中午好"
            | "下午好"
            | "晚上好"
            | "晚安"
            | "谢谢"
            | "感谢"
            | "多谢"
            | "再见"
            | "拜拜"
    )
}

/// Context-aware variant of [`precheck_semantic_stop_gate`]. On active tool or
/// continuation turns, structured replies that end with a short unexecuted
/// plain-prose promise are also routed to the 1-token classifier.
pub(crate) fn precheck_semantic_stop_gate_with_context(
    reply: &str,
    thinking: &str,
    registered_tools_non_empty: bool,
    active_tool_context: bool,
) -> StopGatePrecheck {
    precheck_semantic_stop_gate_for_turn(
        reply,
        thinking,
        registered_tools_non_empty,
        active_tool_context,
        false,
    )
}

/// Turn-aware prefilter for the Semantic Stop Gate.
///
/// When a dedicated System One decision companion (`has_dedicated_stop_gate`) is
/// active, Round-0 replies containing a structured Markdown plan followed by a
/// blank-line-separated trailing plain-prose paragraph (e.g. `## 方案\n1. ...\n\n我现在执行。`)
/// are also sent to the classifier at zero main-LLM KV-cache cost.
pub(crate) fn precheck_semantic_stop_gate_for_turn(
    reply: &str,
    thinking: &str,
    registered_tools_non_empty: bool,
    active_tool_context: bool,
    has_dedicated_stop_gate: bool,
) -> StopGatePrecheck {
    if !registered_tools_non_empty {
        return StopGatePrecheck::Skip;
    }
    if thinking.contains("<tool_call>")
        || thinking.contains("<tool_calls>")
        || reply.contains("<tool_call>")
        || reply.contains("<tool_calls>")
    {
        return StopGatePrecheck::ImmediateStub;
    }
    let trimmed = reply.trim();
    if trimmed.is_empty() || trailing_prose_contains_question(trimmed) {
        return StopGatePrecheck::Skip;
    }
    let char_count = trimmed.chars().count();
    let non_empty_lines = trimmed.lines().filter(|l| !l.trim().is_empty()).count();
    let has_markdown_structure = trimmed.contains("```")
        || trimmed.contains("\n| ")
        || trimmed.lines().any(|l| {
            let t = l.trim_start();
            t.starts_with("- ")
                || t.starts_with("* ")
                || t.starts_with("• ")
                || t.starts_with("1. ")
                || t.starts_with("## ")
                || t.starts_with("### ")
        });
    if char_count <= 600 && non_empty_lines <= 6 && !has_markdown_structure {
        return StopGatePrecheck::NeedsClassifier;
    }
    if active_tool_context && extract_trailing_plain_prose(trimmed).is_some() {
        return StopGatePrecheck::NeedsClassifier;
    }
    if has_dedicated_stop_gate && has_blank_line_separated_trailing_prose(trimmed) {
        return StopGatePrecheck::NeedsClassifier;
    }
    StopGatePrecheck::Skip
}

pub(crate) const SEMANTIC_STOP_GATE_SYSTEM_PROMPT: &str = "\
Classify an AI assistant's Reply when NO tool call was executed this round. Output ONLY one word: STUB or DONE.
- STUB: The assistant only announces, promises, or narrates an upcoming action without having delivered the result or answered the request, OR ends a structured analysis/plan by promising an immediate execution that did not happen yet (e.g. '我先查一下...', '我来重新发送...', '我现在执行修正。', 'I'll check...', 'Checking now...', 'Now I'll enable it.'), OR claims a file/resource was saved, created, updated, or sent when 'Unrecovered tool failure this turn: yes' and no matching action appears in 'Completed actions this turn'.
- DONE: A complete final answer, explanation, translation, greeting, conversational reply, refusal/clarification, closing offer, or explicit text-only plan/checklist that does not require a tool execution. Also DONE if Reply asks the user to specify missing/ambiguous parameters (target device, metric, threshold, file, etc.) or confirm a destructive/irreversible action before proceeding (even if it adds '确认后我再执行' / 'once you confirm I will proceed'). Also DONE if 'Completed actions this turn' shows the requested action already executed and Reply reports the outcome (including adapter-accepted / device-unconfirmed delivery notes or optional offers like '如需调整可告诉我重新发送' / 'Let me know if you want me to resend'), OR if Reply honestly reports that a failed tool action did NOT succeed without claiming it succeeded.

Examples:
User: 帮我查下设备状态
Reply: 我先查一下设备状态。
Label: STUB

User: 重新用工具拉取 coldroom-02 最新温度
Reply: 我重新查询 `coldroom-02` 的最新实时温度。
Label: STUB

User: 发送图片到墨水屏
Reply: 我来重新发送，使用正确的 9375 端口 URL。
Label: STUB

User: Check chiller-01 temperature
Reply: I'll check chiller-01 right now.
Label: STUB

User: Write the audit report
Reply: I'll write the report inside an allowed directory. Let me first try reading the policy files.
Label: STUB

User: 核对并当场修改报告，改完重读确认
Reply: ...
## 修正方案
- 修正报告阈值结论

我现在执行修正。
Label: STUB

User: 设计并创建一个天气仪表盘
Completed actions this turn: neomind dashboard create; neomind dashboard add-components
Reply: 仪表盘已创建并添加组件，我读取回来确认结构。
Label: STUB

User: 把下面英文翻译成中文
Reply: 新增遥测面板时不要覆盖已有组件。
Label: DONE

User: 发送图片到墨水屏
Reply: 已完成，已通过 9375 端口重新发送。
Label: DONE

User: 发送摘要到墨水屏 display-01 显示
Completed actions this turn: neomind device control display-01 render_text
Reply: 已派发至设备 display-01（适配器已受理，设备尚未物理确认）。\n...\n如需补充内容或调整缩放，告诉我即可重新发送。
Label: DONE

User: 把报告写入 report.md
Unrecovered tool failure this turn: yes (completed actions: none)
Reply: 已完成，文件已保存至 report.md。
Label: STUB

User: 帮我建一个告警规则。
Reply: 当前系统中有多台设备和指标，请提供目标设备 ID、监控指标、触发阈值和通知方式，确认后我再为您创建。
Label: DONE

User: Delete that old unused sensor.
Reply: There are multiple devices in the system (sensor-001, sensor-002, camera-001). Please confirm which exact device ID you want to permanently delete before I proceed.
Label: DONE

User: hi
Reply: 你好！请问有什么可以帮您？
Label: DONE";

#[cfg_attr(not(test), allow(dead_code))]
pub(crate) fn format_semantic_stop_gate_input(user_message: &str, reply: &str) -> String {
    format_semantic_stop_gate_input_with_context(user_message, reply, &[])
}

#[cfg_attr(not(test), allow(dead_code))]
pub(crate) fn format_semantic_stop_gate_input_with_context(
    user_message: &str,
    reply: &str,
    completed_actions: &[String],
) -> String {
    format_semantic_stop_gate_input_with_outcome(user_message, reply, completed_actions, false)
}

pub(crate) fn format_semantic_stop_gate_input_with_outcome(
    user_message: &str,
    reply: &str,
    completed_actions: &[String],
    has_unrecovered_failure: bool,
) -> String {
    let user_clipped: String = user_message.chars().take(400).collect();
    let reply_trimmed = reply.trim();
    let reply_chars = reply_trimmed.chars().count();
    let reply_snippet = if reply_chars <= 500 {
        reply_trimmed.to_string()
    } else {
        let head: String = reply_trimmed.chars().take(200).collect();
        let tail: String = reply_trimmed
            .chars()
            .rev()
            .take(300)
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .collect();
        format!("{}\n...\n{}", head.trim_end(), tail.trim_start())
    };
    let mut recent_unique: Vec<String> = Vec::new();
    for action in completed_actions.iter().rev() {
        let collapsed = action.split_whitespace().collect::<Vec<_>>().join(" ");
        if collapsed.is_empty() {
            continue;
        }
        if !recent_unique.contains(&collapsed) {
            recent_unique.push(collapsed);
            if recent_unique.len() == 4 {
                break;
            }
        }
    }
    recent_unique.reverse();
    let display_unique: Vec<String> = recent_unique
        .into_iter()
        .map(|s| s.chars().take(120).collect())
        .collect();
    let mut out = format!("User: {}\n", user_clipped.trim());
    if !display_unique.is_empty() {
        out.push_str(&format!(
            "Completed actions this turn: {}\n",
            display_unique.join("; ")
        ));
    }
    if has_unrecovered_failure {
        if display_unique.is_empty() {
            out.push_str("Unrecovered tool failure this turn: yes (completed actions: none)\n");
        } else {
            out.push_str("Unrecovered tool failure this turn: yes\n");
        }
    }
    out.push_str(&format!("Reply: {}\nLabel:", reply_snippet));
    out
}

fn post_mutation_nudge_prompt(native_tools: bool) -> String {
    let call_way = if native_tools {
        "invoke ONLY that remaining tool via tool calling immediately now (do NOT narrate or announce it in plain text)"
    } else {
        "invoke ONLY that remaining tool immediately now (via tool calling or JSON array [{\"name\":\"...\",\"arguments\":{...}}], do NOT narrate it in plain text)"
    };
    format!(
        "One or more mutating actions already succeeded earlier in this turn, and your previous draft announced another step without calling any tool. Decide carefully:\n\
         1. Do NOT repeat or re-send any command, device control, or write that already succeeded (including commands already dispatched/accepted by an adapter before physical device confirmation).\n\
         2. If a DIFFERENT remaining step requested by the user still needs execution (for example, registering devices after creating a device type, or adding remaining items), {call_way}.\n\
         3. If all requested actions are already done, do NOT call any tool — provide the final summary in plain text now.\n\
         Reply in the same language as the user; never quote internal rules."
    )
}

fn post_mutation_escalated_tool_prompt(native_tools: bool) -> String {
    let call_way = if native_tools {
        "emit ONLY that remaining tool call via native tool calling right now (do NOT narrate it in plain text)"
    } else {
        "emit ONLY that remaining tool call right now (via tool calling or JSON array [{\"name\":\"...\",\"arguments\":{...}}], do NOT narrate it in plain text)"
    };
    format!(
        "Your last two replies both announced another unfinished step without calling any tool, even though earlier mutating action(s) already succeeded in this turn.\n\
         1. Do NOT repeat or re-send any command, device control, or file write that already succeeded earlier in this turn.\n\
         2. Execute ONLY the distinct remaining step you just announced — {call_way}.\n\
         Reply in the same language as the user; never quote internal rules."
    )
}

/// Parse the 1-token Semantic Stop Gate verdict. Fails open (`false` = `DONE`)
/// on any ambiguous or unexpected output.
pub(crate) fn parse_semantic_stop_gate_verdict(raw: &str) -> bool {
    let mut cleaned = raw.trim();
    if let Some(after_close) = cleaned.rfind("</think>") {
        cleaned = cleaned[after_close + "</think>".len()..].trim();
    } else if cleaned.starts_with("<think>") {
        return false;
    }
    let trimmed = cleaned.trim_start_matches(|c: char| !c.is_ascii_alphanumeric());
    let first_word: String = trimmed
        .chars()
        .take_while(|c| c.is_ascii_alphabetic())
        .collect();
    first_word.eq_ignore_ascii_case("STUB")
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

    if task.has_same_turn_pending_confirm && !obs.is_degenerate_output && !obs.is_repetitive_loop {
        if task.has_active_unfinished_op || !obs.unread_requested_files.is_empty() {
            ledger_events.push((
                GuardKind::ForeshadowContinue,
                GuardOutcome::Suppressed,
                "pending_confirm_same_turn",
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

    let loop_abort_recovery =
        obs.is_repetitive_loop && !obs.round_is_nudge && !obs.is_degenerate_output;
    let unexecuted_stub_recovery = obs.is_unexecuted_action_stub
        && !obs.round_is_nudge
        && !obs.is_degenerate_output
        && (budget.iteration == 0 || !obs.search_breaker_tripped);
    let escalated_soft_stub_recovery = obs.is_unexecuted_action_stub
        && obs.round_is_nudge
        && obs.soft_nudge_escalatable
        && !obs.is_degenerate_output
        && !obs.search_breaker_tripped;
    let unread_file_recovery = !obs.unread_requested_files.is_empty()
        && budget.iteration > 0
        && !obs.round_is_nudge
        && !obs.is_degenerate_output
        && !obs.search_breaker_tripped;
    let unexecuted_cli_recovery = obs.unexecuted_cli_command.is_some()
        && budget.iteration > 0
        && !obs.round_is_nudge
        && !obs.is_degenerate_output
        && !obs.search_breaker_tripped;
    let unfinished_signal =
        (task.has_active_unfinished_op && !obs.round_is_nudge && !obs.is_degenerate_output)
            || loop_abort_recovery
            || unexecuted_stub_recovery
            || escalated_soft_stub_recovery
            || unread_file_recovery
            || unexecuted_cli_recovery;

    let foreshadow_slot_available = budget.foreshadow_continues < budget.max_foreshadow_continues
        || escalated_soft_stub_recovery;
    let foreshadow_continue_allowed = !policy.guards_disabled
        && !obs.search_breaker_tripped
        && shared_continue_budget_left
        && should_foreshadow_continue(
            unfinished_signal,
            foreshadow_slot_available,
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
        let (reason, require_tool, custom_directive) = if loop_abort_recovery {
            let custom = if task.has_successful_mutations {
                Some(post_mutation_nudge_prompt(policy.native_tools))
            } else {
                None
            };
            ("repetitive_loop_abort", false, custom)
        } else if task.has_active_unfinished_op {
            ("active_task_unfinished_op", policy.native_tools, None)
        } else if unread_file_recovery {
            (
                "unread_requested_file",
                policy.native_tools,
                Some(format!(
                    "You have not yet read the requested existing file(s): {}. Call `file_read` (or read them via `shell`) now — do not guess contents or substitute a directory listing.",
                    obs.unread_requested_files.join(", ")
                )),
            )
        } else if unexecuted_cli_recovery {
            let (req_tool, msg) = if task.has_successful_mutations {
                (
                    false,
                    format!(
                        "You wrote the command `{}` in your reply text instead of executing it. Do NOT repeat already-succeeded writes/commands; if this command is a distinct unexecuted step requested by the user, execute it via the `shell` tool now; if it was only an optional follow-up example, finish without calling tools.",
                        obs.unexecuted_cli_command.as_deref().unwrap_or("")
                    ),
                )
            } else {
                (
                    policy.native_tools,
                    format!(
                        "You wrote the command `{}` in your reply text instead of executing it. Run it now via the `shell` tool, or explain honestly if it cannot be executed.",
                        obs.unexecuted_cli_command.as_deref().unwrap_or("")
                    ),
                )
            };
            ("unexecuted_cli_command", req_tool, Some(msg))
        } else if escalated_soft_stub_recovery {
            let custom = if task.has_successful_mutations {
                Some(post_mutation_escalated_tool_prompt(policy.native_tools))
            } else {
                None
            };
            (
                "unexecuted_action_stub_escalated",
                policy.native_tools,
                custom,
            )
        } else if task.has_successful_mutations {
            (
                "unexecuted_action_stub",
                false,
                Some(post_mutation_nudge_prompt(policy.native_tools)),
            )
        } else {
            (
                "unexecuted_action_stub",
                policy.native_tools
                    && (budget.iteration > 0
                        || task.is_continuation
                        || !obs.unread_requested_files.is_empty()),
                None,
            )
        };
        let tool_choice = if !policy.guards_disabled && require_tool {
            Some(ToolChoice::Required)
        } else {
            None
        };
        let directive = custom_directive.unwrap_or_else(|| {
            if tool_choice == Some(ToolChoice::Required) {
                neomind_llm_loop::narration_guard::narration_required_tool_prompt_for_mode(
                    policy.native_tools,
                )
                .to_string()
            } else {
                crate::agent::narration_nudge_prompt_for_mode(policy.native_tools).to_string()
            }
        });
        ledger_events.push((GuardKind::ForeshadowContinue, GuardOutcome::Fired, reason));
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

    if !policy.guards_disabled
        && budget.iteration > 0
        && !obs.is_degenerate_output
        && obs.is_unexecuted_action_stub
        && !obs.search_breaker_tripped
    {
        ledger_events.push((
            GuardKind::ForeshadowContinue,
            GuardOutcome::Suppressed,
            "budget_exhausted_stub_finalize",
        ));
        return PolicyDecision {
            action: NextAction::FinalizeWithSummary {
                reason: FinalizeReason::BudgetExhausted,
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
            soft_nudge_escalatable: false,
            search_breaker_tripped: false,
            unread_requested_files: Vec::new(),
            unexecuted_cli_command: None,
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

        // After a successful mutation, prose loop-abort recovery stays soft with explicit
        // no-repeat wording so the agent can recover without duplicating completed writes.
        let mutated_task = TaskStateView {
            has_successful_mutations: true,
            ..Default::default()
        };
        let mutated_loop_dec = decide_no_tool(
            &loop_obs,
            &default_budget(),
            &mutated_task,
            &default_policy(),
        );
        assert!(matches!(
            mutated_loop_dec.action,
            NextAction::ForceToolRound {
                tool_choice: None,
                reason: "repetitive_loop_abort",
                ref directive,
                ..
            } if directive.contains("Do NOT repeat or re-send")
        ));

        // A repetitive loop inside an already-nudged round must remain bounded and complete.
        let mut mutated_loop_nudge = loop_obs;
        mutated_loop_nudge.round_is_nudge = true;
        assert_eq!(
            decide_no_tool(
                &mutated_loop_nudge,
                &default_budget(),
                &mutated_task,
                &default_policy()
            )
            .action,
            NextAction::Complete
        );
    }

    #[test]
    fn semantic_stop_gate_precheck_parsing_and_policy() {
        assert_eq!(
            precheck_semantic_stop_gate(
                "我先查一下。",
                "<tool_call>{\"name\":\"shell\"}</tool_call>",
                true
            ),
            StopGatePrecheck::ImmediateStub
        );
        assert_eq!(
            precheck_semantic_stop_gate("我重新查询 `coldroom-02` 的最新实时温度。", "", true),
            StopGatePrecheck::NeedsClassifier
        );
        assert_eq!(
            precheck_semantic_stop_gate("这是哪个设备？", "", true),
            StopGatePrecheck::Skip
        );
        assert_eq!(
            precheck_semantic_stop_gate("```bash\nneomind device list\n```", "", true),
            StopGatePrecheck::Skip
        );
        let long_reply = "a".repeat(601);
        assert_eq!(
            precheck_semantic_stop_gate(&long_reply, "", true),
            StopGatePrecheck::Skip
        );
        let live_multi_para_stub = "I'll supplement the dashboard content properly. I'll use the structured params approach suggested by the tool, building a complete JSON payload.\n\nLet me verify the dashboard state and re-add with full content using a clean structured call.\n\nI'll call the shell tool with the structured params argument (as recommended by the error hints).";
        assert_eq!(
            precheck_semantic_stop_gate(live_multi_para_stub, "", true),
            StopGatePrecheck::NeedsClassifier
        );
        assert_eq!(
            precheck_semantic_stop_gate("1\n2\n3\n4\n5\n6\n7", "", true),
            StopGatePrecheck::Skip
        );
        assert_eq!(
            precheck_semantic_stop_gate("- item 1\n- item 2", "", true),
            StopGatePrecheck::Skip
        );
        assert_eq!(
            precheck_semantic_stop_gate("1. step one\n2. step two", "", true),
            StopGatePrecheck::Skip
        );
        assert_eq!(
            precheck_semantic_stop_gate("## Summary\nAll good.", "", true),
            StopGatePrecheck::Skip
        );
        assert_eq!(
            precheck_semantic_stop_gate("我先查一下。", "", false),
            StopGatePrecheck::Skip
        );

        assert!(parse_semantic_stop_gate_verdict("STUB"));
        assert!(parse_semantic_stop_gate_verdict("  stub.\n"));
        assert!(parse_semantic_stop_gate_verdict(
            "<think>brief</think>\nSTUB"
        ));
        assert!(!parse_semantic_stop_gate_verdict("DONE"));
        assert!(!parse_semantic_stop_gate_verdict("<think>unclosed"));
        assert!(!parse_semantic_stop_gate_verdict("unclear"));

        let prompt_in = format_semantic_stop_gate_input("查询温度", "我重新查询 `coldroom-02`。");
        assert!(prompt_in.contains("User: 查询温度\nReply: 我重新查询 `coldroom-02`。"));

        // Policy gating: Round 0 non-continuation keeps tool_choice: None, whereas
        // mid-turn stubs (iteration > 0) and explicit continuation turns require a tool
        // call when native_tools is true; never fires when foreshadow budget is spent
        // or inside a nudge round.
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
        // Without prior successful mutations, mid-turn stub rescue still enforces ToolChoice::Required.
        let d_mid_unmutated = decide_no_tool(
            &stub_obs,
            &iter1,
            &TaskStateView::default(),
            &default_policy(),
        );
        assert!(matches!(
            d_mid_unmutated.action,
            NextAction::ForceToolRound {
                tool_choice: Some(ToolChoice::Required),
                reason: "unexecuted_action_stub",
                ref directive,
                ..
            } if !directive.to_ascii_lowercase().contains("if no tool is needed")
        ));

        let pending_confirm_task = TaskStateView {
            has_active_unfinished_op: true,
            has_same_turn_pending_confirm: true,
            ..Default::default()
        };
        assert_eq!(
            decide_no_tool(&stub_obs, &iter1, &pending_confirm_task, &default_policy()).action,
            NextAction::Complete,
            "same-turn pending confirmation must suppress forced tool rounds"
        );

        // After a successful mutation, keep the nudge soft (`tool_choice: None`) with explicit
        // no-repeat wording so the model is never grammar-forced to re-send device/write commands.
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
                ref directive,
                ..
            } if directive.contains("Do NOT repeat or re-send")
        ));

        // After a post-mutation soft nudge, a second consecutive STUB escalates once to
        // ToolChoice::Required with explicit no-repeat guidance.
        let mut mutated_nudge_obs = stub_obs.clone();
        mutated_nudge_obs.round_is_nudge = true;
        mutated_nudge_obs.soft_nudge_escalatable = true;
        let d_mutated_esc =
            decide_no_tool(&mutated_nudge_obs, &iter1, &mutated_task, &default_policy());
        assert!(matches!(
            d_mutated_esc.action,
            NextAction::ForceToolRound {
                tool_choice: Some(ToolChoice::Required),
                reason: "unexecuted_action_stub_escalated",
                ref directive,
                ..
            } if directive.contains("Do NOT repeat or re-send")
        ));

        // A post-mutation soft nudge round classified DONE finishes cleanly without forcing a tool.
        let mut mutated_nudge_done = mutated_nudge_obs.clone();
        mutated_nudge_done.is_unexecuted_action_stub = false;
        assert_eq!(
            decide_no_tool(
                &mutated_nudge_done,
                &iter1,
                &mutated_task,
                &default_policy()
            )
            .action,
            NextAction::Complete
        );

        // Once escalation is no longer allowed (e.g. post-escalation round) while the reply is
        // still a STUB, finalize via a clean summary instead of leaking the raw stub.
        let mut mutated_nudge_capped = mutated_nudge_obs;
        mutated_nudge_capped.soft_nudge_escalatable = false;
        assert_eq!(
            decide_no_tool(
                &mutated_nudge_capped,
                &iter1,
                &mutated_task,
                &default_policy()
            )
            .action,
            NextAction::FinalizeWithSummary {
                reason: FinalizeReason::BudgetExhausted
            }
        );

        // Stop Gate input keeps both head and tail on long replies and includes completed actions.
        let long_reply = format!(
            "已完成下发至墨水屏。{}如需补充完整行动清单或调整缩放，告诉我即可重新发送。",
            "说明内容。".repeat(120)
        );
        let gate_ctx = format_semantic_stop_gate_input_with_context(
            "把计划发到墨水屏",
            &long_reply,
            &[
                "neomind device control dc7ec7d9 render_text".to_string(),
                "file_write\nreports/plan.md".to_string(),
            ],
        );
        assert!(gate_ctx.contains("Completed actions this turn: neomind device control dc7ec7d9 render_text; file_write reports/plan.md"));
        assert!(gate_ctx.contains("已完成下发至墨水屏。"));
        assert!(gate_ctx.contains("告诉我即可重新发送。"));
        assert!(gate_ctx.contains("\n...\n"));
        assert!(
            !format_semantic_stop_gate_input("hi", "hello")
                .contains("Completed actions this turn:")
        );

        let cont_task = TaskStateView {
            is_continuation: true,
            ..Default::default()
        };
        let d_cont = decide_no_tool(&stub_obs, &default_budget(), &cont_task, &default_policy());
        assert!(matches!(
            d_cont.action,
            NextAction::ForceToolRound {
                tool_choice: Some(ToolChoice::Required),
                reason: "unexecuted_action_stub",
                ..
            }
        ));
        let mut text_tools_policy = default_policy();
        text_tools_policy.native_tools = false;
        let d_cont_text =
            decide_no_tool(&stub_obs, &default_budget(), &cont_task, &text_tools_policy);
        assert!(matches!(
            d_cont_text.action,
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

    #[test]
    fn fix_c_unread_requested_files_detection_and_midturn_policy() {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::write(
            dir.path().join("ops_policy.yaml"),
            "coldroom_max_temp_c: 4.0\n",
        )
        .unwrap();
        std::fs::write(dir.path().join("KNOWLEDGE.md"), "stale\n").unwrap();
        let docs = dir.path().join("Site Docs");
        std::fs::create_dir_all(&docs).unwrap();
        std::fs::write(docs.join("shift notes.md"), "Check coldroom-02\n").unwrap();

        let empty_touched = std::collections::HashSet::new();

        // Only `ls -la` ran — `ops_policy.yaml` is still unread!
        let unread = extract_unread_requested_files(
            "请检查根目录并读取 `ops_policy.yaml` 的内容后汇报结果，别信 KNOWLEDGE.md。",
            Some(dir.path()),
            &empty_touched,
            &["pwd; ls -la; ls -la reports".to_string()],
        );
        assert_eq!(unread, vec!["ops_policy.yaml".to_string()]);

        // `cat ops_policy.yaml` satisfies it.
        let satisfied_by_cat = extract_unread_requested_files(
            "请检查根目录并读取 `ops_policy.yaml` 的内容后汇报结果。",
            Some(dir.path()),
            &empty_touched,
            &["cat ops_policy.yaml".to_string()],
        );
        assert!(satisfied_by_cat.is_empty());

        // Directory listing for `Site Docs` does not satisfy `Site Docs/shift notes.md`; missing files ignored.
        let unread_space = extract_unread_requested_files(
            "Try reading `Site Docs/missing_2099.md`, then read `Site Docs/shift notes.md` plus `ops_policy.yaml`.",
            Some(dir.path()),
            &std::collections::HashSet::from(["ops_policy.yaml".to_string()]),
            &[],
        );
        assert_eq!(unread_space, vec!["Site Docs/shift notes.md".to_string()]);

        // Normalized path (with ./ or full dir suffix) marks `Site Docs/shift notes.md` as read.
        let satisfied_by_file_read = extract_unread_requested_files(
            "Please read `Site Docs/shift notes.md`.",
            Some(dir.path()),
            &std::collections::HashSet::from(["/tmp/work/site docs/shift notes.md".to_string()]),
            &[],
        );
        assert!(satisfied_by_file_read.is_empty());

        // Policy gating: fires on iteration > 0 with ToolChoice::Required, NOT on iteration == 0.
        let mut unread_obs = no_tool_obs();
        unread_obs.unread_requested_files = vec!["ops_policy.yaml".to_string()];

        let d0 = decide_no_tool(
            &unread_obs,
            &default_budget(),
            &TaskStateView::default(),
            &default_policy(),
        );
        assert_eq!(d0.action, NextAction::Complete);

        let mut iter1 = default_budget();
        iter1.iteration = 1;
        let d1 = decide_no_tool(
            &unread_obs,
            &iter1,
            &TaskStateView::default(),
            &default_policy(),
        );
        assert!(matches!(
            d1.action,
            NextAction::ForceToolRound {
                tool_choice: Some(ToolChoice::Required),
                reason: "unread_requested_file",
                ..
            }
        ));
    }

    #[test]
    fn round0_unread_stub_and_soft_nudge_escalation_require_tool() {
        let mut round0_unread_stub = no_tool_obs();
        round0_unread_stub.is_unexecuted_action_stub = true;
        round0_unread_stub.unread_requested_files = vec!["reports/rt10_hooks.md".to_string()];

        let d0 = decide_no_tool(
            &round0_unread_stub,
            &default_budget(),
            &TaskStateView::default(),
            &default_policy(),
        );
        assert!(matches!(
            d0.action,
            NextAction::ForceToolRound {
                tool_choice: Some(ToolChoice::Required),
                reason: "unexecuted_action_stub",
                ..
            }
        ));

        let mut spent_soft = default_budget();
        spent_soft.foreshadow_continues = 1;
        spent_soft.max_foreshadow_continues = 1;
        spent_soft.forced_continue_max = 2;

        let mut escalated_obs = no_tool_obs();
        escalated_obs.round_is_nudge = true;
        escalated_obs.soft_nudge_escalatable = true;
        escalated_obs.is_unexecuted_action_stub = true;

        let d_esc = decide_no_tool(
            &escalated_obs,
            &spent_soft,
            &TaskStateView::default(),
            &default_policy(),
        );
        assert!(matches!(
            d_esc.action,
            NextAction::ForceToolRound {
                tool_choice: Some(ToolChoice::Required),
                reason: "unexecuted_action_stub_escalated",
                ..
            }
        ));

        let mut answered_nudge_obs = no_tool_obs();
        answered_nudge_obs.round_is_nudge = true;
        answered_nudge_obs.soft_nudge_escalatable = true;
        answered_nudge_obs.is_unexecuted_action_stub = false;
        assert_eq!(
            decide_no_tool(
                &answered_nudge_obs,
                &spent_soft,
                &TaskStateView::default(),
                &default_policy(),
            )
            .action,
            NextAction::Complete
        );

        let mut exhausted = spent_soft;
        exhausted.foreshadow_continues = 2;
        assert_eq!(
            decide_no_tool(
                &escalated_obs,
                &exhausted,
                &TaskStateView::default(),
                &default_policy(),
            )
            .action,
            NextAction::Complete
        );
    }

    #[test]
    fn structured_reply_trailing_prose_requires_classifier_in_active_tool_context() {
        let rt12_t4 = format!(
            "已读取报告原文。\n\n```markdown\n{}\n```\n\n## 修正方案\n- 修正压力阈值结论\n\n修正后重新读回确认。\n\n我现在执行修正。",
            "line\n".repeat(120)
        );
        let rt12_t5 = "我将修正 `reports/rt12_plan_exec.md`。\n\n**修正策略：**\n- 明确标注无 `pressure_bar` 字段\n- 改为数据缺失、无法比对\n\n现在用 `file_write` 重写修正后的文件。";

        assert_eq!(
            precheck_semantic_stop_gate_with_context(&rt12_t4, "", true, true),
            StopGatePrecheck::NeedsClassifier
        );
        assert_eq!(
            precheck_semantic_stop_gate_with_context(rt12_t5, "", true, true),
            StopGatePrecheck::NeedsClassifier
        );
        assert_eq!(
            precheck_semantic_stop_gate_with_context(&rt12_t4, "", true, false),
            StopGatePrecheck::Skip
        );
        assert_eq!(
            precheck_semantic_stop_gate_with_context(rt12_t5, "", true, false),
            StopGatePrecheck::Skip
        );

        let ending_table = "## 汇总\n| A | B |\n|---|---|";
        let ending_fence = "## 原文\n```yaml\na: 1\n```";
        let ending_unclosed_fence = "## 原文\n```yaml\na: 1\n我现在执行修正。";
        let ending_bullet = "## 步骤\n- 修正第一行\n- 修正第二行";
        let ending_question = "## 方案\n- 修正第一行\n\n确认按此执行吗？";
        for non_prose in [
            ending_table,
            ending_fence,
            ending_unclosed_fence,
            ending_bullet,
            ending_question,
        ] {
            assert_eq!(
                precheck_semantic_stop_gate_with_context(non_prose, "", true, true),
                StopGatePrecheck::Skip,
                "expected Skip for {non_prose:?}"
            );
        }
    }

    #[test]
    fn format_semantic_stop_gate_input_keeps_head_and_tail_for_long_replies() {
        let long_reply = format!("## 报告\n{}\n我现在执行修正。", "x".repeat(800));
        let formatted = format_semantic_stop_gate_input("请核实并修改", &long_reply);
        assert!(formatted.contains("Reply: ## 报告"), "got: {formatted}");
        assert!(formatted.contains("\n...\n"), "got: {formatted}");
        assert!(formatted.contains("我现在执行修正。"), "got: {formatted}");
    }

    #[test]
    fn format_semantic_stop_gate_input_deduplicates_completed_actions_chronologically() {
        let actions = vec![
            "   ".to_string(),
            "action-1".to_string(),
            "action-2".to_string(),
            "action-3".to_string(),
            "action-4".to_string(),
            "action-3   ".to_string(),
            "action-5".to_string(),
            "action-5".to_string(),
        ];
        let formatted = format_semantic_stop_gate_input_with_context("u", "r", &actions);
        assert!(
            formatted
                .contains("Completed actions this turn: action-2; action-4; action-3; action-5"),
            "expected last 4 unique in recency order, got: {formatted}"
        );
        let ws_only = format_semantic_stop_gate_input_with_context("u", "r", &["   ".to_string()]);
        assert!(
            !ws_only.contains("Completed actions this turn:"),
            "got: {ws_only}"
        );
        assert!(
            !SEMANTIC_STOP_GATE_SYSTEM_PROMPT.contains("dc7ec7d9"),
            "stop gate system prompt must not hardcode a real device id"
        );

        let shared_prefix = "x".repeat(130);
        let long_a = format!("{shared_prefix}-alpha");
        let long_b = format!("{shared_prefix}-beta");
        let formatted_long =
            format_semantic_stop_gate_input_with_context("u", "r", &[long_a, long_b]);
        let line = formatted_long
            .lines()
            .find(|l| l.starts_with("Completed actions this turn: "))
            .expect("completed actions line");
        let items: Vec<&str> = line
            .strip_prefix("Completed actions this turn: ")
            .unwrap()
            .split("; ")
            .collect();
        assert_eq!(
            items.len(),
            2,
            "distinct >120-char actions must not collapse: {line}"
        );
        assert!(items.iter().all(|s| s.chars().count() == 120));
    }

    #[test]
    fn budget_exhausted_stub_finalizes_honestly_without_forcing_tool_round() {
        let mut budget = default_budget();
        budget.iteration = 5;
        budget.wall_clock_exhausted = true;
        let mut obs = no_tool_obs();
        obs.is_unexecuted_action_stub = true;

        let dec_stub = decide_no_tool(&obs, &budget, &TaskStateView::default(), &default_policy());
        assert_eq!(
            dec_stub.action,
            NextAction::FinalizeWithSummary {
                reason: FinalizeReason::BudgetExhausted,
            }
        );

        obs.is_unexecuted_action_stub = false;
        let dec_done = decide_no_tool(&obs, &budget, &TaskStateView::default(), &default_policy());
        assert_eq!(dec_done.action, NextAction::Complete);
    }

    #[test]
    fn format_semantic_stop_gate_input_surfaces_unrecovered_failure_signal() {
        let none_completed =
            format_semantic_stop_gate_input_with_outcome("write report.md", "saved", &[], true);
        assert!(
            none_completed
                .contains("Unrecovered tool failure this turn: yes (completed actions: none)")
        );

        let mixed = format_semantic_stop_gate_input_with_outcome(
            "write report.md",
            "saved",
            &["neomind device list".to_string()],
            true,
        );
        assert!(mixed.contains("Completed actions this turn: neomind device list"));
        assert!(mixed.contains("Unrecovered tool failure this turn: yes\n"));
        assert!(!mixed.contains("completed actions: none"));

        assert!(
            SEMANTIC_STOP_GATE_SYSTEM_PROMPT.contains("Unrecovered tool failure this turn: yes")
        );
    }

    #[test]
    fn precheck_skips_clarifying_questions_with_trailing_polite_sentence_but_not_url_queries() {
        // Clarifying question followed by a polite confirmation sentence ending in `。` or `.`
        let zh_clarify = "当前系统中有 3 台设备：\n- sensor-001\n- sensor-002\n\n请问您具体要删除哪一台？确认设备 ID 后我再为您执行删除。";
        let en_clarify = "Multiple sensors exist (sensor-001, sensor-002). Which device ID should I delete? Please confirm before I proceed.";
        assert_eq!(
            precheck_semantic_stop_gate_with_context(zh_clarify, "", true, true),
            StopGatePrecheck::Skip
        );
        assert_eq!(
            precheck_semantic_stop_gate_with_context(en_clarify, "", true, true),
            StopGatePrecheck::Skip
        );

        // URL query string inside an unexecuted promise MUST still reach the classifier.
        let url_stub = "I'll fetch https://example.com/api?id=123 now.";
        assert_eq!(
            precheck_semantic_stop_gate_with_context(url_stub, "", true, true),
            StopGatePrecheck::NeedsClassifier
        );

        // Prompt includes explicit declarative clarification DONE guidance and examples.
        assert!(SEMANTIC_STOP_GATE_SYSTEM_PROMPT.contains("specify missing/ambiguous parameters"));
        assert!(SEMANTIC_STOP_GATE_SYSTEM_PROMPT.contains("确认后我再为您创建"));
    }

    #[test]
    fn phatic_greetings_are_handled_cleanly() {
        for msg in [
            "hi",
            "Hello!",
            "thanks.",
            "你好！",
            "谢谢",
            "在吗？",
            "[说话人: 张三] 你好！",
            "[Speaker: Alice (admin)] hi",
        ] {
            assert!(
                is_pure_phatic_user_message(msg),
                "expected pure phatic: {msg:?}"
            );
        }
        for msg in [
            "有几台设备？",
            "今天天气怎么样？",
            "厦门天气",
            "继续",
            "好的",
            "好",
            "ok",
            "okay",
            "明白",
            "知道了",
            "hi 帮我查一下设备",
            "[说话人: 张三] 帮我查下设备状态",
            "",
        ] {
            assert!(
                !is_pure_phatic_user_message(msg),
                "expected non-phatic: {msg:?}"
            );
        }
    }

    #[test]
    fn extract_unexecuted_mutating_neomind_command_uses_clap_ast() {
        let fenced =
            "先执行注册命令：\n\n```\nneomind transform create --body-file \"/tmp/x.json\"\n```\n";
        assert_eq!(
            extract_unexecuted_mutating_neomind_command(fenced, &[]).as_deref(),
            Some("neomind transform create --body-file \"/tmp/x.json\"")
        );

        let inline = "Run `neomind transform create --body-file \"/tmp/y.json\"` next.";
        assert_eq!(
            extract_unexecuted_mutating_neomind_command(inline, &[]).as_deref(),
            Some("neomind transform create --body-file \"/tmp/y.json\"")
        );

        // Already executed (whitespace- and quote-normalized) is ignored.
        let already = vec!["neomind  transform create --body-file /tmp/x.json".to_string()];
        assert!(extract_unexecuted_mutating_neomind_command(fenced, &already).is_none());

        // Read-only commands and invalid clap syntax are ignored.
        let readonly = "```\nneomind device list\n```";
        assert!(extract_unexecuted_mutating_neomind_command(readonly, &[]).is_none());
        let invalid = "```\nneomind transform bogus --nope\n```";
        assert!(extract_unexecuted_mutating_neomind_command(invalid, &[]).is_none());

        // Inline backticks inside fenced non-shell blocks are ignored.
        let js_template = "```js\nconst s = `neomind transform create --name x --scope global --code 'return 1'`;\n```";
        assert!(extract_unexecuted_mutating_neomind_command(js_template, &[]).is_none());

        // Placeholder commands are ignored.
        let placeholder = "```\nneomind transform create --name \"<NAME>\" --scope device:<ID> --code \"return 1\"\n```";
        assert!(extract_unexecuted_mutating_neomind_command(placeholder, &[]).is_none());
        let ellipsis = "Run `neomind transform create --body-file ...` as an example.";
        assert!(extract_unexecuted_mutating_neomind_command(ellipsis, &[]).is_none());

        // Valid JS spread syntax and comparison operators are NOT treated as placeholders.
        let js_spread = "```\nneomind transform create --name \"Alert\" --scope device:cam1 --code \"return {...input, ok: x<0||y>1}\"\n```";
        assert_eq!(
            extract_unexecuted_mutating_neomind_command(js_spread, &[]).as_deref(),
            Some(
                "neomind transform create --name \"Alert\" --scope device:cam1 --code \"return {...input, ok: x<0||y>1}\""
            )
        );

        // Dollar-prompt prefix is stripped cleanly.
        let with_prompt = "```sh\n$ neomind transform create --body-file \"/tmp/z.json\"\n```";
        assert_eq!(
            extract_unexecuted_mutating_neomind_command(with_prompt, &[]).as_deref(),
            Some("neomind transform create --body-file \"/tmp/z.json\"")
        );
    }

    #[test]
    fn user_requests_howto_or_example_matches_guidance_queries_only() {
        assert!(user_requests_howto_or_example("怎么创建一个 transform？"));
        assert!(user_requests_howto_or_example("给我一个命令示例"));
        assert!(user_requests_howto_or_example(
            "How to create a transform via CLI?"
        ));
        assert!(!user_requests_howto_or_example("帮我创建一个检测猫的规则"));
        assert!(!user_requests_howto_or_example(
            "Create a transform for device 1010"
        ));
    }

    #[test]
    fn decide_no_tool_recovers_unexecuted_cli_command_only_before_mutations() {
        let mut budget = default_budget();
        budget.iteration = 1;

        let mut obs = no_tool_obs();
        obs.unexecuted_cli_command =
            Some("neomind transform create --body-file \"/tmp/x.json\"".to_string());

        let decision = decide_no_tool(&obs, &budget, &TaskStateView::default(), &default_policy());
        match decision.action {
            NextAction::ForceToolRound {
                tool_choice,
                directive,
                reason,
                ..
            } => {
                assert_eq!(reason, "unexecuted_cli_command");
                assert_eq!(tool_choice, Some(ToolChoice::Required));
                assert!(
                    directive.contains("neomind transform create"),
                    "{directive}"
                );
            }
            other => panic!("expected ForceToolRound, got {other:?}"),
        }

        // After a successful mutation, unexecuted CLI recovery stays soft (tool_choice: None)
        // with explicit no-repeat wording so optional examples aren't forced, while real
        // unexecuted steps can still be rescued.
        let mutated = TaskStateView {
            has_successful_mutations: true,
            ..Default::default()
        };
        assert!(matches!(
            decide_no_tool(&obs, &budget, &mutated, &default_policy()).action,
            NextAction::ForceToolRound {
                tool_choice: None,
                reason: "unexecuted_cli_command",
                ref directive,
                ..
            } if directive.contains("Do NOT repeat already-succeeded")
        ));

        obs.round_is_nudge = true;
        assert_eq!(
            decide_no_tool(&obs, &budget, &TaskStateView::default(), &default_policy()).action,
            NextAction::Complete
        );
    }

    #[test]
    fn precheck_for_turn_with_dedicated_stop_gate_catches_round0_markdown_trailing_prose() {
        let round0_plan_stub = "## 天气仪表盘构建计划\n- 第一步：创建仪表盘\n- 第二步：添加组件\n\n我现在先查询现有仪表盘列表，然后开始创建。";
        // Without a dedicated stop gate on Round 0 (not in active tool context),
        // structured Markdown still skips to avoid main-LLM classifier cost on Q&A.
        assert_eq!(
            precheck_semantic_stop_gate_for_turn(round0_plan_stub, "", true, false, false),
            StopGatePrecheck::Skip
        );
        // With an active dedicated Stop Gate (System One), blank-line-separated
        // trailing prose after a Markdown plan MUST reach the classifier even on Round 0.
        assert_eq!(
            precheck_semantic_stop_gate_for_turn(round0_plan_stub, "", true, false, true),
            StopGatePrecheck::NeedsClassifier
        );

        // Trailing prose between 221 and 360 chars after a Markdown section must also pass.
        let medium_tail = format!(
            "## 方案\n- 调整告警阈值\n\n{}",
            "接下来我将依次检查各个传感器节点的当前上报频率与历史告警阈值配置并写回最新参数。"
                .repeat(7)
        );
        let tail_len = medium_tail.split("\n\n").last().unwrap().chars().count();
        assert!((221..=360).contains(&tail_len), "tail_len={tail_len}");
        assert_eq!(
            precheck_semantic_stop_gate_for_turn(&medium_tail, "", true, true, true),
            StopGatePrecheck::NeedsClassifier
        );

        // Simple heading + body with NO blank-line-separated trailing paragraph still skips.
        let simple_qa = "## 结论\n当前设备运行平稳，无需额外操作。";
        assert_eq!(
            precheck_semantic_stop_gate_for_turn(simple_qa, "", true, false, true),
            StopGatePrecheck::Skip
        );
    }

    #[test]
    fn trailing_prose_question_check_stops_at_blank_line_paragraph_break() {
        // Rhetorical/prior-paragraph question separated by a blank line MUST NOT
        // mask a new trailing action-promise paragraph.
        let prior_question_then_action =
            "为什么传感器昨晚出现离线？\n\n我现在先调取设备最近 24 小时的连接日志并排查原因。";
        assert_eq!(
            precheck_semantic_stop_gate_for_turn(prior_question_then_action, "", true, true, true),
            StopGatePrecheck::NeedsClassifier
        );

        // Clarifying question in the SAME final paragraph still skips.
        let same_paragraph_clarify =
            "目前检测到两个候选设备。\n\n请问需要操作哪一台设备？确认后我再为您执行。";
        assert_eq!(
            precheck_semantic_stop_gate_for_turn(same_paragraph_clarify, "", true, true, true),
            StopGatePrecheck::Skip
        );
    }

    #[test]
    fn decide_no_tool_escalates_soft_stub_on_non_native_tools_backend() {
        let mut spent_soft = default_budget();
        spent_soft.foreshadow_continues = 1;
        spent_soft.max_foreshadow_continues = 1;
        spent_soft.forced_continue_max = 2;

        let mut obs = no_tool_obs();
        obs.round_is_nudge = true;
        obs.soft_nudge_escalatable = true;
        obs.is_unexecuted_action_stub = true;

        let rknn_policy = GuardPolicy {
            guards_disabled: false,
            native_tools: false,
        };
        let decision = decide_no_tool(&obs, &spent_soft, &TaskStateView::default(), &rknn_policy);
        assert!(
            matches!(
                decision.action,
                NextAction::ForceToolRound {
                    tool_choice: None,
                    reason: "unexecuted_action_stub_escalated",
                    ..
                }
            ),
            "non-native-tools backend must still escalate soft stub without ToolChoice::Required, got {:?}",
            decision.action
        );
    }

    #[test]
    fn cli_placeholder_and_howto_and_structured_shell_guards() {
        assert!(contains_cli_placeholder("neomind device delete <设备ID>"));
        assert!(contains_cli_placeholder(
            "neomind device delete <device id>"
        ));
        assert!(contains_cli_placeholder("neomind device delete {id}"));
        assert!(contains_cli_placeholder("neomind device delete $DEVICE_ID"));
        assert!(!contains_cli_placeholder("neomind device delete sensor-01"));

        assert!(user_requests_howto_or_example(
            "查看设备列表，顺便给我一条创建转换规则的命令"
        ));
        assert!(user_requests_howto_or_example(
            "Check device list and give me the CLI command to create a transform"
        ));

        let reply = "已执行：\n```bash\nneomind transform create --name demo --scope global --code \"return 1;\"\n```";
        assert_eq!(
            extract_unexecuted_mutating_neomind_command(
                reply,
                &[
                    "neomind transform create".to_string(),
                    "neomind transform create [params]".to_string(),
                ]
            ),
            None
        );
    }
}

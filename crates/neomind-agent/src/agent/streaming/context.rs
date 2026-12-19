use super::super::types::{
    AgentInternalState, AgentMessage, LargeDataCache, feedback_src_marker,
    message_carries_feedback_src, stamp_feedback_src_id,
};
use crate::agent::streaming::{CompactionConfig, MessagePriority};
use crate::agent::tokenizer::MessageTokenOptions;

/// High occupancy watermark (% of the window-derived history budget) above which
/// the oldest bulky tool observations start being archived & masked. The history
/// budget already reserves room for the system prompt, tool schemas and the
/// response, so the conversation is allowed to fill most of the opened window.
pub(crate) const OBS_MASK_SOFT_WATERMARK_PCT: usize = 85;
/// Low watermark (% of history budget): progressive masking stops as soon as the
/// window drops back under this level instead of folding everything at once.
pub(crate) const OBS_MASK_LOW_WATERMARK_PCT: usize = 70;
/// Minimum raw byte size before a normal `role == "tool"` observation is masked.
pub(crate) const OBS_MASK_MIN_BYTES: usize = 1_500;
/// Minimum raw byte size before a `skill` tool result is masked to `already_loaded`.
pub(crate) const OBS_MASK_SKILL_MIN_BYTES: usize = 400;
/// Bounded structural digest kept inline inside each masked observation placeholder.
pub(crate) const OBS_MASK_DIGEST_MAX_CHARS: usize = 280;
const MASKED_OBSERVATION_PREFIX: &str = "[masked observation:";
/// Minimum byte length for folding prior-turn `--help` or failed tool results
/// when transitioning to a new user turn.
const OBS_MASK_PRIOR_NOISE_MIN_BYTES: usize = 300;
/// Minimum byte length for reversibly folding bulky prior-turn tool results
/// (e.g. large CLI lists or old file reads) even on large context windows.
const OBS_MASK_PRIOR_BULKY_MIN_BYTES: usize = 6_000;
/// Minimum raw `content` size before a superseded `file_write` argument is folded.
const SUPERSEDED_FILE_WRITE_MIN_BYTES: usize = 1_000;

/// Optional absolute token cap for the masking watermark.
///
/// By default the watermark is derived purely from the opened context window
/// (via the history budget), so a 32K/64K window is actually used instead of
/// being folded at a fixed size. `NEOMIND_OBS_MASK_ABS_CAP=<tokens>` can still
/// bound it (e.g. on prefill-bound edge devices); `none`/`off`/`0` disables it.
/// The model name is accepted for call-site compatibility but no longer decides
/// the cap.
pub(crate) fn obs_mask_abs_cap_for_model(model_name: &str) -> Option<usize> {
    obs_mask_abs_cap_for_model_with_env(
        model_name,
        std::env::var("NEOMIND_OBS_MASK_ABS_CAP").ok().as_deref(),
    )
}

fn obs_mask_abs_cap_for_model_with_env(
    model_name: &str,
    env_override: Option<&str>,
) -> Option<usize> {
    if let Some(raw) = env_override {
        let trimmed = raw.trim().to_ascii_lowercase();
        if trimmed == "none" || trimmed == "off" || trimmed == "0" {
            return None;
        }
        if let Ok(parsed) = trimmed.parse::<usize>()
            && parsed > 0
        {
            return Some(parsed);
        }
    }
    let _ = model_name;
    None
}

/// Tokens occupied by the injected conversation summary system message.
pub(crate) fn summary_budget_tokens(summary: Option<&str>) -> usize {
    summary
        .map(|s| {
            crate::agent::tokenizer::estimate_tokens(&format!(
                "{}{}",
                super::super::types::CONVERSATION_SUMMARY_PREFIX,
                s
            ))
        })
        .unwrap_or(0)
}

fn is_file_read_cached_window(msg: &AgentMessage) -> bool {
    msg.role == "tool"
        && msg.tool_call_name.as_deref() == Some("file_read")
        && serde_json::from_str::<serde_json::Value>(msg.content.as_ref())
            .ok()
            .is_some_and(|v| {
                v.get("reference")
                    .and_then(|r| r.as_str())
                    .is_some_and(|r| r.starts_with("$cached:"))
                    && v.get("char_offset").is_some()
            })
}

fn is_maskable_tool_observation_with_min(msg: &AgentMessage, min_bytes: usize) -> bool {
    if msg.role != "tool" {
        return false;
    }
    let body = msg.content.as_ref();
    if body.starts_with(MASKED_OBSERVATION_PREFIX) || body.starts_with("[stale cached window:") {
        return false;
    }
    if msg.tool_call_name.as_deref() == Some("skill") {
        return body.len() >= OBS_MASK_SKILL_MIN_BYTES && !body.contains("\"already_loaded\":true");
    }
    if is_file_read_cached_window(msg) {
        return false;
    }
    body.len() >= min_bytes
}

fn mask_single_tool_observation_with_min(
    msg: &mut AgentMessage,
    cache: &mut LargeDataCache,
    min_bytes: usize,
) -> bool {
    if !is_maskable_tool_observation_with_min(msg, min_bytes) {
        return false;
    }
    if msg.tool_call_name.as_deref() == Some("skill") {
        msg.content = compact_skill_tool_reference(msg.content.as_ref()).into();
        return true;
    }

    let tool_name = msg.tool_call_name.as_deref().unwrap_or("tool");
    let body = msg.content.as_ref();
    let cached_ref = crate::agent::history_select::extract_own_slim_cached_ref(body)
        .unwrap_or_else(|| cache.store_masked_observation(tool_name, body));
    let status = match crate::agent::history_select::tool_outcome_honesty(body) {
        crate::agent::history_select::ToolOutcomeHonesty::Success => "ok",
        crate::agent::history_select::ToolOutcomeHonesty::Failed => "failed",
        crate::agent::history_select::ToolOutcomeHonesty::Unknown => "status=unknown",
    };
    let digest = LargeDataCache::build_large_payload_digest(body, OBS_MASK_DIGEST_MAX_CHARS);
    let masked = if digest.is_empty() {
        format!(
            "{MASKED_OBSERVATION_PREFIX} tool={tool_name}, {}B ({} chars), {status}, ref={cached_ref} — read back via file_read(path=\"{cached_ref}\", query=\"<keyword>\") or file_read(path=\"{cached_ref}\", char_offset=0)]",
            body.len(),
            body.chars().count(),
        )
    } else {
        format!(
            "{MASKED_OBSERVATION_PREFIX} tool={tool_name}, {}B ({} chars), {status}, ref={cached_ref} — read back via file_read(path=\"{cached_ref}\", query=\"<keyword>\") or file_read(path=\"{cached_ref}\", char_offset=0)]\nDigest: {digest}",
            body.len(),
            body.chars().count(),
        )
    };
    msg.content = masked.into();
    true
}

fn mask_single_tool_observation(msg: &mut AgentMessage, cache: &mut LargeDataCache) -> bool {
    mask_single_tool_observation_with_min(msg, cache, OBS_MASK_MIN_BYTES)
}

/// Split a shell command into top-level segments separated by `;`, `&&`, `||`,
/// `&`, or `\n`, respecting quotes, escapes, and subshells.
fn split_top_level_shell_segments(cmd: &str) -> Vec<String> {
    crate::toolkit::policy::split_unquoted_top_level(cmd, false)
}

/// Return the pre-pipe head of a single shell segment, ignoring `|` inside quotes.
fn pre_pipe_segment(seg: &str) -> &str {
    let chars: Vec<(usize, char)> = seg.char_indices().collect();
    let mut in_single = false;
    let mut in_double = false;
    let mut i = 0usize;
    while i < chars.len() {
        let (byte_idx, ch) = chars[i];
        if in_single {
            if ch == '\'' {
                in_single = false;
            }
        } else if ch == '\\' {
            i += 2;
            continue;
        } else if in_double {
            if ch == '"' {
                in_double = false;
            }
        } else if ch == '\'' {
            in_single = true;
        } else if ch == '"' {
            in_double = true;
        } else if ch == '|' {
            return &seg[..byte_idx];
        }
        i += 1;
    }
    seg
}

/// Tokenize a command fragment preserving whether each token contained quotes.
fn tokenize_pre_pipe_with_quotes(head: &str) -> Vec<(String, bool)> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut was_quoted = false;
    let mut in_tok = false;
    let mut in_single = false;
    let mut in_double = false;
    let mut chars = head.chars().peekable();
    while let Some(c) = chars.next() {
        if in_single {
            in_tok = true;
            if c == '\'' {
                in_single = false;
            } else {
                cur.push(c);
            }
            continue;
        }
        if c == '\\' {
            in_tok = true;
            if let Some(next) = chars.next() {
                cur.push(next);
            }
            continue;
        }
        if in_double {
            in_tok = true;
            if c == '"' {
                in_double = false;
            } else {
                cur.push(c);
            }
            continue;
        }
        match c {
            '\'' => {
                in_single = true;
                was_quoted = true;
                in_tok = true;
            }
            '"' => {
                in_double = true;
                was_quoted = true;
                in_tok = true;
            }
            c if c.is_whitespace() => {
                if in_tok {
                    out.push((std::mem::take(&mut cur), was_quoted));
                    was_quoted = false;
                    in_tok = false;
                }
            }
            _ => {
                in_tok = true;
                cur.push(c);
            }
        }
    }
    if in_tok {
        out.push((cur, was_quoted));
    }
    out
}

fn is_env_assignment_tok(tok: &str, quoted: bool) -> bool {
    if quoted {
        return false;
    }
    let Some((name, _)) = tok.split_once('=') else {
        return false;
    };
    !name.is_empty()
        && name
            .chars()
            .enumerate()
            .all(|(i, c)| (i > 0 && c.is_ascii_digit()) || c.is_ascii_alphabetic() || c == '_')
}

fn is_standalone_redirect_op(tok: &str, quoted: bool) -> bool {
    !quoted && matches!(tok, ">" | ">>" | "1>" | "1>>" | "2>" | "2>>" | "&>" | "&>>")
}

fn is_inline_redirect_tok(tok: &str, quoted: bool) -> bool {
    !quoted
        && (tok.starts_with('>')
            || tok.starts_with('<')
            || tok.starts_with("2>")
            || tok.starts_with("1>")
            || tok.starts_with("&>"))
}

/// True only when every non-empty top-level segment in `cmd` is a help
/// invocation (`--help`, or `neomind ... -h` / `neomind help ...` / `neomind <domain> help`).
/// Compound commands like `neomind device get 9999 --help; neomind device get 9999`
/// and human-readable `-h` flags (`df -h`, `du -h`, `free -h`) return `false`.
pub(crate) fn shell_command_is_pure_help(cmd: &str) -> bool {
    let segments = split_top_level_shell_segments(cmd);
    if segments.is_empty() {
        return false;
    }
    segments.iter().all(|seg| {
        let head = pre_pipe_segment(seg);
        let raw_tokens = tokenize_pre_pipe_with_quotes(head);
        let mut tokens: Vec<(String, bool)> = Vec::with_capacity(raw_tokens.len());
        let mut iter = raw_tokens.into_iter().peekable();
        while iter
            .peek()
            .is_some_and(|(tok, q)| tokens.is_empty() && is_env_assignment_tok(tok, *q))
        {
            iter.next();
        }
        while let Some((tok, q)) = iter.next() {
            if is_standalone_redirect_op(&tok, q) {
                let _ = iter.next();
                continue;
            }
            if is_inline_redirect_tok(&tok, q) {
                continue;
            }
            tokens.push((tok, q));
        }
        if tokens.is_empty() {
            return false;
        }
        let dd_pos = tokens
            .iter()
            .position(|(tok, q)| !q && tok == "--")
            .unwrap_or(tokens.len());
        let before_dd = &tokens[..dd_pos];
        if before_dd
            .iter()
            .any(|(tok, quoted)| !quoted && tok == "--help")
        {
            return true;
        }
        let Some((bin_tok, bin_quoted)) = tokens.first() else {
            return false;
        };
        let is_neomind = !bin_quoted && (bin_tok == "neomind" || bin_tok.ends_with("/neomind"));
        if !is_neomind {
            return false;
        }
        if before_dd.iter().any(|(tok, quoted)| !quoted && tok == "-h") {
            return true;
        }
        matches!(
            tokens.get(1),
            Some((tok, false)) if tok == "help"
        ) || (tokens.len() == 3 && matches!(tokens.get(2), Some((tok, false)) if tok == "help"))
    })
}

fn body_has_structured_payload(body: &str) -> bool {
    let has_keys = |s: &str| {
        s.contains("\"success\":")
            || s.contains("\"metrics\":")
            || s.contains("\"device\":")
            || s.contains("\"data\":")
            || s.contains("/api/images/")
    };
    if has_keys(body) {
        return true;
    }
    if let Ok(val) = serde_json::from_str::<serde_json::Value>(body)
        && let Some(stdout) = val.get("stdout").and_then(|v| v.as_str())
    {
        if has_keys(stdout) {
            return true;
        }
        let st_trim = stdout.trim();
        if ((st_trim.starts_with('{') && st_trim.ends_with('}'))
            || (st_trim.starts_with('[') && st_trim.ends_with(']')))
            && serde_json::from_str::<serde_json::Value>(st_trim).is_ok()
        {
            return true;
        }
    }
    false
}

fn looks_like_help_tool_observation(messages: &[AgentMessage], idx: usize) -> bool {
    let body = messages[idx].content.as_ref();
    if body_has_structured_payload(body) {
        return false;
    }

    if let Some((prev_idx, prev)) = messages[..idx]
        .iter()
        .enumerate()
        .rev()
        .find(|(_, m)| m.role == "assistant")
        && messages[prev_idx + 1..idx]
            .iter()
            .all(|m| m.role == "tool" || m.role == "system")
        && let Some(calls) = &prev.tool_calls
    {
        let tool_pos = messages[prev_idx + 1..idx]
            .iter()
            .filter(|m| m.role == "tool")
            .count();
        let matched_call = messages[idx]
            .tool_call_id
            .as_deref()
            .filter(|id| !id.is_empty())
            .and_then(|target_id| calls.iter().find(|c| c.id == target_id))
            .or_else(|| calls.get(tool_pos));
        if let Some(call) = matched_call {
            if let Some(cmd) = call.arguments.get("command").and_then(|v| v.as_str()) {
                return shell_command_is_pure_help(cmd);
            }
            return false;
        }
    }

    (body.contains("Usage:") || body.contains("usage:"))
        && (body.contains("Options:") || body.contains("Commands:") || body.contains("--help"))
}

fn parse_leading_json(body: &str) -> Option<serde_json::Value> {
    let trimmed = body.trim();
    if trimmed.is_empty() {
        return None;
    }
    serde_json::Deserializer::from_str(trimmed)
        .into_iter::<serde_json::Value>()
        .next()
        .and_then(Result::ok)
}

fn looks_like_failed_tool_observation(body: &str) -> bool {
    let trimmed = body.trim_start();
    if trimmed.starts_with("Tool execution failed:")
        || (trimmed.starts_with(MASKED_OBSERVATION_PREFIX) && trimmed.contains(", failed,"))
    {
        return true;
    }
    if crate::agent::history_select::tool_outcome_honesty(body)
        == crate::agent::history_select::ToolOutcomeHonesty::Failed
    {
        return true;
    }
    if let Some(v) = parse_leading_json(body) {
        if v.get("exit_code")
            .and_then(|c| c.as_i64())
            .is_some_and(|c| c != 0)
        {
            return true;
        }
        if v.get("success").and_then(|s| s.as_bool()) == Some(false) {
            return true;
        }
    }
    false
}

/// Returns the index floor at or above which `skill` guides stay unmasked.
/// Keeping the current and immediately preceding user turns unmasked lets
/// single-turn tool loops and immediate `"continue"` follow-ups reuse loaded
/// skill docs without re-fetching them, while folding stale `skill` docs
/// that are two or more user turns old.
fn protected_skill_floor(
    messages: &[AgentMessage],
    start: usize,
    end: usize,
    keep_turns: usize,
) -> usize {
    let mut found = 0usize;
    for idx in (start..end.min(messages.len())).rev() {
        if messages[idx].role == "user" {
            found += 1;
            if found >= keep_turns {
                return idx;
            }
        }
    }
    start
}

fn is_protected_skill_observation(msg: &AgentMessage, idx: usize, skill_floor: usize) -> bool {
    idx >= skill_floor && msg.tool_call_name.as_deref() == Some("skill")
}

fn normalize_file_path_for_mask(path: &str) -> String {
    let mut s = path.trim();
    while let Some(rest) = s.strip_prefix("./") {
        s = rest;
    }
    s.to_string()
}

fn extract_path_from_tool_body(body: &str) -> Option<String> {
    let v = parse_leading_json(body)?;
    let raw = v
        .get("data")
        .and_then(|d| d.get("path").or_else(|| d.get("file_path")))
        .or_else(|| v.get("path").or_else(|| v.get("file_path")))
        .and_then(|p| p.as_str())?;
    let norm = normalize_file_path_for_mask(raw);
    (!norm.is_empty()).then_some(norm)
}

fn tool_body_is_effective_mutation(body: &str) -> bool {
    if looks_like_failed_tool_observation(body) {
        return false;
    }
    let Some(v) = parse_leading_json(body) else {
        // Fail closed on non-JSON / plain-text tool outputs or unrecognized stubs.
        return false;
    };
    if v.get("success").and_then(|s| s.as_bool()) == Some(false) {
        return false;
    }
    if v.get("error").is_some_and(|e| !e.is_null())
        || v.get("data")
            .and_then(|d| d.get("error"))
            .is_some_and(|e| !e.is_null())
    {
        return false;
    }
    let identical = v
        .get("data")
        .and_then(|d| d.get("identical"))
        .or_else(|| v.get("identical"))
        .and_then(|b| b.as_bool())
        == Some(true);
    !identical
}

fn find_paired_tool_result_idx(
    messages: &[AgentMessage],
    assistant_idx: usize,
    call_idx: usize,
    call_id: &str,
    expected_tool: &str,
) -> Option<usize> {
    let mut tool_pos = 0usize;
    let mut positional_match = None;
    for (idx, msg) in messages.iter().enumerate().skip(assistant_idx + 1) {
        if msg.role == "system" {
            continue;
        }
        if msg.role != "tool" {
            break;
        }
        if !call_id.is_empty() && msg.tool_call_id.as_deref() == Some(call_id) {
            return Some(idx);
        }
        if tool_pos == call_idx
            && msg
                .tool_call_name
                .as_deref()
                .is_none_or(|n| crate::tools::resolve_tool_name(n) == expected_tool)
        {
            positional_match = Some(idx);
        }
        tool_pos += 1;
    }
    positional_match
}

/// Compact `arguments["content"]` on earlier `file_write` calls that have already
/// been superseded by a later effective `file_write` or `file_edit` to the same path.
/// Records `_compacted_bytes` and `_compacted_lines` so `summarize_tool_args` keeps
/// producing identical summaries for KV-cache stability while preventing stale code
/// versions from bloating context or distorting `assistant_tokens`.
fn compact_superseded_file_write_args_from(
    messages: &mut [AgentMessage],
    start_idx: usize,
) -> usize {
    let start = start_idx.min(messages.len());
    let mut call_paths: std::collections::HashMap<(usize, usize), String> =
        std::collections::HashMap::new();
    let mut latest_file_op: std::collections::HashMap<String, (usize, usize)> =
        std::collections::HashMap::new();

    for (msg_idx, msg) in messages.iter().enumerate().skip(start) {
        if msg.role != "assistant" {
            continue;
        }
        let Some(calls) = msg.tool_calls.as_ref() else {
            continue;
        };
        for (call_idx, tc) in calls.iter().enumerate() {
            let real_name = crate::tools::resolve_tool_name(&tc.name);
            if !matches!(real_name.as_str(), "file_write" | "file_edit") {
                continue;
            }
            let paired_idx = find_paired_tool_result_idx(
                messages,
                msg_idx,
                call_idx,
                &tc.id,
                real_name.as_str(),
            );
            let effective = paired_idx.is_some_and(|t_idx| {
                tool_body_is_effective_mutation(messages[t_idx].content.as_ref())
            });
            let resolved_path = paired_idx
                .and_then(|t_idx| extract_path_from_tool_body(messages[t_idx].content.as_ref()))
                .or_else(|| {
                    tc.arguments
                        .get("path")
                        .or_else(|| tc.arguments.get("file_path"))
                        .and_then(|v| v.as_str())
                        .map(normalize_file_path_for_mask)
                        .filter(|s| !s.is_empty())
                });
            let Some(norm_path) = resolved_path else {
                continue;
            };
            call_paths.insert((msg_idx, call_idx), norm_path.clone());
            if effective {
                latest_file_op
                    .entry(norm_path)
                    .and_modify(|prev| *prev = (*prev).max((msg_idx, call_idx)))
                    .or_insert((msg_idx, call_idx));
            }
        }
    }

    let mut compacted = 0usize;
    for (msg_idx, msg) in messages.iter_mut().enumerate().skip(start) {
        if msg.role != "assistant" {
            continue;
        }
        let Some(calls) = msg.tool_calls.as_mut() else {
            continue;
        };
        for (call_idx, tc) in calls.iter_mut().enumerate() {
            if crate::tools::resolve_tool_name(&tc.name) != "file_write" {
                continue;
            }
            let Some(norm_path) = call_paths.get(&(msg_idx, call_idx)) else {
                continue;
            };
            if latest_file_op
                .get(norm_path)
                .is_none_or(|&latest| (msg_idx, call_idx) >= latest)
            {
                continue;
            }
            let Some(obj) = tc.arguments.as_object_mut() else {
                continue;
            };
            let Some(content_str) = obj.get("content").and_then(|v| v.as_str()) else {
                continue;
            };
            if content_str.len() <= SUPERSEDED_FILE_WRITE_MIN_BYTES {
                continue;
            }
            let bytes = content_str.len();
            let lines = content_str.lines().count();
            obj.insert("_compacted_bytes".to_string(), serde_json::json!(bytes));
            obj.insert("_compacted_lines".to_string(), serde_json::json!(lines));
            obj.insert(
                "content".to_string(),
                serde_json::Value::String(
                    "[superseded file_write content — overwritten by later edit]".to_string(),
                ),
            );
            compacted += 1;
        }
    }
    compacted
}

/// Mask earlier `file_read` tool observations whose file was later overwritten
/// by a successful non-identical `file_write` or `file_edit`.
fn mask_superseded_file_reads_from(
    messages: &mut [AgentMessage],
    start_idx: usize,
    cache: &mut LargeDataCache,
) -> usize {
    let start = start_idx.min(messages.len());
    let mut latest_mutation_idx: std::collections::HashMap<String, usize> =
        std::collections::HashMap::new();
    let mut read_paths: std::collections::HashMap<usize, String> = std::collections::HashMap::new();

    for (msg_idx, msg) in messages.iter().enumerate().skip(start) {
        if msg.role == "assistant"
            && let Some(calls) = msg.tool_calls.as_ref()
        {
            for (call_idx, tc) in calls.iter().enumerate() {
                let real_name = crate::tools::resolve_tool_name(&tc.name);
                let Some(t_idx) = find_paired_tool_result_idx(
                    messages,
                    msg_idx,
                    call_idx,
                    &tc.id,
                    real_name.as_str(),
                ) else {
                    continue;
                };
                if t_idx < start {
                    continue;
                }
                let body = messages[t_idx].content.as_ref();
                let arg_path = tc
                    .arguments
                    .get("path")
                    .or_else(|| tc.arguments.get("file_path"))
                    .and_then(|v| v.as_str())
                    .map(normalize_file_path_for_mask)
                    .filter(|s| !s.is_empty());
                if real_name == "file_read" {
                    if !looks_like_failed_tool_observation(body)
                        && let Some(p) = extract_path_from_tool_body(body).or(arg_path)
                    {
                        read_paths.insert(t_idx, p);
                    }
                } else if matches!(real_name.as_str(), "file_write" | "file_edit")
                    && tool_body_is_effective_mutation(body)
                    && let Some(p) = extract_path_from_tool_body(body).or(arg_path)
                {
                    latest_mutation_idx
                        .entry(p)
                        .and_modify(|prev| *prev = (*prev).max(t_idx))
                        .or_insert(t_idx);
                }
            }
        } else if msg.role == "tool" {
            match msg.tool_call_name.as_deref() {
                Some("file_read") => {
                    if !read_paths.contains_key(&msg_idx)
                        && !looks_like_failed_tool_observation(msg.content.as_ref())
                        && let Some(p) = extract_path_from_tool_body(msg.content.as_ref())
                    {
                        read_paths.insert(msg_idx, p);
                    }
                }
                Some("file_write" | "file_edit") => {
                    let body = msg.content.as_ref();
                    if tool_body_is_effective_mutation(body)
                        && let Some(p) = extract_path_from_tool_body(body)
                    {
                        latest_mutation_idx
                            .entry(p)
                            .and_modify(|prev| *prev = (*prev).max(msg_idx))
                            .or_insert(msg_idx);
                    }
                }
                _ => {}
            }
        }
    }

    let mut masked = 0usize;
    for (idx, msg) in messages.iter_mut().enumerate().skip(start) {
        if msg.role != "tool" || msg.tool_call_name.as_deref() != Some("file_read") {
            continue;
        }
        if is_file_read_cached_window(msg) || msg.content.starts_with(MASKED_OBSERVATION_PREFIX) {
            continue;
        }
        let Some(path) = read_paths.get(&idx) else {
            continue;
        };
        if path.starts_with("$cached:")
            || latest_mutation_idx
                .get(path)
                .is_none_or(|&mut_idx| mut_idx <= idx)
        {
            continue;
        }
        let body = msg.content.as_ref();
        let cached_ref = crate::agent::history_select::extract_own_slim_cached_ref(body)
            .unwrap_or_else(|| cache.store_masked_observation("file_read", body));
        msg.content = format!(
            "{MASKED_OBSERVATION_PREFIX} tool=file_read, {}B, stale — file was overwritten by a later edit (ref={cached_ref}); call file_read again before file_edit if you need current lines]",
            body.len(),
        )
        .into();
        masked += 1;
    }
    masked
}

/// Scale the prior-turn bulky observation threshold to the opened context
/// budget: keeps small edge windows (<=16K) at 6 KB while letting 64K/128K
/// sessions retain moderate CLI outputs (~18 KB `device list`) across turns
/// instead of triggering 18-call `$cached` read-back thrashing.
fn prior_bulky_min_bytes_for_budget(history_budget: usize) -> usize {
    (history_budget.saturating_mul(4) / 10).clamp(OBS_MASK_PRIOR_BULKY_MIN_BYTES, 48_000)
}

/// Deterministically fold noisy tool observations (`--help`, failed tool calls,
/// stale skill guides, and bulky outputs) from completed prior user turns
/// before `prior_end_idx` in the cloned LLM request window (never mutating persisted
/// `state.memory`). Preserves the immediately preceding user turn's `skill` guides
/// so follow-up turns (e.g. `"继续"`) keep active CLI/workflow syntax without re-loading.
pub(crate) fn fold_prior_turn_tool_observations_with_budget(
    messages: &mut [AgentMessage],
    unsummarized_start: usize,
    prior_end_idx: usize,
    history_budget: usize,
    cache: &mut LargeDataCache,
) -> usize {
    let end = prior_end_idx.min(messages.len());
    let start = unsummarized_start.min(end);
    let skill_floor = protected_skill_floor(messages, start, end, 1);
    let bulky_min_bytes = prior_bulky_min_bytes_for_budget(history_budget);
    let mut folded = 0usize;
    for idx in start..end {
        if messages[idx].role != "tool"
            || is_protected_skill_observation(&messages[idx], idx, skill_floor)
        {
            continue;
        }
        let body = messages[idx].content.as_ref();
        let is_help = looks_like_help_tool_observation(messages, idx);
        let is_failed = looks_like_failed_tool_observation(body);
        let is_skill = messages[idx].tool_call_name.as_deref() == Some("skill");
        let min_bytes = if is_help || is_failed || is_skill {
            OBS_MASK_PRIOR_NOISE_MIN_BYTES
        } else if body.len() >= bulky_min_bytes && !is_file_read_cached_window(&messages[idx]) {
            bulky_min_bytes
        } else {
            continue;
        };
        if mask_single_tool_observation_with_min(&mut messages[idx], cache, min_bytes) {
            folded += 1;
        }
    }
    folded
}

/// Apply hysteresis-gated, deterministic reversible observation masking on a
/// cloned LLM request window without mutating persisted `state.memory`.
///
/// Messages in `unsummarized_start..*mask_up_to` are deterministically re-masked
/// so the prompt prefix stays byte-identical across turns. Only when the masked
/// unsummarized window exceeds [`OBS_MASK_SOFT_WATERMARK_PCT`] of `history_budget`
/// does `*mask_up_to` advance in one atomic batch up to `protect_from` (keeping
/// `keep_recent_tools.max(2)` recent tool outputs and the latest complete tool
/// interaction verbatim).
#[cfg(test)]
pub(crate) fn apply_reversible_observation_masking(
    messages: &mut [AgentMessage],
    unsummarized_start: usize,
    mask_up_to: &mut usize,
    history_budget: usize,
    keep_recent_tools: usize,
    cache: &mut LargeDataCache,
) -> usize {
    apply_reversible_observation_masking_with_replay(
        messages,
        unsummarized_start,
        mask_up_to,
        history_budget,
        keep_recent_tools,
        cache,
        false,
    )
}

#[cfg(test)]
pub(crate) fn apply_reversible_observation_masking_with_replay(
    messages: &mut [AgentMessage],
    unsummarized_start: usize,
    mask_up_to: &mut usize,
    history_budget: usize,
    keep_recent_tools: usize,
    cache: &mut LargeDataCache,
    replay_reasoning: bool,
) -> usize {
    apply_reversible_observation_masking_with_opts(
        messages,
        unsummarized_start,
        mask_up_to,
        history_budget,
        keep_recent_tools,
        cache,
        MessageTokenOptions {
            replay_reasoning,
            native_tool_calls: false,
        },
        None,
    )
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn apply_reversible_observation_masking_with_opts(
    messages: &mut [AgentMessage],
    unsummarized_start: usize,
    mask_up_to: &mut usize,
    history_budget: usize,
    keep_recent_tools: usize,
    cache: &mut LargeDataCache,
    token_opts: MessageTokenOptions,
    obs_mask_abs_cap: Option<usize>,
) -> usize {
    if messages.is_empty() {
        *mask_up_to = 0;
        return 0;
    }
    let keep_n = keep_recent_tools.max(2);
    let mut seen_tools = 0usize;
    let mut raw_protect_from = 0usize;
    for (idx, msg) in messages.iter().enumerate().rev() {
        if msg.role == "tool" {
            seen_tools += 1;
            if seen_tools == keep_n {
                raw_protect_from = idx;
                break;
            }
        }
    }
    if seen_tools < keep_n {
        raw_protect_from = 0;
    }

    if let Some((latest_idx, _)) = latest_complete_tool_result_indexed(messages) {
        let groups = partition_agent_groups(messages);
        if let Some((latest_group_start, _)) = groups
            .iter()
            .find(|(start, g)| latest_idx >= *start && latest_idx < *start + g.len())
        {
            raw_protect_from = raw_protect_from.min(*latest_group_start);
        }
    }

    let protect_from = align_end_to_tool_group_boundary(messages, raw_protect_from);
    *mask_up_to = (*mask_up_to).min(protect_from);

    let clamped_start = unsummarized_start.min(messages.len());
    // Skill guides loaded in the current or immediately preceding user turn are
    // never masked: masking them mid-task forces re-loads that only return an
    // `already_present` ack, leaving the model without the guide body.
    let skill_floor = protected_skill_floor(messages, clamped_start, messages.len(), 2);
    let mut total_masked = 0usize;
    if *mask_up_to > clamped_start {
        for (idx, msg) in messages
            .iter_mut()
            .enumerate()
            .take(*mask_up_to)
            .skip(clamped_start)
        {
            if is_protected_skill_observation(msg, idx, skill_floor) {
                continue;
            }
            if mask_single_tool_observation(msg, cache) {
                total_masked += 1;
            }
        }
    }

    let tokens_after_existing: usize = messages[clamped_start..]
        .iter()
        .map(|m| estimate_message_tokens_for_opts(m, token_opts))
        .sum();
    let (watermark, low_watermark) = masking_watermarks(history_budget, obs_mask_abs_cap);
    let batch_start = (*mask_up_to).max(clamped_start);

    if history_budget > 0 && tokens_after_existing > watermark && protect_from > batch_start {
        // Progressive, oldest-first: fold only as many observations as needed
        // to get back under the low watermark, keeping the rest verbatim.
        let old_up_to = *mask_up_to;
        let mut tokens = tokens_after_existing;
        let mut newly_masked = 0usize;
        let mut last_masked: Option<usize> = None;
        for (idx, msg) in messages
            .iter_mut()
            .enumerate()
            .take(protect_from)
            .skip(batch_start)
        {
            if tokens <= low_watermark {
                break;
            }
            if is_protected_skill_observation(msg, idx, skill_floor) {
                continue;
            }
            let before = estimate_message_tokens_for_opts(msg, token_opts);
            if mask_single_tool_observation(msg, cache) {
                let after = estimate_message_tokens_for_opts(msg, token_opts);
                tokens = tokens.saturating_sub(before).saturating_add(after);
                newly_masked += 1;
                last_masked = Some(idx);
            }
        }
        if let Some(last) = last_masked {
            *mask_up_to = (last + 1).min(protect_from).max(old_up_to);
            total_masked += newly_masked;
            tracing::info!(
                category = "context",
                old_up_to,
                new_up_to = *mask_up_to,
                newly_masked,
                tokens_before = tokens_after_existing,
                tokens_after = tokens,
                watermark,
                low_watermark,
                "reversible_observation_mask_batch"
            );
        }
    }

    total_masked
}

/// `(high, low)` masking watermarks in tokens, derived from the history budget
/// (i.e. from the opened context window). An optional absolute cap bounds the
/// high mark and scales the low mark proportionally.
pub(crate) fn masking_watermarks(history_budget: usize, abs_cap: Option<usize>) -> (usize, usize) {
    let high_pct = history_budget.saturating_mul(OBS_MASK_SOFT_WATERMARK_PCT) / 100;
    let high = abs_cap.map_or(high_pct, |cap| high_pct.min(cap));
    let low = high.saturating_mul(OBS_MASK_LOW_WATERMARK_PCT) / OBS_MASK_SOFT_WATERMARK_PCT;
    (high, low)
}

/// Shared wrapper called by both `prepare_turn_history_and_budget` and
/// `TurnContext::build_for_llm_with_masking` to apply reversible masking on a
/// drained history window and persist only the watermark + archived payloads on
/// `AgentInternalState` (never mutating `state.memory`).
#[cfg(test)]
pub(crate) fn apply_turn_observation_masking(
    messages: &mut [AgentMessage],
    drained: usize,
    summary: Option<&str>,
    adjusted_up_to: Option<u64>,
    budget: usize,
    state: &mut AgentInternalState,
) -> usize {
    apply_turn_observation_masking_with_replay(
        messages,
        drained,
        summary,
        adjusted_up_to,
        budget,
        state,
        false,
    )
}

#[cfg(test)]
pub(crate) fn apply_turn_observation_masking_with_replay(
    messages: &mut [AgentMessage],
    drained: usize,
    summary: Option<&str>,
    adjusted_up_to: Option<u64>,
    budget: usize,
    state: &mut AgentInternalState,
    replay_reasoning: bool,
) -> usize {
    apply_turn_observation_masking_with_opts(
        messages,
        drained,
        summary,
        adjusted_up_to,
        budget,
        state,
        MessageTokenOptions {
            replay_reasoning,
            native_tool_calls: false,
        },
        None,
        None,
    )
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn apply_turn_observation_masking_with_opts(
    messages: &mut [AgentMessage],
    drained: usize,
    summary: Option<&str>,
    adjusted_up_to: Option<u64>,
    budget: usize,
    state: &mut AgentInternalState,
    token_opts: MessageTokenOptions,
    obs_mask_abs_cap: Option<usize>,
    fold_prior_before_mem_idx: Option<usize>,
) -> usize {
    let unsummarized_start = adjusted_up_to
        .map(|u| (u as usize).saturating_add(1))
        .unwrap_or(0)
        .min(messages.len());
    for msg in messages[unsummarized_start..].iter_mut() {
        if msg.role == "assistant"
            && neomind_llm_loop::narration_guard::is_repetitive_output_loop(&msg.content)
        {
            msg.content = neomind_llm_loop::narration_guard::sanitize_repetitive_loop_for_history(
                &msg.content,
            )
            .into();
        }
    }
    let summary_tokens = summary_budget_tokens(summary);
    let history_budget = budget.saturating_sub(summary_tokens);
    let config = CompactionConfig::for_context_size(history_budget);
    compact_superseded_file_write_args_from(messages, unsummarized_start);
    let stale_reads =
        mask_superseded_file_reads_from(messages, unsummarized_start, &mut state.large_data_cache);
    let mut prior_folded = stale_reads;
    if let Some(prior_end_mem) = fold_prior_before_mem_idx {
        let local_prior_end = prior_end_mem.saturating_sub(drained).min(messages.len());
        prior_folded += fold_prior_turn_tool_observations_with_budget(
            messages,
            unsummarized_start,
            local_prior_end,
            history_budget,
            &mut state.large_data_cache,
        );
    }
    let mut local_mask_up_to = state.observation_mask_up_to.saturating_sub(drained);
    let masked = apply_reversible_observation_masking_with_opts(
        messages,
        unsummarized_start,
        &mut local_mask_up_to,
        history_budget,
        config.keep_recent_tool_results,
        &mut state.large_data_cache,
        token_opts,
        obs_mask_abs_cap,
    );
    state.observation_mask_up_to = state
        .observation_mask_up_to
        .max(local_mask_up_to.saturating_add(drained));
    masked + prior_folded
}

/// Result of a single tool execution with metadata
pub(crate) struct ToolExecutionResult {
    pub(crate) _name: String,
    pub(crate) arguments: serde_json::Value,
    pub(crate) result: std::result::Result<crate::toolkit::ToolOutput, crate::toolkit::ToolError>,
    /// Round 2 Operation ID when this call was tracked as a mutating write.
    pub(crate) operation_id: Option<String>,
    /// Stable per-call ID shared across ToolCallStart / ToolOutputDelta / ToolCallEnd.
    pub(crate) call_id: String,
    /// Actual wall execution duration in milliseconds.
    pub(crate) duration_ms: u64,
    /// Whether `ToolCallStart` was already emitted in real time by `tool_batch`.
    pub(crate) start_emitted: bool,
    /// Whether this call was refused pre-execution by a harness circuit breaker
    /// (e.g. repeated-failure `LOOP BREAK`, unknown-tool breaker, or `web_search`
    /// circuit breaker) rather than executing a tool.
    pub(crate) refused_by_breaker: bool,
}

/// Build context window with optional conversation summary injection.
///
/// When a summary is provided, messages up to `summary_up_to_index` are removed
/// and a system message with the summary is prepended to the context.
#[cfg(test)]
pub(crate) fn build_context_window_with_summary(
    messages: &[AgentMessage],
    max_tokens: usize,
    summary: Option<&str>,
    summary_up_to_index: Option<u64>,
) -> Vec<AgentMessage> {
    build_context_window_with_summary_tracked(messages, max_tokens, summary, summary_up_to_index).0
}

/// Context-window build outcome. `latest_tool_feedback_dropped` is set when
/// hard-budget eviction removed the newest complete assistant+tool group
/// **after** at most one automatic recover attempt.
pub(crate) struct ContextWindowBuild {
    pub messages: Vec<AgentMessage>,
    #[allow(dead_code)]
    pub pressure: bool,
    pub latest_tool_feedback_dropped: bool,
    /// True when the builder ran one compress/digest reassembly before
    /// deciding whether to keep or drop latest tool feedback.
    pub auto_recover_attempted: bool,
    /// Number of unsummarized (`filtered`) messages actually evicted by the
    /// outer context window builder (measured before summary system-message
    /// insertion so already-summarized prefix messages are never double-counted).
    pub outer_dropped: usize,
    /// Estimated tokens of the unsummarized history + summary before outer trim.
    pub estimated_before: usize,
}

#[cfg(test)]
pub(crate) fn build_context_window_with_summary_tracked(
    messages: &[AgentMessage],
    max_tokens: usize,
    summary: Option<&str>,
    summary_up_to_index: Option<u64>,
) -> (Vec<AgentMessage>, bool) {
    let built = build_context_window_with_summary_marked(
        messages,
        max_tokens,
        summary,
        summary_up_to_index,
    );
    (
        built.messages,
        built.pressure || built.latest_tool_feedback_dropped,
    )
}

#[cfg(test)]
pub(crate) fn build_context_window_with_summary_marked(
    messages: &[AgentMessage],
    max_tokens: usize,
    summary: Option<&str>,
    summary_up_to_index: Option<u64>,
) -> ContextWindowBuild {
    build_context_window_with_summary_marked_with_opts(
        messages,
        max_tokens,
        summary,
        summary_up_to_index,
        None,
        MessageTokenOptions::default(),
    )
}

pub(crate) fn build_context_window_with_summary_marked_with_opts(
    messages: &[AgentMessage],
    max_tokens: usize,
    summary: Option<&str>,
    summary_up_to_index: Option<u64>,
    cap_budget_hint: Option<usize>,
    token_opts: MessageTokenOptions,
) -> ContextWindowBuild {
    // [summary budget] The injected summary is part of the history payload
    // and must COUNT against it — it used to be inserted after the budget
    // was enforced (and system messages are exempt from the hard-budget
    // eviction below), so a long summary chain could push the final context
    // past the window it was derived from. Reserve its tokens up front.
    let summary_tokens = summary_budget_tokens(summary);
    let history_budget = max_tokens.saturating_sub(summary_tokens);

    // Adapt compaction to model capacity — larger contexts get gentler treatment
    let config = CompactionConfig::for_context_size(history_budget);

    // Recent user instructions stay verbatim even when their surrounding
    // tool history is summarized. They still count against the window budget.
    let protected_users = protected_user_indices(messages);
    let latest_user_idx = messages.iter().rposition(|m| m.role == "user");
    // Prefer session-invariant `(max_ctx * 2) / 3` hint (aligned with
    // summarization.rs) so EWMA calibration jitter does not toggle covered
    // protected users in/out across rounds and break KV-prefix stability.
    let covered_protected_token_cap =
        covered_protected_user_token_cap(cap_budget_hint.unwrap_or(history_budget));

    // Filter out summarized messages if summary exists
    let raw_filtered: Vec<AgentMessage> =
        if let (Some(_summary), Some(up_to)) = (summary, summary_up_to_index) {
            messages
                .iter()
                .enumerate()
                .filter(|(i, msg)| {
                    (*i as u64) > up_to
                        || (protected_users.contains(i)
                            && (Some(*i) == latest_user_idx
                                || estimate_message_tokens_for_opts(msg, token_opts)
                                    <= covered_protected_token_cap))
                })
                .map(|(_, msg)| msg.clone())
                .collect()
        } else {
            messages.to_vec()
        };
    // Defensive guard: never emit an orphan `role == "tool"` message without
    // a preceding `role == "assistant"` in its contiguous tool block.
    let mut filtered = Vec::with_capacity(raw_filtered.len());
    let mut prev_allows_tool = false;
    for msg in raw_filtered {
        if msg.role == "tool" {
            if prev_allows_tool {
                filtered.push(msg);
            }
            continue;
        }
        prev_allows_tool = msg.role == "assistant";
        filtered.push(msg);
    }

    let filtered_tokens: usize = filtered
        .iter()
        .map(|m| estimate_message_tokens_for_opts(m, token_opts))
        .sum();
    let estimated_before = filtered_tokens.saturating_add(summary_tokens);
    let pressure = filtered_tokens > history_budget || summary_tokens > max_tokens;

    // Build context window from filtered messages
    let built = build_context_window_with_config_build_with_opts(
        &filtered,
        history_budget,
        &config,
        token_opts,
    );
    let outer_dropped = filtered.len().saturating_sub(built.messages.len());
    let mut result = built.messages;
    let latest_tool_feedback_dropped = built.latest_tool_feedback_dropped;
    let auto_recover_attempted = built.auto_recover_attempted;

    // Inject summary as a system message at the beginning (after any existing system messages)
    if let Some(summary_text) = summary
        && !summary_text.is_empty()
    {
        // Deduplicate against deterministic `filtered` (post-`up_to` +
        // stable cap, BEFORE per-round hard-budget eviction) so budget
        // pressure never mutates the leading summary system message and
        // invalidates the KV prefix across rounds.
        let live_user_bodies: Vec<String> = filtered
            .iter()
            .filter(|m| m.role == "user")
            .map(|m| m.content.trim().replace('\n', " "))
            .filter(|s| !s.is_empty())
            .collect();
        let inject_text = dedupe_verbatim_against_live_users(summary_text, &live_user_bodies);
        let summary_msg = AgentMessage::system(format!(
            "{}{}",
            super::super::types::CONVERSATION_SUMMARY_PREFIX,
            inject_text
        ));
        // Find insertion point: after system messages, before other messages
        let insert_pos = result.iter().take_while(|m| m.role == "system").count();
        result.insert(insert_pos, summary_msg);
    }

    ContextWindowBuild {
        messages: result,
        pressure: pressure || auto_recover_attempted,
        latest_tool_feedback_dropped,
        auto_recover_attempted,
        outer_dropped,
        estimated_before,
    }
}

/// Unmarked hard-budget window (drops the drop-flag). Prefer
/// [`build_context_window_with_config_marked`] when callers need to know if
/// the latest tool group was evicted.
///
/// Build context window with custom compaction configuration.
///
/// This function applies the compaction strategy to AgentMessage sequences,
/// which are the primary message type used in the agent system.
///
/// ## Parameters
/// - `messages`: The message history to compact
/// - `max_tokens`: Maximum tokens available for history
/// - `config`: Compaction configuration
#[allow(dead_code)] // public/test helper; live loop uses the `_marked` variant
pub fn build_context_window_with_config(
    messages: &[AgentMessage],
    max_tokens: usize,
    config: &CompactionConfig,
) -> Vec<AgentMessage> {
    build_context_window_with_config_marked(messages, max_tokens, config).0
}

/// Unmarked helper kept for call sites that only need `(messages, dropped)`.
fn build_context_window_with_config_marked(
    messages: &[AgentMessage],
    max_tokens: usize,
    config: &CompactionConfig,
) -> (Vec<AgentMessage>, bool) {
    let built = build_context_window_with_config_build_with_opts(
        messages,
        max_tokens,
        config,
        MessageTokenOptions::default(),
    );
    (built.messages, built.latest_tool_feedback_dropped)
}

fn agent_group_is_complete_tool_interaction(group: &[AgentMessage]) -> bool {
    let has_tool = group.iter().any(|m| m.role == "tool");
    let has_assistant = group.iter().any(|m| m.role == "assistant");
    has_tool && has_assistant
}

/// Latest complete tool result plus its absolute index in `messages`.
///
/// Protects tool feedback from the active loop (`0` subsequent user messages)
/// or an immediate follow-up turn (`1` subsequent user message, e.g. retry).
/// Ancient tool results buried `>= 2` user turns back no longer trigger
/// `force_budget_recover` or strip tools on unrelated newer turns.
fn latest_complete_tool_result_indexed(
    messages: &[AgentMessage],
) -> Option<(usize, &AgentMessage)> {
    let mut i = messages.len();
    let mut subsequent_users = 0usize;
    while i > 0 {
        let end = i - 1;
        if messages[end].role == "user" {
            subsequent_users += 1;
            if subsequent_users >= 2 {
                return None;
            }
            i = end;
            continue;
        }
        if messages[end].role != "tool" {
            i = end;
            continue;
        }
        let mut start = end;
        while start > 0 && messages[start - 1].role == "tool" {
            start -= 1;
        }
        if start > 0 && messages[start - 1].role == "assistant" {
            return Some((end, &messages[end]));
        }
        i = start;
    }
    None
}

fn latest_complete_tool_result(messages: &[AgentMessage]) -> Option<&AgentMessage> {
    latest_complete_tool_result_indexed(messages).map(|(_, m)| m)
}

/// Whether `selected` still carries the input's **same** latest tool feedback.
///
/// Survives only when:
/// - a reserved/compressed copy stamped with that call's `feedback_src=<index>`
///   on `tool_call_id` (or legacy body stamp), or
/// - the original body is present verbatim **and** that body is unique among
///   input tool results (identical JSON from an older call must not count).
///
/// Same tool name alone, a sibling tool in the same group stamped with a
/// *different* call position, generic `[truncated`, or a duplicate earlier
/// body with the same JSON, does **not** count.
fn agent_latest_tool_feedback_survives(input: &[AgentMessage], selected: &[AgentMessage]) -> bool {
    let Some((src_index, fb)) = latest_complete_tool_result_indexed(input) else {
        return true;
    };
    let marker = feedback_src_marker(src_index);
    if selected
        .iter()
        .any(|m| message_carries_feedback_src(m, marker.as_str()))
    {
        return true;
    }
    let same_body_count = input
        .iter()
        .filter(|m| m.role == "tool" && m.content.as_ref() == fb.content.as_ref())
        .count();
    same_body_count == 1
        && selected
            .iter()
            .any(|m| m.role == "tool" && m.content.as_ref() == fb.content.as_ref())
}

/// Stamp each tool in a group with **its own** absolute call-position index
/// via `tool_call_id` (body left pristine). Sibling tools in a parallel
/// multi-tool turn must not share one stamp — otherwise a kept read can
/// false-survive a dropped write.
fn stamp_group_by_call_position(group: Vec<AgentMessage>, group_start: usize) -> Vec<AgentMessage> {
    group
        .into_iter()
        .enumerate()
        .map(|(offset, mut m)| {
            if m.role == "tool" {
                stamp_feedback_src_id(&mut m, group_start + offset);
            }
            m
        })
        .collect()
}

fn log_hard_budget_shares(
    max_tokens: usize,
    messages: &[AgentMessage],
    auto_recover: bool,
    dropped: bool,
    token_opts: MessageTokenOptions,
) {
    let mut user_tokens = 0usize;
    let mut tool_tokens = 0usize;
    let mut assistant_tokens = 0usize;
    let mut system_tokens = 0usize;
    let mut latest_tool_tokens = 0usize;
    if let Some(fb) = latest_complete_tool_result(messages) {
        latest_tool_tokens = estimate_message_tokens_for_opts(fb, token_opts);
    }
    for m in messages {
        let t = estimate_message_tokens_for_opts(m, token_opts);
        match m.role.as_str() {
            "user" => user_tokens += t,
            "tool" => tool_tokens += t,
            "assistant" => assistant_tokens += t,
            "system" => system_tokens += t,
            _ => {}
        }
    }
    tracing::info!(
        category = "context",
        budget = max_tokens,
        user_tokens,
        tool_tokens,
        assistant_tokens,
        system_tokens,
        latest_tool_tokens,
        auto_recover,
        dropped,
        "hard_budget_share"
    );
}

/// Compress tool bodies inside a group so it fits `max_tokens` (honesty rules).
/// After compress, stamp each tool by absolute call position on `tool_call_id`
/// (bodies stay free of `feedback_src=` pollution).
fn compress_agent_tool_group(
    group: &[AgentMessage],
    max_tokens: usize,
    group_start: usize,
    token_opts: MessageTokenOptions,
) -> Option<Vec<AgentMessage>> {
    if max_tokens == 0 {
        return None;
    }
    let mut out = group.to_vec();
    for _ in 0..8 {
        let cost: usize = out
            .iter()
            .map(|m| estimate_message_tokens_for_opts(m, token_opts))
            .sum();
        if cost <= max_tokens {
            return Some(stamp_group_by_call_position(out, group_start));
        }
        let Some(idx) = out
            .iter()
            .enumerate()
            .filter(|(_, m)| m.role == "tool")
            .max_by_key(|(_, m)| estimate_message_tokens_for_opts(m, token_opts))
            .map(|(i, _)| i)
        else {
            break;
        };
        let name = out[idx].tool_call_name.as_deref().unwrap_or("tool");
        let body = out[idx].content.as_ref();
        let target_chars = (body.chars().count() / 2).max(120);
        let compressed =
            crate::agent::history_select::compress_agent_tool_body(name, body, target_chars);
        if compressed.as_str() == body {
            let stub = crate::agent::history_select::stub_agent_tool_body(name, body);
            if stub.as_str() == body {
                break;
            }
            out[idx].content = stub.into();
        } else {
            out[idx].content = compressed.into();
        }
    }
    let cost: usize = out
        .iter()
        .map(|m| estimate_message_tokens_for_opts(m, token_opts))
        .sum();
    if cost <= max_tokens {
        return Some(stamp_group_by_call_position(out, group_start));
    }
    for msg in &mut out {
        if msg.role == "tool" {
            let name = msg.tool_call_name.as_deref().unwrap_or("tool");
            let stub =
                crate::agent::history_select::stub_agent_tool_body(name, msg.content.as_ref());
            msg.content = stub.into();
        }
    }
    let cost: usize = out
        .iter()
        .map(|m| estimate_message_tokens_for_opts(m, token_opts))
        .sum();
    if cost > max_tokens {
        for msg in &mut out {
            if msg.role == "assistant" {
                msg.thinking = None;
                msg.raw_thinking = None;
                if let Some(calls) = msg.tool_calls.as_mut() {
                    for call in calls {
                        let arg_chars = serde_json::to_string(&call.arguments)
                            .map(|s| s.chars().count())
                            .unwrap_or(0);
                        if arg_chars > 240 {
                            call.arguments = serde_json::json!({
                                "_compacted_args": true,
                                "orig_chars": arg_chars,
                            });
                        }
                        call.result = None;
                    }
                }
                if msg.content.chars().count() > 160 {
                    let preview: String = msg.content.chars().take(160).collect();
                    msg.content = format!("{preview}… [compacted for hard budget]").into();
                }
            }
        }
    }
    let cost: usize = out
        .iter()
        .map(|m| estimate_message_tokens_for_opts(m, token_opts))
        .sum();
    (cost <= max_tokens).then(|| stamp_group_by_call_position(out, group_start))
}

/// Digest an older tool/assistant group into a short non-executable stub.
/// Never claims a write was sent unless structured success is present.
/// Does **not** stamp `feedback_src` — older digests must not masquerade as
/// the latest tool feedback.
fn digest_older_group(group: &[AgentMessage]) -> Vec<AgentMessage> {
    let mut out = Vec::new();
    for msg in group {
        match msg.role.as_str() {
            "user" | "system" => out.push(msg.clone()),
            "tool" => {
                let name = msg.tool_call_name.as_deref().unwrap_or("tool");
                let outcome =
                    crate::agent::history_select::tool_outcome_honesty(msg.content.as_ref());
                let status = match outcome {
                    crate::agent::history_select::ToolOutcomeHonesty::Success => {
                        "success=true (structured)"
                    }
                    crate::agent::history_select::ToolOutcomeHonesty::Failed => {
                        "success=false (structured)"
                    }
                    crate::agent::history_select::ToolOutcomeHonesty::Unknown => {
                        "write_status=unknown — do not claim sent/displayed"
                    }
                };
                let cached_note =
                    crate::agent::history_select::extract_cached_data_ref(msg.content.as_ref())
                        .map(|r| format!(" cached_ref={r}."))
                        .unwrap_or_default();
                let stub = format!(
                    "[compacted older tool] Previously called {name}. {status}.{cached_note} Full body omitted for hard budget; do not repeat or replay writes."
                );
                out.push(AgentMessage {
                    content: stub.into(),
                    ..msg.clone()
                });
            }
            "assistant" => {
                let preview: String = msg.content.chars().take(80).collect();
                out.push(AgentMessage {
                    content: format!("[compacted older assistant] {preview}…").into(),
                    tool_calls: None,
                    // Drop reasoning so hard-budget compaction is not bypassed
                    // by verbatim reasoning replay.
                    thinking: None,
                    raw_thinking: None,
                    ..msg.clone()
                });
            }
            _ => {}
        }
    }
    out
}

/// One automatic recover: keep user/system wording whole first, then reserve
/// the latest tool feedback in what is left (compressing the tool bodies —
/// never the user's words), then digest older bulky groups into the rest.
/// Does **not** execute tools or replay writes — pure reassembly of the
/// request window.
///
/// User messages carry the conversation's exact wording (see
/// `hard_budget_evicts_user_messages_last`), so they are never truncated
/// here. When they alone overflow the budget, the group-aware eviction below
/// drops the OLDEST ones whole — the same order as the primary selection.
fn auto_recover_keep_latest_feedback(
    messages: &[AgentMessage],
    max_tokens: usize,
    token_opts: MessageTokenOptions,
) -> Vec<AgentMessage> {
    let groups = partition_agent_groups(messages);
    let latest_group_idx = groups
        .iter()
        .rposition(|(_, g)| agent_group_is_complete_tool_interaction(g));
    let feedback_src = latest_complete_tool_result_indexed(messages).map(|(i, _)| i);
    let src_marker = feedback_src.map(feedback_src_marker);

    let mut selected: Vec<Option<Vec<AgentMessage>>> = vec![None; groups.len()];

    // User/system wording is reserved whole, up front.
    let critical_tokens: usize = messages
        .iter()
        .filter(|m| m.role == "system" || m.role == "user")
        .map(|m| estimate_message_tokens_for_opts(m, token_opts))
        .sum();
    // Everything else — the latest feedback and older digests — shares this.
    let tool_budget = max_tokens.saturating_sub(critical_tokens);
    let mut used = 0usize;

    // Reserve latest complete tool interaction in the remaining room,
    // compressing its tool bodies to fit. Stamp each tool by its absolute
    // call position (not one shared stamp).
    if let Some(idx) = latest_group_idx {
        let (group_start, group) = &groups[idx];
        let cost: usize = group
            .iter()
            .map(|m| estimate_message_tokens_for_opts(m, token_opts))
            .sum();
        let reserved = if cost <= tool_budget {
            Some(stamp_group_by_call_position(group.clone(), *group_start))
        } else {
            compress_agent_tool_group(group, tool_budget, *group_start, token_opts)
        };
        if let Some(reserved) = reserved {
            used = reserved
                .iter()
                .map(|m| estimate_message_tokens_for_opts(m, token_opts))
                .sum();
            selected[idx] = Some(reserved);
        }
        // If still cannot reserve → leave empty; caller marks drop.
    }

    // Newest-first fill: users/system verbatim, older tool history as digests.
    for (i, (_start, group)) in groups.iter().enumerate().rev() {
        if selected[i].is_some() {
            continue;
        }
        let is_critical = group.iter().any(|m| m.role == "system" || m.role == "user");
        if is_critical {
            selected[i] = Some(group.clone());
            continue;
        }
        let digest = digest_older_group(group);
        let cost: usize = digest
            .iter()
            .map(|m| estimate_message_tokens_for_opts(m, token_opts))
            .sum();
        if used + cost <= tool_budget {
            used += cost;
            selected[i] = Some(digest);
        }
    }

    let mut out: Vec<AgentMessage> = selected.into_iter().flatten().flatten().collect();
    let mut total: usize = out
        .iter()
        .map(|m| estimate_message_tokens_for_opts(m, token_opts))
        .sum();
    if total > max_tokens {
        // Prefer keeping the lineage-stamped latest feedback (not any same-named tool).
        let protects_latest = |m: &AgentMessage| {
            src_marker
                .as_ref()
                .is_some_and(|mk| message_carries_feedback_src(m, mk.as_str()))
        };
        evict_until_fits(&mut out, &mut total, max_tokens, token_opts, |m| {
            m.role != "system" && m.role != "user" && !protects_latest(m)
        });
        evict_until_fits(&mut out, &mut total, max_tokens, token_opts, |m| {
            m.role != "system"
        });
    }
    out
}

fn select_window_prefer_latest_feedback(
    working: &[AgentMessage],
    max_tokens: usize,
    config: &CompactionConfig,
    total_tokens: usize,
    // Absolute index of the latest tool result in the input history
    // (pre-soft-compact). Used when protecting the latest stamp on eviction.
    feedback_src: Option<usize>,
    token_opts: MessageTokenOptions,
) -> Vec<AgentMessage> {
    let groups = partition_agent_groups(working);
    let latest_group_idx = groups
        .iter()
        .rposition(|(_, g)| agent_group_is_complete_tool_interaction(g));
    let src_marker = feedback_src.map(feedback_src_marker);

    let mut selected: Vec<Option<Vec<AgentMessage>>> = vec![None; groups.len()];
    let mut used = 0usize;
    let mut kept_message_count = 0usize;

    // Phase 1: reserve latest complete tool interaction (compress if needed).
    if let Some(idx) = latest_group_idx {
        let (group_start, group) = &groups[idx];
        let finalized: Vec<AgentMessage> = group
            .iter()
            .map(|msg| {
                let msg_tokens = estimate_message_tokens_for_opts(msg, token_opts);
                if total_tokens > max_tokens && msg_tokens > config.max_message_length {
                    truncate_agent_message(msg, config.max_message_length)
                } else {
                    msg.clone()
                }
            })
            .collect();
        let cost: usize = finalized
            .iter()
            .map(|m| estimate_message_tokens_for_opts(m, token_opts))
            .sum();
        if cost <= max_tokens {
            let stamped = stamp_group_by_call_position(finalized, *group_start);
            kept_message_count += stamped.len();
            used = stamped
                .iter()
                .map(|m| estimate_message_tokens_for_opts(m, token_opts))
                .sum();
            selected[idx] = Some(stamped);
        } else if let Some(compressed) =
            compress_agent_tool_group(group, max_tokens, *group_start, token_opts)
        {
            kept_message_count += compressed.len();
            used = compressed
                .iter()
                .map(|m| estimate_message_tokens_for_opts(m, token_opts))
                .sum();
            selected[idx] = Some(compressed);
        }
    }

    // Phase 2: newest-first fill for remaining groups (user/system preferred).
    for (i, (_start, group)) in groups.iter().enumerate().rev() {
        if selected[i].is_some() {
            continue;
        }
        let mut finalized: Vec<AgentMessage> = group
            .iter()
            .map(|msg| {
                let msg_tokens = estimate_message_tokens_for_opts(msg, token_opts);
                if total_tokens > max_tokens && msg_tokens > config.max_message_length {
                    truncate_agent_message(msg, config.max_message_length)
                } else {
                    msg.clone()
                }
            })
            .collect();
        let group_tokens: usize = finalized
            .iter()
            .map(|m| estimate_message_tokens_for_opts(m, token_opts))
            .sum();
        let group_priority = finalized
            .iter()
            .map(|m| message_priority(&m.role))
            .max()
            .unwrap_or(MessagePriority::Tool);
        let is_recent = kept_message_count < config.min_recent_messages;
        let should_keep = group_priority >= MessagePriority::User || is_recent;

        if !should_keep && used + group_tokens > max_tokens {
            continue;
        }
        if used + group_tokens > max_tokens && group_priority < MessagePriority::User {
            continue;
        }
        used += group_tokens;
        kept_message_count += finalized.len();
        selected[i] = Some(std::mem::take(&mut finalized));
    }

    let mut selected_messages: Vec<AgentMessage> =
        selected.into_iter().flatten().flatten().collect();
    let mut total: usize = selected_messages
        .iter()
        .map(|m| estimate_message_tokens_for_opts(m, token_opts))
        .sum();
    if total > max_tokens {
        // Evict older assistant/tool first; protect lineage-stamped latest only
        // (not every same-named tool / sibling in the same group).
        let protects_latest = |m: &AgentMessage| {
            src_marker
                .as_ref()
                .is_some_and(|mk| message_carries_feedback_src(m, mk.as_str()))
                || (feedback_src.is_none()
                    && m.role == "tool"
                    && latest_complete_tool_result(working)
                        .is_some_and(|fb| m.content.as_ref() == fb.content.as_ref()))
        };
        evict_until_fits(
            &mut selected_messages,
            &mut total,
            max_tokens,
            token_opts,
            |m| m.role != "system" && m.role != "user" && !protects_latest(m),
        );
        evict_until_fits(
            &mut selected_messages,
            &mut total,
            max_tokens,
            token_opts,
            |m| m.role != "system" && m.role != "user",
        );
        evict_until_fits(
            &mut selected_messages,
            &mut total,
            max_tokens,
            token_opts,
            |m| m.role != "system",
        );
    }
    selected_messages
}

#[cfg(test)]
fn build_context_window_with_config_build(
    messages: &[AgentMessage],
    max_tokens: usize,
    config: &CompactionConfig,
) -> ContextWindowBuild {
    build_context_window_with_config_build_with_opts(
        messages,
        max_tokens,
        config,
        MessageTokenOptions::default(),
    )
}

fn build_context_window_with_config_build_with_opts(
    messages: &[AgentMessage],
    max_tokens: usize,
    config: &CompactionConfig,
    token_opts: MessageTokenOptions,
) -> ContextWindowBuild {
    // Step 0: STALE cached read-back windows are previewed before the
    // token estimate (scoped to this round's feature only — ordinary tool
    // results keep their budget-driven behavior; the newest window stays
    // intact so multi-window analysis can still synthesize).
    let preprocessed = super::super::context::preview_stale_cached_windows(messages);
    let input = preprocessed.as_slice();

    // Step 1: Calculate total tokens without any further compaction
    let total_tokens: usize = input
        .iter()
        .map(|m| estimate_message_tokens_for_opts(m, token_opts))
        .sum();

    // Step 2: Only compact tool results if we're actually over budget
    let working = if config.compact_tool_results && total_tokens > max_tokens {
        compact_tool_results_stream_with_config(input, config)
    } else {
        input.to_vec()
    };

    // Prefer reserving the newest complete tool interaction (compress before
    // drop) so follow-up turns keep the facts needed to continue. Stamp with
    // the INPUT latest index so survive-checks stay identity-true.
    let feedback_src = latest_complete_tool_result_indexed(input).map(|(i, _)| i);
    let selected_messages = select_window_prefer_latest_feedback(
        &working,
        max_tokens,
        config,
        total_tokens,
        feedback_src,
        token_opts,
    );

    let mut dropped = !agent_latest_tool_feedback_survives(input, &selected_messages);
    let mut auto_recover_attempted = false;
    let mut final_messages = selected_messages;

    // On first loss of critical feedback: one automatic compress/digest
    // reassembly before no_tools degrade. Never executes tools or replays writes.
    if dropped {
        auto_recover_attempted = true;
        tracing::info!(category = "context", "hard_budget_auto_recover_attempt");
        let recovered = auto_recover_keep_latest_feedback(input, max_tokens, token_opts);
        if agent_latest_tool_feedback_survives(input, &recovered) {
            tracing::info!(category = "context", "hard_budget_auto_recover_ok");
            final_messages = recovered;
            dropped = false;
        } else {
            final_messages = recovered;
            tracing::warn!(
                category = "context",
                "hard_budget_dropped_latest_tool_feedback"
            );
        }
    }

    log_hard_budget_shares(
        max_tokens,
        input,
        auto_recover_attempted,
        dropped,
        token_opts,
    );

    let outer_dropped = input.len().saturating_sub(final_messages.len());
    ContextWindowBuild {
        messages: final_messages,
        pressure: total_tokens > max_tokens || auto_recover_attempted,
        latest_tool_feedback_dropped: dropped,
        auto_recover_attempted,
        outer_dropped,
        estimated_before: total_tokens,
    }
}

/// Get the priority for an AgentMessage role.
fn message_priority(role: &str) -> MessagePriority {
    match role {
        "system" => MessagePriority::System,
        "user" => MessagePriority::User,
        "assistant" => MessagePriority::Assistant,
        _ => MessagePriority::Tool,
    }
}

/// Number of most-recent user messages kept verbatim in the request context.
/// Shared single source of truth between request assembly and summarization.
pub const RECENT_PROTECTED_USER_MSGS: usize = 3;

/// Indices of the most recent [`RECENT_PROTECTED_USER_MSGS`] user messages.
pub fn protected_user_indices(messages: &[AgentMessage]) -> std::collections::HashSet<usize> {
    messages
        .iter()
        .enumerate()
        .rev()
        .filter(|(_, m)| m.role == "user")
        .take(RECENT_PROTECTED_USER_MSGS)
        .map(|(i, _)| i)
        .collect()
}

/// Maximum estimated tokens for a covered (`i <= up_to`, non-latest)
/// protected user message to stay verbatim in the live context window.
///
/// Short user instructions/corrections remain verbatim; bulky pastes above
/// this cap are reclaimed from live history and carried by the summary +
/// verbatim anchor so multi-turn compaction monotonically frees budget.
pub fn covered_protected_user_token_cap(history_budget: usize) -> usize {
    (history_budget / 8).clamp(400, 1_000)
}

/// HTML markers wrapping the deterministic verbatim-user block in a stored
/// summary (must stay in sync with `neomind-api` summarization handlers).
const VERBATIM_USERS_START: &str = "<!-- neomind:verbatim-user-messages:start -->";
const VERBATIM_USERS_END: &str = "<!-- neomind:verbatim-user-messages:end -->";

/// At inject time, drop verbatim-block bullets whose wording is already in
/// the live protected-user window. Storage keeps the full block; only the
/// prompt payload is de-duplicated.
pub(crate) fn dedupe_verbatim_against_live_users(
    summary: &str,
    live_user_bodies: &[String],
) -> String {
    let Some(start_idx) = summary.find(VERBATIM_USERS_START) else {
        return summary.to_string();
    };
    let Some(end_rel) = summary[start_idx..].find(VERBATIM_USERS_END) else {
        return summary.to_string();
    };
    let end_idx = start_idx + end_rel;
    let block = &summary[start_idx + VERBATIM_USERS_START.len()..end_idx];
    let mut kept = Vec::new();
    for line in block.lines() {
        let trimmed = line.trim();
        let Some(item) = trimmed.strip_prefix("- ") else {
            continue;
        };
        let item = item.trim();
        if item.is_empty() {
            continue;
        }
        let item_stem = item.strip_suffix("...").unwrap_or(item);
        let still_live = live_user_bodies.iter().any(|live| {
            live == item
                || (!item_stem.is_empty() && item_stem.len() >= 16 && live.starts_with(item_stem))
        });
        if !still_live {
            kept.push(item.to_string());
        }
    }
    if kept.is_empty() {
        // Drop the whole empty block (and surrounding blank lines).
        let before = summary[..start_idx].trim_end();
        let after = summary[end_idx + VERBATIM_USERS_END.len()..].trim_start();
        if after.is_empty() {
            return before.to_string();
        }
        return format!("{before}\n\n{after}");
    }
    let mut rebuilt = String::new();
    rebuilt.push_str(VERBATIM_USERS_START);
    rebuilt.push('\n');
    // Preserve the Chinese header line if present.
    for line in block.lines() {
        let t = line.trim();
        if t.starts_with("## ") {
            rebuilt.push_str(t);
            rebuilt.push('\n');
            break;
        }
    }
    for entry in &kept {
        rebuilt.push_str("- ");
        rebuilt.push_str(entry);
        rebuilt.push('\n');
    }
    rebuilt.push_str(VERBATIM_USERS_END);
    format!(
        "{}{}{}",
        &summary[..start_idx],
        rebuilt,
        &summary[end_idx + VERBATIM_USERS_END.len()..]
    )
}

/// Partition AgentMessages into atomic groups: an assistant tool-call turn
/// plus its contiguous tool results, or a single non-tool message.
///
/// Returns `(absolute_start_index, group_messages)` so callers can stamp each
/// tool by call position.
pub fn partition_agent_groups(messages: &[AgentMessage]) -> Vec<(usize, Vec<AgentMessage>)> {
    let mut groups: Vec<(usize, Vec<AgentMessage>)> = Vec::new();
    let mut i = messages.len();
    while i > 0 {
        let end = i - 1;
        if messages[end].role == "tool" {
            let mut start = end;
            while start > 0 && messages[start - 1].role == "tool" {
                start -= 1;
            }
            if start > 0 && messages[start - 1].role == "assistant" {
                start -= 1;
            }
            groups.push((start, messages[start..=end].to_vec()));
            i = start;
        } else {
            groups.push((end, vec![messages[end].clone()]));
            i = end;
        }
    }
    groups.reverse();
    groups
}

/// Align an exclusive end index backwards to the nearest atomic tool-group
/// boundary so a summary prefix never splits an assistant turn from its
/// contiguous tool results.
pub fn align_end_to_tool_group_boundary(messages: &[AgentMessage], end_exclusive: usize) -> usize {
    let clamped = end_exclusive.min(messages.len());
    let mut aligned = 0usize;
    for (start, group) in partition_agent_groups(messages) {
        let group_end = start + group.len();
        if group_end <= clamped {
            aligned = group_end;
        } else {
            break;
        }
    }
    aligned
}

/// Evict oldest-first the messages matching `evictable` until `total` fits
/// `max_tokens`, or nothing matching remains. Updates `total` in place.
///
/// Eviction is **group-aware**: dropping a tool result also drops its
/// preceding assistant tool-call turn (and sibling tool results); dropping an
/// assistant-with-tools drops the contiguous tool results that follow. This
/// prevents the outer builder from protecting a window that the inner LLM
/// trim later orphans or replaces with an early-user-only stub.
fn evict_until_fits(
    messages: &mut Vec<AgentMessage>,
    total: &mut usize,
    max_tokens: usize,
    token_opts: MessageTokenOptions,
    evictable: impl Fn(&AgentMessage) -> bool,
) {
    let mut evict_from = 0;
    while *total > max_tokens {
        let candidate = messages[evict_from..].iter().position(&evictable);
        match candidate {
            Some(offset) => {
                let idx = evict_from + offset;
                let before = messages.len();
                crate::agent::history_select::evict_agent_message_group_at(messages, idx);
                let removed = before.saturating_sub(messages.len());
                if removed == 0 {
                    break;
                }
                // Recompute — group eviction may remove several messages.
                *total = messages
                    .iter()
                    .map(|m| estimate_message_tokens_for_opts(m, token_opts))
                    .sum();
                evict_from = idx.min(messages.len());
            }
            None => break,
        }
    }
}

/// Estimate tokens for an AgentMessage with explicit per-backend wire-format options.
fn estimate_message_tokens_for_opts(msg: &AgentMessage, opts: MessageTokenOptions) -> usize {
    crate::agent::tokenizer::estimate_message_tokens_with_options(msg, opts)
}

#[cfg(test)]
fn estimate_message_tokens(msg: &AgentMessage) -> usize {
    crate::agent::tokenizer::estimate_message_tokens(msg)
}

/// Truncate an AgentMessage's content to fit within max length.
fn truncate_agent_message(msg: &AgentMessage, max_len: usize) -> AgentMessage {
    let mut truncated = msg.clone();

    if msg.content.chars().count() > max_len {
        let trimmed = msg.content.trim();
        let compacted_tool_json = if msg.role == "tool"
            && (trimmed.starts_with('{') || trimmed.starts_with('['))
            && serde_json::from_str::<serde_json::Value>(trimmed).is_ok()
        {
            Some(crate::agent::types::LargeDataCache::build_large_payload_digest(trimmed, max_len))
        } else {
            None
        };
        if let Some(digest) = compacted_tool_json {
            truncated.content = digest.into();
        } else {
            // Truncate at character boundary
            let prefix: String = msg.content.chars().take(max_len).collect();
            let truncated_content = if let Some(last_space) = prefix.rfind(' ') {
                format!("{}...", &prefix[..last_space])
            } else {
                format!("{}...", prefix)
            };
            truncated.content = truncated_content.into();
        }
    }

    // Also truncate thinking if present
    if let Some(thinking) = &truncated.thinking
        && thinking.len() > max_len / 2
    {
        let half = thinking.floor_char_boundary(max_len / 2);
        truncated.thinking = Some(if let Some(last_space) = thinking[..half].rfind(' ') {
            format!("{}...", &thinking[..last_space])
        } else {
            format!("{}...", &thinking[..half])
        });
        // Clear un-truncated raw_thinking so hard-budget truncation isn't bypassed.
        truncated.raw_thinking = None;
    }

    truncated
}

/// Build a compact `already_loaded` reference when history compaction trims a
/// `skill` tool message. Preserves `(id, section)` so the model knows which
/// guide/section was already consulted without keeping the full guide body.
pub(crate) fn compact_skill_tool_reference(raw_content: &str) -> String {
    let (skill_id, section) = crate::llm::extract_skill_key_from_result(raw_content);
    let mut obj = serde_json::json!({
        "already_loaded": true,
        "id": skill_id,
        "hint": "Workflow guide was loaded earlier and compacted from history; call skill(action='load') if you need its full text again."
    });
    if let Some(sec) = section {
        obj["section"] = serde_json::json!(sec);
    }
    obj.to_string()
}

fn compact_tool_body_preview(body: &str, max_chars: usize) -> String {
    let cached_ref = crate::agent::history_select::extract_cached_data_ref(body);
    let total_chars = body.chars().count();
    let core_preview = if total_chars <= max_chars || max_chars < 160 {
        body.chars().take(max_chars).collect::<String>()
    } else {
        let marker_reserve = 32usize;
        let usable = max_chars.saturating_sub(marker_reserve);
        let head_len = (usable * 60) / 100;
        let tail_len = usable.saturating_sub(head_len);
        let omitted = total_chars.saturating_sub(head_len + tail_len);
        if omitted == 0 || tail_len == 0 {
            body.chars().take(max_chars).collect()
        } else {
            let head: String = body.chars().take(head_len).collect();
            let tail: String = body.chars().skip(total_chars - tail_len).collect();
            format!("{head} …[omitted {omitted} chars]… {tail}")
        }
    };
    if let Some(cref) = cached_ref
        && !core_preview.contains(&cref)
    {
        return format!("[cached_ref={cref}] {core_preview}");
    }
    core_preview
}

/// Compact tool results with custom configuration.
fn compact_tool_results_stream_with_config(
    messages: &[AgentMessage],
    config: &CompactionConfig,
) -> Vec<AgentMessage> {
    if !config.compact_tool_results {
        return messages.to_vec();
    }

    let mut result = Vec::new();
    let mut tool_result_count = 0;

    for msg in messages.iter().rev() {
        if msg.role == "user" || msg.role == "system" {
            result.push(msg.clone());
            continue;
        }

        // Check if this is a tool response (role="tool", tool_call_name set)
        // NOTE: `tool_call_id` only ever carries the request-local hard-budget
        // lineage stamp on a built window (never persisted) — use role +
        // tool_call_name here.
        if msg.role == "tool" {
            tool_result_count += 1;

            if tool_result_count <= config.keep_recent_tool_results {
                result.push(msg.clone());
            } else if msg.tool_call_name.as_deref() == Some("skill") {
                // Keep a compact `already_loaded` reference when compaction
                // trims an older `skill` tool result from history.
                let compact = compact_skill_tool_reference(msg.content.as_ref());
                result.push(AgentMessage {
                    content: compact.into(),
                    ..msg.clone()
                });
            } else {
                // Build descriptive summary preserving action + args + head/tail preview + $cached ref
                let summary_content = if let Some(ref tool_calls) = msg.tool_calls {
                    let summaries: Vec<String> = tool_calls
                        .iter()
                        .map(|tc| {
                            let args_summary =
                                super::super::types::summarize_tool_args(&tc.name, &tc.arguments);
                            let result_preview = tc
                                .result
                                .as_ref()
                                .map(|r| {
                                    let s: String = if let Some(s) = r.as_str() {
                                        s.to_string()
                                    } else {
                                        r.to_string()
                                    };
                                    // Read actions need more preview to preserve data.
                                    // Compact time-series format uses ~10KB for 1440 points,
                                    // so data actions need generous preview (2KB) to keep stats.
                                    let is_data_action = args_summary.contains("list")
                                        || args_summary.contains("get")
                                        || args_summary.contains("history");
                                    let preview_len = if is_data_action { 2048 } else { 240 };
                                    compact_tool_body_preview(&s, preview_len)
                                })
                                .unwrap_or_default();
                            if result_preview.is_empty() {
                                format!("the {} tool with {}", tc.name, args_summary)
                            } else {
                                format!(
                                    "the {} tool with {} and received: {}",
                                    tc.name, args_summary, result_preview
                                )
                            }
                        })
                        .collect();
                    format!(
                        "Previously called {}. These are past results, do not repeat.",
                        summaries.join(", then ")
                    )
                } else {
                    let tool_name = msg.tool_call_name.as_deref().unwrap_or("tool");
                    let body = msg.content.as_ref();
                    if body.trim().is_empty() {
                        format!(
                            "Previously called the {} tool. These are past results, do not repeat.",
                            tool_name
                        )
                    } else {
                        let preview = compact_tool_body_preview(body, 600);
                        format!(
                            "Previously called the {} tool and received: {}. These are past results, do not repeat.",
                            tool_name, preview
                        )
                    }
                };

                let summary_msg = AgentMessage {
                    role: "assistant".to_string(),
                    content: summary_content.into(),
                    tool_calls: None,
                    tool_call_id: None,
                    tool_call_name: None,
                    thinking: None,
                    raw_thinking: None,
                    images: None,
                    round_contents: None,
                    round_thinking: None,
                    system_notes: None,
                    goal_status: None,
                    end_reason: None,
                    content_nodes: None,
                    content_version: None,
                    attachments: None,
                    timestamp: msg.timestamp,
                };
                result.push(summary_msg);
            }
        } else {
            result.push(msg.clone());
        }
    }

    result.reverse();
    result
}

/// Estimated ContextUsage after a conversation summary is stored.
///
/// Mirrors the next chat turn's history assembly (depth drain, image strip,
/// summary filter + injection) plus system/tool overhead — without a pending
/// user message. Used so the UI meter can refresh immediately after compact
/// instead of waiting for the next live request measurement.
#[derive(Debug, Clone, Copy)]
pub struct PostSummaryContextUsage {
    pub prompt_tokens: u32,
    pub system_prompt_tokens: u32,
    pub tool_tokens: u32,
    pub max_context_tokens: u32,
}

/// Estimate the meter the next chat turn would report after summarization.
pub async fn estimate_post_summary_context_usage(
    history: &[AgentMessage],
    summary: Option<&str>,
    summary_up_to_index: Option<u64>,
    llm: &crate::llm::LlmInterface,
) -> PostSummaryContextUsage {
    let mut history = history.to_vec();
    let drained = crate::agent::apply_chat_history_depth(&mut history);
    let up_to = crate::agent::adjust_summary_index_after_drain(summary_up_to_index, drained);
    let max_context = llm.max_context_length().await;
    crate::agent::strip_stale_images(&mut history, Some(max_context));
    let factor = llm.prompt_calibration_factor().await;
    let (system_prompt_tokens, tool_tokens) = llm.estimate_prompt_breakdown().await;
    let overhead = system_prompt_tokens + tool_tokens;
    // Align post-summary capacity with stream_core::prepare_turn so the
    // reported post-compact meter never exceeds the prompt budget enforced on
    // the next live model turn.
    let hard_effective_max = super::stream_core::effective_history_budget(max_context, overhead);
    let inner_prompt_budget = llm.prompt_budget_for_window(max_context).await;
    let raw_effective_max = super::stream_core::calibrated_outer_history_budget(
        hard_effective_max,
        inner_prompt_budget,
        overhead,
        factor,
    );

    let token_opts = MessageTokenOptions {
        replay_reasoning: llm.replays_reasoning().await,
        native_tool_calls: llm.is_rknn3_append_only().await,
    };
    let built_post = build_context_window_with_summary_marked_with_opts(
        &history,
        raw_effective_max,
        summary,
        up_to,
        Some((max_context * 2) / 3),
        token_opts,
    );
    let raw_history_tokens: usize = built_post
        .messages
        .iter()
        .map(|m| estimate_message_tokens_for_opts(m, token_opts))
        .sum();
    let history_tokens =
        crate::agent::token_calibration::apply_calibration(raw_history_tokens, factor);
    PostSummaryContextUsage {
        prompt_tokens: (overhead + history_tokens) as u32,
        system_prompt_tokens: system_prompt_tokens as u32,
        tool_tokens: tool_tokens as u32,
        max_context_tokens: max_context as u32,
    }
}

/// Immutable summary coordinates for an entire user turn. Never insert into
/// stored history: doing so would shift persisted summary indices.
pub(crate) struct TurnContext {
    summary: Option<String>,
    up_to: Option<u64>,
    cap_budget_hint: Option<usize>,
    pub(crate) token_opts: MessageTokenOptions,
    pub(crate) obs_mask_abs_cap: Option<usize>,
    pub(crate) fold_prior_before_mem_idx: Option<usize>,
}
impl TurnContext {
    #[cfg(test)]
    pub(crate) fn new(summary: Option<String>, up_to: Option<u64>) -> Self {
        Self {
            summary,
            up_to,
            cap_budget_hint: None,
            token_opts: MessageTokenOptions::default(),
            obs_mask_abs_cap: None,
            fold_prior_before_mem_idx: None,
        }
    }

    pub(crate) fn new_with_budget_opts(
        summary: Option<String>,
        up_to: Option<u64>,
        cap_budget_hint: Option<usize>,
        token_opts: MessageTokenOptions,
    ) -> Self {
        Self {
            summary,
            up_to,
            cap_budget_hint,
            token_opts,
            obs_mask_abs_cap: None,
            fold_prior_before_mem_idx: None,
        }
    }

    pub(crate) fn with_small_model_context_opts(
        mut self,
        obs_mask_abs_cap: Option<usize>,
        fold_prior_before_mem_idx: Option<usize>,
    ) -> Self {
        self.obs_mask_abs_cap = obs_mask_abs_cap;
        self.fold_prior_before_mem_idx = fold_prior_before_mem_idx;
        self
    }
    /// Build the LLM history window. The returned bool is
    /// [`ContextWindowBuild::latest_tool_feedback_dropped`]: hard-budget
    /// eviction removed the newest complete tool group **after** at most one
    /// auto-recover. Callers feeding a TOOL-CAPABLE request MUST forward it via
    /// [`crate::llm::LlmInterface::mark_history_window_dropped_latest_feedback`]
    /// so the assemble gate refuses tools — the inner history selector sees
    /// only this already-trimmed window and would vacuously pass. Summary-only
    /// consumers may ignore it.
    #[cfg(test)]
    pub(crate) fn build_for_llm(
        &self,
        messages: &[AgentMessage],
        budget: usize,
        llm: &crate::llm::LlmInterface,
    ) -> (Vec<AgentMessage>, bool) {
        let built = self.build_marked(messages, budget);
        Self::record_build_outcome(built, llm)
    }

    pub(crate) fn build_for_llm_with_masking(
        &self,
        state: &mut AgentInternalState,
        budget: usize,
        llm: &crate::llm::LlmInterface,
    ) -> (Vec<AgentMessage>, bool) {
        let mut messages = state.memory.clone();
        let drained = crate::agent::apply_chat_history_depth(&mut messages);
        let up_to = crate::agent::adjust_summary_index_after_drain(self.up_to, drained);
        let max_ctx_hint = if budget <= 8_000 { Some(8_192) } else { None };
        crate::agent::strip_stale_images(&mut messages, max_ctx_hint);
        apply_turn_observation_masking_with_opts(
            &mut messages,
            drained,
            self.summary.as_deref(),
            up_to,
            budget,
            state,
            self.token_opts,
            self.obs_mask_abs_cap,
            self.fold_prior_before_mem_idx,
        );
        let built = build_context_window_with_summary_marked_with_opts(
            &messages,
            budget,
            self.summary.as_deref(),
            up_to,
            self.cap_budget_hint,
            self.token_opts,
        );
        Self::record_build_outcome(built, llm)
    }

    fn record_build_outcome(
        built: ContextWindowBuild,
        llm: &crate::llm::LlmInterface,
    ) -> (Vec<AgentMessage>, bool) {
        llm.record_outer_truncation(built.outer_dropped, built.estimated_before);
        if built.auto_recover_attempted && built.latest_tool_feedback_dropped {
            llm.mark_hard_budget_auto_recover_exhausted();
        }
        (built.messages, built.latest_tool_feedback_dropped)
    }

    #[cfg(test)]
    fn build_marked(&self, messages: &[AgentMessage], budget: usize) -> ContextWindowBuild {
        let mut messages = messages.to_vec();
        let drained = crate::agent::apply_chat_history_depth(&mut messages);
        let up_to = crate::agent::adjust_summary_index_after_drain(self.up_to, drained);
        // Budget is history-only; treat small budgets like ≤16K windows.
        let max_ctx_hint = if budget <= 8_000 { Some(8_192) } else { None };
        crate::agent::strip_stale_images(&mut messages, max_ctx_hint);
        build_context_window_with_summary_marked(&messages, budget, self.summary.as_deref(), up_to)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn digest_older_group_drops_replayed_reasoning() {
        let assistant = AgentMessage::assistant_with_thinking("calling shell now", "cleaned")
            .with_raw_thinking("r".repeat(3000));
        let out = digest_older_group(&[assistant]);
        assert_eq!(out.len(), 1);
        assert!(out[0].content.starts_with("[compacted older assistant]"));
        assert!(out[0].thinking.is_none());
        assert!(out[0].raw_thinking.is_none());
        assert!(out[0].to_core().reasoning_content.is_none());
    }

    #[test]
    fn truncate_agent_message_clears_raw_thinking_with_long_thinking() {
        let long = "t".repeat(2000);
        let msg = AgentMessage::assistant_with_thinking("x", &long).with_raw_thinking(&long);
        let t = truncate_agent_message(&msg, 400);
        assert!(t.raw_thinking.is_none());
        assert!(
            t.thinking
                .as_deref()
                .is_some_and(|s| s.chars().count() < 400)
        );
    }

    #[test]
    fn truncate_agent_message_compacts_large_tool_json_via_digest() {
        let big_payload = serde_json::json!({
            "devices": (0..30).map(|i| serde_json::json!({
                "id": format!("dev-{i:02}"),
                "name": format!("Device Number {i}"),
                "status": "online"
            })).collect::<Vec<_>>()
        })
        .to_string();
        let msg = AgentMessage::tool_result("shell", &big_payload);
        let t = truncate_agent_message(&msg, 200);
        assert!(t.content.chars().count() <= 200);
        assert!(
            t.content.contains("devices=30") && t.content.contains("states=[online:30]"),
            "structured JSON tool result must use compact digest: {}",
            t.content
        );
        assert!(
            t.content.contains("devices"),
            "digest missing field: {}",
            t.content
        );
    }

    #[test]
    fn inject_dedupes_verbatim_entries_still_live() {
        let summary = format!(
            "## 任务\n旧叙事\n\n{VERBATIM_USERS_START}\n## 早期用户原话（逐字保留）\n- keep me\n- live user wording\n{VERBATIM_USERS_END}"
        );
        let live = vec!["live user wording".to_string()];
        let out = dedupe_verbatim_against_live_users(&summary, &live);
        assert!(out.contains("keep me"), "{out}");
        assert!(
            !out.contains("live user wording"),
            "live protected wording must not double-inject: {out}"
        );
        assert!(out.contains(VERBATIM_USERS_START));
    }

    #[test]
    fn compacted_prefix_keeps_recent_user_words_verbatim() {
        let exact = "请按原文写上 厦门市集美区，不要改字";
        let messages = vec![
            AgentMessage::user(exact),
            AgentMessage::assistant("old tool narration"),
            AgentMessage::assistant("latest result"),
        ];
        let out = build_context_window_with_summary(&messages, 2048, Some("brief memory"), Some(1));
        assert!(
            out.iter()
                .any(|m| m.role == "user" && m.content.as_ref() == exact)
        );
        assert!(
            !out.iter()
                .any(|m| m.content.as_ref() == "old tool narration")
        );
        assert!(out.iter().any(|m| m.content.as_ref() == "latest result"));
    }

    #[tokio::test]
    async fn post_summary_usage_returns_coherent_meter_fields() {
        let llm = crate::llm::LlmInterface::default();
        let mut history = Vec::new();
        for i in 0..6 {
            history.push(AgentMessage::user(format!("user turn {i}")));
            history.push(AgentMessage::assistant(format!("assistant reply {i}")));
        }
        let usage =
            estimate_post_summary_context_usage(&history, Some("early turns done"), Some(5), &llm)
                .await;
        assert!(usage.prompt_tokens > 0);
        assert!(usage.max_context_tokens > 0);
        assert!(
            usage.prompt_tokens >= usage.system_prompt_tokens.saturating_add(usage.tool_tokens),
            "prompt must cover system+tools overhead: {usage:?}"
        );
    }

    #[test]
    fn first_turn_window_pressure_is_forwarded_to_summary_trigger() {
        let llm = crate::llm::LlmInterface::default();
        let mut history = vec![AgentMessage::user("分析原图，保留我的准确要求")];
        for _ in 0..12 {
            history.push(AgentMessage::assistant("old tool evidence ".repeat(200)));
        }
        let turn = TurnContext::new(None, None);
        let (out, _) = turn.build_for_llm(&history, 1200, &llm);
        assert!(llm.take_history_truncated());
        assert!(!llm.take_history_truncated());
        assert!(out.iter().any(|m| m.role == "user"));
        assert!(out.iter().map(estimate_message_tokens).sum::<usize>() <= 1200);
    }

    /// Hard-budget eviction must drop assistant/tool filler BEFORE user
    /// messages — the user's exact wording is the thing follow-up turns need
    /// most (field failure: the model lost "厦门市集美区" and had to grep the
    /// session DB for its own conversation).
    #[test]
    fn hard_budget_evicts_user_messages_last() {
        let filler = AgentMessage::assistant("x".repeat(2000));
        let user1 = AgentMessage::user("给图片加上文字 厦门市集美区");
        let user2 = AgentMessage::user("按照我说的加上文字就好");
        let sys = AgentMessage::system("platform prompt");

        let filler_tokens = estimate_message_tokens(&filler);
        // Budget sized so the kept set (system + 2 users + recent fillers)
        // overflows and at least ~2 fillers must be evicted — but users are
        // small enough to always fit once fillers are gone.
        let budget = estimate_message_tokens(&sys)
            + estimate_message_tokens(&user1)
            + estimate_message_tokens(&user2)
            + filler_tokens
            + filler_tokens / 2;

        let mut messages = vec![sys, user1];
        for _ in 0..6 {
            messages.push(filler.clone());
        }
        messages.push(user2);

        let config = CompactionConfig::for_context_size(8_000);
        let out = build_context_window_with_config(&messages, budget, &config);

        let surviving_users: Vec<&str> = out
            .iter()
            .filter(|m| m.role == "user")
            .map(|m| &m.content[..])
            .collect();
        assert!(
            surviving_users.iter().any(|c| c.contains("厦门市集美区")),
            "user wording must survive hard-budget eviction, got: {:?}",
            surviving_users
        );
        assert!(
            surviving_users
                .iter()
                .any(|c| c.contains("按照我说的加上文字就好")),
            "the most recent user message must survive, got: {:?}",
            surviving_users
        );
        // System prompt is never evicted.
        assert!(out.first().is_some_and(|m| m.role == "system"));
    }

    #[test]
    fn hard_budget_marks_when_latest_tool_feedback_dropped() {
        let latest_tool = "LATEST_TOOL_FEEDBACK_MUST_BE_MARKED_IF_GONE";
        let mut messages = vec![AgentMessage::user("keep me")];
        // Older complete tool groups — large enough to force hard eviction.
        for i in 0..8 {
            messages.push(AgentMessage::assistant(format!(
                "old assistant {i} {}",
                "x".repeat(800)
            )));
            messages.push(AgentMessage::tool_result(
                "shell",
                format!("old tool {i} {}", "y".repeat(800)),
            ));
        }
        messages.push(AgentMessage::assistant("latest call"));
        messages.push(AgentMessage::tool_result("shell", latest_tool));

        let config = CompactionConfig::for_context_size(8_000);
        // Tiny budget: soft keep may retain recent groups, hard eviction then
        // drops assistant/tool including possibly the latest complete group.
        let budget = 400usize;
        let built = build_context_window_with_config_build(&messages, budget, &config);
        let survives = agent_latest_tool_feedback_survives(&messages, &built.messages);
        assert_eq!(
            built.latest_tool_feedback_dropped, !survives,
            "drop flag must track survival after at most one auto-recover"
        );
        if !survives {
            assert!(
                built.auto_recover_attempted,
                "drop must follow one auto-recover attempt"
            );
        }
        assert!(
            built
                .messages
                .iter()
                .map(estimate_message_tokens)
                .sum::<usize>()
                <= budget
        );
    }

    #[test]
    fn older_same_named_shell_does_not_count_as_latest_feedback() {
        // Counterexample: first shell = read ok, second shell = write fail.
        // If only the first remains, latest feedback must be reported lost —
        // same tool name / generic [truncated must not false-survive.
        let read_ok = r#"{"success":true,"data":{"devices":[{"id":"200366"}]}}"#;
        let write_fail = r#"{"success":false,"summary":"write-metric not executed","operation_id":"op-write-2","data":{"device_id":"20545d67"}}"#;
        let input = vec![
            AgentMessage::user("把 200366 照片发到 20545d67"),
            AgentMessage::assistant("listing"),
            AgentMessage::tool_result("shell", read_ok),
            AgentMessage::assistant("writing"),
            AgentMessage::tool_result("shell", write_fail),
        ];
        // Selected window keeps only the earlier read — mimics hard eviction
        // that dropped the write result while leaving an older same-named tool.
        let selected = vec![
            AgentMessage::user("把 200366 照片发到 20545d67"),
            AgentMessage::assistant("listing"),
            AgentMessage::tool_result("shell", read_ok),
        ];
        assert!(
            !agent_latest_tool_feedback_survives(&input, &selected),
            "older same-named shell must not count as latest write feedback"
        );
        // Truncated older body with generic markers still must not survive.
        let fake_truncated = vec![
            AgentMessage::user("把 200366 照片发到 20545d67"),
            AgentMessage::assistant("listing"),
            AgentMessage::tool_result(
                "shell",
                "[Tool result]\n[truncated evidence] success=true\n[truncated]",
            ),
        ];
        assert!(
            !agent_latest_tool_feedback_survives(&input, &fake_truncated),
            "generic [truncated of an older call must not count as latest"
        );
        // Traceable compress of the SAME write result (stamped on tool_call_id)
        // does survive; body stays pristine.
        let src = latest_complete_tool_result_indexed(&input)
            .map(|(i, _)| i)
            .expect("latest index");
        let stub = crate::agent::history_select::stub_agent_tool_body("shell", write_fail);
        let mut stamped = AgentMessage::tool_result("shell", stub);
        stamp_feedback_src_id(&mut stamped, src);
        assert!(
            !stamped
                .content
                .contains(crate::agent::types::FEEDBACK_SRC_MARKER),
            "lineage must not pollute tool body"
        );
        let recovered = vec![
            AgentMessage::user("把 200366 照片发到 20545d67"),
            AgentMessage::assistant("writing"),
            stamped,
        ];
        assert!(
            agent_latest_tool_feedback_survives(&input, &recovered),
            "lineage-stamped compress of the original latest must survive"
        );
    }

    #[test]
    fn identical_json_older_shell_does_not_count_as_latest_feedback() {
        // Tip acceptance #3: two shell calls return identical JSON; after trim
        // only the earlier call remains → latest feedback must be judged lost
        // so the auto-recover path runs (content equality alone is not identity).
        let same = r#"{"success":true,"data":{"ok":1,"payload":"same"}}"#;
        let input = vec![
            AgentMessage::user("继续"),
            AgentMessage::assistant("first"),
            AgentMessage::tool_result("shell", same),
            AgentMessage::assistant("second"),
            AgentMessage::tool_result("shell", same),
        ];
        let selected_earlier_only = vec![
            AgentMessage::user("继续"),
            AgentMessage::assistant("first"),
            AgentMessage::tool_result("shell", same),
        ];
        assert!(
            !agent_latest_tool_feedback_survives(&input, &selected_earlier_only),
            "identical JSON from an older shell must not count as latest feedback"
        );
        let src = latest_complete_tool_result_indexed(&input)
            .map(|(i, _)| i)
            .expect("latest index");
        let mut stamped = AgentMessage::tool_result("shell", same);
        stamp_feedback_src_id(&mut stamped, src);
        let recovered = vec![
            AgentMessage::user("继续"),
            AgentMessage::assistant("second"),
            stamped,
        ];
        assert!(
            agent_latest_tool_feedback_survives(&input, &recovered),
            "lineage-stamped copy of the latest identical body must survive"
        );
    }

    #[test]
    fn same_group_read_stamp_does_not_survive_dropped_write() {
        // Tip3 boundary: parallel tools in one assistant group must each get
        // their own call-position stamp. If trim keeps only the read, the
        // dropped write must NOT count as surviving.
        let read_ok = r#"{"success":true,"data":{"devices":[{"id":"200366"}]}}"#;
        let write_fail = r#"{"success":false,"operation_id":"op-w","summary":"write-metric failed","data":{"device_id":"20545d67"}}"#;
        let input = vec![
            AgentMessage::user("把 200366 照片发到 20545d67"),
            AgentMessage::assistant("parallel"),
            AgentMessage::tool_result("shell", read_ok),
            AgentMessage::tool_result("shell", write_fail),
        ];
        // Mimic reserve+stamp of the full group, then trim dropping the write.
        let (group_start, group) = partition_agent_groups(&input)
            .into_iter()
            .find(|(_, g)| agent_group_is_complete_tool_interaction(g))
            .expect("tool group");
        let stamped = stamp_group_by_call_position(group, group_start);
        let read_only: Vec<AgentMessage> = stamped
            .into_iter()
            .filter(|m| m.role != "tool" || m.content.as_ref() == read_ok)
            .collect();
        assert!(
            read_only.iter().any(|m| m.role == "tool"),
            "read must remain after trim"
        );
        assert!(
            !agent_latest_tool_feedback_survives(&input, &read_only),
            "sibling read stamp must not count as surviving the dropped write"
        );
        // Full stamped group (including write at its own position) does survive.
        let full = stamp_group_by_call_position(
            partition_agent_groups(&input)
                .into_iter()
                .find(|(_, g)| agent_group_is_complete_tool_interaction(g))
                .expect("tool group")
                .1,
            group_start,
        );
        assert!(
            agent_latest_tool_feedback_survives(&input, &full),
            "write's own call-position stamp must survive"
        );
        assert!(
            full.iter()
                .filter(|m| m.role == "tool")
                .all(|m| !m.content.contains(crate::agent::types::FEEDBACK_SRC_MARKER)),
            "tool bodies must stay pristine"
        );
    }

    #[test]
    fn hard_budget_auto_recovers_before_no_tools_on_t4_shaped_history() {
        // Same-budget repro: large older list/get/history results + a small
        // latest tool feedback. Pre-fix outer eviction dropped latest →
        // no_tools; post-fix must auto-recover once and keep feedback.
        let mut messages = vec![AgentMessage::user(
            "把 device 200366 最近一张照片发送给 device 20545d67 显示",
        )];
        for (name, body) in [
            (
                "shell",
                format!("{{\"devices\":[{}]}}", "\"dev\",".repeat(4_000)),
            ),
            (
                "shell",
                format!(
                    "{{\"id\":\"200366\",\"history\":[{}]}}",
                    "\"img\",".repeat(4_000)
                ),
            ),
            (
                "shell",
                format!(
                    "{{\"id\":\"20545d67\",\"type\":\"eink\"}} {}",
                    "meta,".repeat(2_000)
                ),
            ),
        ] {
            messages.push(AgentMessage::assistant(format!("calling {name}")));
            messages.push(AgentMessage::tool_result(name, body));
        }
        let latest = r#"{"success":false,"summary":"write-metric not executed","operation_id":"op-t4-1","data":{"device_id":"20545d67"}}"#;
        messages.push(AgentMessage::assistant("attempt write"));
        messages.push(AgentMessage::tool_result("shell", latest));
        messages.push(AgentMessage::user("没有发送 重试一下"));

        let config = CompactionConfig::for_context_size(8_000);
        // Budget large enough for users + compressed latest, not raw history.
        let latest_tokens =
            estimate_message_tokens(messages.iter().rev().find(|m| m.role == "tool").unwrap());
        let user_tokens: usize = messages
            .iter()
            .filter(|m| m.role == "user")
            .map(estimate_message_tokens)
            .sum();
        let budget = (user_tokens + latest_tokens + 800).min(6_000);
        let built = build_context_window_with_config_build(&messages, budget, &config);
        assert!(
            !built.latest_tool_feedback_dropped,
            "auto-recover must keep latest tool feedback before no_tools degrade"
        );
        assert!(
            agent_latest_tool_feedback_survives(&messages, &built.messages),
            "final window must carry latest feedback (exact or honesty-compressed)"
        );
        let joined: String = built
            .messages
            .iter()
            .map(|m| m.content.as_ref())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            joined.contains("20545d67")
                || joined.contains("op-t4-1")
                || joined.contains("success=false"),
            "must prefer write-receipt facts, got: {}",
            joined.chars().take(500).collect::<String>()
        );
        assert!(
            !joined.contains("photo was sent") && !joined.contains("已发送"),
            "must not invent sent wording from digest"
        );
        assert!(
            built
                .messages
                .iter()
                .map(estimate_message_tokens)
                .sum::<usize>()
                <= budget
        );
    }

    #[test]
    fn hard_budget_auto_recover_still_too_small_stops_without_loop() {
        // Latest feedback itself cannot fit even after stub → one recover then drop.
        // Keep a protected user message so the window is non-empty while the
        // tool group is still too large for a near-zero budget.
        let huge_latest = format!("{{\"success\":false,\"data\":\"{}\"}}", "X".repeat(50_000));
        let messages = vec![
            AgentMessage::user("继续写到屏幕，不要重复写入"),
            AgentMessage::assistant("latest call with tools"),
            AgentMessage::tool_result("shell", huge_latest),
        ];
        let config = CompactionConfig::for_context_size(8_000);
        // Smaller than assistant+stub tool group; user may still fit alone.
        let budget = 40usize;
        let built = build_context_window_with_config_build(&messages, budget, &config);
        assert!(
            built.latest_tool_feedback_dropped,
            "when stubbed latest still cannot fit, drop after recover"
        );
        assert!(
            built.auto_recover_attempted,
            "drop path must attempt exactly one auto-recover first"
        );
        // Second build must not invent a compress loop — still one attempt max.
        let again = build_context_window_with_config_build(&messages, budget, &config);
        assert!(again.auto_recover_attempted);
        assert!(again.latest_tool_feedback_dropped);
        assert!(
            again
                .messages
                .iter()
                .map(estimate_message_tokens)
                .sum::<usize>()
                <= budget
        );
        // No tool execution / write replay — window is reassembly only.
        assert!(
            again.messages.iter().all(|m| m.role != "tool" || {
                m.content.contains("[truncated")
                    || m.content.contains("[compacted")
                    || m.content.contains("[unknown")
            }) || again.messages.iter().all(|m| m.role != "tool")
        );
    }

    /// The recover path must not buy room for tool feedback with the user's
    /// words: the latest tool group is compressed instead, and every user
    /// message left in the window is byte-identical to what the user wrote
    /// (see `hard_budget_evicts_user_messages_last`).
    #[test]
    fn hard_budget_auto_recover_keeps_user_messages_verbatim() {
        let user_old = AgentMessage::user(format!(
            "旧指令：{}",
            "请把厦门市集美区的完整要求原样保留不要改字，".repeat(8)
        ));
        let user_cur = AgentMessage::user(format!(
            "当前指令：请严格按原文把下面这段话显示到屏幕上，不要改字不要省略 —— {}",
            "厦门市集美区XX路XX号会议室周三下午三点整开会请准时参加，".repeat(6)
        ));
        let mut messages = vec![user_old.clone()];
        for i in 0..5 {
            messages.push(AgentMessage::assistant(format!(
                "old call {i} {}",
                "x".repeat(300)
            )));
            messages.push(AgentMessage::tool_result(
                "shell",
                format!("{{\"success\":true,\"data\":\"{}\"}}", "y".repeat(2000)),
            ));
        }
        // Latest tool feedback: large, so it only fits compressed once the
        // user messages have taken their share.
        messages.push(AgentMessage::assistant("latest call"));
        messages.push(AgentMessage::tool_result(
            "shell",
            format!("{{\"success\":true,\"data\":\"{}\"}}", "z".repeat(3_000)),
        ));
        messages.push(user_cur.clone());

        let latest_group: usize = messages[messages.len() - 3..messages.len() - 1]
            .iter()
            .map(estimate_message_tokens)
            .sum();
        let user_tokens: usize = messages
            .iter()
            .filter(|m| m.role == "user")
            .map(estimate_message_tokens)
            .sum();
        let config = CompactionConfig::for_context_size(8_000);

        for budget in [
            user_tokens + latest_group / 2,
            latest_group + estimate_message_tokens(&user_cur) / 2,
            latest_group + 40,
        ] {
            let built = build_context_window_with_config_build(&messages, budget, &config);
            assert!(
                built.auto_recover_attempted,
                "budget={budget}: this shape must take the recover path"
            );
            assert!(
                !built.latest_tool_feedback_dropped,
                "budget={budget}: latest feedback must be compressed in, not dropped"
            );
            assert!(
                agent_latest_tool_feedback_survives(&messages, &built.messages),
                "budget={budget}: window must carry the latest feedback"
            );
            let users: Vec<&AgentMessage> =
                built.messages.iter().filter(|m| m.role == "user").collect();
            assert_eq!(
                users.len(),
                2,
                "budget={budget}: both user messages fit and must both stay"
            );
            assert!(
                users
                    .iter()
                    .any(|m| m.content.as_ref() == user_old.content.as_ref()),
                "budget={budget}: older user wording must stay verbatim"
            );
            assert!(
                users
                    .iter()
                    .any(|m| m.content.as_ref() == user_cur.content.as_ref()),
                "budget={budget}: current user wording must stay verbatim"
            );
            assert!(
                built
                    .messages
                    .iter()
                    .map(estimate_message_tokens)
                    .sum::<usize>()
                    <= budget,
                "budget={budget}: window must respect the budget"
            );
        }
    }

    /// User messages alone overflow the budget: the oldest is dropped WHOLE
    /// (never cut mid-sentence), the newest stays verbatim, and the feedback
    /// that could not be reserved is reported dropped.
    #[test]
    fn hard_budget_auto_recover_drops_oldest_user_whole_never_truncates() {
        let user_old = AgentMessage::user(format!("旧指令 {}", "请保留原文要求，".repeat(40)));
        let user_cur = AgentMessage::user("当前指令：显示 厦门市集美区");
        let messages = vec![
            user_old.clone(),
            AgentMessage::assistant("latest call"),
            AgentMessage::tool_result(
                "shell",
                format!("{{\"success\":true,\"data\":\"{}\"}}", "z".repeat(2000)),
            ),
            user_cur.clone(),
        ];
        let config = CompactionConfig::for_context_size(8_000);
        // Room for the newest user message only.
        let budget = estimate_message_tokens(&user_cur);
        let built = build_context_window_with_config_build(&messages, budget, &config);
        assert!(
            built.latest_tool_feedback_dropped,
            "no room for feedback → must be reported, not silently recovered"
        );
        let users: Vec<&str> = built
            .messages
            .iter()
            .filter(|m| m.role == "user")
            .map(|m| m.content.as_ref())
            .collect();
        assert_eq!(users, vec![user_cur.content.as_ref()]);
        assert!(
            built
                .messages
                .iter()
                .map(estimate_message_tokens)
                .sum::<usize>()
                <= budget
        );
    }

    /// T4, 2026-11-23 (session ebc333d4): one `neomind device history` call
    /// returned 273.9KB. Its tool message was slimmed to a `$cached:` pointer,
    /// but the assistant message's tool-call record kept the raw 310K-char
    /// result — and the estimator priced that copy in full, although only a
    /// 120-character preview of it ever reaches the model. Seven messages read
    /// as 180K tokens, the hard budget evicted all of them, and the turn —
    /// plus the next three — went out without tools.
    #[test]
    fn raw_tool_call_result_does_not_inflate_the_history_estimate() {
        fn call(command: &str, result: &str) -> crate::agent::types::ToolCall {
            crate::agent::types::ToolCall {
                name: "shell".into(),
                id: String::new(),
                arguments: serde_json::json!({ "command": command }),
                result: Some(serde_json::Value::String(result.into())),
                round: Some(1),
            }
        }
        let mut second_round = AgentMessage::assistant("calling three tools");
        second_round.tool_calls = Some(vec![
            call("neomind device get 20545d67", &"z".repeat(16_622)),
            call("neomind device history 200366", &"x".repeat(309_819)),
            call("neomind device get 200366", &"w".repeat(10_084)),
        ]);
        let mut first_round = AgentMessage::assistant("listing devices");
        first_round.tool_calls = Some(vec![call("neomind device list", &"y".repeat(18_362))]);
        let history = vec![
            AgentMessage::user("【device 200366】最近一张照片发送给【device 20545d67】显示"),
            first_round,
            AgentMessage::tool_result("shell", "y".repeat(18_362)),
            second_round,
            AgentMessage::tool_result("shell", "z".repeat(16_622)),
            // What the model was actually shown for the 273.9KB output.
            AgentMessage::tool_result(
                "shell",
                "Large string data (273.9KB) cached as $cached:shell.stdout#88400ae0 — read it back with file_read",
            ),
            AgentMessage::tool_result("shell", "w".repeat(10_084)),
        ];

        // The shipped prompt is the three tool bodies plus 120-char previews.
        let estimate: usize = history.iter().map(estimate_message_tokens).sum();
        assert!(
            estimate < 40_000,
            "a stored raw result must not be priced in full: {estimate} tokens"
        );

        // The budget the T4 chat ran with (65536 window, 45875 soft budget)
        // and the default effective budget both keep the whole turn.
        for budget in [45_875usize, 62_783] {
            let config = CompactionConfig::for_context_size(budget);
            let built = build_context_window_with_config_build(&history, budget, &config);
            assert_eq!(built.messages.len(), history.len(), "budget={budget}");
            assert!(
                !built.latest_tool_feedback_dropped,
                "budget={budget}: the latest tool feedback must survive"
            );
            assert!(!built.auto_recover_attempted, "budget={budget}");
            assert!(
                !built.pressure,
                "budget={budget}: nothing had to be trimmed"
            );
        }
    }

    #[test]
    fn short_context_control_skips_extra_summarization() {
        let messages = vec![AgentMessage::user("hi"), AgentMessage::assistant("hello")];
        let config = CompactionConfig::for_context_size(8_000);
        let built = build_context_window_with_config_build(&messages, 8_000, &config);
        assert!(!built.auto_recover_attempted);
        assert!(!built.latest_tool_feedback_dropped);
        assert_eq!(built.messages.len(), 2);
    }

    #[test]
    fn turn_context_build_marked_propagates_latest_tool_feedback_drop() {
        // TurnContext::build_for_llm must surface the drop flag so callers
        // can refuse tools on the next request (inner selector cannot see it).
        let latest_tool = "TURN_CTX_LATEST_TOOL_MARK";
        let mut messages = vec![AgentMessage::user("keep")];
        for i in 0..8 {
            messages.push(AgentMessage::assistant(format!(
                "old assistant {i} {}",
                "x".repeat(800)
            )));
            messages.push(AgentMessage::tool_result(
                "shell",
                format!("old tool {i} {}", "y".repeat(800)),
            ));
        }
        messages.push(AgentMessage::assistant("latest call"));
        messages.push(AgentMessage::tool_result("shell", latest_tool));

        let ctx = TurnContext::new(None, None);
        let built = ctx.build_marked(&messages, 400);
        let survives = agent_latest_tool_feedback_survives(&messages, &built.messages);
        assert_eq!(
            built.latest_tool_feedback_dropped, !survives,
            "drop flag must track the latest tool group exactly"
        );
        // Generous budget keeps the latest group → flag must be false.
        // Reserved latest is lineage-stamped on tool_call_id (body pristine).
        let roomy = ctx.build_marked(&messages, 100_000);
        assert!(!roomy.latest_tool_feedback_dropped);
        let src = latest_complete_tool_result_indexed(&messages)
            .map(|(i, _)| i)
            .expect("latest");
        let marker = feedback_src_marker(src);
        assert!(
            roomy.messages.iter().any(|m| {
                m.role == "tool"
                    && m.content.contains(latest_tool)
                    && message_carries_feedback_src(m, &marker)
                    && !m.content.contains(crate::agent::types::FEEDBACK_SRC_MARKER)
            }),
            "roomy window must keep call-position-stamped latest tool with pristine body"
        );
    }

    /// P1-3: when history compaction trims an older `skill` tool message,
    /// it retains a compact `already_loaded` reference carrying `(id, section)`.
    #[test]
    fn compact_tool_results_preserves_already_loaded_ref_for_trimmed_skill() {
        let skill_body = serde_json::json!({
            "id": "dashboard-management",
            "section": "Layout",
            "guide": "## Layout\n".to_string() + &"grid rules ".repeat(400),
        })
        .to_string();
        let messages = vec![
            AgentMessage::user("create dashboard"),
            AgentMessage::assistant("loading guide"),
            AgentMessage::tool_result("skill", &skill_body),
            AgentMessage::assistant("listing devices"),
            AgentMessage::tool_result("shell", r#"{"exit_code":0,"stdout":"[]"}"#),
            AgentMessage::assistant("listing dashboards"),
            AgentMessage::tool_result("shell", r#"{"exit_code":0,"stdout":"[]"}"#),
        ];
        let mut cfg = CompactionConfig::for_context_size(8_000);
        cfg.keep_recent_tool_results = 1;
        let compacted = compact_tool_results_stream_with_config(&messages, &cfg);
        let skill_msg = compacted
            .iter()
            .find(|m| m.role == "tool" && m.tool_call_name.as_deref() == Some("skill"))
            .expect("compacted history must retain compact skill reference message");
        let parsed: serde_json::Value =
            serde_json::from_str(skill_msg.content.as_ref()).expect("valid JSON ref");
        assert_eq!(parsed["already_loaded"], true);
        assert_eq!(parsed["id"], "dashboard-management");
        assert_eq!(parsed["section"], "Layout");
        assert!(
            skill_msg.content.len() < 300,
            "compacted skill ref must be compact, got {} bytes",
            skill_msg.content.len()
        );
    }

    #[tokio::test]
    async fn post_summary_context_usage_applies_ewma_calibration_factor() {
        let llm = crate::llm::LlmInterface::default();
        let history = vec![
            AgentMessage::user("列出所有设备"),
            AgentMessage::assistant("ok"),
            AgentMessage::user("继续统计每个设备的历史数据并分析趋势"),
            AgentMessage::assistant("已统计 ".repeat(800)),
        ];
        // Baseline (EWMA factor = 1.0)
        let baseline = estimate_post_summary_context_usage(&history, None, None, &llm).await;

        // Observe measured prompt_eval (~0.70x of raw estimate) across rounds so factor drops < 0.85.
        for _ in 0..10 {
            llm.note_raw_prompt_estimate(10_000).await;
            llm.observe_prompt_calibration(7_000).await;
        }
        let factor = llm.prompt_calibration_factor().await;
        assert!(factor < 0.85, "factor must track below 0.85, got {factor}");

        let calibrated = estimate_post_summary_context_usage(&history, None, None, &llm).await;
        assert!(
            calibrated.prompt_tokens < baseline.prompt_tokens,
            "calibrated post-summary usage ({}) must be strictly lower than uncalibrated ({})",
            calibrated.prompt_tokens,
            baseline.prompt_tokens
        );
    }

    #[cfg(feature = "test-utils")]
    #[tokio::test]
    async fn post_summary_context_usage_respects_prompt_budget_ceiling() {
        let llm = crate::llm::LlmInterface::default();
        let mock = std::sync::Arc::new(
            crate::testing_helpers::mock_llm::MockLlmRuntime::new(vec![]).with_max_context(16_384),
        );
        llm.set_llm(mock).await;
        llm.update_model("sparkx2.6-1.7b".to_string()).await;

        let mut history = Vec::new();
        for i in 0..8 {
            history.push(AgentMessage::user(format!("继续检查第 {i} 批区域设备")));
            history.push(AgentMessage::assistant("ok ".repeat(600)));
        }
        let usage = estimate_post_summary_context_usage(
            &history,
            Some("## 任务与目标\n继续巡检"),
            Some(5),
            &llm,
        )
        .await;
        let prompt_budget = llm.prompt_budget_for_window(16_384).await;
        assert!(
            (usage.prompt_tokens as usize) <= prompt_budget,
            "post-summary usage ({}) must stay within prompt budget ({prompt_budget})",
            usage.prompt_tokens
        );
    }

    #[test]
    fn compact_tool_results_preserves_cached_ref_and_preview_on_role_tool_messages() {
        let huge_body = format!(
            "Large string data (48.0KB) cached as $cached:shell.stdout#deadbeef — read via file_read.\n{}\nTAIL_FAULT_99C",
            "steady normal telemetry line\n".repeat(120)
        );
        let messages = vec![
            AgentMessage::user("audit fleet"),
            AgentMessage::assistant("calling device list"),
            AgentMessage::tool_result("shell", &huge_body),
            AgentMessage::assistant("checking another device"),
            AgentMessage::tool_result("shell", r#"{"exit_code":0,"stdout":"ok"}"#),
        ];
        let mut cfg = CompactionConfig::for_context_size(16_384);
        cfg.keep_recent_tool_results = 1;
        let compacted = compact_tool_results_stream_with_config(&messages, &cfg);
        let summary_msg = compacted
            .iter()
            .find(|m| m.content.contains("TAIL_FAULT_99C"))
            .expect("compacted older role=tool message must preserve tail preview");
        assert!(
            summary_msg
                .content
                .contains("$cached:shell.stdout#deadbeef"),
            "compacted older tool message must preserve $cached ref: {}",
            summary_msg.content
        );
    }

    #[test]
    fn hard_budget_auto_recover_compacts_huge_assistant_tool_call_args() {
        let mut huge_assistant_call = AgentMessage::assistant("writing archive report");
        huge_assistant_call.tool_calls = Some(vec![crate::agent::types::ToolCall {
            name: "file_write".into(),
            id: "call_big_write_1".into(),
            arguments: serde_json::json!({
                "path": "/archive/shift-001.md",
                "content": "shift log entry\n".repeat(700),
            }),
            result: None,
            round: Some(1),
        }]);
        let messages = vec![
            AgentMessage::user("保留第1轮规则约束"),
            huge_assistant_call,
            AgentMessage::tool_result("file_write", r#"{"success":false,"error":"read-only"}"#),
        ];
        let config = CompactionConfig::for_context_size(8_000);
        let budget = 600usize;
        let native_opts = MessageTokenOptions {
            replay_reasoning: false,
            native_tool_calls: true,
        };
        let built = build_context_window_with_config_build_with_opts(
            &messages,
            budget,
            &config,
            native_opts,
        );
        assert!(
            !built.latest_tool_feedback_dropped,
            "oversized assistant tool_call args must compact cleanly without dropping latest feedback"
        );
        let total_tokens: usize = built
            .messages
            .iter()
            .map(|m| estimate_message_tokens_for_opts(m, native_opts))
            .sum();
        assert!(
            total_tokens <= budget,
            "recovered window ({total_tokens}) must fit within budget ({budget})"
        );
        assert!(
            built.messages.iter().any(|m| {
                m.role == "assistant"
                    && m.tool_calls.as_ref().is_some_and(|calls| {
                        calls
                            .iter()
                            .any(|c| c.arguments.get("_compacted_args").is_some())
                    })
            }),
            "oversized tool_call arguments should be replaced with compact placeholder"
        );

        // Also exercise the second-chance auto_recover path when Phase 1 group <= budget
        // individually (~420 tok) but user + group exceeds budget (600 tok).
        let mut medium_assistant_call = AgentMessage::assistant("checking devices");
        medium_assistant_call.tool_calls = Some(vec![crate::agent::types::ToolCall {
            name: "file_write".into(),
            id: "call_med_write_2".into(),
            arguments: serde_json::json!({
                "path": "/archive/shift-002.md",
                "content": "telemetry reading ".repeat(75),
            }),
            result: None,
            round: Some(1),
        }]);
        let recover_msgs = vec![
            AgentMessage::user("请保留全部设备约束与报警阈值规则。".repeat(10)),
            medium_assistant_call,
            AgentMessage::tool_result("file_write", r#"{"success":false,"error":"read-only"}"#),
        ];
        let recovered = build_context_window_with_config_build_with_opts(
            &recover_msgs,
            budget,
            &config,
            native_opts,
        );
        assert!(
            recovered.auto_recover_attempted,
            "user + group overflow must trigger hard_budget_auto_recover"
        );
        assert!(
            !recovered.latest_tool_feedback_dropped,
            "auto_recover must preserve latest tool feedback by compacting assistant args"
        );
        let rec_tokens: usize = recovered
            .messages
            .iter()
            .map(|m| estimate_message_tokens_for_opts(m, native_opts))
            .sum();
        assert!(
            rec_tokens <= budget,
            "auto-recovered window ({rec_tokens}) must fit within budget ({budget})"
        );
    }

    #[test]
    fn stale_tool_from_earlier_turns_does_not_strip_tools_on_new_turn() {
        let messages = vec![
            AgentMessage::user("第1轮扫描设备"),
            AgentMessage::assistant("calling device list"),
            AgentMessage::tool_result("shell", r#"{"devices":["a","b"]}"#),
            AgentMessage::user("第2轮核对"),
            AgentMessage::assistant("核对摘要 ".repeat(120)),
            AgentMessage::user("第3轮巡检"),
            AgentMessage::assistant("巡检结果 ".repeat(120)),
            AgentMessage::user("第4轮执行规则创建"),
        ];
        let config = CompactionConfig::for_context_size(8_000);
        let budget = 550usize;
        let built = build_context_window_with_config_build(&messages, budget, &config);
        assert!(
            !built.latest_tool_feedback_dropped,
            "stale Turn-1 tool result (>= 2 user turns back) must not cause latest_tool_feedback_dropped"
        );
        assert!(
            !built.auto_recover_attempted,
            "stale Turn-1 tool result must not trigger auto_recover"
        );
    }

    #[test]
    fn covered_bulky_user_paste_reclaimed_while_short_correction_stays_verbatim() {
        let bulky_paste = format!("班次背景记录：{}", "巡检点正常无告警。".repeat(350));
        assert!(estimate_message_tokens(&AgentMessage::user(&bulky_paste)) > 1_600);
        let short_correction = "阈值改成29.2，不要碰cold-room-12";
        let latest_user = "现在开始创建两条规则";
        let messages = vec![
            AgentMessage::user(bulky_paste.clone()),
            AgentMessage::assistant("已归档第1班"),
            AgentMessage::user(short_correction),
            AgentMessage::assistant("已确认中期调整"),
            AgentMessage::user(latest_user),
        ];
        let built = build_context_window_with_summary_marked(
            &messages,
            6_000,
            Some("## 任务与目标\n已处理第1班背景记录与29.2调整"),
            Some(3),
        );
        assert!(
            !built
                .messages
                .iter()
                .any(|m| m.role == "user" && m.content.contains("巡检点正常无告警")),
            "covered oversized user paste must be reclaimed from verbatim re-injection"
        );
        assert!(
            built
                .messages
                .iter()
                .any(|m| m.role == "user" && m.content.contains(short_correction)),
            "short covered correction must stay verbatim"
        );
        assert!(
            built
                .messages
                .iter()
                .any(|m| m.role == "user" && m.content.contains(latest_user)),
            "latest user message must always stay verbatim"
        );
    }

    #[test]
    fn reclaimed_bulky_user_keeps_its_verbatim_summary_entry() {
        let bulky_paste = format!("班次背景记录：{}", "巡检点正常无告警。".repeat(350));
        let clean_verbatim: String =
            format!("{}...", bulky_paste.chars().take(120).collect::<String>());
        let latest_user = "现在开始创建两条规则";
        let messages = vec![
            AgentMessage::user(bulky_paste),
            AgentMessage::assistant("已归档第1班"),
            AgentMessage::user("阈值改成29.2"),
            AgentMessage::assistant("已确认中期调整"),
            AgentMessage::user(latest_user),
        ];
        let summary_with_verbatim = format!(
            "## 任务与目标\n已处理第1班背景记录\n\n{VERBATIM_USERS_START}\n- {clean_verbatim}\n- 阈值改成29.2\n{VERBATIM_USERS_END}"
        );
        let built = build_context_window_with_summary_marked(
            &messages,
            6_000,
            Some(&summary_with_verbatim),
            Some(3),
        );
        // Bulky paste was reclaimed from live user messages...
        assert!(
            !built
                .messages
                .iter()
                .any(|m| m.role == "user" && m.content.contains("巡检点正常无告警")),
            "bulky covered user paste should be reclaimed from live messages"
        );
        // ...so its verbatim anchor MUST remain inside the injected summary,
        // while the live-kept short correction ("阈值改成29.2") is deduplicated.
        let summary_msg = built
            .messages
            .iter()
            .find(|m| m.role == "system")
            .expect("summary system message must be injected");
        assert!(
            summary_msg.content.contains("巡检点正常无告警"),
            "reclaimed bulky user must retain its verbatim summary entry: {}",
            summary_msg.content
        );
        assert!(
            !summary_msg.content.contains("阈值改成29.2"),
            "live protected short user should still be deduped from summary: {}",
            summary_msg.content
        );
    }

    #[test]
    fn covered_protected_user_token_cap_scales_and_reclaims_16k_paste() {
        assert_eq!(covered_protected_user_token_cap(2_000), 400);
        assert_eq!(covered_protected_user_token_cap(4_096), 512);
        assert_eq!(covered_protected_user_token_cap(8_192), 1_000);
        assert_eq!(covered_protected_user_token_cap(16_384), 1_000);
        assert_eq!(covered_protected_user_token_cap(131_072), 1_000);
        assert_eq!(covered_protected_user_token_cap(262_144), 1_000);

        // ~1,500-token covered paste at 16K (budget=12_000) must be reclaimed
        // while a ~150-token covered instruction stays verbatim.
        let medium_bulky_paste = format!("班次长记录：{}", "常规巡检正常。".repeat(130));
        let paste_tokens = estimate_message_tokens(&AgentMessage::user(&medium_bulky_paste));
        assert!(
            paste_tokens > 1_000 && paste_tokens < 2_500,
            "unexpected paste tokens: {paste_tokens}"
        );
        let short_instruction = format!("只读约束提醒：{}", "不碰cold-room-12。".repeat(12));
        let short_tokens = estimate_message_tokens(&AgentMessage::user(&short_instruction));
        assert!(
            short_tokens < 400,
            "unexpected short tokens: {short_tokens}"
        );
        let latest_user = "执行最终规则创建";
        let messages = vec![
            AgentMessage::user(medium_bulky_paste),
            AgentMessage::assistant("第1班已归档"),
            AgentMessage::user(short_instruction.clone()),
            AgentMessage::assistant("约束已确认"),
            AgentMessage::user(latest_user),
        ];
        let built = build_context_window_with_summary_marked(
            &messages,
            12_000,
            Some("## 任务与目标\n已处理第1班背景"),
            Some(3),
        );
        assert!(
            !built
                .messages
                .iter()
                .any(|m| m.role == "user" && m.content.contains("常规巡检正常")),
            "16K covered ~1500-token paste must be reclaimed"
        );
        assert!(
            built
                .messages
                .iter()
                .any(|m| m.role == "user" && m.content.contains(&short_instruction)),
            "covered short instruction must stay verbatim"
        );
        assert!(
            built
                .messages
                .iter()
                .any(|m| m.role == "user" && m.content.contains(latest_user)),
            "latest user message must stay verbatim"
        );
    }

    #[test]
    fn reversible_masking_hysteresis_freezes_prefix_until_next_watermark() {
        let mut cache = LargeDataCache::new();
        let big_payload = format!(
            "{{\"items\":[{}]}}",
            (0..40)
                .map(|i| format!("{{\"id\":\"dev-{i}\",\"status\":\"online\",\"temp\":22.{i}}}"))
                .collect::<Vec<_>>()
                .join(",")
        );
        assert!(big_payload.len() > OBS_MASK_MIN_BYTES);

        // Under 65% of a generous 20_000-token history budget: zero masking occurs.
        let mut msgs = vec![
            AgentMessage::user("round 1"),
            AgentMessage::assistant("calling shell"),
            AgentMessage::tool_result("shell", &big_payload),
            AgentMessage::assistant("calling shell 2"),
            AgentMessage::tool_result("shell", &big_payload),
            AgentMessage::assistant("calling shell 3"),
            AgentMessage::tool_result("shell", &big_payload),
            AgentMessage::assistant("calling shell 4"),
            AgentMessage::tool_result("shell", &big_payload),
        ];
        let mut mask_up_to = 0usize;
        let masked_under = apply_reversible_observation_masking(
            &mut msgs,
            0,
            &mut mask_up_to,
            20_000,
            2,
            &mut cache,
        );
        assert_eq!(masked_under, 0);
        assert_eq!(mask_up_to, 0);

        // Now use a tight budget (e.g. 2_800 tokens -> 65% watermark = 1_820 tokens)
        // so the 4 bulky tool outputs exceed the 65% watermark and trigger one batch.
        let total_before: usize = msgs.iter().map(estimate_message_tokens).sum();
        assert!(total_before > (2_800 * OBS_MASK_SOFT_WATERMARK_PCT) / 100);
        let mut batch1 = msgs.clone();
        let masked_batch1 = apply_reversible_observation_masking(
            &mut batch1,
            0,
            &mut mask_up_to,
            2_800,
            2,
            &mut cache,
        );
        assert!(
            masked_batch1 >= 2,
            "expected older batch to mask: {masked_batch1}"
        );
        let watermark_w = mask_up_to;
        assert!(watermark_w > 0 && watermark_w < batch1.len());

        // Append 2 tiny follow-up messages that keep the masked total under the 65%
        // watermark of a 4_000-token budget; watermark MUST stay frozen at `watermark_w`
        // and messages[0..watermark_w] MUST be byte-identical.
        let mut batch2 = msgs.clone();
        batch2.push(AgentMessage::user("ok noted"));
        batch2.push(AgentMessage::assistant("ready for next step"));
        let mut frozen_up_to = watermark_w;
        apply_reversible_observation_masking(
            &mut batch2,
            0,
            &mut frozen_up_to,
            4_000,
            2,
            &mut cache,
        );
        assert_eq!(
            frozen_up_to, watermark_w,
            "hysteresis must freeze mask_up_to between watermarks"
        );
        for idx in 0..watermark_w {
            assert_eq!(
                batch1[idx].content.as_ref(),
                batch2[idx].content.as_ref(),
                "frozen prefix at index {idx} must remain byte-identical across turns"
            );
        }
    }

    #[tokio::test]
    async fn reversible_masking_preserves_role_tool_and_roundtrips_via_file_read_cached() {
        let mut state = AgentInternalState::new("mask-roundtrip".into());
        let huge_devices = format!(
            "{{\"devices\":[{}],\"sentinel\":\"COLD_ROOM_ALPHA_7\"}}",
            (0..90)
                .map(|i| format!(
                    "{{\"device_id\":\"sensor-{i}\",\"online\":true,\"temp\":{}}}",
                    18 + (i % 15)
                ))
                .collect::<Vec<_>>()
                .join(",")
        );
        assert!(huge_devices.len() > 4_000);
        let raw_tokens = crate::agent::tokenizer::estimate_tokens(&huge_devices);

        state.memory = vec![
            AgentMessage::user("list fleet"),
            AgentMessage::assistant("running device list"),
            AgentMessage::tool_result("shell", &huge_devices),
            AgentMessage::assistant("checking status"),
            AgentMessage::tool_result("shell", "{\"ok\":true,\"count\":90}"),
            AgentMessage::assistant("checking alerts"),
            AgentMessage::tool_result("shell", "{\"alerts\":0}"),
        ];
        let mut cloned = state.memory.clone();
        let mut mask_up_to = 0usize;
        let masked_count = apply_reversible_observation_masking(
            &mut cloned,
            0,
            &mut mask_up_to,
            1_200,
            2,
            &mut state.large_data_cache,
        );
        assert_eq!(masked_count, 1);
        // Stored memory must NEVER be mutated in place.
        assert_eq!(state.memory[2].content.as_ref(), huge_devices);

        let masked_msg = &cloned[2];
        assert_eq!(masked_msg.role, "tool");
        assert_eq!(masked_msg.tool_call_name.as_deref(), Some("shell"));
        let masked_tokens = estimate_message_tokens(masked_msg);
        assert!(
            masked_tokens * 10 < raw_tokens * 4,
            "expected >60% token reduction (raw={raw_tokens}, masked={masked_tokens})"
        );

        let cached_ref =
            crate::agent::history_select::extract_cached_data_ref(masked_msg.content.as_ref())
                .expect("masked observation must embed $cached: ref");
        assert!(cached_ref.starts_with("$cached:obs_shell#"));

        let mut registry = crate::toolkit::ToolRegistry::new();
        registry.register(std::sync::Arc::new(
            crate::toolkit::file_read::FileReadTool::new(std::env::temp_dir()),
        ));

        let search_out = super::super::resolve::try_cached_file_read_with_context(
            &registry,
            "file_read",
            &serde_json::json!({"path": cached_ref, "query": "COLD_ROOM_ALPHA_7"}),
            &state.large_data_cache,
            None,
        )
        .expect("cached search handled by door");
        assert!(search_out.data.to_string().contains("COLD_ROOM_ALPHA_7"));

        let page_out = super::super::resolve::try_cached_file_read_with_context(
            &registry,
            "file_read",
            &serde_json::json!({"path": cached_ref, "char_offset": 0}),
            &state.large_data_cache,
            None,
        )
        .expect("cached read_window handled by door");
        assert!(
            page_out.data["content"]
                .as_str()
                .unwrap()
                .contains("sensor-0")
        );
    }

    #[test]
    fn reversible_masking_protects_recent_tools_tiny_outputs_and_summarized_prefix() {
        let mut cache = LargeDataCache::new();
        let big_old_summarized = "SUMMARIZED_BODY_DO_NOT_ARCHIVE ".repeat(80);
        let big_skill = serde_json::json!({
            "id": "rule-management",
            "section": "Triggers",
            "guide": "## Triggers\n".to_string() + &"Use __online == 1 for connect rules. ".repeat(30),
        })
        .to_string();
        let tiny_tool = "{\"exit_code\":0,\"ok\":true}".to_string();
        let recent_big = "RECENT_PROTECTED_TOOL_BODY ".repeat(80);

        let mut messages = vec![
            AgentMessage::user("u0"),
            AgentMessage::assistant("a0"),
            AgentMessage::tool_result("shell", &big_old_summarized),
            AgentMessage::user("u1"),
            AgentMessage::assistant("loading skill"),
            AgentMessage::tool_result("skill", &big_skill),
            AgentMessage::assistant("running tiny"),
            AgentMessage::tool_result("shell", &tiny_tool),
            AgentMessage::assistant("running recent big 1"),
            AgentMessage::tool_result("shell", &recent_big),
            AgentMessage::assistant("running recent big 2"),
            AgentMessage::tool_result("shell", &recent_big),
        ];

        // Index 0..=2 are already covered by summary (`unsummarized_start = 3`).
        let mut mask_up_to = 0usize;
        let count = apply_reversible_observation_masking(
            &mut messages,
            3,
            &mut mask_up_to,
            600,
            2,
            &mut cache,
        );
        assert_eq!(
            count, 0,
            "current-turn skill guide is protected; nothing else is eligible"
        );
        assert!(
            cache.entry_keys().is_empty(),
            "summarized prefix must not be archived into LargeDataCache"
        );
        assert_eq!(messages[2].content.as_ref(), big_old_summarized);
        assert_eq!(messages[5].content.as_ref(), big_skill);
        assert_eq!(messages[7].content.as_ref(), tiny_tool);
        assert_eq!(messages[9].content.as_ref(), recent_big);
        assert_eq!(messages[11].content.as_ref(), recent_big);
    }

    #[test]
    fn turn_context_masking_aligns_watermark_across_depth_drain() {
        let mut state = AgentInternalState::new("depth-align".into());
        let big = "DEVICE_TELEMETRY_ROW ".repeat(140);
        // Simulate 4 turns -> chat_history_depth=2 drains turns 0 and 1.
        state.memory = vec![
            AgentMessage::user("u0"),
            AgentMessage::assistant("a0"),
            AgentMessage::user("u1"),
            AgentMessage::assistant("a1"),
            AgentMessage::user("u2"),
            AgentMessage::assistant("a2"),
            AgentMessage::tool_result("shell", &big),
            AgentMessage::assistant("a2b"),
            AgentMessage::tool_result("shell", "{\"ok\":true}"),
            AgentMessage::assistant("a2c"),
            AgentMessage::tool_result("shell", "{\"ok\":true}"),
            AgentMessage::assistant("a2d"),
            AgentMessage::tool_result("shell", "{\"ok\":true}"),
            AgentMessage::user("u3"),
            AgentMessage::assistant("a3"),
            AgentMessage::tool_result("shell", "{\"ok\":true}"),
        ];
        // Test helper `apply_turn_observation_masking` with drained=4 (representing turns 0+1 dropped).
        let mut drained_window = state.memory[4..].to_vec();
        let masked =
            apply_turn_observation_masking(&mut drained_window, 4, None, None, 600, &mut state);
        assert_eq!(masked, 1);
        assert!(
            state.observation_mask_up_to > 4,
            "stored full-memory watermark ({}) must include drained offset 4",
            state.observation_mask_up_to
        );
        let expected_masked = drained_window[2].content.clone();

        // Subsequent turn with same drained=4 and shifted watermark must freeze & reproduce identical text.
        let mut next_window = state.memory[4..].to_vec();
        apply_turn_observation_masking(&mut next_window, 4, None, None, 1_500, &mut state);
        assert_eq!(next_window[2].content, expected_masked);
    }

    #[test]
    fn observation_masking_archives_own_payload_when_output_echoes_prior_cached_ref() {
        let new_payload = format!(
            "input_arg=$cached:prev_data\nnew_sensor_dump={}",
            "V".repeat(3_500)
        );
        let mut state = AgentInternalState::new("b3-test".into());
        state.memory = vec![
            AgentMessage::user("u1"),
            AgentMessage::assistant("a1"),
            AgentMessage::tool_result("shell", &new_payload),
            AgentMessage::assistant("a2"),
            AgentMessage::tool_result("shell", "{\"ok\":true}"),
            AgentMessage::assistant("a3"),
            AgentMessage::tool_result("shell", "{\"ok\":true}"),
            AgentMessage::assistant("a4"),
            AgentMessage::tool_result("shell", "{\"ok\":true}"),
            AgentMessage::user("u2"),
            AgentMessage::assistant("a5"),
            AgentMessage::tool_result("shell", "{\"ok\":true}"),
        ];
        let mut window = state.memory.clone();
        let masked = apply_turn_observation_masking(&mut window, 0, None, None, 400, &mut state);
        assert_eq!(masked, 1);
        let stub = window[2].content.as_ref();
        let header = stub.lines().next().unwrap_or("");
        assert!(
            !header.contains("$cached:prev_data"),
            "must NOT hijack echoed ref from payload: {stub}"
        );
        assert!(
            header.contains("ref=$cached:obs_shell#"),
            "must archive under dedicated obs_shell ref: {stub}"
        );
        let obs_key = stub
            .split("$cached:")
            .nth(1)
            .and_then(|s| s.split([' ', '"', ',']).next())
            .expect("obs key");
        let read_back = state
            .large_data_cache
            .read_cached_window(&format!("$cached:{obs_key}"), 0, Some(10_000))
            .expect("archived payload must be readable via $cached:obs_*");
        assert_eq!(read_back.content, new_payload);
    }

    #[test]
    fn summary_dedupe_and_covered_cap_stay_stable_under_budget_jitter() {
        let short_covered = AgentMessage::user("threshold 42");
        let messages = vec![
            short_covered.clone(),
            AgentMessage::assistant("noted"),
            AgentMessage::user("later turn"),
            AgentMessage::assistant("working"),
            AgentMessage::tool_result("shell", "x".repeat(4_000)),
            AgentMessage::user("current ask"),
        ];
        let summary_text = format!(
            "## Summary\nDone.\n\n{VERBATIM_USERS_START}\n- threshold 42\n- evicted earlier\n{VERBATIM_USERS_END}"
        );
        // Simulate per-round EWMA calibration changing `max_tokens` between 3_000 and 1_200,
        // with session-fixed `cap_budget_hint = Some(10_922)` (~16K * 2/3).
        let b1 = build_context_window_with_summary_marked_with_opts(
            &messages,
            3_000,
            Some(&summary_text),
            Some(1),
            Some(10_922),
            MessageTokenOptions::default(),
        );
        let b2 = build_context_window_with_summary_marked_with_opts(
            &messages,
            1_200,
            Some(&summary_text),
            Some(1),
            Some(10_922),
            MessageTokenOptions::default(),
        );
        assert_eq!(
            b1.messages[0].content.as_ref(),
            b2.messages[0].content.as_ref(),
            "leading summary system message must stay byte-identical despite hard-budget eviction jitter"
        );
    }

    #[test]
    fn obs_mask_abs_cap_defaults_to_window_and_respects_override() {
        // No fixed per-model cap: the watermark follows the opened window.
        for model in [
            "sparkx2.6-1.7b",
            "qwen3.5:4b",
            "qwen2.5-14b-instruct",
            "qwen3-32b",
            "claude-sonnet-4-6",
        ] {
            assert_eq!(
                obs_mask_abs_cap_for_model_with_env(model, None),
                None,
                "{model}"
            );
        }
        assert_eq!(
            obs_mask_abs_cap_for_model_with_env("sparkx2.6-1.7b", Some("6000")),
            Some(6_000)
        );
        assert_eq!(
            obs_mask_abs_cap_for_model_with_env("sparkx2.6-1.7b", Some("none")),
            None
        );
    }

    #[test]
    fn masking_watermarks_scale_with_history_budget() {
        // 32K window (~24K history budget) -> high 85%, low 70%.
        assert_eq!(masking_watermarks(24_000, None), (20_400, 16_800));
        // 64K window (~48K history budget).
        assert_eq!(masking_watermarks(48_000, None), (40_800, 33_600));
        // An explicit cap bounds high and scales low proportionally.
        assert_eq!(masking_watermarks(48_000, Some(17_000)), (17_000, 14_000));
    }

    #[test]
    fn prior_turn_bulky_threshold_scales_with_budget_and_keeps_noise_folding() {
        assert_eq!(prior_bulky_min_bytes_for_budget(10_000), 6_000);
        assert_eq!(prior_bulky_min_bytes_for_budget(100_000), 40_000);
        assert_eq!(prior_bulky_min_bytes_for_budget(200_000), 48_000);

        let device_list_18kb = "device_row ".repeat(1_700); // ~18.7 KB
        let failed_msg = format!("Tool execution failed: {}", "x".repeat(400));
        let build_msgs = || {
            vec![
                AgentMessage::user("devices?"),
                AgentMessage::assistant("ok"),
                AgentMessage::tool_result("shell", &device_list_18kb),
                AgentMessage::assistant("err"),
                AgentMessage::tool_result("shell", &failed_msg),
                AgentMessage::user("check again"),
            ]
        };

        // Large 128K window keeps 18.7 KB device list verbatim while still folding errors.
        let mut big_msgs = build_msgs();
        let mut cache_big = LargeDataCache::new();
        let folded_big = fold_prior_turn_tool_observations_with_budget(
            &mut big_msgs,
            0,
            5,
            100_000,
            &mut cache_big,
        );
        assert_eq!(folded_big, 1);
        assert_eq!(big_msgs[2].content.as_ref(), device_list_18kb);
        assert!(big_msgs[4].content.starts_with("[masked observation:"));

        // Small 16K window still folds 18.7 KB outputs.
        let mut small_msgs = build_msgs();
        let mut cache_small = LargeDataCache::new();
        let folded_small = fold_prior_turn_tool_observations_with_budget(
            &mut small_msgs,
            0,
            5,
            10_000,
            &mut cache_small,
        );
        assert_eq!(folded_small, 2);
        assert!(small_msgs[2].content.starts_with("[masked observation:"));
    }

    #[test]
    fn progressive_masking_stops_at_low_watermark_and_keeps_newer_outputs() {
        let mut cache = LargeDataCache::new();
        let big = "METRIC_DUMP ".repeat(900); // ~2.7K tokens each
        let mut messages = vec![AgentMessage::user("u1")];
        for i in 0..8 {
            messages.push(AgentMessage::assistant(format!("a{i}")));
            messages.push(AgentMessage::tool_result("shell", &big));
        }
        let total: usize = messages
            .iter()
            .map(|m| estimate_message_tokens_for_opts(m, MessageTokenOptions::default()))
            .sum();
        // Budget so that the window is just over the high watermark.
        let budget = (total * 100) / 90;
        let (_, low) = masking_watermarks(budget, None);
        let mut up_to = 0;
        let masked = apply_reversible_observation_masking_with_opts(
            &mut messages,
            0,
            &mut up_to,
            budget,
            2,
            &mut cache,
            MessageTokenOptions::default(),
            None,
        );
        assert!(masked >= 1, "expected at least one fold");
        let after: usize = messages
            .iter()
            .map(|m| estimate_message_tokens_for_opts(m, MessageTokenOptions::default()))
            .sum();
        assert!(
            after <= low,
            "should fold down to low watermark: after={after} low={low}"
        );
        // Oldest folds first; the newest outputs stay verbatim (not an all-at-once batch).
        assert!(messages[2].content.starts_with(MASKED_OBSERVATION_PREFIX));
        assert!(!messages[12].content.starts_with(MASKED_OBSERVATION_PREFIX));
        assert!(!messages[16].content.starts_with(MASKED_OBSERVATION_PREFIX));
        assert_eq!(
            up_to,
            (0..messages.len())
                .rev()
                .find(|&i| messages[i].content.starts_with(MASKED_OBSERVATION_PREFIX))
                .unwrap()
                + 1
        );
    }

    #[test]
    fn current_turn_skill_guide_is_never_masked_by_watermark() {
        let mut cache = LargeDataCache::new();
        let guide = serde_json::json!({
            "action": "load",
            "id": "extension-development",
            "guide": "template syntax ".repeat(400)
        })
        .to_string();
        let big = "LOG_LINE ".repeat(1200);
        let mut messages = vec![
            AgentMessage::user("write a weather skill"),
            AgentMessage::assistant("loading guide"),
            AgentMessage::tool_result("skill", &guide),
        ];
        for i in 0..6 {
            messages.push(AgentMessage::assistant(format!("explore {i}")));
            messages.push(AgentMessage::tool_result("shell", &big));
        }
        let mut up_to = 0;
        let masked = apply_reversible_observation_masking_with_opts(
            &mut messages,
            0,
            &mut up_to,
            6_000,
            2,
            &mut cache,
            MessageTokenOptions::default(),
            None,
        );
        assert!(masked >= 1);
        assert_eq!(
            messages[2].content.as_ref(),
            guide,
            "current-turn skill guide must stay intact"
        );
        assert!(messages[4].content.starts_with(MASKED_OBSERVATION_PREFIX));
    }

    #[test]
    fn small_model_abs_cap_triggers_masking_early_under_64k_window() {
        let mut cache = LargeDataCache::new();
        let big = "METRIC_DUMP ".repeat(900); // ~10.8KB (~2700+ tokens)
        let mut messages = vec![
            AgentMessage::user("u1"),
            AgentMessage::assistant("a1"),
            AgentMessage::tool_result("shell", &big),
            AgentMessage::assistant("a2"),
            AgentMessage::tool_result("shell", &big),
            AgentMessage::assistant("a3"),
            AgentMessage::tool_result("shell", &big),
            AgentMessage::assistant("a4"),
            AgentMessage::tool_result("shell", &big),
            AgentMessage::assistant("a5"),
            AgentMessage::tool_result("shell", &big),
            AgentMessage::assistant("a6"),
            AgentMessage::tool_result("shell", &big),
        ];
        // Under a 64K history_budget (50_000), 65% watermark is 32,500 — without
        // abs_cap nothing masks here. With abs_cap=Some(14_000), older tool outputs mask!
        let mut mask_up_to_no_cap = 0;
        let count_no_cap = apply_reversible_observation_masking_with_opts(
            &mut messages.clone(),
            0,
            &mut mask_up_to_no_cap,
            50_000,
            2,
            &mut cache,
            MessageTokenOptions::default(),
            None,
        );
        assert_eq!(count_no_cap, 0);

        let mut mask_up_to_capped = 0;
        let count_capped = apply_reversible_observation_masking_with_opts(
            &mut messages,
            0,
            &mut mask_up_to_capped,
            50_000,
            2,
            &mut cache,
            MessageTokenOptions::default(),
            Some(14_000),
        );
        assert!(
            count_capped >= 2,
            "expected small-model abs cap to fold early, got {count_capped}"
        );
        assert!(messages[2].content.starts_with(MASKED_OBSERVATION_PREFIX));
    }

    #[test]
    fn current_and_immediate_prior_turn_skill_stay_unmasked_while_older_folds() {
        let mut state = AgentInternalState::new("skill-retention".into());
        let skill_doc_old = serde_json::json!({
            "action": "load",
            "id": "device-onboarding",
            "guide": "old skill syntax ".repeat(40)
        })
        .to_string();
        let skill_doc_recent = serde_json::json!({
            "action": "load",
            "id": "rule-authoring",
            "guide": "recent skill syntax ".repeat(40)
        })
        .to_string();
        let big_shell = "LOG_LINE ".repeat(300); // > 1500B bulky output

        // Turn 0 (older): loaded `device-onboarding`
        // Turn 1 (immediate prior): loaded `rule-authoring` + ran bulky shell
        // Turn 2 (starting now): prior turns before idx 9 are folded
        state.memory = vec![
            AgentMessage::user("turn 0"),
            AgentMessage::assistant("loading old skill"),
            AgentMessage::tool_result("skill", &skill_doc_old),
            AgentMessage::assistant("done turn 0"),
            AgentMessage::user("turn 1"),
            AgentMessage::assistant("loading recent skill"),
            AgentMessage::tool_result("skill", &skill_doc_recent),
            AgentMessage::assistant("listing"),
            AgentMessage::tool_result("shell", &big_shell),
            AgentMessage::user("turn 2"),
        ];

        let mut window = state.memory[..9].to_vec();
        let folded = apply_turn_observation_masking_with_opts(
            &mut window,
            0,
            None,
            None,
            50_000,
            &mut state,
            MessageTokenOptions::default(),
            Some(14_000),
            Some(9),
        );
        assert_eq!(folded, 1, "expected only the stale skill guide to fold");
        assert!(
            window[2].content.contains("\"already_loaded\":true"),
            "2+ turns old skill guide should fold: {}",
            window[2].content
        );
        assert_eq!(
            window[6].content.as_ref(),
            skill_doc_recent,
            "immediately preceding turn skill guide must stay intact"
        );
        assert_eq!(
            window[8].content.as_ref(),
            big_shell,
            "successful prior-turn data stays verbatim below the watermark"
        );
    }

    #[test]
    fn new_turn_folds_prior_help_failed_and_bulky_outputs_without_mutating_memory() {
        let mut state = AgentInternalState::new("fold-prior".into());
        let help_out = format!(
            "Usage: neomind device [OPTIONS] <COMMAND>\n\nOptions:\n{}\nCommands:\n  list\n  create",
            "  --flag  description\n".repeat(20)
        );
        let failed_out = serde_json::json!({
            "exit_code": 2,
            "stderr": format!("error: unexpected argument '--foo' {}", "detail ".repeat(45))
        })
        .to_string();
        let write_ok = "{\"success\":true,\"id\":\"dev-1\"}".to_string();

        state.memory = vec![
            AgentMessage::user("create device"),
            AgentMessage::assistant("checking help"),
            AgentMessage::tool_result("shell", &help_out),
            AgentMessage::assistant("trying command"),
            AgentMessage::tool_result("shell", &failed_out),
            AgentMessage::assistant("succeeded"),
            AgentMessage::tool_result("shell", &write_ok),
            AgentMessage::assistant("Created dev-1."),
            AgentMessage::user("what is weather?"),
        ];

        let mut window = state.memory[..8].to_vec();
        let folded = apply_turn_observation_masking_with_opts(
            &mut window,
            0,
            None,
            None,
            50_000,
            &mut state,
            MessageTokenOptions::default(),
            Some(8_000),
            Some(8),
        );
        assert_eq!(folded, 2, "expected --help and failed output to fold");
        assert!(window[2].content.starts_with(MASKED_OBSERVATION_PREFIX));
        assert!(window[4].content.starts_with(MASKED_OBSERVATION_PREFIX));
        assert_eq!(window[6].content.as_ref(), write_ok);
        assert_eq!(window[7].content.as_ref(), "Created dev-1.");
        // Persisted state.memory must stay untouched.
        assert_eq!(state.memory[2].content.as_ref(), help_out);
        assert_eq!(state.memory[4].content.as_ref(), failed_out);
    }

    #[test]
    fn compound_help_plus_device_get_is_not_folded_as_help_noise() {
        let mut state = AgentInternalState::new("compound-help-keep".into());

        // Case 1: Pure `--help` shell call MUST still fold at the turn boundary.
        let pure_help_out = format!(
            "Usage: neomind device get [OPTIONS] <ID>\n\nOptions:\n{}",
            "  --commands  Show commands\n".repeat(16)
        );
        let mut pure_assistant = AgentMessage::assistant("checking device get syntax");
        pure_assistant.tool_calls = Some(vec![crate::agent::types::ToolCall {
            id: "call_pure_help".to_string(),
            name: "shell".to_string(),
            arguments: serde_json::json!({ "command": "neomind device get --help" }),
            result: None,
            round: None,
        }]);
        let mut pure_tool_msg = AgentMessage::tool_result("shell", &pure_help_out);
        pure_tool_msg.tool_call_id = Some("call_pure_help".to_string());

        // Case 2: Compound `--help; device get 9999` carrying Usage + device JSON MUST stay verbatim.
        let compound_out = format!(
            "Usage: neomind device get [OPTIONS] <ID>\nOptions: --commands\n{{\"success\":true,\"data\":{{\"device\":{{\"id\":\"9999\"}},\"metrics\":{{\"values.image\":{{\"value\":\"/api/images/9999/values.image/1.jpg\"}},\"pad\":\"{}\"}}}}}}",
            "x".repeat(400)
        );
        let mut compound_assistant = AgentMessage::assistant("inspecting device 9999");
        compound_assistant.tool_calls = Some(vec![crate::agent::types::ToolCall {
            id: "call_compound".to_string(),
            name: "shell".to_string(),
            arguments: serde_json::json!({
                "command": "neomind device get 9999 --help 2>/dev/null; neomind device get 9999 2>/dev/null | head -c 3000"
            }),
            result: None,
            round: None,
        }]);
        let mut compound_tool_msg = AgentMessage::tool_result("shell", &compound_out);
        compound_tool_msg.tool_call_id = Some("call_compound".to_string());

        state.memory = vec![
            AgentMessage::user("check 9999"),
            pure_assistant,
            pure_tool_msg,
            compound_assistant,
            compound_tool_msg,
            AgentMessage::assistant("done"),
            AgentMessage::user("analyze its image"),
        ];

        let mut window = state.memory[..6].to_vec();
        let folded = apply_turn_observation_masking_with_opts(
            &mut window,
            0,
            None,
            None,
            50_000,
            &mut state,
            MessageTokenOptions::default(),
            Some(8_000),
            Some(6),
        );
        assert_eq!(folded, 1, "only pure --help should fold, not compound data");
        assert!(
            window[2].content.starts_with(MASKED_OBSERVATION_PREFIX),
            "pure --help output must fold: {}",
            window[2].content
        );
        assert_eq!(
            window[4].content.as_ref(),
            compound_out,
            "compound help+data output must stay verbatim in prior turn"
        );
    }

    #[test]
    fn multi_tool_batch_without_call_ids_and_df_h_stay_unfolded() {
        let mut state = AgentInternalState::new("multi-batch-help-check".into());
        let help_out = format!(
            "Usage: neomind device get [OPTIONS] <ID>\n\nOptions:\n{}",
            "  --commands  Show commands\n".repeat(16)
        );
        let df_out = format!(
            "Filesystem      Size   Used  Avail Capacity  Mounted on\n/dev/disk3s1   460Gi  400Gi   36Gi    92%    /{}",
            "\n/dev/disk3s2   460Gi   10Gi   36Gi    22%    /System".repeat(10)
        );

        let mut batch_assistant = AgentMessage::assistant("checking help and disk space");
        batch_assistant.tool_calls = Some(vec![
            crate::agent::types::ToolCall {
                id: "call_1".to_string(),
                name: "shell".to_string(),
                arguments: serde_json::json!({ "command": "neomind device get --help" }),
                result: None,
                round: None,
            },
            crate::agent::types::ToolCall {
                id: "call_2".to_string(),
                name: "shell".to_string(),
                arguments: serde_json::json!({ "command": "df -h" }),
                result: None,
                round: None,
            },
        ]);
        // Production stream_core pushes tool_result messages with `tool_call_id: None`.
        let t1 = AgentMessage::tool_result("shell", &help_out);
        let t2 = AgentMessage::tool_result("shell", &df_out);

        state.memory = vec![
            AgentMessage::user("check disk"),
            batch_assistant,
            t1,
            t2,
            AgentMessage::assistant("done"),
            AgentMessage::user("summarize"),
        ];

        let mut window = state.memory[..5].to_vec();
        let folded = apply_turn_observation_masking_with_opts(
            &mut window,
            0,
            None,
            None,
            50_000,
            &mut state,
            MessageTokenOptions::default(),
            Some(8_000),
            Some(6),
        );
        assert_eq!(
            folded, 1,
            "only call[0] (--help) should fold, never call[1] (df -h)"
        );
        assert!(window[2].content.starts_with(MASKED_OBSERVATION_PREFIX));
        assert_eq!(window[3].content.as_ref(), df_out);

        assert!(!shell_command_is_pure_help("df -h"));
        assert!(!shell_command_is_pure_help("du -h /tmp"));
        assert!(!shell_command_is_pure_help("free -h"));
        assert!(!shell_command_is_pure_help("neomind skill search help"));
        assert!(!shell_command_is_pure_help(
            "neomind device create --name \"help desk\""
        ));
        assert!(shell_command_is_pure_help("neomind device --help"));
        assert!(shell_command_is_pure_help("neomind help device"));
        assert!(shell_command_is_pure_help("neomind device help"));
        assert!(shell_command_is_pure_help(
            "NEOMIND_JSON=1 neomind device -h"
        ));
        assert!(shell_command_is_pure_help(
            "neomind device --help &>/dev/null"
        ));
        assert!(shell_command_is_pure_help(
            "neomind device help 2>/dev/null"
        ));
        assert!(!shell_command_is_pure_help("rg -- --help crates/"));

        // Real shell envelope with escaped JSON in `stdout` + Usage/Options must NOT fold;
        // non-shell file_read(query="--help") must NOT fold; positional fallback with mismatched id works.
        let escaped_shell_out = serde_json::json!({
            "exit_code": 0,
            "stdout": format!("Usage: probe\nOptions: --foo\n{{\"success\":true,\"pad\":\"{}\"}}", "z".repeat(400)),
            "stderr": ""
        })
        .to_string();
        let help_text = format!(
            "Usage: neomind device [OPTIONS]\nOptions:\n{}",
            "  --commands  Show detailed command help\n".repeat(16)
        );
        let mut mixed_assistant = AgentMessage::assistant("running probes");
        mixed_assistant.tool_calls = Some(vec![
            crate::agent::types::ToolCall {
                id: String::new(),
                name: "shell".to_string(),
                arguments: serde_json::json!({ "command": "neomind device get --help; echo done" }),
                result: None,
                round: None,
            },
            crate::agent::types::ToolCall {
                id: String::new(),
                name: "file_read".to_string(),
                arguments: serde_json::json!({ "path": "CLI.md", "query": "--help" }),
                result: None,
                round: None,
            },
            crate::agent::types::ToolCall {
                id: String::new(),
                name: "shell".to_string(),
                arguments: serde_json::json!({ "command": "neomind device --help" }),
                result: None,
                round: None,
            },
        ]);
        let mut m0 = AgentMessage::tool_result("shell", &escaped_shell_out);
        m0.tool_call_id = Some("provider_id_0".to_string());
        let m1 = AgentMessage::tool_result("file_read", &help_text);
        let m2 = AgentMessage::tool_result("shell", &help_text);
        let mut st2 = AgentInternalState::new("envelope-help-keep".into());
        st2.memory = vec![
            AgentMessage::user("probe"),
            mixed_assistant,
            m0,
            m1,
            m2,
            AgentMessage::assistant("done"),
            AgentMessage::user("next"),
        ];
        let mut w2 = st2.memory[..6].to_vec();
        let folded2 = apply_turn_observation_masking_with_opts(
            &mut w2,
            0,
            None,
            None,
            50_000,
            &mut st2,
            MessageTokenOptions::default(),
            Some(8_000),
            Some(6),
        );
        assert_eq!(folded2, 1, "only the genuine --help shell call may fold");
        assert_eq!(w2[2].content.as_ref(), escaped_shell_out);
        assert_eq!(w2[3].content.as_ref(), help_text);
        assert!(w2[4].content.starts_with(MASKED_OBSERVATION_PREFIX));
    }

    #[test]
    fn superseded_file_write_and_read_cleanup_keeps_latest_and_folds_bulky_prior() {
        let mut state = AgentInternalState::new("superseded-file-ops".into());
        let old_code = "print('old')\n".repeat(120); // > 1000B
        let new_code = "print('new')\n".repeat(120);
        let bulky_list = "{\"devices\":[\"cam-1\",\"cam-2\"]}\n".repeat(1400); // > 40KB for 100K budget

        let mut write1 = AgentMessage::assistant("writing v1");
        write1.tool_calls = Some(vec![crate::agent::types::ToolCall {
            id: "c_w1".into(),
            name: "file_write".into(),
            arguments: serde_json::json!({ "path": "./network_scan.py", "content": old_code }),
            result: None,
            round: Some(1),
        }]);
        let mut read1_call = AgentMessage::assistant("reading v1");
        read1_call.tool_calls = Some(vec![crate::agent::types::ToolCall {
            id: "c_r1".into(),
            name: "file_read".into(),
            arguments: serde_json::json!({ "path": "./network_scan.py" }),
            result: None,
            round: Some(2),
        }]);
        let mut write2 = AgentMessage::assistant("writing v2");
        write2.tool_calls = Some(vec![crate::agent::types::ToolCall {
            id: "c_w2".into(),
            name: "file_write".into(),
            arguments: serde_json::json!({ "path": "network_scan.py", "content": new_code.clone() }),
            result: None,
            round: Some(3),
        }]);
        let mut read_cached = AgentMessage::tool_result(
            "file_read",
            serde_json::json!({
                "path": "network_scan.py",
                "reference": "$cached:file_read.content#abc",
                "char_offset": 0,
                "content": "cached slice"
            })
            .to_string(),
        );
        read_cached.tool_call_id = None;

        state.memory = vec![
            AgentMessage::user("turn 1"),
            AgentMessage::assistant("listing devices"),
            AgentMessage::tool_result("shell", &bulky_list),
            write1,
            AgentMessage::tool_result(
                "file_write",
                r#"{"success":true,"data":{"path":"network_scan.py"}}"#,
            ),
            read1_call,
            AgentMessage::tool_result(
                "file_read",
                serde_json::json!({"success":true,"data":{"path":"network_scan.py","content":"v1 code..."}}).to_string(),
            ),
            AgentMessage::user("turn 2"),
            write2,
            AgentMessage::tool_result(
                "file_write",
                r#"{"success":true,"data":{"path":"network_scan.py"}}"#,
            ),
            read_cached,
        ];

        let mut window = state.memory.clone();
        let folded = apply_turn_observation_masking_with_opts(
            &mut window,
            0,
            None,
            None,
            100_000,
            &mut state,
            MessageTokenOptions::default(),
            None,
            Some(7), // prior turn ends before Turn 2 user message
        );
        assert!(
            folded >= 2,
            "expected bulky shell list and stale read to fold, got {folded}"
        );
        assert!(
            window[2].content.starts_with(MASKED_OBSERVATION_PREFIX),
            "prior-turn >40KB shell output must fold on 100K window: {}",
            window[2].content
        );
        assert!(
            window[6]
                .content
                .contains("stale — file was overwritten by a later edit"),
            "superseded file_read must be masked: {}",
            window[6].content
        );
        let w1_args = &window[3].tool_calls.as_ref().unwrap()[0].arguments;
        assert_eq!(
            w1_args["_compacted_bytes"],
            serde_json::json!(old_code.len())
        );
        assert!(
            w1_args["content"]
                .as_str()
                .unwrap()
                .contains("superseded file_write content")
        );
        let w2_args = &window[8].tool_calls.as_ref().unwrap()[0].arguments;
        assert_eq!(
            w2_args["content"].as_str().unwrap(),
            new_code,
            "latest file_write must remain intact"
        );
        assert!(
            window[10].content.contains("cached slice"),
            "$cached file_read window must not be masked"
        );
        // Persisted state.memory must remain completely untouched.
        assert_eq!(
            state.memory[3].tool_calls.as_ref().unwrap()[0].arguments["content"],
            serde_json::json!(old_code)
        );
    }

    #[test]
    fn context_masking_handles_loop_hint_suffix_and_blocks_plain_text_tool_errors() {
        let mut state = AgentInternalState::new("s-ctx-test".to_string());
        let old_code = "# v1\n".repeat(400);
        let new_code = "# v2\n".repeat(400);
        let blocked_code = "# v3 blocked\n".repeat(400);

        let mut w1 = AgentMessage::assistant("write v1");
        w1.tool_calls = Some(vec![crate::agent::types::ToolCall {
            id: "".into(),
            name: "file_write".into(),
            arguments: serde_json::json!({"path": "scan.py", "content": old_code.clone()}),
            result: None,
            round: Some(1),
        }]);
        let mut r1 = AgentMessage::assistant("read v1");
        r1.tool_calls = Some(vec![crate::agent::types::ToolCall {
            id: "".into(),
            name: "file_read".into(),
            arguments: serde_json::json!({"path": "scan.py"}),
            result: None,
            round: Some(2),
        }]);
        let mut w2 = AgentMessage::assistant("write v2");
        w2.tool_calls = Some(vec![crate::agent::types::ToolCall {
            id: "".into(),
            name: "file_write".into(),
            arguments: serde_json::json!({"path": "scan.py", "content": new_code.clone()}),
            result: None,
            round: Some(3),
        }]);
        let mut w3_blocked = AgentMessage::assistant("write v3 blocked");
        w3_blocked.tool_calls = Some(vec![crate::agent::types::ToolCall {
            id: "".into(),
            name: "file_write".into(),
            arguments: serde_json::json!({"path": "scan.py", "content": blocked_code}),
            result: None,
            round: Some(4),
        }]);

        let shell_fail_with_hint = format!(
            "{{\"exit_code\":1,\"stderr\":\"{}\"}}\n\nLOOP HINT: try another flag",
            "err ".repeat(120)
        );

        let mut msgs = vec![
            AgentMessage::user("turn 1"),
            AgentMessage::assistant("run broken"),
            AgentMessage::tool_result("shell", &shell_fail_with_hint),
            AgentMessage::tool_result("file_read", "Tool execution failed: not found"),
            AgentMessage::user("turn 2"),
            w1,
            AgentMessage::tool_result(
                "file_write",
                r#"{"path":"/abs/data/scan.py","bytes_written":2000}"#,
            ),
            r1,
            AgentMessage::tool_result(
                "file_read",
                r#"{"path":"/abs/data/scan.py","content":"v1..."}"#,
            ),
            w2,
            // Simulated trailing LOOP HINT appended onto file_write JSON:
            AgentMessage::tool_result(
                "file_write",
                r#"{"path":"/abs/data/scan.py","bytes_written":2000}

LOOP HINT: You have rewritten "scan.py" 2 times in a row."#,
            ),
            w3_blocked,
            // Blocked plain-text ToolError must NOT be treated as an effective mutation!
            AgentMessage::tool_result(
                "file_write",
                "Tool execution failed: Blocked consecutive full-file rewrite #3",
            ),
        ];

        let folded = apply_turn_observation_masking_with_opts(
            &mut msgs,
            0,
            None,
            None,
            100_000,
            &mut state,
            MessageTokenOptions::default(),
            None,
            Some(4),
        );
        assert!(folded >= 2);
        assert!(
            msgs[2].content.starts_with(MASKED_OBSERVATION_PREFIX),
            "prior failed shell with trailing LOOP HINT must fold: {}",
            msgs[2].content
        );
        assert!(
            msgs[3].content.starts_with("Tool execution failed:"),
            "failed tiny file_read error must not be masked as overwritten: {}",
            msgs[3].content
        );
        assert!(
            msgs[5].tool_calls.as_ref().unwrap()[0].arguments["content"]
                .as_str()
                .unwrap()
                .contains("superseded file_write content"),
            "w1 must be compacted despite trailing LOOP HINT on w2"
        );
        assert!(
            msgs[8].content.contains("stale — file was overwritten"),
            "r1 must be masked against /abs/data/scan.py"
        );
        assert_eq!(
            msgs[9].tool_calls.as_ref().unwrap()[0].arguments["content"].as_str(),
            Some(new_code.as_str()),
            "real w2 on disk must NOT be compacted by plain-text blocked w3"
        );
    }

    /// Regression for local session `1e2aec26`: five ~10KB Chinese `file_write`
    /// calls on a non-native backend (`llama.cpp` non-RKNN) previously accumulated
    /// ~40K phantom `assistant_tokens`, prematurely firing observation masking and
    /// thrashing the KV cache while real context was under 45% of 64K.
    #[test]
    fn non_native_large_file_write_args_do_not_trigger_phantom_masking() {
        let mut state = AgentInternalState::new("s-phantom-args".to_string());
        let search_body = "朝代历史搜索结果摘要：夏商周秦汉魏晋南北朝隋唐五代宋元明清。".repeat(35);
        let essay_body = "中国朝代历史漫谈——从商周到明清的兴衰演进与制度变迁。".repeat(160);
        assert!(essay_body.len() > 10_000);

        let mut msgs = vec![
            AgentMessage::user("写一篇中国朝代历史文章并整理系统总览"),
            AgentMessage::assistant("检索资料"),
            AgentMessage::tool_result("web_search", &search_body),
            AgentMessage::assistant("补充资料"),
            AgentMessage::tool_result("web_search", &search_body),
        ];
        for i in 0..5 {
            let path = format!("doc_{i}.md");
            let mut fw = AgentMessage::assistant("");
            fw.tool_calls = Some(vec![crate::agent::types::ToolCall {
                id: format!("call_fw_{i}"),
                name: "file_write".to_string(),
                arguments: serde_json::json!({
                    "path": path,
                    "content": essay_body,
                }),
                result: None,
                round: Some(i + 1),
            }]);
            msgs.push(fw);
            msgs.push(AgentMessage::tool_result(
                "file_write",
                format!(r#"{{"success":true,"data":{{"path":"{path}","bytes":10000}}}}"#),
            ));
        }

        let standard_opts = MessageTokenOptions::default();
        let total_standard: usize = msgs
            .iter()
            .map(|m| estimate_message_tokens_for_opts(m, standard_opts))
            .sum();
        assert!(
            total_standard < 15_000,
            "standard non-native estimate must stay well below watermark, got {total_standard}"
        );

        let folded = apply_turn_observation_masking_with_opts(
            &mut msgs,
            0,
            None,
            None,
            50_000,
            &mut state,
            standard_opts,
            None,
            None,
        );
        assert_eq!(
            folded, 0,
            "phantom file_write arg tokens must not trigger observation masking"
        );
    }
}

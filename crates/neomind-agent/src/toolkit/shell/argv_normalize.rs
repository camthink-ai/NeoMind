use super::*;

/// Quote bare comparison operators (`>`, `>=`, `<`, `<=`) immediately following
/// `--operator` (outside quotes) so `neomind rule create ... --operator > --threshold 30`
/// stays on the in-process argv path instead of falling back to `/bin/sh -c` where
/// `> --threshold` redirects stdout into a file named `--threshold`.
pub(super) fn quote_bare_rule_operator_symbols(input: &str) -> std::borrow::Cow<'_, str> {
    if !input.contains("--operator") || !(input.contains('<') || input.contains('>')) {
        return std::borrow::Cow::Borrowed(input);
    }
    let bytes = input.as_bytes();
    let mut out = String::with_capacity(input.len() + 4);
    let mut in_single = false;
    let mut in_double = false;
    let mut i = 0usize;
    while i < bytes.len() {
        let ch = input[i..].chars().next().unwrap();
        let ch_len = ch.len_utf8();
        if !in_single && ch == '\\' {
            out.push(ch);
            i += ch_len;
            if i < bytes.len() {
                let next_ch = input[i..].chars().next().unwrap();
                out.push(next_ch);
                i += next_ch.len_utf8();
            }
            continue;
        }
        if ch == '\'' && !in_double {
            in_single = !in_single;
            out.push(ch);
            i += ch_len;
            continue;
        }
        if ch == '"' && !in_single {
            in_double = !in_double;
            out.push(ch);
            i += ch_len;
            continue;
        }
        if !in_single
            && !in_double
            && input[i..].starts_with("--operator")
            && (i == 0 || bytes[i - 1].is_ascii_whitespace())
        {
            let after_flag = i + "--operator".len();
            if after_flag < bytes.len() && bytes[after_flag] == b'=' {
                let op_start = after_flag + 1;
                for op in [">=", "<=", ">", "<"] {
                    if input[op_start..].starts_with(op) {
                        let op_end = op_start + op.len();
                        if op_end == bytes.len()
                            || bytes[op_end].is_ascii_whitespace()
                            || matches!(bytes[op_end], b';' | b'&' | b'|')
                        {
                            out.push_str("--operator='");
                            out.push_str(op);
                            out.push('\'');
                            i = op_end;
                            break;
                        }
                    }
                }
                if i > after_flag {
                    continue;
                }
            } else if after_flag < bytes.len() && matches!(bytes[after_flag], b' ' | b'\t') {
                let mut ws_end = after_flag;
                while ws_end < bytes.len() && matches!(bytes[ws_end], b' ' | b'\t') {
                    ws_end += 1;
                }
                for op in [">=", "<=", ">", "<"] {
                    if input[ws_end..].starts_with(op) {
                        let op_end = ws_end + op.len();
                        if op_end == bytes.len()
                            || bytes[op_end].is_ascii_whitespace()
                            || matches!(bytes[op_end], b';' | b'&' | b'|')
                        {
                            out.push_str(&input[i..ws_end]);
                            out.push('\'');
                            out.push_str(op);
                            out.push('\'');
                            i = op_end;
                            break;
                        }
                    }
                }
                if i > after_flag {
                    continue;
                }
            }
        }
        out.push(ch);
        i += ch_len;
    }
    std::borrow::Cow::Owned(out)
}

pub(crate) fn tokenize_neomind_command(input: &str) -> std::result::Result<Vec<String>, String> {
    let normalized = quote_bare_rule_operator_symbols(input);
    let input = normalized.as_ref();
    // Shell-construct guard: a pipe / redirection / command-substitution char
    // OUTSIDE quotes means this is a real shell command line, not a pure
    // `neomind` invocation — bail so the caller routes it to the subprocess
    // path. (Previously such chars were silently swallowed as ordinary
    // arguments and clap rejected the result: `neomind x | grep y` died as
    // "unexpected argument '|'".)
    {
        let mut in_single = false;
        let mut in_double = false;
        let mut prev = '\0';
        for c in input.chars() {
            match c {
                '\'' if !in_double => in_single = !in_single,
                '"' if !in_single && prev != '\\' => in_double = !in_double,
                '|' | '`' if !in_single && !in_double => {
                    return Err(
                        "shell construct outside quotes (pipe or backtick — run ONE bare command without `|`, backticks, or shell chains)"
                            .to_string(),
                    )
                }
                '<' if !in_single && !in_double => {
                    return Err(
                        "shell construct outside quotes (do not pass literal angle-bracket placeholders like `<ID>` — substitute the real ID, or quote if literal)"
                            .to_string(),
                    )
                }
                '>' if !in_single && !in_double => {
                    return Err(
                        "shell construct outside quotes (redirection `>` / `2>&1` / `2>/dev/null` is not allowed here — run ONE bare command without redirections)"
                            .to_string(),
                    )
                }
                '$' if !in_single && !in_double && prev != '\\' => {
                    return Err(
                        "shell construct outside quotes (shell variable or substitution `$...` is not allowed here — pass literal values inside shell `params`)"
                            .to_string(),
                    )
                }
                _ => {}
            }
            prev = c;
        }
    }

    let mut tokens: Vec<String> = Vec::new();
    let mut current = String::new();
    let mut in_single = false;
    let mut in_double = false;
    let mut chars = input.chars().peekable();

    while let Some(c) = chars.next() {
        match c {
            '\\' if !in_single => {
                // POSIX line continuation: `\<LF>` or `\<CR><LF>` is discarded
                // rather than pushed as a literal newline token. (LLMs frequently
                // format multi-flag `neomind agent create` commands across lines.)
                if let Some(next) = chars.next() {
                    if next == '\n' {
                        // discard line continuation
                    } else if next == '\r' && matches!(chars.peek(), Some('\n')) {
                        chars.next();
                    } else {
                        current.push(next);
                    }
                }
            }
            '\'' if !in_double => {
                in_single = !in_single;
            }
            '"' if !in_single => {
                in_double = !in_double;
            }
            '=' if !in_single
                && !in_double
                && is_primary_json_cli_flag(&current)
                && matches!(chars.peek(), Some('{' | '[')) =>
            {
                tokens.push(std::mem::take(&mut current));
                tokens.push(take_json_value_blob(&mut chars)?);
            }
            c if c.is_whitespace() && !in_single && !in_double => {
                if !current.is_empty() {
                    tokens.push(std::mem::take(&mut current));
                    // After a primary JSON flag, consume a bare `{…}` / `[…]`
                    // blob with internal quotes preserved as literals.
                    if is_primary_json_cli_flag(tokens.last().map(String::as_str).unwrap_or("")) {
                        while matches!(chars.peek(), Some(ch) if ch.is_whitespace()) {
                            chars.next();
                        }
                        if matches!(chars.peek(), Some('{' | '[')) {
                            tokens.push(take_json_value_blob(&mut chars)?);
                        }
                    }
                }
            }
            _ => current.push(c),
        }
    }

    if in_single || in_double {
        return Err("unbalanced quotes".to_string());
    }
    if !current.is_empty() {
        tokens.push(current);
    }
    Ok(tokens)
}

pub(super) fn is_primary_json_cli_flag(tok: &str) -> bool {
    matches!(
        tok,
        "--params"
            | "--set"
            | "--body"
            | "--components"
            | "--ids"
            | "--config"
            | "--input"
            | "--draft"
            | "--data"
            | "--metrics"
            | "--commands"
            | "--notify"
            | "--output-schema"
            | "--event-filter"
    )
}

/// Consume one JSON object/array token starting at `{` or `[`, preserving
/// internal `"` as string literals (depth-aware; respects JSON escapes).
pub(super) fn take_json_value_blob(
    chars: &mut std::iter::Peekable<std::str::Chars<'_>>,
) -> std::result::Result<String, String> {
    let Some(start) = chars.next() else {
        return Err("expected JSON value".into());
    };
    if start != '{' && start != '[' {
        return Err("expected JSON object or array".into());
    }
    let mut out = String::from(start);
    let mut depth: i32 = 1;
    let mut in_string = false;
    let mut escape = false;
    while let Some(&c) = chars.peek() {
        chars.next();
        out.push(c);
        if in_string {
            if escape {
                escape = false;
            } else if c == '\\' {
                escape = true;
            } else if c == '"' {
                in_string = false;
            }
            continue;
        }
        match c {
            '"' => in_string = true,
            '{' | '[' => depth += 1,
            '}' | ']' => {
                depth -= 1;
                if depth == 0 {
                    return Ok(out);
                }
            }
            _ => {}
        }
    }
    Err("unbalanced JSON value after primary JSON flag".into())
}

/// Returns `true` when `cmd` still parses as a JSON object carrying a `"command"` string key.
pub fn has_residual_nested_command_json(cmd: &str) -> bool {
    let trimmed = cmd.trim();
    if !(trimmed.starts_with('{') && trimmed.ends_with('}')) {
        return false;
    }
    serde_json::from_str::<Value>(trimmed)
        .ok()
        .and_then(|v| v.as_object().cloned())
        .and_then(|o| {
            o.get("command")
                .and_then(|c| c.as_str())
                .map(str::to_string)
        })
        .is_some_and(|s| !s.trim().is_empty())
}

/// Unwrap nested shell-call JSON mistakenly serialized into `args["command"]`
/// (e.g. `command: '{"command":"neomind dashboard add-components <ID>","params":[...]}'`).
///
/// Loops up to `MAX_UNWRAP_DEPTH` so a single call reaches a strict fixpoint
/// (`unwrap(unwrap(x)) == unwrap(x)` for ALL depths `0..∞`): if `command` still carries
/// nested `{"command": ...}` JSON after `MAX_UNWRAP_DEPTH` layers, `args` is restored
/// unchanged so every downstream gate (`agent_ports`, `shell_policy_block`,
/// `ShellTool::execute`) deterministically rejects it via `has_residual_nested_command_json`.
pub fn unwrap_nested_shell_json_args(args: &mut Value) {
    const MAX_UNWRAP_DEPTH: usize = 8;
    let Some(first_cmd) = args.get("command").and_then(|v| v.as_str()) else {
        return;
    };
    if !(first_cmd.trim().starts_with('{') && first_cmd.trim().ends_with('}')) {
        return;
    }
    let snapshot = args.clone();
    let mut unwrapped_any = false;
    for _ in 0..MAX_UNWRAP_DEPTH {
        let Some(raw_cmd) = args.get("command").and_then(|v| v.as_str()) else {
            break;
        };
        let trimmed = raw_cmd.trim();
        if !(trimmed.starts_with('{') && trimmed.ends_with('}')) {
            break;
        }
        let Ok(Value::Object(mut nested)) = serde_json::from_str::<Value>(trimmed) else {
            break;
        };
        let Some(inner_cmd) = nested
            .remove("command")
            .and_then(|v| match v {
                Value::String(s) => Some(s),
                _ => None,
            })
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
        else {
            break;
        };
        let Some(obj) = args.as_object_mut() else {
            break;
        };
        unwrapped_any = true;
        obj.insert("command".to_string(), Value::String(inner_cmd));
        if obj.get("params").is_none_or(Value::is_null)
            && let Some(inner_params) = nested.remove("params").filter(|v| !v.is_null())
        {
            obj.insert("params".to_string(), inner_params);
        }
        if obj.get("timeout").is_none_or(Value::is_null)
            && let Some(inner_timeout) = nested.remove("timeout").filter(|v| !v.is_null())
        {
            obj.insert("timeout".to_string(), inner_timeout);
        }
        if obj.get("working_dir").is_none_or(Value::is_null)
            && let Some(inner_wd) = nested.remove("working_dir").filter(|v| !v.is_null())
        {
            obj.insert("working_dir".to_string(), inner_wd);
        }
    }
    if unwrapped_any
        && args
            .get("command")
            .and_then(|v| v.as_str())
            .is_some_and(has_residual_nested_command_json)
    {
        *args = snapshot;
    }
}

pub(super) const LEAKED_XML_TOOL_TAGS: &[&str] =
    &["</arg_key>", "<arg_value>", "</arg_value>", "</tool_call>"];

pub(super) fn contains_leaked_xml_tool_fragment(s: &str) -> bool {
    LEAKED_XML_TOOL_TAGS.iter().any(|tag| s.contains(tag))
}

pub(super) fn strip_dangling_primary_json_flag(prefix: &str) -> &str {
    let trimmed = prefix.trim_end();
    if let Some((head, tail)) = trimmed.rsplit_once(char::is_whitespace) {
        let bare = tail.strip_suffix('=').unwrap_or(tail);
        if is_primary_json_cli_flag(bare) {
            return head.trim_end();
        }
    }
    trimmed
}

/// Sanitize leaked XML tool-call tag fragments from `shell` tool `command` strings
/// (e.g. `neomind dashboard add-components d1 --params</arg_key><arg_value>{"params":[...]}`).
///
/// Only activates when `command` contains leaked `<arg_key>` / `<arg_value>` / `<tool_call>`
/// closing/opening tags so ordinary shell redirections (`<`, `>`) are never touched.
pub fn sanitize_leaked_xml_tool_fragments(args: &mut Value) {
    let Some(raw_cmd) = args.get("command").and_then(|v| v.as_str()) else {
        return;
    };
    let Some(first_tag_idx) = LEAKED_XML_TOOL_TAGS
        .iter()
        .filter_map(|tag| raw_cmd.find(tag))
        .min()
    else {
        return;
    };

    let raw_prefix = raw_cmd[..first_tag_idx].trim();
    let suffix = &raw_cmd[first_tag_idx..];

    let after_open = suffix
        .find("<arg_value>")
        .map(|i| &suffix[i + "<arg_value>".len()..])
        .unwrap_or(suffix);
    let candidate = after_open
        .find("</arg_value>")
        .or_else(|| after_open.find("</tool_call>"))
        .map(|end| &after_open[..end])
        .unwrap_or(after_open)
        .trim();

    let parsed_json = if candidate.starts_with('{') || candidate.starts_with('[') {
        serde_json::from_str::<Value>(candidate)
            .ok()
            .filter(|v| v.is_object() || v.is_array())
    } else {
        None
    };

    let raw_prefix_owned = raw_prefix.to_string();
    let clean_without_dangling = strip_dangling_primary_json_flag(raw_prefix).to_string();

    let Some(obj) = args.as_object_mut() else {
        return;
    };
    let params_absent = obj.get("params").is_none_or(Value::is_null);
    if let Some(parsed) = parsed_json {
        if !clean_without_dangling.is_empty() {
            obj.insert("command".to_string(), Value::String(clean_without_dangling));
        }
        if params_absent {
            obj.insert("params".to_string(), parsed);
        }
    } else if !raw_prefix_owned.is_empty() {
        let next_cmd = if params_absent {
            raw_prefix_owned
        } else {
            clean_without_dangling
        };
        if !next_cmd.is_empty() {
            obj.insert("command".to_string(), Value::String(next_cmd));
        }
    }
}

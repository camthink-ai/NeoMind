use super::argv_normalize::*;
use super::subprocess::*;
use super::*;

/// Classify a shell command line for the mutating write gate.
///
/// - Platform CLI (`neomind …`): capability from **parsed** command type
///   (only proven query variants are read-only).
/// - Compound / non-CLI / unparseable: [`ToolCapability::mutating_unknown_sensitive`]
///   — absence of a write keyword is **not** proof of read-only.
pub(crate) fn classify_shell_capability(
    cmd: &str,
) -> crate::agent::task_continuity::ToolCapability {
    classify_shell_capability_with_args(cmd, &serde_json::json!({}))
}

/// Classify a shell tool call using both `command` and structured `args`
/// (e.g. `params`). Strips leaked host-meta tokens (`_new_operation`,
/// `--prepared-operation-id`) before clap parsing so a read-only query does
/// not degrade into `mutating_unknown_sensitive`, and reflects structured
/// `params` (e.g. `extension config <id>` + `params` → `Mutating`).
pub(crate) fn classify_shell_capability_with_args(
    cmd: &str,
    args: &Value,
) -> crate::agent::task_continuity::ToolCapability {
    let mut owned_args;
    let mut sanitized_cmd = cmd;
    let mut eff_args = args;
    if contains_leaked_xml_tool_fragment(cmd) {
        owned_args = args.clone();
        if !owned_args.is_object() {
            owned_args = serde_json::json!({});
        }
        if let Some(obj) = owned_args.as_object_mut() {
            obj.insert("command".to_string(), Value::String(cmd.to_string()));
        }
        sanitize_leaked_xml_tool_fragments(&mut owned_args);
        sanitized_cmd = owned_args
            .get("command")
            .and_then(|v| v.as_str())
            .unwrap_or(cmd);
        eff_args = &owned_args;
    }
    classify_shell_capability_with_args_inner(sanitized_cmd, eff_args)
}

fn classify_shell_capability_with_args_inner(
    cmd: &str,
    args: &Value,
) -> crate::agent::task_continuity::ToolCapability {
    use crate::agent::task_continuity::ToolCapability;
    use neomind_cli_ops::dispatch::CliSideEffect;

    let trimmed = cmd.trim();
    if trimmed.is_empty() {
        return ToolCapability::mutating_unknown_sensitive();
    }

    // Compound sequencing: unknown part ⇒ unknown; else any mutate ⇒ mutate.
    if let Some(parts) = split_shell_sequence(trimmed) {
        if parts.len() > 1 {
            use crate::agent::task_continuity::RetryPolicy;
            let mut any_mutating = false;
            for part in &parts {
                let cap = classify_shell_capability_with_args_inner(part, args);
                match cap.retry_policy {
                    RetryPolicy::Never => {
                        return ToolCapability::mutating_unknown_sensitive();
                    }
                    RetryPolicy::OnFailure { .. } => any_mutating = true,
                    RetryPolicy::AlwaysSafe => {}
                }
            }
            return if any_mutating {
                ToolCapability::mutating_write()
            } else {
                ToolCapability::read_query()
            };
        }
    }

    // Peel safe truncation pipelines (`… 2>&1 | head -N`) before CLI parse.
    let base = match split_truncation_pipeline(trimmed) {
        Some((b, _, _)) => b,
        None => {
            // Unsupported pipe/redir → unknown side-effects (not keyword RO).
            return ToolCapability::mutating_unknown_sensitive();
        }
    };

    let base_trim = base.trim();
    if !(base_trim == "neomind" || base_trim.starts_with("neomind ")) {
        return ToolCapability::mutating_unknown_sensitive();
    }

    let argv = match tokenize_neomind_command(base_trim) {
        Ok(a) => a,
        Err(_) => return ToolCapability::mutating_unknown_sensitive(),
    };
    // Strip leaked host-meta tokens (`_new_operation=true`, `--_new_operation`,
    // `--prepared-operation-id`) and leaked edge-LLM `--params` flags before clap
    // classification so a read-only query is never downgraded to `mutating_unknown_sensitive`.
    let mut argv = normalize_leaked_shell_params_flags(strip_host_meta_from_argv(argv));

    // Reflect structured shell `params` onto the command's primary JSON flag
    // for classification (e.g. `extension config <id>` with `params` is a write,
    // while bare `extension config <id>` is read-only).
    if let Some(params_val) = args.get("params").filter(|v| v.is_object() || v.is_array()) {
        if let Some(spec) = neomind_cli_ops::json_arg::primary_json_spec(&argv) {
            let file_flag = format!("{}-file", spec.flag);
            if !argv
                .iter()
                .any(|a| a == spec.flag || a.as_str() == file_flag)
            {
                argv.push(spec.flag.to_string());
                argv.push(params_val.to_string());
            }
        }
    }

    match neomind_cli_ops::dispatch::classify_argv(&argv) {
        Ok(CliSideEffect::ProvenReadOnly) => ToolCapability::read_query(),
        Ok(CliSideEffect::Mutating) => ToolCapability::mutating_write(),
        Err(_) => ToolCapability::mutating_unknown_sensitive(),
    }
}

/// Split a single shell pipeline (no `;`, `&&`, `||`, `\n`, unescaped command/process
/// substitutions, or file-writing redirections) into tokenized words per `|` segment.
/// Allows only `2>/dev/null` and `2>&1` as stderr redirections.
pub(super) fn split_readonly_pipeline_segments(cmd: &str) -> Option<Vec<Vec<String>>> {
    let mut segments: Vec<Vec<String>> = Vec::new();
    let mut words: Vec<String> = Vec::new();
    let mut current = String::new();
    let mut in_single = false;
    let mut in_double = false;
    let bytes = cmd.as_bytes();
    let mut i = 0usize;

    while i < bytes.len() {
        let ch = cmd[i..].chars().next()?;
        let ch_len = ch.len_utf8();

        if !in_single {
            if ch == '`' {
                return None;
            }
            if ch == '$' && matches!(bytes.get(i + 1), Some(&b'(') | Some(&b'\'')) {
                return None;
            }
        }

        if ch == '\\' && !in_single {
            i += 1;
            let next = cmd.get(i..)?.chars().next()?;
            current.push(next);
            i += next.len_utf8();
            continue;
        }
        if ch == '\'' && !in_double {
            in_single = !in_single;
            i += 1;
            continue;
        }
        if ch == '"' && !in_single {
            in_double = !in_double;
            i += 1;
            continue;
        }

        if !in_single && !in_double {
            if current.is_empty() {
                let tail = &cmd[i..];
                if let Some(after) = tail.strip_prefix("2>/dev/null") {
                    if after.is_empty()
                        || after.starts_with(char::is_whitespace)
                        || after.starts_with('|')
                    {
                        i += "2>/dev/null".len();
                        continue;
                    }
                }
                if let Some(after) = tail.strip_prefix("2>&1") {
                    if after.is_empty()
                        || after.starts_with(char::is_whitespace)
                        || after.starts_with('|')
                    {
                        i += "2>&1".len();
                        continue;
                    }
                }
            }
            if ch == '|' {
                if bytes.get(i + 1) == Some(&b'|') {
                    return None;
                }
                if !current.is_empty() {
                    words.push(std::mem::take(&mut current));
                }
                if words.is_empty() {
                    return None;
                }
                segments.push(std::mem::take(&mut words));
                i += 1;
                continue;
            }
            if matches!(
                ch,
                ';' | '&' | '<' | '>' | '(' | ')' | '{' | '}' | '\n' | '\r'
            ) {
                return None;
            }
            if ch.is_whitespace() {
                if !current.is_empty() {
                    words.push(std::mem::take(&mut current));
                }
                i += ch_len;
                continue;
            }
        }

        current.push(ch);
        i += ch_len;
    }

    if in_single || in_double {
        return None;
    }
    if !current.is_empty() {
        words.push(current);
    }
    if words.is_empty() {
        return None;
    }
    segments.push(words);
    Some(segments)
}

/// Split `;` / `&&` only outside single/double quotes and backslash escapes.
pub(super) fn split_readonly_shell_sequence(cmd: &str) -> Vec<&str> {
    let mut parts = Vec::new();
    let bytes = cmd.as_bytes();
    let mut start = 0usize;
    let mut i = 0usize;
    let mut in_single = false;
    let mut in_double = false;
    while i < bytes.len() {
        let ch = cmd[i..].chars().next().unwrap();
        let ch_len = ch.len_utf8();
        if in_single {
            if ch == '\'' {
                in_single = false;
            }
            i += ch_len;
            continue;
        }
        if ch == '\\' {
            i += 1;
            if let Some(next) = cmd.get(i..).and_then(|s| s.chars().next()) {
                i += next.len_utf8();
            }
            continue;
        }
        if in_double {
            if ch == '"' {
                in_double = false;
            }
            i += ch_len;
            continue;
        }
        if ch == '$' && bytes.get(i + 1) == Some(&b'\'') {
            return Vec::new();
        }
        if ch == '\'' {
            in_single = true;
            i += 1;
            continue;
        }
        if ch == '"' {
            in_double = true;
            i += 1;
            continue;
        }
        if ch == ';' {
            let seg = cmd[start..i].trim();
            if !seg.is_empty() {
                parts.push(seg);
            }
            i += 1;
            start = i;
            continue;
        }
        if ch == '&' && bytes.get(i + 1) == Some(&b'&') {
            let seg = cmd[start..i].trim();
            if !seg.is_empty() {
                parts.push(seg);
            }
            i += 2;
            start = i;
            continue;
        }
        i += ch_len;
    }
    let tail = cmd[start..].trim();
    if !tail.is_empty() {
        parts.push(tail);
    }
    parts
}

pub(super) fn is_allowed_readonly_exec_path(first: &str) -> bool {
    if !first.contains('/') {
        return true;
    }
    if first.split('/').any(|seg| seg == "..") {
        return false;
    }
    for prefix in [
        "/bin/",
        "/usr/bin/",
        "/usr/local/bin/",
        "/opt/homebrew/bin/",
    ] {
        if let Some(rest) = first.strip_prefix(prefix) {
            return !rest.is_empty() && !rest.contains('/');
        }
    }
    false
}

pub(super) fn is_readonly_sort_args(args: &[String]) -> bool {
    !args.iter().any(|w| {
        if w == "-o" || w.starts_with("--o") || w.starts_with("--co") {
            return true;
        }
        if w.starts_with('-') && !w.starts_with("--") {
            return w[1..].contains('o');
        }
        false
    })
}

pub(super) fn is_readonly_uniq_args(args: &[String]) -> bool {
    let mut positional = 0usize;
    let mut skip_next = false;
    let mut after_double_dash = false;
    for w in args {
        if skip_next {
            skip_next = false;
            continue;
        }
        if positional == 0 && !after_double_dash && w == "--" {
            after_double_dash = true;
            continue;
        }
        if positional == 0 && !after_double_dash && w.starts_with('-') && w != "-" {
            if matches!(w.as_str(), "-f" | "-s" | "-w") {
                skip_next = true;
            }
            continue;
        }
        positional += 1;
        if positional > 1 {
            return false;
        }
    }
    true
}

pub(super) fn is_readonly_date_args(args: &[String]) -> bool {
    let mut saw_j = false;
    let mut saw_f = false;
    let mut skip_next = false;
    let mut after_double_dash = false;
    for w in args {
        if skip_next {
            skip_next = false;
            continue;
        }
        if !after_double_dash && w == "--" {
            after_double_dash = true;
            continue;
        }
        if !after_double_dash && w.starts_with('-') {
            if w.starts_with("--s") || w.starts_with("--file") {
                return false;
            }
            if w.starts_with("--") {
                if matches!(w.as_str(), "--date" | "--reference") {
                    skip_next = true;
                }
                continue;
            }
            let flags = &w[1..];
            if flags.contains('s') {
                return false;
            }
            if flags.contains('j') {
                saw_j = true;
            }
            if flags.contains('f') {
                saw_f = true;
            }
            if matches!(w.as_str(), "-d" | "-f" | "-r")
                || flags.ends_with('d')
                || flags.ends_with('f')
                || flags.ends_with('r')
            {
                skip_next = true;
            }
            continue;
        }
        if !w.starts_with('+') {
            return false;
        }
    }
    !saw_f || saw_j
}

pub(super) fn is_readonly_unzip_args(args: &[String]) -> bool {
    let mut has_list = false;
    let mut saw_mode_cutoff = false;
    let mut skip_next = false;
    for w in args {
        if skip_next {
            skip_next = false;
            continue;
        }
        if w == "-o" || w == "-d" || w.starts_with("-d") || w == "-P" || w.starts_with("-P") {
            return false;
        }
        if !saw_mode_cutoff && matches!(w.as_str(), "-I" | "-O") {
            skip_next = true;
            continue;
        }
        if w == "-x" {
            saw_mode_cutoff = true;
            continue;
        }
        if !saw_mode_cutoff && !w.starts_with('-') {
            saw_mode_cutoff = true;
            continue;
        }
        if !saw_mode_cutoff && matches!(w.as_str(), "-l" | "-Z") {
            has_list = true;
        }
    }
    has_list
}

/// Conservative allowlist identifying strictly read-only host shell commands
/// and pipelines so a slow read-only inspection (e.g. `find ... | wc -l`)
/// never escalates to `OperationStatus::Unknown` / `InquireUnknown` on timeout.
pub(crate) fn is_proven_readonly_host_shell(cmd: &str) -> bool {
    let trimmed = cmd.trim();
    if trimmed.is_empty() {
        return false;
    }
    let parts = split_readonly_shell_sequence(trimmed);
    if parts.len() > 1 {
        return parts.iter().all(|p| is_proven_readonly_host_shell(p));
    }
    let Some(segments) = split_readonly_pipeline_segments(trimmed) else {
        return false;
    };
    segments.iter().all(|words| {
        let Some(first) = words.first() else {
            return false;
        };
        if !is_allowed_readonly_exec_path(first) {
            return false;
        }
        let bin = first.rsplit('/').next().unwrap_or(first.as_str());
        let args = &words[1..];
        match bin {
            "ls" | "pwd" | "whoami" | "id" | "uname" | "uptime" | "df" | "du" | "free" | "stat"
            | "file" | "wc" | "cat" | "head" | "tail" | "grep" | "egrep" | "fgrep" | "cut"
            | "tr" | "basename" | "dirname" | "realpath" | "readlink" | "which" | "ps"
            | "printenv" => true,
            "rg" => !args.iter().any(|w| {
                w == "--pre"
                    || w.starts_with("--pre=")
                    || w == "--pre-glob"
                    || w.starts_with("--pre-glob=")
            }),
            "uniq" => is_readonly_uniq_args(args),
            "date" => is_readonly_date_args(args),
            "sort" => is_readonly_sort_args(args),
            "find" => !args.iter().any(|w| {
                matches!(
                    w.as_str(),
                    "-delete"
                        | "-exec"
                        | "-execdir"
                        | "-ok"
                        | "-okdir"
                        | "-fls"
                        | "-fprint"
                        | "-fprint0"
                        | "-fprintf"
                )
            }),
            "unzip" => is_readonly_unzip_args(args),
            "neomind" => {
                let argv =
                    normalize_leaked_shell_params_flags(strip_host_meta_from_argv(words.clone()));
                matches!(
                    neomind_cli_ops::dispatch::classify_argv(&argv),
                    Ok(neomind_cli_ops::dispatch::CliSideEffect::ProvenReadOnly)
                )
            }
            _ => false,
        }
    })
}

pub(crate) fn is_proven_readonly_host_shell_args(args: &Value) -> bool {
    if args
        .get("params")
        .is_some_and(|v| v.is_object() || v.is_array())
    {
        return false;
    }
    args.get("command")
        .and_then(|v| v.as_str())
        .is_some_and(is_proven_readonly_host_shell)
}

/// Split `&&` / `;` sequences (first separator wins), ignoring empties.
pub(super) fn split_shell_sequence(trimmed: &str) -> Option<Vec<String>> {
    let has_sep = trimmed.contains("&&") || trimmed.contains(';');
    if !has_sep {
        return None;
    }
    let sep = if let Some(amp) = trimmed.find("&&") {
        if let Some(semi) = trimmed.find(';') {
            if semi < amp {
                ";"
            } else {
                "&&"
            }
        } else {
            "&&"
        }
    } else {
        ";"
    };
    let parts: Vec<String> = trimmed
        .split(sep)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .collect();
    if parts.len() > 1 {
        Some(parts)
    } else {
        None
    }
}

/// Policy pin: after a successful argv tokenize, `NotInProcess` must spawn
/// that argv — never `/bin/sh -c` of the raw line (quoted `$()` expands).
pub(crate) fn not_in_process_uses_parsed_argv() -> bool {
    true
}

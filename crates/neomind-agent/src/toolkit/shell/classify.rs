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
/// Public read-only classification helper for cross-crate autonomous agent
/// policy hooks (`neomind-api::agent_ports`): returns `true` only when the
/// shell command is proven read-only (e.g. read-only `neomind` CLI queries).
pub fn is_shell_command_read_only(cmd: &str, args: &Value) -> bool {
    classify_shell_capability_with_args_inner(cmd, args).read_only
}

pub(crate) fn classify_shell_capability_with_args(
    cmd: &str,
    args: &Value,
) -> crate::agent::task_continuity::ToolCapability {
    classify_shell_capability_with_args_inner(cmd, args)
}

fn classify_shell_capability_with_args_inner(
    cmd: &str,
    args: &Value,
) -> crate::agent::task_continuity::ToolCapability {
    use crate::agent::task_continuity::ToolCapability;
    use neomind_cli_ops::dispatch::CliSideEffect;

    // Background task inspections (`wait`, `status`) and scratch-process stops
    // (`task_action="stop"`) only act on a session-owned child process in the
    // task manager. They intentionally bypass platform write-confirmation and
    // outcome-unknown gates because they never mutate NeoMind platform state.
    if args
        .get("task_id")
        .and_then(|v| v.as_str())
        .is_some_and(|s| !s.trim().is_empty())
    {
        return ToolCapability::read_query();
    }

    if super::is_literal_task_param_misuse(cmd) {
        return ToolCapability::read_query();
    }

    if args
        .get(crate::agent::task_continuity::HOST_ATTACH_ERROR_ARG)
        .is_some()
    {
        return ToolCapability::mutating_unknown_sensitive();
    }

    let trimmed = cmd.trim();
    if trimmed.is_empty() {
        return ToolCapability::mutating_unknown_sensitive();
    }

    // Compound sequencing: unknown part ⇒ unknown; else any mutate ⇒ mutate.
    if let Some(parts) = split_shell_sequence(trimmed)
        && parts.len() > 1
    {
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

    let has_structured_params = args
        .get("params")
        .is_some_and(|v| v.is_object() || v.is_array());

    // Peel safe truncation pipelines (`… 2>&1 | head -N`) before CLI parse.
    let base = match split_truncation_pipeline(trimmed) {
        Some((b, _, _)) => b,
        None => {
            if !has_structured_params && is_proven_readonly_host_shell(trimmed) {
                return ToolCapability::read_query();
            }
            // Unsupported pipe/redir → unknown side-effects (not keyword RO).
            return ToolCapability::mutating_unknown_sensitive();
        }
    };

    let base_trim = base.trim();
    if !(base_trim == "neomind" || base_trim.starts_with("neomind ")) {
        if !has_structured_params && is_proven_readonly_host_shell(base_trim) {
            return ToolCapability::read_query();
        }
        if !has_structured_params && is_local_script_invocation_command(base_trim) {
            return ToolCapability::mutating_write();
        }
        return ToolCapability::mutating_unknown_sensitive();
    }

    let argv = match tokenize_neomind_command(base_trim) {
        Ok(a) => a,
        Err(_) => return ToolCapability::mutating_unknown_sensitive(),
    };
    // Strip leaked host-meta tokens (`_new_operation=true`, `--_new_operation`,
    // `--prepared-operation-id`) before clap classification so a read-only query is
    // never downgraded to `mutating_unknown_sensitive`.
    let mut argv = strip_host_meta_from_argv(argv);

    // Any `neomind ... --help` / `-h` / `neomind help ...` invocation only prints
    // CLI help text and never mutates platform state (even on write verbs like
    // `neomind device write-metric --help 2>/dev/null | head -80`).
    let is_help_invocation = argv.get(1).map(String::as_str) == Some("help")
        || argv
            .iter()
            .take_while(|tok| tok.as_str() != "--")
            .any(|tok| matches!(tok.as_str(), "--help" | "-h"));
    if is_help_invocation {
        return ToolCapability::read_query();
    }

    // Reflect structured shell `params` onto the command's primary JSON flag
    // for classification (e.g. `extension config <id>` with `params` is a write,
    // while bare `extension config <id>` is read-only).
    if let Some(params_val) = args.get("params").filter(|v| v.is_object() || v.is_array())
        && let Some(spec) = neomind_cli_ops::json_arg::primary_json_spec(&argv)
    {
        let file_flag = format!("{}-file", spec.flag);
        if !argv
            .iter()
            .any(|a| a == spec.flag || a.as_str() == file_flag)
        {
            argv.push(spec.flag.to_string());
            argv.push(params_val.to_string());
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
                if let Some(after) = tail.strip_prefix("2>/dev/null")
                    && (after.is_empty()
                        || after.starts_with(char::is_whitespace)
                        || after.starts_with('|'))
                {
                    i += "2>/dev/null".len();
                    continue;
                }
                if let Some(after) = tail.strip_prefix("2>&1")
                    && (after.is_empty()
                        || after.starts_with(char::is_whitespace)
                        || after.starts_with('|'))
                {
                    i += "2>&1".len();
                    continue;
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

fn is_readonly_sed_args(args: &[String]) -> bool {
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
            if w == "-i" || w.starts_with("-i") || w == "--in-place" || w.starts_with("--in-place=")
            {
                return false;
            }
            if !w.starts_with("--") && w[1..].contains('i') {
                return false;
            }
            if matches!(w.as_str(), "-e" | "-f" | "--expression" | "--file") {
                skip_next = true;
            }
        }
    }
    true
}

fn is_readonly_ip_args(args: &[String]) -> bool {
    let mut idx = 0;
    while idx < args.len() {
        let w = &args[idx];
        if w.starts_with('-') {
            if matches!(w.as_str(), "-n" | "-netns" | "-f" | "-family" | "-rc") {
                idx += 2;
            } else {
                idx += 1;
            }
            continue;
        }
        break;
    }
    let Some(obj) = args.get(idx).map(String::as_str) else {
        return false;
    };
    let is_ro_obj = matches!(
        obj,
        "a" | "addr"
            | "address"
            | "r"
            | "route"
            | "n"
            | "neigh"
            | "neighbor"
            | "neighbour"
            | "link"
            | "maddr"
            | "rule"
    );
    if !is_ro_obj {
        return false;
    }
    let rest = &args[idx + 1..];
    !rest.iter().any(|w| {
        matches!(
            w.as_str(),
            "add"
                | "del"
                | "delete"
                | "set"
                | "change"
                | "replace"
                | "flush"
                | "append"
                | "prepend"
        )
    })
}

fn timeout_inner_slice(args: &[String]) -> Option<&[String]> {
    let mut idx = 0;
    while idx < args.len() {
        let w = &args[idx];
        if w == "--" {
            idx += 1;
            break;
        }
        if w.starts_with('-') {
            if matches!(w.as_str(), "-s" | "--signal" | "-k" | "--kill-after") {
                idx += 2;
            } else {
                idx += 1;
            }
            continue;
        }
        // First positional arg is duration (e.g. `10` or `5s`).
        idx += 1;
        break;
    }
    args.get(idx..).filter(|s| !s.is_empty())
}

fn stdbuf_inner_slice(args: &[String]) -> Option<&[String]> {
    let mut idx = 0;
    while idx < args.len() {
        let w = &args[idx];
        if w == "--" {
            idx += 1;
            break;
        }
        if w.starts_with('-') {
            if matches!(
                w.as_str(),
                "-i" | "-o" | "-e" | "--input" | "--output" | "--error"
            ) {
                idx += 2;
            } else {
                idx += 1;
            }
            continue;
        }
        break;
    }
    args.get(idx..).filter(|s| !s.is_empty())
}

fn is_readonly_host_words(words: &[String]) -> bool {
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
        | "file" | "wc" | "cat" | "head" | "tail" | "grep" | "egrep" | "fgrep" | "cut" | "tr"
        | "basename" | "dirname" | "realpath" | "readlink" | "which" | "ps" | "printenv" | "ss"
        | "netstat" | "ping" | "ping6" | "traceroute" | "tracepath" | "nslookup" | "dig"
        | "host" | "lscpu" | "lsblk" | "lsusb" | "lspci" | "vmstat" | "iostat" | "mpstat"
        | "echo" | "printf" | "true" | "false" | "test" | "[" | "jq" | "bc" | "rev" | "seq"
        | "vm_stat" | "sw_vers" | "system_profiler" | "lsof" | "getent" => true,
        "journalctl" => !args.iter().any(|w| {
            matches!(
                w.as_str(),
                "--rotate"
                    | "--flush"
                    | "--relinquish-var"
                    | "--sync"
                    | "--setup-keys"
                    | "--update-catalog"
            ) || w.starts_with("--vacuum")
        }),
        "git" => match args.first().map(String::as_str) {
            Some("status" | "log" | "diff" | "show" | "rev-parse") => !args[1..].iter().any(|w| {
                matches!(w.as_str(), "--output" | "--ext-diff") || w.starts_with("--output=")
            }),
            Some("branch") => args[1..].iter().all(|w| {
                matches!(
                    w.as_str(),
                    "-a" | "--all"
                        | "-r"
                        | "--remotes"
                        | "-v"
                        | "-vv"
                        | "--list"
                        | "--show-current"
                        | "--no-color"
                )
            }),
            _ => false,
        },
        "systemctl" => args
            .first()
            .is_some_and(|sub| matches!(sub.as_str(), "status" | "is-active" | "list-units")),
        "python" | "python3" => args.len() == 1 && matches!(args[0].as_str(), "--version" | "-V"),
        "hostname" => args.iter().all(|w| {
            matches!(
                w.as_str(),
                "-f" | "-s"
                    | "-d"
                    | "-i"
                    | "-I"
                    | "-A"
                    | "-a"
                    | "-y"
                    | "-V"
                    | "-h"
                    | "--fqdn"
                    | "--long"
                    | "--short"
                    | "--domain"
                    | "--ip-address"
                    | "--all-ip-addresses"
                    | "--all-fqdns"
                    | "--nis"
                    | "--yp"
                    | "--version"
                    | "--help"
            )
        }),
        "arp" => !args.iter().any(|w| {
            let s = w.as_str();
            s.starts_with("--delete")
                || s.starts_with("--set")
                || s.starts_with("--file")
                || (s.starts_with('-')
                    && !s.starts_with("--")
                    && s[1..].chars().any(|c| matches!(c, 'd' | 's' | 'S' | 'f')))
        }),
        "env" => {
            let mut idx = 0usize;
            while idx < args.len() {
                let w = args[idx].as_str();
                if w == "--" {
                    idx += 1;
                    break;
                }
                if matches!(w, "-" | "--ignore-environment" | "--null" | "--debug")
                    || w.starts_with("--unset=")
                    || w.starts_with("--chdir=")
                {
                    idx += 1;
                    continue;
                }
                if matches!(w, "--unset" | "--chdir") {
                    idx += 2;
                    continue;
                }
                if w.starts_with('-') && !w.starts_with("--") {
                    let rest_chars = &w[1..];
                    let mut takes_next = false;
                    for (pos, ch) in rest_chars.char_indices() {
                        match ch {
                            'i' | '0' | 'v' => {}
                            'u' | 'C' => {
                                takes_next = pos + ch.len_utf8() == rest_chars.len();
                                break;
                            }
                            _ => return false,
                        }
                    }
                    idx += if takes_next { 2 } else { 1 };
                    continue;
                }
                if w.starts_with("--") {
                    return false;
                }
                if w.contains('=') {
                    idx += 1;
                    continue;
                }
                break;
            }
            match args.get(idx..) {
                None | Some([]) => true,
                Some(inner) => is_readonly_host_words(inner),
            }
        }
        "rg" => !args.iter().any(|w| {
            w == "--pre"
                || w.starts_with("--pre=")
                || w == "--pre-glob"
                || w.starts_with("--pre-glob=")
        }),
        "uniq" => is_readonly_uniq_args(args),
        "date" => is_readonly_date_args(args),
        "sort" => is_readonly_sort_args(args),
        "sed" => is_readonly_sed_args(args),
        "ip" => is_readonly_ip_args(args),
        "timeout" => timeout_inner_slice(args).is_some_and(is_readonly_host_words),
        "stdbuf" => stdbuf_inner_slice(args).is_some_and(is_readonly_host_words),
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
            let argv = strip_host_meta_from_argv(words.to_vec());
            matches!(
                neomind_cli_ops::dispatch::classify_argv(&argv),
                Ok(neomind_cli_ops::dispatch::CliSideEffect::ProvenReadOnly)
            )
        }
        _ => false,
    }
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
    segments.iter().all(|words| is_readonly_host_words(words))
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

/// True when `args` invokes a local script interpreter (e.g. `python3 scan.py`,
/// `timeout 60 python3 ...`, `bash helper.sh`) without `neomind` platform CLI
/// calls or destructive shell commands/flags.
///
/// Local script invocations are killed cleanly with `SIGKILL` on timeout and
/// have no remote `neomind operation get` state, so timing out should finalize
/// as `Failed` (recoverable) rather than locking the turn on `Unknown`.
pub(crate) fn is_local_script_invocation_args(args: &Value) -> bool {
    if args
        .get("params")
        .is_some_and(|v| v.is_object() || v.is_array())
    {
        return false;
    }
    let Some(cmd) = args.get("command").and_then(|v| v.as_str()) else {
        return false;
    };
    is_local_script_invocation_command(cmd)
}

pub(crate) fn is_local_script_invocation_command(cmd: &str) -> bool {
    let cmd = cmd.trim();
    if cmd.is_empty() {
        return false;
    }

    let has_forbidden_word = cmd
        .split(|c: char| c.is_whitespace() || matches!(c, ';' | '&' | '|' | '(' | ')' | '`'))
        .filter(|t| !t.is_empty())
        .any(|tok| {
            let unquoted = tok.trim_matches(|c| c == '"' || c == '\'');
            let base = unquoted.rsplit('/').next().unwrap_or(unquoted);
            matches!(
                base,
                "neomind"
                    | "-delete"
                    | "rm"
                    | "rmdir"
                    | "mv"
                    | "dd"
                    | "mkfs"
                    | "chmod"
                    | "chown"
                    | "kill"
                    | "pkill"
                    | "killall"
                    | "reboot"
                    | "shutdown"
            )
        });
    if has_forbidden_word {
        return false;
    }

    let words: Vec<&str> = cmd.split_whitespace().collect();
    let mut i = 0;
    while i < words.len() {
        let tok = words[i].trim_matches(|c| c == '"' || c == '\'');
        if tok.is_empty() {
            i += 1;
            continue;
        }
        let base = tok.rsplit('/').next().unwrap_or(tok);
        if base == "env" || (tok.contains('=') && !tok.starts_with('-')) {
            i += 1;
            continue;
        }
        if matches!(base, "timeout" | "gtimeout") {
            i += 1;
            while i < words.len() && words[i].starts_with('-') {
                let flag = words[i];
                i += 1;
                if matches!(flag, "-s" | "-k" | "--signal" | "--kill-after") && i < words.len() {
                    i += 1;
                }
            }
            // Skip duration operand (e.g. `60` or `30s`)
            if i < words.len() {
                i += 1;
            }
            continue;
        }
        let is_interp = matches!(
            base,
            "python" | "python3" | "node" | "sh" | "bash" | "zsh" | "ruby" | "perl"
        );
        return is_interp && i + 1 < words.len();
    }
    false
}

/// Split `&&` / `;` sequences outside single/double quotes (first separator wins), ignoring empties.
pub(super) fn split_shell_sequence(trimmed: &str) -> Option<Vec<String>> {
    let (_, parts) = super::subprocess::split_shell_chain_outside_quotes(trimmed)?;
    let out: Vec<String> = parts.into_iter().map(str::to_string).collect();
    (out.len() > 1).then_some(out)
}

/// Policy pin: after a successful argv tokenize, `NotInProcess` must spawn
/// that argv — never `/bin/sh -c` of the raw line (quoted `$()` expands).
pub(crate) fn not_in_process_uses_parsed_argv() -> bool {
    true
}

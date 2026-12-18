//! Structural CLI command parser, shell tokenizer/splitter, and effect classifier.

use std::collections::HashMap;
use std::sync::OnceLock;

use clap::CommandFactory;
use neomind_cli_ops::dispatch::commands::Args;

/// Side-effect classification of an action node.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActionEffect {
    Read,
    Write,
    DestructiveBulk,
}

/// Minimal action metadata returned by [`lookup_action_node`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ActionNode {
    pub effect: ActionEffect,
}

/// Structurally classify a canonicalized CLI command into `Read` vs `Write` vs `DestructiveBulk`.
pub fn lookup_action_node(
    domain: &str,
    subcmd: &str,
    subcmd_l2: Option<&str>,
) -> Option<ActionNode> {
    let (dom, sub, l2) = canonicalize_cli_triple(domain, subcmd, subcmd_l2);
    let effect = match (dom, sub, l2) {
        ("device", "list" | "get" | "latest" | "history" | "webhook-url", None)
        | ("device", "types", Some("list" | "get"))
        | ("device", "drafts", Some("list" | "get" | "analyze" | "suggest-types"))
        | ("connector", "list" | "get" | "test" | "subscriptions", None)
        | (
            "transform",
            "list" | "get" | "executions" | "metrics" | "test-code" | "data-sources",
            None,
        )
        | ("rule", "list" | "get" | "test" | "history" | "explain", None)
        | (
            "agent",
            "list" | "get" | "plan-preview" | "test" | "memory" | "executions" | "latest-execution"
            | "conversation",
            None,
        )
        | (
            "message",
            "list"
            | "get"
            | "channel-list"
            | "channel-get"
            | "channel-types"
            | "channel-type-schema"
            | "channel-test",
            None,
        )
        | ("dashboard", "list" | "get" | "snapshot", None)
        | ("widget", "list" | "get" | "validate" | "market-list", None)
        | (
            "extension",
            "validate" | "list" | "get" | "status" | "logs" | "market-list" | "commands",
            None,
        )
        | ("push", "list" | "get" | "test" | "logs" | "stats", None)
        | ("llm", "list" | "get" | "models" | "test", None)
        | ("system", "info" | "health" | "stats", None)
        | ("data", "list" | "query", None)
        | ("settings", "list" | "timezone" | "timezones" | "retention", None)
        | ("operation", "list" | "get", None)
        | ("config", "export" | "validate", None)
        | ("api-key", "list", None)
        | ("user", "list", None) => ActionEffect::Read,
        (
            "device" | "rule" | "agent" | "dashboard" | "transform" | "connector" | "push"
            | "message" | "llm" | "api-key",
            "delete",
            None,
        )
        | ("device", "types", Some("delete"))
        | ("message", "channel-delete", None)
        | ("widget" | "extension", "uninstall", None)
        | ("settings", "cleanup", None)
        | ("system", "reset", None) => ActionEffect::DestructiveBulk,
        _ => ActionEffect::Write,
    };
    Some(ActionNode { effect })
}

/// Parsed `neomind <domain> <subcmd> [subcmd_l2] [rest...]` command invocation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedNeomindAction {
    pub domain: String,
    pub subcmd: String,
    pub subcmd_l2: Option<String>,
    pub rest: Vec<String>,
}

impl ParsedNeomindAction {
    /// Canonical semantic node ID (`<domain>:<subcmd>` or `<domain>:<subcmd>:<l2>`).
    pub fn canonical_id(&self) -> String {
        match &self.subcmd_l2 {
            Some(l2) => format!("{}:{}:{}", self.domain, self.subcmd, l2),
            None => format!("{}:{}", self.domain, self.subcmd),
        }
    }
}

struct CliAliasTables {
    domains: HashMap<String, String>,
    subcmds: HashMap<(String, String), String>,
    l2s: HashMap<(String, String, String), String>,
}

fn cli_alias_tables() -> &'static CliAliasTables {
    static TABLES: OnceLock<CliAliasTables> = OnceLock::new();
    TABLES.get_or_init(|| {
        let root = Args::command();
        let mut domains = HashMap::new();
        let mut subcmds = HashMap::new();
        let mut l2s = HashMap::new();

        for dom in root.get_subcommands() {
            let d_canon = dom.get_name().to_string();
            if d_canon == "help" {
                continue;
            }
            domains.insert(d_canon.clone(), d_canon.clone());
            for da in dom.get_all_aliases() {
                domains.insert(da.to_string(), d_canon.clone());
            }

            for sub in dom.get_subcommands() {
                let s_canon = sub.get_name().to_string();
                if s_canon == "help" {
                    continue;
                }
                subcmds.insert((d_canon.clone(), s_canon.clone()), s_canon.clone());
                for sa in sub.get_all_aliases() {
                    subcmds.insert((d_canon.clone(), sa.to_string()), s_canon.clone());
                }

                for gc in sub.get_subcommands() {
                    let g_canon = gc.get_name().to_string();
                    if g_canon == "help" {
                        continue;
                    }
                    l2s.insert(
                        (d_canon.clone(), s_canon.clone(), g_canon.clone()),
                        g_canon.clone(),
                    );
                    for ga in gc.get_all_aliases() {
                        l2s.insert(
                            (d_canon.clone(), s_canon.clone(), ga.to_string()),
                            g_canon.clone(),
                        );
                    }
                }
            }
        }

        CliAliasTables {
            domains,
            subcmds,
            l2s,
        }
    })
}

fn canonicalize_cli_triple<'a>(
    domain: &'a str,
    subcmd: &'a str,
    subcmd_l2: Option<&'a str>,
) -> (&'a str, &'a str, Option<&'a str>) {
    let tables = cli_alias_tables();
    let dom_low = domain.to_ascii_lowercase();
    let sub_low = subcmd.to_ascii_lowercase();
    let canon_dom = tables
        .domains
        .get(&dom_low)
        .map(String::as_str)
        .unwrap_or(domain);
    let canon_dom_low = canon_dom.to_ascii_lowercase();
    let canon_sub = tables
        .subcmds
        .get(&(canon_dom_low.clone(), sub_low.clone()))
        .map(String::as_str)
        .unwrap_or_else(|| {
            if canon_dom_low == "device" && sub_low == "command" {
                "control"
            } else {
                subcmd
            }
        });
    let canon_sub_low = canon_sub.to_ascii_lowercase();
    let canon_l2 = subcmd_l2.map(|l2| {
        tables
            .l2s
            .get(&(canon_dom_low, canon_sub_low, l2.to_ascii_lowercase()))
            .map(String::as_str)
            .unwrap_or(l2)
    });
    (canon_dom, canon_sub, canon_l2)
}

/// Split shell command text into stripped non-heredoc text plus extracted `(header_line, body)` pairs.
///
/// Prevents heredoc prose (e.g. `cat <<'EOF'\nreboot\nEOF`) from turning into bogus command segments
/// while preserving heredoc bodies piped/redirected into stdin shells (`sh <<EOF ... EOF`).
pub(crate) fn strip_heredoc_bodies(cmd: &str) -> (String, Vec<(String, String)>) {
    let mut stripped_lines = Vec::new();
    let mut heredocs: Vec<(String, String)> = Vec::new();
    let mut active: Option<(String, bool, String, String)> = None;

    for line in cmd.split('\n') {
        let raw_line = line.strip_suffix('\r').unwrap_or(line);
        if let Some((delim, strip_tabs, header, mut body)) = active.take() {
            let candidate = if strip_tabs {
                raw_line.trim_start_matches('\t')
            } else {
                raw_line
            };
            if candidate == delim {
                heredocs.push((header, body));
            } else {
                if !body.is_empty() {
                    body.push('\n');
                }
                body.push_str(raw_line);
                active = Some((delim, strip_tabs, header, body));
            }
            continue;
        }

        stripped_lines.push(raw_line.to_string());
        if let Some((delim, strip_tabs)) = parse_heredoc_opener(raw_line) {
            active = Some((delim, strip_tabs, raw_line.to_string(), String::new()));
        }
    }

    if let Some((_, _, header, body)) = active {
        heredocs.push((header, body));
    }

    (stripped_lines.join("\n"), heredocs)
}

fn parse_heredoc_opener(line: &str) -> Option<(String, bool)> {
    let bytes = line.as_bytes();
    let mut in_single = false;
    let mut in_double = false;
    let mut arith_depth = 0usize;
    let mut arith_inner_parens = 0usize;
    let mut i = 0usize;
    while i < bytes.len() {
        let b = bytes[i];
        if b == b'\\' && !in_single {
            if let Some(after) = line.get(i + 1..) {
                let ch_len = after.chars().next().map(char::len_utf8).unwrap_or(0);
                i = i.saturating_add(1 + ch_len);
            } else {
                i = bytes.len();
            }
            continue;
        }
        if b == b'\'' && !in_double {
            in_single = !in_single;
            i += 1;
            continue;
        }
        if b == b'"' && !in_single {
            in_double = !in_double;
            i += 1;
            continue;
        }
        if !in_single
            && !in_double
            && arith_depth == 0
            && b == b'#'
            && (i == 0
                || bytes[i - 1].is_ascii_whitespace()
                || matches!(bytes[i - 1], b';' | b'|' | b'&' | b'(' | b')'))
        {
            break;
        }
        if !in_single && !in_double {
            if b == b'(' && bytes.get(i + 1) == Some(&b'(') {
                arith_depth += 1;
                i += 2;
                continue;
            }
            if arith_depth > 0 {
                if b == b'(' {
                    arith_inner_parens += 1;
                    i += 1;
                    continue;
                }
                if b == b')' {
                    if arith_inner_parens > 0 {
                        arith_inner_parens -= 1;
                        i += 1;
                        continue;
                    }
                    if bytes.get(i + 1) == Some(&b')') {
                        arith_depth -= 1;
                        i += 2;
                        continue;
                    }
                }
                i += 1;
                continue;
            }
        }
        if !in_single && !in_double && b == b'<' && bytes.get(i + 1) == Some(&b'<') {
            // Skip `<<<` here-string.
            if bytes.get(i + 2) == Some(&b'<') {
                i += 3;
                continue;
            }
            i += 2;
            let strip_tabs = if bytes.get(i) == Some(&b'-') {
                i += 1;
                true
            } else {
                false
            };
            while i < bytes.len() && bytes[i].is_ascii_whitespace() {
                i += 1;
            }
            let mut delim = String::new();
            let mut d_quote: Option<u8> = None;
            while i < bytes.len() {
                let db = bytes[i];
                if let Some(q) = d_quote {
                    if db == q {
                        d_quote = None;
                        i += 1;
                        continue;
                    }
                    if db == b'\\' && q != b'\'' && i + 1 < bytes.len() {
                        if let Some(after) = line.get(i + 1..) {
                            let ch_len = after.chars().next().map(char::len_utf8).unwrap_or(1);
                            delim.push_str(&after[..ch_len]);
                            i += 1 + ch_len;
                        } else {
                            i += 1;
                        }
                        continue;
                    }
                    let ch_len = line[i..].chars().next().map(char::len_utf8).unwrap_or(1);
                    delim.push_str(&line[i..i + ch_len]);
                    i += ch_len;
                    continue;
                }
                if db == b'\'' || db == b'"' {
                    d_quote = Some(db);
                    i += 1;
                    continue;
                }
                if db == b'\\' && i + 1 < bytes.len() {
                    if let Some(after) = line.get(i + 1..) {
                        let ch_len = after.chars().next().map(char::len_utf8).unwrap_or(1);
                        delim.push_str(&after[..ch_len]);
                        i += 1 + ch_len;
                    } else {
                        i += 1;
                    }
                    continue;
                }
                if db.is_ascii_whitespace()
                    || matches!(db, b';' | b'&' | b'|' | b'>' | b'<' | b')' | b'(')
                {
                    break;
                }
                let ch_len = line[i..].chars().next().map(char::len_utf8).unwrap_or(1);
                delim.push_str(&line[i..i + ch_len]);
                i += ch_len;
            }
            if !delim.is_empty() {
                return Some((delim, strip_tabs));
            }
        }
        i += 1;
    }
    None
}

/// Split a shell command into segments along `;`, `&&`, `||`, `|`, `\n`,
/// background `&` (preserving fd redirects like `2>&1`), backticks, `$(...)`, `(`, `)`.
/// Extracts command substitutions (`$(...)` and `` `...` ``) even inside double quotes.
pub fn split_shell_segments(cmd: &str) -> Vec<String> {
    let (stripped, _) = strip_heredoc_bodies(cmd);
    split_shell_segments_depth(&stripped, 0)
}

pub(crate) fn split_shell_segments_stripped(stripped: &str) -> Vec<String> {
    split_shell_segments_depth(stripped, 0)
}

fn split_shell_segments_depth(cmd: &str, depth: usize) -> Vec<String> {
    if depth > 6 {
        return if cmd.trim().is_empty() {
            Vec::new()
        } else {
            vec![cmd.trim().to_string()]
        };
    }

    let mut segments = Vec::new();
    let mut cur = String::new();
    let mut chars = cmd.chars().peekable();
    let mut in_single = false;
    let mut in_double = false;

    let flush_seg = |cur: &mut String, segments: &mut Vec<String>| {
        if !cur.trim().is_empty() {
            segments.push(std::mem::take(cur));
        } else {
            cur.clear();
        }
    };

    while let Some(c) = chars.next() {
        match c {
            '\'' if !in_double => {
                in_single = !in_single;
                cur.push(c);
            }
            '"' if !in_single => {
                in_double = !in_double;
                cur.push(c);
            }
            '\\' if !in_single => {
                cur.push(c);
                if let Some(next) = chars.next() {
                    cur.push(next);
                }
            }
            '#' if !in_single
                && !in_double
                && (cur.is_empty()
                    || cur.chars().last().is_some_and(|prev| {
                        prev.is_whitespace()
                            || matches!(prev, ';' | '|' | '&' | '(' | ')' | '{' | '}' | '\n')
                    })) =>
            {
                for nc in chars.by_ref() {
                    if nc == '\n' {
                        break;
                    }
                }
                flush_seg(&mut cur, &mut segments);
            }
            '`' if !in_single => {
                // Collect backtick-delimited command substitution (even inside double quotes).
                let mut inner = String::new();
                while let Some(nc) = chars.next() {
                    if nc == '\\' {
                        if let Some(esc) = chars.next() {
                            if esc != '`' && esc != '\\' {
                                inner.push('\\');
                            }
                            inner.push(esc);
                        }
                    } else if nc == '`' {
                        break;
                    } else {
                        inner.push(nc);
                    }
                }
                if in_double {
                    segments.extend(split_shell_segments_depth(&inner, depth + 1));
                } else {
                    flush_seg(&mut cur, &mut segments);
                    segments.extend(split_shell_segments_depth(&inner, depth + 1));
                }
            }
            '$' if !in_single && chars.peek() == Some(&'(') => {
                chars.next(); // consume '('
                let mut inner = String::new();
                let mut paren_depth = 1usize;
                let mut sub_single = false;
                let mut sub_double = false;
                while let Some(nc) = chars.next() {
                    if nc == '\\' && !sub_single {
                        inner.push(nc);
                        if let Some(esc) = chars.next() {
                            inner.push(esc);
                        }
                        continue;
                    }
                    if nc == '\'' && !sub_double {
                        sub_single = !sub_single;
                    } else if nc == '"' && !sub_single {
                        sub_double = !sub_double;
                    } else if !sub_single && !sub_double {
                        if nc == '(' {
                            paren_depth += 1;
                        } else if nc == ')' {
                            paren_depth -= 1;
                            if paren_depth == 0 {
                                break;
                            }
                        }
                    }
                    inner.push(nc);
                }
                if in_double {
                    segments.extend(split_shell_segments_depth(&inner, depth + 1));
                } else {
                    flush_seg(&mut cur, &mut segments);
                    segments.extend(split_shell_segments_depth(&inner, depth + 1));
                }
            }
            '(' | ')' if !in_single && !in_double => {
                flush_seg(&mut cur, &mut segments);
            }
            ';' | '|' | '\n' if !in_single && !in_double => {
                if c == '|' && cur.ends_with('>') {
                    // Keep noclobber redirection `>|` inside the same segment.
                    cur.push(c);
                } else {
                    if c == '|' && chars.peek() == Some(&'|') {
                        chars.next();
                    }
                    flush_seg(&mut cur, &mut segments);
                }
            }
            '&' if !in_single && !in_double => {
                if chars.peek() == Some(&'&') {
                    chars.next();
                    flush_seg(&mut cur, &mut segments);
                } else if cur.ends_with('>') || cur.ends_with('<') || chars.peek() == Some(&'>') {
                    // Keep fd/combined redirections like `2>&1`, `>&2`, `<&0`, `&>/dev/null` in segment.
                    cur.push(c);
                } else {
                    flush_seg(&mut cur, &mut segments);
                }
            }
            _ => cur.push(c),
        }
    }
    flush_seg(&mut cur, &mut segments);
    segments
}

/// Split a shell command segment into tokens respecting single and double quotes.
pub fn split_shell_tokens(cmd: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut cur = String::new();
    let mut quote: Option<char> = None;
    let mut escaped = false;
    let mut has_token = false;
    for ch in cmd.chars() {
        if escaped {
            escaped = false;
            if ch == '\n' {
                continue;
            }
            if quote == Some('"') && !matches!(ch, '"' | '\\' | '$' | '`') {
                cur.push('\\');
            }
            cur.push(ch);
            has_token = true;
            continue;
        }
        if ch == '\\' && quote != Some('\'') {
            escaped = true;
            continue;
        }
        if let Some(q) = quote {
            if ch == q {
                quote = None;
            } else {
                cur.push(ch);
            }
            continue;
        }
        if ch == '\'' || ch == '"' {
            quote = Some(ch);
            has_token = true;
        } else if ch.is_whitespace() {
            if has_token {
                tokens.push(std::mem::take(&mut cur));
                has_token = false;
            }
        } else {
            cur.push(ch);
            has_token = true;
        }
    }
    if has_token {
        tokens.push(cur);
    }
    tokens
}

pub(crate) fn is_leading_redirection_token(tok: &str) -> Option<bool> {
    let trimmed = tok.trim_start_matches(|c: char| c.is_ascii_digit());
    let op = [
        "<<<", "<<-", "&>>", "<>", ">|", ">>", "&>", ">&", "<&", "<<", ">", "<",
    ]
    .iter()
    .find_map(|prefix| trimmed.strip_prefix(prefix))?;
    // If target filename/fd is inline (e.g. `2>/dev/null` or `2>&1`), consume 1 token;
    // if bare operator (`>`, `<>`, `<<<`, `>|`), consume the operator + following target token (2 tokens).
    Some(op.is_empty())
}

pub(crate) fn extract_shell_c_script(rest: &[String]) -> Option<&str> {
    let mut i = 0usize;
    let mut found_c = false;
    while i < rest.len() {
        let tok = rest[i].as_str();
        if tok == "--" {
            i += 1;
            break;
        }
        if let Some(needs_target) = is_leading_redirection_token(tok) {
            i += if needs_target && i + 1 < rest.len() {
                2
            } else {
                1
            };
            continue;
        }
        if matches!(tok, "-o" | "+o" | "-O" | "+O" | "--rcfile" | "--init-file") {
            i += 2;
            continue;
        }
        if tok == "-c" || (tok.starts_with('-') && !tok.starts_with("--") && tok.contains('c')) {
            found_c = true;
            i += 1;
            continue;
        }
        if tok.starts_with('-') || tok.starts_with('+') {
            i += 1;
            continue;
        }
        break;
    }
    if found_c {
        while i < rest.len() {
            if let Some(needs_target) = is_leading_redirection_token(&rest[i]) {
                i += if needs_target && i + 1 < rest.len() {
                    2
                } else {
                    1
                };
            } else {
                break;
            }
        }
        rest.get(i).map(String::as_str)
    } else {
        None
    }
}

fn short_bundle_takes_next_arg(flag: &str, value_chars: &str) -> bool {
    if !flag.starts_with('-') || flag.starts_with("--") || flag.chars().nth(2).is_none() {
        return false;
    }
    let rest = &flag[1..];
    for (pos, ch) in rest.char_indices() {
        if value_chars.contains(ch) {
            return pos + ch.len_utf8() == rest.len();
        }
    }
    false
}

pub(crate) fn extract_env_s_script(tokens: &[String], start: usize) -> Option<&str> {
    let head = tokens.get(start)?;
    let bin = head.rsplit('/').next().unwrap_or(head.as_str());
    if !bin.eq_ignore_ascii_case("env") {
        return None;
    }
    let mut i = start + 1;
    while i < tokens.len() {
        let tok = tokens[i].as_str();
        if tok == "--" {
            break;
        }
        if tok == "-" {
            i += 1;
            continue;
        }
        if let Some(script) = tok.strip_prefix("--split-string=") {
            return Some(script);
        }
        if tok == "--split-string" {
            return tokens.get(i + 1).map(String::as_str);
        }
        if matches!(tok, "--chdir" | "--unset") {
            i += 2;
            continue;
        }
        if tok.starts_with("--") {
            i += 1;
            continue;
        }
        if tok.starts_with('-') && tok.len() > 1 {
            let rest = &tok[1..];
            let mut takes_next = false;
            for (pos, ch) in rest.char_indices() {
                match ch {
                    'u' | 'C' | 'c' | 'P' => {
                        takes_next = pos + ch.len_utf8() == rest.len();
                        break;
                    }
                    'S' | 's' => {
                        let after = &rest[pos + ch.len_utf8()..];
                        return if after.is_empty() {
                            tokens.get(i + 1).map(String::as_str)
                        } else {
                            Some(after)
                        };
                    }
                    _ => {}
                }
            }
            i += if takes_next { 2 } else { 1 };
            continue;
        }
        break;
    }
    None
}

pub fn skip_wrapper_prefixes(tokens: &[String]) -> usize {
    let mut i = 0usize;
    while i < tokens.len() {
        let tok = &tokens[i];
        if let Some(needs_target) = is_leading_redirection_token(tok) {
            i += if needs_target && i + 1 < tokens.len() {
                2
            } else {
                1
            };
            continue;
        }
        if matches!(
            tok.as_str(),
            "do" | "then" | "else" | "elif" | "if" | "while" | "until" | "!" | "{"
        ) {
            i += 1;
            continue;
        }
        if tok.contains('=') && !tok.starts_with('-') {
            i += 1;
            continue;
        }
        let bin = tok.rsplit('/').next().unwrap_or(tok.as_str());
        match bin {
            "env" if extract_env_s_script(tokens, i).is_some() => break,
            "sudo" | "env" | "nohup" | "command" | "exec" => {
                i += 1;
                while i < tokens.len() && tokens[i].starts_with('-') {
                    let flag = tokens[i].as_str();
                    if flag == "--" {
                        i += 1;
                        break;
                    }
                    let take_arg = match bin {
                        "sudo" => {
                            matches!(
                                flag,
                                "-u" | "--user"
                                    | "-g"
                                    | "--group"
                                    | "-U"
                                    | "--other-user"
                                    | "-D"
                                    | "--chdir"
                                    | "-p"
                                    | "--prompt"
                                    | "-C"
                                    | "--close-from"
                                    | "-c"
                                    | "--login-class"
                                    | "-h"
                                    | "--host"
                                    | "-r"
                                    | "--role"
                                    | "-t"
                                    | "--type"
                                    | "-R"
                                    | "--chroot"
                            ) || short_bundle_takes_next_arg(flag, "ugUDpCchrtR")
                        }
                        "env" => {
                            matches!(flag, "-u" | "-C" | "-c" | "-P" | "--chdir" | "--unset")
                                || short_bundle_takes_next_arg(flag, "uCcP")
                        }
                        "exec" => flag == "-a" || short_bundle_takes_next_arg(flag, "a"),
                        _ => false,
                    };
                    i += if take_arg && !flag.contains('=') && i + 1 < tokens.len() {
                        2
                    } else {
                        1
                    };
                }
            }
            "timeout" => {
                i += 1;
                while i < tokens.len() && tokens[i].starts_with('-') {
                    let flag = tokens[i].as_str();
                    if flag == "--" {
                        i += 1;
                        break;
                    }
                    let take_arg = matches!(flag, "-s" | "-k" | "--signal" | "--kill-after")
                        || short_bundle_takes_next_arg(flag, "sk");
                    i += if take_arg && !flag.contains('=') && i + 1 < tokens.len() {
                        2
                    } else {
                        1
                    };
                }
                // `timeout [OPTION] DURATION COMMAND [ARG]...`
                if i < tokens.len() && !tokens[i].starts_with('-') {
                    i += 1;
                }
            }
            "nice" | "stdbuf" | "time" => {
                i += 1;
                while i < tokens.len() && tokens[i].starts_with('-') {
                    let flag = tokens[i].as_str();
                    if flag == "--" {
                        i += 1;
                        break;
                    }
                    let take_arg = match bin {
                        "nice" => {
                            flag == "-n"
                                || flag == "--adjustment"
                                || short_bundle_takes_next_arg(flag, "n")
                        }
                        "stdbuf" => {
                            matches!(
                                flag,
                                "-i" | "-o" | "-e" | "--input" | "--output" | "--error"
                            ) || short_bundle_takes_next_arg(flag, "ioe")
                        }
                        "time" => {
                            matches!(flag, "-f" | "-o" | "--format" | "--output")
                                || short_bundle_takes_next_arg(flag, "fo")
                        }
                        _ => false,
                    };
                    i += if take_arg && !flag.contains('=') && i + 1 < tokens.len() {
                        2
                    } else {
                        1
                    };
                }
            }
            "xargs" => {
                i += 1;
                while i < tokens.len() && tokens[i].starts_with('-') {
                    let flag = tokens[i].as_str();
                    if flag == "--" {
                        i += 1;
                        break;
                    }
                    let take_arg = matches!(
                        flag,
                        "-I" | "-J"
                            | "-L"
                            | "-n"
                            | "-P"
                            | "-R"
                            | "-S"
                            | "-s"
                            | "-a"
                            | "-d"
                            | "-E"
                            | "--max-args"
                            | "--max-procs"
                            | "--process-slot-var"
                            | "--arg-file"
                            | "--delimiter"
                            | "--max-chars"
                            | "--max-lines"
                    ) || short_bundle_takes_next_arg(flag, "IJLnPRSsadE");
                    i += if take_arg && !flag.contains('=') && i + 1 < tokens.len() {
                        2
                    } else {
                        1
                    };
                }
            }
            _ => break,
        }
    }
    i
}

fn parse_segment_neomind_actions(
    segment: &str,
    depth: usize,
    has_loop: &mut bool,
) -> Vec<ParsedNeomindAction> {
    if depth > 4 {
        return Vec::new();
    }
    let tokens = split_shell_tokens(segment);
    if tokens.iter().any(|t| {
        let bin = t.rsplit('/').next().unwrap_or(t.as_str());
        matches!(
            bin.to_ascii_lowercase().as_str(),
            "for" | "while" | "until" | "xargs"
        )
    }) {
        *has_loop = true;
    }
    let start = skip_wrapper_prefixes(&tokens);
    let Some(head) = tokens.get(start) else {
        return Vec::new();
    };
    let bin = head
        .rsplit('/')
        .next()
        .unwrap_or(head.as_str())
        .to_ascii_lowercase();
    let rest = &tokens[start + 1..];

    if bin == "env"
        && let Some(script) = extract_env_s_script(&tokens, start)
    {
        return parse_all_neomind_actions_depth(script, depth + 1, has_loop);
    }

    if bin == "eval" {
        let inner_tokens = if rest.first().is_some_and(|t| t == "--") {
            &rest[1..]
        } else {
            rest
        };
        let joined = inner_tokens.join(" ");
        if !joined.trim().is_empty() {
            return parse_all_neomind_actions_depth(&joined, depth + 1, has_loop);
        }
        return Vec::new();
    }

    if matches!(bin.as_str(), "su" | "runuser") {
        if let Some(inner) = crate::toolkit::policy::extract_su_c_script(rest) {
            return parse_all_neomind_actions_depth(inner, depth + 1, has_loop);
        }
        return Vec::new();
    }

    if matches!(bin.as_str(), "sh" | "bash" | "zsh" | "dash" | "ash") {
        if let Some(inner) = extract_shell_c_script(rest) {
            return parse_all_neomind_actions_depth(inner, depth + 1, has_loop);
        }
        if let Some(hs) = crate::toolkit::policy::extract_herestring_script(rest) {
            return parse_all_neomind_actions_depth(hs, depth + 1, has_loop);
        }
        return Vec::new();
    }

    if bin != "neomind" {
        return Vec::new();
    }

    // Collect domain and subcommand while skipping global flags anywhere before/between them.
    let mut i = start + 1;
    let mut positionals_pre: Vec<String> = Vec::new();
    let mut saw_pre_help = false;

    while i < tokens.len() {
        let tok = &tokens[i];
        if tok.starts_with('-') && positionals_pre.len() < 2 {
            let flag = tok.split('=').next().unwrap_or(tok.as_str());
            let has_eq = tok.contains('=');
            if matches!(flag, "--help" | "-h") {
                saw_pre_help = true;
            }
            i += 1;
            if !has_eq
                && crate::toolkit::policy::GLOBAL_VALUE_FLAGS.contains(&flag)
                && i < tokens.len()
            {
                i += 1;
            }
            continue;
        }
        if positionals_pre.len() < 2 {
            positionals_pre.push(tok.clone());
            i += 1;
        } else {
            break;
        }
    }
    if positionals_pre.len() < 2 {
        return Vec::new();
    }
    let raw_domain = positionals_pre.remove(0);
    let raw_subcmd = positionals_pre.remove(0);
    let (canon_dom, canon_sub, _) = canonicalize_cli_triple(&raw_domain, &raw_subcmd, None);
    let domain = canon_dom.to_string();
    let subcmd = canon_sub.to_string();
    let mut rest = tokens[i..].to_vec();
    if saw_pre_help {
        rest.push("--help".to_string());
    }

    let mut subcmd_l2 = None;
    if domain == "device" && (subcmd == "types" || subcmd == "drafts") {
        // Find the first non-flag positional after skipping any flag values.
        let mut r_idx = 0usize;
        while r_idx < rest.len() {
            let tok = &rest[r_idx];
            if tok.starts_with('-') {
                let flag = tok.split('=').next().unwrap_or(tok.as_str());
                let has_eq = tok.contains('=');
                r_idx += 1;
                if !has_eq
                    && crate::toolkit::policy::GLOBAL_VALUE_FLAGS.contains(&flag)
                    && r_idx < rest.len()
                {
                    r_idx += 1;
                }
                continue;
            }
            let canon_l2_owned = {
                let (_, _, canon_l2) =
                    canonicalize_cli_triple(&domain, &subcmd, Some(tok.as_str()));
                canon_l2.map(str::to_string)
            };
            let tables = cli_alias_tables();
            let valid = tables.l2s.contains_key(&(
                domain.clone(),
                subcmd.clone(),
                tok.to_ascii_lowercase(),
            ));
            if valid {
                rest.remove(r_idx);
                subcmd_l2 = canon_l2_owned;
            }
            break;
        }
    }

    vec![ParsedNeomindAction {
        domain,
        subcmd,
        subcmd_l2,
        rest,
    }]
}

fn parse_all_neomind_actions_depth(
    cmd: &str,
    depth: usize,
    has_loop: &mut bool,
) -> Vec<ParsedNeomindAction> {
    if depth > 4 {
        return Vec::new();
    }
    let (stripped, heredocs) = strip_heredoc_bodies(cmd);
    let mut actions: Vec<ParsedNeomindAction> = split_shell_segments_stripped(&stripped)
        .into_iter()
        .flat_map(|seg| parse_segment_neomind_actions(&seg, depth, has_loop))
        .collect();
    for (header, body) in heredocs {
        if crate::toolkit::policy::heredoc_header_feeds_stdin_shell(&header) {
            actions.extend(parse_all_neomind_actions_depth(&body, depth + 1, has_loop));
        }
    }
    for payload in crate::toolkit::policy::extract_pipe_to_shell_payloads(&stripped) {
        actions.extend(parse_all_neomind_actions_depth(
            &payload,
            depth + 1,
            has_loop,
        ));
    }
    actions
}

pub(crate) fn parse_all_neomind_actions_with_loop(cmd: &str) -> (Vec<ParsedNeomindAction>, bool) {
    let mut has_loop = false;
    let actions = parse_all_neomind_actions_depth(cmd, 0, &mut has_loop);
    (actions, has_loop)
}

/// Parse every `neomind [global flags] <domain> <subcmd> [l2] [rest...]` invocation
/// across all shell segments in `cmd` (handling `&&`, `;`, subshells, wrappers, `sh -c`, and paths).
pub fn parse_all_neomind_actions(cmd: &str) -> Vec<ParsedNeomindAction> {
    parse_all_neomind_actions_with_loop(cmd).0
}

/// Parse the first `neomind [global flags] <domain> <subcmd> [l2] [rest...]` invocation in `cmd`.
pub fn parse_neomind_action(cmd: &str) -> Option<ParsedNeomindAction> {
    parse_all_neomind_actions(cmd).into_iter().next()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_neomind_actions_across_chains_wrappers_and_heredocs() {
        let parsed = parse_all_neomind_actions(
            "NEOMIND_JSON=1 neomind device list && bash -c 'neomind rule create --name r1'",
        );
        assert_eq!(parsed.len(), 2);
        assert_eq!(
            (parsed[0].domain.as_str(), parsed[0].subcmd.as_str()),
            ("device", "list")
        );
        assert_eq!(
            (parsed[1].domain.as_str(), parsed[1].subcmd.as_str()),
            ("rule", "create")
        );

        let nested = parse_all_neomind_actions("neomind device types get sensor_a");
        assert_eq!(nested.len(), 1);
        assert_eq!(nested[0].subcmd_l2.as_deref(), Some("get"));

        let heredoc = parse_all_neomind_actions(
            "cat <<'EOF' > /tmp/note.txt\nneomind device delete fake\nEOF\nneomind device list",
        );
        assert_eq!(heredoc.len(), 1);
        assert_eq!(heredoc[0].subcmd, "list");
    }

    #[test]
    fn lookup_action_node_classifies_read_write_and_destructive() {
        assert_eq!(
            lookup_action_node("device", "list", None).map(|n| n.effect),
            Some(ActionEffect::Read)
        );
        assert_eq!(
            lookup_action_node("device", "types", Some("get")).map(|n| n.effect),
            Some(ActionEffect::Read)
        );
        assert_eq!(
            lookup_action_node("device", "drafts", Some("analyze")).map(|n| n.effect),
            Some(ActionEffect::Read)
        );
        assert_eq!(
            lookup_action_node("device", "control", None).map(|n| n.effect),
            Some(ActionEffect::Write)
        );
        assert_eq!(
            lookup_action_node("device", "delete", None).map(|n| n.effect),
            Some(ActionEffect::DestructiveBulk)
        );
        assert_eq!(
            lookup_action_node("system", "reset", None).map(|n| n.effect),
            Some(ActionEffect::DestructiveBulk)
        );
        for (dom, sub, l2) in [
            ("device", "types", Some("delete")),
            ("message", "channel-delete", None),
            ("widget", "uninstall", None),
            ("extension", "uninstall", None),
            ("settings", "cleanup", None),
        ] {
            assert_eq!(
                lookup_action_node(dom, sub, l2).map(|n| n.effect),
                Some(ActionEffect::DestructiveBulk),
                "expected DestructiveBulk for {dom} {sub} {l2:?}"
            );
        }
    }

    #[test]
    fn shell_parser_handles_edge_cases_without_bypass() {
        // Comments with <<EOF must not swallow subsequent lines.
        let commented = parse_all_neomind_actions("# note <<EOF\nneomind device delete d1");
        assert_eq!(commented.len(), 1);
        assert_eq!(commented[0].subcmd, "delete");

        // &>/dev/null must not split segment mid-command.
        let amp_redir = parse_all_neomind_actions("bash &>/dev/null -c 'neomind device delete d1'");
        assert_eq!(amp_redir.len(), 1);
        assert_eq!(amp_redir[0].subcmd, "delete");

        // Empty quoted args remain tokens and POSIX \<newline> continuations dissolve.
        assert_eq!(
            split_shell_tokens("neomind --format '' device list"),
            vec!["neomind", "--format", "", "device", "list"]
        );
        let cont = parse_all_neomind_actions("neomind \\\n device types GET sensor_a");
        assert_eq!(cont.len(), 1);
        assert_eq!(cont[0].subcmd_l2.as_deref(), Some("get"));

        // Leading redirections (<<-, >&, <&), shell -O/--rcfile, and xargs optional args.
        let rc = parse_all_neomind_actions(
            "2>& 1 bash --rcfile /dev/null -c 'do neomind device delete d1'",
        );
        assert_eq!(rc.len(), 1);
        assert_eq!(rc[0].subcmd, "delete");

        let opt_o = parse_all_neomind_actions(
            "bash -O extglob -c -- 2>/dev/null '{ neomind device delete d1; }'",
        );
        assert_eq!(opt_o.len(), 1);
        assert_eq!(opt_o[0].subcmd, "delete");

        let xargs = parse_all_neomind_actions("xargs --replace -R 2 neomind device delete d1");
        assert_eq!(xargs.len(), 1);
        assert_eq!(xargs[0].subcmd, "delete");

        // Arithmetic `<<` inside `$((...))` must not open a bogus heredoc.
        let arith = parse_all_neomind_actions("echo $((1 << 2))\nneomind device delete d1");
        assert_eq!(arith.len(), 1);
        assert_eq!(arith[0].subcmd, "delete");

        let inline_comment = parse_all_neomind_actions("true;# <<EOF\nneomind device delete d1");
        assert_eq!(inline_comment.len(), 1);
        assert_eq!(inline_comment[0].subcmd, "delete");

        // Bundled wrapper short flags unwrap cleanly without consuming the target command.
        let bundled_env = parse_all_neomind_actions("env -iS 'neomind device delete d1'");
        assert_eq!(bundled_env.len(), 1);
        assert_eq!(bundled_env[0].subcmd, "delete");

        let bundled_sudo = parse_all_neomind_actions("sudo -nu root neomind device delete d1");
        assert_eq!(bundled_sudo.len(), 1);
        assert_eq!(bundled_sudo[0].subcmd, "delete");

        let double_dash_heredoc = parse_all_neomind_actions(
            "sh -- <<EOF\nneomind device delete d1 && neomind device delete d2\nEOF",
        );
        assert_eq!(double_dash_heredoc.len(), 2);
    }
}

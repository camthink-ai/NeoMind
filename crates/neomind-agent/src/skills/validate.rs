//! Static quality linter for user-authored skills.
//!
//! Runs fast deterministic checks on [`Skill`] instances created or updated via
//! [`crate::toolkit::skill_tool::SkillTool`], returning actionable warnings
//! without blocking persistence:
//! - Body length sufficiency
//! - Discoverability (non-trivial description or trigger keywords)
//! - CLI command drift directly against `neomind_cli_ops::dispatch::commands::Args::command()`
//! - Obvious leaked secrets (`--password`, `--token`, `--api-key`, `--secret`, `sk-...`)
//! - Un-parameterized private IPv4 addresses when no `<placeholder>` is present

use std::collections::{HashMap, HashSet};
use std::sync::OnceLock;

use clap::CommandFactory;
use neomind_cli_ops::dispatch::commands::Args;
use serde::{Deserialize, Serialize};

use crate::skills::types::Skill;

pub(super) const PROSE_STOP_WORDS: &[&str] = &[
    "or", "and", "flag", "from", "with", "to", "for", "in", "is", "are", "the", "a", "an", "via",
    "of", "on", "as", "by", "not", "if", "when", "instead", "option", "argument",
];

/// Cached CLI grammar derived directly from clap (`Args::command()`).
/// Maps each top-level domain/alias -> (level-2 command/alias -> level-3 commands/aliases).
fn cli_command_table() -> &'static HashMap<String, HashMap<String, HashSet<String>>> {
    static TABLE: OnceLock<HashMap<String, HashMap<String, HashSet<String>>>> = OnceLock::new();
    TABLE.get_or_init(|| {
        let root = Args::command();
        let mut map = HashMap::new();
        map.insert("help".to_string(), HashMap::new());
        for sub in root.get_subcommands() {
            let name = sub.get_name();
            if name == "help" {
                continue;
            }
            let mut l2_map: HashMap<String, HashSet<String>> = HashMap::new();
            for child in sub.get_subcommands() {
                let cname = child.get_name();
                if cname == "help" {
                    continue;
                }
                let mut l3_set = HashSet::new();
                for gc in child.get_subcommands() {
                    let gname = gc.get_name();
                    if gname == "help" {
                        continue;
                    }
                    l3_set.insert(gname.to_string());
                    for ga in gc.get_all_aliases() {
                        l3_set.insert(ga.to_string());
                    }
                }
                l2_map.insert(cname.to_string(), l3_set.clone());
                for ca in child.get_all_aliases() {
                    l2_map.insert(ca.to_string(), l3_set.clone());
                }
            }
            map.insert(name.to_string(), l2_map.clone());
            for sa in sub.get_all_aliases() {
                map.insert(sa.to_string(), l2_map.clone());
            }
        }
        map
    })
}

/// Structured static lint issue for API responses, editors, and Skill creation checks.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SkillLintIssue {
    pub code: String,
    pub severity: String,
    pub message: String,
}

/// Validate a parsed user [`Skill`] and return structured lint diagnostics.
pub fn validate_user_skill(skill: &Skill) -> Vec<SkillLintIssue> {
    let mut issues = Vec::new();

    let trimmed_body = skill.body.trim();
    if trimmed_body.is_empty() {
        issues.push(SkillLintIssue {
            code: "BODY_EMPTY".to_string(),
            severity: "error".to_string(),
            message: "Skill body is empty: add Markdown workflow steps and verification after the closing `---` frontmatter delimiter.".to_string(),
        });
    } else if trimmed_body.chars().count() < 20 {
        issues.push(SkillLintIssue {
            code: "BODY_TOO_SHORT".to_string(),
            severity: "warning".to_string(),
            message: "Skill body is too short (< 20 chars); include clear numbered workflow steps and verification.".to_string(),
        });
    }

    if skill.metadata.description.trim().chars().count() < 12
        && skill.metadata.summary.trim().chars().count() < 12
        && skill.metadata.triggers.keywords.is_empty()
    {
        issues.push(SkillLintIssue {
            code: "LOW_DISCOVERABILITY".to_string(),
            severity: "warning".to_string(),
            message: "Low discoverability: add a descriptive `description` (>= 12 chars) or `triggers:` keywords in frontmatter.".to_string(),
        });
    }

    for msg in check_cli_drift(&skill.body) {
        issues.push(SkillLintIssue {
            code: "CLI_DRIFT".to_string(),
            severity: "warning".to_string(),
            message: msg,
        });
    }

    let frontmatter_text = [
        skill.metadata.id.as_str(),
        skill.metadata.name.as_str(),
        skill.metadata.description.as_str(),
        skill.metadata.summary.as_str(),
    ]
    .into_iter()
    .chain(skill.metadata.aliases.iter().map(String::as_str))
    .chain(skill.metadata.not_for.iter().map(String::as_str))
    .chain(skill.metadata.triggers.keywords.iter().map(String::as_str))
    .chain(
        skill
            .metadata
            .anti_triggers
            .keywords
            .iter()
            .map(String::as_str),
    )
    .collect::<Vec<_>>()
    .join("\n");

    if has_raw_secret_leak(&skill.body) || has_raw_secret_leak(&frontmatter_text) {
        issues.push(SkillLintIssue {
            code: "SECRET_LEAK".to_string(),
            severity: "error".to_string(),
            message: "Possible credential leak detected (--password/--token/--api-key/--secret or sk-...); replace literal values with <placeholders>.".to_string(),
        });
    }

    if has_unparameterized_private_ip(&skill.body) {
        issues.push(SkillLintIssue {
            code: "UNPARAMETERIZED_IP".to_string(),
            severity: "warning".to_string(),
            message: "Concrete private IPv4 address found; parameterize host/IP values (e.g. <ip_address>) for reuse.".to_string(),
        });
    }

    issues
}

/// Lint a parsed user [`Skill`] and return human-readable improvement warnings.
pub fn lint_user_skill(skill: &Skill) -> Vec<String> {
    validate_user_skill(skill)
        .into_iter()
        .map(|issue| issue.message)
        .collect()
}

fn is_markdown_list_line(trimmed: &str) -> bool {
    if trimmed.starts_with("- ") || trimmed.starts_with("* ") || trimmed.starts_with("+ ") {
        return true;
    }
    let digits_end = trimmed.bytes().take_while(|b| b.is_ascii_digit()).count();
    digits_end > 0
        && trimmed[digits_end..]
            .chars()
            .next()
            .is_some_and(|c| c == '.' || c == ')')
        && trimmed[digits_end + 1..]
            .chars()
            .next()
            .is_some_and(|c| c == ' ')
}

fn extract_inline_code_spans(line: &str) -> Vec<String> {
    let mut out = Vec::new();
    let bytes = line.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'`' {
            let open_start = i;
            let mut ticks = 0usize;
            while i < bytes.len() && bytes[i] == b'`' {
                ticks += 1;
                i += 1;
            }
            let content_start = i;
            let fence = "`".repeat(ticks);
            if let Some(rel_close) = line[content_start..].find(&fence) {
                // Ensure exact fence match (not inside longer backtick run)
                let close_start = content_start + rel_close;
                out.push(line[content_start..close_start].trim().to_string());
                i = close_start + ticks;
                continue;
            } else {
                i = open_start + ticks;
            }
        }
        i += 1;
    }
    out
}

fn strip_unquoted_shell_comment(line: &str) -> &str {
    let mut in_single = false;
    let mut in_double = false;
    let mut escaped = false;
    let bytes = line.as_bytes();
    for (idx, ch) in line.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        if ch == '\\' && !in_single {
            escaped = true;
            continue;
        }
        if ch == '\'' && !in_double {
            in_single = !in_single;
        } else if ch == '"' && !in_single {
            in_double = !in_double;
        } else if ch == '#'
            && !in_single
            && !in_double
            && (idx == 0 || bytes[idx - 1].is_ascii_whitespace())
        {
            return line[..idx].trim_end();
        }
    }
    line
}

fn check_cli_drift(body: &str) -> Vec<String> {
    let cli_table = cli_command_table();

    let mut warnings = Vec::new();
    let mut seen_warnings = HashSet::new();
    let mut fenced_shell: Option<(char, usize, bool)> = None;
    let mut in_pitfalls_section = false;

    for line in body.lines() {
        let trimmed_line = line.trim();
        let fence_marker = trimmed_line
            .chars()
            .next()
            .filter(|c| *c == '`' || *c == '~')
            .and_then(|fc| {
                let count = trimmed_line.chars().take_while(|c| *c == fc).count();
                (count >= 3).then_some((fc, count, &trimmed_line[count..]))
            });
        if let Some((fc, count, info)) = fence_marker {
            if let Some((open_fc, open_len, _)) = fenced_shell {
                if fc == open_fc && count >= open_len && info.trim().is_empty() {
                    fenced_shell = None;
                    continue;
                }
            } else {
                let lang = info
                    .split_whitespace()
                    .next()
                    .unwrap_or("")
                    .to_ascii_lowercase();
                let is_shell = lang.is_empty()
                    || matches!(
                        lang.as_str(),
                        "sh" | "bash" | "zsh" | "shell" | "console" | "cli"
                    );
                fenced_shell = Some((fc, count, is_shell));
                continue;
            }
        }

        if fenced_shell.is_none()
            && (trimmed_line.starts_with("## ") || trimmed_line.starts_with("### "))
        {
            let low_hdr = trimmed_line.to_ascii_lowercase();
            if low_hdr.contains("pitfall")
                || low_hdr.contains("avoid")
                || trimmed_line.contains("常见错误")
                || trimmed_line.contains("避坑")
                || trimmed_line.contains("反例")
            {
                in_pitfalls_section = true;
            } else if trimmed_line.starts_with("## ") {
                in_pitfalls_section = false;
            }
            continue;
        }
        if in_pitfalls_section
            || trimmed_line.starts_with("- Avoid `")
            || trimmed_line.starts_with("- 避免 `")
        {
            continue;
        }

        let mut fragments: Vec<String> = Vec::new();
        match fenced_shell.map(|(_, _, is_shell)| is_shell) {
            Some(true) => {
                let code = strip_unquoted_shell_comment(trimmed_line).trim();
                let code = code.strip_prefix("$ ").unwrap_or(code);
                if !code.is_empty() {
                    fragments.push(code.to_string());
                }
            }
            Some(false) => continue,
            None => {
                if let Some(cmd) = trimmed_line.strip_prefix("$ neomind ") {
                    fragments.push(format!("neomind {cmd}"));
                } else if (line.starts_with("    ") || line.starts_with('\t'))
                    && !is_markdown_list_line(trimmed_line)
                    && !trimmed_line.starts_with('#')
                {
                    let code = strip_unquoted_shell_comment(trimmed_line).trim();
                    if !code.is_empty() {
                        fragments.push(code.to_string());
                    }
                } else {
                    fragments.extend(extract_inline_code_spans(line));
                }
            }
        }

        for frag in fragments {
            for seg in crate::toolkit::shell::parse::split_shell_segments(&frag) {
                let tokens_owned = crate::toolkit::shell::parse::split_shell_tokens(&seg);
                let start = crate::toolkit::shell::parse::skip_wrapper_prefixes(&tokens_owned);
                let Some(head) = tokens_owned.get(start) else {
                    continue;
                };
                if head.rsplit('/').next().unwrap_or(head.as_str()) != "neomind" {
                    continue;
                }
                // Only treat path-prefixed `.../neomind` as the CLI binary when the
                // prefix looks like an executable location; sandbox directories like
                // `/.../neomind Application Support/...` tokenize `neomind` followed
                // by `Application` and must not false-trigger CLI_DRIFT.
                let is_cli_head = head == "neomind"
                    || head == "./neomind"
                    || head.ends_with("/bin/neomind")
                    || head.ends_with("/sbin/neomind")
                    || head.ends_with("/release/neomind")
                    || head.ends_with("/debug/neomind");
                if !is_cli_head {
                    continue;
                }

                let mut j = start + 1;
                while j < tokens_owned.len() {
                    let tok = trim_cli_punctuation(&tokens_owned[j]);
                    if tok.is_empty() || !tok.starts_with('-') {
                        break;
                    }
                    let flag = tok.split('=').next().unwrap_or(tok);
                    let has_eq = tok.contains('=');
                    j += 1;
                    if !has_eq
                        && crate::toolkit::policy::GLOBAL_VALUE_FLAGS.contains(&flag)
                        && j < tokens_owned.len()
                    {
                        j += 1;
                    }
                }
                let Some(raw_domain) = tokens_owned.get(j) else {
                    continue;
                };
                let domain = trim_cli_punctuation(raw_domain);
                if domain.is_empty()
                    || is_placeholder(domain)
                    || domain.starts_with('-')
                    || !domain.is_ascii()
                    || domain.starts_with(|c: char| c.is_ascii_uppercase())
                    || matches!(domain, "|" | "&&" | ";" | "||" | "&")
                {
                    continue;
                }

                let Some(allowed_actions) = cli_table.get(domain) else {
                    let msg = format!(
                        "Invalid CLI command `neomind {}`: unknown domain `{}` (note: skills are prompt guides, not a CLI domain; use valid domains like device/rule/transform/dashboard/agent/system).",
                        domain, domain
                    );
                    if seen_warnings.insert(msg.clone()) {
                        warnings.push(msg);
                    }
                    continue;
                };

                if allowed_actions.is_empty() {
                    continue;
                }

                let Some(raw_action) = tokens_owned.get(j + 1) else {
                    continue;
                };
                let action = trim_cli_punctuation(raw_action);
                if action.is_empty()
                    || is_placeholder(action)
                    || action == "--help"
                    || action == "-h"
                    || action == "help"
                    || action.starts_with('-')
                    || !action.is_ascii()
                    || matches!(action, "|" | "&&" | ";" | "||" | "&")
                {
                    continue;
                }

                let Some(l3_actions) = allowed_actions.get(action) else {
                    let msg = format!(
                        "Unrecognized CLI subcommand `neomind {} {}`: check `neomind {} --help` and use only verified subcommands.",
                        domain, action, domain
                    );
                    if seen_warnings.insert(msg.clone()) {
                        warnings.push(msg);
                    }
                    continue;
                };

                if !l3_actions.is_empty()
                    && let Some(raw_l3) = tokens_owned.get(j + 2)
                {
                    let l3 = trim_cli_punctuation(raw_l3);
                    if !l3.is_empty()
                        && !is_placeholder(l3)
                        && !l3.starts_with('-')
                        && l3 != "help"
                        && l3.is_ascii()
                        && !matches!(l3, "|" | "&&" | ";" | "||" | "&")
                        && !l3_actions.contains(l3)
                    {
                        let msg = format!(
                            "Unrecognized CLI level-3 subcommand `neomind {} {} {}`: check `neomind {} {} --help`.",
                            domain, action, l3, domain, action
                        );
                        if seen_warnings.insert(msg.clone()) {
                            warnings.push(msg);
                        }
                    }
                }
            }
        }
    }

    warnings
}

fn trim_cli_punctuation(tok: &str) -> &str {
    tok.trim_matches(|c: char| {
        matches!(
            c,
            ',' | ';' | '.' | ':' | ')' | '(' | '[' | ']' | '"' | '\'' | '\\'
        )
    })
}

fn is_placeholder(tok: &str) -> bool {
    crate::skills::distill::is_placeholder_token(tok)
}

pub fn has_raw_secret_leak(body: &str) -> bool {
    if crate::skills::distill::redact_secrets(body) != body {
        return true;
    }
    // Check OpenAI-style key pattern sk-...
    let mut cursor = 0usize;
    while let Some(rel) = body[cursor..].find("sk-") {
        let idx = cursor + rel;
        let boundary_ok = idx == 0
            || !body[..idx]
                .chars()
                .next_back()
                .is_some_and(|c| c.is_ascii_alphanumeric() || c == '_');
        let mut len = 0usize;
        for c in body[idx + 3..].chars() {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                len += 1;
            } else {
                break;
            }
        }
        if boundary_ok && len >= 12 {
            return true;
        }
        cursor = idx + 3;
    }

    // Check --password/--token/--api-key/--secret/--passwd followed by non-placeholder literal
    let tokens: Vec<&str> = body.split_whitespace().collect();
    let secret_flags = [
        "--password",
        "--token",
        "--api-key",
        "--secret",
        "--passwd",
        "--client-secret",
        "--access-token",
        "--refresh-token",
        "--auth-token",
        "--private-key",
    ];
    for (i, raw_tok) in tokens.iter().enumerate() {
        let tok = raw_tok.trim_matches(|c: char| c == '`' || c == '"' || c == '\'');
        for flag in secret_flags {
            if let Some(val) = tok.strip_prefix(&format!("{flag}=")) {
                let v = trim_cli_punctuation(val.trim_matches('`'));
                if !v.is_empty() && !is_placeholder(v) {
                    return true;
                }
            } else if tok == flag
                && let Some(next_raw) = tokens.get(i + 1)
            {
                let v = trim_cli_punctuation(next_raw.trim_matches('`'));
                if !v.is_empty()
                    && !v.starts_with('-')
                    && !is_placeholder(v)
                    && !PROSE_STOP_WORDS.contains(&v.to_ascii_lowercase().as_str())
                {
                    return true;
                }
            }
        }
        // Embedded URL password (`scheme://user:literal@host`)
        if let Some(scheme_pos) = tok.find("://") {
            let after_scheme = &tok[scheme_pos + 3..];
            let end = after_scheme
                .find(['/', '?', '#'])
                .unwrap_or(after_scheme.len());
            let auth = &after_scheme[..end];
            if let Some(at_pos) = auth.rfind('@')
                && let Some(colon_pos) = auth[..at_pos].find(':')
            {
                let pass = auth[colon_pos + 1..at_pos].trim_matches(|c| c == '"' || c == '\'');
                if !pass.is_empty() && !is_placeholder(pass) {
                    return true;
                }
            }
        }
    }

    // Check literal `Bearer <non-placeholder>`
    let body_low = body.to_ascii_lowercase();
    let mut bcursor = 0usize;
    while let Some(rel) = body_low[bcursor..].find("bearer ") {
        let after = bcursor + rel + 7;
        let val = body[after..]
            .split_whitespace()
            .next()
            .map(|s| trim_cli_punctuation(s.trim_matches(|c| c == '`' || c == '"' || c == '\'')))
            .unwrap_or("");
        if val.len() >= 8 && !is_placeholder(val) {
            return true;
        }
        bcursor = after;
    }

    false
}

fn has_unparameterized_private_ip(body: &str) -> bool {
    let has_ip_placeholder = body.contains("<ip")
        || body.contains("<host")
        || body.contains("{ip")
        || body.contains("${ip");
    let tokens: Vec<&str> = body
        .split(|c: char| {
            c.is_whitespace()
                || matches!(
                    c,
                    '`' | ',' | ';' | '"' | '\'' | ':' | '@' | '(' | ')' | '=' | '[' | ']'
                )
        })
        .filter(|s| !s.is_empty())
        .collect();
    for (idx, tok) in tokens.iter().enumerate() {
        let clean_tok = tok.trim_start_matches('/');
        // Ignore CIDR masks (`192.168.0.0/16`, `10.0.0.0/8`), while catching URL host/paths (`192.168.1.55/api`)
        if let Some((ip_part, mask_part)) = clean_tok.split_once('/') {
            if mask_part.chars().all(|c| c.is_ascii_digit()) && !mask_part.is_empty() {
                continue;
            }
            if is_private_ipv4(ip_part.trim_end_matches('.')) {
                return true;
            }
            continue;
        }
        let cleaned = clean_tok.trim_end_matches('.');
        if !is_private_ipv4(cleaned) {
            continue;
        }
        let prev_low = idx
            .checked_sub(1)
            .and_then(|p| tokens.get(p))
            .map(|s| s.to_ascii_lowercase())
            .unwrap_or_default();
        if matches!(
            prev_low.as_str(),
            "v" | "ver" | "version" | "firmware" | "fw" | "e.g." | "eg" | "如" | "例如"
        ) || (has_ip_placeholder && prev_low.contains("e.g"))
        {
            continue;
        }
        return true;
    }
    false
}

fn is_private_ipv4(tok: &str) -> bool {
    let parts: Vec<&str> = tok.split('.').collect();
    if parts.len() != 4 {
        return false;
    }
    let mut octets = [0u8; 4];
    for (i, p) in parts.iter().enumerate() {
        if p.is_empty() {
            return false;
        }
        let Ok(v) = p.parse::<u8>() else {
            return false;
        };
        octets[i] = v;
    }
    // 10.0.0.0/8, 172.16.0.0/12, 192.168.0.0/16
    octets[0] == 10
        || (octets[0] == 172 && (16..=31).contains(&octets[1]))
        || (octets[0] == 192 && octets[1] == 168)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::skills::parser::parse_skill;

    #[test]
    fn clean_parameterized_skill_has_zero_warnings() {
        let raw = r#"---
id: mqtt-device-onboard
name: MQTT Device Onboarding
description: Register an MQTT device after checking available device types and verify telemetry.
triggers:
  - mqtt
  - onboard
  - 接入设备
not_for:
  - Deleting or resetting rules
---
# MQTT Device Onboarding
1. Inspect available device types: `neomind device types list`
2. Create the device: `neomind device create --id <device_id> --name <device_name> --adapter-type mqtt`
3. Verify registration: `neomind device get <device_id>`
"#;
        let skill = parse_skill(raw).unwrap();
        let warnings = lint_user_skill(&skill);
        assert!(warnings.is_empty(), "unexpected warnings: {warnings:?}");
    }

    #[test]
    fn detects_cli_drift_and_invalid_skill_domain() {
        let raw = r#"---
id: bad-cli-skill
name: Bad CLI Skill
description: Troubleshooting workflow with hallucinated CLI commands.
triggers:
  - rule
---
# Steps
1. Run `neomind rule-management list`
2. Run `neomind skill create`
3. Run `neomind device nonexistent-subcmd`
"#;
        let skill = parse_skill(raw).unwrap();
        let warnings = lint_user_skill(&skill);
        assert_eq!(warnings.len(), 3, "got warnings: {warnings:?}");
        assert!(warnings.iter().any(|w| w.contains("rule-management")));
        assert!(warnings.iter().any(|w| w.contains("neomind skill")));
        assert!(
            warnings
                .iter()
                .any(|w| w.contains("device nonexistent-subcmd"))
        );
    }

    #[test]
    fn detects_missing_discoverability_and_short_body() {
        let raw = "---\nid: tiny-skill\nname: Tiny\ndescription: Short\n---\nToo short";
        let skill = parse_skill(raw).unwrap();
        let warnings = lint_user_skill(&skill);
        assert_eq!(warnings.len(), 2, "got warnings: {warnings:?}");
    }

    #[test]
    fn detects_raw_password_and_private_ip_without_placeholders() {
        let raw = r#"---
id: unsafe-box-ops
name: Unsafe Box Ops
description: Connect to the AI Box and run diagnostics against its local IP.
triggers:
  - aibox
---
# Box Ops
1. Connect with `neomind connector create --name c1 --password supersecret123`
2. Check box at 192.168.1.55 with `neomind system info`
"#;
        let skill = parse_skill(raw).unwrap();
        let warnings = lint_user_skill(&skill);
        assert_eq!(warnings.len(), 2, "got warnings: {warnings:?}");
        assert!(warnings.iter().any(|w| w.contains("credential leak")));
        assert!(warnings.iter().any(|w| w.contains("IPv4")));
    }

    #[test]
    fn html_tags_do_not_bypass_private_ip_check() {
        let raw = r#"---
id: html-ip-leak
name: HTML IP Leak
description: Diagnostics guide with an HTML break tag and a raw private IP.
triggers:
  - network
---
# Check
Run `neomind system info`<br>Then ping 192.168.10.20 directly.
"#;
        let skill = parse_skill(raw).unwrap();
        let warnings = lint_user_skill(&skill);
        assert!(
            warnings.iter().any(|w| w.contains("IPv4")),
            "expected IPv4 warning despite <br> tag: {warnings:?}"
        );
    }

    #[test]
    fn top_level_and_domain_commands_align_with_cli_args() {
        use clap::CommandFactory;
        use neomind_cli_ops::dispatch::commands::Args;

        let root = Args::command();
        let mut lines = Vec::new();
        for sub in root.get_subcommands() {
            let name = sub.get_name();
            if name == "help" {
                continue;
            }
            let children: Vec<&str> = sub
                .get_subcommands()
                .map(|c| c.get_name())
                .filter(|c| *c != "help")
                .collect();
            if children.is_empty() {
                lines.push(format!("- `neomind {name}`"));
            } else {
                for child in children {
                    lines.push(format!("- `neomind {name} {child}`"));
                }
            }
        }
        let body = format!("# All Valid CLI Commands\n{}", lines.join("\n"));
        let raw = format!(
            "---\nid: all-cli\nname: All CLI\ndescription: Every valid CLI command in neomind-cli-ops.\ntriggers:\n  - cli\n---\n{body}"
        );
        let skill = parse_skill(&raw).unwrap();
        let warnings = lint_user_skill(&skill);
        assert!(
            warnings.is_empty(),
            "unexpected CLI drift warnings: {warnings:?}"
        );
    }

    #[test]
    fn cli_drift_catches_invalid_commands_after_global_flags() {
        let raw = r#"---
id: global-flags-check
name: Global Flags Check
description: Verify CLI drift catches bad commands behind --json and --format.
triggers:
  - cli
---
# Valid
- `neomind --json device list`
- `neomind --format json rule list`
# Invalid
- `neomind --json fake-domain list`
- `neomind --format json device bogus`
"#;
        let skill = parse_skill(raw).unwrap();
        let warnings = lint_user_skill(&skill);
        assert_eq!(warnings.len(), 2, "got warnings: {warnings:?}");
        assert!(warnings.iter().any(|w| w.contains("fake-domain")));
        assert!(warnings.iter().any(|w| w.contains("device bogus")));
    }

    #[test]
    fn prose_aliases_level3_and_mixed_placeholder_ip_checks() {
        let raw = r#"---
id: mixed-checks
name: Mixed Checks
description: Ensure prose and aliases pass while bad level-3 and raw IPs still warn.
triggers: [device]
---
# Workflow
使用 neomind 查看所有设备与规则状态（纯文字说明不应误报）。
1. Valid alias & level-3: `neomind extension info demo` and `neomind device types list`
2. Parameterized device: `neomind device get <device_id>`
3. Bad level-3: `neomind device types bogus`
4. Hardcoded IP despite placeholder above: `ping 192.168.10.50`
"#;
        let skill = parse_skill(raw).unwrap();
        let warnings = lint_user_skill(&skill);
        assert!(
            !warnings.iter().any(|w| w.contains("查看所有设备")),
            "prose false positive: {warnings:?}"
        );
        assert!(
            !warnings.iter().any(|w| w.contains("extension info")),
            "alias false positive: {warnings:?}"
        );
        assert!(
            warnings.iter().any(|w| w.contains("device types bogus")),
            "missed L3 check: {warnings:?}"
        );
        assert!(
            warnings.iter().any(|w| w.contains("IPv4")),
            "placeholder bypassed IP check: {warnings:?}"
        );
    }

    #[test]
    fn round2_markdown_prose_non_shell_fences_and_cidr_no_false_positives() {
        let raw = r#"---
id: clean-markdown
name: Clean Markdown Skill
description: Ensure markdown lists, prose, non-shell blocks, and CIDRs do not false-positive.
triggers: [network]
---
# Workflow
neomind is an edge platform for IoT triage.
    - Use neomind to inspect devices carefully.
Always pass --token or --api-key from environment variables.
Subnet CIDR 192.168.0.0/16 or replace <ip_address> (e.g. 192.168.1.10).

```json
{"note": "Use neomind for monitoring"}
```

```bash
# Use neomind to check host health
grep neomind /var/log/syslog
neomind rule create --name "check neomind status" --metric temp --operator greater_than --threshold 30
```
"#;
        let skill = parse_skill(raw).unwrap();
        let warnings = lint_user_skill(&skill);
        assert!(
            warnings.is_empty(),
            "unexpected false positives: {warnings:?}"
        );

        let bad_double_tick = parse_skill("---\nid: dt\nname: DT\ndescription: Checks double backtick spans cleanly.\n---\nRun ``neomind fake list`` now.").unwrap();
        assert!(
            lint_user_skill(&bad_double_tick)
                .iter()
                .any(|w| w.contains("unknown domain `fake`")),
            "double-backtick inline span bypassed cli drift check"
        );

        let raw_http_ip = parse_skill("---\nid: ip1\nname: IP1\ndescription: Checks private URL IP.\n---\nCall `curl http://192.168.1.55:9375/api/health`.").unwrap();
        assert!(
            lint_user_skill(&raw_http_ip)
                .iter()
                .any(|w| w.contains("private IPv4")),
            "expected private IPv4 warning for URL with port/path"
        );

        let raw_mqtt_ip = parse_skill("---\nid: ip2\nname: IP2\ndescription: Checks MQTT URI IP.\n---\nRun `mosquitto_sub -L mqtt://user:<pass>@192.168.1.20:1883/topic`.").unwrap();
        assert!(
            lint_user_skill(&raw_mqtt_ip)
                .iter()
                .any(|w| w.contains("private IPv4")),
            "expected private IPv4 warning for userinfo@host URI"
        );

        let cidr_ok = parse_skill("---\nid: ip3\nname: IP3\ndescription: Checks CIDR range allowlist.\n---\nSubnet `192.168.0.0/16` is reserved.").unwrap();
        assert!(
            !lint_user_skill(&cidr_ok)
                .iter()
                .any(|w| w.contains("private IPv4")),
            "CIDR range should not trigger private IPv4 warning"
        );

        // Info-string attributes & tilde fences still get CLI drift checked.
        let fenced_attr = parse_skill("---\nid: fa\nname: FA\ndescription: Checks fenced bash attributes.\n---\n```bash title=\"example\"\nneomind fake cmd\n```").unwrap();
        assert!(
            lint_user_skill(&fenced_attr)
                .iter()
                .any(|w| w.contains("unknown domain `fake`"))
        );
        let tilde_fence = parse_skill("---\nid: tf\nname: TF\ndescription: Checks tilde fence.\n---\n~~~sh\nneomind fake cmd\n~~~").unwrap();
        assert!(
            lint_user_skill(&tilde_fence)
                .iter()
                .any(|w| w.contains("unknown domain `fake`"))
        );

        // Raw NeoMind key / PEM / backtick secret must fail leak check even when delimited.
        assert!(has_raw_secret_leak(
            "Use `nmk_0123456789abcdef0123456789abcdef`"
        ));
        assert!(has_raw_secret_leak("Run `sshpass -p MySecret123 ssh host`"));
        assert!(!has_raw_secret_leak("pass --token , then check"));
    }

    #[test]
    fn validate_user_skill_emits_structured_codes_and_severities() {
        let empty =
            parse_skill("---\nid: s0\nname: S0\ndescription: Empty body test\n---\n").unwrap();
        let e_issues = validate_user_skill(&empty);
        assert!(
            e_issues
                .iter()
                .any(|i| i.code == "BODY_EMPTY" && i.severity == "error"),
            "expected BODY_EMPTY error, got: {e_issues:?}"
        );
        assert!(
            !e_issues.iter().any(|i| i.code == "BODY_TOO_SHORT"),
            "empty body should report BODY_EMPTY error, not BODY_TOO_SHORT warning: {e_issues:?}"
        );

        let short = parse_skill("---\nid: s1\nname: S1\n---\nhi").unwrap();
        let issues = validate_user_skill(&short);
        assert!(
            issues
                .iter()
                .any(|i| i.code == "BODY_TOO_SHORT" && i.severity == "warning")
        );
        assert!(
            issues
                .iter()
                .any(|i| i.code == "LOW_DISCOVERABILITY" && i.severity == "warning")
        );

        let secret = parse_skill("---\nid: s2\nname: S2\ndescription: Secret leak check guide\n---\nRun `neomind dashboard-management list` --token tok_live_secret_value_12345").unwrap();
        let s_issues = validate_user_skill(&secret);
        assert!(
            s_issues
                .iter()
                .any(|i| i.code == "CLI_DRIFT" && i.severity == "warning")
        );
        assert!(
            s_issues
                .iter()
                .any(|i| i.code == "SECRET_LEAK" && i.severity == "error")
        );

        let clean = parse_skill("---\nid: s3\nname: S3\ndescription: Verify devices safely.\ntriggers: [device]\n---\nRun `neomind device list` to confirm devices are online.").unwrap();
        assert!(validate_user_skill(&clean).is_empty());
    }

    #[test]
    fn cli_drift_skips_pitfalls_to_avoid_but_flags_steps_section() {
        let pitfalls_only = parse_skill(
            r#"---
id: p1
name: P1
description: Valid device onboarding flow with pitfall anti-examples.
triggers: [device, webhook]
---
## Steps
1. Run `neomind device create --name <device_name> --adapter-type webhook`

## Pitfalls to Avoid
- Avoid `neomind write-metric <device_name>` (unknown subcommand)

## Verification
- Confirm with `neomind device get <device_name>`
"#,
        )
        .unwrap();
        assert!(
            validate_user_skill(&pitfalls_only).is_empty(),
            "anti-example in Pitfalls to Avoid must not raise CLI_DRIFT"
        );

        let steps_bad = parse_skill(
            r#"---
id: p2
name: P2
description: Invalid command inside Steps section.
triggers: [device, webhook]
---
## Steps
1. Run `neomind write-metric <device_name>`
"#,
        )
        .unwrap();
        let issues = validate_user_skill(&steps_bad);
        assert!(
            issues.iter().any(|i| i.code == "CLI_DRIFT"),
            "invalid command inside ## Steps must still trigger CLI_DRIFT"
        );

        let sandbox_path = parse_skill(
            r#"---
id: p3
name: P3
description: References sandbox directory containing neomind Application Support.
triggers: [coldroom]
---
## Steps
1. Read policy from `/content/sandboxes/w1/neomind Application Support/ops_policy.yaml`.
2. Run `neomind device list`.
"#,
        )
        .unwrap();
        assert!(
            !validate_user_skill(&sandbox_path)
                .iter()
                .any(|i| i.code == "CLI_DRIFT"),
            "directory path `.../neomind Application Support` must not trigger CLI_DRIFT"
        );
    }
}

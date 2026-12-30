//! Lightweight optimal-path trajectory distillation & secret redaction for user skill authoring.

use std::collections::{HashMap, HashSet};
use std::sync::OnceLock;

use regex::{Captures, Regex};
use serde_json::Value;

use crate::agent::task_continuity::{OperationRecord, OperationStatus};
use crate::agent::types::AgentMessage;

/// Maximum formatted prompt length (chars) injected into the system prompt.
pub const MAX_DISTILL_PROMPT_CHARS: usize = 2800;

const MAX_VERIFIED_STEPS: usize = 12;
const MAX_PITFALLS: usize = 6;

/// One verified non-noise step from the session that contributed to success.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DistilledStep {
    pub tool: String,
    pub command_or_action: String,
    pub outcome_note: String,
    #[doc(hidden)]
    pub is_mutating: bool,
}

/// One failed attempt or dead end observed during the session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DistilledPitfall {
    pub tool: String,
    pub attempted: String,
    pub reason: String,
}

/// Clean trajectory summary distilled from raw session history.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SessionTrajectory {
    pub verified_steps: Vec<DistilledStep>,
    pub pitfalls: Vec<DistilledPitfall>,
    pub consulted_skills: Vec<String>,
    pub total_raw_tool_calls: usize,
}

fn contains_ascii_word(lower: &str, word: &str) -> bool {
    let mut start = 0usize;
    while let Some(rel) = lower[start..].find(word) {
        let idx = start + rel;
        let before_ok = idx == 0 || !lower.as_bytes()[idx - 1].is_ascii_alphanumeric();
        let end = idx + word.len();
        let after_ok = end == lower.len() || !lower.as_bytes()[end].is_ascii_alphanumeric();
        if before_ok && after_ok {
            return true;
        }
        start = idx + 1;
    }
    false
}

/// Return `true` only when the user explicitly asks to create, write, update,
/// save, summarize, or distill a reusable **Skill** (never an AI Agent, extension,
/// skill list/load/delete query, or a replay request following an existing skill).
pub fn is_skill_authoring_request(user_message: &str) -> bool {
    let trimmed = user_message.trim();
    if trimmed.is_empty() {
        return false;
    }
    let lower = trimmed.to_lowercase();
    if lower.starts_with("/create-skill") {
        return true;
    }
    if !(lower.contains("skill") || trimmed.contains("技能")) {
        return false;
    }

    const CLAUSE_DELIMS: &[char] = &['，', ',', '。', '.', '；', ';', '！', '!', '？', '?', '\n'];
    const ZH_NEGATIONS: &[&str] = &[
        "不要",
        "不用",
        "别",
        "无需",
        "不需要",
        "不是",
        "不必",
        "切勿",
    ];
    const EN_NEGATIONS: &[&str] = &[
        "don't ",
        "dont ",
        "do not ",
        "never ",
        "not ",
        "without ",
        "no need to ",
        "stop ",
    ];
    const ZH_OTHER_RESOURCES: &[&str] = &[
        "设备",
        "规则",
        "代理",
        "智能体",
        "扩展",
        "插件",
        "仪表盘",
        "转换",
        "消息",
        "通道",
        "连接器",
        "推送",
    ];
    const EN_OTHER_RESOURCES: &[&str] = &[
        "device",
        "rule",
        "agent",
        "extension",
        "plugin",
        "dashboard",
        "transform",
        "message",
        "channel",
        "connector",
        "push",
    ];

    let has_zh_negation_in_clause_prefix = |prefix: &str| -> bool {
        let clause_before = prefix.rsplit(CLAUSE_DELIMS).next().unwrap_or(prefix);
        ZH_NEGATIONS.iter().any(|neg| clause_before.contains(neg))
    };
    let has_en_negation_in_clause_prefix = |prefix: &str| -> bool {
        let clause_before = prefix.rsplit(CLAUSE_DELIMS).next().unwrap_or(prefix);
        EN_NEGATIONS.iter().any(|neg| clause_before.contains(neg))
    };

    let has_transform_phrase = [
        "distill",
        "turn this into",
        "turn it into",
        "save as a skill",
        "save as skill",
        "into a skill",
        "into a custom skill",
        "into a reusable",
        "提炼",
        "沉淀",
        "保存为技能",
        "保存为一个技能",
        "保存成技能",
        "保存成一个技能",
        "总结为技能",
        "总结为一个技能",
        "总结成技能",
        "总结成一个技能",
        "整理为技能",
        "整理成技能",
        "整理成一个技能",
    ]
    .iter()
    .any(|p| {
        if p.is_ascii() {
            lower
                .match_indices(p)
                .any(|(pos, _)| !has_en_negation_in_clause_prefix(&lower[..pos]))
        } else {
            trimmed
                .match_indices(p)
                .any(|(pos, _)| !has_zh_negation_in_clause_prefix(&trimmed[..pos]))
        }
    });
    if has_transform_phrase {
        return true;
    }

    let zh_verb_matches_skill_intent = |verbs: &[&str], require_skill_after: bool| -> bool {
        verbs.iter().any(|v| {
            trimmed.match_indices(v).any(|(pos, _)| {
                // Reject negated phrases like "不用创建技能，帮我创建规则".
                let before = &trimmed[..pos];
                let before_clause = before.rsplit(CLAUSE_DELIMS).next().unwrap_or(before);
                if ZH_NEGATIONS.iter().any(|neg| before_clause.contains(neg)) {
                    return false;
                }
                let after = &trimmed[pos + v.len()..];
                let clause = after.split(CLAUSE_DELIMS).next().unwrap_or(after);
                if let Some(idx) = clause.find("技能") {
                    let between = &clause[..idx];
                    if require_skill_after && between.chars().count() > 24 {
                        return false;
                    }
                    // Allow topic modifiers directly naming a skill ("编写一个规则调试技能"),
                    // while rejecting other-resource creation referencing a skill
                    // ("创建一个设备并参考设备管理技能" / "新建定时代理按照巡检技能执行").
                    let creates_other_with_skill_ref = [
                        "参考", "按照", "根据", "依据", "使用", "调用", "复用", "并", "然后",
                    ]
                    .iter()
                    .any(|r| between.contains(r) || clause.contains(r))
                        && ZH_OTHER_RESOURCES.iter().any(|res| between.contains(res));
                    !creates_other_with_skill_ref
                } else if require_skill_after {
                    false
                } else {
                    // Without "技能" after the verb, require "技能" in the same clause
                    // (e.g. "把这个技能更新一下") so prior clauses like
                    // "先加载规则管理技能，然后创建一条高温告警规则" cannot bleed across,
                    // and reject when the verb's object is another platform resource.
                    before_clause.contains("技能")
                        && !ZH_OTHER_RESOURCES.iter().any(|res| clause.contains(res))
                }
            })
        })
    };
    let has_zh_create_skill_clause = zh_verb_matches_skill_intent(
        &[
            "写一个",
            "写个",
            "编写一个",
            "编写",
            "创建一个",
            "创建",
            "新建一个",
            "新建",
            "做一个",
        ],
        true,
    );
    let has_en_create_skill_clause = [
        "create a skill",
        "create a custom skill",
        "create a new skill",
        "write a skill",
        "write a custom skill",
        "write a new skill",
        "author a skill",
        "author a custom skill",
        "new skill",
        "build a skill",
        "build a custom skill",
        "draft a skill",
        "save a skill",
    ]
    .iter()
    .any(|p| {
        lower
            .match_indices(p)
            .any(|(pos, _)| !has_en_negation_in_clause_prefix(&lower[..pos]))
    });
    let has_explicit_skill_object = has_en_create_skill_clause || has_zh_create_skill_clause;

    const SKILL_NON_CREATE_EXCLUDED: &[&str] = &[
        "列出技能",
        "list skills",
        "删除技能",
        "delete skill",
        "remove skill",
        "查看技能",
        "load skill",
        "加载技能",
    ];
    if !has_explicit_skill_object
        && SKILL_NON_CREATE_EXCLUDED
            .iter()
            .any(|ex| lower.contains(ex) || trimmed.contains(ex))
    {
        return false;
    }

    const OTHER_RESOURCE_EXCLUDED: &[&str] = &[
        "install extension",
        "create extension",
        "build extension",
        "write an extension",
        "develop extension",
        "安装扩展",
        "创建扩展",
        "开发扩展",
        "编写扩展",
        "安装插件",
        "创建插件",
        "开发插件",
        "编写插件",
        "ai agent",
        "定时agent",
        "定时代理",
    ];
    if !has_explicit_skill_object
        && OTHER_RESOURCE_EXCLUDED
            .iter()
            .any(|ex| lower.contains(ex) || trimmed.contains(ex))
    {
        return false;
    }

    let mut head_en = lower.as_str();
    let mut head_zh = trimmed;
    loop {
        let prev = (head_en, head_zh);
        for p in ["please ", "could you ", "can you ", "kindly "] {
            if let Some(rest) = head_en.strip_prefix(p) {
                head_en = rest.trim_start();
            }
        }
        for p in ["请你", "请帮我", "请", "麻烦帮我", "麻烦", "帮我"] {
            if let Some(rest) = head_zh.strip_prefix(p) {
                head_zh = rest.trim_start();
            }
        }
        if (head_en, head_zh) == prev {
            break;
        }
    }

    let is_replay = ["following ", "using ", "use the ", "use our ", "apply the "]
        .iter()
        .any(|p| head_en.starts_with(p))
        || ["按照", "使用", "用你刚才", "用刚才", "根据"]
            .iter()
            .any(|p| head_zh.starts_with(p));
    if is_replay {
        return false;
    }

    if has_explicit_skill_object {
        return true;
    }

    let en_verb = lower
        .split(CLAUSE_DELIMS)
        .flat_map(|c| c.split(" and "))
        .flat_map(|c| c.split(" then "))
        .any(|clause| {
            if !clause.contains("skill") {
                return false;
            }
            [
                "create", "write", "author", "build", "make", "save", "update", "publish", "draft",
                "record", "turn",
            ]
            .iter()
            .any(|v| {
                clause.match_indices(v).any(|(pos, _)| {
                    let before_ok = pos == 0 || !clause.as_bytes()[pos - 1].is_ascii_alphanumeric();
                    let end = pos + v.len();
                    let after_ok =
                        end == clause.len() || !clause.as_bytes()[end].is_ascii_alphanumeric();
                    if !(before_ok && after_ok) {
                        return false;
                    }
                    if has_en_negation_in_clause_prefix(&clause[..pos]) {
                        return false;
                    }
                    let after_verb = &clause[end..];
                    match after_verb.find("skill") {
                        Some(idx) => {
                            let between = &after_verb[..idx];
                            // Allow "create a rule debugging skill", reject
                            // "create a rule using the rule-management skill".
                            let refs_skill =
                                ["using ", "with ", "following ", "based on ", "per ", "via "]
                                    .iter()
                                    .any(|r| between.contains(r));
                            !(refs_skill
                                && EN_OTHER_RESOURCES
                                    .iter()
                                    .any(|res| contains_ascii_word(between, res)))
                        }
                        None => !EN_OTHER_RESOURCES
                            .iter()
                            .any(|res| contains_ascii_word(after_verb, res)),
                    }
                })
            })
        });
    let zh_verb = zh_verb_matches_skill_intent(
        &[
            "创建",
            "编写",
            "新建",
            "写一个",
            "写个",
            "保存",
            "生成",
            "更新",
            "整理",
        ],
        false,
    );
    en_verb || zh_verb
}

pub(crate) fn is_placeholder_token(tok: &str) -> bool {
    let t = tok.trim().trim_matches(|c| matches!(c, '"' | '\'' | '\\'));
    if t.is_empty() {
        return true;
    }
    if let Some(inner) = t.strip_prefix('<').and_then(|s| s.strip_suffix('>')) {
        return !inner.is_empty() && !inner.contains('<') && !inner.contains('>');
    }
    if let Some(inner) = t.strip_prefix('{').and_then(|s| s.strip_suffix('}')) {
        return !inner.is_empty() && !inner.contains('{') && !inner.contains('}');
    }
    if let Some(var_part) = t.strip_prefix('$') {
        let name = var_part
            .strip_prefix('{')
            .and_then(|s| s.strip_suffix('}'))
            .unwrap_or(var_part);
        let mut chars = name.chars();
        return chars
            .next()
            .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
            && chars.all(|c| c.is_ascii_alphanumeric() || c == '_');
    }
    let lower = t.to_ascii_lowercase();
    matches!(
        lower.as_str(),
        "[redacted]" | "redacted" | "changeme" | "placeholder" | "example" | "dummy"
    ) || lower.starts_with("your_")
        || lower.starts_with("replace_")
        || t.chars().all(|c| matches!(c, 'x' | 'X' | '*'))
}

fn is_harmless_secret_literal(raw: &str) -> bool {
    let t = raw.trim().trim_matches(|c| matches!(c, '"' | '\'' | '`'));
    if t.is_empty()
        || t.starts_with('-')
        || is_placeholder_token(t)
        || t.chars().all(|c| matches!(c, ',' | ';' | '.' | ':' | ')'))
    {
        return true;
    }
    matches!(
        t.to_ascii_lowercase().as_str(),
        "or" | "and"
            | "from"
            | "via"
            | "with"
            | "using"
            | "in"
            | "on"
            | "to"
            | "for"
            | "the"
            | "a"
            | "an"
            | "as"
            | "flag"
            | "value"
            | "env"
            | "environment"
            | "string"
            | "true"
            | "false"
            | "null"
            | "none"
            | "token"
            | "auth"
            | "header"
            | "scheme"
            | "credential"
            | "credentials"
    )
}

fn redact_preserving_quotes(raw_val: &str) -> &'static str {
    if raw_val.starts_with('"') && raw_val.ends_with('"') && raw_val.len() >= 2 {
        "\"<REDACTED>\""
    } else if raw_val.starts_with('\'') && raw_val.ends_with('\'') && raw_val.len() >= 2 {
        "'<REDACTED>'"
    } else {
        "<REDACTED>"
    }
}

/// Redact hardcoded credentials/tokens while preserving placeholders like `<PASS>` or `${TOKEN}`.
pub fn redact_secrets(input: &str) -> String {
    static RULES: OnceLock<(
        Regex, // URL userinfo: scheme://user:pass@
        Regex, // CLI secret flags: --password X, -p X, --token=X
        Regex, // KV/JSON secret pairs
        Regex, // Auth headers (Bearer / Basic)
        Regex, // PEM private keys
        Regex, // Prefixed provider keys
    )> = OnceLock::new();

    let (url_re, flag_re, kv_re, auth_re, pem_re, pref_re) = RULES.get_or_init(|| {
        (
            Regex::new(
                r"(?i)((?:https?|mqtts?|ws|wss|rtsp|amqps?|rediss?|ftps?|sftp|postgres|postgresql|mysql)://)([^:/\s@]+):([^@\s/]+)@",
            )
            .expect("url secret regex"),
            Regex::new(
                r#"((?i:--(?:password|passwd|pass|token|api[-_]?key|secret|auth[-_]?token|client[-_]?secret|access[-_]?token|refresh[-_]?token|private[-_]?key))(?:\s+|=)|(?:sshpass\s+-p|mysql\b[^\n;|&]*\s+-p|mosquitto_(?:pub|sub)\b[^\n;|&]*\s+-P)\s*)(\$\{[^}]+\}|"(?:\\.|[^"\\])*"|'(?:\\.|[^'\\])*'|[^\s"';|&]+)"#,
            )
            .expect("cli flag secret regex"),
            Regex::new(
                r#"(?i)((?:\b|[_-])"?(?:password|passwd|pwd|secret|token|api[_-]?key|access_token|refresh_token|client_secret)"?\s*[:=]\s*)(\$\{[^}]+\}|"(?:\\.|[^"\\])*"|'(?:\\.|[^'\\])*'|[^\s"`',;}\)]+)"#,
            )
            .expect("kv secret regex"),
            Regex::new(
                r#"(?i)("?authorization"?\s*[:=]\s*"?(?:bearer|basic)\s+|bearer\s+)(\$\{[^}]+\}|[^\s'"`}\)]+)"#,
            )
            .expect("auth scheme regex"),
            Regex::new(
                r"(?s)-----BEGIN [A-Z0-9 -]*PRIVATE KEY-----.*?-----END [A-Z0-9 -]*PRIVATE KEY-----",
            )
            .expect("pem regex"),
            Regex::new(
                r"\b(nmk_[0-9A-Za-z_]{12,}|sk-[A-Za-z0-9_-]{16,}|gh[po]_[A-Za-z0-9]{20,}|glpat-[A-Za-z0-9_-]{16,}|xox[baprs]-[A-Za-z0-9-]{12,}|AIza[0-9A-Za-z_-]{20,})\b",
            )
            .expect("prefixed secret regex"),
        )
    });

    let out = pem_re.replace_all(input, "[REDACTED_PEM]");
    let out = url_re.replace_all(&out, |caps: &Captures| {
        if is_placeholder_token(&caps[3]) {
            caps[0].to_string()
        } else {
            format!("{}{}:<REDACTED>@", &caps[1], &caps[2])
        }
    });
    let out = flag_re.replace_all(&out, |caps: &Captures| {
        if is_harmless_secret_literal(&caps[2]) {
            caps[0].to_string()
        } else {
            format!("{}{}", &caps[1], redact_preserving_quotes(&caps[2]))
        }
    });
    let out = kv_re.replace_all(&out, |caps: &Captures| {
        let key = caps[1]
            .trim_end_matches(|c: char| c.is_whitespace() || matches!(c, ':' | '=' | '"' | '\''))
            .trim_start_matches(['"', '\'']);
        let val_unquoted = caps[2].trim_matches(['"', '\'']);
        let is_shell_pwd =
            key == "PWD" || (key.eq_ignore_ascii_case("pwd") && val_unquoted.starts_with('/'));
        if is_shell_pwd || is_harmless_secret_literal(&caps[2]) {
            caps[0].to_string()
        } else {
            format!("{}{}", &caps[1], redact_preserving_quotes(&caps[2]))
        }
    });
    let out = auth_re.replace_all(&out, |caps: &Captures| {
        if is_harmless_secret_literal(&caps[2]) {
            caps[0].to_string()
        } else {
            format!("{}<REDACTED>", &caps[1])
        }
    });
    pref_re
        .replace_all(&out, |caps: &Captures| {
            if is_placeholder_token(&caps[1]) {
                caps[0].to_string()
            } else {
                "<REDACTED>".to_string()
            }
        })
        .into_owned()
}

fn truncate_chars(s: &str, max: usize) -> String {
    let mut it = s.chars();
    let head: String = it.by_ref().take(max).collect();
    if it.next().is_some() {
        format!("{head}…")
    } else {
        head
    }
}

fn command_is_mutating(tool: &str, cmd: &str) -> bool {
    if matches!(tool, "file_write" | "file_edit" | "image_edit") {
        return true;
    }
    if tool != "shell" {
        return false;
    }
    !crate::toolkit::shell::classify_shell_capability(cmd).read_only
}

fn summarize_tool_action(name: &str, args: &Value) -> String {
    if name == "shell" {
        return args
            .get("command")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .trim()
            .to_string();
    }
    serde_json::to_string(args).unwrap_or_default()
}

fn extract_tool_outcome_note(result: &Value) -> (bool, String) {
    if let Some(err) = result.get("error").and_then(|v| v.as_str())
        && !err.trim().is_empty()
    {
        return (false, err.trim().to_string());
    }
    let stderr_str = result
        .get("stderr")
        .or_else(|| result.pointer("/data/stderr"))
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let stdout_str = result
        .get("stdout")
        .or_else(|| result.pointer("/data/stdout"))
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty());
    if result.get("timed_out").and_then(|v| v.as_bool()) == Some(true) {
        let msg = stderr_str.or(stdout_str).unwrap_or("command timed out");
        return (false, msg.to_string());
    }
    if let Some(code_val) = result.get("exit_code")
        && code_val.as_i64() != Some(0)
    {
        let msg = stderr_str.or(stdout_str).unwrap_or("command failed");
        return (false, msg.to_string());
    }
    if result.get("success").and_then(|v| v.as_bool()) == Some(false) {
        let msg = stderr_str
            .or_else(|| {
                result
                    .get("message")
                    .and_then(|v| v.as_str())
                    .map(str::trim)
            })
            .unwrap_or("command failed");
        return (false, msg.to_string());
    }
    if let Some(out_s) = stdout_str
        && out_s.starts_with('{')
        && let Ok(parsed) = serde_json::from_str::<Value>(out_s)
        && parsed.get("success").and_then(|v| v.as_bool()) == Some(false)
    {
        let msg = parsed
            .get("error")
            .or_else(|| parsed.get("message"))
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .or(stderr_str)
            .unwrap_or("command failed");
        return (false, msg.to_string());
    }
    let note = stdout_str
        .or_else(|| {
            result
                .get("message")
                .and_then(|v| v.as_str())
                .map(str::trim)
        })
        .unwrap_or("");
    (true, note.lines().next().unwrap_or("").trim().to_string())
}

/// Distill a chronological, secret-redacted trajectory from uncompacted history & ledger ops.
pub fn distill_session_trajectory(
    history: &[AgentMessage],
    ops: &[OperationRecord],
) -> SessionTrajectory {
    let mut verified_steps = Vec::new();
    let mut pitfalls = Vec::new();
    let mut consulted_skills = Vec::new();
    let mut seen_steps: HashSet<(String, String)> = HashSet::new();
    let mut seen_pitfalls: HashSet<(String, String)> = HashSet::new();
    let mut total_raw_tool_calls = 0usize;
    let tool_msg_results: HashMap<&str, Value> = history
        .iter()
        .filter(|m| m.role == "tool")
        .filter_map(|m| {
            let id = m.tool_call_id.as_deref()?;
            let trimmed = m.content.trim();
            if trimmed.is_empty() {
                return None;
            }
            let val = serde_json::from_str::<Value>(trimmed)
                .unwrap_or_else(|_| serde_json::json!({ "stdout": trimmed }));
            Some((id, val))
        })
        .collect();

    for msg in history {
        if msg.role != "assistant" {
            continue;
        }
        let Some(calls) = &msg.tool_calls else {
            continue;
        };
        for tc in calls {
            total_raw_tool_calls += 1;
            let tool = tc.name.clone();
            if tool == "skill"
                && tc.arguments.get("action").and_then(|v| v.as_str()) == Some("load")
                && let Some(id) = tc.arguments.get("id").and_then(|v| v.as_str())
                && !consulted_skills.iter().any(|s| s == id)
            {
                consulted_skills.push(id.to_string());
            }
            let raw_action = summarize_tool_action(&tool, &tc.arguments);
            let is_mutating = command_is_mutating(&tool, &raw_action);
            let action = redact_secrets(&raw_action);
            if action.is_empty() {
                continue;
            }
            let Some(res) = tc
                .result
                .as_ref()
                .or_else(|| tool_msg_results.get(tc.id.as_str()))
            else {
                continue;
            };
            let (ok, note) = extract_tool_outcome_note(res);
            let note = redact_secrets(&note);
            if ok {
                if verified_steps.len() < MAX_VERIFIED_STEPS
                    && seen_steps.insert((tool.clone(), action.clone()))
                {
                    verified_steps.push(DistilledStep {
                        tool,
                        command_or_action: action,
                        outcome_note: truncate_chars(&note, 80),
                        is_mutating,
                    });
                }
            } else if pitfalls.len() < MAX_PITFALLS
                && seen_pitfalls.insert((tool.clone(), action.clone()))
            {
                pitfalls.push(DistilledPitfall {
                    tool,
                    attempted: truncate_chars(&action, 120),
                    reason: truncate_chars(&note, 100),
                });
            }
        }
    }

    // Supplement with terminal op-ledger records if history was compacted away.
    for op in ops {
        let raw_action = serde_json::from_str::<Value>(&op.arguments)
            .map(|v| summarize_tool_action(&op.tool_name, &v))
            .unwrap_or_else(|_| op.arguments.trim().to_string());
        let raw_trimmed = raw_action.trim();
        let cmd = redact_secrets(raw_trimmed);
        if cmd.is_empty() {
            continue;
        }
        let summary_opt = op
            .result
            .as_ref()
            .map(|r| r.summary.as_str())
            .filter(|s| !s.trim().is_empty());
        match op.status {
            OperationStatus::Succeeded => {
                if verified_steps.len() < MAX_VERIFIED_STEPS
                    && seen_steps.insert((op.tool_name.clone(), cmd.clone()))
                {
                    let is_mutating = command_is_mutating(&op.tool_name, raw_trimmed);
                    verified_steps.push(DistilledStep {
                        tool: op.tool_name.clone(),
                        command_or_action: cmd,
                        outcome_note: summary_opt
                            .map(|s| truncate_chars(&redact_secrets(s), 80))
                            .unwrap_or_default(),
                        is_mutating,
                    });
                }
            }
            OperationStatus::Failed | OperationStatus::Rejected => {
                if pitfalls.len() < MAX_PITFALLS
                    && seen_pitfalls.insert((op.tool_name.clone(), cmd.clone()))
                {
                    pitfalls.push(DistilledPitfall {
                        tool: op.tool_name.clone(),
                        attempted: truncate_chars(&cmd, 120),
                        reason: summary_opt
                            .map(|s| truncate_chars(&redact_secrets(s), 100))
                            .unwrap_or_else(|| "failed".into()),
                    });
                }
            }
            _ => {}
        }
    }

    SessionTrajectory {
        verified_steps,
        pitfalls,
        consulted_skills,
        total_raw_tool_calls,
    }
}

/// Format a distilled session trajectory into a compact prompt section (`<= 2800` chars).
pub fn format_skill_distill_prompt(trajectory: &SessionTrajectory) -> String {
    let mut out = String::from("## Skill Authoring & Trajectory Summary\n");
    if !trajectory.consulted_skills.is_empty() {
        out.push_str(&format!(
            "Consulted guides: {}\n",
            trajectory.consulted_skills.join(", ")
        ));
    }
    if !trajectory.verified_steps.is_empty() {
        out.push_str("\n### Verified Steps (secrets redacted; parameterize concrete IDs/URLs)\n");
        for (i, step) in trajectory.verified_steps.iter().enumerate() {
            let cmd = truncate_chars(&step.command_or_action, 140);
            if step.outcome_note.is_empty() {
                out.push_str(&format!("{}. [{}] `{}`\n", i + 1, step.tool, cmd));
            } else {
                out.push_str(&format!(
                    "{}. [{}] `{}` -> {}\n",
                    i + 1,
                    step.tool,
                    cmd,
                    truncate_chars(&step.outcome_note, 60)
                ));
            }
        }
    }
    if !trajectory.pitfalls.is_empty() {
        out.push_str("\n### Pitfalls to Avoid\n");
        for pf in &trajectory.pitfalls {
            out.push_str(&format!(
                "- [{}] `{}` ({})\n",
                pf.tool, pf.attempted, pf.reason
            ));
        }
    }
    if out.chars().count() > MAX_DISTILL_PROMPT_CHARS {
        truncate_chars(&out, MAX_DISTILL_PROMPT_CHARS)
    } else {
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_skill_authoring_without_matching_replay_or_list() {
        assert!(is_skill_authoring_request(
            "Distill this session into a reusable skill"
        ));
        assert!(is_skill_authoring_request("帮我把这次排查沉淀成一个技能"));
        assert!(is_skill_authoring_request("帮我编写一个规则调试技能"));
        assert!(is_skill_authoring_request(
            "帮我把安装扩展的流程沉淀成一个技能"
        ));
        assert!(is_skill_authoring_request("帮我写一个用于安装扩展的技能"));
        assert!(is_skill_authoring_request("帮我写一个用于安装扩展的技能。"));
        assert!(is_skill_authoring_request("帮我写一个用于安装扩展的技能吧"));
        assert!(is_skill_authoring_request("帮我写一个技能，用来安装扩展"));
        assert!(is_skill_authoring_request("新建一个技能用于定时代理调试"));
        assert!(is_skill_authoring_request(
            "create a custom skill to install extension"
        ));
        assert!(is_skill_authoring_request(
            "先查看技能列表，再创建一个新技能"
        ));
        assert!(is_skill_authoring_request(
            "删除技能 old-a，再新建一个技能 new-a"
        ));
        assert!(is_skill_authoring_request(
            "write a skill for ai agent debugging"
        ));
        assert!(!is_skill_authoring_request(
            "按照刚才的技能把这批设备数据总结成报告"
        ));
        assert!(!is_skill_authoring_request(
            "使用天气技能查询后保存为 JSON 文件"
        ));
        assert!(!is_skill_authoring_request("列出所有技能"));
        assert!(!is_skill_authoring_request("list skills"));
        assert!(!is_skill_authoring_request("删除技能 old-guide"));
        assert!(!is_skill_authoring_request("创建一个定时agent每天巡检温度"));
        assert!(!is_skill_authoring_request("帮我写一个天气扩展插件"));
        assert!(!is_skill_authoring_request(
            "请按照刚才保存的 Skill 排查设备"
        ));
    }

    #[test]
    fn redact_secrets_scrubs_credentials_and_preserves_placeholders() {
        assert_ne!(
            redact_secrets("curl -H 'Authorization: Bearer secret123456' https://example.com"),
            "curl -H 'Authorization: Bearer secret123456' https://example.com"
        );
        assert_ne!(
            redact_secrets("nmk_0123456789abcdef0123456789abcdef"),
            "nmk_0123456789abcdef0123456789abcdef"
        );
        assert_ne!(
            redact_secrets("sshpass -p MySecret123 ssh host"),
            "sshpass -p MySecret123 ssh host"
        );
        assert_ne!(
            redact_secrets("Run `export MQTT_PASSWORD=supersecret99`"),
            "Run `export MQTT_PASSWORD=supersecret99`"
        );
        assert_ne!(
            redact_secrets("curl -H 'X-API-Key: live_secret_abc'"),
            "curl -H 'X-API-Key: live_secret_abc'"
        );
        assert_eq!(
            redact_secrets("pass --token , then check"),
            "pass --token , then check"
        );
        assert_eq!(
            redact_secrets("mosquitto_sub -L mqtt://user:<pass>@192.168.1.20:1883/topic"),
            "mosquitto_sub -L mqtt://user:<pass>@192.168.1.20:1883/topic"
        );
        assert_eq!(
            redact_secrets("token=${API_TOKEN} password=<MY_PASS>"),
            "token=${API_TOKEN} password=<MY_PASS>"
        );
        // Benign `-p`, `PWD=`, and prose `"Bearer token"` must stay untouched;
        // JSON string values preserve closing quotes.
        assert_eq!(
            redact_secrets(
                "mkdir -p /tmp/a && mosquitto_pub -h 127.0.0.1 -p 1883 && export PWD=/opt/app"
            ),
            "mkdir -p /tmp/a && mosquitto_pub -h 127.0.0.1 -p 1883 && export PWD=/opt/app"
        );
        assert_eq!(
            redact_secrets("Use a Bearer token in the Authorization header"),
            "Use a Bearer token in the Authorization header"
        );
        assert_eq!(
            redact_secrets(r#"{"password":"secret_val"}"#),
            r#"{"password":"<REDACTED>"}"#
        );
        assert_ne!(
            redact_secrets("rtsp://admin:pass123@192.168.1.10:554/stream"),
            "rtsp://admin:pass123@192.168.1.10:554/stream"
        );
        assert_ne!(
            redact_secrets("sk-proj-0123456789abcdefABCDEF --client-secret s3cr3t"),
            "sk-proj-0123456789abcdefABCDEF --client-secret s3cr3t"
        );
        assert_eq!(
            redact_secrets("mysql -u root -pMySecret123 && mkdir -p /tmp/backup"),
            "mysql -u root -p<REDACTED> && mkdir -p /tmp/backup"
        );
        assert_eq!(
            redact_secrets(r#"{"Authorization": "Basic dXNlcjpwYXNz"}"#),
            r#"{"Authorization": "Basic <REDACTED>"}"#
        );
        assert_eq!(
            redact_secrets(r#"neomind connector create --password "my secret pass""#),
            r#"neomind connector create --password "<REDACTED>""#
        );
        assert_eq!(
            redact_secrets(r#"sshpass -p "my secret" ssh host"#),
            r#"sshpass -p "<REDACTED>" ssh host"#
        );
    }

    #[test]
    fn distills_verified_steps_and_pitfalls_and_respects_prompt_cap() {
        let mut msg = AgentMessage::assistant("");
        msg.tool_calls = Some(vec![
            crate::agent::types::ToolCall {
                id: "1".into(),
                name: "shell".into(),
                arguments: serde_json::json!({"command": "neomind device list"}),
                result: Some(
                    serde_json::json!({"exit_code": 0, "stdout": "ok", "stderr": "", "timed_out": false}),
                ),
                round: Some(1),
            },
            crate::agent::types::ToolCall {
                id: "1b".into(),
                name: "shell".into(),
                arguments: serde_json::json!({"command": "neomind device get d1 --token mysecret123"}),
                result: Some(
                    serde_json::json!({"exit_code": 0, "stdout": "ok", "stderr": "", "timed_out": false}),
                ),
                round: Some(1),
            },
            crate::agent::types::ToolCall {
                id: "2".into(),
                name: "shell".into(),
                arguments: serde_json::json!({"command": "neomind device get missing"}),
                result: Some(
                    serde_json::json!({"exit_code": 2, "stdout": "", "stderr": "not found", "timed_out": false}),
                ),
                round: Some(1),
            },
            crate::agent::types::ToolCall {
                id: "3".into(),
                name: "shell".into(),
                arguments: serde_json::json!({"command": "sleep 999"}),
                result: None,
                round: Some(1),
            },
        ]);
        let mut tool_msg = AgentMessage::tool_result(
            "shell",
            r#"{"exit_code":null,"stdout":"","stderr":"","timed_out":true}"#,
        );
        tool_msg.tool_call_id = Some("3".into());
        let traj = distill_session_trajectory(&[msg, tool_msg], &[]);
        assert_eq!(traj.verified_steps.len(), 2);
        assert_eq!(traj.verified_steps[0].outcome_note, "ok");
        assert!(!traj.verified_steps[0].is_mutating);
        assert!(
            traj.verified_steps[1]
                .command_or_action
                .contains("<REDACTED>")
        );
        assert!(
            !traj.verified_steps[1]
                .command_or_action
                .contains("mysecret123")
        );
        assert_eq!(traj.pitfalls.len(), 2);
        assert!(
            traj.pitfalls
                .iter()
                .any(|p| p.attempted == "sleep 999" && p.reason == "command timed out")
        );
        let prompt = format_skill_distill_prompt(&traj);
        assert!(prompt.contains("neomind device list"));
        assert!(prompt.contains("Pitfalls to Avoid"));
        assert!(prompt.chars().count() <= MAX_DISTILL_PROMPT_CHARS);
    }

    #[test]
    fn zh_create_skill_guard_rejects_negations_and_other_resource_refs() {
        assert!(!is_skill_authoring_request(
            "创建一个设备并参考设备管理技能"
        ));
        assert!(!is_skill_authoring_request("不用创建一个技能"));
        assert!(!is_skill_authoring_request("不要新建技能"));
        assert!(!is_skill_authoring_request("不用新建技能，帮我列出技能"));
        assert!(!is_skill_authoring_request(
            "先加载规则管理技能，然后创建一条高温告警规则"
        ));
        assert!(!is_skill_authoring_request(
            "这个技能不好用，帮我创建一个新的温度告警规则"
        ));
        assert!(!is_skill_authoring_request("不要保存为技能，直接创建规则"));
        assert!(!is_skill_authoring_request("无需沉淀成技能"));
        assert!(!is_skill_authoring_request(
            "Load the rule-management skill and create a high-temp alert rule"
        ));
        assert!(!is_skill_authoring_request(
            "Don't create a skill, create a rule instead"
        ));
        assert!(!is_skill_authoring_request("Do not save as a skill"));
        assert!(is_skill_authoring_request("创建一个冷库告警排查技能"));
        assert!(is_skill_authoring_request("把这个冷库排查技能更新一下"));
        assert!(is_skill_authoring_request(
            "Create a custom skill for alerts"
        ));
    }
}

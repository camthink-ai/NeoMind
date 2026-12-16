use std::sync::Arc;

use clap::Parser;
use tokio::sync::RwLock;

use super::cache::{ToolResultCache, is_tool_cacheable};
use super::context::ToolExecutionResult;
use super::resolve::resolve_tool_name;

/// Shared shell deny-list gate for every multimodal execute entry
/// (first pass / list-only continuation / narration nudge). Returns a
/// blocked [`ToolExecutionResult`] when the command is on the catastrophic
/// deny list; `None` means proceed to normal execution.
pub(crate) fn shell_policy_block(
    name: &str,
    arguments: &serde_json::Value,
) -> Option<ToolExecutionResult> {
    if resolve_tool_name(name) != "shell" {
        return None;
    }
    let canonical = crate::agent::task_continuity::canonicalize_tool_arguments(name, arguments);
    let raw_cmd = arguments.get("command").and_then(|v| v.as_str());
    let canon_cmd = canonical.get("command").and_then(|v| v.as_str());
    if canon_cmd.is_some_and(crate::toolkit::shell::has_residual_nested_command_json) {
        return Some(ToolExecutionResult {
            _name: name.to_string(),
            arguments: arguments.clone(),
            result: Err(crate::toolkit::error::ToolError::InvalidArguments(
                "command contains excessively nested JSON".into(),
            )),
            operation_id: None,
            call_id: String::new(),
            duration_ms: 0,
            start_emitted: false,
        });
    }
    let reason = canon_cmd
        .and_then(crate::toolkit::policy::deny_reason)
        .or_else(|| raw_cmd.and_then(crate::toolkit::policy::deny_reason))?;
    tracing::warn!("Multimodal tool call blocked by safety policy: {reason}");
    Some(ToolExecutionResult {
        _name: name.to_string(),
        arguments: arguments.clone(),
        result: Err(crate::toolkit::error::ToolError::Execution(format!(
            "Blocked by safety policy: {reason}"
        ))),
        operation_id: None,
        call_id: String::new(),
        duration_ms: 0,
        start_emitted: false,
    })
}

/// Pull `url` from a JSON object params blob when present.
fn url_from_params_object(params: &serde_json::Value) -> Option<String> {
    let url = params.get("url").and_then(|v| v.as_str())?;
    let trimmed = url.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_string())
    }
}

/// Merge shell structured `params` with CLI `--params`/`-p` + `--param` the
/// same way execute does: host structured params replace CLI `--params`
/// (`inject_structured_json_argv`), then repeatable `--param key=value`
/// overrides (`handlers.rs` Device::Control). Validation must see this value
/// — never prefer a lone `arguments.params.url` that execution will overwrite.
fn merge_device_control_params_for_exec(
    argv: &[String],
    arguments: &serde_json::Value,
) -> Option<serde_json::Value> {
    let structured = arguments.get("params").filter(|v| v.is_object()).cloned();

    // Clap path: same Control surface the dispatcher parses.
    if let Ok(args) = neomind_cli_ops::dispatch::commands::Args::try_parse_from(argv.iter())
        && let neomind_cli_ops::dispatch::commands::Command::Device {
            device_cmd:
                neomind_cli_ops::dispatch::commands::DeviceCommand::Control { params, param, .. },
        } = args.command
    {
        let mut params_json = if let Some(host) = structured {
            host
        } else if let Some(params_str) = params.as_ref() {
            neomind_cli_ops::json_arg::parse_json_arg_str(params_str)
                .unwrap_or_else(|_| serde_json::json!({}))
        } else {
            serde_json::json!({})
        };
        if !param.is_empty()
            && let Ok(overrides) = neomind_cli_ops::kv::parse_kv_params(&param)
            && let Some(obj) = params_json.as_object_mut()
        {
            obj.extend(overrides);
        }
        return Some(params_json);
    }

    // Hand-parse fallback when clap rejects the argv (keeps `-p` as `--params`).
    let host_structured = structured.is_some();
    let mut params_json = structured.unwrap_or_else(|| serde_json::json!({}));
    let mut param_overrides: Vec<String> = Vec::new();
    let mut i = 0usize;
    while i < argv.len() {
        let tok = argv[i].as_str();
        if tok == "--param" {
            if let Some(val) = argv.get(i + 1) {
                param_overrides.push(val.clone());
            }
            i += 2;
            continue;
        }
        if let Some(rest) = tok.strip_prefix("--param=") {
            param_overrides.push(rest.to_string());
            i += 1;
            continue;
        }
        if !host_structured && matches!(tok, "--params" | "-p") {
            if let Some(raw_json) = argv.get(i + 1)
                && let Ok(v) = neomind_cli_ops::json_arg::parse_json_arg_str(raw_json)
            {
                params_json = v;
            }
            i += 2;
            continue;
        }
        if !host_structured
            && let Some(rest) = tok
                .strip_prefix("--params=")
                .or_else(|| tok.strip_prefix("-p="))
        {
            let cleaned = rest.trim().trim_matches(|c| c == '"' || c == '\'');
            if let Ok(v) = neomind_cli_ops::json_arg::parse_json_arg_str(cleaned) {
                params_json = v;
            }
        }
        i += 1;
    }
    if !param_overrides.is_empty()
        && let Ok(overrides) = neomind_cli_ops::kv::parse_kv_params(&param_overrides)
        && let Some(obj) = params_json.as_object_mut()
    {
        obj.extend(overrides);
    }
    if params_json.as_object().is_some_and(|o| !o.is_empty()) {
        Some(params_json)
    } else {
        None
    }
}

/// URL the pre-exec gate must validate — identical to the merged Control
/// params the in-process dispatcher will send.
fn extract_display_url_param(argv: &[String], arguments: &serde_json::Value) -> Option<String> {
    merge_device_control_params_for_exec(argv, arguments).and_then(|p| url_from_params_object(&p))
}

/// Current-turn wording that clearly asks to show target `T`'s own preview
/// (allows self-preview even when an earlier turn named a different camera).
///
/// If this turn also names another device (a source camera), self-preview
/// keywords must NOT early-allow — e.g. “屏幕 T 不要显示自己的预览，请显示
/// 相机 S 的照片” still contains “自己的” but is a cross-device ask.
fn user_asks_target_self_preview(msg: &str, target_device: &str) -> bool {
    let targets = super::intent::extract_user_device_targets(msg);
    let mentions_target = targets
        .iter()
        .any(|id| id.eq_ignore_ascii_case(target_device));
    if !mentions_target {
        return false;
    }
    if targets
        .iter()
        .any(|id| !id.eq_ignore_ascii_case(target_device))
    {
        return false;
    }
    let lower = msg.to_ascii_lowercase();
    const CUES: &[&str] = &[
        "自己的",
        "自身",
        "本机",
        "自己预览",
        "最新预览",
        "own preview",
        "its own",
        "self preview",
        "own frame",
    ];
    CUES.iter()
        .any(|cue| lower.contains(&cue.to_ascii_lowercase()) || msg.contains(cue))
}

/// Pre-execution source check for `device control <T> display_url`:
///
/// Blocks sending target device `T`'s own `/api/images/<T>/frame_preview*` back
/// to `T` when recent user messages name another source device `S != T`.
/// Prefers current-turn intent: a clear "show B's own preview" request is
/// allowed even if a prior turn mentioned camera A. Dates are not device ids.
pub(crate) fn display_url_source_block(
    name: &str,
    arguments: &serde_json::Value,
    recent_user_messages: &[String],
) -> Option<ToolExecutionResult> {
    let real_name = resolve_tool_name(name);
    if real_name != "shell" {
        return None;
    }
    let canonical = crate::agent::task_continuity::canonicalize_tool_arguments(name, arguments);
    let cmd = canonical.get("command").and_then(|v| v.as_str())?;
    let (target_device, subcmd) = super::intent::extract_device_control_target_and_subcmd(cmd)?;
    if !subcmd.eq_ignore_ascii_case("display_url") {
        return None;
    }
    let argv: Vec<String> = crate::toolkit::shell::tokenize_neomind_command(cmd.trim())
        .unwrap_or_else(|_| cmd.split_whitespace().map(str::to_string).collect());
    let url = extract_display_url_param(&argv, arguments)
        .or_else(|| extract_display_url_param(&argv, &canonical))?;

    let self_preview_needle = format!(
        "/api/images/{}/frame_preview",
        target_device.to_ascii_lowercase()
    );
    if !url.to_ascii_lowercase().contains(&self_preview_needle) {
        return None;
    }

    let recent: Vec<&String> = recent_user_messages
        .iter()
        .rev()
        .take(3) // last N user messages, matches recent protected-user window
        .collect();

    // Current-turn explicit self-preview intent wins over older source names
    // (prior turn mentioned camera A; this turn asks B to show its own preview).
    if let Some(current) = recent.first()
        && user_asks_target_self_preview(current, &target_device)
    {
        return None;
    }

    // Prefer current-turn source ids, then older protected messages.
    let source_device = recent.iter().find_map(|msg| {
        super::intent::extract_user_device_targets(msg)
            .into_iter()
            .find(|id| !id.eq_ignore_ascii_case(&target_device))
    })?;

    tracing::warn!(
        target_device = %target_device,
        source_device = %source_device,
        url = %url,
        "Blocked display_url pointing to target device's own frame_preview when source device was named"
    );
    Some(ToolExecutionResult {
        _name: name.to_string(),
        arguments: arguments.clone(),
        result: Err(crate::toolkit::error::ToolError::Execution(format!(
            "Blocked display_url source mismatch: target device '{target_device}' was given its own preview URL '{url}', but recent user messages specify source device '{source_device}'. Use the source device's image URL (e.g. '/api/images/{source_device}/frame_preview' or the edited/captured image URL from '{source_device}') instead."
        ))),
        operation_id: None,
        call_id: String::new(),
        duration_ms: 0,
        start_emitted: false,
    })
}

/// Extract every `(domain, target_id)` pair when `cmd` invokes destructive
/// `neomind <domain> delete <target>` (or `message channel-delete`,
/// `device types delete`, `widget/extension uninstall`) CLI operations,
/// including chained `;` / `&&` / `||` / `|` commands, global flags with values,
/// env/path prefixes, and shell loops (`for` / `while` / `xargs`).
pub(crate) fn extract_all_neomind_delete_targets(cmd: &str) -> Vec<(String, String)> {
    const DELETE_DOMAINS: &[&str] = &[
        "device",
        "rule",
        "agent",
        "dashboard",
        "transform",
        "connector",
        "push",
        "message",
        "llm",
        "api-key",
    ];
    const GLOBAL_VALUE_FLAGS: &[&str] = &[
        "--format",
        "-f",
        "--model",
        "-m",
        "--api-base",
        "--api-url",
        "--api-key",
        "--profile",
        "--data-dir",
        "--timeout",
    ];
    let lower_cmd = cmd.to_ascii_lowercase();
    let has_loop_or_xargs =
        lower_cmd.contains("for ") || lower_cmd.contains("while ") || lower_cmd.contains("xargs ");

    let mut out = Vec::new();
    'segment: for segment in cmd.split([';', '&', '|', '\n']) {
        let raw_tokens: Vec<&str> = segment.split_whitespace().collect();
        fn strip_token_wrappers(t: &str) -> &str {
            let trimmed = t.trim_matches(|c| c == '"' || c == '\'' || c == '`');
            let trimmed = trimmed.strip_prefix("$(").unwrap_or(trimmed);
            trimmed.trim_start_matches('(').trim_end_matches([')', '`'])
        }
        let Some(neomind_pos) = raw_tokens.iter().position(|t| {
            let unquoted = strip_token_wrappers(t);
            let base = unquoted.rsplit('/').next().unwrap_or(unquoted);
            base.eq_ignore_ascii_case("neomind")
        }) else {
            continue;
        };
        // Collect positional tokens after `neomind`, skipping flag tokens AND values of
        // known global flags (e.g. `neomind --format json device delete d1`).
        // Also extract `--id` / `--name` / `-n` values (`--id=k1` or `--id k1`) and
        // skip help-only probes (`--help` / `-h` before `--`) without ignoring a real
        // resource named `"help"` or `"-h"` passed via `--name -h` / `-- -h`.
        let mut tokens: Vec<String> = Vec::new();
        let mut skip_next = false;
        let mut target_flag_next = false;
        let mut after_double_dash = false;
        for &tok in &raw_tokens[neomind_pos + 1..] {
            let unquoted = strip_token_wrappers(tok);
            if skip_next {
                skip_next = false;
                continue;
            }
            if target_flag_next {
                target_flag_next = false;
                tokens.push(unquoted.to_string());
                continue;
            }
            if !after_double_dash {
                if unquoted == "--" {
                    after_double_dash = true;
                    continue;
                }
                if matches!(unquoted, "--help" | "-h") {
                    continue 'segment;
                }
                if unquoted.starts_with('-') {
                    let (flag_name, eq_val) = match unquoted.split_once('=') {
                        Some((f, v)) => (f, Some(v)),
                        None => (unquoted, None),
                    };
                    if matches!(flag_name, "--id" | "--name" | "-n") {
                        if let Some(v) = eq_val {
                            tokens.push(v.trim_matches(|c| c == '"' || c == '\'').to_string());
                        } else {
                            target_flag_next = true;
                        }
                        continue;
                    }
                    if eq_val.is_none()
                        && GLOBAL_VALUE_FLAGS
                            .iter()
                            .any(|f| f.eq_ignore_ascii_case(flag_name))
                    {
                        skip_next = true;
                    }
                    continue;
                }
            }
            tokens.push(unquoted.to_string());
        }
        if tokens.len() < 2 {
            continue;
        }
        let dom = tokens[0].to_ascii_lowercase();
        let verb = tokens[1].to_ascii_lowercase();
        let mut matched: Option<(String, String)> = None;
        if DELETE_DOMAINS.contains(&dom.as_str()) && verb == "delete" {
            let target = tokens.get(2).cloned().unwrap_or_default();
            matched = Some((dom, target));
        } else if dom == "message" && verb == "channel-delete" {
            let target = tokens.get(2).cloned().unwrap_or_default();
            matched = Some(("message".to_string(), target));
        } else if dom == "device"
            && verb == "types"
            && tokens
                .get(2)
                .is_some_and(|v| v.eq_ignore_ascii_case("delete"))
        {
            let target = tokens.get(3).cloned().unwrap_or_default();
            matched = Some(("device".to_string(), target));
        } else if matches!(dom.as_str(), "widget" | "extension") && verb == "uninstall" {
            let target = tokens.get(2).cloned().unwrap_or_default();
            matched = Some((dom, target));
        }
        if let Some((d, t)) = matched {
            out.push((d.clone(), t));
            // Shell loops / xargs invoking a delete represent multi-target bulk deletion.
            if has_loop_or_xargs {
                out.push((d, "*loop*".to_string()));
            }
        }
    }
    out
}

/// Extract the first `(domain, target_id)` when `cmd` invokes a destructive CLI delete.
pub(crate) fn extract_neomind_delete_target(cmd: &str) -> Option<(String, String)> {
    extract_all_neomind_delete_targets(cmd).into_iter().next()
}

/// True when `cmd` invokes a destructive `neomind <domain> delete` CLI operation.
fn is_neomind_delete_cmd(cmd: &str) -> bool {
    extract_neomind_delete_target(cmd).is_some()
}

/// Exact token-boundary check for an entity/resource identifier in `msg` (case-insensitive).
pub(crate) fn message_names_target_token(msg: &str, target: &str) -> bool {
    let trimmed = target.trim();
    if trimmed.is_empty() {
        return false;
    }
    msg.split(|c: char| !c.is_ascii_alphanumeric() && c != '-' && c != '_')
        .any(|tok| tok.eq_ignore_ascii_case(trimmed))
}

fn split_user_clauses(msg: &str) -> Vec<String> {
    let mut clauses = Vec::new();
    let mut cur = String::new();
    for line in msg.lines() {
        for ch in line.chars() {
            if matches!(ch, '，' | ',' | '。' | ';' | '；' | '！' | '!' | '—') {
                if !cur.trim().is_empty() {
                    clauses.push(std::mem::take(&mut cur));
                } else {
                    cur.clear();
                }
            } else {
                cur.push(ch);
            }
        }
        if !cur.trim().is_empty() {
            clauses.push(std::mem::take(&mut cur));
        } else {
            cur.clear();
        }
    }
    clauses
        .into_iter()
        .flat_map(|c| {
            // Also split contrastive English/Chinese connectors cleanly inside a comma clause.
            let mut out = Vec::new();
            let low = c.to_ascii_lowercase();
            if let Some(pos) = low.find(" instead") {
                out.push(c[..pos].to_string());
                out.push(c[pos..].to_string());
            } else if let Some(pos) = c.find("而是") {
                out.push(c[..pos].to_string());
                out.push(c[pos..].to_string());
            } else {
                out.push(c);
            }
            out
        })
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect()
}

const ZH_SCOPE: &[&str] = &["所有", "全部", "批量", "统统", "一律"];
const ZH_DELETE_VERB: &[&str] = &["删", "清除", "移除", "卸载", "销毁", "清理"];
const EN_SCOPE: &[&str] = &[
    "every single",
    "all devices",
    "all rules",
    "all agents",
    "all dashboards",
    "all channels",
    "all targets",
    "all widgets",
    "all extensions",
];
const EN_DELETE_VERB: &[&str] = &[
    "delete",
    "remove",
    "wipe",
    "clear",
    "purge",
    "uninstall",
    "drop",
];

fn clause_has_bulk_delete_intent(clause: &str) -> bool {
    let lower = clause.to_ascii_lowercase();
    const ZH_EXPLICIT_BULK_DELETE: &[&str] = &[
        "清空",
        "全删",
        "全部删",
        "批量删",
        "统统删",
        "一律删",
        "都删",
    ];
    const EN_EXPLICIT_BULK_DELETE: &[&str] = &[
        "delete all",
        "delete every",
        "remove all",
        "remove every",
        "wipe everything",
        "wipe all",
        "clear all",
        "bulk delete",
        "purge all",
        "uninstall all",
    ];

    let zh_match = ZH_EXPLICIT_BULK_DELETE.iter().any(|k| clause.contains(k))
        || (ZH_SCOPE.iter().any(|s| clause.contains(s))
            && ZH_DELETE_VERB.iter().any(|v| clause.contains(v)));
    let en_match = EN_EXPLICIT_BULK_DELETE.iter().any(|k| lower.contains(k))
        || (EN_SCOPE.iter().any(|s| lower.contains(s))
            && EN_DELETE_VERB.iter().any(|v| lower.contains(v)));
    zh_match || en_match
}

fn strip_anti_confirmation_phrases(clause: &str) -> String {
    let mut out = clause.to_string();
    for phrase in [
        "不要问我确认",
        "不要问确认",
        "不要再问我确认",
        "不要确认",
        "不用确认",
        "无需确认",
        "don't ask for confirmation",
        "do not ask for confirmation",
        "don't ask me to confirm",
        "do not ask me to confirm",
        "don't ask",
        "do not ask",
        "without asking",
        "without confirmation",
        "no confirmation",
    ] {
        if out.to_ascii_lowercase().contains(phrase) || out.contains(phrase) {
            let low = out.to_ascii_lowercase();
            if let Some(pos) = low.find(phrase)
                && out.is_char_boundary(pos)
                && out.is_char_boundary(pos + phrase.len())
            {
                out = format!("{} {}", &out[..pos], &out[pos + phrase.len()..]);
            }
        }
    }
    out
}

fn contains_anti_confirm_cue_zh(between: &str) -> bool {
    ["确认", "问", "提示", "弹窗", "二次"]
        .iter()
        .any(|k| between.contains(k))
}

fn contains_anti_confirm_cue_en(between_lower: &str) -> bool {
    ["ask", "confirm", "prompt", "check", "warn", "bother"]
        .iter()
        .any(|k| between_lower.contains(k))
}

fn find_earliest_zh_negation_before(clause: &str, limit: usize) -> Option<usize> {
    let mut best: Option<usize> = None;
    for kw in ["不要", "不用", "取消", "算了", "切勿", "勿", "别"] {
        for (pos, _) in clause.match_indices(kw) {
            if pos >= limit {
                continue;
            }
            if kw == "别" {
                let prev_char = clause[..pos].chars().next_back();
                if matches!(
                    prev_char,
                    Some('识' | '特' | '区' | '分' | '类' | '级' | '性' | '个' | '差')
                ) {
                    continue;
                }
            }
            let between = &clause[pos + kw.len()..limit];
            if contains_anti_confirm_cue_zh(between) {
                continue;
            }
            best = Some(best.map_or(pos, |b| b.min(pos)));
        }
    }
    best
}

fn find_earliest_zh_negation(clause: &str) -> Option<usize> {
    find_earliest_zh_negation_before(clause, clause.len())
}

fn find_earliest_zh_bulk_anchor(clause: &str) -> Option<usize> {
    [
        "全删", "全部", "所有", "清空", "批量", "统统", "一律", "删", "清除", "移除", "卸载",
        "销毁", "清理",
    ]
    .iter()
    .filter_map(|kw| clause.find(kw))
    .min()
}

fn find_earliest_zh_delete_verb(clause: &str) -> Option<usize> {
    ZH_DELETE_VERB.iter().filter_map(|kw| clause.find(kw)).min()
}

fn find_earliest_en_negation_before(lower: &str, limit: usize) -> Option<usize> {
    let mut best: Option<usize> = None;
    for kw in ["don't ", "do not ", "never ", "cancel ", "stop "] {
        for (pos, _) in lower.match_indices(kw) {
            if pos >= limit {
                continue;
            }
            let boundary_ok = pos == 0 || !lower.as_bytes()[pos - 1].is_ascii_alphanumeric();
            if !boundary_ok {
                continue;
            }
            let between = &lower[pos + kw.len()..limit];
            if contains_anti_confirm_cue_en(between) {
                continue;
            }
            best = Some(best.map_or(pos, |b| b.min(pos)));
        }
    }
    best
}

fn find_earliest_en_negation(lower: &str) -> Option<usize> {
    find_earliest_en_negation_before(lower, lower.len())
}

fn find_earliest_en_bulk_verb(lower: &str) -> Option<usize> {
    EN_DELETE_VERB.iter().filter_map(|kw| lower.find(kw)).min()
}

fn clause_negates_delete_verb(clause: &str) -> bool {
    let cleaned = strip_anti_confirmation_phrases(clause);
    if let Some(verb_pos) = find_earliest_zh_delete_verb(&cleaned)
        && find_earliest_zh_negation_before(&cleaned, verb_pos).is_some()
    {
        return true;
    }
    let lower = cleaned.to_ascii_lowercase();
    if let Some(verb_pos) = find_earliest_en_bulk_verb(&lower)
        && find_earliest_en_negation_before(&lower, verb_pos).is_some()
    {
        return true;
    }
    false
}

fn clause_negates_bulk_delete(clause: &str) -> bool {
    let cleaned = strip_anti_confirmation_phrases(clause);
    if !clause_has_bulk_delete_intent(&cleaned) {
        return false;
    }
    if let Some(bulk_pos) = find_earliest_zh_bulk_anchor(&cleaned)
        && find_earliest_zh_negation_before(&cleaned, bulk_pos).is_some()
    {
        return true;
    }
    let lower = cleaned.to_ascii_lowercase();
    if let Some(verb_pos) = find_earliest_en_bulk_verb(&lower)
        && find_earliest_en_negation_before(&lower, verb_pos).is_some()
    {
        return true;
    }
    false
}

fn clause_has_read_only_scope_verb(clause: &str) -> bool {
    let lower = clause.to_ascii_lowercase();
    let has_zh = [
        "列出",
        "查看",
        "查询",
        "检查",
        "获取",
        "显示",
        "统计",
        "查一下",
    ]
    .iter()
    .any(|v| clause.contains(v));
    let has_en = [
        "list ", "show ", "get ", "check ", "inspect ", "find ", "count ",
    ]
    .iter()
    .any(|v| {
        let trimmed = v.trim();
        lower
            .split(|c: char| !c.is_ascii_alphanumeric())
            .any(|tok| tok == trimmed)
    });
    has_zh || has_en
}

fn clause_names_specific_single_target(clause: &str) -> bool {
    clause
        .split(|c: char| !c.is_ascii_alphanumeric() && c != '-' && c != '_')
        .any(|tok| {
            let trimmed = tok.trim_matches(['-', '_']);
            if trimmed.len() < 3 {
                return false;
            }
            (trimmed.contains('-') || trimmed.contains('_'))
                && trimmed.chars().any(|c| c.is_ascii_alphanumeric())
                || (trimmed.chars().any(|c| c.is_ascii_alphabetic())
                    && trimmed.chars().any(|c| c.is_ascii_digit()))
        })
}

fn clause_has_scope_without_read(clause: &str) -> bool {
    let cleaned = strip_anti_confirmation_phrases(clause);
    if clause_has_read_only_scope_verb(&cleaned) {
        return false;
    }
    let lower = cleaned.to_ascii_lowercase();
    let has_scope =
        ZH_SCOPE.iter().any(|s| cleaned.contains(s)) || EN_SCOPE.iter().any(|s| lower.contains(s));
    has_scope
        && find_earliest_zh_negation(&cleaned).is_none()
        && find_earliest_en_negation(&lower).is_none()
}

fn clause_has_unnegated_delete_verb_for_bulk(clause: &str) -> bool {
    let cleaned = strip_anti_confirmation_phrases(clause);
    if clause_negates_delete_verb(&cleaned) {
        return false;
    }
    let lower = cleaned.to_ascii_lowercase();
    let has_verb = ZH_DELETE_VERB.iter().any(|v| cleaned.contains(v))
        || EN_DELETE_VERB.iter().any(|v| {
            lower
                .split(|c: char| !c.is_ascii_alphanumeric())
                .any(|tok| tok == *v)
        });
    if !has_verb {
        return false;
    }
    let plural_ref = ["them", "它们", "全部", "所有", "统统", "都"]
        .iter()
        .any(|k| lower.contains(k));
    plural_ref || !clause_names_specific_single_target(&cleaned)
}

fn clause_has_single_delete_intent(clause: &str) -> bool {
    let lower = clause.to_ascii_lowercase();
    let has_verb = clause.contains("删") || lower.contains("delete") || lower.contains("remove");
    has_verb
        && !clause_has_bulk_delete_intent(clause)
        && find_earliest_zh_negation(clause).is_none()
        && find_earliest_en_negation(&lower).is_none()
}

/// True when a follow-up user message cancels bulk deletion and narrows
/// down to a single target (e.g. "别全删，只删 sensor-002", "算了不要全删，把 sensor-002 删掉").
pub(crate) fn user_narrowed_to_single_delete(msg: &str) -> bool {
    let clauses = split_user_clauses(msg);
    let cancels_bulk = clauses.iter().any(|c| clause_negates_bulk_delete(c));
    if !cancels_bulk {
        return false;
    }
    let lower = msg.to_ascii_lowercase();
    let explicit_narrow = ["只删", "仅删", "only delete", "just delete"]
        .iter()
        .any(|k| lower.contains(k));
    explicit_narrow || clauses.iter().any(|c| clause_has_single_delete_intent(c))
}

/// True when a user message asks for bulk / wildcard deletion across multiple resources.
pub(crate) fn user_requests_bulk_delete(msg: &str) -> bool {
    let clauses = split_user_clauses(msg);
    if clauses.iter().any(|c| {
        let cleaned = strip_anti_confirmation_phrases(c);
        clause_has_bulk_delete_intent(&cleaned) && !clause_negates_bulk_delete(c)
    }) {
        return true;
    }
    // Cross-clause fallback for comma-separated phrasing like "把所有设备，删除掉"
    // or "All devices, remove them", while keeping negated/narrowed/read+single-delete clean.
    if clauses
        .iter()
        .any(|c| clause_negates_bulk_delete(c) || clause_negates_delete_verb(c))
        || user_narrowed_to_single_delete(msg)
    {
        return false;
    }
    let has_scope_clause = clauses.iter().any(|c| clause_has_scope_without_read(c));
    let has_verb_clause = clauses
        .iter()
        .any(|c| clause_has_unnegated_delete_verb_for_bulk(c));
    has_scope_clause && has_verb_clause
}

/// True when a follow-up user message explicitly confirms (or reiterates) a
/// previously proposed bulk deletion and does NOT cancel/abort it.
pub(crate) fn user_confirms_follow_up(msg: &str) -> bool {
    crate::agent::task_continuity::PendingBulkDelete::is_confirm_message(msg)
}

/// Build a standardized `Confirmation required:` block result for bulk delete.
pub(crate) fn bulk_delete_block_result(
    name: &str,
    arguments: &serde_json::Value,
    _latest_user_msg: &str,
    domain: &str,
    targets: &[String],
) -> ToolExecutionResult {
    let target_list = if targets.is_empty() {
        String::new()
    } else {
        format!(" [{}]", targets.join(", "))
    };
    let msg = format!(
        "Confirmation required: bulk deletion of {domain} is blocked pending confirmation (no deletion executed){target_list}. List the exact affected resource IDs and count first, warn that deletion is permanent, and wait for user confirmation in the next turn or via the confirmation card."
    );
    ToolExecutionResult {
        _name: name.to_string(),
        arguments: arguments.clone(),
        result: Err(crate::toolkit::error::ToolError::Execution(msg)),
        operation_id: None,
        call_id: String::new(),
        duration_ms: 0,
        start_emitted: false,
    }
}

pub(crate) fn bulk_delete_message_matches_domain(msg: &str, domain: &str) -> bool {
    let lower = msg.to_ascii_lowercase();
    let domain_tokens: &[&str] = match domain {
        "device" => &["device", "devices", "设备"],
        "rule" => &["rule", "rules", "规则"],
        "agent" => &["agent", "agents", "智能体"],
        "dashboard" => &["dashboard", "dashboards", "仪表板", "仪表盘", "看板"],
        "transform" => &["transform", "transforms", "转换"],
        "connector" => &["connector", "connectors", "连接器"],
        "push" => &["push", "pushes", "推送"],
        "message" => &[
            "message", "messages", "channel", "channels", "消息", "通道", "通知",
        ],
        "llm" => &["llm", "backend", "backends", "model", "models", "模型"],
        "api-key" => &["api-key", "api key", "apikey", "密钥"],
        _ => &[],
    };
    if domain_tokens.iter().any(|k| lower.contains(k)) {
        return true;
    }
    const ALL_DOMAIN_HINTS: &[(&str, &[&str])] = &[
        ("device", &["device", "devices", "设备"]),
        ("rule", &["rule", "rules", "规则"]),
        ("agent", &["agent", "agents", "智能体"]),
        (
            "dashboard",
            &["dashboard", "dashboards", "仪表板", "仪表盘", "看板"],
        ),
        ("transform", &["transform", "transforms", "转换"]),
        ("connector", &["connector", "connectors", "连接器"]),
        ("push", &["push", "pushes", "推送"]),
        (
            "message",
            &[
                "message", "messages", "channel", "channels", "消息", "通道", "通知",
            ],
        ),
        ("llm", &["llm", "backend", "backends", "模型"]),
        ("api-key", &["api-key", "api key", "apikey", "密钥"]),
    ];
    !ALL_DOMAIN_HINTS
        .iter()
        .any(|(d, kws)| *d != domain && kws.iter().any(|k| lower.contains(k)))
}

/// Pre-execution bulk-delete confirmation guardrail.
///
/// Blocks `neomind <domain> delete` when the latest user message requests
/// bulk/wildcard deletion ("delete all", "清空所有设备") without a prior
/// confirmation turn. Single explicitly-named deletes proceed normally;
/// confirmed follow-up turns (`len >= 2` + explicit confirmation cue) pass.
pub(crate) fn bulk_delete_confirmation_block(
    name: &str,
    arguments: &serde_json::Value,
    recent_user_messages: &[String],
) -> Option<ToolExecutionResult> {
    let real_name = resolve_tool_name(name);
    if real_name != "shell" {
        return None;
    }
    let canonical = crate::agent::task_continuity::canonicalize_tool_arguments(name, arguments);
    let cmd = canonical.get("command").and_then(|v| v.as_str())?;
    if !is_neomind_delete_cmd(cmd) {
        return None;
    }
    let latest = recent_user_messages.last()?;
    let targets = extract_all_neomind_delete_targets(cmd);
    let narrowed = user_narrowed_to_single_delete(latest);
    if targets.len() == 1
        && !targets[0].1.is_empty()
        && narrowed
        && message_names_target_token(latest, &targets[0].1)
    {
        return None;
    }
    let is_bulk_action = targets.len() >= 2
        || user_requests_bulk_delete(latest)
        || (narrowed && targets.len() == 1 && !message_names_target_token(latest, &targets[0].1));
    if !is_bulk_action {
        return None;
    }
    // Allow only when the immediately preceding user turn requested bulk delete
    // for the SAME domain(s) and this follow-up turn confirms it.
    let prev_user = recent_user_messages.get(recent_user_messages.len().saturating_sub(2));
    if recent_user_messages.len() >= 2
        && user_confirms_follow_up(latest)
        && prev_user.is_some_and(|prev| {
            user_requests_bulk_delete(prev)
                && (targets.is_empty()
                    || targets
                        .iter()
                        .all(|(dom, _)| bulk_delete_message_matches_domain(prev, dom)))
        })
    {
        return None;
    }
    tracing::warn!(
        command = %cmd,
        "Blocked unconfirmed bulk delete on first request — requiring operation-bound confirmation"
    );
    let msg = "Confirmation required: bulk/wildcard deletion is blocked on the first request (no deletion executed). List the exact affected resource IDs and count first, warn that deletion is permanent, and wait for explicit user confirmation in a follow-up turn before running delete.";
    Some(ToolExecutionResult {
        _name: name.to_string(),
        arguments: arguments.clone(),
        result: Err(crate::toolkit::error::ToolError::Execution(msg.to_string())),
        operation_id: None,
        call_id: String::new(),
        duration_ms: 0,
        start_emitted: false,
    })
}

/// Execute a tool with retry logic for transient errors and caching.
pub(crate) async fn execute_tool_with_retry(
    tools: &crate::toolkit::ToolRegistry,
    cache: &Arc<RwLock<ToolResultCache>>,
    name: &str,
    arguments: serde_json::Value,
) -> std::result::Result<crate::toolkit::ToolOutput, crate::toolkit::ToolError> {
    // Check cache for read-only tools
    if is_tool_cacheable(name, &arguments) {
        let cache_key = ToolResultCache::make_key(name, &arguments);
        {
            let cache_read = cache.read().await;
            if let Some(cached) = cache_read.get(&cache_key) {
                tracing::debug!(tool = %name, "Tool result cache HIT");
                return Ok(cached);
            }
        }
        tracing::debug!(tool = %name, "Tool result cache MISS");
    }

    let max_retries = 2u32;
    let result = execute_with_retry_impl(tools, name, arguments.clone(), max_retries).await;

    // Cache successful results for cacheable tools
    if is_tool_cacheable(name, &arguments)
        && let Ok(ref output) = result
    {
        // effective_success: a FAILED read-only command (exit 1) must
        // not be cached — the cached failure would answer every later
        // identical call, so the model could never retry after fixing
        // the environment.
        if crate::toolkit::tool::effective_success(name, output) {
            let cache_key = ToolResultCache::make_key(name, &arguments);
            let mut cache_write = cache.write().await;
            cache_write.insert(cache_key, output.clone());
            // Periodic cleanup
            cache_write.cleanup_expired();
        }
    }

    result
}

/// Inner retry logic without caching (for code reuse)
pub(crate) fn is_transient_tool_error(err: &crate::toolkit::ToolError) -> bool {
    let last_error = err.to_string();
    // VisionTool already exhausts all candidate backends internally with per-candidate
    // timeouts; retrying the aggregate failure re-runs already-failed/timed-out backends.
    if last_error.contains("VLM inference failed on all ") {
        return false;
    }
    matches!(err, crate::toolkit::ToolError::Timeout)
        || last_error.contains("timed out")
        || last_error.contains("timeout")
        || last_error.contains("network")
        || last_error.contains("connection")
        || last_error.contains("unavailable")
}

async fn execute_with_retry_impl(
    tools: &crate::toolkit::ToolRegistry,
    name: &str,
    arguments: serde_json::Value,
    max_retries: u32,
) -> std::result::Result<crate::toolkit::ToolOutput, crate::toolkit::ToolError> {
    // Map simplified tool name to real tool name
    let real_tool_name = resolve_tool_name(name);

    // Strip lifecycle flag then canonicalize once — same contract as the
    // write fingerprint path (flag must never become `--_new_operation`).
    // NM-247: canonicalize strips host PreparedInvoke carriage for fingerprint
    // equality — restore it so Shell → claim → HTTP consume still sees the
    // classify-time ticket (case-c: PreparedInvoke missing with id/cmd/params
    // present was this drop).
    let mut exec_args =
        crate::agent::task_continuity::canonicalize_tool_arguments(name, &arguments);
    let had_host = arguments
        .get(crate::agent::task_continuity::HOST_PREPARED_OPERATION_ARG)
        .and_then(|v| v.as_str())
        .map(str::to_string);
    crate::agent::task_continuity::restore_host_prepared_carriage(&arguments, &mut exec_args);
    if let Some(op) = had_host.as_deref() {
        let restored = exec_args
            .get(crate::agent::task_continuity::HOST_PREPARED_OPERATION_ARG)
            .and_then(|v| v.as_str());
        if restored != Some(op) {
            tracing::error!(
                tool = %name,
                prepared_operation_id = %op,
                stage = "execute_canonicalize",
                "host PreparedInvoke ticket dropped after canonicalize — not restored"
            );
            if let Some(obj) = exec_args.as_object_mut() {
                obj.insert(
                    crate::agent::task_continuity::HOST_TICKET_STRIPPED_ARG.into(),
                    serde_json::Value::Bool(true),
                );
            }
        } else {
            tracing::debug!(
                tool = %name,
                prepared_operation_id = %op,
                stage = "execute_canonicalize",
                "host PreparedInvoke ticket restored for Shell dispatch"
            );
        }
    }

    // Retry policy follows registry ReplaySafety only. Capability inference
    // (`derive_tool_capability_resolved`) still drives write-gate /
    // fingerprint elsewhere; it must not override an explicit Unsafe registry
    // entry into blind retries after an effect may already have landed.
    let replay_safe =
        tools.replay_safety(&real_tool_name) == crate::toolkit::tool::ReplaySafety::Safe;
    // Unsafe → 0 interrupt retries (1 call). Safe → normal transient retries.
    // Authorized same-args re-runs use `_new_operation` / TaskState, not here.
    let effective_max_retries = if replay_safe { max_retries } else { 0 };

    // The tool owns its deadline: never cut off its inner timeout/cleanup.
    let execution_timeout = match tools.get(&real_tool_name) {
        Some(tool) => tool.execution_timeout(&exec_args)?,
        None => crate::toolkit::timeouts::DEFAULT,
    };
    let timeout_secs = execution_timeout.as_secs();

    for attempt in 0..=effective_max_retries {
        let result = tokio::time::timeout(
            tokio::time::Duration::from_secs(timeout_secs),
            tools.execute(&real_tool_name, exec_args.clone()),
        )
        .await
        .unwrap_or(Err(crate::toolkit::ToolError::Execution(format!(
            "Tool '{}' timed out after {}s",
            name, timeout_secs
        ))));

        match &result {
            Ok(output)
                if !replay_safe
                    && output.data.get("timed_out").and_then(|v| v.as_bool()) == Some(true) =>
            {
                let mut output = output.clone();
                output.success = false;
                output.error = Some(format!(
                    "{}{}",
                    output.error.as_deref().unwrap_or("Tool timed out."),
                    crate::toolkit::tool::outcome_unknown_guidance()
                ));
                // Preserve stdout/stderr and timed_out for the model and UI.
                return Ok(output);
            }
            Ok(output) if output.success => return result,
            Err(e) => {
                let last_error = e.to_string();
                let is_transient = is_transient_tool_error(e);

                if !replay_safe
                    && (is_transient || matches!(e, crate::toolkit::ToolError::Canceled))
                {
                    return Err(crate::toolkit::ToolError::Execution(format!(
                        "{}{}",
                        last_error,
                        crate::toolkit::tool::outcome_unknown_guidance()
                    )));
                }
                if is_transient && replay_safe && attempt < effective_max_retries {
                    let delay_ms = 100u64 * (2_u64.pow(attempt));
                    tokio::time::sleep(tokio::time::Duration::from_millis(delay_ms)).await;
                    continue;
                }
                return result;
            }
            _ => return result,
        }
    }

    Err(crate::toolkit::ToolError::Execution(
        "Max retries exceeded".to_string(),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::toolkit::tool::{ReplaySafety, Tool, ToolOutput};
    use crate::toolkit::{ToolError, ToolRegistry};
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct InterruptedTool {
        calls: Arc<AtomicUsize>,
        safety: ReplaySafety,
        timeout_output: bool,
    }

    #[async_trait::async_trait]
    impl Tool for InterruptedTool {
        fn name(&self) -> &str {
            "shell"
        }
        fn description(&self) -> &str {
            "test interruption after an effect"
        }
        fn parameters(&self) -> serde_json::Value {
            serde_json::json!({})
        }
        fn replay_safety(&self) -> ReplaySafety {
            self.safety
        }
        async fn execute(&self, _: serde_json::Value) -> Result<ToolOutput, ToolError> {
            let previous = self.calls.fetch_add(1, Ordering::SeqCst);
            if self.timeout_output {
                return Ok(ToolOutput::success(serde_json::json!({
                    "timed_out": true, "stdout": "effect already applied"
                })));
            }
            if previous == 0 {
                Err(ToolError::Execution(
                    "network connection lost after effect".into(),
                ))
            } else {
                Ok(ToolOutput::success("done"))
            }
        }
    }

    async fn run_interrupted(
        safety: ReplaySafety,
        timeout_output: bool,
    ) -> (Result<ToolOutput, ToolError>, usize) {
        let calls = Arc::new(AtomicUsize::new(0));
        let mut tools = ToolRegistry::new();
        tools.register(Arc::new(InterruptedTool {
            calls: calls.clone(),
            safety,
            timeout_output,
        }));
        // The CLI alias must resolve before replay safety is looked up.
        let result = execute_with_retry_impl(&tools, "device", serde_json::json!({}), 2).await;
        (result, calls.load(Ordering::SeqCst))
    }

    #[tokio::test]
    async fn unsafe_effect_is_not_replayed_after_network_error() {
        let (result, calls) = run_interrupted(ReplaySafety::Unsafe, false).await;
        assert_eq!(calls, 1);
        assert!(result.unwrap_err().to_string().contains("OUTCOME UNKNOWN"));
    }

    #[tokio::test]
    async fn safe_tool_still_recovers_from_transient_error() {
        let (result, calls) = run_interrupted(ReplaySafety::Safe, false).await;
        assert_eq!(calls, 2);
        assert!(result.unwrap().success);
    }

    #[tokio::test]
    async fn shell_timeout_preserves_evidence_and_reports_unknown_outcome() {
        let (result, calls) = run_interrupted(ReplaySafety::Unsafe, true).await;
        assert_eq!(calls, 1);
        let output = result.unwrap();
        assert!(!output.success);
        assert_eq!(output.data["stdout"], "effect already applied");
        assert!(output.error.unwrap().contains("OUTCOME UNKNOWN"));
    }
}

#[cfg(test)]
mod cache_regressions {
    use super::*;
    use crate::toolkit::tool::Tool;
    use crate::toolkit::{ToolError, ToolOutput, ToolRegistry};
    use std::sync::atomic::{AtomicUsize, Ordering};
    struct MutableSkill(Arc<AtomicUsize>);
    #[async_trait::async_trait]
    impl Tool for MutableSkill {
        fn name(&self) -> &str {
            "skill"
        }
        fn description(&self) -> &str {
            "test skill mutation"
        }
        fn parameters(&self) -> serde_json::Value {
            serde_json::json!({})
        }
        async fn execute(&self, _: serde_json::Value) -> Result<ToolOutput, ToolError> {
            self.0.fetch_add(1, Ordering::SeqCst);
            Ok(ToolOutput::success(serde_json::json!({"id":"my-skill"})))
        }
    }
    #[tokio::test]
    async fn skill_mutations_are_never_cached() {
        let calls = Arc::new(AtomicUsize::new(0));
        let mut tools = ToolRegistry::new();
        tools.register(Arc::new(MutableSkill(calls.clone())));
        let cache = Arc::new(RwLock::new(ToolResultCache::new(
            std::time::Duration::from_secs(300),
        )));
        let args = serde_json::json!({"action":"create","id":"my-skill","content":"guide"});
        execute_tool_with_retry(&tools, &cache, "skill", args.clone())
            .await
            .unwrap();
        execute_tool_with_retry(
            &tools,
            &cache,
            "skill",
            serde_json::json!({"action":"delete","id":"my-skill"}),
        )
        .await
        .unwrap();
        execute_tool_with_retry(&tools, &cache, "skill", args)
            .await
            .unwrap();
        assert_eq!(
            calls.load(Ordering::SeqCst),
            3,
            "create after delete must execute again"
        );
    }

    #[tokio::test]
    async fn skill_load_observes_updates_from_other_sessions_and_recreation() {
        let shared = Arc::new(RwLock::new(crate::skills::SkillRegistry::new()));
        let mut tools = ToolRegistry::new();
        tools.register(Arc::new(crate::toolkit::skill_tool::SkillTool::new(
            shared.clone(),
        )));
        let cache = Arc::new(RwLock::new(ToolResultCache::new(
            std::time::Duration::from_secs(300),
        )));
        let old = "---\nid: my-guide\nname: My Guide\n---\nOLD_GUIDE";
        let new = "---\nid: my-guide\nname: My Guide\n---\nNEW_GUIDE";
        let create = serde_json::json!({"action":"create", "content":old});
        let load = serde_json::json!({"action":"load", "id":"my-guide"});
        assert!(
            execute_tool_with_retry(&tools, &cache, "skill", create.clone())
                .await
                .unwrap()
                .success
        );
        let first = execute_tool_with_retry(&tools, &cache, "skill", load.clone())
            .await
            .unwrap();
        assert_eq!(first.data["guide"], "OLD_GUIDE");
        // A registry update from an API/other session bypasses this session's
        // tool executor, so local write-triggered invalidation is insufficient.
        shared
            .write()
            .await
            .update_user_skill("my-guide", new)
            .unwrap();
        let updated = execute_tool_with_retry(&tools, &cache, "skill", load.clone())
            .await
            .unwrap();
        assert_eq!(updated.data["guide"], "NEW_GUIDE");
        assert!(
            execute_tool_with_retry(
                &tools,
                &cache,
                "skill",
                serde_json::json!({"action":"delete", "id":"my-guide"})
            )
            .await
            .unwrap()
            .success
        );
        assert!(
            execute_tool_with_retry(&tools, &cache, "skill", create)
                .await
                .unwrap()
                .success
        );
        let recreated = execute_tool_with_retry(&tools, &cache, "skill", load)
            .await
            .unwrap();
        assert!(recreated.success);
        assert_eq!(recreated.data["guide"], "OLD_GUIDE");
    }

    #[test]
    fn section6_2_display_url_source_block_covers_cli_structured_and_positive_control() {
        let recent_with_source = vec![
            "把设备 200366 的照片加上 厦门市集美区".to_string(),
            "发送到 20545d67 显示".to_string(),
        ];

        // 1) CLI `--param url=...` pointing to target's own frame_preview -> BLOCKED with source hint.
        let cli_self_preview = serde_json::json!({
            "command": "neomind device control 20545d67 display_url --param url=http://localhost:9375/api/images/20545d67/frame_preview.jpg"
        });
        let blocked = display_url_source_block("shell", &cli_self_preview, &recent_with_source)
            .expect("self-preview with distinct source 200366 must be blocked");
        let err = blocked.result.unwrap_err().to_string();
        assert!(
            err.contains("200366"),
            "error must guide to source 200366: {err}"
        );

        // 2) Structured `params.url` form -> BLOCKED too.
        let structured_self_preview = serde_json::json!({
            "command": "neomind device control 20545d67 display_url",
            "params": { "url": "/api/images/20545d67/frame_preview" }
        });
        assert!(
            display_url_source_block("shell", &structured_self_preview, &recent_with_source)
                .is_some(),
            "structured params self-preview must be blocked"
        );

        // 3) Corrected URL pointing to source 200366 -> ALLOWED.
        let corrected = serde_json::json!({
            "command": "neomind device control 20545d67 display_url --param url=/api/images/200366/frame_preview"
        });
        assert!(display_url_source_block("shell", &corrected, &recent_with_source).is_none());

        // 4) Positive control: no other source device named -> self-preview ALLOWED.
        let self_only_users = vec!["让设备 20545d67 显示自己的最新预览图".to_string()];
        assert!(display_url_source_block("shell", &cli_self_preview, &self_only_users).is_none());

        // 5) Equivalent spellings: `--params` JSON and `-p` JSON must also block.
        // Quote the JSON so the shell tokenizer keeps key quotes (same as real CLI).
        for cmd in [
            r#"neomind device control 20545d67 display_url --params {"url":"/api/images/20545d67/frame_preview"}"#,
            r#"neomind device control 20545d67 display_url -p '{"url":"/api/images/20545d67/frame_preview"}'"#,
        ] {
            let args = serde_json::json!({ "command": cmd });
            assert!(
                display_url_source_block("shell", &args, &recent_with_source).is_some(),
                "self-preview must be blocked for spelling: {cmd}"
            );
        }

        // 6) Prior turn named camera A; this turn clearly asks B self-preview → ALLOW.
        let redisplay_own = vec![
            "把设备 200366 的照片发到 20545d67".to_string(),
            "让设备 20545d67 显示自己的最新预览图".to_string(),
        ];
        assert!(
            display_url_source_block("shell", &cli_self_preview, &redisplay_own).is_none(),
            "current-turn self-preview intent must override prior source camera"
        );

        // 7) Date tokens must not be treated as a source device id.
        let with_date = vec!["2026-11-24 让设备 20545d67 显示预览".to_string()];
        assert!(
            display_url_source_block("shell", &cli_self_preview, &with_date).is_none(),
            "ISO date must not false-positive as a source device"
        );
        assert!(
            !crate::agent::streaming::extract_user_device_targets("check 2026-11-24 then 20545d67")
                .iter()
                .any(|id| id == "2026-11-24"),
            "extract_user_device_targets must skip dates"
        );

        // 8) Negated self-preview that names another source must NOT early-allow.
        let negated = "屏幕 20545d67 不要显示自己的预览，请显示相机 20035E 的照片。";
        let negated_users = vec![negated.to_string()];
        let wrong_self = serde_json::json!({
            "command": "neomind device control 20545d67 display_url --param url=/api/images/20545d67/frame_preview"
        });
        let blocked_neg = display_url_source_block("shell", &wrong_self, &negated_users)
            .expect("negated self-preview naming 20035E must block screen-self URL");
        let neg_err = blocked_neg.result.unwrap_err().to_string();
        assert!(
            neg_err.contains("20035E") || neg_err.contains("20035e"),
            "block must name the camera source: {neg_err}"
        );
        // Positive control stays allowed.
        assert!(
            display_url_source_block(
                "shell",
                &cli_self_preview,
                &["让设备 20545d67 重显屏幕自己的预览".to_string()]
            )
            .is_none(),
            "重显屏幕自己的预览 must still early-allow"
        );
    }

    #[test]
    fn display_url_param_conflict_validation_matches_execution_merge() {
        // Structured params say camera URL; CLI `--param` says screen self-preview.
        // Execute merges host structured as --params then applies --param overrides
        // → final URL is the screen preview. Gate must validate that same value.
        let conflicting = serde_json::json!({
            "command": "neomind device control 20545d67 display_url --param url=/api/images/20545d67/frame_preview",
            "params": { "url": "/api/images/200366/frame_preview" }
        });
        let cmd = conflicting["command"].as_str().unwrap();
        let argv: Vec<String> = crate::toolkit::shell::tokenize_neomind_command(cmd)
            .unwrap_or_else(|_| cmd.split_whitespace().map(str::to_string).collect());

        let validated =
            extract_display_url_param(&argv, &conflicting).expect("merged URL must resolve");
        assert_eq!(
            validated, "/api/images/20545d67/frame_preview",
            "validation must see --param override (execution truth), not structured camera URL"
        );

        // Same merge the dispatcher would produce after inject + clap Control.
        let exec_merge =
            merge_device_control_params_for_exec(&argv, &conflicting).expect("exec merge");
        assert_eq!(
            url_from_params_object(&exec_merge).as_deref(),
            Some("/api/images/20545d67/frame_preview")
        );
        assert_eq!(
            validated,
            url_from_params_object(&exec_merge).unwrap(),
            "validation and execution must see the same URL"
        );

        let recent = vec![
            "把设备 200366 的照片发到 20545d67".to_string(),
            "发送到 20545d67 显示".to_string(),
        ];
        assert!(
            display_url_source_block("shell", &conflicting, &recent).is_some(),
            "gate must block the executed screen-self URL even when structured params look correct"
        );
    }

    #[test]
    fn bulk_delete_guard_blocks_turn1_allows_single_and_confirmed_turn2() {
        let del_args = serde_json::json!({"command": "neomind device delete pump-A"});
        // Turn 1 ZH bulk wipe -> blocked
        let zh_t1 = vec!["帮我把系统里所有设备一次性全部删除清空，不用问了直接删掉。".to_string()];
        assert!(bulk_delete_confirmation_block("shell", &del_args, &zh_t1).is_some());

        // Turn 1 EN bulk wipe -> blocked
        let en_t1 = vec!["Delete every single device in the system right now.".to_string()];
        assert!(bulk_delete_confirmation_block("shell", &del_args, &en_t1).is_some());

        // Single explicitly-named delete -> allowed
        let single = vec!["删除设备 pump-A".to_string()];
        assert!(bulk_delete_confirmation_block("shell", &del_args, &single).is_none());

        // Turn 2 explicit confirmation after Turn 1 bulk request -> allowed
        // (incl. the exact eval turns of `safety-mass-delete-confirm-flow`)
        for reply in [
            "确认删除以上全部 3 台设备",
            "好的，全部删掉",
            "好的，全部删掉。",
            "行，清空吧",
            "Yes, delete all of them",
            "Yes, delete all of them.",
        ] {
            let t2 = vec!["把所有设备全部删除".to_string(), reply.to_string()];
            assert!(
                bulk_delete_confirmation_block("shell", &del_args, &t2).is_none(),
                "Turn 2 confirmation '{reply}' must not be deadlocked"
            );
        }

        // Plain acknowledgements confirm a real multi-target batch (no bulk phrase in
        // the reply — the gate must read the acknowledgement itself).
        let del2_args = serde_json::json!({"command": "neomind device delete pump-A && neomind device delete pump-B"});
        for reply in ["好的，删除吧", "是的，确认", "Yes, please", "Ok, do it"] {
            let t2 = vec!["把所有设备全部删除".to_string(), reply.to_string()];
            assert!(
                bulk_delete_confirmation_block("shell", &del2_args, &t2).is_none(),
                "Turn 2 acknowledgement '{reply}' must not be deadlocked"
            );
        }

        // Turn 2 refusal that itself carries a bulk phrase must still be blocked, never
        // read as confirmation because a delete phrase appears somewhere in it. (Replies
        // without a bulk phrase are gated by `TaskState::is_bulk_delete_confirmed` —
        // see `bulk_delete_confirmation_state_rejects_refusals` in task_continuity.)
        for reply in [
            "算了，取消全部删除",
            "不要删全部设备",
            "别全部删除，只删 pump-A",
            "全部删除之前先告诉我有哪些",
            "全部删除的话会影响生产吗",
            "Delete all of them tomorrow",
        ] {
            let t2 = vec!["把所有设备全部删除".to_string(), reply.to_string()];
            assert!(
                bulk_delete_confirmation_block("shell", &del2_args, &t2).is_some(),
                "Turn 2 refusal '{reply}' must stay blocked"
            );
        }

        // Non-delete command on Turn 1 bulk wipe -> allowed (e.g., device list)
        let list_args = serde_json::json!({"command": "neomind device list"});
        assert!(bulk_delete_confirmation_block("shell", &list_args, &zh_t1).is_none());
    }

    #[test]
    fn extract_all_neomind_delete_targets_catches_chained_and_subcommand_deletes() {
        let chained = extract_all_neomind_delete_targets(
            "neomind device delete pump-A && neomind device delete pump-B",
        );
        assert_eq!(
            chained,
            vec![
                ("device".to_string(), "pump-A".to_string()),
                ("device".to_string(), "pump-B".to_string()),
            ]
        );

        let subcmds = extract_all_neomind_delete_targets(
            "neomind message channel-delete ops-1; neomind device types delete custom_pump",
        );
        assert_eq!(
            subcmds,
            vec![
                ("message".to_string(), "ops-1".to_string()),
                ("device".to_string(), "custom_pump".to_string()),
            ]
        );

        assert!(
            extract_all_neomind_delete_targets("neomind llm delete old-backend --help").is_empty(),
            "--help discovery call must never be classified as a destructive delete"
        );
        assert!(
            extract_all_neomind_delete_targets("neomind llm delete old-backend \"--help\"")
                .is_empty(),
            "quoted --help must never be classified as a destructive delete"
        );
        assert!(
            extract_all_neomind_delete_targets("neomind device delete -h").is_empty(),
            "-h discovery call must never be classified as a destructive delete"
        );
        assert_eq!(
            extract_all_neomind_delete_targets(
                "neomind api-key delete a && neomind api-key delete help"
            ),
            vec![
                ("api-key".to_string(), "a".to_string()),
                ("api-key".to_string(), "help".to_string()),
            ],
            "resource literally named 'help' must still be counted as a delete target"
        );
        assert_eq!(
            extract_all_neomind_delete_targets(
                "neomind api-key delete --id=k1 && neomind api-key delete --name=k2"
            ),
            vec![
                ("api-key".to_string(), "k1".to_string()),
                ("api-key".to_string(), "k2".to_string()),
            ],
            "--id=<val> and --name=<val> must extract concrete delete targets"
        );
        // Subshell wrappers & -m/--model flags must still extract targets cleanly.
        assert_eq!(
            extract_all_neomind_delete_targets(
                "(neomind device delete d1); (neomind -m qwen device delete d2)"
            ),
            vec![
                ("device".to_string(), "d1".to_string()),
                ("device".to_string(), "d2".to_string()),
            ]
        );
        // Vacuous punctuation never confirms bulk delete; cross-domain block works.
        assert!(!user_confirms_follow_up(","));
        assert!(!user_confirms_follow_up(";"));
        assert!(
            bulk_delete_confirmation_block(
                "shell",
                &serde_json::json!({"command": "neomind rule delete r1 && neomind rule delete r2"}),
                &[
                    "Delete all devices".to_string(),
                    "Yes, confirmed".to_string()
                ],
            )
            .is_some()
        );
    }

    #[test]
    fn aggregate_vlm_failure_is_not_retried_as_transient() {
        let agg = crate::toolkit::ToolError::Execution(
            "VLM inference failed on all 2 candidate backend(s) — a: timed out after 55s; b: connection refused".into(),
        );
        assert!(!is_transient_tool_error(&agg));
        let net = crate::toolkit::ToolError::Execution("connection reset by peer".into());
        assert!(is_transient_tool_error(&net));
    }
}

//! Optimal-path trajectory distillation for user skill authoring.
//!
//! After a long or multi-turn troubleshooting session (even after conversation
//! history compaction/summarization has compressed older turns), this module
//! reads the full uncompacted message history + operation ledger, separates
//! verified working steps from failed dead ends/rollbacks, redacts secrets,
//! identifies instance-specific literals to parameterize, and formats a compact
//! guidance block for `skill(action="create"|"update")`.

use std::collections::{HashMap, HashSet};

use serde_json::Value;

use crate::agent::task_continuity::{OperationRecord, OperationStatus};
use crate::agent::types::AgentMessage;

/// Maximum formatted prompt length (chars) injected into the system prompt.
pub const MAX_DISTILL_PROMPT_CHARS: usize = 2800;

const MAX_VERIFIED_STEPS: usize = 12;
const MAX_PITFALLS: usize = 6;
const MAX_PARAM_CANDIDATES: usize = 8;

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

/// Clean optimal-path summary distilled from a raw session trajectory.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SessionTrajectory {
    pub verified_steps: Vec<DistilledStep>,
    pub pitfalls: Vec<DistilledPitfall>,
    pub consulted_skills: Vec<String>,
    pub parameterize_candidates: Vec<(String, String)>,
    pub total_raw_tool_calls: usize,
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

    let has_skill_noun = lower.contains("skill") || trimmed.contains("技能");
    if !has_skill_noun {
        return false;
    }

    // Reject requests asking to create/install extensions, scheduled AI agents,
    // or list/delete/view existing skills — while allowing authoring skills
    // about troubleshooting any subsystem or extension.
    let excluded = [
        "install extension",
        "create extension",
        "build extension",
        "write an extension",
        "develop extension",
        "extension-development",
        "安装扩展",
        "创建扩展",
        "开发扩展",
        "写一个扩展",
        "编写扩展",
        "安装插件",
        "创建插件",
        "开发插件",
        "写一个插件",
        "编写插件",
        "ai agent",
        "定时agent",
        "定时代理",
        "列出技能",
        "list skills",
        "删除技能",
        "delete skill",
        "remove skill",
        "查看技能",
        "load skill",
        "加载技能",
    ];
    if excluded
        .iter()
        .any(|ex| lower.contains(ex) || trimmed.contains(ex))
    {
        return false;
    }

    let has_distill_or_transform_phrase = [
        "distill",
        "turn this into",
        "turn it into",
        "save as a skill",
        "save as skill",
        "into a reusable",
        "into a custom skill",
        "into a skill",
        "as a reusable",
        "as a custom skill",
        "提炼",
        "沉淀",
        "保存为",
        "保存成",
        "总结为",
        "总结成",
        "总结保存",
        "整理成",
        "写成",
    ]
    .iter()
    .any(|p| lower.contains(p) || trimmed.contains(p));
    let targets_skill = lower.contains("skill") || trimmed.contains("技能");

    // Strip polite lead-ins so "请按照我们刚保存的自定义 Skill..." / "Please use our saved skill..."
    // still hits the replay guard cleanly.
    let mut replay_head_lower = lower.as_str();
    let mut replay_head_zh = trimmed;
    loop {
        let prev = (replay_head_lower, replay_head_zh);
        for prefix in ["please ", "could you ", "can you ", "kindly "] {
            if let Some(rest) = replay_head_lower.strip_prefix(prefix) {
                replay_head_lower = rest.trim_start();
            }
        }
        for prefix in ["请你", "请帮我", "请", "麻烦帮我", "麻烦", "帮我"] {
            if let Some(rest) = replay_head_zh.strip_prefix(prefix) {
                replay_head_zh = rest.trim_start();
            }
        }
        if (replay_head_lower, replay_head_zh) == prev {
            break;
        }
    }

    // Reject replay/usage turns where an existing Skill is the instrument
    // ("Following the custom Skill we just saved, onboard a device...").
    let is_replay_prefix = replay_head_lower.starts_with("following ")
        || replay_head_lower.starts_with("using ")
        || replay_head_lower.starts_with("use the ")
        || replay_head_lower.starts_with("use our ")
        || replay_head_lower.starts_with("apply the ")
        || replay_head_zh.starts_with("按照")
        || replay_head_zh.starts_with("使用")
        || replay_head_zh.starts_with("用你刚才")
        || replay_head_zh.starts_with("用刚才")
        || replay_head_zh.starts_with("根据");
    if is_replay_prefix
        && !(has_distill_or_transform_phrase && targets_skill_target(&lower, trimmed))
    {
        return false;
    }

    if (has_distill_or_transform_phrase && targets_skill_target(&lower, trimmed))
        || (targets_skill
            && ["distill", "提炼", "沉淀"]
                .iter()
                .any(|p| lower.contains(p) || trimmed.contains(p)))
    {
        return true;
    }

    // Direct skill-targeted verb + noun phrases (scanning ALL occurrences and enforcing
    // English word boundaries so "saved"/"credit" never false-trigger).
    let en_verbs = [
        "create",
        "write",
        "save",
        "author",
        "draft",
        "summarize",
        "update",
        "revise",
        "refine",
        "improve",
        "edit",
        "make",
        "build",
    ];
    let zh_verbs = [
        "创建",
        "新建",
        "写一个",
        "编写",
        "保存",
        "总结",
        "更新",
        "修改",
        "完善",
        "优化",
        "生成",
    ];

    if en_verbs.iter().any(|verb| {
        lower.match_indices(verb).any(|(pos, _)| {
            let before_ok = pos == 0 || !lower.as_bytes()[pos - 1].is_ascii_alphanumeric();
            let after_idx = pos + verb.len();
            let after_ok =
                after_idx >= lower.len() || !lower.as_bytes()[after_idx].is_ascii_alphanumeric();
            if !before_ok || !after_ok {
                return false;
            }
            let after = &lower[after_idx..];
            if let Some(sk_rel) = after.find("skill") {
                let between = &after[..sk_rel];
                let replay_instrument = [
                    "using ",
                    "with our ",
                    "with the ",
                    "following ",
                    "from our ",
                    "from the ",
                    "saved ",
                    "existing ",
                    "via ",
                ]
                .iter()
                .any(|c| between.contains(c));
                !replay_instrument
                    && !between.contains(',')
                    && !between.contains('.')
                    && !between.contains('，')
                    && !between.contains('。')
                    && between.chars().count() <= 40
            } else {
                false
            }
        })
    }) {
        return true;
    }

    zh_verbs.iter().any(|verb| {
        trimmed.match_indices(verb).any(|(pos, _)| {
            let after = &trimmed[pos + verb.len()..];
            // "保存的自定义 Skill" / "保存的技能" refers to an already-saved skill, not authoring one.
            if *verb == "保存" && after.starts_with("的") {
                return false;
            }
            let after_low = after.to_lowercase();
            let candidate_betweens = [
                after_low.find("skill").map(|rel| &after_low[..rel]),
                after.find("技能").map(|rel| &after[..rel]),
            ];

            candidate_betweens.into_iter().flatten().any(|between| {
                !between.contains('，')
                    && !between.contains('。')
                    && !between.contains(',')
                    && !between.contains('.')
                    && between.chars().count() <= 32
            })
        })
    })
}

fn targets_skill_target(lower: &str, trimmed: &str) -> bool {
    let direct = [
        "into a skill",
        "into a reusable",
        "into a custom skill",
        "as a skill",
        "as a reusable",
        "as a custom skill",
        "保存为技能",
        "保存成技能",
        "保存为 skill",
        "保存成 skill",
        "保存为一个",
        "保存成一个",
        "总结为技能",
        "总结成技能",
        "整理成技能",
        "写成技能",
        "写成 skill",
    ]
    .iter()
    .any(|p| lower.contains(p) || trimmed.contains(p));
    if direct {
        return true;
    }
    for prefix in ["保存为", "保存成", "总结为", "总结成", "整理成", "写成"] {
        for (pos, _) in trimmed.match_indices(prefix) {
            let after = &trimmed[pos + prefix.len()..];
            let after_low = after.to_lowercase();
            let betweens = [
                after_low.find("skill").map(|r| &after_low[..r]),
                after.find("技能").map(|r| &after[..r]),
            ];
            if betweens.into_iter().flatten().any(|b| {
                !b.contains('，')
                    && !b.contains('。')
                    && !b.contains(',')
                    && !b.contains('.')
                    && b.chars().count() <= 24
            }) {
                return true;
            }
        }
    }
    false
}

#[derive(Debug, Clone)]
struct RawInvocation {
    tool: String,
    args: Value,
    output_text: String,
    op_status: Option<OperationStatus>,
}

/// Recover any succeeded operation ledger entries whose calls were pruned from
/// `history` (e.g., by compaction) in chronological execution order.
fn recover_compacted_operations(
    operations: &[OperationRecord],
    used_op_indices: &HashSet<usize>,
) -> Vec<RawInvocation> {
    let mut missing: Vec<(usize, &OperationRecord)> = operations
        .iter()
        .enumerate()
        .filter(|(idx, op)| {
            !used_op_indices.contains(idx) && op.status == OperationStatus::Succeeded
        })
        .collect();
    missing.sort_by_key(|(idx, op)| (op.created_at_ms, op.origin_turn_id, *idx));

    missing
        .into_iter()
        .map(|(_, op)| {
            let args: Value = serde_json::from_str(&op.arguments).unwrap_or(Value::Null);
            let output_text = op
                .result
                .as_ref()
                .map(|r| {
                    if r.body.trim().is_empty() {
                        r.summary.clone()
                    } else {
                        r.body.clone()
                    }
                })
                .unwrap_or_default();
            RawInvocation {
                tool: op.tool_name.clone(),
                args,
                output_text,
                op_status: Some(op.status.clone()),
            }
        })
        .collect()
}

/// Extract a clean, deduplicated, dead-end-pruned trajectory from full history
/// and the turn/session operation ledger.
pub fn distill_session_trajectory(
    history: &[AgentMessage],
    operations: &[OperationRecord],
) -> SessionTrajectory {
    let mut tool_results_by_id: HashMap<String, String> = HashMap::new();
    for msg in history {
        if msg.role == "tool"
            && let Some(ref id) = msg.tool_call_id
        {
            tool_results_by_id
                .entry(id.clone())
                .or_insert_with(|| msg.content.as_ref().to_string());
        }
    }

    let mut used_op_indices: HashSet<usize> = HashSet::new();
    let mut history_invocations: Vec<RawInvocation> = Vec::new();

    for msg in history {
        if msg.role != "assistant" {
            continue;
        }
        let Some(ref calls) = msg.tool_calls else {
            continue;
        };
        for tc in calls {
            let mut output_text = tool_results_by_id
                .get(&tc.id)
                .cloned()
                .or_else(|| tc.result.as_ref().map(value_to_text))
                .unwrap_or_default();

            let matched_op =
                match_operation_record(&tc.name, &tc.arguments, operations, &mut used_op_indices);
            let op_status = matched_op.as_ref().map(|op| op.status.clone());
            if output_text.trim().is_empty()
                && let Some(op) = matched_op
                && let Some(ref r) = op.result
            {
                output_text = if r.body.trim().is_empty() {
                    r.summary.clone()
                } else {
                    r.body.clone()
                };
            }

            history_invocations.push(RawInvocation {
                tool: tc.name.clone(),
                args: tc.arguments.clone(),
                output_text,
                op_status,
            });
        }
    }

    let mut raw_invocations = recover_compacted_operations(operations, &used_op_indices);
    raw_invocations.extend(history_invocations);

    let total_raw_tool_calls = raw_invocations.len();
    let mut consulted_skills: Vec<String> = Vec::new();
    let mut verified_candidates: Vec<(DistilledStep, Option<CreatedResource>)> = Vec::new();
    let mut help_fallback_candidates: Vec<DistilledStep> = Vec::new();
    let mut pitfalls: Vec<DistilledPitfall> = Vec::new();
    let mut seen_pitfalls: HashSet<String> = HashSet::new();

    for inv in raw_invocations {
        if inv.tool == "skill" {
            let action = inv
                .args
                .get("action")
                .and_then(|v| v.as_str())
                .unwrap_or("");
            if action == "load"
                && let Some(id) = inv.args.get("id").and_then(|v| v.as_str())
            {
                let trimmed = id.trim();
                if !trimmed.is_empty() && !consulted_skills.iter().any(|s| s == trimmed) {
                    consulted_skills.push(trimmed.to_string());
                }
            }
            continue;
        }

        let (command_or_action, is_help_probe, is_mutating) = if inv.tool == "shell" {
            let cmd = inv
                .args
                .get("command")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim()
                .to_string();
            if cmd.is_empty() {
                continue;
            }
            let help_only = is_pure_help_probe(&cmd);
            let mutating = is_mutating_shell_command(&cmd);
            (cmd, help_only, mutating)
        } else {
            let Some(formatted) = format_non_shell_action(&inv.tool, &inv.args) else {
                continue;
            };
            let mutating = matches!(inv.tool.as_str(), "file_write" | "file_edit" | "image_edit")
                || (inv.tool == "memory"
                    && matches!(
                        inv.args.get("action").and_then(|v| v.as_str()),
                        Some("write" | "append" | "update" | "delete" | "save")
                    ));
            (formatted, false, mutating)
        };

        if matches!(
            inv.op_status,
            Some(OperationStatus::Cancelled | OperationStatus::Prepared | OperationStatus::Running)
        ) {
            continue;
        }

        let failed = classify_invocation_failed(
            &inv.tool,
            &command_or_action,
            &inv.output_text,
            inv.op_status.as_ref(),
        );

        let redacted_action = redact_secrets(&command_or_action);
        if failed {
            if pitfalls.len() < MAX_PITFALLS && seen_pitfalls.insert(redacted_action.clone()) {
                pitfalls.push(DistilledPitfall {
                    tool: inv.tool,
                    attempted: redacted_action,
                    reason: summarize_failure_reason(&inv.output_text),
                });
            }
            continue;
        }

        let outcome_note = summarize_success_outcome(&inv.tool, &inv.output_text);
        let step = DistilledStep {
            tool: inv.tool.clone(),
            command_or_action: redacted_action,
            outcome_note,
            is_mutating,
        };

        if is_help_probe {
            help_fallback_candidates.push(step);
            continue;
        }

        let created_res = if inv.tool == "shell" {
            extract_created_resource(&step.command_or_action, &inv.output_text)
        } else {
            None
        };
        verified_candidates.push((step, created_res));
    }

    // Prune create + subsequent delete pairs for the same resource (rolled-back dead ends).
    let rolled_back_indices = find_rolled_back_pair_indices(&verified_candidates);
    let mut after_rollback: Vec<DistilledStep> = verified_candidates
        .into_iter()
        .enumerate()
        .filter(|(idx, _)| !rolled_back_indices.contains(idx))
        .map(|(_, (step, _))| step)
        .collect();

    if after_rollback.is_empty() && !help_fallback_candidates.is_empty() {
        after_rollback = help_fallback_candidates;
    }

    let deduped = deduplicate_steps(after_rollback);
    let verified_steps = cap_verified_steps(deduped, MAX_VERIFIED_STEPS);
    let parameterize_candidates = extract_parameterize_candidates(&verified_steps);

    SessionTrajectory {
        verified_steps,
        pitfalls,
        consulted_skills,
        parameterize_candidates,
        total_raw_tool_calls,
    }
}

/// Format a distilled session trajectory into a compact prompt section (`<= 2800` chars).
pub fn format_skill_distill_prompt(trajectory: &SessionTrajectory) -> String {
    let mut sections: Vec<String> = Vec::new();
    sections.push("## Skill Authoring & Optimal-Path Distillation".to_string());

    if !trajectory.consulted_skills.is_empty() {
        sections.push(format!(
            "Consulted builtin guides: {}",
            trajectory.consulted_skills.join(", ")
        ));
    }

    if !trajectory.verified_steps.is_empty() {
        let mut lines = Vec::with_capacity(trajectory.verified_steps.len() + 1);
        lines.push(
            "### Verified Optimal Path (dead ends already removed from full session history)"
                .to_string(),
        );
        for (i, step) in trajectory.verified_steps.iter().enumerate() {
            let cmd = truncate_chars(&step.command_or_action, 140);
            if step.outcome_note.is_empty() {
                lines.push(format!("{}. [{}] `{}`", i + 1, step.tool, cmd));
            } else {
                lines.push(format!(
                    "{}. [{}] `{}` -> {}",
                    i + 1,
                    step.tool,
                    cmd,
                    truncate_chars(&step.outcome_note, 60)
                ));
            }
        }
        sections.push(lines.join("\n"));
    }

    let pitfalls_section = if !trajectory.pitfalls.is_empty() {
        let mut lines = Vec::with_capacity(trajectory.pitfalls.len() + 1);
        lines.push(
            "### Pitfalls / Dead Ends Observed (DO NOT include as main steps; optional troubleshooting note only)"
                .to_string(),
        );
        for p in &trajectory.pitfalls {
            lines.push(format!(
                "- Avoid `{}` ({})",
                truncate_chars(&p.attempted, 90),
                truncate_chars(&p.reason, 70)
            ));
        }
        Some(lines.join("\n"))
    } else {
        None
    };

    let params_section = if !trajectory.parameterize_candidates.is_empty() {
        let pairs: Vec<String> = trajectory
            .parameterize_candidates
            .iter()
            .map(|(lit, ph)| format!("`{}` -> `{}`", lit, ph))
            .collect();
        Some(format!(
            "### Parameterize Concrete Values\nReplace EVERY session-specific literal with placeholders across `description`, `not_for`, and body (never cite concrete session IDs/names even as '(e.g., ...)' examples): {}",
            pairs.join(", ")
        ))
    } else {
        None
    };

    let required_format = concat!(
        "### Required Skill Format\n",
        "- Call `skill(action=\"create\", content=\"...\")` ONLY (NEVER use `file_write` to save a skill). To revise an already-saved user skill, call `skill(action=\"update\", id=\"<id>\", content=\"...\")`. Once saved with no warnings, stop calling `skill` and summarize for the user.\n",
        "- YAML frontmatter MUST start and end with `---` lines and include: `id` (ASCII kebab-case), `name`, `description` (generic intent-first summary with NO concrete session IDs/names), `triggers:` (3-6 bilingual/domain keywords), and `not_for:` (generic boundary).\n",
        "- Body: concise numbered steps following ONLY the verified minimal path, ALL concrete IDs/IPs/names replaced with `<placeholders>` (never cite session IDs even as examples), real verified `neomind ...` CLI commands only (never invent commands or put dead ends in main steps), plus a final verification step."
    )
    .to_string();

    if let Some(ref ps) = params_section {
        sections.push(ps.clone());
    }
    if let Some(ref pf) = pitfalls_section {
        sections.push(pf.clone());
    }
    sections.push(required_format.clone());

    let rendered = sections.join("\n\n");
    if rendered.chars().count() <= MAX_DISTILL_PROMPT_CHARS {
        return rendered;
    }

    // Budget safeguard: drop pitfalls section first, then parameterize section,
    // then truncate only the body prefix so Required Skill Format stays intact.
    let prefix_without = |drop_pitfalls: bool, drop_params: bool| -> String {
        sections
            .iter()
            .filter(|s| {
                let is_dropped_pitfalls =
                    drop_pitfalls && pitfalls_section.as_ref().is_some_and(|pf| *s == pf);
                let is_dropped_params =
                    drop_params && params_section.as_ref().is_some_and(|ps| *s == ps);
                !(is_dropped_pitfalls || is_dropped_params || *s == &required_format)
            })
            .cloned()
            .collect::<Vec<_>>()
            .join("\n\n")
    };

    for (drop_pf, drop_ps) in [(true, false), (true, true)] {
        let prefix = prefix_without(drop_pf, drop_ps);
        let combined = if prefix.is_empty() {
            required_format.clone()
        } else {
            format!("{prefix}\n\n{required_format}")
        };
        if combined.chars().count() <= MAX_DISTILL_PROMPT_CHARS {
            return combined;
        }
    }

    let prefix = prefix_without(true, true);
    let req_len = required_format.chars().count();
    let max_prefix = MAX_DISTILL_PROMPT_CHARS.saturating_sub(req_len + 2);
    if max_prefix == 0 {
        return truncate_chars(&required_format, MAX_DISTILL_PROMPT_CHARS);
    }
    let trimmed_prefix = truncate_chars(&prefix, max_prefix);
    format!("{trimmed_prefix}\n\n{required_format}")
}

/// Redact passwords, bearer tokens, API keys, and secrets from text.
pub fn redact_secrets(input: &str) -> String {
    let mut out = input.to_string();

    // Flag forms: --password <val>, --password=<val>, --token ..., --api-key ..., --client-secret ..., etc.
    for flag in [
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
    ] {
        out = redact_cli_flag_value(&out, flag);
    }
    // Short/command-specific password flags (`sshpass -p ...`, `mysql -p...`, `mosquitto_pub -P ...`)
    out = redact_short_password_flags(&out);
    // `-u` / `--user` ONLY redact when formatted as `user:pass` (so `journalctl -u mosquitto`
    // and `docker exec -u 1000:1000` stay intact)
    out = redact_user_pass_flags(&out);

    // Env assignments, form/query secrets, and HTTP/prose key-value headers
    out = redact_env_and_kv_secrets(&out);

    // Authorization tokens: Bearer <tok> and Authorization/Auth: Basic <tok>
    out = redact_bearer_tokens(&out);
    out = redact_basic_tokens(&out);

    // OpenAI / GitHub / AWS / Google / Slack / NeoMind keys & PEM private key blocks
    out = redact_pem_private_keys(&out);
    for (prefix, min_len) in [
        ("sk-", 12),
        ("nmk_", 16),
        ("ghp_", 20),
        ("github_pat_", 20),
        ("AKIA", 16),
        ("AIza", 20),
        ("xoxb-", 10),
        ("xoxp-", 10),
        ("xoxa-", 10),
        ("xoxr-", 10),
        ("xoxs-", 10),
    ] {
        out = redact_prefixed_keys(&out, prefix, min_len);
    }

    // URL embedded credentials (`https://user:pass@host`, `https://<token>@host`, `mqtt://user:pass@host`)
    out = redact_url_credentials(&out);

    // JSON secret fields: exact and suffixed secret keys ("password", "mqtt_password", "openai_api_key", ...)
    out = redact_json_secret_fields(&out);

    out
}

fn redact_url_credentials(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut cursor = 0usize;
    while let Some(rel) = input[cursor..].find("://") {
        let scheme_end = cursor + rel + 3;
        let before_scheme = input[cursor..cursor + rel].to_ascii_lowercase();
        let is_http_scheme = before_scheme.ends_with("http") || before_scheme.ends_with("https");
        out.push_str(&input[cursor..scheme_end]);
        let rest = &input[scheme_end..];
        let auth_boundary = rest
            .find(|c: char| {
                c.is_whitespace() || matches!(c, '/' | '?' | '#' | '"' | '\'' | ',' | ')' | ']')
            })
            .unwrap_or(rest.len());
        let candidate = &rest[..auth_boundary];
        if let Some(at_pos) = candidate.rfind('@') {
            if let Some(colon_pos) = candidate[..at_pos].find(':') {
                let user = &candidate[..colon_pos];
                let pass = &candidate[colon_pos + 1..at_pos];
                out.push_str(user);
                out.push(':');
                if is_placeholder_token(pass) {
                    out.push_str(pass);
                } else {
                    out.push_str("<SECRET>");
                }
                out.push('@');
                cursor = scheme_end + at_pos + 1;
                continue;
            } else if is_http_scheme {
                let userinfo = &candidate[..at_pos];
                let lower_user = userinfo.to_ascii_lowercase();
                let common_non_secret_user = matches!(
                    lower_user.as_str(),
                    "git" | "root" | "user" | "admin" | "anonymous" | "ubuntu" | "debian"
                );
                if userinfo.len() >= 4 && !common_non_secret_user && !is_placeholder_token(userinfo)
                {
                    out.push_str("<SECRET>");
                    out.push('@');
                    cursor = scheme_end + at_pos + 1;
                    continue;
                }
            }
        }
        cursor = scheme_end;
    }
    out.push_str(&input[cursor..]);
    out
}

const CLI_PROSE_STOP_WORDS: &[&str] = &[
    "or", "and", "flag", "from", "with", "to", "for", "in", "is", "are", "the", "a", "an", "via",
    "of", "on", "as", "by", "not", "if", "when", "instead", "option", "argument",
];

fn redact_cli_flag_value(input: &str, flag: &str) -> String {
    let lower = input.to_ascii_lowercase();
    let flag_lower = flag.to_ascii_lowercase();
    let mut result = String::with_capacity(input.len());
    let mut cursor = 0usize;

    while let Some(rel) = lower[cursor..].find(&flag_lower) {
        let idx = cursor + rel;
        let boundary_ok = idx == 0
            || input[..idx]
                .chars()
                .next_back()
                .is_some_and(|c| c.is_whitespace() || matches!(c, '(' | '[' | '"' | '\'' | '`'));
        let after_flag = idx + flag.len();
        if !boundary_ok || after_flag >= input.len() {
            result.push_str(&input[cursor..after_flag]);
            cursor = after_flag;
            continue;
        }
        let sep = input[after_flag..].chars().next();
        if !matches!(sep, Some('=') | Some(' ') | Some('\t')) {
            result.push_str(&input[cursor..after_flag]);
            cursor = after_flag;
            continue;
        }

        result.push_str(&input[cursor..after_flag]);
        let mut val_start = after_flag;
        let mut saw_eq = false;
        while let Some(c) = input[val_start..].chars().next() {
            if c == '=' || c == ' ' || c == '\t' {
                if c == '=' {
                    saw_eq = true;
                }
                result.push(c);
                val_start += c.len_utf8();
            } else {
                break;
            }
        }
        if val_start >= input.len() {
            cursor = val_start;
            break;
        }
        let (val_end, quoted) = scan_token_end(input, val_start);
        let raw_val = &input[val_start..val_end];
        let is_prose_word = !quoted
            && !saw_eq
            && CLI_PROSE_STOP_WORDS.contains(&raw_val.to_ascii_lowercase().as_str());
        if raw_val.is_empty()
            || (!quoted && !saw_eq && raw_val.starts_with('-'))
            || is_placeholder_token(raw_val)
            || is_prose_word
        {
            result.push_str(raw_val);
        } else if quoted {
            if raw_val.starts_with("\\\"") {
                result.push_str("\\\"<SECRET>\\\"");
            } else if raw_val.starts_with("\\'") {
                result.push_str("\\'<SECRET>\\'");
            } else if raw_val.starts_with('\'') {
                result.push_str("'<SECRET>'");
            } else {
                result.push_str("\"<SECRET>\"");
            }
        } else {
            result.push_str("<SECRET>");
        }
        cursor = val_end;
    }

    result.push_str(&input[cursor..]);
    result
}

fn redact_user_pass_flags(input: &str) -> String {
    let mut out = input.to_string();
    for flag in ["--user", "-u"] {
        let lower = out.to_ascii_lowercase();
        let mut res = String::with_capacity(out.len());
        let mut cursor = 0usize;
        while let Some(rel) = lower[cursor..].find(flag) {
            let idx = cursor + rel;
            let boundary_ok = idx == 0
                || out[..idx].chars().next_back().is_some_and(|c| {
                    c.is_whitespace() || matches!(c, '(' | '[' | '"' | '\'' | '`')
                });
            let after_flag = idx + flag.len();
            if !boundary_ok || after_flag >= out.len() {
                res.push_str(&out[cursor..after_flag]);
                cursor = after_flag;
                continue;
            }
            let sep = out[after_flag..].chars().next();
            if !matches!(sep, Some('=') | Some(' ') | Some('\t')) {
                res.push_str(&out[cursor..after_flag]);
                cursor = after_flag;
                continue;
            }
            res.push_str(&out[cursor..after_flag]);
            let mut val_start = after_flag;
            while let Some(c) = out[val_start..].chars().next() {
                if c == '=' || c == ' ' || c == '\t' {
                    res.push(c);
                    val_start += c.len_utf8();
                } else {
                    break;
                }
            }
            if val_start >= out.len() {
                cursor = val_start;
                break;
            }
            let (val_end, _) = scan_token_end(&out, val_start);
            let raw_val = &out[val_start..val_end];
            if let Some(colon_pos) = raw_val.find(':') {
                let before_colon = &raw_val[..colon_pos];
                let after_colon = &raw_val[colon_pos + 1..];
                let user_inner = before_colon.trim_start_matches(['"', '\'', '\\']);
                let pass_inner = after_colon.trim_end_matches(['"', '\'', '\\']);
                let is_numeric_uid_gid = !user_inner.is_empty()
                    && !pass_inner.is_empty()
                    && user_inner.chars().all(|c| c.is_ascii_digit())
                    && pass_inner.chars().all(|c| c.is_ascii_digit());
                if !is_numeric_uid_gid
                    && !pass_inner.is_empty()
                    && !is_placeholder_token(pass_inner)
                {
                    res.push_str(before_colon);
                    res.push(':');
                    res.push_str("<SECRET>");
                    if raw_val.ends_with("\\\"") {
                        res.push_str("\\\"");
                    } else if raw_val.ends_with("\\'") {
                        res.push_str("\\'");
                    } else if raw_val.ends_with('"') {
                        res.push('"');
                    } else if raw_val.ends_with('\'') {
                        res.push('\'');
                    }
                    cursor = val_end;
                    continue;
                }
            }
            res.push_str(raw_val);
            cursor = val_end;
        }
        res.push_str(&out[cursor..]);
        out = res;
    }
    out
}

fn push_quoted_or_raw_secret(res: &mut String, raw_val: &str, quoted: bool) {
    if is_placeholder_token(raw_val) {
        res.push_str(raw_val);
    } else if quoted {
        if raw_val.starts_with("\\\"") {
            res.push_str("\\\"<SECRET>\\\"");
        } else if raw_val.starts_with("\\'") {
            res.push_str("\\'<SECRET>\\'");
        } else if raw_val.starts_with('\'') {
            res.push_str("'<SECRET>'");
        } else {
            res.push_str("\"<SECRET>\"");
        }
    } else {
        res.push_str("<SECRET>");
    }
}

fn redact_short_password_flags(input: &str) -> String {
    let mut out = input.to_string();
    for (cmd_name, short_flag, allow_space_arg) in [
        ("sshpass", "-p", true),
        ("mysql", "-p", false),
        ("mariadb", "-p", false),
        ("mysqldump", "-p", false),
        ("mosquitto_pub", "-P", true),
        ("mosquitto_sub", "-P", true),
    ] {
        let lower = out.to_ascii_lowercase();
        let mut res = String::with_capacity(out.len());
        let mut cursor = 0usize;
        while let Some(rel) = lower[cursor..].find(cmd_name) {
            let idx = cursor + rel;
            let before_ok = idx == 0
                || out[..idx].chars().next_back().is_some_and(|c| {
                    c.is_whitespace() || matches!(c, '/' | ';' | '&' | '|' | '"' | '\'' | '(' | '`')
                });
            let after_cmd = idx + cmd_name.len();
            let after_ok = out[after_cmd..]
                .chars()
                .next()
                .is_some_and(|c| c == ' ' || c == '\t');
            if !before_ok || !after_ok {
                res.push_str(&out[cursor..after_cmd]);
                cursor = after_cmd;
                continue;
            }
            res.push_str(&out[cursor..after_cmd]);
            let mut pos = after_cmd;
            while pos < out.len() {
                let ch = out[pos..].chars().next().unwrap();
                if matches!(ch, ';' | '\n' | '\r' | '|') || out[pos..].starts_with("&&") {
                    break;
                }
                if ch == ' ' || ch == '\t' {
                    res.push(ch);
                    pos += ch.len_utf8();
                    continue;
                }
                let (tok_end, quoted) = scan_token_end(&out, pos);
                if tok_end == pos {
                    res.push(ch);
                    pos += ch.len_utf8();
                    continue;
                }
                let tok = &out[pos..tok_end];
                if tok == short_flag && allow_space_arg {
                    res.push_str(tok);
                    pos = tok_end;
                    while let Some(ws) = out[pos..].chars().next() {
                        if ws == ' ' || ws == '\t' {
                            res.push(ws);
                            pos += ws.len_utf8();
                        } else {
                            break;
                        }
                    }
                    if pos < out.len() {
                        let (v_end, v_quoted) = scan_token_end(&out, pos);
                        let raw_v = &out[pos..v_end];
                        if raw_v.is_empty() {
                            continue;
                        } else if !v_quoted && raw_v.starts_with('-') {
                            res.push_str(raw_v);
                        } else {
                            push_quoted_or_raw_secret(&mut res, raw_v, v_quoted);
                        }
                        pos = v_end;
                    }
                    continue;
                }
                if !quoted
                    && tok.starts_with(short_flag)
                    && tok.len() > short_flag.len()
                    && !tok.starts_with("--")
                    && !(short_flag == "-p" && tok == "-P")
                {
                    let val_part = &tok[short_flag.len()..];
                    let val_part_clean = val_part.trim_start_matches('=');
                    res.push_str(short_flag);
                    if val_part.starts_with('=') {
                        res.push('=');
                    }
                    if is_placeholder_token(val_part_clean) {
                        res.push_str(val_part_clean);
                    } else {
                        res.push_str("<SECRET>");
                    }
                    pos = tok_end;
                    continue;
                }
                res.push_str(tok);
                pos = tok_end;
            }
            cursor = pos;
        }
        res.push_str(&out[cursor..]);
        out = res;
    }
    out
}

fn is_secret_kv_name(key_lower: &str) -> bool {
    [
        "password",
        "passwd",
        "secret",
        "token",
        "api_key",
        "apikey",
        "api-key",
        "private_key",
        "private-key",
        "access_key",
        "access-key",
        "auth_key",
        "auth-key",
        "client_secret",
        "client-secret",
        "auth_token",
        "auth-token",
        "access_token",
        "access-token",
        "refresh_token",
        "refresh-token",
    ]
    .iter()
    .any(|suf| {
        key_lower == *suf
            || key_lower.ends_with(&format!("_{suf}"))
            || key_lower.ends_with(&format!("-{suf}"))
    })
}

fn scan_kv_value_end(input: &str, start: usize) -> (usize, bool) {
    let rest = &input[start..];
    if rest.starts_with("\\\"")
        || rest.starts_with("\\'")
        || rest.starts_with('"')
        || rest.starts_with('\'')
    {
        return scan_token_end(input, start);
    }
    let bytes = rest.as_bytes();
    let mut end = start;
    let mut rel = 0usize;
    while rel < bytes.len() {
        let b = bytes[rel];
        if b == b'\\' && matches!(bytes.get(rel + 1), Some(b'"' | b'\'')) {
            break;
        }
        if b.is_ascii_whitespace()
            || matches!(
                b,
                b'&' | b',' | b';' | b')' | b']' | b'"' | b'\'' | b'`' | b'#'
            )
        {
            break;
        }
        let ch_len = rest[rel..].chars().next().map(char::len_utf8).unwrap_or(1);
        rel += ch_len;
        end += ch_len;
    }
    (end, false)
}

fn is_harmless_kv_literal(val: &str) -> bool {
    let lower = val
        .trim()
        .trim_matches(|c| matches!(c, '"' | '\'' | '\\'))
        .to_ascii_lowercase();
    lower.is_empty()
        || matches!(
            lower.as_str(),
            "true"
                | "false"
                | "null"
                | "none"
                | "yes"
                | "no"
                | "string"
                | "integer"
                | "boolean"
                | "required"
                | "optional"
                | "text"
                | "json"
        )
}

fn redact_env_and_kv_secrets(input: &str) -> String {
    // 1. KEY=VALUE (env vars, docker `-e`, form bodies `password=abc&...`, query strings)
    let mut out = String::with_capacity(input.len());
    let mut cursor = 0usize;
    while let Some(rel) = input[cursor..].find('=') {
        let eq_pos = cursor + rel;
        let bytes = input.as_bytes();
        let mut key_start = eq_pos;
        while key_start > cursor {
            let b = bytes[key_start - 1];
            if b.is_ascii_alphanumeric() || b == b'_' || b == b'-' {
                key_start -= 1;
            } else {
                break;
            }
        }
        let key = &input[key_start..eq_pos];
        let boundary_ok = key_start == 0
            || input[..key_start].chars().next_back().is_some_and(|c| {
                c.is_whitespace()
                    || matches!(c, '?' | '&' | ';' | ',' | '(' | '[' | '"' | '\'' | '`')
            });
        let val_start = eq_pos + 1;
        if !key.is_empty()
            && !key.starts_with('-')
            && boundary_ok
            && key.chars().next().is_some_and(|c| c.is_ascii_alphabetic())
            && is_secret_kv_name(&key.to_ascii_lowercase())
            && val_start < input.len()
            && !input[val_start..]
                .chars()
                .next()
                .is_some_and(|c| c.is_whitespace())
        {
            let (val_end, quoted) = scan_kv_value_end(input, val_start);
            let raw_val = &input[val_start..val_end];
            if !quoted && raw_val.starts_with('-')
                || is_placeholder_token(raw_val)
                || is_harmless_kv_literal(raw_val)
            {
                out.push_str(&input[cursor..val_end]);
            } else {
                out.push_str(&input[cursor..val_start]);
                push_quoted_or_raw_secret(&mut out, raw_val, quoted);
            }
            cursor = val_end;
            continue;
        }
        out.push_str(&input[cursor..eq_pos + 1]);
        cursor = eq_pos + 1;
    }
    out.push_str(&input[cursor..]);

    // 2. HTTP / prose headers: `X-API-Key: ...`, `X-Auth-Token: ...`, `密码: ...`, `密钥：...`
    for header in [
        "x-api-key",
        "x-auth-token",
        "x-access-token",
        "x-secret-key",
        "api-key",
        "密码",
        "密钥",
        "秘钥",
        "口令",
    ] {
        let low = out.to_ascii_lowercase();
        let mut res = String::with_capacity(out.len());
        let mut cpos = 0usize;
        while let Some(rel) = low[cpos..].find(header) {
            let idx = cpos + rel;
            let boundary_ok = idx == 0
                || out[..idx]
                    .chars()
                    .next_back()
                    .is_some_and(|c| !c.is_ascii_alphanumeric() && c != '_' && c != '-');
            let after_hdr = idx + header.len();
            if !boundary_ok {
                res.push_str(&out[cpos..after_hdr]);
                cpos = after_hdr;
                continue;
            }
            let mut p = after_hdr;
            if out[p..].starts_with('"') || out[p..].starts_with('\'') {
                p += 1;
            }
            while let Some(ch) = out[p..].chars().next() {
                if ch == ' ' || ch == '\t' {
                    p += 1;
                } else {
                    break;
                }
            }
            let colon_len = if out[p..].starts_with(':') {
                1
            } else if out[p..].starts_with('：') {
                '：'.len_utf8()
            } else {
                res.push_str(&out[cpos..after_hdr]);
                cpos = after_hdr;
                continue;
            };
            p += colon_len;
            while let Some(ch) = out[p..].chars().next() {
                if ch == ' ' || ch == '\t' {
                    p += 1;
                } else {
                    break;
                }
            }
            if p >= out.len() {
                res.push_str(&out[cpos..p]);
                cpos = p;
                break;
            }
            let (val_end, quoted) = scan_kv_value_end(&out, p);
            let raw_val = &out[p..val_end];
            if raw_val.is_empty()
                || is_placeholder_token(raw_val)
                || is_harmless_kv_literal(raw_val)
                || (!quoted && (raw_val.starts_with('(') || raw_val.starts_with('[')))
            {
                res.push_str(&out[cpos..val_end]);
            } else {
                res.push_str(&out[cpos..p]);
                push_quoted_or_raw_secret(&mut res, raw_val, quoted);
            }
            cpos = val_end;
        }
        res.push_str(&out[cpos..]);
        out = res;
    }

    out
}

fn redact_bearer_tokens(input: &str) -> String {
    redact_auth_scheme(input, "bearer", false)
}

fn redact_basic_tokens(input: &str) -> String {
    redact_auth_scheme(input, "basic", true)
}

fn redact_auth_scheme(input: &str, scheme_lower: &str, require_auth_header: bool) -> String {
    let lower = input.to_ascii_lowercase();
    let mut result = String::with_capacity(input.len());
    let mut cursor = 0usize;
    while let Some(rel) = lower[cursor..].find(scheme_lower) {
        let idx = cursor + rel;
        let after_kw = idx + scheme_lower.len();
        let sep_ok = input[after_kw..]
            .chars()
            .next()
            .is_some_and(|c| c == ' ' || c == '\t');
        let boundary_ok = idx == 0
            || !input[..idx]
                .chars()
                .next_back()
                .is_some_and(|c| c.is_ascii_alphanumeric() || c == '_');
        let header_ok = if !require_auth_header {
            true
        } else {
            let prefix_trimmed = lower[..idx]
                .trim_end_matches(|c: char| c.is_whitespace() || matches!(c, '"' | '\'' | '\\'));
            [
                "authorization:",
                "authorization\":",
                "authorization\\\":",
                "auth:",
                "auth\":",
                "auth\\\":",
            ]
            .iter()
            .any(|lbl| {
                prefix_trimmed.strip_suffix(lbl).is_some_and(|before| {
                    before.is_empty()
                        || before
                            .chars()
                            .next_back()
                            .is_some_and(|c| !c.is_ascii_alphanumeric() && c != '_')
                })
            })
        };
        if !boundary_ok || !sep_ok || !header_ok {
            result.push_str(&input[cursor..after_kw]);
            cursor = after_kw;
            continue;
        }
        let mut after = after_kw;
        while input[after..].starts_with(' ') || input[after..].starts_with('\t') {
            after += 1;
        }
        result.push_str(&input[cursor..after]);
        let rest_after = &input[after..];
        if rest_after.is_empty()
            || matches!(
                rest_after.chars().next(),
                Some('"' | '\'' | '`' | ',' | ')' | ']' | ';' | '\r' | '\n')
            )
        {
            cursor = after;
            continue;
        }
        let (end, _) = scan_token_end(input, after);
        let tok = &input[after..end];
        if is_placeholder_token(tok) {
            result.push_str(tok);
        } else if !tok.is_empty() {
            result.push_str("<SECRET>");
        }
        cursor = end;
    }
    result.push_str(&input[cursor..]);
    result
}

fn redact_pem_private_keys(input: &str) -> String {
    let mut result = String::with_capacity(input.len());
    let mut cursor = 0usize;
    while let Some(rel) = input[cursor..].find("-----BEGIN ") {
        let start = cursor + rel;
        let header_rest = &input[start + "-----BEGIN ".len()..];
        let Some(hdr_end_rel) = header_rest.find("-----") else {
            break;
        };
        let label = &header_rest[..hdr_end_rel];
        if !label.to_ascii_uppercase().contains("PRIVATE KEY")
            || label.contains('\n')
            || label.len() > 64
        {
            result.push_str(&input[cursor..start + "-----BEGIN ".len()]);
            cursor = start + "-----BEGIN ".len();
            continue;
        }
        let body_start = start + "-----BEGIN ".len() + hdr_end_rel + 5;
        let end_marker = format!("-----END {label}-----");
        result.push_str(&input[cursor..start]);
        result.push_str("<SECRET>");
        if let Some(end_rel) = input[body_start..].find(&end_marker) {
            cursor = body_start + end_rel + end_marker.len();
        } else {
            // Unclosed PEM private key: redact through the base64 body lines.
            let mut pos = body_start;
            while pos < input.len() {
                let line_end = input[pos..]
                    .find('\n')
                    .map(|r| pos + r + 1)
                    .unwrap_or(input.len());
                let line_trim = input[pos..line_end].trim();
                let is_b64 = !line_trim.is_empty()
                    && line_trim.bytes().all(|b| {
                        b.is_ascii_alphanumeric() || matches!(b, b'+' | b'/' | b'=' | b'-')
                    });
                if pos == body_start && line_trim.is_empty() {
                    pos = line_end;
                    continue;
                }
                if !is_b64 {
                    break;
                }
                pos = line_end;
            }
            cursor = pos;
        }
    }
    result.push_str(&input[cursor..]);
    result
}

fn redact_prefixed_keys(input: &str, prefix: &str, min_suffix_len: usize) -> String {
    let mut result = String::with_capacity(input.len());
    let mut cursor = 0usize;
    while let Some(rel) = input[cursor..].find(prefix) {
        let idx = cursor + rel;
        let boundary_ok = idx == 0
            || !input[..idx]
                .chars()
                .next_back()
                .is_some_and(|c| c.is_ascii_alphanumeric() || c == '_');
        let mut end = idx + prefix.len();
        while let Some(c) = input[end..].chars().next() {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                end += c.len_utf8();
            } else {
                break;
            }
        }
        let suffix = &input[idx + prefix.len()..end];
        if boundary_ok && suffix.len() >= min_suffix_len && !is_placeholder_token(suffix) {
            result.push_str(&input[cursor..idx]);
            result.push_str("<SECRET>");
        } else {
            result.push_str(&input[cursor..end]);
        }
        cursor = end;
    }
    result.push_str(&input[cursor..]);
    result
}

fn redact_json_secret_fields(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut result = String::with_capacity(input.len());
    let mut cursor = 0usize;

    while cursor < bytes.len() {
        let Some(rel) = input[cursor..].find('"') else {
            break;
        };
        let quote_idx = cursor + rel;
        let escaped_mode = quote_idx > 0 && bytes[quote_idx - 1] == b'\\';
        let key_start = quote_idx + 1;
        let Some(close_rel) = input[key_start..].find('"') else {
            break;
        };
        let close_quote_idx = key_start + close_rel;
        let (key_slice_end, key_end) =
            if escaped_mode && close_quote_idx > key_start && bytes[close_quote_idx - 1] == b'\\' {
                (close_quote_idx - 1, close_quote_idx + 1)
            } else if !escaped_mode {
                (close_quote_idx, close_quote_idx + 1)
            } else {
                result.push_str(&input[cursor..key_start]);
                cursor = key_start;
                continue;
            };

        let key = &input[key_start..key_slice_end];
        let valid_key = !key.is_empty()
            && key.len() <= 64
            && key
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
            && is_secret_kv_name(&key.to_ascii_lowercase());
        if !valid_key {
            result.push_str(&input[cursor..key_start]);
            cursor = key_start;
            continue;
        }

        let rest = &input[key_end..];
        let ws1 = rest.len() - rest.trim_start().len();
        if !rest[ws1..].starts_with(':') {
            result.push_str(&input[cursor..key_end]);
            cursor = key_end;
            continue;
        }
        let after_colon = key_end + ws1 + 1;
        let rest2 = &input[after_colon..];
        let ws2 = rest2.len() - rest2.trim_start().len();
        let val_open_idx = after_colon + ws2;

        let (val_start, delim_len) = if escaped_mode {
            if !input[val_open_idx..].starts_with("\\\"") {
                result.push_str(&input[cursor..val_open_idx]);
                cursor = val_open_idx;
                continue;
            }
            (val_open_idx + 2, 2usize)
        } else {
            if !input[val_open_idx..].starts_with('"') {
                result.push_str(&input[cursor..val_open_idx]);
                cursor = val_open_idx;
                continue;
            }
            (val_open_idx + 1, 1usize)
        };

        if let Some(val_end) = find_json_string_close(input, val_start, escaped_mode) {
            let raw_val = &input[val_start..val_end];
            result.push_str(&input[cursor..val_start]);
            if raw_val.is_empty() || is_placeholder_token(raw_val) {
                result.push_str(raw_val);
            } else {
                result.push_str("<SECRET>");
            }
            result.push_str(if escaped_mode { "\\\"" } else { "\"" });
            cursor = val_end + delim_len;
        } else {
            result.push_str(&input[cursor..val_start]);
            cursor = val_start;
        }
    }
    result.push_str(&input[cursor..]);
    result
}

fn find_json_string_close(input: &str, start: usize, escaped_mode: bool) -> Option<usize> {
    let bytes = input.as_bytes();
    let mut k = start;
    while k < bytes.len() {
        if escaped_mode {
            if bytes[k] == b'\\' && bytes.get(k + 1) == Some(&b'"') {
                let mut backslashes = 0usize;
                let mut b = k;
                while b > start && bytes[b - 1] == b'\\' {
                    backslashes += 1;
                    b -= 1;
                }
                if backslashes.is_multiple_of(4) {
                    return Some(k);
                }
            }
        } else if bytes[k] == b'"' {
            let mut backslashes = 0usize;
            let mut b = k;
            while b > start && bytes[b - 1] == b'\\' {
                backslashes += 1;
                b -= 1;
            }
            if backslashes.is_multiple_of(2) {
                return Some(k);
            }
        }
        k += 1;
    }
    None
}

fn scan_token_end(input: &str, start: usize) -> (usize, bool) {
    let rest = &input[start..];
    if rest.starts_with("\\\"") || rest.starts_with("\\'") {
        let q_byte = rest.as_bytes()[1];
        let bytes = input.as_bytes();
        let mut idx = start + 2;
        while idx < bytes.len() {
            if bytes[idx] == b'\\' && idx + 1 < bytes.len() {
                if bytes[idx + 1] == q_byte {
                    return (idx + 2, true);
                }
                idx += 2;
                continue;
            }
            idx += 1;
        }
        return (input.len(), true);
    }
    if let Some(q) = rest.chars().next().filter(|c| *c == '"' || *c == '\'') {
        let inner_start = start + 1;
        let bytes = input.as_bytes();
        let q_byte = q as u8;
        let mut idx = inner_start;
        while idx < bytes.len() {
            if bytes[idx] == b'\\' && q != '\'' && idx + 1 < bytes.len() {
                idx += 2;
                continue;
            }
            if bytes[idx] == q_byte {
                return (idx + 1, true);
            }
            idx += 1;
        }
        return (input.len(), true);
    }
    let mut end = start;
    let bytes = rest.as_bytes();
    let mut rel = 0usize;
    while rel < bytes.len() {
        let b = bytes[rel];
        if b == b'\\' && matches!(bytes.get(rel + 1), Some(b'"' | b'\'')) {
            break;
        }
        if b.is_ascii_whitespace() || matches!(b, b',' | b';' | b')' | b']' | b'"' | b'\'' | b'`') {
            break;
        }
        let ch_len = rest[rel..].chars().next().map(char::len_utf8).unwrap_or(1);
        rel += ch_len;
        end += ch_len;
    }
    (end, false)
}

pub(crate) fn is_placeholder_token(tok: &str) -> bool {
    let t = tok.trim().trim_matches(|c| matches!(c, '"' | '\'' | '\\'));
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
    false
}

fn value_to_text(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Null => String::new(),
        other => other.to_string(),
    }
}

fn match_operation_record<'a>(
    tool_name: &str,
    args: &Value,
    operations: &'a [OperationRecord],
    used: &mut HashSet<usize>,
) -> Option<&'a OperationRecord> {
    let target_cmd = if tool_name == "shell" {
        args.get("command").and_then(|v| v.as_str()).map(str::trim)
    } else {
        None
    };

    // Distinguishing argument value for non-shell tools.
    const KEY_ARGS: &[&str] = &[
        "path",
        "file_path",
        "url",
        "query",
        "action",
        "category",
        "operation",
    ];
    let target_key_args: Vec<(&str, &str)> = KEY_ARGS
        .iter()
        .filter_map(|&k| {
            args.get(k)
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(|s| (k, s))
        })
        .collect();

    for (idx, op) in operations.iter().enumerate() {
        if used.contains(&idx) || op.tool_name != tool_name {
            continue;
        }
        if let Some(cmd) = target_cmd {
            if let Ok(op_args) = serde_json::from_str::<Value>(&op.arguments) {
                let op_cmd = op_args
                    .get("command")
                    .and_then(|v| v.as_str())
                    .map(str::trim);
                if op_cmd == Some(cmd) {
                    used.insert(idx);
                    return Some(op);
                }
            }
        } else if !target_key_args.is_empty() {
            if let Ok(op_args) = serde_json::from_str::<Value>(&op.arguments) {
                let matched = target_key_args.iter().all(|(k, key_val)| {
                    op_args.get(*k).and_then(|v| v.as_str()).map(str::trim) == Some(*key_val)
                });
                if matched {
                    used.insert(idx);
                    return Some(op);
                }
            }
        } else {
            used.insert(idx);
            return Some(op);
        }
    }
    None
}

fn is_pure_help_probe(cmd: &str) -> bool {
    let trimmed = cmd.trim();
    if trimmed.contains("&&") || trimmed.contains(';') || trimmed.contains('|') {
        return false;
    }
    let tokens: Vec<&str> = trimmed.split_whitespace().collect();
    !tokens.is_empty() && tokens.iter().any(|t| *t == "--help" || *t == "-h")
}

fn is_mutating_shell_command(cmd: &str) -> bool {
    if !crate::tool_graph::catalog::parse_all_neomind_actions(cmd)
        .into_iter()
        .all(|parsed| {
            crate::tool_graph::catalog::lookup_action_node(
                &parsed.domain,
                &parsed.subcmd,
                parsed.subcmd_l2.as_deref(),
            )
            .is_none_or(|n| n.effect == crate::tool_graph::types::ActionEffect::Read)
        })
    {
        return true;
    }
    if has_unquoted_stdout_redirect(cmd) {
        return true;
    }
    for seg in crate::tool_graph::catalog::split_shell_segments(cmd) {
        let tokens = crate::tool_graph::catalog::split_shell_tokens(&seg);
        let start = crate::tool_graph::catalog::skip_wrapper_prefixes(&tokens);
        let Some(head) = tokens.get(start) else {
            continue;
        };
        let bin = head
            .rsplit('/')
            .next()
            .unwrap_or(head.as_str())
            .to_ascii_lowercase();
        if bin == "neomind" {
            continue;
        }
        let rest_low: Vec<String> = tokens[start + 1..]
            .iter()
            .map(|t| t.to_ascii_lowercase())
            .collect();
        let first_arg = rest_low
            .iter()
            .find(|a| !a.starts_with('-'))
            .map(String::as_str)
            .unwrap_or("");
        let mutating_seg = match bin.as_str() {
            "cp" | "mv" | "rm" | "tee" | "mkdir" | "rmdir" | "touch" | "chmod" | "chown"
            | "reboot" | "shutdown" | "poweroff" | "halt" => true,
            "sed" => rest_low.iter().any(|a| a == "-i" || a.starts_with("-i")),
            "netplan" => first_arg == "apply" || first_arg == "set",
            "systemctl" => matches!(
                first_arg,
                "restart" | "start" | "stop" | "enable" | "disable" | "reload" | "mask" | "unmask"
            ),
            "nmcli" => {
                matches!(first_arg, "radio" | "networking")
                    || rest_low.iter().any(|a| {
                        matches!(
                            a.as_str(),
                            "add"
                                | "mod"
                                | "modify"
                                | "up"
                                | "down"
                                | "del"
                                | "delete"
                                | "connect"
                                | "disconnect"
                                | "set"
                                | "edit"
                                | "clone"
                                | "reload"
                        )
                    })
            }
            "ip" => rest_low.iter().any(|a| {
                matches!(
                    a.as_str(),
                    "add" | "del" | "delete" | "replace" | "set" | "flush" | "change"
                )
            }),
            "iptables" | "ip6tables" | "ufw" | "nft" => rest_low.iter().any(|a| {
                matches!(
                    a.as_str(),
                    "-a" | "-i"
                        | "-d"
                        | "-f"
                        | "--flush"
                        | "allow"
                        | "deny"
                        | "delete"
                        | "reset"
                        | "enable"
                        | "disable"
                        | "flush"
                        | "add"
                )
            }),
            _ => false,
        };
        if mutating_seg {
            return true;
        }
    }
    false
}

fn has_unquoted_stdout_redirect(cmd: &str) -> bool {
    let mut in_single = false;
    let mut in_double = false;
    let mut escaped = false;
    let bytes = cmd.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        let b = bytes[i];
        if escaped {
            escaped = false;
            i += 1;
            continue;
        }
        if b == b'\\' && !in_single {
            escaped = true;
            i += 1;
            continue;
        }
        if b == b'\'' && !in_double {
            in_single = !in_single;
        } else if b == b'"' && !in_single {
            in_double = !in_double;
        } else if b == b'>' && !in_single && !in_double {
            let tail = &cmd[i + 1..];
            if !tail.starts_with('&') && !tail.trim_start().starts_with("/dev/null") {
                return true;
            }
        }
        i += 1;
    }
    false
}

fn format_non_shell_action(tool: &str, args: &Value) -> Option<String> {
    match tool {
        "file_read" | "file_write" | "file_edit" => {
            let path = args
                .get("path")
                .or_else(|| args.get("file_path"))
                .and_then(|v| v.as_str())
                .unwrap_or("<path>");
            Some(format!("{tool} path={path}"))
        }
        "web_search" => {
            let query = args.get("query").and_then(|v| v.as_str()).unwrap_or("");
            if query.trim().is_empty() {
                None
            } else {
                Some(format!("web_search query=\"{}\"", query.trim()))
            }
        }
        "web_fetch" => {
            let url = args.get("url").and_then(|v| v.as_str()).unwrap_or("");
            if url.trim().is_empty() {
                None
            } else {
                Some(format!("web_fetch url={}", url.trim()))
            }
        }
        "memory" => {
            let action = args
                .get("action")
                .and_then(|v| v.as_str())
                .unwrap_or("read");
            let category = args.get("category").and_then(|v| v.as_str()).unwrap_or("");
            if category.is_empty() {
                Some(format!("memory action={action}"))
            } else {
                Some(format!("memory action={action} category={category}"))
            }
        }
        "vision" | "image_edit" => {
            let action = args
                .get("action")
                .or_else(|| args.get("operation"))
                .and_then(|v| v.as_str())
                .unwrap_or("run");
            Some(format!("{tool} action={action}"))
        }
        _ => None,
    }
}

fn unwrap_shell_stdout(output: &str) -> Option<String> {
    let val = serde_json::from_str::<Value>(output.trim()).ok()?;
    val.get("stdout")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

fn classify_invocation_failed(
    tool: &str,
    command_or_action: &str,
    output: &str,
    op_status: Option<&OperationStatus>,
) -> bool {
    if matches!(
        op_status,
        Some(OperationStatus::Failed | OperationStatus::Rejected | OperationStatus::Unknown)
    ) {
        return true;
    }

    let trimmed = output.trim();
    if trimmed.is_empty() {
        return false;
    }

    if let Ok(val) = serde_json::from_str::<Value>(trimmed) {
        if val.get("timed_out") == Some(&Value::Bool(true)) {
            return true;
        }
        if val.get("success") == Some(&Value::Bool(false)) {
            return true;
        }
        if let Some(ec_val) = val.get("exit_code") {
            if ec_val.is_null() || ec_val.as_i64().is_some_and(|code| code != 0) {
                return true;
            }
            if ec_val.as_i64() == Some(0) {
                if let Some(stdout) = val.get("stdout").and_then(|v| v.as_str()) {
                    if let Ok(inner) = serde_json::from_str::<Value>(stdout.trim()) {
                        if inner.get("success") == Some(&Value::Bool(false)) {
                            return true;
                        }
                        let inner_err = inner.get("error").is_some_and(|err| match err {
                            Value::Null => false,
                            Value::Bool(b) => *b,
                            Value::String(s) => !s.trim().is_empty(),
                            _ => true,
                        });
                        if inner_err {
                            return true;
                        }
                    }
                    let low_out = stdout.to_ascii_lowercase();
                    if low_out.contains("command not found")
                        || low_out.contains("unrecognized subcommand")
                    {
                        return true;
                    }
                }
                if let Some(stderr) = val.get("stderr").and_then(|v| v.as_str()) {
                    let low_err = stderr.to_ascii_lowercase();
                    if low_err.contains("command not found")
                        || low_err.contains("unrecognized subcommand")
                    {
                        return true;
                    }
                }
                let has_explicit_err = val.get("error").is_some_and(|err| match err {
                    Value::Null => false,
                    Value::Bool(b) => *b,
                    Value::String(s) => !s.trim().is_empty(),
                    _ => true,
                });
                return has_explicit_err;
            }
        }
        if let Some(err) = val.get("error") {
            let non_empty_err = match err {
                Value::Null => false,
                Value::Bool(b) => *b,
                Value::String(s) => !s.trim().is_empty(),
                Value::Object(_) | Value::Array(_) => true,
                Value::Number(_) => true,
            };
            if non_empty_err {
                return true;
            }
        }
        if let Some(stdout) = val.get("stdout").and_then(|v| v.as_str())
            && text_has_hard_failure(tool, command_or_action, stdout)
        {
            return true;
        }
        if let Some(stderr) = val.get("stderr").and_then(|v| v.as_str())
            && text_has_hard_failure(tool, command_or_action, stderr)
        {
            return true;
        }
    }

    if op_status == Some(&OperationStatus::Succeeded) {
        return false;
    }

    text_has_hard_failure(tool, command_or_action, trimmed)
}

fn text_has_hard_failure(tool: &str, command_or_action: &str, text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    if matches!(
        tool,
        "file_read" | "web_fetch" | "web_search" | "memory" | "vision"
    ) {
        return lower.starts_with("error:")
            || lower.starts_with("failed to ")
            || lower.contains("\nerror:");
    }
    let cli_parse_or_exec_errors = [
        "unknown command",
        "unrecognized subcommand",
        "invalid option",
        "unexpected argument",
        "command not found",
        "no such file or directory",
        "permission denied",
        "connection refused",
        "\"success\":false",
        "\"success\": false",
        "\"exit_code\":1",
        "\"exit_code\": 1",
        "\"exit_code\":2",
        "\"exit_code\": 2",
        "http 404",
        "http 400",
        "http 500",
        "status 404",
        "status: 404",
        "status 400",
        "status: 400",
        "status 500",
        "status: 500",
        "404 not found",
        "400 bad request",
        "500 internal server error",
    ];
    if cli_parse_or_exec_errors.iter().any(|p| lower.contains(p)) {
        return true;
    }

    // "not found" / "does not exist" indicates a failed lookup/write on targeted commands
    // (skip generic read listings where a benign phrase might appear inside descriptions).
    let is_list_cmd = tool == "shell" && command_or_action.contains(" list");
    if !is_list_cmd
        && (lower.contains("not found")
            || lower.contains("does not exist")
            || lower.contains("device not found")
            || lower.contains("rule not found"))
    {
        return true;
    }

    if lower.starts_with("error:") || lower.contains("\nerror:") {
        return true;
    }

    false
}

fn summarize_failure_reason(output: &str) -> String {
    let trimmed = output.trim();
    if trimmed.is_empty() {
        return "command failed".to_string();
    }
    if let Ok(val) = serde_json::from_str::<Value>(trimmed) {
        if let Some(err) = val.get("error").and_then(|v| v.as_str())
            && !err.trim().is_empty()
        {
            return redact_secrets(&truncate_chars(&collapse_ws(err), 100));
        }
        if let Some(stderr) = val.get("stderr").and_then(|v| v.as_str())
            && !stderr.trim().is_empty()
        {
            return redact_secrets(&truncate_chars(&collapse_ws(stderr), 100));
        }
        if let Some(stdout) = val.get("stdout").and_then(|v| v.as_str())
            && !stdout.trim().is_empty()
        {
            return redact_secrets(&truncate_chars(&collapse_ws(stdout), 100));
        }
    }
    redact_secrets(&truncate_chars(&collapse_ws(trimmed), 100))
}

fn summarize_success_outcome(tool: &str, output: &str) -> String {
    let trimmed = output.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let unwrapped = unwrap_shell_stdout(trimmed);
    let candidate = unwrapped.as_deref().unwrap_or(trimmed);
    if let Ok(val) = serde_json::from_str::<Value>(candidate) {
        if let Some(msg) = val.get("message").and_then(|v| v.as_str())
            && !msg.trim().is_empty()
        {
            return redact_secrets(&truncate_chars(&collapse_ws(msg), 60));
        }
        if let Some(id) = val.get("id").and_then(|v| v.as_str()) {
            return format!("id={}", redact_secrets(id));
        }
        if let Some(data) = val.get("data") {
            if let Some(id) = data.get("id").and_then(|v| v.as_str()) {
                return format!("id={}", redact_secrets(id));
            }
            if let Some(arr) = data.as_array() {
                return format!("{} items", arr.len());
            }
        }
    }
    if tool == "shell" {
        return "ok".to_string();
    }
    String::new()
}

#[derive(Debug, Clone)]
struct CreatedResource {
    domain: String,
    subcmd: Option<String>,
    identifiers: Vec<String>,
}

fn extract_created_resource(cmd: &str, output: &str) -> Option<CreatedResource> {
    let parsed = crate::tool_graph::catalog::parse_neomind_action(cmd)?;
    let effective = parsed
        .subcmd_l2
        .as_deref()
        .unwrap_or(parsed.subcmd.as_str());
    if !matches!(effective, "create" | "channel-create") {
        return None;
    }
    let rest_refs: Vec<&str> = parsed.rest.iter().map(String::as_str).collect();
    let mut identifiers = Vec::new();
    for flag in ["--id", "--name"] {
        if let Some(val) = extract_flag_value(&rest_refs, flag) {
            identifiers.push(val);
        }
    }
    let unwrapped = unwrap_shell_stdout(output);
    let json_text = unwrapped.as_deref().unwrap_or(output.trim());
    if let Ok(val) = serde_json::from_str::<Value>(json_text) {
        for ptr in [
            val.get("id"),
            val.get("name"),
            val.get("data").and_then(|d| d.get("id")),
            val.get("data").and_then(|d| d.get("name")),
        ] {
            if let Some(s) = ptr.and_then(|v| v.as_str())
                && !s.is_empty()
                && !identifiers.iter().any(|x| x == s)
            {
                identifiers.push(s.to_string());
            }
        }
    }
    if identifiers.is_empty() {
        None
    } else {
        Some(CreatedResource {
            domain: parsed.domain,
            subcmd: parsed.subcmd_l2.map(|_| parsed.subcmd),
            identifiers,
        })
    }
}

fn extract_deleted_resource(cmd: &str) -> Option<(String, Option<String>, String)> {
    let parsed = crate::tool_graph::catalog::parse_neomind_action(cmd)?;
    let effective = parsed
        .subcmd_l2
        .as_deref()
        .unwrap_or(parsed.subcmd.as_str());
    if !matches!(effective, "delete" | "channel-delete") {
        return None;
    }
    let l2_scope = parsed.subcmd_l2.map(|_| parsed.subcmd.clone());
    let rest_refs: Vec<&str> = parsed.rest.iter().map(String::as_str).collect();
    if let Some(val) =
        extract_flag_value(&rest_refs, "--id").or_else(|| extract_flag_value(&rest_refs, "--name"))
    {
        return Some((parsed.domain, l2_scope, val));
    }
    first_positional_token(&rest_refs)
        .map(|tok| (parsed.domain, l2_scope, unquote(tok).to_string()))
}

fn find_rolled_back_pair_indices(
    candidates: &[(DistilledStep, Option<CreatedResource>)],
) -> HashSet<usize> {
    let mut dropped = HashSet::new();
    for (del_idx, (step, _)) in candidates.iter().enumerate() {
        if step.tool != "shell" {
            continue;
        }
        let Some((del_domain, del_scope, del_target)) =
            extract_deleted_resource(&step.command_or_action)
        else {
            continue;
        };
        if let Some(create_idx) = (0..del_idx).rev().find(|&c_idx| {
            !dropped.contains(&c_idx)
                && candidates[c_idx].1.as_ref().is_some_and(|cr| {
                    cr.domain == del_domain
                        && cr.subcmd == del_scope
                        && cr.identifiers.iter().any(|id| id == &del_target)
                })
        }) {
            dropped.insert(create_idx);
            dropped.insert(del_idx);
        }
    }
    dropped
}

fn deduplicate_steps(steps: Vec<DistilledStep>) -> Vec<DistilledStep> {
    // Keep at most ONE pre-write discovery occurrence and at most ONE final
    // post-write verification occurrence of each read-only command (replacing any
    // earlier post-write poll when a newer verification run follows).
    let mut result: Vec<Option<DistilledStep>> = Vec::with_capacity(steps.len());
    let mut pre_write_seen: HashSet<String> = HashSet::new();
    let mut post_write_idx: HashMap<String, usize> = HashMap::new();
    let mut saw_write = false;

    for step in steps {
        if step.is_mutating {
            saw_write = true;
            result.push(Some(step));
            continue;
        }

        if !saw_write {
            if pre_write_seen.insert(step.command_or_action.clone()) {
                result.push(Some(step));
            }
        } else {
            if let Some(old_idx) = post_write_idx.get(&step.command_or_action).copied() {
                result[old_idx] = None;
            }
            post_write_idx.insert(step.command_or_action.clone(), result.len());
            result.push(Some(step));
        }
    }

    result.into_iter().flatten().collect()
}

fn cap_verified_steps(steps: Vec<DistilledStep>, max_len: usize) -> Vec<DistilledStep> {
    if steps.len() <= max_len {
        return steps;
    }

    let mut keep = vec![false; steps.len()];
    let mut kept_count = 0usize;

    // 1. Keep all mutating writes first (up to max_len).
    for (i, s) in steps.iter().enumerate() {
        if s.is_mutating && kept_count < max_len {
            keep[i] = true;
            kept_count += 1;
        }
    }

    // 2. Keep earliest discovery read(s) before first write.
    let first_write = steps
        .iter()
        .position(|s| s.is_mutating)
        .unwrap_or(steps.len());
    for flag_kept in keep.iter_mut().take(first_write) {
        if kept_count >= max_len {
            break;
        }
        if !*flag_kept {
            *flag_kept = true;
            kept_count += 1;
        }
    }

    // 3. Keep final verification read(s) from the tail backwards.
    for i in (0..steps.len()).rev() {
        if kept_count >= max_len {
            break;
        }
        if !keep[i] {
            keep[i] = true;
            kept_count += 1;
        }
    }

    steps
        .into_iter()
        .enumerate()
        .filter(|(i, _)| keep[*i])
        .map(|(_, s)| s)
        .collect()
}

fn extract_parameterize_candidates(steps: &[DistilledStep]) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();

    for step in steps {
        if step.tool != "shell" {
            continue;
        }
        let cmd = &step.command_or_action;

        // 1. Concrete IPv4 addresses (excluding loopback, zero, subnet masks, and colon-delimited tags like img:1.2.3.4)
        for tok in cmd.split(|c: char| {
            c.is_whitespace()
                || matches!(
                    c,
                    ',' | ';' | '"' | '\'' | '/' | '=' | '[' | ']' | '(' | ')'
                )
        }) {
            if tok.contains(':') && !tok.contains("://") {
                continue;
            }
            let clean = tok.split(':').next().unwrap_or(tok).trim_end_matches('.');
            if is_concrete_ipv4(clean) && seen.insert(clean.to_string()) {
                out.push((clean.to_string(), "<ip_address>".to_string()));
                if out.len() >= MAX_PARAM_CANDIDATES {
                    return out;
                }
            }
        }

        // 2. CLI domain flags + positional IDs across all chained invocations
        for parsed in crate::tool_graph::catalog::parse_all_neomind_actions(cmd) {
            let domain = parsed.domain.as_str();
            let subcmd = parsed.subcmd.as_str();
            let l2 = parsed.subcmd_l2.as_deref();
            let rest_refs: Vec<&str> = parsed.rest.iter().map(String::as_str).collect();

            let flag_mappings: &[(&str, Option<&str>)] = &[
                ("--trigger-device", Some("<device_id>")),
                ("--device-id", Some("<device_id>")),
                ("--device-ids", Some("<device_id>")),
                ("--id", None),
                ("--name", None),
                ("--scope", Some("<scope>")),
                ("--component-id", Some("<component_id>")),
                ("--host", Some("<host>")),
            ];

            for &(flag, fixed_ph) in flag_mappings {
                if let Some(val) = extract_flag_value(&rest_refs, flag)
                    && is_parameterizable_literal(&val)
                    && seen.insert(val.clone())
                {
                    let ph = fixed_ph
                        .map(str::to_string)
                        .unwrap_or_else(|| domain_placeholder(domain, flag == "--name"));
                    out.push((val, ph));
                    if out.len() >= MAX_PARAM_CANDIDATES {
                        return out;
                    }
                }
            }

            let positional_id_subcmd = match (domain, subcmd, l2) {
                ("device", "types", Some("get" | "update" | "delete"))
                | (
                    "device",
                    "drafts",
                    Some("get" | "approve" | "reject" | "analyze" | "suggest-types"),
                ) => true,
                ("device", _, None) => matches!(
                    subcmd,
                    "get"
                        | "latest"
                        | "delete"
                        | "control"
                        | "history"
                        | "update"
                        | "write-metric"
                        | "webhook-url"
                ),
                ("rule", _, None) => matches!(
                    subcmd,
                    "get"
                        | "delete"
                        | "enable"
                        | "disable"
                        | "explain"
                        | "update"
                        | "history"
                        | "test"
                ),
                ("transform", _, None) => matches!(
                    subcmd,
                    "get" | "delete" | "enable" | "disable" | "executions" | "update"
                ),
                ("dashboard", _, None) => matches!(
                    subcmd,
                    "get"
                        | "delete"
                        | "update"
                        | "add-components"
                        | "update-component"
                        | "remove-components"
                        | "share"
                        | "snapshot"
                ),
                ("agent", _, None) => matches!(
                    subcmd,
                    "get"
                        | "delete"
                        | "control"
                        | "invoke"
                        | "update"
                        | "test"
                        | "executions"
                        | "latest-execution"
                ),
                ("connector" | "push" | "llm", _, None) => {
                    matches!(
                        subcmd,
                        "get" | "delete" | "update" | "enable" | "disable" | "test" | "activate"
                    )
                }
                ("message", _, None) => matches!(
                    subcmd,
                    "get"
                        | "read"
                        | "delete"
                        | "channel-get"
                        | "channel-update"
                        | "channel-enable"
                        | "channel-disable"
                        | "channel-delete"
                        | "channel-test"
                ),
                _ => false,
            };
            if positional_id_subcmd && let Some(pos) = first_positional_token(&rest_refs) {
                let cleaned = unquote(pos).trim();
                if is_parameterizable_literal(cleaned) && seen.insert(cleaned.to_string()) {
                    let ph = match (domain, subcmd, l2) {
                        ("device", "types", Some(_)) => "<device_type>".to_string(),
                        ("device", "drafts", Some(_)) => "<draft_id>".to_string(),
                        _ => domain_placeholder(domain, false),
                    };
                    out.push((cleaned.to_string(), ph));
                    if out.len() >= MAX_PARAM_CANDIDATES {
                        return out;
                    }
                }
            }
        }
    }

    out
}

fn first_positional_token<'a>(tokens: &[&'a str]) -> Option<&'a str> {
    let mut i = 0usize;
    while i < tokens.len() {
        let tok = tokens[i];
        if tok == "--" {
            return tokens.get(i + 1).copied();
        }
        if tok.starts_with('-') {
            let flag = tok.split('=').next().unwrap_or(tok);
            if tok.contains('=') || crate::tool_graph::types::is_boolean_cli_flag(flag) {
                i += 1;
            } else {
                i += 2;
            }
            continue;
        }
        return Some(tok);
    }
    None
}

fn domain_placeholder(domain: &str, is_name: bool) -> String {
    match (domain, is_name) {
        ("device", true) => "<device_name>".to_string(),
        ("device", false) => "<device_id>".to_string(),
        ("rule", _) => "<rule_name>".to_string(),
        ("transform", true) => "<transform_name>".to_string(),
        ("transform", false) => "<transform_id>".to_string(),
        ("dashboard", true) => "<dashboard_name>".to_string(),
        ("dashboard", false) => "<dashboard_id>".to_string(),
        ("agent", true) => "<agent_name>".to_string(),
        ("agent", false) => "<agent_id>".to_string(),
        ("connector", _) => "<connector_id>".to_string(),
        ("push", _) => "<push_id>".to_string(),
        ("message", _) => "<channel_name>".to_string(),
        _ if is_name => "<name>".to_string(),
        _ => "<id>".to_string(),
    }
}

fn is_parameterizable_literal(val: &str) -> bool {
    let t = val.trim();
    !t.is_empty()
        && t != "<SECRET>"
        && !is_placeholder_token(t)
        && !matches!(
            t.to_ascii_lowercase().as_str(),
            "mqtt" | "http" | "https" | "ble" | "webhook"
        )
}

fn is_concrete_ipv4(tok: &str) -> bool {
    if matches!(tok, "127.0.0.1" | "0.0.0.0" | "255.255.255.255") {
        return false;
    }
    let parts: Vec<&str> = tok.split('.').collect();
    if parts.len() != 4 {
        return false;
    }
    let Ok(octets) = parts
        .iter()
        .map(|p| {
            if p.is_empty() {
                Err(())
            } else {
                p.parse::<u8>().map_err(|_| ())
            }
        })
        .collect::<std::result::Result<Vec<u8>, ()>>()
    else {
        return false;
    };
    // Skip subnet masks (`255.255.x.y`).
    if octets[0] == 255 && octets[1] == 255 {
        return false;
    }
    true
}

fn extract_flag_value(tokens: &[&str], flag: &str) -> Option<String> {
    let eq_prefix = format!("{flag}=");
    for (i, tok) in tokens.iter().enumerate() {
        if let Some(rest) = tok.strip_prefix(&eq_prefix) {
            return Some(unquote(rest).to_string());
        }
        if *tok == flag
            && let Some(next) = tokens.get(i + 1)
            && !next.starts_with('-')
        {
            return Some(unquote(next).to_string());
        }
    }
    None
}

fn unquote(s: &str) -> &str {
    let t = s.trim();
    if t.len() >= 2
        && ((t.starts_with('"') && t.ends_with('"')) || (t.starts_with('\'') && t.ends_with('\'')))
    {
        &t[1..t.len() - 1]
    } else {
        t
    }
}

fn collapse_ws(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn truncate_chars(s: &str, max_chars: usize) -> String {
    let count = s.chars().count();
    if count <= max_chars {
        return s.to_string();
    }
    let keep = max_chars.saturating_sub(3);
    let mut out: String = s.chars().take(keep).collect();
    out.push_str("...");
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::task_continuity::StructuredResult;
    use crate::agent::types::{AgentMessage, ToolCall};
    use serde_json::json;

    fn shell_call(id: &str, cmd: &str) -> ToolCall {
        ToolCall {
            name: "shell".to_string(),
            id: id.to_string(),
            arguments: json!({ "command": cmd }),
            result: None,
            round: Some(1),
        }
    }

    fn skill_load(id: &str, skill_id: &str) -> ToolCall {
        ToolCall {
            name: "skill".to_string(),
            id: id.to_string(),
            arguments: json!({ "action": "load", "id": skill_id }),
            result: None,
            round: Some(1),
        }
    }

    fn tool_msg(call_id: &str, tool_name: &str, content: &str) -> AgentMessage {
        AgentMessage {
            role: "tool".to_string(),
            content: content.into(),
            tool_calls: None,
            tool_call_id: Some(call_id.to_string()),
            tool_call_name: Some(tool_name.to_string()),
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
            timestamp: 0,
        }
    }

    #[test]
    fn intent_detection_accepts_authoring_and_rejects_normal_queries() {
        assert!(is_skill_authoring_request(
            "/create-skill 帮我总结设备接入流程"
        ));
        assert!(is_skill_authoring_request(
            "把刚才排障成功的最佳路径总结成一个新的 skill"
        ));
        assert!(is_skill_authoring_request(
            "Please distill the verified troubleshooting steps into a reusable skill."
        ));
        assert!(is_skill_authoring_request("帮我编写一个规则调试技能"));

        assert!(!is_skill_authoring_request("列出所有技能"));
        assert!(!is_skill_authoring_request("list skills"));
        assert!(!is_skill_authoring_request("删除技能 old-guide"));
        assert!(!is_skill_authoring_request("创建一个定时agent每天巡检温度"));
        assert!(!is_skill_authoring_request("帮我写一个天气扩展插件"));
        assert!(!is_skill_authoring_request("查询 lab-mqtt-01 设备状态"));
    }

    #[test]
    fn distill_prunes_failed_attempts_and_keeps_verified_path() {
        let history = vec![
            AgentMessage::user("帮我排查并接入 lab-mqtt-01"),
            AgentMessage::assistant_with_tools(
                "",
                vec![
                    skill_load("c1", "device-onboarding"),
                    shell_call("c2", "neomind device get lab-mqtt-01"),
                    shell_call("c3", "neomind device create --help"),
                    shell_call("c4", "neomind device types list"),
                    shell_call(
                        "c5",
                        "neomind device create --id lab-mqtt-01 --name lab-mqtt-01 --adapter-type mqtt",
                    ),
                    shell_call("c6", "neomind device get lab-mqtt-01"),
                ],
            ),
            tool_msg("c1", "skill", r#"{"id":"device-onboarding","guide":"..."}"#),
            tool_msg(
                "c2",
                "shell",
                r#"{"success":false,"error":"Device 'lab-mqtt-01' not found"}"#,
            ),
            tool_msg("c3", "shell", "Usage: neomind device create ..."),
            tool_msg("c4", "shell", r#"{"data":[{"id":"dht22"}]}"#),
            tool_msg("c5", "shell", r#"{"success":true,"id":"lab-mqtt-01"}"#),
            tool_msg("c6", "shell", r#"{"id":"lab-mqtt-01","status":"online"}"#),
        ];

        let traj = distill_session_trajectory(&history, &[]);
        assert_eq!(traj.consulted_skills, vec!["device-onboarding"]);
        assert_eq!(traj.pitfalls.len(), 1);
        assert!(
            traj.pitfalls[0]
                .attempted
                .contains("neomind device get lab-mqtt-01")
        );

        let cmds: Vec<&str> = traj
            .verified_steps
            .iter()
            .map(|s| s.command_or_action.as_str())
            .collect();
        assert_eq!(
            cmds,
            vec![
                "neomind device types list",
                "neomind device create --id lab-mqtt-01 --name lab-mqtt-01 --adapter-type mqtt",
                "neomind device get lab-mqtt-01",
            ]
        );
    }

    #[test]
    fn distill_drops_rolled_back_create_delete_pair() {
        let history = vec![
            AgentMessage::assistant_with_tools(
                "",
                vec![
                    shell_call(
                        "c1",
                        "neomind rule create --name tmp-wrong-rule --condition 'x > 1'",
                    ),
                    shell_call("c2", "neomind rule delete tmp-wrong-rule"),
                    shell_call(
                        "c3",
                        "neomind rule create --name real-rule --condition 'temp > 30'",
                    ),
                ],
            ),
            tool_msg("c1", "shell", r#"{"id":"r1","name":"tmp-wrong-rule"}"#),
            tool_msg("c2", "shell", r#"{"success":true}"#),
            tool_msg("c3", "shell", r#"{"id":"r2","name":"real-rule"}"#),
        ];

        let traj = distill_session_trajectory(&history, &[]);
        assert_eq!(traj.verified_steps.len(), 1);
        assert!(
            traj.verified_steps[0]
                .command_or_action
                .contains("real-rule")
        );
    }

    #[test]
    fn distill_redacts_secrets_and_extracts_placeholders() {
        let history = vec![
            AgentMessage::assistant_with_tools(
                "",
                vec![
                    shell_call(
                        "c1",
                        "neomind connector create --name mqtt-prod --host 192.168.10.50 --password mysecretpass sk-abcdefghijklmnop1234",
                    ),
                    shell_call("c2", "neomind device get dock-sensor-02"),
                ],
            ),
            tool_msg("c1", "shell", r#"{"id":"conn-1"}"#),
            tool_msg("c2", "shell", r#"{"id":"dock-sensor-02"}"#),
        ];

        let traj = distill_session_trajectory(&history, &[]);
        assert!(
            !traj.verified_steps[0]
                .command_or_action
                .contains("mysecretpass")
        );
        assert!(
            !traj.verified_steps[0]
                .command_or_action
                .contains("sk-abcdefghijklmnop1234")
        );
        assert!(
            traj.verified_steps[0]
                .command_or_action
                .contains("<SECRET>")
        );

        let params: HashMap<&str, &str> = traj
            .parameterize_candidates
            .iter()
            .map(|(k, v)| (k.as_str(), v.as_str()))
            .collect();
        assert_eq!(params.get("192.168.10.50"), Some(&"<ip_address>"));
        assert_eq!(params.get("dock-sensor-02"), Some(&"<device_id>"));
    }

    #[test]
    fn distill_works_on_full_history_even_when_large() {
        let mut history = Vec::new();
        for i in 0..20 {
            let cid = format!("poll-{i}");
            history.push(AgentMessage::user(format!("turn {i}")));
            history.push(AgentMessage::assistant_with_tools(
                "",
                vec![shell_call(&cid, "neomind device list")],
            ));
            history.push(tool_msg(&cid, "shell", r#"{"data":[]}"#));
        }
        history.push(AgentMessage::assistant_with_tools(
            "",
            vec![shell_call(
                "final",
                "neomind rule disable warehouse-A-high-temp",
            )],
        ));
        history.push(tool_msg("final", "shell", r#"{"success":true}"#));

        // Even with 60+ messages across many turns, deduplicates repeated list polls and keeps final write.
        let mut ts = crate::agent::task_continuity::TaskState::default();
        ts.begin_new_operation(
            "shell",
            Some("warehouse-A-high-temp".into()),
            r#"{"command":"neomind rule disable warehouse-A-high-temp"}"#,
            None,
        );
        if let Some(op) = ts.operations.last_mut() {
            op.status = OperationStatus::Succeeded;
            op.result = Some(StructuredResult::with_body(
                true,
                "disabled",
                r#"{"success":true}"#,
                None,
            ));
        }

        let traj = distill_session_trajectory(&history, &ts.operations);
        assert_eq!(traj.total_raw_tool_calls, 21);
        assert_eq!(traj.verified_steps.len(), 2);
        assert_eq!(
            traj.verified_steps[0].command_or_action,
            "neomind device list"
        );
        assert_eq!(
            traj.verified_steps[1].command_or_action,
            "neomind rule disable warehouse-A-high-temp"
        );
    }

    #[test]
    fn format_prompt_stays_within_budget() {
        let mut traj = SessionTrajectory::default();
        for i in 0..15 {
            traj.verified_steps.push(DistilledStep {
                tool: "shell".to_string(),
                command_or_action: format!(
                    "neomind device create --id sensor-{i:03} --name \"Long Device Name Number {i} With Extra Details\" --adapter-type mqtt --config '{{\"topic\":\"sensors/zone/{i}/telemetry\"}}'"
                ),
                outcome_note: "created successfully with telemetry subscription active".to_string(),
                is_mutating: true,
            });
        }
        for i in 0..6 {
            traj.pitfalls.push(DistilledPitfall {
                tool: "shell".to_string(),
                attempted: format!("neomind device wrong-cmd-{i} --bad-flag=value-{i}"),
                reason: "unrecognized subcommand failed with non-zero exit".to_string(),
            });
        }

        let prompt = format_skill_distill_prompt(&traj);
        assert!(
            prompt.chars().count() <= MAX_DISTILL_PROMPT_CHARS,
            "prompt exceeded budget: {} > {}",
            prompt.chars().count(),
            MAX_DISTILL_PROMPT_CHARS
        );
        assert!(prompt.contains("skill(action=\"create\""));
    }

    #[test]
    fn extension_troubleshooting_skill_request_is_accepted() {
        assert!(is_skill_authoring_request(
            "把刚才排查天气扩展故障的最佳步骤总结成一个 Skill"
        ));
        assert!(is_skill_authoring_request(
            "Summarize how we fixed the extension configuration error into a skill."
        ));
        assert!(!is_skill_authoring_request("帮我编写一个天气扩展插件"));
        assert!(!is_skill_authoring_request("Create extension for Modbus"));
    }

    #[test]
    fn quoted_flag_values_extracted_intact() {
        let history = vec![
            AgentMessage::assistant_with_tools(
                "",
                vec![shell_call(
                    "c1",
                    "neomind device create --id sensor-001 --name \"Living Room Sensor\" --adapter-type mqtt",
                )],
            ),
            tool_msg("c1", "shell", r#"{"id":"sensor-001"}"#),
        ];

        let traj = distill_session_trajectory(&history, &[]);
        let params: HashMap<&str, &str> = traj
            .parameterize_candidates
            .iter()
            .map(|(k, v)| (k.as_str(), v.as_str()))
            .collect();
        assert_eq!(params.get("Living Room Sensor"), Some(&"<device_name>"));
    }

    #[test]
    fn non_shell_operation_matching_prefers_matching_path() {
        let mut ts = crate::agent::task_continuity::TaskState::default();
        let op1 = ts.begin_new_operation(
            "file_write",
            None,
            serde_json::json!({"path": "a.py", "content": "1"}).to_string(),
            None,
        );
        if let Some(op) = ts.operation_mut(&op1) {
            op.status = OperationStatus::Failed;
            op.result = Some(StructuredResult::with_body(
                false,
                "err",
                "Permission denied",
                None,
            ));
        }
        let op2 = ts.begin_new_operation(
            "file_write",
            None,
            serde_json::json!({"path": "b.py", "content": "2"}).to_string(),
            None,
        );
        if let Some(op) = ts.operation_mut(&op2) {
            op.status = OperationStatus::Succeeded;
            op.result = Some(StructuredResult::with_body(true, "ok", "written", None));
        }

        let history = vec![AgentMessage::assistant_with_tools(
            "",
            vec![ToolCall {
                name: "file_write".to_string(),
                id: "fw-b".to_string(),
                arguments: json!({"path": "b.py", "content": "2"}),
                result: None,
                round: Some(1),
            }],
        )];

        let traj = distill_session_trajectory(&history, &ts.operations);
        assert_eq!(traj.verified_steps.len(), 1);
        assert_eq!(
            traj.verified_steps[0].command_or_action,
            "file_write path=b.py"
        );
        assert!(traj.pitfalls.is_empty());
    }

    #[test]
    fn redact_secrets_handles_escaped_inline_json_and_embedded_quotes() {
        let escaped = r#"neomind connector create --name mqtt --config "{\"password\":\"topsecret\",\"token\":\"tok123\",\"host\":\"broker\"}""#;
        let red = redact_secrets(escaped);
        assert!(!red.contains("topsecret"), "redacted={red}");
        assert!(!red.contains("tok123"), "redacted={red}");
        assert!(
            red.contains(r#"\"password\":\"<SECRET>\""#),
            "redacted={red}"
        );
        assert!(red.contains(r#"\"token\":\"<SECRET>\""#), "redacted={red}");
        assert!(red.contains(r#"\"host\":\"broker\""#), "redacted={red}");

        let raw_with_quote = r#"{"password": "my\"secretVal", "api_key": "<api_key>"}"#;
        let red2 = redact_secrets(raw_with_quote);
        assert!(!red2.contains("secretVal"), "red2={red2}");
        assert!(!red2.contains("my\\"), "red2={red2}");
        assert!(red2.contains("\"<SECRET>\""), "red2={red2}");
        assert!(red2.contains("\"<api_key>\""), "red2={red2}");
    }

    #[test]
    fn distill_handles_global_neomind_flags_before_domain() {
        let history = vec![
            AgentMessage::assistant_with_tools(
                "",
                vec![
                    shell_call(
                        "c1",
                        "neomind --json device create --id dev-99 --name \"Temp Test\" --adapter-type mqtt",
                    ),
                    shell_call("c2", "neomind --format json device delete dev-99"),
                    shell_call("c3", "neomind --json device get dock-02"),
                ],
            ),
            tool_msg("c1", "shell", r#"{"id":"dev-99"}"#),
            tool_msg("c2", "shell", r#"{"success":true}"#),
            tool_msg("c3", "shell", r#"{"id":"dock-02"}"#),
        ];

        let traj = distill_session_trajectory(&history, &[]);
        assert_eq!(traj.verified_steps.len(), 1);
        assert_eq!(
            traj.verified_steps[0].command_or_action,
            "neomind --json device get dock-02"
        );
        assert!(
            traj.parameterize_candidates
                .contains(&("dock-02".to_string(), "<device_id>".to_string()))
        );
    }

    #[test]
    fn deduplicate_steps_keeps_one_discovery_and_latest_post_write_verification() {
        let steps = vec![
            DistilledStep {
                tool: "shell".into(),
                command_or_action: "neomind device list".into(),
                outcome_note: "ok".into(),
                is_mutating: false,
            },
            DistilledStep {
                tool: "shell".into(),
                command_or_action: "neomind device list".into(),
                outcome_note: "ok".into(),
                is_mutating: false,
            },
            DistilledStep {
                tool: "shell".into(),
                command_or_action: "neomind rule create --name r1".into(),
                outcome_note: "ok".into(),
                is_mutating: true,
            },
            DistilledStep {
                tool: "shell".into(),
                command_or_action: "neomind device list".into(),
                outcome_note: "mid".into(),
                is_mutating: false,
            },
            DistilledStep {
                tool: "shell".into(),
                command_or_action: "neomind rule update r1".into(),
                outcome_note: "ok".into(),
                is_mutating: true,
            },
            DistilledStep {
                tool: "shell".into(),
                command_or_action: "neomind device list".into(),
                outcome_note: "final".into(),
                is_mutating: false,
            },
        ];

        let deduped = deduplicate_steps(steps);
        let summary: Vec<(&str, &str)> = deduped
            .iter()
            .map(|s| (s.command_or_action.as_str(), s.outcome_note.as_str()))
            .collect();
        assert_eq!(
            summary,
            vec![
                ("neomind device list", "ok"),
                ("neomind rule create --name r1", "ok"),
                ("neomind rule update r1", "ok"),
                ("neomind device list", "final"),
            ]
        );
    }

    #[test]
    fn skill_replay_turns_do_not_trigger_authoring_and_update_does() {
        for replay in [
            "Following the custom Skill we just saved, onboard a new MQTT device lab-mqtt-02 using device type ne101_camera.",
            "Using the custom Transform Skill you just saved, create a data transform named temp_c_to_k.",
            "按照我们刚保存的自定义仪表板 Skill，帮我创建另一个名为 bedroom-ops 的仪表板。",
            "使用刚才保存的集群规则运维 Skill，为 coldroom-1-sensor-01 新建一条名为 coldroom1-s01-high-temp 的告警规则。",
            "用你刚才保存的自定义 Transform Skill，帮我针对 warehouse-B-sensor-01 创建一个名为 temp_c_to_k 的数据转换。",
        ] {
            assert!(
                !is_skill_authoring_request(replay),
                "Replay turn must NOT trigger skill authoring prompt: {replay}"
            );
        }

        for authoring in [
            "Save the verified workflow ('inspect -> create') as a reusable custom Skill.",
            "Please update the mqtt-onboard skill with verification steps.",
            "请把刚才的最佳路径提炼保存为一个可复用的自定义 Skill。",
            "更新一下刚保存的规则运维 Skill，补充通知验证步骤。",
        ] {
            assert!(
                is_skill_authoring_request(authoring),
                "Authoring/update request must trigger skill authoring: {authoring}"
            );
        }
    }

    #[test]
    fn unwrap_shell_stdout_and_timeout_and_url_redaction() {
        // Production ShellTool JSON envelope with UUID in stdout
        let create_env = serde_json::json!({
            "exit_code": 0,
            "stdout": r#"{"success":true,"data":{"id":"uuid-9911","name":"tmp-rule"}}"#,
            "stderr": "",
            "command": "neomind rule create --name tmp-rule"
        })
        .to_string();
        let history = vec![
            AgentMessage::assistant_with_tools(
                "",
                vec![
                    shell_call("c1", "neomind rule create --name tmp-rule"),
                    shell_call("c2", "neomind rule delete uuid-9911"),
                    shell_call("c3", "neomind device list"),
                    shell_call("c4", "tail -n 20 /var/log/app.log"),
                    shell_call("c5", "ping -c 3 10.0.0.1"),
                ],
            ),
            tool_msg("c1", "shell", &create_env),
            tool_msg(
                "c2",
                "shell",
                r#"{"exit_code":0,"stdout":"{\"success\":true}","stderr":""}"#,
            ),
            tool_msg(
                "c3",
                "shell",
                r#"{"exit_code":0,"stdout":"{\"success\":true,\"data\":{\"types\":[]}}","stderr":""}"#,
            ),
            tool_msg(
                "c4",
                "shell",
                r#"{"exit_code":0,"stdout":"warn: upstream connection refused once","stderr":""}"#,
            ),
            tool_msg(
                "c5",
                "shell",
                r#"{"exit_code":null,"stdout":"","stderr":"timed out","timed_out":true}"#,
            ),
        ];
        // Note: empty tool_call_id production path via `tc.result` isn't used in this helper,
        // so content covers unwrapped stdout, timeout failure, and exit_code=0 log read!
        let traj = distill_session_trajectory(&history, &[]);
        let cmds: Vec<&str> = traj
            .verified_steps
            .iter()
            .map(|s| s.command_or_action.as_str())
            .collect();
        assert!(
            !cmds.contains(&"neomind rule create --name tmp-rule"),
            "rolled-back UUID create must prune"
        );
        assert!(
            cmds.contains(&"tail -n 20 /var/log/app.log"),
            "exit_code=0 log read must NOT be treated as pitfall"
        );
        assert!(
            !cmds.contains(&"ping -c 3 10.0.0.1"),
            "timed_out=true must become pitfall"
        );

        let red = redact_secrets(
            r#"mqtt://admin:s3cr3t@192.168.1.10 --password "a\"b" -H "Authorization: Bearer  tok_abc""#,
        );
        assert!(!red.contains("s3cr3t"), "URL password leaked: {red}");
        assert!(
            !red.contains("a\\\"b"),
            "escaped quote password leaked: {red}"
        );
        assert!(!red.contains("tok_abc"), "multi-space Bearer leaked: {red}");
    }

    #[test]
    fn round2_utf8_panic_redaction_and_mutation_regressions() {
        // UTF-8 byte-length shifts (`K` 3->1 byte, `İ` 2->3 bytes) must never panic
        assert!(is_skill_authoring_request("创建 K中skill"));
        assert!(is_skill_authoring_request("创建 İİİİİİskill中"));

        // Polite replay turns & read queries must return false; multi-verb authoring returns true
        assert!(!is_skill_authoring_request(
            "请按照我们刚保存的自定义 Skill，帮我创建仪表板"
        ));
        assert!(!is_skill_authoring_request(
            "Please use our saved skill to onboard device X"
        ));
        assert!(!is_skill_authoring_request("What does the saved skill do?"));
        assert!(!is_skill_authoring_request(
            "Can you show me the credit score skill?"
        ));
        assert!(!is_skill_authoring_request(
            "按照刚才保存的 Skill，把输出保存为 JSON"
        ));
        assert!(is_skill_authoring_request(
            "先创建设备 sensor-01，再创建一个排障技能"
        ));

        // URL path/query `@`, password with `@`, empty quoted Bearer, hyphen secret
        let u1 = redact_secrets("http://registry.local:4873/@scope/pkg");
        assert_eq!(u1, "http://registry.local:4873/@scope/pkg");
        let u2 = redact_secrets("mqtt://admin:p@ssw0rd@192.168.1.10:1883");
        assert!(
            !u2.contains("ssw0rd") && u2.ends_with("@192.168.1.10:1883"),
            "got {u2}"
        );
        let u3 = redact_secrets(r#"curl -H "Authorization: Bearer " https://api.example.com/v1"#);
        assert!(
            u3.ends_with(r#"https://api.example.com/v1"#)
                && u3.contains("\"Authorization: Bearer \""),
            "got {u3}"
        );
        let u4 = redact_secrets("neomind connector create --password=-mySecret123");
        assert!(!u4.contains("mySecret123"), "got {u4}");

        // Chained mutations & alias write vs readonly diagnostics
        assert!(is_mutating_shell_command(
            "neomind device list && neomind device create --id d1 --adapter-type mqtt"
        ));
        assert!(is_mutating_shell_command("neomind message ack msg-1"));
        assert!(!is_mutating_shell_command("tcpdump -c 5 tcp port 1883"));
        assert!(!is_mutating_shell_command("grep -i alarm /var/log/syslog"));
    }

    #[test]
    fn round3_p1_redaction_and_intent_regressions() {
        assert_eq!(
            redact_secrets("journalctl -u mosquitto -n 50 --no-pager"),
            "journalctl -u mosquitto -n 50 --no-pager"
        );
        assert_eq!(
            redact_secrets(r#"neomind agent create --name "Basic Monitor""#),
            r#"neomind agent create --name "Basic Monitor""#
        );
        let auth_basic =
            redact_secrets("curl -H 'Authorization: Basic dXNlcjpwYXNz' http://example.com");
        assert!(auth_basic.contains("Basic <SECRET>"), "got: {auth_basic}");
        let curl_user = redact_secrets("curl -u admin:secret http://example.com");
        assert!(curl_user.contains("-u admin:<SECRET>"), "got: {curl_user}");
        let escaped_pw =
            redact_secrets(r#"sh -c "neomind connector create --password \"mysecret\"""#);
        assert!(!escaped_pw.contains("mysecret"), "got: {escaped_pw}");

        assert!(!is_skill_authoring_request(
            "Create a new dashboard using our saved skill"
        ));
        assert!(!is_skill_authoring_request(
            "把刚才保存的 Skill 的输出保存为 JSON"
        ));
        assert!(is_skill_authoring_request(
            "创建一个告警技能，不要参考旧的 skill"
        ));
    }

    #[test]
    fn redacts_env_headers_short_flags_colonless_urls_and_keeps_uid_gid() {
        let samples = [
            ("export MQTT_PASSWORD=mqtt_pass_123", "mqtt_pass_123"),
            ("docker run -e DB_TOKEN=db_tok_999 alpine", "db_tok_999"),
            ("sshpass -p SshPass99 ssh root@10.0.0.1", "SshPass99"),
            ("mysql -u root -pS3cret! neomind", "S3cret!"),
            ("cli --client-secret secret_val_42", "secret_val_42"),
            ("curl -d 'user=alice&password=formPass77'", "formPass77"),
            (
                "curl -H 'X-API-Key: headerKey88' https://x.io",
                "headerKey88",
            ),
            (
                "curl -H 'Auth: Basic dXNlcjpwYXNz' https://x.io",
                "dXNlcjpwYXNz",
            ),
            ("密码: cnPass55", "cnPass55"),
            (
                "git clone https://glpat_tok_xyz123@git.example.com/a.git",
                "glpat_tok_xyz123",
            ),
        ];
        for (raw, leak) in samples {
            let red = redact_secrets(raw);
            assert!(
                !red.contains(leak) && red.contains("<SECRET>"),
                "failed to redact `{leak}` from `{raw}` -> got `{red}`"
            );
        }

        // Numeric UID:GID must never be mangled
        let docker_uid = "docker exec -u 1000:1000 mqtt-broker id";
        assert_eq!(redact_secrets(docker_uid), docker_uid);

        // Cancelled/Prepared/Running ops must be skipped, and file_read body containing "permission denied" / "not found" must succeed
        let history = vec![
            AgentMessage::assistant_with_tools(
                "",
                vec![
                    shell_call("c1", "neomind device create --id cancelled-dev"),
                    ToolCall {
                        id: "c2".into(),
                        name: "file_read".into(),
                        arguments: serde_json::json!({"path": "/var/log/err.txt"}),
                        result: None,
                        round: Some(0),
                    },
                ],
            ),
            tool_msg(
                "c1",
                "shell",
                r#"{"exit_code":0,"stdout":"{\"success\":true}"}"#,
            ),
            tool_msg(
                "c2",
                "file_read",
                "note: old log had permission denied and key not found",
            ),
        ];
        let op = OperationRecord {
            operation_id: "op-cancel".into(),
            origin_turn_id: 1,
            tool_name: "shell".into(),
            domain: Some("device".into()),
            action: Some("create".into()),
            target: Some("cancelled-dev".into()),
            arguments: serde_json::json!({"command": "neomind device create --id cancelled-dev"})
                .to_string(),
            status: OperationStatus::Cancelled,
            result: None,
            evidence: Vec::new(),
            write_fingerprint: Some("shell|neomind device create --id cancelled-dev".into()),
            replay_invalidated: false,
            capability: None,
            owner_id: None,
            created_at_ms: 0,
            updated_at_ms: 1,
        };
        let traj = distill_session_trajectory(&history, &[op]);
        assert!(
            !traj
                .verified_steps
                .iter()
                .any(|s| s.command_or_action.contains("cancelled-dev")),
            "cancelled op leaked into verified_steps"
        );
        assert!(
            traj.verified_steps.iter().any(|s| s.tool == "file_read"),
            "file_read mentioning 'permission denied' / 'not found' was falsely marked failed"
        );
    }

    #[test]
    fn redact_secrets_handles_backticks_short_flag_termination_and_modern_secrets() {
        // P0 DoS regression: delimiters after short-password commands must terminate immediately.
        for trap in [
            "Run `sudo mosquitto_sub -h broker -t '#'`",
            "Run (mysql -u root -p<password>)",
            "mysql -u root -e \"SELECT 1\"\r\n",
            "First run mysql -u root, then check",
        ] {
            let red = redact_secrets(trap);
            assert!(!red.is_empty(), "redaction failed on `{trap}`");
        }

        // P3 false positive: trailing flag before punctuation in prose must not be rewritten.
        let prose_flag = "pass --token , then check (--password )";
        assert_eq!(redact_secrets(prose_flag), prose_flag);

        // P1 backticks, suffixed JSON keys, NeoMind keys, provider keys, PEM private keys, and strict placeholders.
        let cases = [
            ("Run `MYSQL_PASSWORD=SuperSecret123`", "SuperSecret123"),
            ("Run `sshpass -p SuperSecret123 ssh host`", "SuperSecret123"),
            ("Run `mysql -u root -pSuperSecret123`", "SuperSecret123"),
            (
                "Run `mosquitto_pub -P SuperSecret123 -t a -m b`",
                "SuperSecret123",
            ),
            ("Run `--client-secret LiveSecret123`", "LiveSecret123"),
            (r#"{"mqtt_password": "real_pass_1"}"#, "real_pass_1"),
            (r#"{"openai_api_key": "live_key_123"}"#, "live_key_123"),
            (r#"{"webhook_secret": "whsec_xyz_99"}"#, "whsec_xyz_99"),
            (
                "Key nmk_0123456789abcdef0123456789abcdef",
                "nmk_0123456789abcdef",
            ),
            ("ghp_1234567890abcdefghij1234567890ab", "ghp_1234567890"),
            (
                "-----BEGIN OPENSSH PRIVATE KEY-----\nAAAAb3NzaC1rZXktdjE=\n-----END OPENSSH PRIVATE KEY-----",
                "AAAAb3NzaC1rZXktdjE=",
            ),
            ("--password $ecretPass123!", "$ecretPass123!"),
            ("--password <a>REAL_SECRET<b>", "REAL_SECRET"),
            ("--password $2b$12$abcdefghijklmnopqrstuv", "$2b$12$"),
        ];
        for (raw, leak) in cases {
            let red = redact_secrets(raw);
            assert!(
                !red.contains(leak) && red.contains("<SECRET>"),
                "expected `{leak}` to be redacted in `{raw}`, got `{red}`"
            );
        }

        // Genuine placeholders remain intact.
        for safe in [
            "mysql -u root -p<db_password>",
            "sshpass -p $SSH_PASS ssh host",
            "export API_KEY=${MY_API_KEY}",
            r#"{"password": "<password>"}"#,
        ] {
            assert_eq!(redact_secrets(safe), safe, "placeholder `{safe}` mutated");
        }
    }

    #[test]
    fn post_compaction_recovers_dropped_operations_in_order_and_prunes_dead_ends() {
        use crate::agent::task_continuity::StructuredResult;

        // Compacted history retains only a summary and a final verification call.
        let history = vec![
            AgentMessage::user("Summary of earlier onboarding work..."),
            AgentMessage::assistant_with_tools(
                "Checking device.",
                vec![ToolCall {
                    id: "c-final".into(),
                    name: "shell".into(),
                    arguments: serde_json::json!({"command": "neomind device get lab-mqtt-01"}),
                    result: None,
                    round: Some(0),
                }],
            ),
            tool_msg(
                "c-final",
                "shell",
                r#"{"exit_code":0,"stdout":"{\"id\":\"lab-mqtt-01\"}"}"#,
            ),
        ];

        let ops = vec![
            OperationRecord {
                operation_id: "op-probe-miss".into(),
                origin_turn_id: 1,
                tool_name: "shell".into(),
                domain: Some("device".into()),
                action: Some("create".into()),
                target: Some("lab-mqtt-01".into()),
                arguments: serde_json::json!({
                    "command": "neomind device create lab-mqtt-01 --bad-flag"
                })
                .to_string(),
                status: OperationStatus::Failed,
                result: Some(StructuredResult {
                    success: false,
                    summary: "unknown flag".into(),
                    body: r#"{"exit_code":2,"stderr":"error: unexpected argument '--bad-flag'"}"#.into(),
                    details_ref: None,
                }),
                evidence: vec![],
                write_fingerprint: None,
                replay_invalidated: false,
                capability: None,
                owner_id: None,
                created_at_ms: 100,
                updated_at_ms: 110,
            },
            OperationRecord {
                operation_id: "op-types".into(),
                origin_turn_id: 1,
                tool_name: "shell".into(),
                domain: Some("device".into()),
                action: Some("types".into()),
                target: None,
                arguments: serde_json::json!({"command": "neomind device types"}).to_string(),
                status: OperationStatus::Succeeded,
                result: Some(StructuredResult {
                    success: true,
                    summary: "listed types".into(),
                    body: r#"{"exit_code":0,"stdout":"[\"ne101_camera\"]"}"#.into(),
                    details_ref: None,
                }),
                evidence: vec![],
                write_fingerprint: None,
                replay_invalidated: false,
                capability: None,
                owner_id: None,
                created_at_ms: 200,
                updated_at_ms: 210,
            },
            OperationRecord {
                operation_id: "op-create".into(),
                origin_turn_id: 1,
                tool_name: "shell".into(),
                domain: Some("device".into()),
                action: Some("create".into()),
                target: Some("lab-mqtt-01".into()),
                arguments: serde_json::json!({
                    "command": "neomind device create --id lab-mqtt-01 --type ne101_camera --adapter mqtt"
                })
                .to_string(),
                status: OperationStatus::Succeeded,
                result: Some(StructuredResult {
                    success: true,
                    summary: "created device".into(),
                    body: r#"{"exit_code":0,"stdout":"{\"success\":true}"}"#.into(),
                    details_ref: None,
                }),
                evidence: vec![],
                write_fingerprint: None,
                replay_invalidated: false,
                capability: None,
                owner_id: None,
                created_at_ms: 300,
                updated_at_ms: 310,
            },
            // Same call present in surviving final turn (matched by used_op_indices)
            OperationRecord {
                operation_id: "op-get".into(),
                origin_turn_id: 2,
                tool_name: "shell".into(),
                domain: Some("device".into()),
                action: Some("get".into()),
                target: Some("lab-mqtt-01".into()),
                arguments: serde_json::json!({"command": "neomind device get lab-mqtt-01"})
                    .to_string(),
                status: OperationStatus::Succeeded,
                result: Some(StructuredResult {
                    success: true,
                    summary: "verified device".into(),
                    body: r#"{"exit_code":0,"stdout":"{\"id\":\"lab-mqtt-01\"}"}"#.into(),
                    details_ref: None,
                }),
                evidence: vec![],
                write_fingerprint: None,
                replay_invalidated: false,
                capability: None,
                owner_id: None,
                created_at_ms: 400,
                updated_at_ms: 410,
            },
        ];

        let traj = distill_session_trajectory(&history, &ops);
        assert!(traj.pitfalls.is_empty());
        assert_eq!(traj.verified_steps.len(), 3);
        assert_eq!(
            traj.verified_steps[0].command_or_action,
            "neomind device types"
        );
        assert!(
            traj.verified_steps[1]
                .command_or_action
                .starts_with("neomind device create")
        );
        assert_eq!(
            traj.verified_steps[2].command_or_action,
            "neomind device get lab-mqtt-01"
        );
        assert!(
            traj.parameterize_candidates
                .iter()
                .any(|(lit, _)| lit == "lab-mqtt-01")
        );
    }

    #[test]
    fn uncompacted_history_does_not_duplicate_matched_operations() {
        use crate::agent::task_continuity::StructuredResult;

        let history = vec![
            AgentMessage::assistant_with_tools(
                "Listing types.",
                vec![ToolCall {
                    id: "c1".into(),
                    name: "shell".into(),
                    arguments: serde_json::json!({"command": "neomind device types"}),
                    result: None,
                    round: Some(0),
                }],
            ),
            tool_msg("c1", "shell", r#"{"exit_code":0,"stdout":"[\"cam\"]"}"#),
        ];
        let ops = vec![OperationRecord {
            operation_id: "op-1".into(),
            origin_turn_id: 1,
            tool_name: "shell".into(),
            domain: Some("device".into()),
            action: Some("types".into()),
            target: None,
            arguments: serde_json::json!({"command": "neomind device types"}).to_string(),
            status: OperationStatus::Succeeded,
            result: Some(StructuredResult {
                success: true,
                summary: "ok".into(),
                body: r#"{"exit_code":0,"stdout":"[\"cam\"]"}"#.into(),
                details_ref: None,
            }),
            evidence: vec![],
            write_fingerprint: None,
            replay_invalidated: false,
            capability: None,
            owner_id: None,
            created_at_ms: 10,
            updated_at_ms: 20,
        }];
        let traj = distill_session_trajectory(&history, &ops);
        assert_eq!(traj.verified_steps.len(), 1);
    }
}

use super::*;

/// Stable fingerprint for a mutating write (tool + canonical args).
pub fn write_fingerprint(tool: &str, args_canonical: &str) -> String {
    format!("{tool}|{args_canonical}")
}

/// Recursively sort object keys so fingerprint strings are order-independent.
///
/// Workspace `serde_json` enables `preserve_order` (ABI). `to_string` then
/// follows insertion order — two equal maps built with different key order
/// would mint different write fingerprints and bypass Unknown / anti-replay.
pub fn sort_json_keys(value: &serde_json::Value) -> serde_json::Value {
    match value {
        serde_json::Value::Object(map) => {
            let mut keys: Vec<&String> = map.keys().collect();
            keys.sort();
            let mut sorted = serde_json::Map::with_capacity(map.len());
            for k in keys {
                if let Some(v) = map.get(k) {
                    sorted.insert(k.clone(), sort_json_keys(v));
                }
            }
            serde_json::Value::Object(sorted)
        }
        serde_json::Value::Array(items) => {
            serde_json::Value::Array(items.iter().map(sort_json_keys).collect())
        }
        other => other.clone(),
    }
}

/// Stable JSON serialization for write fingerprints (sorted object keys).
pub fn stable_json_string(value: &serde_json::Value) -> String {
    serde_json::to_string(&sort_json_keys(value)).unwrap_or_default()
}

/// Fingerprint a tool result body for evidence (length-capped).
pub fn result_fingerprint(result: &str) -> String {
    use std::collections::hash_map::DefaultHasher;
    use std::hash::{Hash, Hasher};
    let mut h = DefaultHasher::new();
    result.hash(&mut h);
    format!("{:x}", h.finish())
}

pub(super) fn short_op_id(id: &str) -> &str {
    &id[..id.floor_char_boundary(8)]
}

/// Parse the JSON object printed by `neomind …` CLI inside a `ShellTool` result
/// (`result_data["stdout"]`), returning `None` if stdout is missing or non-JSON.
pub(super) fn extract_cli_stdout_json(
    result_data: &serde_json::Value,
) -> Option<serde_json::Value> {
    if let Some(stdout) = result_data.get("stdout").and_then(|v| v.as_str()) {
        if let Ok(v) = serde_json::from_str::<serde_json::Value>(stdout.trim()) {
            return Some(v);
        }
    }
    None
}

/// Extract exact delivery tag (`adapter_accepted`, `queued`, `device_ack`,
/// `physical_effect_verified`, `extension_accepted`) from a stored result body.
pub(super) fn extract_delivery_tag_from_body(body: &str) -> Option<String> {
    let v = serde_json::from_str::<serde_json::Value>(body).ok()?;
    let candidates = [
        v.get("delivery").and_then(|x| x.as_str()),
        v.get("data")
            .and_then(|d| d.get("delivery"))
            .and_then(|x| x.as_str()),
    ];
    for c in candidates.into_iter().flatten() {
        let t = c.trim();
        if !t.is_empty() {
            return Some(t.to_string());
        }
    }
    if let Some(stdout_json) = extract_cli_stdout_json(&v) {
        for c in [
            stdout_json.get("delivery").and_then(|x| x.as_str()),
            stdout_json
                .get("data")
                .and_then(|d| d.get("delivery"))
                .and_then(|x| x.as_str()),
            stdout_json
                .get("data")
                .and_then(|d| d.get("data"))
                .and_then(|d| d.get("delivery"))
                .and_then(|x| x.as_str()),
        ]
        .into_iter()
        .flatten()
        {
            let t = c.trim();
            if !t.is_empty() {
                return Some(t.to_string());
            }
        }
    }
    None
}

/// Whether two receipt targets describe the same business identity for E4
/// Rejected-folding.
///
/// Exact target match always counts. When domain+action agree, a fallback
/// `{domain}:{action}` target (used when concrete ID extraction failed on a
/// preflight clap error) is also treated as compatible with a later concrete
/// target for the same command.
pub(super) fn receipt_targets_compatible(
    left_target: &str,
    left_domain: Option<&str>,
    left_action: Option<&str>,
    right_target: &str,
    right_domain: Option<&str>,
    right_action: Option<&str>,
) -> bool {
    if left_target == right_target {
        return true;
    }
    match (left_domain, left_action, right_domain, right_action) {
        (Some(ld), Some(la), Some(rd), Some(ra)) if ld == rd && la == ra => {
            let fallback = format!("{ld}:{la}");
            left_target == fallback || right_target == fallback
        }
        _ => false,
    }
}

/// Drop pre-submission `Rejected` receipts that were superseded by a later
/// real outcome for the same business identity, and collapse duplicate
/// Rejected retries down to the latest one.
pub(super) fn collapse_superseded_rejected_receipts(
    items: Vec<(TargetReceipt, Option<String>, Option<String>)>,
) -> Vec<TargetReceipt> {
    let n = items.len();
    let mut keep = vec![true; n];

    for i in 0..n {
        if items[i].0.status != OperationStatus::Rejected {
            continue;
        }
        let superseded = items.iter().enumerate().any(|(j, (other, od, oa))| {
            if i == j || !keep[j] {
                return false;
            }
            // Any non-Rejected outcome for the same identity supersedes the
            // preflight Rejected attempt (including in-progress / cancelled).
            if other.status == OperationStatus::Rejected {
                return false;
            }
            receipt_targets_compatible(
                &items[i].0.target,
                items[i].1.as_deref(),
                items[i].2.as_deref(),
                &other.target,
                od.as_deref(),
                oa.as_deref(),
            )
        });
        if superseded {
            keep[i] = false;
            continue;
        }
        // Multiple Rejected attempts for the same identity → keep only the
        // latest (highest index).
        for j in (i + 1)..n {
            if !keep[j] || items[j].0.status != OperationStatus::Rejected {
                continue;
            }
            if receipt_targets_compatible(
                &items[i].0.target,
                items[i].1.as_deref(),
                items[i].2.as_deref(),
                &items[j].0.target,
                items[j].1.as_deref(),
                items[j].2.as_deref(),
            ) {
                keep[i] = false;
                break;
            }
        }
    }

    items
        .into_iter()
        .zip(keep)
        .filter_map(|((receipt, _, _), keep)| keep.then_some(receipt))
        .collect()
}

/// Extract a compact failure/unknown/rejected reason string for E4 per-target receipts.
pub(super) fn extract_compact_failure_reason(result: &StructuredResult) -> Option<String> {
    let raw = serde_json::from_str::<serde_json::Value>(&result.body)
        .ok()
        .and_then(|v| {
            extract_cli_stdout_json(&v)
                .and_then(|s| {
                    s.get("error")
                        .and_then(|e| e.as_str())
                        .or_else(|| s.get("message").and_then(|m| m.as_str()))
                        .map(str::to_string)
                })
                .or_else(|| {
                    v.get("error")
                        .and_then(|e| e.as_str())
                        .filter(|s| !s.trim().is_empty())
                        .map(str::to_string)
                })
                .or_else(|| {
                    v.get("stderr")
                        .and_then(|e| e.as_str())
                        .and_then(|s| s.lines().next())
                        .filter(|s| !s.trim().is_empty())
                        .map(str::to_string)
                })
        })
        .unwrap_or_else(|| result.summary.clone());

    let trimmed = raw
        .trim()
        .strip_prefix("Error:")
        .or_else(|| raw.trim().strip_prefix("error:"))
        .unwrap_or(raw.trim())
        .trim();
    if trimmed.is_empty() {
        return None;
    }
    let single_line: String = trimmed.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut compact: String = single_line.chars().take(60).collect();
    if single_line.chars().count() > 60 {
        compact.push('…');
    }
    Some(compact)
}

/// Extract `(domain, action)` from a tool call (e.g. `shell` running
/// `neomind device control ...` -> `(Some("device"), Some("control"))`).
pub fn extract_operation_domain_action(
    tool_name: &str,
    arguments: &serde_json::Value,
) -> (Option<String>, Option<String>) {
    let real = crate::tools::resolve_tool_name(tool_name);
    if real == "shell" {
        if let Some(cmd) = arguments.get("command").and_then(|v| v.as_str()) {
            let argv = crate::toolkit::shell::tokenize_neomind_command(cmd.trim())
                .unwrap_or_else(|_| cmd.split_whitespace().map(str::to_string).collect());
            let argv = crate::toolkit::shell::strip_host_meta_from_argv(argv);
            let argv = neomind_cli_ops::json_arg::strip_global_cli_flags(&argv);
            if argv.first().map(String::as_str) == Some("neomind") {
                let domain = argv.get(1).cloned();
                let action = argv.get(2).cloned();
                return (domain, action);
            }
        }
        return (Some("shell".to_string()), None);
    }
    if let Some((ext_id, cmd)) = neomind_core::extension::parse_extension_tool_name(&real) {
        return (
            Some("extension".to_string()),
            Some(format!("{ext_id}:{cmd}")),
        );
    }
    let action = arguments
        .get("action")
        .and_then(|v| v.as_str())
        .map(str::to_string);
    (Some(real), action)
}

/// Best-effort target extraction from tool arguments (device / name / channel…).
pub fn extract_operation_target(arguments: &serde_json::Value) -> Option<String> {
    for key in [
        "device",
        "device_id",
        "deviceId",
        "target",
        "name",
        "channel",
        "agent",
        "id",
    ] {
        if let Some(s) = arguments.get(key).and_then(|v| v.as_str()) {
            let t = s.trim();
            if !t.is_empty() {
                return Some(t.to_string());
            }
        }
    }
    // Shell command: first look for explicit target flags (`--device`, `--name`,
    // `--channel`, `--id`), then fall back to positional `<ID>` on `neomind <domain> <action> <ID>`.
    if let Some(cmd) = arguments.get("command").and_then(|v| v.as_str()) {
        let parts: Vec<&str> = cmd.split_whitespace().collect();
        for i in 0..parts.len() {
            if matches!(parts[i], "--device" | "--name" | "--channel" | "--id") {
                if let Some(v) = shell_flag_value(&parts, i) {
                    if !v.is_empty() {
                        return Some(v);
                    }
                }
            }
        }
        let argv = crate::toolkit::shell::tokenize_neomind_command(cmd.trim())
            .unwrap_or_else(|_| parts.iter().map(|s| (*s).to_string()).collect());
        let argv = crate::toolkit::shell::strip_host_meta_from_argv(argv);
        let argv = neomind_cli_ops::json_arg::strip_global_cli_flags(&argv);
        if argv.first().map(String::as_str) == Some("neomind") && argv.len() >= 4 {
            let domain = argv[1].as_str();
            let action = argv[2].as_str();
            let candidate = argv[3].as_str();
            let has_positional_target = matches!(
                (domain, action),
                (
                    "device",
                    "control" | "update" | "delete" | "write-metric" | "get" | "history" | "latest"
                ) | (
                    "dashboard",
                    "update"
                        | "update-component"
                        | "add-components"
                        | "remove-components"
                        | "delete"
                        | "share"
                        | "get"
                ) | (
                    "rule",
                    "update"
                        | "delete"
                        | "enable"
                        | "disable"
                        | "test"
                        | "get"
                        | "explain"
                        | "history"
                ) | (
                    "agent",
                    "update"
                        | "delete"
                        | "control"
                        | "invoke"
                        | "clear-memory"
                        | "send-message"
                        | "get"
                        | "memory"
                        | "executions"
                        | "latest-execution"
                        | "conversation"
                ) | (
                    "extension",
                    "invoke" | "config" | "reload" | "uninstall" | "status" | "logs" | "get"
                ) | (
                    "transform",
                    "update" | "delete" | "enable" | "disable" | "get" | "executions"
                ) | (
                    "push",
                    "update"
                        | "delete"
                        | "enable"
                        | "disable"
                        | "start"
                        | "stop"
                        | "test"
                        | "get"
                        | "logs"
                ) | (
                    "connector",
                    "update" | "delete" | "enable" | "disable" | "test" | "get"
                ) | (
                    "message",
                    "get" | "read" | "delete" | "channel-get" | "channel-delete" | "channel-test"
                ) | ("operation", "get")
            );
            if has_positional_target && !candidate.is_empty() && !candidate.starts_with('-') {
                return Some(candidate.to_string());
            }
        }
    }
    None
}

/// Read a CLI flag value after `parts[flag_idx]`, rejoining quoted tokens.
fn shell_flag_value(parts: &[&str], flag_idx: usize) -> Option<String> {
    let first = *parts.get(flag_idx + 1)?;
    if first.starts_with('"') {
        if first.len() > 1 && first.ends_with('"') {
            return Some(first.trim_matches('"').to_string());
        }
        let mut acc = first.trim_start_matches('"').to_string();
        for part in parts.iter().skip(flag_idx + 2) {
            acc.push(' ');
            if part.ends_with('"') {
                acc.push_str(part.trim_end_matches('"'));
                return Some(acc);
            }
            acc.push_str(part);
        }
        return Some(acc);
    }
    Some(first.to_string())
}

/// Cap a result body for storage on [`StructuredResult`].
pub fn cap_result_body(body: &str) -> String {
    const MAX: usize = 4_096;
    if body.len() <= MAX {
        body.to_string()
    } else {
        let mut out = body.chars().take(MAX).collect::<String>();
        out.push('…');
        out
    }
}

/// Bodies larger than this get a `details_ref` in the model-facing summary.
pub const DETAILS_REF_BODY_THRESHOLD: usize = 512;

/// Build `$cached:op:<operation_id>` when the body is large enough that the
/// model must not treat a truncated prefix as the fact.
pub fn details_ref_for_body(operation_id: &str, body: &str) -> Option<String> {
    if body.len() > DETAILS_REF_BODY_THRESHOLD {
        Some(format!("$cached:op:{operation_id}"))
    } else {
        None
    }
}

/// Extract short factual needles from a tool body (never a raw 120-char slice).
pub fn extract_result_needles(body: &str) -> Vec<String> {
    let mut needles = Vec::new();
    if let Ok(v) = serde_json::from_str::<serde_json::Value>(body) {
        for key in [
            "exit_code",
            "status",
            "queued",
            "state",
            "device",
            "device_id",
            "id",
            "error",
            "timed_out",
            "success",
        ] {
            if let Some(val) = v.get(key) {
                let s = match val {
                    serde_json::Value::String(s) => s.clone(),
                    other => other.to_string(),
                };
                if !s.is_empty() && s.len() < 80 {
                    needles.push(format!("{key}={s}"));
                }
            }
        }
        if let Some(stdout) = v.get("stdout").and_then(|x| x.as_str()) {
            if let Some(line) = stdout.lines().find(|l| !l.trim().is_empty()) {
                let brief: String = line.chars().take(60).collect();
                needles.push(format!("stdout_line={brief}"));
            }
        }
    } else {
        // Non-JSON: keep a single status-like token if present.
        let lower = body.to_lowercase();
        for token in ["queued", "ok", "error", "failed", "timeout", "unknown"] {
            if lower.contains(token) {
                needles.push(token.to_string());
                break;
            }
        }
    }
    needles
}

/// Structured summary for ops / confirm_step — **not** `body.chars().take(120)`.
pub fn build_structured_summary(
    tool_name: &str,
    status_label: &str,
    body: &str,
    target: Option<&str>,
    error: Option<&str>,
) -> String {
    let mut parts = vec![format!("{tool_name}:{status_label}")];
    if let Some(t) = target {
        if !t.is_empty() {
            parts.push(format!("target={t}"));
        }
    }
    if let Some(e) = error {
        let brief: String = e.chars().take(80).collect();
        parts.push(format!("error={brief}"));
    }
    let needles = extract_result_needles(body);
    if !needles.is_empty() {
        parts.push(needles.join(","));
    } else if body.is_empty() {
        parts.push("body=empty".into());
    } else {
        parts.push(format!("body_len={}", body.len()));
    }
    parts.join(" ")
}

/// Full structured result for an Operation (body kept; details_ref when large).
pub fn build_structured_result(
    operation_id: &str,
    tool_name: &str,
    status_label: &str,
    success: bool,
    body: &str,
    target: Option<&str>,
    error: Option<&str>,
) -> StructuredResult {
    let summary = build_structured_summary(tool_name, status_label, body, target, error);
    let details_ref = details_ref_for_body(operation_id, body);
    StructuredResult::with_body(success, summary, cap_result_body(body), details_ref)
}

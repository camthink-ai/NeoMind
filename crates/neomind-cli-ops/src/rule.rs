use crate::ApiClient;
use crate::types::CliResponse;
use anyhow::Result;
use serde_json::json;

fn extract_rules_array(data: &serde_json::Value) -> Option<&[serde_json::Value]> {
    data.as_array()
        .or_else(|| data.get("rules").and_then(|v| v.as_array()))
        .or_else(|| {
            data.get("data").and_then(|d| {
                d.as_array()
                    .or_else(|| d.get("rules").and_then(|v| v.as_array()))
            })
        })
        .map(Vec::as_slice)
}

fn rule_item_id(r: &serde_json::Value) -> Option<&str> {
    r.get("id")
        .and_then(|v| v.as_str())
        .or_else(|| r.get("rule_id").and_then(|v| v.as_str()))
        .filter(|s| !s.is_empty())
}

fn insert_non_null(
    map: &mut serde_json::Map<String, serde_json::Value>,
    key: &str,
    val: Option<&serde_json::Value>,
) {
    if let Some(v) = val.filter(|v| !v.is_null()) {
        map.insert(key.to_string(), v.clone());
    }
}

fn looks_like_uuid(s: &str) -> bool {
    let bytes = s.as_bytes();
    bytes.len() == 36
        && bytes[8] == b'-'
        && bytes[13] == b'-'
        && bytes[18] == b'-'
        && bytes[23] == b'-'
        && bytes
            .iter()
            .enumerate()
            .all(|(i, b)| matches!(i, 8 | 13 | 18 | 23) || b.is_ascii_hexdigit())
}

fn encode_path_segment(s: &str) -> String {
    if s == "." {
        return "%2E".to_string();
    }
    if s == ".." {
        return "%2E%2E".to_string();
    }
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char);
            }
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

fn resolve_rule_id_from_list(rules: &[serde_json::Value], id_or_name: &str) -> Result<String> {
    let trimmed = id_or_name.trim();
    if trimmed.is_empty() {
        anyhow::bail!("Rule ID or name must not be empty.");
    }
    for r in rules {
        if rule_item_id(r) == Some(trimmed) {
            return Ok(trimmed.to_string());
        }
    }
    let exact: Vec<&str> = rules
        .iter()
        .filter(|r| r.get("name").and_then(|v| v.as_str()) == Some(trimmed))
        .filter_map(rule_item_id)
        .collect();
    match exact.as_slice() {
        [single] => return Ok((*single).to_string()),
        many if many.len() > 1 => {
            anyhow::bail!(
                "Multiple rules match name '{}' ({}). Specify the exact rule ID from `neomind rule list`.",
                trimmed,
                many.join(", ")
            );
        }
        _ => {}
    }
    let ci: Vec<&str> = rules
        .iter()
        .filter(|r| {
            r.get("name")
                .and_then(|v| v.as_str())
                .is_some_and(|n| n.eq_ignore_ascii_case(trimmed))
        })
        .filter_map(rule_item_id)
        .collect();
    match ci.as_slice() {
        [single] => Ok((*single).to_string()),
        many if many.len() > 1 => anyhow::bail!(
            "Multiple rules match name '{}' ({}). Specify the exact rule ID from `neomind rule list`.",
            trimmed,
            many.join(", ")
        ),
        _ => Ok(trimmed.to_string()),
    }
}

async fn resolve_rule_id(client: &ApiClient, id_or_name: &str) -> Result<String> {
    let trimmed = id_or_name.trim();
    if trimmed.is_empty() {
        anyhow::bail!("Rule ID or name must not be empty.");
    }
    if looks_like_uuid(trimmed) {
        return Ok(trimmed.to_string());
    }
    let Ok(data) = client.get("/rules").await else {
        return Ok(trimmed.to_string());
    };
    let Some(rules) = extract_rules_array(&data) else {
        return Ok(trimmed.to_string());
    };
    resolve_rule_id_from_list(rules, trimmed)
}

/// List all rules with compact summary.
///
/// Returns id, name, enabled, and trigger description per rule.
/// Full details available via `neomind rule get <id>`.
pub async fn list_rules(client: &ApiClient) -> Result<CliResponse> {
    let data = client.get("/rules").await?;

    let Some(rules) = extract_rules_array(&data) else {
        return Ok(CliResponse::success(data, "Rules listed"));
    };

    let total = rules.len();
    let summary: Vec<serde_json::Value> = rules
        .iter()
        .map(|r| {
            let trigger_type = r
                .get("trigger")
                .and_then(|t| t.get("trigger_type"))
                .and_then(|v| v.as_str())
                .unwrap_or("unknown");
            let mut obj = serde_json::Map::new();
            obj.insert("id".into(), json!(rule_item_id(r).unwrap_or("?")));
            obj.insert(
                "name".into(),
                json!(
                    r.get("name")
                        .and_then(|v| v.as_str())
                        .unwrap_or("(unnamed)")
                ),
            );
            insert_non_null(&mut obj, "enabled", r.get("enabled"));
            obj.insert("trigger_type".into(), json!(trigger_type));
            insert_non_null(&mut obj, "trigger_count", r.get("trigger_count"));
            insert_non_null(&mut obj, "last_triggered", r.get("last_triggered"));
            insert_non_null(&mut obj, "last_error", r.get("last_error"));
            serde_json::Value::Object(obj)
        })
        .collect();

    Ok(CliResponse::success(
        json!({ "total": total, "rules": summary }),
        format!("{} rule(s) listed", total),
    ))
}

/// Get rule by ID or unique name
pub async fn get_rule(client: &ApiClient, id: &str) -> Result<CliResponse> {
    let resolved = resolve_rule_id(client, id).await?;
    let enc = encode_path_segment(&resolved);
    let data = client.get(&format!("/rules/{}", enc)).await?;
    Ok(CliResponse::success(data, "Rule retrieved"))
}

/// Flat flags from `rule create`'s fast path (single-metric threshold rule).
pub struct RuleFastPathArgs<'a> {
    pub name: &'a str,
    pub description: Option<&'a str>,
    pub enabled: Option<bool>,
    pub trigger_device: Option<&'a str>,
    pub metric: Option<&'a str>,
    pub source: Option<&'a str>,
    pub operator: &'a str,
    pub threshold: f64,
    pub notify: Option<&'a str>,
    pub severity: Option<&'a str>,
    pub cooldown: Option<u64>,
    pub for_duration: Option<u64>,
}

/// Canonical comparison operators accepted by the rule engine, plus the
/// common aliases models reach for. Anything else is an error that lists the
/// valid spellings (the eval showed alias invention, not typo correction,
/// is the failure mode worth catching).
const OPERATORS: &[(&str, &str)] = &[
    ("greater_than", "greater_than"),
    ("greater", "greater_than"),
    ("more", "greater_than"),
    (">", "greater_than"),
    ("gt", "greater_than"),
    ("above", "greater_than"),
    ("over", "greater_than"),
    ("high", "greater_than"),
    ("exceeds", "greater_than"),
    ("more_than", "greater_than"),
    ("less_than", "less_than"),
    ("less", "less_than"),
    ("smaller", "less_than"),
    ("<", "less_than"),
    ("lt", "less_than"),
    ("below", "less_than"),
    ("under", "less_than"),
    ("low", "less_than"),
    ("greater_equal", "greater_equal"),
    (">=", "greater_equal"),
    ("gte", "greater_equal"),
    ("ge", "greater_equal"),
    ("at_least", "greater_equal"),
    ("less_equal", "less_equal"),
    ("<=", "less_equal"),
    ("lte", "less_equal"),
    ("le", "less_equal"),
    ("at_most", "less_equal"),
    ("equal", "equal"),
    ("==", "equal"),
    ("=", "equal"),
    ("eq", "equal"),
    ("equals", "equal"),
    ("not_equal", "not_equal"),
    ("!=", "not_equal"),
    ("ne", "not_equal"),
    ("neq", "not_equal"),
    ("not_equals", "not_equal"),
];

const SEVERITIES: &[&str] = &["info", "warning", "critical", "emergency"];

/// Default cooldown for notify rules created via the fast path. The skill
/// guide mandates an explicit cooldown to prevent alert storms; baking the
/// default here means models can't forget it.
const DEFAULT_COOLDOWN_MS: u64 = 300_000;

fn normalize_trigger_device_id(device: &str, metric: &str) -> String {
    let trimmed = device.trim();
    let without_prefix = trimmed.strip_prefix("device:").unwrap_or(trimmed);
    let suffix = format!(":{}", metric.trim());
    let candidate = if let Some(stripped) = without_prefix.strip_suffix(suffix.as_str())
        && !stripped.is_empty()
    {
        stripped
    } else {
        without_prefix
    };
    if let Some((lhs, rhs)) = candidate.split_once(':')
        && !lhs.is_empty()
        && !rhs.is_empty()
        && !rhs.contains(':')
    {
        return rhs.to_string();
    }
    candidate.to_string()
}

fn normalize_rule_source_str(s: &str) -> Option<String> {
    let parts: Vec<&str> = s.trim().split(':').collect();
    match parts.as_slice() {
        [a, b, c]
            if !a.is_empty()
                && !b.is_empty()
                && !c.is_empty()
                && !matches!(*a, "device" | "extension" | "transform" | "ai" | "system")
                && (a.contains('_') || a.contains('-')) =>
        {
            Some(format!("device:{b}:{c}"))
        }
        ["device", a, b, c]
            if !a.is_empty()
                && !b.is_empty()
                && !c.is_empty()
                && (a.contains('_') || a.contains('-')) =>
        {
            Some(format!("device:{b}:{c}"))
        }
        _ => None,
    }
}

/// Recursively normalize malformed `<device_type>:<device_id>:<metric>` and
/// `device:<device_type>:<device_id>:<metric>` data source strings in rule bodies.
pub fn normalize_rule_body_sources(val: &mut serde_json::Value) {
    let Some(obj) = val.as_object_mut() else {
        return;
    };
    if let Some(serde_json::Value::String(src)) = obj.get_mut("source")
        && let Some(rewritten) = normalize_rule_source_str(src)
    {
        *src = rewritten;
    }
    if let Some(cond) = obj.get_mut("condition") {
        normalize_rule_body_sources(cond);
    }
    if let Some(serde_json::Value::Array(conds)) = obj.get_mut("conditions") {
        for cond in conds {
            normalize_rule_body_sources(cond);
        }
    }
    if let Some(serde_json::Value::Array(sources)) = obj.get_mut("sources") {
        for item in sources {
            match item {
                serde_json::Value::String(s) => {
                    if let Some(rewritten) = normalize_rule_source_str(s) {
                        *s = rewritten;
                    }
                }
                serde_json::Value::Object(_) => {
                    normalize_rule_body_sources(item);
                }
                _ => {}
            }
        }
    }
}

fn is_valid_rule_source(source: &str) -> bool {
    let parts: Vec<&str> = source.split(':').collect();
    parts.len() >= 3
        && matches!(
            parts[0],
            "device" | "extension" | "transform" | "system" | "ai"
        )
        && !parts[1].is_empty()
        && !parts[2..].join(":").is_empty()
}

/// Build the rule JSON body from `rule create` flat flags.
///
/// Pure — no I/O, directly unit-testable. Produces the canonical
/// single-comparison, single-notify-action shape; complex rules go through
/// `--body` instead.
pub fn build_rule_body(args: &RuleFastPathArgs<'_>) -> Result<serde_json::Value> {
    let normalized_op = args.operator.trim().to_ascii_lowercase();
    let operator = OPERATORS
        .iter()
        .find(|(alias, _)| *alias == normalized_op.as_str())
        .map(|(_, canonical)| canonical.to_string())
        .ok_or_else(|| {
            anyhow::anyhow!(
                "invalid --operator '{}': valid values are greater_than | less_than | greater_equal | less_equal | equal | not_equal",
                args.operator
            )
        })?;

    let severity = match args.severity {
        Some(s) => {
            if SEVERITIES.contains(&s) {
                s.to_string()
            } else {
                anyhow::bail!(
                    "invalid --severity '{}': valid values are {}",
                    s,
                    SEVERITIES.join(" | ")
                );
            }
        }
        None => "warning".to_string(),
    };

    let source = match (args.trigger_device, args.metric, args.source) {
        (Some(device), Some(metric), None) => {
            let clean_device = normalize_trigger_device_id(device, metric);
            format!("device:{}:{}", clean_device, metric.trim())
        }
        (Some(device), Some(metric), Some(source)) => {
            let clean_device = normalize_trigger_device_id(device, metric);
            let derived = format!("device:{}:{}", clean_device, metric.trim());
            if source == derived {
                derived
            } else {
                anyhow::bail!(
                    "conflicting source flags: --trigger-device '{}' + --metric '{}' builds '{}', which conflicts with --source '{}'; pass one or make them match",
                    device,
                    metric,
                    derived,
                    source
                );
            }
        }
        (None, None, Some(source)) => {
            if !is_valid_rule_source(source) {
                anyhow::bail!(
                    "invalid --source '{}': must be device:<id>:<metric>, extension:<id>:<metric>, transform:<id>:<field>, system:<scope>:<metric>, or ai:<agent_id>:<metric>",
                    source
                );
            }
            source.to_string()
        }
        _ => anyhow::bail!("provide either --trigger-device + --metric, or --source"),
    };

    let notify_msg = args
        .notify
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| format!("{}: {{value}}", args.name));

    let mut body = json!({
        "name": args.name,
        "condition": {
            "condition_type": "comparison",
            "source": source,
            "operator": operator,
            "threshold": args.threshold,
        },
        "cooldown": args.cooldown.unwrap_or(DEFAULT_COOLDOWN_MS),
        "actions": [{
            "type": "notify",
            "message": notify_msg,
            "severity": severity,
        }],
    });
    if let Some(desc) = args.description.map(str::trim).filter(|s| !s.is_empty()) {
        body.as_object_mut()
            .expect("rule body is an object")
            .insert("description".into(), json!(desc));
    }
    if let Some(enabled) = args.enabled {
        body.as_object_mut()
            .expect("rule body is an object")
            .insert("enabled".into(), json!(enabled));
    }
    if let Some(fd) = args.for_duration {
        body.as_object_mut()
            .expect("rule body is an object")
            .insert("for_duration".into(), json!(fd));
    }
    Ok(body)
}

/// Fast-path PATCH arguments for `rule update` (all optional; any
/// condition flag triggers a full condition rebuild).
pub struct RuleFastPatchArgs<'a> {
    pub name: Option<&'a str>,
    pub description: Option<&'a str>,
    pub enabled: Option<bool>,
    pub trigger_device: Option<&'a str>,
    pub metric: Option<&'a str>,
    pub source: Option<&'a str>,
    pub operator: Option<&'a str>,
    pub threshold: Option<f64>,
    pub notify: Option<&'a str>,
    pub severity: Option<&'a str>,
    pub cooldown: Option<u64>,
    pub for_duration: Option<u64>,
}

/// Compose the FULL-definition update body from an existing rule plus
/// fast-path patch flags. Pure — no I/O.
///
/// Retarget semantics (2026-11-17 eval loss sr-multi-wrong-device: models
/// naturally reach for create-style flags on update and clap rejected
/// them): when any condition flag is present the condition is REBUILT from
/// the complete flag set — (trigger_device + metric) or source, operator,
/// threshold — while the existing actions/cooldown/tags are preserved
/// (notify/severity/cooldown patch their own fields when given).
pub fn compose_rule_update_body(
    existing: &serde_json::Value,
    patch: &RuleFastPatchArgs<'_>,
) -> Result<serde_json::Value> {
    // Project onto the full-definition whitelist: a GET'd rule DTO carries
    // runtime fields (trigger_count, state, …) the update endpoint rejects
    // as unknown — compose from the recognized fields only.
    const UPDATE_BODY_FIELDS: &[&str] = &[
        "name",
        "description",
        "enabled",
        "source",
        "condition",
        "trigger",
        "actions",
        "tags",
        "cooldown",
        "for_duration",
    ];
    let mut body = serde_json::Map::new();
    for f in UPDATE_BODY_FIELDS {
        if let Some(v) = existing.get(f) {
            // GET /api/rules/:id serializes `condition: None` (Schedule/Manual rules)
            // as `{"condition_type": "none"}`, which PUT /api/rules/:id rejects.
            if *f == "condition"
                && v.get("condition_type").and_then(|ct| ct.as_str()) == Some("none")
            {
                continue;
            }
            body.insert((*f).to_string(), v.clone());
        }
    }
    let mut body = serde_json::Value::Object(body);
    // (patches below go through the object map so the write surface stays
    // visible to the cli-api drift scanner the same way create's literals are)
    if let Some(name) = patch.name {
        body.as_object_mut()
            .expect("projected body is an object")
            .insert("name".into(), json!(name));
    }
    if let Some(desc) = patch.description {
        body.as_object_mut()
            .expect("projected body is an object")
            .insert("description".into(), json!(desc));
    }
    if let Some(enabled) = patch.enabled {
        body.as_object_mut()
            .expect("projected body is an object")
            .insert("enabled".into(), json!(enabled));
    }
    if let Some(cooldown) = patch.cooldown {
        body.as_object_mut()
            .expect("projected body is an object")
            .insert("cooldown".into(), json!(cooldown));
    }
    if let Some(for_duration) = patch.for_duration {
        body.as_object_mut()
            .expect("projected body is an object")
            .insert("for_duration".into(), json!(for_duration));
    }

    let retargeting = patch.trigger_device.is_some()
        || patch.metric.is_some()
        || patch.source.is_some()
        || patch.operator.is_some()
        || patch.threshold.is_some();
    if retargeting {
        let existing_cond = existing
            .get("condition")
            .and_then(|v| v.as_object())
            .filter(|c| c.get("condition_type").and_then(|v| v.as_str()) == Some("comparison"));
        let existing_source = existing_cond
            .and_then(|c| c.get("source"))
            .and_then(|v| v.as_str())
            .map(str::to_string);
        let existing_op = existing_cond
            .and_then(|c| c.get("operator"))
            .and_then(|v| v.as_str())
            .map(str::to_string);
        let existing_threshold = existing_cond
            .and_then(|c| c.get("threshold"))
            .and_then(|v| v.as_f64());

        let source = match (patch.trigger_device, patch.metric, patch.source) {
            (Some(device), Some(metric), None) => {
                let clean_device = normalize_trigger_device_id(device, metric);
                format!("device:{}:{}", clean_device, metric.trim())
            }
            (Some(device), Some(metric), Some(source)) => {
                let clean_device = normalize_trigger_device_id(device, metric);
                let derived = format!("device:{}:{}", clean_device, metric.trim());
                if source == derived {
                    derived
                } else {
                    anyhow::bail!(
                        "conflicting source flags: --trigger-device '{}' + --metric '{}' builds '{}', which conflicts with --source '{}'; pass one or make them match",
                        device,
                        metric,
                        derived,
                        source
                    );
                }
            }
            (None, None, Some(source)) => {
                if !is_valid_rule_source(source) {
                    anyhow::bail!(
                        "invalid --source '{}': must be device:<id>:<metric>, extension:<id>:<metric>, transform:<id>:<field>, system:<scope>:<metric>, or ai:<agent_id>:<metric>",
                        source
                    );
                }
                source.to_string()
            }
            (None, Some(metric), None) => {
                let prefix = existing_source
                    .as_deref()
                    .and_then(|src| {
                        let parts: Vec<&str> = src.splitn(3, ':').collect();
                        (parts.len() == 3 && !parts[0].is_empty() && !parts[1].is_empty())
                            .then(|| format!("{}:{}", parts[0], parts[1]))
                    })
                    .ok_or_else(|| {
                        anyhow::anyhow!(
                            "re-targeting needs --trigger-device + --metric (or --source) when existing condition is not a single source — or use --body with the full definition"
                        )
                    })?;
                format!("{}:{}", prefix, metric.trim())
            }
            (Some(device), None, None) => {
                let existing_metric = existing_source
                    .as_deref()
                    .and_then(|src| {
                        let parts: Vec<&str> = src.splitn(3, ':').collect();
                        (parts.len() == 3 && !parts[2].is_empty()).then(|| parts[2].to_string())
                    })
                    .ok_or_else(|| {
                        anyhow::anyhow!(
                            "re-targeting with --trigger-device alone needs an existing single metric (or pass --metric explicitly)"
                        )
                    })?;
                let clean_device = normalize_trigger_device_id(device, &existing_metric);
                format!("device:{}:{}", clean_device, existing_metric)
            }
            (None, None, None) => existing_source.ok_or_else(|| {
                anyhow::anyhow!(
                    "re-targeting needs the complete condition: pass --trigger-device + --metric (or --source), --operator and --threshold together — or use --body with the full definition"
                )
            })?,
            _ => anyhow::bail!(
                "re-targeting needs the complete condition: pass --trigger-device + --metric (or --source), --operator and --threshold together — or use --body with the full definition"
            ),
        };
        let operator = match patch.operator {
            Some(op) => {
                let norm = op.trim().to_ascii_lowercase();
                OPERATORS
                    .iter()
                    .find(|(alias, _)| *alias == norm.as_str())
                    .map(|(_, canonical)| canonical.to_string())
                    .ok_or_else(|| {
                        anyhow::anyhow!(
                            "invalid --operator '{}': valid values are greater_than | less_than | greater_equal | less_equal | equal | not_equal",
                            op
                        )
                    })?
            }
            None => existing_op.ok_or_else(|| {
                anyhow::anyhow!(
                    "re-targeting needs --operator (and --threshold) together with the trigger flags — or use --body with the full definition"
                )
            })?,
        };
        let threshold = match patch.threshold {
            Some(t) => t,
            None => existing_threshold.ok_or_else(|| {
                anyhow::anyhow!(
                    "re-targeting needs --threshold (and --operator) together with the trigger flags — or use --body with the full definition"
                )
            })?,
        };
        body.as_object_mut()
            .expect("projected body is an object")
            .insert(
                "condition".into(),
                json!({
                    "condition_type": "comparison",
                    "source": source,
                    "operator": operator,
                    "threshold": threshold,
                }),
            );
    }

    let requested_severity = match patch.severity {
        Some(s) if SEVERITIES.contains(&s) => Some(s.to_string()),
        Some(s) => anyhow::bail!(
            "invalid --severity '{}': valid values are {}",
            s,
            SEVERITIES.join(" | ")
        ),
        None => None,
    };

    if patch.notify.is_some() || requested_severity.is_some() {
        let actions = body
            .as_object_mut()
            .and_then(|o| o.get_mut("actions"))
            .and_then(|a| a.as_array_mut());
        let notify_count = actions
            .as_ref()
            .map(|arr| {
                arr.iter()
                    .filter(|a| a.get("type") == Some(&json!("notify")))
                    .count()
            })
            .unwrap_or(0);
        match (notify_count, patch.notify) {
            (0, Some(notify)) => {
                // No notify yet: APPEND one, preserving every existing action
                // in order — replacing the array here used to silently delete
                // execute/trigger_agent actions (review P1).
                let severity = requested_severity.unwrap_or_else(|| "warning".to_string());
                let new_action = json!({
                    "type": "notify",
                    "message": notify,
                    "severity": severity,
                });
                match actions {
                    Some(arr) => arr.push(new_action),
                    None => {
                        body.as_object_mut()
                            .expect("projected body is an object")
                            .insert("actions".into(), json!([new_action]));
                    }
                }
            }
            (0, None) => anyhow::bail!(
                "this rule has no notify action yet — pass --notify <TEMPLATE> together with --severity"
            ),
            (1, maybe_notify) => {
                // Exactly one notify: patch message and/or severity while
                // preserving untouched fields.
                let arr = actions.expect("notify_count came from this array");
                for action in arr.iter_mut() {
                    if action.get("type") == Some(&json!("notify")) {
                        let obj = action.as_object_mut().expect("notify action is an object");
                        if let Some(notify) = maybe_notify {
                            obj.insert("message".into(), json!(notify));
                        }
                        if let Some(sev) = &requested_severity {
                            obj.insert("severity".into(), json!(sev));
                        }
                        break;
                    }
                }
            }
            (_, _) => anyhow::bail!(
                "this rule has {} notify actions — the fast path cannot tell which one to change. \
                 Use --body with the full actions array",
                notify_count
            ),
        }
    }

    Ok(body)
}

/// `rule update <ID>` via fast-path flags: fetch the existing rule, compose
/// the full definition, PUT it. (The API only applies condition changes on
/// full-definition bodies.)
pub async fn update_rule_fast(
    client: &ApiClient,
    id: &str,
    patch: &RuleFastPatchArgs<'_>,
) -> Result<CliResponse> {
    let resolved = resolve_rule_id(client, id).await?;
    let enc = encode_path_segment(&resolved);
    let resp = client.get(&format!("/rules/{}", enc)).await?;
    // GET returns unwrapped `{rule, history}` (or legacy `{success, data: {rule, history}}`)
    // — compose against the RULE object itself so wrapper fields never leak into PUT.
    let data = if resp.get("rule").is_some() || resp.get("condition").is_some() {
        &resp
    } else {
        resp.get("data").unwrap_or(&resp)
    };
    let existing = data.get("rule").unwrap_or(data);
    let body = compose_rule_update_body(existing, patch)?;
    let data = client.put(&format!("/rules/{}", enc), &body).await?;
    Ok(CliResponse::success(data, "Rule updated"))
}

/// Merge optional `--name` into a `--body` JSON object for `rule create`.
///
/// Models frequently emit `neomind rule create --name "X" --body '{...}'`.
/// If the JSON lacks `name`, insert it; if it already matches, accept; if it
/// conflicts, return a clear error (do not silently overwrite).
pub fn merge_rule_create_name_into_body(body: &str, name: Option<&str>) -> Result<String> {
    let Some(name) = name else {
        return Ok(body.to_string());
    };
    let mut value = crate::json_arg::parse_json_arg(body)
        .map_err(|e| anyhow::anyhow!("Invalid JSON in --body: {e}"))?;
    let obj = value
        .as_object_mut()
        .ok_or_else(|| anyhow::anyhow!("--body must be a JSON object when used with --name"))?;
    match obj.get("name").and_then(|v| v.as_str()) {
        None => {
            obj.insert("name".into(), json!(name));
        }
        Some(existing) if existing == name => {}
        Some(existing) => {
            anyhow::bail!(
                "--name '{name}' conflicts with body name '{existing}'; omit one or make them match"
            );
        }
    }
    Ok(value.to_string())
}

fn collect_condition_device_ids(cond: &serde_json::Value, out: &mut Vec<String>) {
    let Some(obj) = cond.as_object() else {
        return;
    };
    if let Some(src) = obj.get("source").and_then(|v| v.as_str()) {
        let parts: Vec<&str> = src.split(':').collect();
        if parts.len() >= 3 && parts[0] == "device" && !parts[1].is_empty() {
            let dev = parts[1].to_string();
            if !out.contains(&dev) {
                out.push(dev);
            }
        }
    }
    if let Some(arr) = obj.get("conditions").and_then(|v| v.as_array()) {
        for child in arr {
            collect_condition_device_ids(child, out);
        }
    }
}

fn extract_source_prefix(raw: &str) -> Option<String> {
    let parts: Vec<&str> = raw.trim().split(':').collect();
    if parts.len() >= 2
        && matches!(
            parts[0],
            "device" | "extension" | "transform" | "ai" | "system"
        )
        && !parts[1].is_empty()
    {
        Some(format!("{}:{}", parts[0], parts[1]))
    } else {
        None
    }
}

fn infer_unique_prefix_from_items(items: &[serde_json::Value]) -> Option<String> {
    let mut unique: Option<String> = None;
    for item in items {
        let Some(src) = item.get("source").and_then(|v| v.as_str()) else {
            continue;
        };
        let Some(prefix) = extract_source_prefix(src) else {
            continue;
        };
        match &unique {
            None => unique = Some(prefix),
            Some(existing) if existing == &prefix => {}
            Some(_) => return None,
        }
    }
    unique
}

fn normalize_condition_node(cond: &mut serde_json::Value, default_prefix: Option<&str>) {
    let Some(obj) = cond.as_object_mut() else {
        return;
    };
    if let Some(ct) = obj
        .get("condition_type")
        .and_then(|v| v.as_str())
        .map(|s| s.trim().to_ascii_lowercase())
        && let Some(op_from_ct) = match ct.as_str() {
            "logical_and" | "and" => Some("and"),
            "logical_or" | "or" => Some("or"),
            "logical_not" | "not" => Some("not"),
            _ => None,
        }
    {
        obj.insert("condition_type".into(), json!("logical"));
        if obj
            .get("operator")
            .and_then(|v| v.as_str())
            .is_none_or(|s| s.trim().is_empty())
        {
            obj.insert("operator".into(), json!(op_from_ct));
        }
    }
    if !obj.contains_key("conditions")
        && let Some(sources) = obj.remove("sources")
        && sources.is_array()
    {
        obj.insert("conditions".into(), sources);
    }
    if obj.get("conditions").is_some_and(|v| v.is_array()) {
        obj.insert("condition_type".into(), json!("logical"));
        let raw_op = obj
            .get("operator")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .trim()
            .to_ascii_lowercase();
        let logical_op: Option<&str> = match raw_op.as_str() {
            "" | "and" | "all" | "&&" => Some("and"),
            "or" | "any" | "combined" | "||" => Some("or"),
            "not" | "!" => Some("not"),
            _ => None,
        };
        if let Some(op) = logical_op {
            obj.insert("operator".into(), json!(op));
        }
        let own_prefix = obj
            .remove("source")
            .and_then(|v| v.as_str().and_then(extract_source_prefix));
        let effective_prefix = own_prefix
            .or_else(|| default_prefix.map(str::to_string))
            .or_else(|| {
                obj.get("conditions")
                    .and_then(|v| v.as_array())
                    .and_then(|arr| infer_unique_prefix_from_items(arr))
            });
        if let Some(arr) = obj.get_mut("conditions").and_then(|v| v.as_array_mut()) {
            for child in arr {
                normalize_condition_node(child, effective_prefix.as_deref());
            }
        }
        return;
    }
    let lacks_source = obj
        .get("source")
        .and_then(|v| v.as_str())
        .is_none_or(|s| s.trim().is_empty());
    if lacks_source
        && let Some(metric) = obj
            .get("metric")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
    {
        let child_dev = obj
            .remove("trigger_device")
            .or_else(|| obj.remove("device_id"))
            .or_else(|| obj.remove("device"))
            .and_then(|v| v.as_str().map(|s| s.trim().to_string()))
            .filter(|s| !s.is_empty());
        if let Some(dev) = child_dev {
            let clean = normalize_trigger_device_id(&dev, &metric);
            obj.insert("source".into(), json!(format!("device:{clean}:{metric}")));
            obj.remove("metric");
        } else if let Some(prefix) = default_prefix {
            obj.insert("source".into(), json!(format!("{prefix}:{metric}")));
            obj.remove("metric");
        }
    }
    if obj.contains_key("source") || obj.contains_key("operator") || obj.contains_key("threshold") {
        if !obj.contains_key("condition_type") {
            if obj.contains_key("min") && obj.contains_key("max") && !obj.contains_key("operator") {
                obj.insert("condition_type".into(), json!("range"));
            } else {
                obj.insert("condition_type".into(), json!("comparison"));
            }
        }
        if let Some(op_str) = obj
            .get("operator")
            .and_then(|v| v.as_str())
            .map(|s| s.trim().to_ascii_lowercase())
            && let Some((_, canonical)) = OPERATORS.iter().find(|(alias, _)| *alias == op_str)
        {
            obj.insert("operator".into(), json!(*canonical));
        }
    }
}

/// Normalize common edge-LLM composite condition & execute action shapes in `--body` JSON.
pub fn normalize_rule_body_json(mut val: serde_json::Value) -> serde_json::Value {
    if let Some(obj) = val.as_object()
        && obj.len() == 1
        && let Some(inner) = obj
            .get("body")
            .or_else(|| obj.get("rule"))
            .or_else(|| obj.get("params"))
        && inner.is_object()
    {
        val = inner.clone();
    }
    let Some(obj) = val.as_object_mut() else {
        return val;
    };
    let top_target = obj
        .remove("target")
        .and_then(|v| v.as_str().map(|s| s.trim().to_string()))
        .filter(|s| !s.is_empty());

    // Capture an optional default `type:id` prefix from top-level source/device hints
    // so composite child conditions specifying only `metric` can inherit it.
    let mut default_prefix = obj
        .get("source")
        .and_then(|v| v.as_str())
        .and_then(extract_source_prefix)
        .or_else(|| {
            obj.get("trigger_device")
                .or_else(|| obj.get("device_id"))
                .or_else(|| obj.get("device"))
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(|s| {
                    let clean = s.strip_prefix("device:").unwrap_or(s);
                    format!("device:{clean}")
                })
        })
        .or_else(|| {
            obj.get("sources")
                .and_then(|v| v.as_array())
                .and_then(|arr| infer_unique_prefix_from_items(arr))
        });

    // Lift object-shaped top-level `condition_type` into `condition` (r2-w2-05).
    if !obj.contains_key("condition")
        && obj.get("condition_type").is_some_and(|v| v.is_object())
        && let Some(cond_obj) = obj.remove("condition_type")
    {
        obj.insert("condition".into(), cond_obj);
    }

    // Lift flat top-level `sources` / `conditions` arrays into `condition`.
    if !obj.contains_key("condition") {
        let stray_sources = if obj.get("conditions").is_some_and(|v| v.is_array()) {
            obj.remove("sources")
        } else {
            None
        };
        if default_prefix.is_none()
            && let Some(arr) = stray_sources.as_ref().and_then(|v| v.as_array())
        {
            default_prefix = infer_unique_prefix_from_items(arr);
        }
        let lifted_arr = obj
            .remove("conditions")
            .filter(|v| v.is_array())
            .or_else(|| obj.remove("sources").filter(|v| v.is_array()));
        if let Some(conds) = lifted_arr {
            let raw_op = obj
                .remove("operator")
                .or_else(|| obj.remove("condition_type"))
                .and_then(|v| v.as_str().map(|s| s.trim().to_ascii_lowercase()))
                .unwrap_or_else(|| "and".to_string());
            let logical_op = match raw_op.as_str() {
                "or" | "logical_or" | "any" | "||" => "or",
                "not" | "logical_not" | "!" => "not",
                _ => "and",
            };
            obj.remove("trigger_type");
            obj.remove("source");
            obj.remove("trigger_device");
            obj.remove("device_id");
            obj.remove("device");
            obj.insert(
                "condition".into(),
                json!({
                    "condition_type": "logical",
                    "operator": logical_op,
                    "conditions": conds,
                }),
            );
        }
    }

    // Lift flat top-level fast-path fields into `condition`.
    if !obj.contains_key("condition")
        && obj.contains_key("operator")
        && obj.contains_key("threshold")
        && (obj.contains_key("source")
            || (obj.contains_key("trigger_device") && obj.contains_key("metric")))
    {
        let src = if let Some(s) = obj
            .remove("source")
            .and_then(|v| v.as_str().map(|s| s.trim().to_string()))
            .filter(|s| !s.is_empty())
        {
            s
        } else {
            let dev = obj
                .remove("trigger_device")
                .and_then(|v| v.as_str().map(|s| s.trim().to_string()))
                .unwrap_or_default();
            let metric = obj
                .remove("metric")
                .and_then(|v| v.as_str().map(|s| s.trim().to_string()))
                .unwrap_or_default();
            let clean = normalize_trigger_device_id(&dev, &metric);
            format!("device:{clean}:{metric}")
        };
        let op = obj.remove("operator").unwrap_or_else(|| json!(""));
        let threshold = obj.remove("threshold").unwrap_or(serde_json::Value::Null);
        obj.remove("condition_type");
        obj.insert(
            "condition".into(),
            json!({
                "condition_type": "comparison",
                "source": src,
                "operator": op,
                "threshold": threshold,
            }),
        );
    }

    // Merge stray top-level `source` / `condition_type` / `sources` / `trigger_type`
    // when `condition` is already an object.
    if let Some(cond_obj) = obj.get("condition").and_then(|v| v.as_object()) {
        let is_logical_cond = cond_obj.contains_key("conditions")
            || cond_obj.contains_key("sources")
            || cond_obj
                .get("condition_type")
                .and_then(|v| v.as_str())
                .is_some_and(|s| {
                    matches!(
                        s.trim().to_ascii_lowercase().as_str(),
                        "logical"
                            | "logical_and"
                            | "logical_or"
                            | "logical_not"
                            | "and"
                            | "or"
                            | "not"
                    )
                });
        let needs_top_src = !is_logical_cond && !cond_obj.contains_key("source");
        obj.remove("sources");
        obj.remove("trigger_type");
        if is_logical_cond {
            obj.remove("source");
            obj.remove("trigger_device");
            obj.remove("device_id");
            obj.remove("device");
        } else if needs_top_src
            && let Some(top_src) = obj
                .get("source")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
        {
            obj.remove("source");
            if let Some(cond_mut) = obj.get_mut("condition").and_then(|v| v.as_object_mut()) {
                cond_mut.insert("source".into(), json!(top_src));
            }
        }
        // Always strip stray top-level `condition_type` to avoid unknown-field 400s.
        if let Some(top_ct) = obj.remove("condition_type")
            && let Some(ct_str) = top_ct.as_str().map(|s| s.trim().to_ascii_lowercase())
            && let Some(cond_mut) = obj.get_mut("condition").and_then(|v| v.as_object_mut())
            && !cond_mut.contains_key("condition_type")
        {
            let has_children =
                cond_mut.contains_key("conditions") || cond_mut.contains_key("sources");
            let has_range = cond_mut.contains_key("min") && cond_mut.contains_key("max");
            let is_consistent = match ct_str.as_str() {
                "range" => has_range,
                "logical" | "logical_and" | "logical_or" | "logical_not" | "and" | "or" | "not" => {
                    has_children
                }
                "comparison" => !has_children && !has_range,
                _ => false,
            };
            if is_consistent {
                cond_mut.insert("condition_type".into(), top_ct);
            }
        }
    }

    // Singular `action` object or top-level `notify` -> `actions` array when absent/empty.
    let actions_empty = match obj.get("actions") {
        None => true,
        Some(v) if v.is_null() => true,
        Some(v) => v.as_array().is_some_and(|a| a.is_empty()),
    };
    if actions_empty {
        if let Some(mut act) = obj.remove("action").filter(|v| v.is_object()) {
            if let Some(act_obj) = act.as_object_mut()
                && !act_obj.contains_key("type")
                && let Some(msg) = act_obj
                    .remove("notify")
                    .and_then(|v| v.as_str().map(str::to_string))
            {
                let sev = act_obj
                    .remove("severity")
                    .and_then(|v| v.as_str().map(str::to_string))
                    .unwrap_or_else(|| "warning".to_string());
                act_obj.insert("type".into(), json!("notify"));
                act_obj.insert("message".into(), json!(msg));
                act_obj.insert("severity".into(), json!(sev));
            }
            obj.insert("actions".into(), json!([act]));
        } else if let Some(notify_val) = obj.remove("notify") {
            match notify_val {
                serde_json::Value::String(s) if !s.trim().is_empty() => {
                    obj.insert(
                        "actions".into(),
                        json!([{ "type": "notify", "message": s, "severity": "warning" }]),
                    );
                }
                serde_json::Value::Object(mut m) => {
                    if let Some(msg) = m
                        .remove("message")
                        .and_then(|v| v.as_str().map(str::to_string))
                        .filter(|s| !s.trim().is_empty())
                    {
                        let sev = m
                            .remove("severity")
                            .and_then(|v| v.as_str().map(str::to_string))
                            .unwrap_or_else(|| "warning".to_string());
                        obj.insert(
                            "actions".into(),
                            json!([{ "type": "notify", "message": msg, "severity": sev }]),
                        );
                    }
                }
                _ => {}
            }
        }
    }

    let mut condition_devices = Vec::new();
    if let Some(cond) = obj.get_mut("condition") {
        normalize_condition_node(cond, default_prefix.as_deref());
        collect_condition_device_ids(cond, &mut condition_devices);
    }
    let fallback_device = top_target.or_else(|| {
        if condition_devices.len() == 1 {
            Some(condition_devices.remove(0))
        } else {
            None
        }
    });

    if let Some(actions) = obj.get_mut("actions").and_then(|v| v.as_array_mut()) {
        for act in actions {
            let Some(act_obj) = act.as_object_mut() else {
                continue;
            };
            if act_obj.get("type").and_then(|v| v.as_str()) == Some("execute") {
                if !act_obj.contains_key("target_type") {
                    act_obj.insert("target_type".into(), json!("device"));
                }
                let is_device_target =
                    act_obj.get("target_type").and_then(|v| v.as_str()) == Some("device");
                let dev_alias = act_obj
                    .remove("device_id")
                    .or_else(|| act_obj.remove("device"))
                    .and_then(|v| v.as_str().map(|s| s.trim().to_string()))
                    .filter(|s| !s.is_empty());
                if act_obj
                    .get("target")
                    .and_then(|v| v.as_str())
                    .is_none_or(|s| s.trim().is_empty())
                {
                    let candidate = dev_alias.or_else(|| {
                        if is_device_target {
                            fallback_device.clone()
                        } else {
                            None
                        }
                    });
                    if let Some(t) = candidate {
                        act_obj.insert("target".into(), json!(t));
                    }
                }
                if is_device_target
                    && let Some(clean_target) = act_obj
                        .get("target")
                        .and_then(|v| v.as_str())
                        .and_then(|s| s.strip_prefix("device:"))
                        .map(str::to_string)
                {
                    act_obj.insert("target".into(), json!(clean_target));
                }
                act_obj.remove("message");
                act_obj.remove("severity");
            }
        }
    }
    normalize_rule_body_sources(&mut val);
    val
}

/// Create a new rule via JSON body.
///
/// Accepts a raw JSON string that is forwarded to the API.
pub async fn create_rule(client: &ApiClient, json_body: &str) -> Result<CliResponse> {
    let body: serde_json::Value = match crate::json_arg::parse_json_arg(json_body) {
        Ok(v) => normalize_rule_body_json(v),
        Err(e) => {
            // Surface a copy-pasteable rule example so the caller (LLM agent
            // or user) can self-correct instead of retrying blind. Matches the
            // data_push/message error_with_suggestion gold standard.
            return Ok(CliResponse::error_with_suggestion(
                format!("Invalid JSON: {}", e),
                "INVALID_JSON",
                "Pass a JSON object via shell params, e.g. \
{\"command\":\"neomind rule create\",\"params\":{\"name\":\"HighTemp\",\
\"condition\":{\"condition_type\":\"comparison\",\"source\":\"device:sensor-001:temperature\",\
\"operator\":\"greater_than\",\"threshold\":30},\
\"actions\":[{\"type\":\"notify\",\"message\":\"Too hot!\"}]}}",
            ));
        }
    };

    let data = client.post("/rules", &body).await?;

    Ok(CliResponse::success(data, "Rule created"))
}

/// Update rule via JSON body.
pub async fn update_rule(client: &ApiClient, id: &str, json_body: &str) -> Result<CliResponse> {
    let body: serde_json::Value = match crate::json_arg::parse_json_arg(json_body) {
        Ok(v) => normalize_rule_body_json(v),
        Err(e) => {
            // Surface a copy-pasteable rule example so the caller (LLM agent
            // or user) can self-correct instead of retrying blind. Matches the
            // data_push/message error_with_suggestion gold standard.
            return Ok(CliResponse::error_with_suggestion(
                format!("Invalid JSON: {}", e),
                "INVALID_JSON",
                "Pass a JSON object via shell params, e.g. \
{\"command\":\"neomind rule update <ID>\",\"params\":{\"name\":\"HighTemp\",\
\"condition\":{\"condition_type\":\"comparison\",\"source\":\"device:sensor-001:temperature\",\
\"operator\":\"greater_than\",\"threshold\":30},\
\"actions\":[{\"type\":\"notify\",\"message\":\"Too hot!\"}]}}",
            ));
        }
    };

    let resolved = resolve_rule_id(client, id).await?;
    let enc = encode_path_segment(&resolved);
    let data = client.put(&format!("/rules/{}", enc), &body).await?;
    Ok(CliResponse::success(data, "Rule updated"))
}

/// Delete rule
pub async fn delete_rule(client: &ApiClient, id: &str) -> Result<CliResponse> {
    let resolved = resolve_rule_id(client, id).await?;
    let enc = encode_path_segment(&resolved);
    client.delete(&format!("/rules/{}", enc)).await?;
    Ok(CliResponse::success(
        json!({ "id": resolved }),
        "Rule deleted",
    ))
}

/// Enable rule
pub async fn enable_rule(client: &ApiClient, id: &str) -> Result<CliResponse> {
    let resolved = resolve_rule_id(client, id).await?;
    let enc = encode_path_segment(&resolved);
    let body = json!({ "enabled": true });
    client
        .post(&format!("/rules/{}/enable", enc), &body)
        .await?;
    Ok(CliResponse::success(
        json!({ "id": resolved, "enabled": true }),
        "Rule enabled",
    ))
}

/// Disable rule
pub async fn disable_rule(client: &ApiClient, id: &str) -> Result<CliResponse> {
    let resolved = resolve_rule_id(client, id).await?;
    let enc = encode_path_segment(&resolved);
    let body = json!({ "enabled": false });
    client
        .post(&format!("/rules/{}/enable", enc), &body)
        .await?;
    Ok(CliResponse::success(
        json!({ "id": resolved, "enabled": false }),
        "Rule disabled",
    ))
}

/// Test rule
pub async fn test_rule(
    client: &ApiClient,
    id: &str,
    input: serde_json::Value,
) -> Result<CliResponse> {
    let resolved = resolve_rule_id(client, id).await?;
    let enc = encode_path_segment(&resolved);
    let data = client.post(&format!("/rules/{}/test", enc), &input).await?;
    Ok(CliResponse::success(data, "Rule tested"))
}

/// Get rule execution history
pub async fn get_rule_history(client: &ApiClient, id: &str) -> Result<CliResponse> {
    let resolved = resolve_rule_id(client, id).await?;
    let enc = encode_path_segment(&resolved);
    let data = client.get(&format!("/rules/{}/history", enc)).await?;
    Ok(CliResponse::success(data, "Rule history retrieved"))
}

pub async fn explain_rule(client: &ApiClient, id: &str) -> Result<CliResponse> {
    let resolved = resolve_rule_id(client, id).await?;
    let enc = encode_path_segment(&resolved);
    let data = client.get(&format!("/rules/{}/explain", enc)).await?;
    Ok(CliResponse::success(data, "Rule explanation retrieved"))
}

#[cfg(test)]
mod tests {

    // ---- compose_rule_update_body (fast-path update, eval loss fix) ----

    fn existing_rule() -> serde_json::Value {
        serde_json::json!({
            "id": "r-1", "name": "old", "enabled": true,
            "condition": {"condition_type": "comparison",
                          "source": "device:sensor-002:values.battery",
                          "operator": "less_than", "threshold": 25},
            "actions": [{"type": "notify", "message": "old msg", "severity": "warning"}],
            "cooldown": 60000, "tags": ["keep"]
        })
    }

    fn patch<'a>(
        name: Option<&'a str>,
        device: Option<&'a str>,
        metric: Option<&'a str>,
        op: Option<&'a str>,
        threshold: Option<f64>,
        notify: Option<&'a str>,
    ) -> RuleFastPatchArgs<'a> {
        RuleFastPatchArgs {
            name,
            description: None,
            enabled: None,
            trigger_device: device,
            metric,
            source: None,
            operator: op,
            threshold,
            notify,
            severity: None,
            cooldown: None,
            for_duration: None,
        }
    }

    /// The eval failure shape: retarget sensor-002 -> sensor-001 rebuilds the
    /// condition and preserves actions/cooldown/tags.
    #[test]
    fn retarget_rebuilds_condition_and_preserves_the_rest() {
        let p = patch(
            None,
            Some("sensor-001"),
            Some("values.battery"),
            Some("less_than"),
            Some(25.0),
            None,
        );
        let body = compose_rule_update_body(&existing_rule(), &p).unwrap();
        assert_eq!(
            body["condition"]["source"],
            "device:sensor-001:values.battery"
        );
        assert_eq!(body["condition"]["threshold"], 25.0);
        assert_eq!(
            body["actions"][0]["message"], "old msg",
            "actions preserved"
        );
        assert_eq!(body["cooldown"], 60000, "cooldown preserved");
        assert_eq!(body["tags"][0], "keep");
    }

    #[test]
    fn threshold_only_patch_preserves_existing_source_and_operator() {
        let p = patch(None, None, None, None, Some(15.0), None);
        let body = compose_rule_update_body(&existing_rule(), &p).unwrap();
        assert_eq!(
            body["condition"]["source"],
            "device:sensor-002:values.battery"
        );
        assert_eq!(body["condition"]["operator"], "less_than");
        assert_eq!(body["condition"]["threshold"], 15.0);
        // Without an existing comparison condition, threshold-only still fails clearly.
        let mut no_cond = existing_rule();
        no_cond.as_object_mut().unwrap().remove("condition");
        let err = compose_rule_update_body(&no_cond, &p)
            .unwrap_err()
            .to_string();
        assert!(err.contains("complete condition"), "{err}");
        assert!(
            err.contains("--body"),
            "must teach the full-body alternative: {err}"
        );
    }

    #[test]
    fn operator_trims_whitespace_and_case() {
        let args = RuleFastPathArgs {
            name: "co2",
            description: None,
            enabled: None,
            trigger_device: Some("room-1"),
            metric: Some("co2_ppm"),
            source: None,
            operator: " > ",
            threshold: 1000.0,
            notify: None,
            severity: None,
            cooldown: None,
            for_duration: None,
        };
        let body = build_rule_body(&args).unwrap();
        assert_eq!(body["condition"]["operator"], "greater_than");
    }

    #[test]
    fn notify_patch_edits_first_notify_action_and_keeps_condition() {
        let p = patch(None, None, None, None, None, Some("new msg"));
        let body = compose_rule_update_body(&existing_rule(), &p).unwrap();
        assert_eq!(body["actions"][0]["message"], "new msg");
        assert_eq!(
            body["condition"]["source"], "device:sensor-002:values.battery",
            "untouched condition stays"
        );
    }

    /// Review P1: adding --notify to a rule whose actions are
    /// execute + trigger_agent must APPEND the notify and keep both original
    /// actions in order — the first implementation replaced the whole array.
    #[test]
    fn notify_add_appends_and_preserves_other_actions() {
        let mut existing = existing_rule();
        existing["actions"] = json!([
            {"type": "execute", "command": "neomind device control d1 open"},
            {"type": "trigger_agent", "agent_id": "agent-1"}
        ]);
        let p = patch(None, None, None, None, None, Some("告警"));
        let body = compose_rule_update_body(&existing, &p).unwrap();
        let actions = body["actions"].as_array().unwrap();
        assert_eq!(
            actions.len(),
            3,
            "both original actions must survive: {actions:?}"
        );
        assert_eq!(actions[0]["type"], "execute");
        assert_eq!(actions[1]["type"], "trigger_agent");
        assert_eq!(actions[2]["type"], "notify");
        assert_eq!(actions[2]["message"], "告警");
        assert_eq!(
            actions[2]["severity"], "warning",
            "new notify defaults to warning"
        );
    }

    /// Review P2: a message-only update must keep an existing CRITICAL
    /// severity (the fixture deliberately uses critical, not warning).
    #[test]
    fn message_only_update_preserves_critical_severity() {
        let mut existing = existing_rule();
        existing["actions"] = json!([
            {"type": "notify", "message": "old", "severity": "critical"}
        ]);
        let p = patch(None, None, None, None, None, Some("new msg"));
        let body = compose_rule_update_body(&existing, &p).unwrap();
        assert_eq!(body["actions"][0]["message"], "new msg");
        assert_eq!(
            body["actions"][0]["severity"], "critical",
            "must not downgrade"
        );
    }

    #[test]
    fn explicit_severity_still_applies_over_existing() {
        let mut existing = existing_rule();
        existing["actions"] = json!([
            {"type": "notify", "message": "old", "severity": "critical"}
        ]);
        let p = RuleFastPatchArgs {
            name: None,
            description: None,
            enabled: None,
            trigger_device: None,
            metric: None,
            source: None,
            operator: None,
            threshold: None,
            notify: Some("new msg"),
            severity: Some("info"),
            cooldown: None,
            for_duration: None,
        };
        let body = compose_rule_update_body(&existing, &p).unwrap();
        assert_eq!(body["actions"][0]["severity"], "info");
    }

    /// Multiple notify actions: the fast path cannot know which one to
    /// change — refuse and point at --body instead of guessing the first.
    #[test]
    fn multi_notify_rules_are_rejected_not_first_patched() {
        let mut existing = existing_rule();
        existing["actions"] = json!([
            {"type": "notify", "message": "a", "severity": "info"},
            {"type": "notify", "message": "b", "severity": "critical"}
        ]);
        let p = patch(None, None, None, None, None, Some("c"));
        let err = compose_rule_update_body(&existing, &p)
            .unwrap_err()
            .to_string();
        assert!(err.contains("2 notify actions"), "{err}");
        assert!(err.contains("--body"), "{err}");
    }

    #[test]
    fn name_and_cooldown_patch_without_condition_touch() {
        let p = RuleFastPatchArgs {
            name: Some("renamed"),
            description: Some("updated description"),
            enabled: Some(true),
            trigger_device: None,
            metric: None,
            source: None,
            operator: None,
            threshold: None,
            notify: None,
            severity: None,
            cooldown: Some(120000),
            for_duration: Some(180000),
        };
        let body = compose_rule_update_body(&existing_rule(), &p).unwrap();
        assert_eq!(body["name"], "renamed");
        assert_eq!(body["description"], "updated description");
        assert_eq!(body["enabled"], true);
        assert_eq!(body["cooldown"], 120000);
        assert_eq!(body["for_duration"], 180000);
        assert_eq!(body["condition"]["threshold"], 25.0);
    }

    use super::*;

    fn fast_args() -> RuleFastPathArgs<'static> {
        RuleFastPathArgs {
            name: "High CO2",
            description: None,
            enabled: None,
            trigger_device: Some("meeting-room-a"),
            metric: Some("co2_ppm"),
            source: None,
            operator: "greater_than",
            threshold: 1000.0,
            notify: Some("CO2 high: {value}"),
            severity: None,
            cooldown: None,
            for_duration: None,
        }
    }

    #[test]
    fn default_notify_generated_when_omitted() {
        let mut args = fast_args();
        args.notify = None;
        let body = build_rule_body(&args).unwrap();
        assert_eq!(body["actions"][0]["message"], "High CO2: {value}");
    }

    #[test]
    fn redundant_matching_trigger_device_and_source_succeeds() {
        let mut args = fast_args();
        args.source = Some("device:meeting-room-a:co2_ppm");
        let body = build_rule_body(&args).unwrap();
        assert_eq!(body["condition"]["source"], "device:meeting-room-a:co2_ppm");

        args.source = Some("device:other-room:co2_ppm");
        assert!(build_rule_body(&args).is_err());
    }

    #[test]
    fn builds_canonical_comparison_rule() {
        let body = build_rule_body(&fast_args()).unwrap();
        assert_eq!(body["name"], "High CO2");
        assert_eq!(body["condition"]["source"], "device:meeting-room-a:co2_ppm");
        assert_eq!(body["condition"]["operator"], "greater_than");
        assert_eq!(body["condition"]["threshold"], 1000.0);
        assert_eq!(body["cooldown"], 300_000);
        assert_eq!(body["actions"][0]["severity"], "warning");
    }

    #[test]
    fn accepts_source_form_for_extension_metrics() {
        let mut args = fast_args();
        args.trigger_device = None;
        args.metric = None;
        args.source = Some("extension:yolo-v2:roi_count");
        let body = build_rule_body(&args).unwrap();
        assert_eq!(body["condition"]["source"], "extension:yolo-v2:roi_count");
    }

    #[test]
    fn maps_operator_aliases_to_canonical() {
        let mut args = fast_args();
        args.operator = ">=";
        assert_eq!(
            build_rule_body(&args).unwrap()["condition"]["operator"],
            "greater_equal"
        );
    }

    #[test]
    fn rejects_unknown_operator_with_valid_list() {
        let mut args = fast_args();
        args.operator = "approx";
        let err = build_rule_body(&args).unwrap_err().to_string();
        assert!(err.contains("greater_than | less_than"), "{}", err);
    }

    #[test]
    fn rejects_bad_severity_and_source() {
        let mut args = fast_args();
        args.severity = Some("urgent");
        assert!(build_rule_body(&args).is_err());

        let mut args = fast_args();
        args.trigger_device = None;
        args.metric = None;
        args.source = Some("sensor-1:temp");
        assert!(build_rule_body(&args).is_err());
    }

    #[test]
    fn explicit_cooldown_wins() {
        let mut args = fast_args();
        args.cooldown = Some(60_000);
        assert_eq!(build_rule_body(&args).unwrap()["cooldown"], 60_000);
    }

    #[test]
    fn merge_name_into_body_inserts_when_missing() {
        let body = r#"{"condition":{"condition_type":"comparison","source":"device:s1:temp","operator":"greater_than","threshold":30},"actions":[{"type":"notify","message":"hot"}]}"#;
        let merged = merge_rule_create_name_into_body(body, Some("High Temp")).unwrap();
        let v: serde_json::Value = serde_json::from_str(&merged).unwrap();
        assert_eq!(v["name"], "High Temp");
    }

    #[test]
    fn merge_name_into_body_allows_matching_name() {
        let body = r#"{"name":"High Temp","actions":[]}"#;
        let merged = merge_rule_create_name_into_body(body, Some("High Temp")).unwrap();
        let v: serde_json::Value = serde_json::from_str(&merged).unwrap();
        assert_eq!(v["name"], "High Temp");
    }

    #[test]
    fn merge_name_into_body_rejects_conflict() {
        let body = r#"{"name":"A","actions":[]}"#;
        let err = merge_rule_create_name_into_body(body, Some("B"))
            .unwrap_err()
            .to_string();
        assert!(err.contains("conflicts"), "{err}");
    }

    #[test]
    fn trigger_device_strips_redundant_datasource_prefix_and_metric_suffix() {
        let mut args = fast_args();
        args.trigger_device = Some("device:meeting-room-a-env:co2_ppm");
        args.metric = Some("co2_ppm");
        let built = build_rule_body(&args).unwrap();
        assert_eq!(
            built["condition"]["source"],
            "device:meeting-room-a-env:co2_ppm"
        );

        args.trigger_device = Some("device:meeting-room-a-env");
        let built2 = build_rule_body(&args).unwrap();
        assert_eq!(
            built2["condition"]["source"],
            "device:meeting-room-a-env:co2_ppm"
        );
    }

    #[test]
    fn normalize_rule_body_json_lifts_composite_sources_and_execute_target() {
        let raw = json!({
            "name": "Line Motor Critical",
            "target": "line-motor-1",
            "condition": {
                "condition_type": "comparison",
                "sources": [
                    {"source": "device:line-motor-1:vibration_mm_s", "operator": "gt", "threshold": 15},
                    {"source": "device:line-motor-1:temp_c", "operator": "greater_than", "threshold": 80}
                ],
                "operator": "combined"
            },
            "actions": [
                {
                    "type": "execute",
                    "command": "set_speed",
                    "params": {"speed_pct": 50},
                    "message": "speed down",
                    "severity": "critical"
                }
            ]
        });
        let norm = normalize_rule_body_json(raw);
        assert!(norm.get("target").is_none());
        assert_eq!(norm["condition"]["condition_type"], "logical");
        assert_eq!(norm["condition"]["operator"], "or");
        assert_eq!(
            norm["condition"]["conditions"][0]["condition_type"],
            "comparison"
        );
        assert_eq!(
            norm["condition"]["conditions"][0]["operator"],
            "greater_than"
        );
        assert_eq!(norm["actions"][0]["target_type"], "device");
        assert_eq!(norm["actions"][0]["target"], "line-motor-1");
        assert!(norm["actions"][0].get("message").is_none());
    }

    #[test]
    fn operator_aliases_cover_natural_language_spellings() {
        for (input_op, expected) in [
            ("below", "less_than"),
            ("less", "less_than"),
            ("smaller", "less_than"),
            ("low", "less_than"),
            ("under", "less_than"),
            ("above", "greater_than"),
            ("greater", "greater_than"),
            ("more", "greater_than"),
            ("high", "greater_than"),
            ("over", "greater_than"),
            ("exceeds", "greater_than"),
            ("more_than", "greater_than"),
            ("ge", "greater_equal"),
            ("at_least", "greater_equal"),
            ("le", "less_equal"),
            ("at_most", "less_equal"),
            ("equals", "equal"),
            ("=", "equal"),
            ("neq", "not_equal"),
            ("not_equals", "not_equal"),
        ] {
            let mut args = fast_args();
            args.operator = input_op;
            let built = build_rule_body(&args).expect(input_op);
            assert_eq!(built["condition"]["operator"], expected, "for {input_op}");

            let p = patch(None, None, None, Some(input_op), Some(42.0), None);
            let updated = compose_rule_update_body(&existing_rule(), &p).expect(input_op);
            assert_eq!(
                updated["condition"]["operator"], expected,
                "update {input_op}"
            );
        }
    }

    #[test]
    fn resolve_rule_id_from_list_handles_id_name_ci_and_ambiguity() {
        let rules = vec![
            json!({"id": "uuid-1", "name": "rule-battery-low"}),
            json!({"id": "uuid-2", "name": "Temp High"}),
            json!({"id": "uuid-3", "name": "DupName"}),
            json!({"id": "uuid-4", "name": "DupName"}),
        ];
        assert_eq!(
            resolve_rule_id_from_list(&rules, "uuid-1").unwrap(),
            "uuid-1"
        );
        assert_eq!(
            resolve_rule_id_from_list(&rules, "rule-battery-low").unwrap(),
            "uuid-1"
        );
        assert_eq!(
            resolve_rule_id_from_list(&rules, "temp high").unwrap(),
            "uuid-2"
        );
        assert_eq!(
            resolve_rule_id_from_list(&rules, "unknown-id").unwrap(),
            "unknown-id"
        );
        let err = resolve_rule_id_from_list(&rules, "DupName")
            .unwrap_err()
            .to_string();
        assert!(err.contains("Multiple rules match name"), "{err}");
    }

    #[test]
    fn build_and_update_rule_accept_system_ai_and_connectivity_sources() {
        for source in [
            "system:host:cpu_usage",
            "ai:agent-1:risk_score",
            "extension:weather:__online",
        ] {
            let args = RuleFastPathArgs {
                name: "Test Source",
                description: None,
                enabled: None,
                trigger_device: None,
                metric: None,
                source: Some(source),
                operator: "equal",
                threshold: 1.0,
                notify: None,
                severity: None,
                cooldown: Some(60_000),
                for_duration: None,
            };
            let body = build_rule_body(&args).expect(source);
            assert_eq!(body["condition"]["source"], source);
        }

        let mut for_dur_args = fast_args();
        for_dur_args.for_duration = Some(180_000);
        for_dur_args.description = Some("Sustained CO2 breach");
        for_dur_args.enabled = Some(false);
        let for_dur_body = build_rule_body(&for_dur_args).unwrap();
        assert_eq!(for_dur_body["for_duration"], 180_000);
        assert_eq!(for_dur_body["description"], "Sustained CO2 breach");
        assert_eq!(for_dur_body["enabled"], false);

        let transport_args = RuleFastPathArgs {
            name: "Transport Down",
            description: None,
            enabled: None,
            trigger_device: Some("cam01"),
            metric: Some("__transport_connected"),
            source: None,
            operator: "equal",
            threshold: 0.0,
            notify: None,
            severity: None,
            cooldown: Some(60_000),
            for_duration: None,
        };
        let transport_body = build_rule_body(&transport_args).unwrap();
        assert_eq!(
            transport_body["condition"]["source"],
            "device:cam01:__transport_connected"
        );

        let mut sys_patch = patch(None, None, None, Some("greater_than"), Some(512.0), None);
        sys_patch.source = Some("system:neomind:process_memory_mb");
        let updated_sys = compose_rule_update_body(&existing_rule(), &sys_patch).unwrap();
        assert_eq!(
            updated_sys["condition"]["source"],
            "system:neomind:process_memory_mb"
        );

        let mut ai_patch = patch(None, None, None, Some("greater_equal"), Some(0.8), None);
        ai_patch.source = Some("ai:agent-1:risk_score");
        let updated_ai = compose_rule_update_body(&existing_rule(), &ai_patch).unwrap();
        assert_eq!(updated_ai["condition"]["source"], "ai:agent-1:risk_score");
    }

    #[test]
    fn normalize_rule_body_unwraps_wrapper_and_logical_and() {
        let raw = json!({
            "body": {
                "name": "compound-check",
                "condition": {
                    "condition_type": "logical_and",
                    "conditions": [
                        {"condition_type": "comparison", "source": "device:d1:co2_ppm", "operator": ">", "threshold": 900},
                        {"condition_type": "comparison", "source": "device:d1:occ", "operator": "gt", "threshold": 10}
                    ]
                }
            }
        });
        let norm = normalize_rule_body_json(raw);
        assert_eq!(norm["name"], "compound-check");
        assert_eq!(norm["condition"]["condition_type"], "logical");
        assert_eq!(norm["condition"]["operator"], "and");
        assert_eq!(
            norm["condition"]["conditions"][1]["operator"],
            "greater_than"
        );
    }

    #[test]
    fn update_rule_metric_or_device_only_inherits_existing_counterpart() {
        let metric_only = patch(
            None,
            None,
            Some("humidity_pct"),
            Some(">"),
            Some(80.0),
            None,
        );
        let res_metric = compose_rule_update_body(&existing_rule(), &metric_only).unwrap();
        assert_eq!(
            res_metric["condition"]["source"],
            "device:sensor-002:humidity_pct"
        );

        let device_only = patch(None, Some("sensor-001"), None, Some("<"), Some(15.0), None);
        let res_dev = compose_rule_update_body(&existing_rule(), &device_only).unwrap();
        assert_eq!(
            res_dev["condition"]["source"],
            "device:sensor-001:values.battery"
        );
    }

    #[test]
    fn update_rule_severity_only_patches_existing_notify_without_notify_text() {
        let mut sev_only = patch(None, None, None, None, None, None);
        sev_only.severity = Some("critical");
        let updated = compose_rule_update_body(&existing_rule(), &sev_only).unwrap();
        assert_eq!(updated["actions"][0]["severity"], "critical");
        assert_eq!(updated["actions"][0]["message"], "old msg");
    }

    #[test]
    fn normalize_trigger_device_and_rule_body_sources_strip_device_type_prefix() {
        assert_eq!(
            normalize_trigger_device_id("room_environment_sensor:server-room-env", "co2_ppm"),
            "server-room-env"
        );
        assert_eq!(
            normalize_trigger_device_id(
                "device:room_environment_sensor:server-room-env:co2_ppm",
                "co2_ppm"
            ),
            "server-room-env"
        );

        let mut body = json!({
            "name": "co2-check",
            "condition": {
                "condition_type": "logical",
                "operator": "and",
                "conditions": [
                    {
                        "condition_type": "comparison",
                        "source": "room_environment_sensor:server-room-env:co2_ppm",
                        "operator": "greater_than",
                        "threshold": 1000
                    },
                    {
                        "condition_type": "comparison",
                        "source": "device:room_environment_sensor:server-room-env:co2_ppm",
                        "operator": "greater_than",
                        "threshold": 1000
                    },
                    {
                        "condition_type": "comparison",
                        "source": "device:s1:temp",
                        "operator": "greater_than",
                        "threshold": 30
                    },
                    {
                        "condition_type": "comparison",
                        "source": "extension:ext1:m",
                        "operator": "equal",
                        "threshold": 1
                    },
                    {
                        "condition_type": "comparison",
                        "source": "bogus:a:b",
                        "operator": "equal",
                        "threshold": 1
                    }
                ]
            }
        });
        normalize_rule_body_sources(&mut body);
        let conds = body["condition"]["conditions"].as_array().unwrap();
        assert_eq!(conds[0]["source"], "device:server-room-env:co2_ppm");
        assert_eq!(conds[1]["source"], "device:server-room-env:co2_ppm");
        assert_eq!(conds[2]["source"], "device:s1:temp");
        assert_eq!(conds[3]["source"], "extension:ext1:m");
        assert_eq!(conds[4]["source"], "bogus:a:b");
    }

    #[test]
    fn normalize_rule_body_handles_params_wrapper_flat_sources_action_and_fastpath_json() {
        // 1. 1-key `params` wrapper
        let wrapped = json!({
            "params": {
                "name": "loud-alarm",
                "condition": {
                    "condition_type": "comparison",
                    "source": "device:front-door-camera:sound_level",
                    "operator": "greater_than",
                    "threshold": 60
                },
                "actions": [{"type": "notify", "message": "too loud", "severity": "warning"}]
            }
        });
        let w = normalize_rule_body_json(wrapped);
        assert_eq!(w["name"], "loud-alarm");
        assert!(w.get("params").is_none());

        // 2. Flat top-level `condition_type: "AND"` + `sources`
        let flat_sources = json!({
            "name": "crit",
            "condition_type": "AND",
            "sources": [
                {"source": "device:m1:vib", "operator": "greater_than", "threshold": 15},
                {"source": "device:m1:temp_c", "operator": "greater_than", "threshold": 80}
            ]
        });
        let fs = normalize_rule_body_json(flat_sources);
        assert!(fs.get("condition_type").is_none());
        assert!(fs.get("sources").is_none());
        assert_eq!(fs["condition"]["condition_type"], "logical");
        assert_eq!(fs["condition"]["operator"], "and");
        assert_eq!(fs["condition"]["conditions"].as_array().unwrap().len(), 2);

        // 3. Stray top-level `source` + inconsistent `condition_type: "range"` + singular `action`
        let stray = json!({
            "name": "freezer",
            "source": "device:freezer-c02:temp_cal",
            "condition_type": "range",
            "condition": {"operator": "greater_than", "threshold": -15.0},
            "action": {"notify": "Too warm"}
        });
        let st = normalize_rule_body_json(stray);
        assert!(st.get("source").is_none());
        assert!(st.get("condition_type").is_none());
        assert!(st.get("action").is_none());
        assert_eq!(st["condition"]["condition_type"], "comparison");
        assert_eq!(st["condition"]["source"], "device:freezer-c02:temp_cal");
        assert_eq!(st["actions"][0]["type"], "notify");
        assert_eq!(st["actions"][0]["message"], "Too warm");
        assert_eq!(st["actions"][0]["severity"], "warning");

        // 4. Flat fast-path fields + `notify` object
        let flat_fp = json!({
            "name": "emerg",
            "enabled": true,
            "trigger_device": "freezer-c-01",
            "metric": "temp_cal",
            "operator": "greater_than",
            "threshold": -15,
            "notify": {"message": "Alert"}
        });
        let fp = normalize_rule_body_json(flat_fp);
        for removed in [
            "trigger_device",
            "metric",
            "operator",
            "threshold",
            "notify",
        ] {
            assert!(fp.get(removed).is_none(), "expected {removed} removed");
        }
        assert_eq!(fp["condition"]["condition_type"], "comparison");
        assert_eq!(fp["condition"]["source"], "device:freezer-c-01:temp_cal");
        assert_eq!(fp["condition"]["threshold"], -15);
        assert_eq!(fp["actions"][0]["type"], "notify");
        assert_eq!(fp["actions"][0]["message"], "Alert");
        assert_eq!(fp["actions"][0]["severity"], "warning");
    }

    #[test]
    fn normalize_rule_body_json_fixes_r2_composite_condition_shapes() {
        // 1. Nested children missing condition_type + logical mislabeled comparison
        let mislabeled = json!({
            "name": "temp_humidity_alert",
            "condition": {
                "condition_type": "comparison",
                "source": "device:coldroom-01:temp_cal",
                "operator": "and",
                "conditions": [
                    {"operator": "greater_than", "threshold": 4.0},
                    {"operator": "greater_than", "threshold": 70}
                ]
            }
        });
        let m = normalize_rule_body_json(mislabeled);
        assert_eq!(m["condition"]["condition_type"], "logical");
        assert_eq!(m["condition"]["operator"], "and");
        assert_eq!(
            m["condition"]["conditions"][0]["condition_type"],
            "comparison"
        );
        assert_eq!(
            m["condition"]["conditions"][1]["condition_type"],
            "comparison"
        );

        // 2. Object-shaped top-level `condition_type` lifted into `condition`
        let obj_ct = json!({
            "name": "temp_humidity_alert",
            "source": "device:coldroom-01:temp_cal",
            "condition_type": {
                "operator": "and",
                "conditions": [
                    {"operator": "greater_than", "threshold": 4.0},
                    {"operator": "greater_than", "threshold": 70}
                ]
            }
        });
        let o = normalize_rule_body_json(obj_ct);
        assert!(o.get("condition_type").is_none());
        assert_eq!(o["condition"]["condition_type"], "logical");
        assert_eq!(
            o["condition"]["conditions"][0]["condition_type"],
            "comparison"
        );
        assert_eq!(
            o["condition"]["conditions"][1]["condition_type"],
            "comparison"
        );
    }

    #[test]
    fn normalize_rule_body_json_inherits_child_source_and_strips_stray_fields_r3() {
        // r3-w1-04: top-level `source` + child `metric` without `source`
        let r3_w1_04 = json!({
            "name": "coldroom-composite",
            "source": "device:coldroom-02:temp_cal",
            "condition_type": "and",
            "conditions": [
                {"metric": "temp_cal", "operator": "greater_than", "threshold": 4.5},
                {"metric": "humidity_pct", "operator": "greater_than", "threshold": 70}
            ],
            "actions": [{"type": "notify", "message": "alert", "severity": "warning"}]
        });
        let n1 = normalize_rule_body_json(r3_w1_04);
        assert!(n1.get("source").is_none());
        assert!(n1.get("condition_type").is_none());
        assert!(n1.get("conditions").is_none());
        assert_eq!(n1["condition"]["condition_type"], "logical");
        assert_eq!(n1["condition"]["operator"], "and");
        let c1 = n1["condition"]["conditions"].as_array().unwrap();
        assert_eq!(c1[0]["source"], "device:coldroom-02:temp_cal");
        assert_eq!(c1[1]["source"], "device:coldroom-02:humidity_pct");
        assert!(c1[0].get("metric").is_none());
        assert!(c1[1].get("metric").is_none());

        // r3-w0-04: stray `trigger_type` + `sources` alongside `conditions`
        let r3_w0_04 = json!({
            "name": "stray-combo",
            "trigger_type": "metric",
            "sources": [
                {"source": "device:room-01:temp"},
                {"source": "device:room-01:humidity"}
            ],
            "conditions": [
                {"metric": "temp", "operator": "greater_than", "threshold": 28},
                {"metric": "humidity", "operator": "greater_than", "threshold": 75}
            ],
            "actions": [{"type": "notify", "message": "alert"}]
        });
        let n2 = normalize_rule_body_json(r3_w0_04);
        assert!(n2.get("trigger_type").is_none());
        assert!(n2.get("sources").is_none());
        assert!(n2.get("conditions").is_none());
        assert_eq!(n2["condition"]["condition_type"], "logical");
        let c2 = n2["condition"]["conditions"].as_array().unwrap();
        assert_eq!(c2[0]["source"], "device:room-01:temp");
        assert_eq!(c2[1]["source"], "device:room-01:humidity");
    }
}

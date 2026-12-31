//! Structured overload / alert verdict helpers (no naive substring traps).

use crate::model::{EvidenceDetail, EvidenceQuality, EvidenceReport};

const ALERT_BOOL_KEYS: &[&str] = &[
    "overload",
    "alert",
    "is_alert",
    "alert_flag",
    "anomaly",
    "is_anomaly",
    "triggered",
    "alarm",
    "has_alert",
    "has_anomaly",
];

/// Extract a numeric reading from a raw scalar or serialized `DataPoint`
/// (`{"timestamp":..., "value":{"Float":156.5}}` / `{"Integer":156}`).
fn extract_numeric_reading(value: &serde_json::Value) -> Option<f64> {
    if let Some(n) = value.as_f64() {
        return Some(n);
    }
    let obj = value.as_object()?;
    if let Some(n) = obj.get("Float").and_then(|v| v.as_f64()) {
        return Some(n);
    }
    if let Some(n) = obj.get("Integer").and_then(|v| v.as_i64()) {
        return Some(n as f64);
    }
    if let Some(inner) = obj.get("value") {
        return extract_numeric_reading(inner);
    }
    None
}

/// Extract an explicit upper threshold number from a prompt (e.g. `阈值 120`, `超过 120`,
/// `> 120`, `above 120`, `threshold 120`) for deterministic `local-brief` evaluation.
fn extract_upper_threshold_from_prompt(prompt: &str) -> Option<f64> {
    let lower = prompt.to_ascii_lowercase();
    let cues = [
        "阈值",
        "超过",
        "大于",
        "高于",
        "threshold",
        "exceeds",
        "exceed",
        "above",
        "over ",
        ">=",
        ">",
    ];
    for cue in cues {
        let haystack = if cue.is_ascii() {
            lower.as_str()
        } else {
            prompt
        };
        let mut start = 0;
        while let Some(pos) = haystack[start..].find(cue) {
            let abs_pos = start + pos;
            if matches!(cue, "阈值" | "threshold") {
                let prefix_start = haystack[..abs_pos]
                    .char_indices()
                    .rev()
                    .nth(15)
                    .map(|(i, _)| i)
                    .unwrap_or(0);
                let before = &haystack[prefix_start..abs_pos];
                const LOWER_CUES: &[&str] = &[
                    "低于",
                    "小于",
                    "不高于",
                    "少于",
                    "不足",
                    "below",
                    "under",
                    "less than",
                    "lower than",
                    "<=",
                    "<",
                ];
                if LOWER_CUES.iter().any(|lc| before.contains(lc)) {
                    start = abs_pos + cue.len();
                    continue;
                }
            }
            let after = &haystack[abs_pos + cue.len()..];
            // Skip whitespace / colons / '=' / '为' / '：' before the number.
            let trimmed = after.trim_start_matches(|c: char| {
                c.is_whitespace() || matches!(c, ':' | '：' | '=' | '为' | '是' | '于')
            });
            let num_len = trimmed
                .char_indices()
                .take_while(|(i, c)| {
                    c.is_ascii_digit() || *c == '.' || (*i == 0 && (*c == '-' || *c == '+'))
                })
                .last()
                .map(|(i, c)| i + c.len_utf8())
                .unwrap_or(0);
            if num_len > 0
                && let Ok(val) = trimmed[..num_len].parse::<f64>()
                && val.is_finite()
            {
                return Some(val);
            }
            start += pos + cue.len();
        }
    }
    None
}

/// True only when a boolean `overload`/`alert`/`anomaly` field is explicitly `true`,
/// an explicit structured alert status is set, or a dedicated text note asserts overload
/// without negation.
pub fn value_shows_overload(value: &serde_json::Value) -> bool {
    for key in ALERT_BOOL_KEYS {
        if let Some(b) = value.get(*key).and_then(|v| v.as_bool()) {
            return b;
        }
    }
    // Nested payloads (e.g. time-series wrapper).
    if let Some(inner) = value.get("value") {
        for key in ALERT_BOOL_KEYS {
            if let Some(b) = inner.get(*key).and_then(|v| v.as_bool()) {
                return b;
            }
        }
    }
    if let Some(explicit) = alert_from_structured_result(value) {
        return explicit;
    }
    for key in ["note", "status", "message", "text"] {
        if let Some(s) = value.get(key).and_then(|v| v.as_str())
            && text_asserts_overload(s)
        {
            return true;
        }
    }
    false
}

/// Evidence-based alert for tool-disabled / local diagnosis paths.
pub fn evidence_shows_overload(evidence: &EvidenceReport) -> bool {
    evidence.items.iter().any(|i| {
        matches!(i.quality, EvidenceQuality::Fresh)
            && i.detail.as_ref().is_some_and(|d| match d {
                EvidenceDetail::Structured { value } => value_shows_overload(value),
                EvidenceDetail::TimeSeries { value, .. } => {
                    value.as_ref().is_some_and(value_shows_overload)
                }
                EvidenceDetail::Text { text } => text_asserts_overload(text),
                _ => false,
            })
    })
}

/// Spec-aware evidence overload check for `local-brief` / `PartialMeter`:
/// honors explicit structured/text overload flags first, then evaluates fresh numeric
/// `DataPoint` values (scoped to `alert_depends_on` when declared) against an explicit
/// threshold stated in `spec.user_prompt`.
pub fn evidence_shows_overload_for_spec(
    spec: &crate::model::AgentSpec,
    evidence: &EvidenceReport,
) -> bool {
    if evidence_shows_overload(evidence) {
        return true;
    }
    let Some(threshold) = extract_upper_threshold_from_prompt(&spec.user_prompt) else {
        return false;
    };
    let deps = &spec.notify.alert_depends_on;
    evidence.items.iter().any(|item| {
        if !matches!(item.quality, EvidenceQuality::Fresh) {
            return false;
        }
        if !deps.is_empty() && !deps.iter().any(|k| k == &item.key) {
            return false;
        }
        let reading = match item.detail.as_ref() {
            Some(EvidenceDetail::Structured { value }) => extract_numeric_reading(value),
            Some(EvidenceDetail::TimeSeries { value, .. }) => {
                value.as_ref().and_then(extract_numeric_reading)
            }
            _ => None,
        };
        reading.is_some_and(|v| v > threshold)
    })
}

/// Model-text verdict: require an explicit last-line verdict, tolerating benign
/// markdown wrappers (`**...**`, `` `...` ``) and trailing punctuation while
/// strictly rejecting negations (`Verdict: criteria not met`) and bare keywords.
pub fn alert_from_model_text(text: &str) -> bool {
    let Some(last) = text.lines().rev().map(str::trim).find(|l| !l.is_empty()) else {
        return false;
    };
    let stripped = last
        .trim_matches(['*', '_', '`', '>', ' ', '\t'])
        .trim_end_matches(['.', '!', '。', '！'])
        .trim();
    // Collapse inner whitespace and compare case-insensitively.
    let collapsed: String = stripped
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_ascii_lowercase();
    collapsed == "verdict: criteria met" || collapsed == "verdict:criteria met"
}

/// Derive an explicit alert boolean from structured JSON output fields when present.
///
/// Returns `Some(true)` for explicit alert/abnormal statuses, `Some(false)` for
/// explicit normal/ok statuses, and `None` when the structured payload makes no
/// alert claim.
pub fn alert_from_structured_result(value: &serde_json::Value) -> Option<bool> {
    let obj = value.as_object()?;
    let get_ci = |target: &str| {
        obj.iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(target))
            .map(|(_, v)| v)
    };
    for key in [
        "alert",
        "is_alert",
        "alert_flag",
        "anomaly",
        "is_anomaly",
        "triggered",
        "alarm",
        "has_alert",
        "has_anomaly",
    ] {
        if let Some(v) = get_ci(key) {
            if let Some(b) = v.as_bool() {
                return Some(b);
            }
            if let Some(s) = v.as_str() {
                match s.trim().to_ascii_lowercase().as_str() {
                    "true" | "yes" | "1" => return Some(true),
                    "false" | "no" | "0" => return Some(false),
                    _ => {}
                }
            }
        }
    }
    for key in ["status", "verdict", "level", "severity"] {
        if let Some(raw) = get_ci(key).and_then(|v| v.as_str()) {
            let norm = raw.trim().to_ascii_lowercase();
            match norm.as_str() {
                "alert" | "abnormal" | "critical" | "warning" | "alarm" | "anomaly" | "error"
                | "danger" | "high" | "异常" | "告警" | "警告" | "危险" | "超标" | "过载" =>
                {
                    return Some(true);
                }
                "normal" | "ok" | "healthy" | "pass" | "safe" | "none" | "正常" | "无异常"
                | "安全" => {
                    return Some(false);
                }
                _ => {}
            }
        }
    }
    None
}

fn text_asserts_overload(text: &str) -> bool {
    let upper = text.to_ascii_uppercase();
    if !upper.contains("OVERLOAD") {
        return false;
    }
    // English / Chinese negation around the keyword.
    const NEGATIONS: &[&str] = &[
        "NO OVERLOAD",
        "NOT OVERLOAD",
        "WITHOUT OVERLOAD",
        "OVERLOAD DETECTED: FALSE",
        "OVERLOAD=FALSE",
        "OVERLOAD: FALSE",
        "OVERLOAD\":FALSE",
        "无过载",
        "没有过载",
        "未过载",
        "不过载",
    ];
    for n in NEGATIONS {
        if upper.contains(n) || text.contains(n) {
            return false;
        }
    }
    // Threshold-only discussion ("if power exceeds X there may be overload")
    // without an affirmative finding — treat as not met when hedging.
    let hedges = ["IF ", "MAY ", "MIGHT ", "COULD ", "THRESHOLD", "POSSIBLE"];
    let affirmative = [
        "IS OVERLOAD",
        "OVERLOAD DETECTED",
        "OVERLOAD: TRUE",
        "OVERLOAD=TRUE",
    ];
    if hedges.iter().any(|h| upper.contains(h)) && !affirmative.iter().any(|a| upper.contains(a)) {
        return false;
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn boolean_false_is_not_overload() {
        assert!(!value_shows_overload(
            &serde_json::json!({"overload": false})
        ));
        assert!(!value_shows_overload(
            &serde_json::json!({"overload": false, "note": "checked"})
        ));
    }

    #[test]
    fn boolean_true_is_overload() {
        assert!(value_shows_overload(&serde_json::json!({"overload": true})));
        assert!(value_shows_overload(&serde_json::json!({"alert": true})));
        assert!(value_shows_overload(
            &serde_json::json!({"status": "critical"})
        ));
        assert!(!value_shows_overload(
            &serde_json::json!({"status": "normal"})
        ));
    }

    #[test]
    fn english_negation_is_not_alert() {
        assert!(!text_asserts_overload("No overload detected"));
        assert!(!alert_from_model_text(
            "The meter looks fine.\nNo overload detected\n"
        ));
    }

    #[test]
    fn threshold_discussion_is_not_alert() {
        assert!(!text_asserts_overload(
            "If power exceeds the threshold there may be overload"
        ));
    }

    #[test]
    fn verdict_line_handles_markdown_wrappers_and_rejects_negations() {
        assert!(alert_from_model_text("Meter hot.\nVerdict: criteria met\n"));
        assert!(alert_from_model_text(
            "Meter hot.\n**Verdict: criteria met**\n"
        ));
        assert!(alert_from_model_text(
            "Meter hot.\n`Verdict: criteria met.`\n"
        ));
        assert!(alert_from_model_text(
            "Meter hot.\nVERDICT:  CRITERIA MET!\n"
        ));
        assert!(!alert_from_model_text(
            "All good.\n**Verdict: criteria not met**\n"
        ));
        assert!(!alert_from_model_text(
            "Verdict: criteria met\nActually all fine."
        ));
    }

    #[test]
    fn structured_alert_recognizes_common_boolean_aliases() {
        assert_eq!(
            alert_from_structured_result(
                &serde_json::json!({"alert_flag": true, "temp_cal": 15.0})
            ),
            Some(true)
        );
        assert_eq!(
            alert_from_structured_result(
                &serde_json::json!({"alert_flag": false, "temp_cal": 2.4})
            ),
            Some(false)
        );
        assert_eq!(
            alert_from_structured_result(&serde_json::json!({"is_anomaly": true})),
            Some(true)
        );
    }

    #[test]
    fn datapoint_numeric_overload_respects_prompt_threshold_and_alert_depends_on() {
        use crate::model::{
            AgentSpec, EvidenceItem, InputContract, InputModality, NotifyPolicy, OutputContract,
            PacingPolicy, ToolPolicy, TriggerSpec,
        };

        let spec = AgentSpec {
            id: "agt_pm".into(),
            name: "PartialMeter".into(),
            description: None,
            user_prompt: "诊断主电表过载（阈值 120kW）；仅当天气可用时切负荷。".into(),
            llm_backend_id: Some("local-brief".into()),
            preset: None,
            trigger: TriggerSpec::Manual,
            pacing: PacingPolicy::default(),
            input: InputContract::default(),
            tool_policy: ToolPolicy::Disabled,
            output: OutputContract::default(),
            notify: NotifyPolicy {
                on_alert: true,
                alert_depends_on: vec!["meter_15m".into()],
                ..Default::default()
            },
            controlled_actions: vec![],
            config_version: 1,
            created_at: 0,
            updated_at: 0,
        };

        let make_ev = |kw: f64| EvidenceReport {
            items: vec![EvidenceItem {
                key: "meter_15m".into(),
                source_id: "device:meter-main".into(),
                result_type: InputModality::Metric,
                observed_at: Some(1_700_000_000),
                valid_window: None,
                fetched_at: 1_700_000_000,
                quality: EvidenceQuality::Fresh,
                binding_proof: "device:meter-main:power_kw".into(),
                detail: Some(EvidenceDetail::Structured {
                    value: serde_json::json!({
                        "timestamp": 1_700_000_000_000_i64,
                        "value": { "Float": kw },
                        "quality": null
                    }),
                }),
            }],
            missing_keys: vec![],
            skip_reason: None,
        };

        assert!(evidence_shows_overload_for_spec(&spec, &make_ev(156.5)));
        assert!(!evidence_shows_overload_for_spec(&spec, &make_ev(14.2)));
    }

    #[test]
    fn extract_upper_threshold_skips_lower_bound_prompts() {
        assert_eq!(
            extract_upper_threshold_from_prompt("电量低于阈值 20% 告警"),
            None
        );
        assert_eq!(
            extract_upper_threshold_from_prompt("Battery below threshold 20% alert"),
            None
        );
        assert_eq!(
            extract_upper_threshold_from_prompt("温度超过阈值 80°C 告警"),
            Some(80.0)
        );
    }

    #[test]
    fn alert_from_structured_result_matches_keys_case_insensitively() {
        assert_eq!(
            alert_from_structured_result(&serde_json::json!({ "Alert": true })),
            Some(true)
        );
        assert_eq!(
            alert_from_structured_result(&serde_json::json!({ "Is_Alert": false })),
            Some(false)
        );
        assert_eq!(
            alert_from_structured_result(&serde_json::json!({ "Status": "Critical" })),
            Some(true)
        );
        assert_eq!(
            alert_from_structured_result(&serde_json::json!({ "SEVERITY": "Normal" })),
            Some(false)
        );
    }
}

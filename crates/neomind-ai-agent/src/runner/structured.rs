//! Extract structured JSON fields from model text for [`OutputContract`].

use serde_json::{Map, Value};

use crate::model::OutputField;

/// Strip hallucinated `<tool_call>...</tool_call>` and `<json>...</json>` XML tags
/// (common with local models when asked to produce structured JSON).
fn strip_wrapper_tags(text: &str) -> String {
    text.replace("<tool_call>", "")
        .replace("</tool_call>", "")
        .replace("<|tool_call|>", "")
        .replace("<|/tool_call|>", "")
        .replace("<json>", "")
        .replace("</json>", "")
        .replace("<JSON>", "")
        .replace("</JSON>", "")
        .trim()
        .to_string()
}

/// Collect all syntactically balanced top-level `{ ... }` JSON objects in `s`,
/// ignoring any stray trailing characters (such as model typos like `}}"}}`).
fn extract_all_balanced_json_objects(s: &str) -> Vec<Value> {
    let bytes = s.as_bytes();
    let mut results = Vec::new();
    let mut start = 0usize;
    while start < bytes.len() {
        let Some(rel) = s[start..].find('{') else {
            break;
        };
        let open_idx = start + rel;
        let mut depth = 0usize;
        let mut in_string = false;
        let mut escaped = false;
        let mut i = open_idx;
        let mut matched_end = None;
        while i < bytes.len() {
            let b = bytes[i];
            if in_string {
                if escaped {
                    escaped = false;
                } else if b == b'\\' {
                    escaped = true;
                } else if b == b'"' {
                    in_string = false;
                }
            } else {
                match b {
                    b'"' => in_string = true,
                    b'{' => depth += 1,
                    b'}' => {
                        depth = depth.saturating_sub(1);
                        if depth == 0 {
                            let candidate = &s[open_idx..=i];
                            if let Ok(v) = serde_json::from_str::<Value>(candidate)
                                && v.is_object()
                            {
                                results.push(unwrap_tool_call_envelope(v));
                                matched_end = Some(i + 1);
                            }
                            break;
                        }
                    }
                    _ => {}
                }
            }
            i += 1;
        }
        start = matched_end.unwrap_or(open_idx + 1);
    }
    results
}

/// Collect all JSON objects from fenced ```json blocks in `s`.
fn extract_fenced_json_objects(s: &str) -> Vec<Value> {
    let mut results = Vec::new();
    let mut rest = s;
    while let Some(start) = rest.find("```") {
        let after = &rest[start + 3..];
        let after = after
            .strip_prefix("json")
            .or_else(|| after.strip_prefix("JSON"))
            .unwrap_or(after)
            .trim_start();
        let Some(end) = after.find("```") else {
            break;
        };
        let body = after[..end].trim();
        if let Ok(v) = serde_json::from_str::<Value>(body) {
            if v.is_object() {
                results.push(unwrap_tool_call_envelope(v));
            } else if let Some(arr) = v.as_array() {
                for item in arr {
                    if item.is_object() {
                        results.push(unwrap_tool_call_envelope(item.clone()));
                    }
                }
            }
        } else {
            results.extend(extract_all_balanced_json_objects(body));
        }
        rest = &after[end + 3..];
    }
    results
}

/// If a model wrapped its output in a fake tool-call envelope such as
/// `{"name": "reactor", "arguments": {"status": "normal", ...}}`, unwrap `arguments`.
fn unwrap_tool_call_envelope(v: Value) -> Value {
    let Some(obj) = v.as_object() else {
        return v;
    };
    if obj.contains_key("name")
        && obj.len() <= 3
        && let Some(args) = obj.get("arguments").or_else(|| obj.get("parameters"))
    {
        if args.is_object() {
            return args.clone();
        }
        if let Some(s) = args.as_str()
            && let Ok(parsed) = serde_json::from_str::<Value>(s)
            && parsed.is_object()
        {
            return parsed;
        }
    }
    v
}

/// Pull the best JSON object from model text for the declared `fields`.
///
/// Prefers the candidate object that matches the most declared output field names
/// (breaking ties by choosing the **last** object, matching the system prompt's
/// "Put the JSON object last" instruction).
pub fn extract_json_for_fields(text: &str, fields: &[OutputField]) -> Option<Value> {
    let stripped = strip_wrapper_tags(text);
    let trimmed = stripped.trim();

    let mut candidates: Vec<Value> = Vec::new();
    if let Ok(v) = serde_json::from_str::<Value>(trimmed) {
        if v.is_object() {
            candidates.push(unwrap_tool_call_envelope(v));
        } else if let Some(arr) = v.as_array() {
            for item in arr {
                if item.is_object() {
                    candidates.push(unwrap_tool_call_envelope(item.clone()));
                }
            }
        }
    }
    candidates.extend(extract_fenced_json_objects(trimmed));
    candidates.extend(extract_all_balanced_json_objects(trimmed));

    if candidates.is_empty()
        && let Some(i) = trimmed.find('{')
        && let Some(j) = trimmed.rfind('}')
        && j > i
        && let Ok(v) = serde_json::from_str::<Value>(&trimmed[i..=j])
        && v.is_object()
    {
        candidates.push(unwrap_tool_call_envelope(v));
    }

    if candidates.is_empty() {
        return None;
    }
    if fields.is_empty() {
        return candidates.into_iter().last();
    }

    // Pick candidate with highest number of matched declared fields; ties go to later objects.
    let mut best_idx = candidates.len() - 1;
    let mut best_score = 0usize;
    for (idx, cand) in candidates.iter().enumerate() {
        let score = count_matching_fields(cand, fields);
        if score >= best_score && score > 0 {
            best_score = score;
            best_idx = idx;
        }
    }
    Some(candidates.swap_remove(best_idx))
}

fn count_matching_fields(val: &Value, fields: &[OutputField]) -> usize {
    let Some(obj) = val.as_object() else {
        return 0;
    };
    fields
        .iter()
        .filter(|f| {
            obj.contains_key(&f.name) || obj.keys().any(|k| k.eq_ignore_ascii_case(&f.name))
        })
        .count()
}

/// Pull a JSON object from model text (raw object, fenced ```json block, or
/// hallucinated `<tool_call>{"name": ..., "arguments": {...}}</tool_call>`).
pub fn extract_json_object(text: &str) -> Option<Value> {
    extract_json_for_fields(text, &[])
}

/// Clean a raw model response for human-readable `conclusion` / `brief_text`.
///
/// Strips protocol wrappers (`<tool_call>`, `<json>`, fenced ` ```json `,
/// standalone `Verdict: criteria met`) and, when the reply is purely a JSON
/// payload, surfaces its readable summary/details fields instead of raw JSON.
pub fn clean_model_response(text: &str, structured: Option<&Value>) -> String {
    let cleaned = clean_model_response_inner(text, structured);
    neomind_llm_loop::narration_guard::trim_repetitive_loop_tail(&cleaned)
}

fn clean_model_response_inner(text: &str, structured: Option<&Value>) -> String {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return String::new();
    }

    let had_wrapper_tag = trimmed.contains("<tool_call>")
        || trimmed.contains("</tool_call>")
        || trimmed.contains("<|tool_call|>")
        || trimmed.contains("<json>")
        || trimmed.contains("</json>");

    // Remove protocol-only verdict line/prefix when checking whether the remaining body is pure JSON.
    let without_tags = strip_wrapper_tags(trimmed);
    let without_verdict = strip_verdict_marker(&without_tags);
    let body_trimmed = strip_json_fence(without_verdict.trim()).trim();

    let is_pure_json_body = (body_trimmed.starts_with('{') && body_trimmed.ends_with('}'))
        || (body_trimmed.starts_with('[') && body_trimmed.ends_with(']'));

    if had_wrapper_tag || is_pure_json_body {
        let extracted = extract_json_object(trimmed).or_else(|| structured.cloned());
        if let Some(Value::Object(map)) = extracted {
            let mut parts: Vec<String> = Vec::new();
            for key in [
                "summary",
                "brief",
                "conclusion",
                "details",
                "analysis",
                "message",
                "description",
            ] {
                if let Some(val) = map.get(key).and_then(|v| v.as_str()) {
                    let s = val.trim();
                    if !s.is_empty() && !parts.iter().any(|p| p == s) {
                        parts.push(s.to_string());
                    }
                }
            }
            if !parts.is_empty() {
                return parts.join("\n\n");
            }
            let kv: Vec<String> = map
                .iter()
                .map(|(k, v)| match v {
                    Value::String(s) => format!("{k}: {s}"),
                    other => format!("{k}: {other}"),
                })
                .collect();
            if !kv.is_empty() {
                return kv.join("\n");
            }
        }
        return without_verdict;
    }

    // Mixed prose + fenced ```json ... ``` block: strip the fenced JSON block
    // when structured fields were already extracted so raw JSON doesn't clutter
    // the human-readable conclusion.
    if structured.is_some() && without_verdict.contains("```") {
        let stripped_prose = strip_fenced_json_blocks(&without_verdict);
        if !stripped_prose.is_empty() {
            return stripped_prose;
        }
    }

    if !without_verdict.is_empty() {
        without_verdict
    } else if !without_tags.trim().is_empty() {
        without_tags.trim().to_string()
    } else {
        trimmed.to_string()
    }
}

fn strip_fenced_json_blocks(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(start) = rest.find("```") {
        let before = &rest[..start];
        let after = &rest[start + 3..];
        let (is_json_fence, after_lang) = if let Some(a) = after.strip_prefix("json") {
            (true, a)
        } else if let Some(a) = after.strip_prefix("JSON") {
            (true, a)
        } else {
            (false, after)
        };
        let Some(end) = after_lang.find("```") else {
            out.push_str(rest);
            return out.trim().to_string();
        };
        let body = after_lang[..end].trim();
        let body_is_json = is_json_fence
            || ((body.starts_with('{') && body.ends_with('}'))
                && serde_json::from_str::<Value>(body).is_ok());
        out.push_str(before);
        if !body_is_json {
            out.push_str("```");
            out.push_str(&after[..after.len() - after_lang.len() + end + 3]);
        }
        rest = &after_lang[end + 3..];
    }
    out.push_str(rest);
    out.trim().to_string()
}

fn strip_verdict_marker(s: &str) -> String {
    let mut lines: Vec<&str> = Vec::new();
    for line in s.lines() {
        let t = line.trim();
        if t.eq_ignore_ascii_case("Verdict: criteria met")
            || t.eq_ignore_ascii_case("Verdict: criteria not met")
        {
            continue;
        }
        if let Some(rest) = t.strip_prefix("Verdict: criteria met") {
            let rest = rest.trim();
            if !rest.is_empty() {
                lines.push(rest);
            }
            continue;
        }
        lines.push(line);
    }
    lines.join("\n").trim().to_string()
}

fn strip_json_fence(s: &str) -> &str {
    let trimmed = s.trim();
    if let Some(after) = trimmed.strip_prefix("```") {
        let after = after
            .strip_prefix("json")
            .or_else(|| after.strip_prefix("JSON"))
            .unwrap_or(after)
            .trim_start();
        if let Some(inner) = after.strip_suffix("```") {
            return inner.trim();
        }
    }
    trimmed
}

/// Keep only fields named in the output contract (plus optional confidence).
pub fn project_output_fields(raw: &Value, fields: &[OutputField]) -> Value {
    let Some(obj) = raw.as_object() else {
        return Value::Object(Map::new());
    };
    let mut out = Map::new();
    for f in fields {
        if let Some(v) = obj.get(&f.name).or_else(|| {
            obj.iter()
                .find(|(k, _)| k.eq_ignore_ascii_case(&f.name))
                .map(|(_, v)| v)
        }) {
            out.insert(f.name.clone(), v.clone());
        }
    }
    if let Some(c) = obj.get("confidence") {
        out.insert("confidence".into(), c.clone());
    }
    Value::Object(out)
}

/// System-prompt appendix when the agent declares output fields.
pub fn structured_system_addon(fields: &[OutputField]) -> String {
    structured_system_addon_with_alert(fields, false)
}

/// System-prompt appendix when the agent declares output fields, optionally
/// requesting an `"alert"` boolean when alert evaluation is enabled and none of
/// the declared fields already carry alert/status semantics.
pub fn structured_system_addon_with_alert(fields: &[OutputField], alert_enabled: bool) -> String {
    if fields.is_empty() {
        return String::new();
    }
    let mut lines = String::from(
        "\nAlso respond with exactly ONE plain JSON object (no <tool_call> tags, no function-call wrapper, no markdown fence required) containing these top-level keys:\n",
    );
    let has_alert_field = fields.iter().any(|f| {
        matches!(
            f.name.trim().to_ascii_lowercase().as_str(),
            "alert" | "is_alert"
        )
    });
    for f in fields {
        lines.push_str(&format!("- \"{}\"", f.name));
        if let Some(ft) = &f.field_type {
            match ft {
                crate::model::OutputFieldType::Boolean => {
                    lines.push_str(" (boolean: true or false)")
                }
                crate::model::OutputFieldType::Number => lines.push_str(" (number)"),
                crate::model::OutputFieldType::Text => lines.push_str(" (string)"),
                crate::model::OutputFieldType::Enum(vals) if !vals.is_empty() => {
                    let joined = vals
                        .iter()
                        .map(|v| format!("\"{v}\""))
                        .collect::<Vec<_>>()
                        .join(" | ");
                    lines.push_str(&format!(" (enum: one of {joined})"));
                }
                crate::model::OutputFieldType::Enum(_) => lines.push_str(" (string)"),
                crate::model::OutputFieldType::Score(levels) if levels.len() >= 2 => {
                    let zero_based = levels
                        .first()
                        .is_some_and(|s| s.trim_start().starts_with('0'));
                    let base = if zero_based { 0 } else { 1 };
                    let top = base + levels.len() - 1;
                    let rubric = levels
                        .iter()
                        .enumerate()
                        .map(|(i, lbl)| format!("{}={}", base + i, lbl.trim()))
                        .collect::<Vec<_>>()
                        .join("; ");
                    lines.push_str(&format!(" (score {base}..{top}: {rubric})"));
                }
                crate::model::OutputFieldType::Score(_) => lines.push_str(" (number)"),
                crate::model::OutputFieldType::BoundedInt([lo, hi]) => {
                    lines.push_str(&format!(" (integer in {lo}..={hi})"));
                }
            }
        }
        if let Some(d) = &f.description {
            lines.push_str(&format!(" — {d}"));
        }
        lines.push('\n');
    }
    if alert_enabled && !has_alert_field {
        lines.push_str(
            "- \"alert\" — boolean (true ONLY when an alert/anomaly condition is triggered, false otherwise)\n",
        );
    }
    lines.push_str(
        "You may include \"confidence\" (0..1). Put the JSON object last so it can be parsed.\n",
    );
    lines
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::OutputField;

    #[test]
    fn extracts_raw_object() {
        let v = extract_json_object(r#"{"temp": 21.5, "ok": true}"#).unwrap();
        assert_eq!(v["temp"], 21.5);
    }

    #[test]
    fn extracts_fenced_and_projects() {
        let text = "Analysis done.\n```json\n{\"temp\": 18, \"extra\": 1}\n```\n";
        let raw = extract_json_object(text).unwrap();
        let projected = project_output_fields(
            &raw,
            &[OutputField {
                name: "temp".into(),
                depends_on: vec![],
                description: None,
                field_type: None,
                write_targets: vec![],
            }],
        );
        assert_eq!(projected["temp"], 18);
        assert!(projected.get("extra").is_none());
    }

    #[test]
    fn unwraps_malformed_tool_call_envelope_and_cleans_text() {
        let raw_output = r#"<tool_call>{"name": "reactor", "arguments": {"status": "normal", "summary": "高空俯瞰画面显示大量人群在大型建筑广场活动。", "details": "地面为浅色石材地砖，无异常。"}}"}}</tool_call>"#;
        let extracted = extract_json_object(raw_output).expect("should unwrap tool_call arguments");
        assert_eq!(extracted["status"], "normal");
        assert_eq!(
            extracted["summary"],
            "高空俯瞰画面显示大量人群在大型建筑广场活动。"
        );

        let cleaned = clean_model_response(raw_output, Some(&extracted));
        assert!(!cleaned.contains("<tool_call>"));
        assert!(!cleaned.contains("reactor"));
        assert!(cleaned.contains("高空俯瞰画面显示大量人群在大型建筑广场活动。"));
        assert!(cleaned.contains("地面为浅色石材地砖，无异常。"));
    }

    #[test]
    fn extracts_json_followed_by_verdict_text() {
        let raw_output = r#"{ "status": "正常", "summary": "高空俯瞰画面显示大量人群活动。", "analysis": [ { "key": "人员", "details": "正常" } ], "recommendations": [] } Verdict: 画面正常，人群活动常规，无异常。"#;
        let fields = vec![
            OutputField {
                name: "status".into(),
                depends_on: vec![],
                description: None,
                field_type: None,
                write_targets: vec![],
            },
            OutputField {
                name: "summary".into(),
                depends_on: vec![],
                description: None,
                field_type: None,
                write_targets: vec![],
            },
        ];
        let extracted = extract_json_for_fields(raw_output, &fields).expect("should parse json");
        let projected = project_output_fields(&extracted, &fields);
        assert_eq!(projected["status"], "正常");
        assert_eq!(projected["summary"], "高空俯瞰画面显示大量人群活动。");
    }

    #[test]
    fn strips_fenced_json_block_from_mixed_prose_response() {
        let mixed = "Inspection complete: line 2 is normal.\n```json\n{\"status\": \"normal\", \"summary\": \"ok\"}\n```\n";
        let structured = extract_json_object(mixed).unwrap();
        let cleaned = clean_model_response(mixed, Some(&structured));
        assert!(!cleaned.contains("```"));
        assert!(!cleaned.contains("\"status\""));
        assert!(cleaned.contains("Inspection complete: line 2 is normal."));
    }

    #[test]
    fn structured_addon_requests_alert_boolean_when_fields_omit_status() {
        let fields = vec![OutputField {
            name: "peak_kw".into(),
            depends_on: vec![],
            description: Some("Peak power".into()),
            field_type: None,
            write_targets: vec![],
        }];
        let addon = structured_system_addon_with_alert(&fields, true);
        assert!(addon.contains("\"alert\""));

        let fields_with_alert = vec![OutputField {
            name: "alert".into(),
            depends_on: vec![],
            description: None,
            field_type: None,
            write_targets: vec![],
        }];
        let addon_with_alert = structured_system_addon_with_alert(&fields_with_alert, true);
        assert!(!addon_with_alert.contains("- \"alert\" — boolean"));
    }

    #[test]
    fn clean_model_response_trims_repetitive_loop_tail_without_breaking_clean_text() {
        let mut looped = "设备巡检完成，当前 2 台设备在线，运行正常。\n".to_string();
        for _ in 0..8 {
            looped.push_str("\n---\n\n**（最终答复结束）**\n");
        }
        let cleaned = clean_model_response(&looped, None);
        assert!(cleaned.contains("设备巡检完成，当前 2 台设备在线，运行正常。"));
        assert!(!cleaned.contains("（最终答复结束）"));

        let clean_normal = "Line 1: nominal\nLine 2: nominal";
        assert_eq!(clean_model_response(clean_normal, None), clean_normal);
    }

    #[test]
    fn strips_verdict_marker_from_markdown_report() {
        let md = "## Cold Room Inspection\n\n- **Temp:** 12.4°C (above 8°C threshold)\n- **Status:** Alert\n\nVerdict: criteria met";
        let cleaned = clean_model_response(md, None);
        assert!(!cleaned.contains("Verdict: criteria met"));
        assert!(cleaned.contains("## Cold Room Inspection"));
        assert!(cleaned.contains("- **Temp:** 12.4°C"));

        let only_verdict = "Verdict: criteria met";
        assert!(!clean_model_response(only_verdict, None).is_empty());
    }
}

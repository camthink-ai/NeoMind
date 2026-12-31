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

fn score_bounds(levels: &[String]) -> (i64, i64) {
    let zero_based = levels
        .first()
        .is_some_and(|s| s.trim_start().starts_with('0'));
    let base: i64 = if zero_based { 0 } else { 1 };
    let top = base + levels.len().saturating_sub(1) as i64;
    (base, top)
}

const SCORE_PREFIX_SEPARATORS: [char; 7] = [' ', '-', ':', '=', '.', '—', '–'];

fn format_score_rubric_entry(level_num: i64, raw_label: &str) -> String {
    let clean = raw_label.trim();
    let prefix = level_num.to_string();
    if let Some(rest) = clean.strip_prefix(&prefix)
        && rest.starts_with(SCORE_PREFIX_SEPARATORS)
    {
        return clean.to_string();
    }
    format!("{level_num}={clean}")
}

fn strip_leading_score_prefix(level_num: i64, raw_label: &str) -> &str {
    let clean = raw_label.trim();
    let prefix = level_num.to_string();
    if let Some(rest) = clean.strip_prefix(&prefix) {
        let trimmed = rest.trim_start_matches(SCORE_PREFIX_SEPARATORS);
        if !trimmed.is_empty() {
            return trimmed;
        }
    }
    clean
}

fn coerce_field_value(raw: &Value, field_type: &crate::model::OutputFieldType) -> Option<Value> {
    use crate::model::OutputFieldType;
    match field_type {
        OutputFieldType::Boolean => match raw {
            Value::Bool(b) => Some(Value::Bool(*b)),
            Value::String(s) => match s.trim().to_ascii_lowercase().as_str() {
                "true" | "yes" | "1" => Some(Value::Bool(true)),
                "false" | "no" | "0" => Some(Value::Bool(false)),
                _ => None,
            },
            Value::Number(n) => {
                if n.as_i64() == Some(1) {
                    Some(Value::Bool(true))
                } else if n.as_i64() == Some(0) {
                    Some(Value::Bool(false))
                } else {
                    None
                }
            }
            _ => None,
        },
        OutputFieldType::Number => match raw {
            Value::Number(n) => n.as_f64().filter(|f| f.is_finite()).map(|_| raw.clone()),
            Value::String(s) => s
                .trim()
                .parse::<f64>()
                .ok()
                .filter(|f| f.is_finite())
                .and_then(serde_json::Number::from_f64)
                .map(Value::Number),
            _ => None,
        },
        OutputFieldType::Text => match raw {
            Value::String(s) => Some(Value::String(s.clone())),
            Value::Number(n) => Some(Value::String(n.to_string())),
            Value::Bool(b) => Some(Value::String(b.to_string())),
            _ => None,
        },
        OutputFieldType::Enum(vals) => {
            let s = raw.as_str()?.trim();
            if vals.is_empty() {
                return Some(Value::String(s.to_string()));
            }
            vals.iter()
                .find(|v| v.as_str() == s || v.trim().eq_ignore_ascii_case(s))
                .map(|canonical| Value::String(canonical.clone()))
        }
        OutputFieldType::Score(levels) => {
            if levels.len() < 2 {
                return coerce_field_value(raw, &OutputFieldType::Number);
            }
            let (base, top) = score_bounds(levels);
            let clamp_num = |n: f64| -> Option<Value> {
                if !n.is_finite() {
                    return None;
                }
                let clamped = n.clamp(base as f64, top as f64);
                if (clamped - clamped.round()).abs() < 1e-6 {
                    Some(Value::Number(serde_json::Number::from(
                        clamped.round() as i64
                    )))
                } else {
                    serde_json::Number::from_f64((clamped * 100.0).round() / 100.0)
                        .map(Value::Number)
                }
            };
            match raw {
                Value::Number(n) => n.as_f64().and_then(clamp_num),
                Value::String(s) => {
                    let trimmed = s.trim();
                    if let Ok(parsed) = trimmed.parse::<f64>() {
                        return clamp_num(parsed);
                    }
                    // Match against exact rubric label or stripped prefix label (e.g. "high" → 3).
                    for (idx, lbl) in levels.iter().enumerate() {
                        let level_num = base + idx as i64;
                        let raw_lbl = lbl.trim();
                        let stripped = strip_leading_score_prefix(level_num, raw_lbl);
                        if raw_lbl.eq_ignore_ascii_case(trimmed)
                            || stripped.eq_ignore_ascii_case(trimmed)
                        {
                            return Some(Value::Number(serde_json::Number::from(level_num)));
                        }
                    }
                    None
                }
                _ => None,
            }
        }
        OutputFieldType::BoundedInt([lo, hi]) => {
            let clamp_int = |n: f64| -> Option<Value> {
                if !n.is_finite() {
                    return None;
                }
                let clamped = n.round().clamp(*lo as f64, *hi as f64) as i64;
                Some(Value::Number(serde_json::Number::from(clamped)))
            };
            match raw {
                Value::Number(n) => n.as_f64().and_then(clamp_int),
                Value::String(s) => s.trim().parse::<f64>().ok().and_then(clamp_int),
                _ => None,
            }
        }
    }
}

/// Keep only fields named in the output contract (plus optional confidence),
/// validating and coercing typed fields (`Boolean`, `Enum`, `Score`,
/// `BoundedInt`, `Number`, `Text`) so main-LLM fallbacks match the exact wire
/// types expected by downstream numeric rules and alert evaluators.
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
            let coerced = match &f.field_type {
                Some(ft) => coerce_field_value(v, ft),
                None => Some(v.clone()),
            };
            if let Some(val) = coerced {
                out.insert(f.name.clone(), val);
            }
        }
    }
    if let Some(c) = obj.get("confidence") {
        out.insert("confidence".into(), c.clone());
    }
    Value::Object(out)
}

/// Build a JSON Schema enforcing the agent's declared output contract (and
/// optional `"alert"` boolean) for grammar/schema-constrained main-LLM turns.
pub fn build_output_json_schema(fields: &[OutputField], alert_enabled: bool) -> Option<Value> {
    if fields.is_empty() {
        return None;
    }
    let has_alert_field = fields.iter().any(|f| {
        matches!(
            f.name.trim().to_ascii_lowercase().as_str(),
            "alert" | "is_alert"
        )
    });
    let mut properties = Map::new();
    let mut required = Vec::with_capacity(fields.len() + 1);
    for f in fields {
        let mut prop = Map::new();
        if let Some(ft) = &f.field_type {
            match ft {
                crate::model::OutputFieldType::Boolean => {
                    prop.insert("type".into(), Value::String("boolean".into()));
                }
                crate::model::OutputFieldType::Number => {
                    prop.insert("type".into(), Value::String("number".into()));
                }
                crate::model::OutputFieldType::Text => {
                    prop.insert("type".into(), Value::String("string".into()));
                }
                crate::model::OutputFieldType::Enum(vals) => {
                    prop.insert("type".into(), Value::String("string".into()));
                    if !vals.is_empty() {
                        prop.insert(
                            "enum".into(),
                            Value::Array(vals.iter().cloned().map(Value::String).collect()),
                        );
                    }
                }
                crate::model::OutputFieldType::Score(levels) => {
                    prop.insert("type".into(), Value::String("number".into()));
                    if levels.len() >= 2 {
                        let (base, top) = score_bounds(levels);
                        prop.insert("minimum".into(), Value::Number(base.into()));
                        prop.insert("maximum".into(), Value::Number(top.into()));
                    }
                }
                crate::model::OutputFieldType::BoundedInt([lo, hi]) => {
                    prop.insert("type".into(), Value::String("integer".into()));
                    prop.insert("minimum".into(), Value::Number((*lo).into()));
                    prop.insert("maximum".into(), Value::Number((*hi).into()));
                }
            }
        }
        if let Some(desc) = &f.description {
            let trimmed = desc.trim();
            if !trimmed.is_empty() {
                prop.insert("description".into(), Value::String(trimmed.to_string()));
            }
        }
        properties.insert(f.name.clone(), Value::Object(prop));
        required.push(Value::String(f.name.clone()));
    }
    if alert_enabled && !has_alert_field {
        let mut alert_prop = Map::new();
        alert_prop.insert("type".into(), Value::String("boolean".into()));
        properties.insert("alert".into(), Value::Object(alert_prop));
        required.push(Value::String("alert".into()));
    }
    let mut conf_prop = Map::new();
    conf_prop.insert("type".into(), Value::String("number".into()));
    conf_prop.insert("minimum".into(), Value::Number(0.into()));
    conf_prop.insert("maximum".into(), Value::Number(1.into()));
    properties.insert("confidence".into(), Value::Object(conf_prop));

    Some(serde_json::json!({
        "type": "object",
        "properties": Value::Object(properties),
        "required": Value::Array(required),
        "additionalProperties": false,
    }))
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
                    let (base, top) = score_bounds(levels);
                    let rubric = levels
                        .iter()
                        .enumerate()
                        .map(|(i, lbl)| format_score_rubric_entry(base + i as i64, lbl))
                        .collect::<Vec<_>>()
                        .join("; ");
                    lines.push_str(&format!(" (JSON number in {base}..{top}: {rubric})"));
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

    #[test]
    fn project_output_fields_coerces_and_clamps_typed_fields_for_llm_fallback() {
        use crate::model::OutputFieldType;
        let fields = vec![
            OutputField {
                name: "risk".into(),
                depends_on: vec![],
                description: None,
                field_type: Some(OutputFieldType::Score(vec![
                    "low".into(),
                    "medium".into(),
                    "high".into(),
                ])),
                write_targets: vec![],
            },
            OutputField {
                name: "grade".into(),
                depends_on: vec![],
                description: None,
                field_type: Some(OutputFieldType::Score(vec![
                    "0 - safe".into(),
                    "1 - warn".into(),
                    "2 - crit".into(),
                ])),
                write_targets: vec![],
            },
            OutputField {
                name: "count".into(),
                depends_on: vec![],
                description: None,
                field_type: Some(OutputFieldType::BoundedInt([0, 15])),
                write_targets: vec![],
            },
            OutputField {
                name: "level".into(),
                depends_on: vec![],
                description: None,
                field_type: Some(OutputFieldType::Enum(vec![
                    "low".into(),
                    "medium".into(),
                    "high".into(),
                ])),
                write_targets: vec![],
            },
            OutputField {
                name: "alert".into(),
                depends_on: vec![],
                description: None,
                field_type: Some(OutputFieldType::Boolean),
                write_targets: vec![],
            },
        ];

        // String rubric label -> numeric score; numeric string -> clamped int;
        // uppercase enum -> canonical; string bool -> bool.
        let raw = serde_json::json!({
            "risk": "high",
            "grade": "warn",
            "count": 250.4,
            "level": "MEDIUM",
            "alert": "true",
        });
        let projected = project_output_fields(&raw, &fields);
        assert_eq!(projected["risk"], serde_json::json!(3));
        assert_eq!(projected["grade"], serde_json::json!(1));
        assert_eq!(projected["count"], serde_json::json!(15));
        assert_eq!(projected["level"], serde_json::json!("medium"));
        assert_eq!(projected["alert"], serde_json::json!(true));

        // Unknown enum value and invalid score string are dropped rather than
        // published as bogus RuleValue::Text.
        let bad = serde_json::json!({
            "risk": "nonsense",
            "level": "severe",
            "count": -5,
        });
        let projected_bad = project_output_fields(&bad, &fields);
        assert!(projected_bad.get("risk").is_none());
        assert!(projected_bad.get("level").is_none());
        assert_eq!(projected_bad["count"], serde_json::json!(0));

        // Prompt addon uses JSON number wording and avoids doubling numeric prefixes.
        let addon = structured_system_addon_with_alert(&fields, true);
        assert!(addon.contains("(JSON number in 1..3: 1=low; 2=medium; 3=high)"));
        assert!(addon.contains("(JSON number in 0..2: 0 - safe; 1 - warn; 2 - crit)"));

        // JSON Schema encodes numeric/integer bounds & enum constraints.
        let schema = build_output_json_schema(&fields, true).unwrap();
        assert_eq!(schema["properties"]["risk"]["type"], "number");
        assert_eq!(schema["properties"]["risk"]["minimum"], 1);
        assert_eq!(schema["properties"]["risk"]["maximum"], 3);
        assert_eq!(schema["properties"]["grade"]["minimum"], 0);
        assert_eq!(schema["properties"]["grade"]["maximum"], 2);
        assert_eq!(schema["properties"]["count"]["type"], "integer");
        assert_eq!(schema["properties"]["count"]["minimum"], 0);
        assert_eq!(schema["properties"]["count"]["maximum"], 15);
        assert_eq!(
            schema["properties"]["level"]["enum"],
            serde_json::json!(["low", "medium", "high"])
        );
    }
}

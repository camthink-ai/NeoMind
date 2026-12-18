//! Generic emergency formatter when a ReAct turn ends without an LLM summary.

fn truncate_chars(s: &str, max: usize) -> String {
    let mut it = s.chars();
    let head: String = it.by_ref().take(max).collect();
    if it.next().is_some() {
        format!("{head}…")
    } else {
        head
    }
}

fn strip_internal_keys(val: &mut serde_json::Value) {
    match val {
        serde_json::Value::Object(map) => {
            map.retain(|k, _| !k.starts_with('_'));
            for child in map.values_mut() {
                strip_internal_keys(child);
            }
        }
        serde_json::Value::Array(arr) => {
            for child in arr.iter_mut() {
                strip_internal_keys(child);
            }
        }
        _ => {}
    }
}

fn compact_json_summary(val: &serde_json::Value) -> String {
    let mut cleaned = val.clone();
    strip_internal_keys(&mut cleaned);
    if let Some(obj) = cleaned.as_object() {
        if let Some(err) = obj.get("error").and_then(|v| v.as_str())
            && !err.trim().is_empty()
        {
            return format!("Error: {}", truncate_chars(err.trim(), 220));
        }
        let target = obj.get("data").unwrap_or(&cleaned);
        if let Some(stdout) = target.get("stdout").and_then(|v| v.as_str()) {
            let trimmed = stdout.trim();
            if let Ok(inner) = serde_json::from_str::<serde_json::Value>(trimmed) {
                return compact_json_summary(&inner);
            }
            if !trimmed.is_empty() {
                return truncate_chars(trimmed, 360);
            }
        }
        if let Some(dobj) = target.as_object() {
            let mut parts = Vec::new();
            for (k, v) in dobj.iter().take(6) {
                let s = match v {
                    serde_json::Value::Array(a) => format!("{k}=[{} items]", a.len()),
                    serde_json::Value::Object(m) => format!("{k}={{...{} fields}}", m.len()),
                    serde_json::Value::String(st) => format!("{k}={}", truncate_chars(st, 80)),
                    other => format!("{k}={other}"),
                };
                parts.push(s);
            }
            if !parts.is_empty() {
                return truncate_chars(&parts.join(", "), 360);
            }
        }
    }
    truncate_chars(&cleaned.to_string(), 360)
}

/// Format tool results cleanly for fallback user display (capped under 2400 chars).
pub fn format_tool_results(results: &[(String, String)]) -> String {
    if results.is_empty() {
        return String::new();
    }
    let total = results.len();
    let keep = 8usize;
    let mut out = String::new();
    if total > keep {
        out.push_str(&format!(
            "（共 {} 条结果，早期 {} 条已折叠）\n\n",
            total,
            total - keep
        ));
    }
    let start = total.saturating_sub(keep);
    for (tool_name, raw) in &results[start..] {
        let body = if let Ok(v) = serde_json::from_str::<serde_json::Value>(raw) {
            compact_json_summary(&v)
        } else {
            truncate_chars(raw.trim(), 360)
        };
        if !body.is_empty() {
            out.push_str(&format!("- **{tool_name}**: {body}\n"));
        }
    }
    if out.chars().count() > 2400 {
        truncate_chars(&out, 2400)
    } else {
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_json_without_internal_keys_and_folds_long_batches() {
        let sample = vec![(
            "shell".to_string(),
            serde_json::json!({
                "command": "neomind device list",
                "stdout": r#"{"_internal":"secret","total":2,"status":"online"}"#
            })
            .to_string(),
        )];
        let rendered = format_tool_results(&sample);
        assert!(rendered.contains("total=2"));
        assert!(!rendered.contains("_internal"));

        let many: Vec<(String, String)> = (0..20)
            .map(|i| ("shell".to_string(), format!(r#"{{"stdout":"line {i}"}}"#)))
            .collect();
        let folded = format_tool_results(&many);
        assert!(folded.contains("已折叠"));
        assert!(folded.chars().count() <= 2400);
    }
}

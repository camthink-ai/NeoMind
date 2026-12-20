//! Tool call parser for extracting tool calls from LLM responses.
//!
//! Priority: JSON > XML (fallback)
//! JSON format preserves tool IDs from Ollama/OpenAI API.

use regex::Regex;
use serde_json::Value;
use std::sync::OnceLock;
use uuid::Uuid;

use crate::types::ToolCall;
use neomind_core::error::Result;

/// Pre-compiled regex for removing code-block-wrapped tool call arrays from responses.
fn code_block_array_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        // "name" AND "arguments" both required (same class of over-broad
        // match as the 2026-10-20 narration incident): a fenced DATA array
        // — e.g. a device list ```json [{"id","name","online"}] ``` quoted
        // in an answer — carries "name" fields but no "arguments"; the old
        // name-only pattern deleted the entire data block from the reply.
        Regex::new(r#"```(?:json)?\s*\n?\s*(\[\s*\{[\s\S]*?"name"[\s\S]*?"arguments"[\s\S]*?\}\s*\])\s*\n?\s*```"#)
            .expect("code block tool call regex is a compile-time constant")
    })
}

/// Pre-compiled regex for removing code-block-wrapped single tool call objects from responses.
fn code_block_obj_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r#"```(?:json)?\s*\n?\s*(\{\s*"name"[\s\S]*?"arguments"[\s\S]*?\})\s*\n?\s*```"#)
            .expect("code block single tool call regex is a compile-time constant")
    })
}

/// Parse tool calls from LLM response text.
///
/// **Supported formats** (in priority order):
/// 1. JSON array: `[{"id": "call_123", "name": "tool1", "arguments": {...}}]`
/// 2. JSON object: `{"id": "call_123", "name": "tool_name", "arguments": {...}}`
/// 3. XML (fallback): `<tool_calls><invoke name="tool_name">...</invoke></tool_calls>`
/// 4. Hermes (fallback): `<function name="tool_name"><param name="key">value</param></function>`
///
/// Returns the remaining text along with any parsed tool calls.
pub fn parse_tool_calls(text: &str) -> Result<(String, Vec<ToolCall>)> {
    // === PRIORITY 1: JSON array format ===
    // Native format from Ollama/OpenAI, preserves tool IDs
    if let Some(result) = try_parse_json_array(text) {
        return result;
    }

    // === PRIORITY 2: JSON object format ===
    if let Some(result) = try_parse_json_object(text) {
        return result;
    }

    // === PRIORITY 3: XML format (fallback for models without native tool support) ===
    if let Some(result) = try_parse_xml(text) {
        return result;
    }

    // === PRIORITY 4: qwen3_coder-style XML ===
    // LFM3's native protocol (LiquidAI, 0.8.x era): singular `<tool_call>`
    // blocks with attribute-less `<function=name>` / `<parameter=key>` tags —
    // a superset of the qwen3_coder shape. MUST run before Hermes: the
    // Hermes matcher's fast path keys on `<function` and would silently
    // strip these spans without emitting a call (its name extraction
    // requires `name="`). See try_parse_qwen_coder.
    if let Some(result) = try_parse_qwen_coder(text) {
        return result;
    }

    // === PRIORITY 4b: Bare `NAME<arg_key>k</arg_key><arg_value>v</arg_value>` ===
    // Small models occasionally omit the opening `<tool_call>` tag while still
    // emitting valid `<arg_key>`/`<arg_value>` pairs (optionally closed by
    // `</tool_call>`). Recover them outside fenced markdown code blocks.
    if let Some(result) = try_parse_bare_arg_key(text) {
        return result;
    }

    // === PRIORITY 5: Hermes format ===
    // Fallback for Hermes-finetuned models (e.g. MiniCPM5-1B-Agentic-Tooluse) that
    // write the tool call into the response text instead of producing structured
    // `tool_calls`. Without this the call is shown to the user as plain text.
    if let Some(result) = try_parse_hermes(text) {
        return result;
    }

    // === PRIORITY 6: Pythonic format ===
    // LFM2.5's native protocol (LiquidAI): `[tool_name(key='value', ...)]` —
    // a Python-style call list, emitted after the model's <think> block.
    // rkNN-converted LFM deployments reply in exactly this shape.
    if let Some(result) = try_parse_pythonic(text) {
        return result;
    }

    Ok((text.to_string(), Vec::new()))
}

/// Try to parse Pythonic-style tool calls (LFM2.5 native format).
///
/// Accepts `[name(key='value')]`, possibly several calls inside one bracket
/// list, or a bare `name(key='value')` on its own line. Values may be single-
/// or double-quoted strings, integers, floats, or true/false. When the reply
/// carries a `<think>...</think>` block, only the text after it is scanned so
/// calls merely *planned* inside the reasoning never become phantom invokes.
fn try_parse_pythonic(text: &str) -> Option<Result<(String, Vec<ToolCall>)>> {
    let scan = match text.find("</think>") {
        Some(pos) => &text[pos + "</think>".len()..],
        None => text,
    };

    let call_re = call_re();
    let mut tool_calls = Vec::new();
    let mut spans: Vec<(usize, usize)> = Vec::new();

    for cap in call_re.captures_iter(scan) {
        let whole = cap.get(0)?;
        let name = cap.get(1)?.as_str().to_string();
        let args_src = cap.get(2)?.as_str();

        // Require at least one keyword argument — `f(x)` with a bare body is
        // far more likely to be prose (function application in an example,
        // math) than a tool call.
        if !args_src.contains('=') {
            continue;
        }

        let mut arguments = serde_json::Map::new();
        let mut parsed_any = false;
        for part in split_top_level_commas(args_src) {
            let part = part.trim();
            if part.is_empty() {
                continue;
            }
            if let Some((key, raw_value)) = part.split_once('=') {
                let key = key.trim().trim_matches('"').trim_matches('\'').to_string();
                if key.is_empty() {
                    continue;
                }
                arguments.insert(key, Value::String(parse_pythonic_value(raw_value.trim())));
                parsed_any = true;
            }
        }
        if !parsed_any {
            continue;
        }

        spans.push((whole.start(), whole.end()));
        tool_calls.push(ToolCall {
            name,
            id: Uuid::new_v4().to_string(),
            arguments: Value::Object(arguments),
            result: None,
            round: None,
        });
    }

    if tool_calls.is_empty() {
        return None;
    }

    // Remove the matched call spans from the reply text. When every call sits
    // inside one `[...]` group whose leftover content is only separators, drop
    // the whole group so the user doesn't see a bare "[]" remnant.
    let mut remaining = String::with_capacity(scan.len());
    let group = scan.find('[').zip(scan.rfind(']')).filter(|(open, close)| {
        close > open
            && spans.iter().all(|(s, e)| *s > *open && *e <= *close)
            && scan[open + 1..*close].char_indices().all(|(off, c)| {
                let abs = open + 1 + off;
                c == ',' || c.is_whitespace() || spans.iter().any(|(s, e)| abs >= *s && abs <= *e)
            })
    });
    if let Some((open, close)) = group {
        remaining.push_str(&scan[..open]);
        remaining.push_str(&scan[close + 1..]);
        return Some(Ok((remaining, tool_calls)));
    }
    let mut cursor = 0;
    for (start, end) in &spans {
        remaining.push_str(&scan[cursor..*start]);
        cursor = *end;
    }
    remaining.push_str(&scan[cursor..]);

    Some(Ok((remaining, tool_calls)))
}

/// Lazy pre-compiled regex for one Pythonic call: `name(key=value, ...)`.
/// Arguments must be parenthesis-free (LFM2.5 emits flat keyword calls).
fn call_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"([A-Za-z_][A-Za-z0-9_]*)\(([^()]*)\)")
            .expect("pythonic call regex is a compile-time constant")
    })
}

/// Split on commas that are not inside single/double quotes.
fn split_top_level_commas(src: &str) -> Vec<String> {
    let mut parts = Vec::new();
    let mut current = String::new();
    let mut in_single = false;
    let mut in_double = false;
    let mut escaped = false;
    for c in src.chars() {
        if escaped {
            current.push(c);
            escaped = false;
            continue;
        }
        match c {
            '\\' if in_single || in_double => {
                escaped = true;
                current.push(c);
            }
            '\'' if in_single => {
                in_single = false;
                current.push(c);
            }
            '\'' if !in_double => {
                in_single = true;
                current.push(c);
            }
            '"' if in_double => {
                in_double = false;
                current.push(c);
            }
            '"' if !in_single => {
                in_double = true;
                current.push(c);
            }
            ',' if !in_single && !in_double => {
                parts.push(std::mem::take(&mut current));
            }
            _ => current.push(c),
        }
    }
    parts.push(current);
    parts
}

/// Interpret a Pythonic argument value: quoted string, bool, number — else raw.
fn parse_pythonic_value(raw: &str) -> String {
    let raw = raw.trim();
    if (raw.starts_with('\'') && raw.ends_with('\'') && raw.len() >= 2)
        || (raw.starts_with('"') && raw.ends_with('"') && raw.len() >= 2)
    {
        return raw[1..raw.len() - 1]
            .replace("\\'", "'")
            .replace("\\\"", "\"")
            .replace("\\\\", "\\");
    }
    raw.to_string()
}

/// Try to parse JSON array format tool calls.
/// Returns None if not found, Some(result) if found (even if empty).
fn try_parse_json_array(text: &str) -> Option<Result<(String, Vec<ToolCall>)>> {
    let start = text.find('[')?;

    // Find matching closing bracket — STRING-AWARE (mirror of the detector
    // in tool_detect.rs). A ']' or '[' inside a string argument — shell
    // globs like `ls foo[1].txt`, regexes, JSON-in-JSON — used to break the
    // balance: the string-aware detector extracted the span but this parser
    // failed to close it, and the attempted tool call was silently swallowed.
    let mut bracket_count = 0;
    let mut in_string = false;
    let mut escaped = false;
    let mut end = start;
    for (i, c) in text[start..].char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        if in_string {
            if c == '\\' {
                escaped = true;
            } else if c == '"' {
                in_string = false;
            }
            continue;
        }
        match c {
            '"' => in_string = true,
            '[' => bracket_count += 1,
            ']' => {
                bracket_count -= 1;
                if bracket_count == 0 {
                    end = start + i + 1;
                    break;
                }
            }
            _ => {}
        }
    }

    if end <= start {
        return None;
    }

    let json_str = &text[start..end];

    // Check if it looks like tool calls
    if !json_str.contains("\"name\"")
        && !json_str.contains("\"tool\"")
        && !json_str.contains("\"function\"")
    {
        return None;
    }

    let array = serde_json::from_str::<Vec<Value>>(json_str).ok()?;

    let mut tool_calls = Vec::new();
    for value in array {
        if let Some(tool_call) = extract_tool_call_from_json(&value) {
            tool_calls.push(tool_call);
        }
    }

    if tool_calls.is_empty() {
        return None;
    }

    let content = text[..start].trim().to_string();
    Some(Ok((content, tool_calls)))
}

/// Try to parse JSON object format tool call.
fn try_parse_json_object(text: &str) -> Option<Result<(String, Vec<ToolCall>)>> {
    let start = text.find('{')?;

    // Guard: a bare JSON object is treated as a tool call only when it leads
    // the content (the model emitting the call AS the response, optionally
    // behind a ```json fence), OR when the object carries an explicit
    // `arguments`/`params`/`parameters` field — that's the tool-call shape,
    // and a small model may emit it after a short preamble ("Sure, let me
    // check. {"name": "...", "arguments": {...}}"). A data object quoted
    // mid-prose — e.g. {"name":"obs-target","url":...} — has no arguments
    // field and stays as content (avoids the `":` corruption, see eval run
    // qwen4b-en push-observability).
    let prefix = text[..start].trim();
    if !prefix.is_empty() && !prefix.starts_with("```") {
        // Look ahead for a tool-call-shaped object (has arguments/params).
        if let Ok(v) = serde_json::from_str::<Value>(&text[start..]) {
            if v.get("arguments").is_none()
                && v.get("params").is_none()
                && v.get("parameters").is_none()
            {
                return None;
            }
        } else {
            return None;
        }
    }

    // Find matching closing brace — STRING-AWARE (same fix as the array
    // scanner above; a '}' inside a string argument broke the balance).
    let mut brace_count = 0;
    let mut in_string = false;
    let mut escaped = false;
    let mut end = start;
    for (i, c) in text[start..].char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        if in_string {
            if c == '\\' {
                escaped = true;
            } else if c == '"' {
                in_string = false;
            }
            continue;
        }
        match c {
            '"' => in_string = true,
            '{' => brace_count += 1,
            '}' => {
                brace_count -= 1;
                if brace_count == 0 {
                    end = start + i + 1;
                    break;
                }
            }
            _ => {}
        }
    }

    if end <= start {
        return None;
    }

    let json_str = &text[start..end];
    let value = serde_json::from_str::<Value>(json_str).ok()?;

    if let Some(tool_call) = extract_tool_call_from_json(&value) {
        let content = text[..start].trim().to_string();
        return Some(Ok((content, vec![tool_call])));
    }

    None
}

/// Extract a ToolCall from a JSON value.
/// Preserves the `id` field from Ollama/OpenAI API.
fn extract_tool_call_from_json(value: &Value) -> Option<ToolCall> {
    // Get tool name from various possible fields
    let name = value
        .get("name")
        .or_else(|| value.get("tool"))
        .or_else(|| value.get("function"))
        .and_then(|v| v.as_str())?
        .to_string();

    // Preserve the ID from API, or generate a new one
    let id = value
        .get("id")
        .and_then(|v| v.as_str())
        .map(|s| s.to_string())
        .unwrap_or_else(|| Uuid::new_v4().to_string());

    // Get arguments
    let arguments = value
        .get("arguments")
        .or_else(|| value.get("params"))
        .or_else(|| value.get("parameters"))
        .cloned()
        .unwrap_or_else(|| {
            // If no explicit arguments, collect remaining fields
            let mut args = serde_json::Map::new();
            if let Some(obj) = value.as_object() {
                for (k, v) in obj {
                    if !matches!(
                        k.as_str(),
                        "name" | "tool" | "function" | "arguments" | "params" | "parameters" | "id"
                    ) {
                        args.insert(k.clone(), v.clone());
                    }
                }
            }
            Value::Object(args)
        });

    Some(ToolCall {
        name,
        id,
        arguments,
        result: None,
        round: None,
    })
}

/// Try to parse XML format tool calls (fallback for models without native tool support).
fn try_parse_xml(text: &str) -> Option<Result<(String, Vec<ToolCall>)>> {
    let start = text.find("<tool_calls>")?;
    let end = start + text[start..].find("</tool_calls>")?;

    let xml_section = &text[start..end + 13];
    let content = format!("{}{}", &text[..start], &text[end + 13..]);

    let mut tool_calls = Vec::new();
    let mut remaining = xml_section;

    while let Some(invoke_start) = remaining.find("<invoke") {
        let invoke_end = invoke_start + remaining[invoke_start..].find("</invoke>")?;
        let invoke_section = &remaining[invoke_start..invoke_end + 9];

        // Extract tool name
        if let Some(tool_call) = parse_invoke_element(invoke_section) {
            tool_calls.push(tool_call);
        }

        remaining = &remaining[invoke_end + 9..];
    }

    if tool_calls.is_empty() {
        return None;
    }

    Some(Ok((content.trim().to_string(), tool_calls)))
}

/// Try to parse qwen3_coder-style XML tool calls (LFM3 native protocol).
///
/// Format (LiquidAI LFM3 card):
/// ```text
/// <tool_call>
/// <function=get_weather>
/// <parameter=city>
/// Paris
/// </parameter>
/// </function>
/// </tool_call>
/// ```
///
/// Differences from the plural-`<tool_calls>` XML format above: singular
/// wrapper, `=` attribute syntax without quotes, `</parameter>` closers
/// optional-tolerant multiline values. Several `<tool_call>` blocks are
/// parallel calls; text outside the blocks is preserved as content.
fn try_parse_qwen_coder(text: &str) -> Option<Result<(String, Vec<ToolCall>)>> {
    if !text.contains("<tool_call>") {
        return None;
    }

    let mut tool_calls = Vec::new();
    let mut spans: Vec<(usize, usize)> = Vec::new();
    let mut cursor = 0usize;

    while cursor < text.len() {
        let Some(rel) = text[cursor..].find("<tool_call>") else {
            break;
        };
        let block_start = cursor + rel;
        let body_start = block_start + "<tool_call>".len();
        let Some(close_rel) = text[body_start..].find("</tool_call>") else {
            break;
        };
        let block_end = body_start + close_rel + "</tool_call>".len();
        let block = &text[body_start..body_start + close_rel];
        spans.push((block_start, block_end));

        // Tool name: `<function=NAME>` (LiquidAI/Qwen3-Coder) OR bare tool name
        // followed by `<arg_key>k</arg_key><arg_value>v</arg_value>` (GLM/Qwen/MiniCPM).
        if let Some(func_rel) = block.find("<function=") {
            let name_start = func_rel + "<function=".len();
            let name_end_rel = block[name_start..].find('>')?;
            let name = block[name_start..name_start + name_end_rel]
                .trim()
                .to_string();
            if !name.is_empty() {
                let args = parse_qwen_coder_params(&block[name_start + name_end_rel + 1..]);
                tool_calls.push(ToolCall {
                    name,
                    id: Uuid::new_v4().to_string(),
                    arguments: Value::Object(args),
                    result: None,
                    round: None,
                });
            }
        } else if let Some(arg_rel) = block.find("<arg_key>") {
            let name = block[..arg_rel].trim();
            if !name.is_empty()
                && name
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.'))
            {
                let args = parse_arg_key_value_params(&block[arg_rel..]);
                tool_calls.push(ToolCall {
                    name: name.to_string(),
                    id: Uuid::new_v4().to_string(),
                    arguments: Value::Object(args),
                    result: None,
                    round: None,
                });
            }
        }

        cursor = block_end;
    }

    if tool_calls.is_empty() {
        return None;
    }

    let mut content = String::with_capacity(text.len());
    let mut prev = 0usize;
    for (start, end) in &spans {
        content.push_str(&text[prev..*start]);
        prev = *end;
    }
    content.push_str(&text[prev..]);

    Some(Ok((content.trim().to_string(), tool_calls)))
}

/// `<parameter=KEY>value</parameter>` pairs of one qwen3_coder block.
/// Values are kept as strings (trimmed) — same policy as Hermes params.
/// A missing `</parameter>` closer ends the value at the block end.
fn parse_qwen_coder_params(body: &str) -> serde_json::Map<String, Value> {
    let mut args = serde_json::Map::new();
    let mut cursor = 0usize;

    while cursor < body.len() {
        let Some(rel) = body[cursor..].find("<parameter=") else {
            break;
        };
        let key_start = cursor + rel + "<parameter=".len();
        let Some(key_end_rel) = body[key_start..].find('>') else {
            break;
        };
        let key = body[key_start..key_start + key_end_rel].trim().to_string();
        if key.is_empty() {
            break;
        }
        let val_start = key_start + key_end_rel + 1;
        let close_rel = body[val_start..].find("</parameter>");
        let (value, next) = match close_rel {
            Some(r) => (
                body[val_start..val_start + r].trim().to_string(),
                val_start + r + "</parameter>".len(),
            ),
            None => (body[val_start..].trim().to_string(), body.len()),
        };
        args.insert(key, Value::String(value));
        cursor = next;
    }

    args
}

/// `<arg_key>KEY</arg_key><arg_value>VALUE</arg_value>` pairs inside a singular
/// `<tool_call>NAME...</tool_call>` block (multiline tolerant).
fn parse_arg_key_value_params(body: &str) -> serde_json::Map<String, Value> {
    let mut args = serde_json::Map::new();
    let mut cursor = 0usize;

    while cursor < body.len() {
        let Some(k_rel) = body[cursor..].find("<arg_key>") else {
            break;
        };
        let key_start = cursor + k_rel + "<arg_key>".len();
        let Some(k_end_rel) = body[key_start..].find("</arg_key>") else {
            break;
        };
        let key = body[key_start..key_start + k_end_rel].trim().to_string();
        let after_key = key_start + k_end_rel + "</arg_key>".len();

        let Some(v_rel) = body[after_key..].find("<arg_value>") else {
            break;
        };
        let val_start = after_key + v_rel + "<arg_value>".len();
        let close_rel = body[val_start..].find("</arg_value>");
        let (raw_val, next) = match close_rel {
            Some(r) => (
                body[val_start..val_start + r].trim(),
                val_start + r + "</arg_value>".len(),
            ),
            None => (body[val_start..].trim(), body.len()),
        };

        if !key.is_empty() {
            let parsed_val = serde_json::from_str::<Value>(raw_val)
                .ok()
                .filter(|v| !matches!(v, Value::String(_) | Value::Null))
                .unwrap_or_else(|| Value::String(raw_val.to_string()));
            args.insert(key, parsed_val);
        }
        cursor = next;
    }

    args
}

/// Recover bare `NAME<arg_key>k</arg_key><arg_value>v</arg_value>` tool calls
/// where the model dropped the opening `<tool_call>` tag (optionally followed
/// by a stray `</tool_call>`). Ignores `<arg_key>` inside fenced markdown
/// code blocks so literal examples are never executed.
fn try_parse_bare_arg_key(text: &str) -> Option<Result<(String, Vec<ToolCall>)>> {
    if !text.contains("<arg_key>") {
        return None;
    }
    let scan_from = text
        .find("</think>")
        .map(|p| p + "</think>".len())
        .unwrap_or(0);

    // Precompute byte ranges of fenced ``` code blocks so we ignore them.
    let mut fenced: Vec<(usize, usize)> = Vec::new();
    let mut in_fence = false;
    let mut fence_start = 0usize;
    let mut line_off = 0usize;
    for line in text.split_inclusive('\n') {
        let trimmed = line.trim_start();
        if trimmed.starts_with("```") {
            if !in_fence {
                in_fence = true;
                fence_start = line_off;
            } else {
                in_fence = false;
                fenced.push((fence_start, line_off + line.len()));
            }
        }
        line_off += line.len();
    }
    if in_fence {
        fenced.push((fence_start, text.len()));
    }
    let in_code_fence = |pos: usize| fenced.iter().any(|&(s, e)| pos >= s && pos < e);

    let mut tool_calls: Vec<ToolCall> = Vec::new();
    let mut spans: Vec<(usize, usize)> = Vec::new();
    let mut cursor = scan_from;

    while let Some(rel) = text[cursor..].find("<arg_key>") {
        let arg_pos = cursor + rel;
        if in_code_fence(arg_pos) {
            cursor = arg_pos + "<arg_key>".len();
            continue;
        }
        // Extract contiguous ASCII tool name immediately preceding `<arg_key>`.
        let prefix = &text[scan_from..arg_pos];
        let name_start_rel = prefix
            .char_indices()
            .rev()
            .take_while(|&(_, c)| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.'))
            .last()
            .map(|(i, _)| i);
        let Some(ns_rel) = name_start_rel else {
            cursor = arg_pos + "<arg_key>".len();
            continue;
        };
        let name_start = scan_from + ns_rel;
        let name = &text[name_start..arg_pos];
        if name.is_empty() || !name.chars().next().is_some_and(|c| c.is_ascii_alphabetic()) {
            cursor = arg_pos + "<arg_key>".len();
            continue;
        }

        // Parse consecutive `<arg_key>...</arg_key><arg_value>...</arg_value>` pairs.
        let mut pcur = arg_pos;
        let mut args = serde_json::Map::new();
        while text[pcur..].trim_start().starts_with("<arg_key>") {
            let ws_skip = text[pcur..].len() - text[pcur..].trim_start().len();
            let ks = pcur + ws_skip + "<arg_key>".len();
            let Some(k_end_rel) = text[ks..].find("</arg_key>") else {
                break;
            };
            let key = text[ks..ks + k_end_rel].trim().to_string();
            let after_key = ks + k_end_rel + "</arg_key>".len();
            let after_key_ws =
                after_key + (text[after_key..].len() - text[after_key..].trim_start().len());
            let Some(after_val_open) = text[after_key_ws..].strip_prefix("<arg_value>") else {
                break;
            };
            let val_start = text.len() - after_val_open.len();
            let Some(v_end_rel) = text[val_start..].find("</arg_value>") else {
                // Unclosed final value: stop at `</tool_call>` or end of text.
                let tail_end = text[val_start..]
                    .find("</tool_call>")
                    .map(|r| val_start + r)
                    .unwrap_or(text.len());
                let raw_val = text[val_start..tail_end].trim();
                if !key.is_empty() {
                    let parsed_val = serde_json::from_str::<Value>(raw_val)
                        .ok()
                        .filter(|v| !matches!(v, Value::String(_) | Value::Null))
                        .unwrap_or_else(|| Value::String(raw_val.to_string()));
                    args.insert(key, parsed_val);
                }
                pcur = tail_end;
                break;
            };
            let raw_val = text[val_start..val_start + v_end_rel].trim();
            if !key.is_empty() {
                let parsed_val = serde_json::from_str::<Value>(raw_val)
                    .ok()
                    .filter(|v| !matches!(v, Value::String(_) | Value::Null))
                    .unwrap_or_else(|| Value::String(raw_val.to_string()));
                args.insert(key, parsed_val);
            }
            pcur = val_start + v_end_rel + "</arg_value>".len();
        }

        if args.is_empty() {
            cursor = arg_pos + "<arg_key>".len();
            continue;
        }

        let after_ws = pcur + (text[pcur..].len() - text[pcur..].trim_start().len());
        let span_end = if text[after_ws..].starts_with("</tool_call>") {
            after_ws + "</tool_call>".len()
        } else {
            pcur
        };

        spans.push((name_start, span_end));
        tool_calls.push(ToolCall {
            name: name.to_string(),
            id: Uuid::new_v4().to_string(),
            arguments: Value::Object(args),
            result: None,
            round: None,
        });
        cursor = span_end;
    }

    if tool_calls.is_empty() {
        return None;
    }

    let mut content = String::with_capacity(text.len());
    let mut prev = 0usize;
    for (s, e) in spans {
        content.push_str(&text[prev..s]);
        prev = e;
    }
    content.push_str(&text[prev..]);

    Some(Ok((content.trim().to_string(), tool_calls)))
}

/// Try to parse Hermes-style tool calls emitted as *text* (rather than
/// structured `tool_calls`) by Hermes-finetuned models such as
/// MiniCPM5-1B-Agentic-Tooluse or Mistral-Nemo.
///
/// Format: `<function name="tool_name"><param name="key">value</param>...</function>`
///
/// Multiple sibling `<function>` blocks are treated as parallel tool calls. Any
/// text outside the `<function>` spans is preserved as response content.
fn try_parse_hermes(text: &str) -> Option<Result<(String, Vec<ToolCall>)>> {
    // Fast path: no function-call markers at all.
    if !text.contains("<function") {
        return None;
    }

    let mut tool_calls = Vec::new();
    // Byte ranges of matched `<function>...</function>` spans, stripped from content.
    let mut spans: Vec<(usize, usize)> = Vec::new();
    let mut cursor = 0usize;

    while cursor < text.len() {
        let Some(rel) = text[cursor..].find("<function") else {
            break;
        };
        let func_start = cursor + rel;

        // End of the opening tag `<function ...>`.
        let Some(open_end_rel) = text[func_start..].find('>') else {
            break;
        };
        let open_end = func_start + open_end_rel;

        // Matching `</function>` closing this block.
        let body_start = open_end + 1;
        let Some(close_rel) = text[body_start..].find("</function>") else {
            break;
        };
        let func_end = body_start + close_rel + "</function>".len();

        let open_tag = &text[func_start..=open_end];
        let body = &text[body_start..body_start + close_rel];

        spans.push((func_start, func_end));

        // A `<function>` without a name is unusable — drop the span from content
        // but don't emit a tool call for it.
        if let Some(name) = extract_xml_attr(open_tag, "name") {
            tool_calls.push(ToolCall {
                name,
                id: Uuid::new_v4().to_string(),
                arguments: Value::Object(parse_hermes_params(body)),
                result: None,
                round: None,
            });
        }

        cursor = func_end;
    }

    if tool_calls.is_empty() {
        return None;
    }

    // Rebuild content by removing every matched `<function>...</function>` span.
    let mut content = String::with_capacity(text.len());
    let mut prev = 0usize;
    for (start, end) in &spans {
        content.push_str(&text[prev..*start]);
        prev = *end;
    }
    content.push_str(&text[prev..]);

    Some(Ok((content.trim().to_string(), tool_calls)))
}

/// Extract the value of a `name="value"` style attribute from an XML/HTML-ish
/// opening tag. Returns `None` when the attribute is absent.
fn extract_xml_attr(tag: &str, attr: &str) -> Option<String> {
    let needle = format!("{attr}=\"");
    let start = tag.find(&needle)? + needle.len();
    let rest = &tag[start..];
    let end = rest.find('"')?;
    Some(rest[..end].to_string())
}

/// Parse every `<param name="key">value</param>` entry from a `<function>` body
/// into a JSON object. Self-closing `<param name="key"/>` maps to an empty string.
fn parse_hermes_params(body: &str) -> serde_json::Map<String, Value> {
    let mut args = serde_json::Map::new();
    let mut cursor = 0usize;

    while cursor < body.len() {
        let Some(rel) = body[cursor..].find("<param") else {
            break;
        };
        let p_start = cursor + rel;

        let Some(tag_end_rel) = body[p_start..].find('>') else {
            break;
        };
        let tag_end = p_start + tag_end_rel;
        let tag = &body[p_start..=tag_end];

        let Some(name) = extract_xml_attr(tag, "name") else {
            cursor = tag_end + 1;
            continue;
        };

        if tag.trim_end().ends_with("/>") {
            args.insert(name, Value::String(String::new()));
            cursor = tag_end + 1;
            continue;
        }

        let val_start = tag_end + 1;
        if let Some(close_rel) = body[val_start..].find("</param>") {
            let value = body[val_start..val_start + close_rel].trim().to_string();
            args.insert(name, Value::String(value));
            cursor = val_start + close_rel + "</param>".len();
        } else {
            cursor = tag_end + 1;
        }
    }

    args
}

/// Parse a single <invoke> element from XML.
fn parse_invoke_element(invoke_section: &str) -> Option<ToolCall> {
    let name_start = invoke_section.find("name=\"")?;
    let name_section = &invoke_section[name_start + 6..];
    let name_end = name_section.find('"')?;
    let tool_name = &name_section[..name_end];

    // Extract parameters
    let mut arguments = serde_json::Map::new();
    let mut search_start = 0;

    while search_start < invoke_section.len() {
        if let Some(param_start) = invoke_section[search_start..].find("<parameter") {
            let absolute_param_start = search_start + param_start;

            // Find end of parameter tag
            let tag_end = invoke_section[absolute_param_start..].find('>')?;
            let absolute_tag_end = absolute_param_start + tag_end;
            let tag_section = &invoke_section[absolute_param_start..=absolute_tag_end];
            let is_self_closing = tag_section.trim_end().ends_with("/>");

            // Extract parameter name
            let param_name = if let Some(n_start) = tag_section.find("name=\"") {
                let n_section = &tag_section[n_start + 6..];
                if let Some(n_end) = n_section.find('"') {
                    n_section[..n_end].to_string()
                } else {
                    search_start = absolute_param_start + "<parameter".len();
                    continue;
                }
            } else {
                search_start = absolute_param_start + "<parameter".len();
                continue;
            };

            // Extract parameter value
            if let Some(v_start) = tag_section.find("value=\"") {
                let v_section = &tag_section[v_start + 7..];
                if let Some(v_end) = v_section.find('"') {
                    arguments.insert(param_name, Value::String(v_section[..v_end].to_string()));
                }
                search_start = absolute_tag_end + 1;
            } else if !is_self_closing {
                // Content format: <parameter name="key">value</parameter>
                let content_start = absolute_tag_end + 1;
                if let Some(close_end) = invoke_section[content_start..].find("</parameter>") {
                    let value = invoke_section[content_start..content_start + close_end]
                        .trim()
                        .to_string();
                    arguments.insert(param_name, Value::String(value));
                    search_start = content_start + close_end + "</parameter>".len();
                } else {
                    search_start = absolute_param_start + "<parameter".len();
                }
            } else {
                search_start = absolute_tag_end + 1;
            }
        } else {
            break;
        }
    }

    Some(ToolCall {
        name: tool_name.to_string(),
        id: Uuid::new_v4().to_string(), // XML format doesn't have IDs
        arguments: Value::Object(arguments),
        result: None,
        round: None,
    })
}

/// A JSON object shaped like a tool call: a string `name`/`tool`/`function`
/// PLUS an `arguments`/`params`/`parameters` field. Data objects — a device
/// row `{"id","name","online"}`, a push target `{"name","url"}` — carry
/// "name" but no arguments; they are ANSWERS, not calls (same over-broad
/// pattern-match family as the 2026-10-20 narration incident).
fn is_tool_call_shaped(value: &Value) -> bool {
    let obj = match value.as_object() {
        Some(o) => o,
        None => return false,
    };
    let named = obj
        .get("name")
        .or_else(|| obj.get("tool"))
        .or_else(|| obj.get("function"))
        .and_then(Value::as_str)
        .is_some_and(|s| !s.trim().is_empty());
    let has_args = obj.contains_key("arguments")
        || obj.contains_key("params")
        || obj.contains_key("parameters");
    named && has_args
}

/// Byte offset just past the bracket that closes the one at `start`.
/// STRING-AWARE: a bracket inside a JSON string argument — `ls foo[1].txt`,
/// a regex, or `grep 'a]b'` — must not close the span. Mirrors the scanners
/// in [`try_parse_json_array`] and the streaming detector (`tool_detect.rs`)
/// which were fixed for the same class; this cleanup pass was the remaining
/// non-string-aware copy. `None` when the span never balances.
fn matching_close(text: &str, start: usize, open: char, close: char) -> Option<usize> {
    let mut depth = 0usize;
    let mut in_string = false;
    let mut escaped = false;
    for (i, c) in text[start..].char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        if in_string {
            if c == '\\' {
                escaped = true;
            } else if c == '"' {
                in_string = false;
            }
            continue;
        }
        if c == '"' {
            in_string = true;
        } else if c == open {
            depth += 1;
        } else if c == close {
            depth = depth.saturating_sub(1);
            if depth == 0 {
                return Some(start + i + close.len_utf8());
            }
        }
    }
    None
}

/// Remove tool call markers from response for memory storage.
pub fn remove_tool_calls_from_response(response: &str) -> String {
    let mut result = response.to_string();

    // Remove ```json ... ``` code blocks that contain tool call JSON
    result = code_block_array_re().replace_all(&result, "").to_string();

    // Also remove ```json ... ``` with single object tool calls
    result = code_block_obj_re().replace_all(&result, "").to_string();

    // Remove JSON array format. Scan-advance: an EARLIER span that parses
    // but isn't a tool call is data ("trend: [1,2,3]") and must not blind
    // the pass to a LATER real call array — the same first-'['-anchor
    // disease the detector's scan-advance fix addressed (see tool_detect).
    let mut search_from = 0usize;
    while let Some(rel) = result[search_from..].find('[') {
        let start = search_from + rel;

        let Some(end) = matching_close(&result, start, '[', ']') else {
            // No balanced close in the remainder — nothing further can close.
            break;
        };

        let json_str = &result[start..end];
        // A span INSIDE a ``` code fence is display-formatted content: the
        // regex pass above already handles fenced tool-call JSON (it now
        // requires "arguments"), so a fenced name-only array here is DATA
        // the model formatted for the user (device list, widget list) —
        // keep it. Unfenced name-only arrays keep the legacy strip.
        let inside_fence = result[..start].matches("```").count() % 2 == 1;
        let is_call_array = !inside_fence
            && serde_json::from_str::<Vec<Value>>(json_str)
                .ok()
                .map(|array| {
                    array
                        .iter()
                        .any(|v| v.get("name").is_some() || v.get("tool").is_some())
                })
                .unwrap_or(false);

        if is_call_array {
            result.replace_range(start..end, "");
            // Bytes before `start` are untouched, so `search_from` stays valid.
        } else {
            search_from = end;
        }
    }

    // Remove JSON object format
    while let Some(start) = result.find('{') {
        // Guard: only strip a bare object tool call when it leads the content
        // (only whitespace before it). Code-block objects were already removed
        // by code_block_obj_re above; any other {...} here is data quoted in
        // prose (e.g. a push target {"name":..,"url":..} echoed in a summary),
        // which must be preserved — stripping it truncated answers to fragments.
        if !result[..start].trim().is_empty() {
            break;
        }

        let Some(end) = matching_close(&result, start, '{', '}') else {
            break;
        };

        let json_str = &result[start..end];
        if let Ok(value) = serde_json::from_str::<Value>(json_str) {
            // Tool-call SHAPED only (name AND arguments — see
            // [`is_tool_call_shaped`]). A leading {"name","url"} data
            // object with no arguments is an answer, not a call: the old
            // name-only check deleted it and left an empty reply.
            if is_tool_call_shaped(&value) {
                result.replace_range(start..end, "");
                continue;
            }
        }
        break;
    }

    // Remove XML formats (<tool_calls>...</tool_calls> and <tool_call>...</tool_call>)
    while let Some(start) = result.find("<tool_calls>") {
        if let Some(rel_end) = result[start..].find("</tool_calls>") {
            let end = start + rel_end;
            result.replace_range(start..end + "</tool_calls>".len(), "");
            continue;
        }
        break;
    }
    while let Some(start) = result.find("<tool_call>") {
        if let Some(rel_end) = result[start..].find("</tool_call>") {
            let end = start + rel_end;
            result.replace_range(start..end + "</tool_call>".len(), "");
            continue;
        }
        break;
    }

    result.trim().to_string()
}

/// Detect "degenerate" model output: a response whose every non-blank line is a
/// markdown code-fence marker (` ``` `, optionally followed by a language tag like
/// ` ```json `) with no actual prose content anywhere.
///
/// DeepSeek-class models occasionally emit just ` ``` ` (or an empty ` ```\n``` `
/// pair) as their entire final answer when they intend to format a summary but
/// stop immediately after the fence opener. Left alone this produces a useless
/// empty reply that tanks `response_quality` and `language_adherence` scores.
///
/// Returns `true` when the response carries no surfaceable content, so callers
/// can trigger their existing empty-response recovery (e.g. retry without
/// thinking). Safe for normal responses: any non-fence line (prose, JSON,
/// code body) makes this return `false`.
pub fn is_degenerate_fence_only_output(content: &str) -> bool {
    let trimmed = content.trim();
    if trimmed.is_empty() {
        return true;
    }
    let mut saw_fence = false;
    for line in trimmed.lines() {
        let lt = line.trim();
        if lt.is_empty() {
            continue;
        }
        if let Some(after) = lt.strip_prefix("```") {
            // A fence marker is "```" optionally followed by a language tag
            // consisting solely of [A-Za-z0-9-+_].
            if after.is_empty()
                || after
                    .chars()
                    .all(|c| c.is_alphanumeric() || c == '-' || c == '+' || c == '_')
            {
                saw_fence = true;
                continue;
            }
        }
        // Any other non-blank line means the response has real content.
        return false;
    }
    saw_fence
}

/// True when `content` carries no user-facing value as a final chat reply:
/// empty/whitespace, fence-only output (see [`is_degenerate_fence_only_output`]),
/// or a bare EMPTY JSON array/object (`[]` / `{}`).
///
/// The `[]` shape is what a small model emits when the narration nudge
/// demands "output the tool calls as a JSON array" but no tool is actually
/// needed — it complies literally with an empty array, and
/// [`remove_tool_calls_from_response`] lets it through (an empty array
/// contains no name/tool objects to strip). Left alone it becomes the
/// persisted final answer (live 2026-10-20: a complete 920-byte answer was
/// replaced by a 2-char `[]`). A NON-empty array stays legitimate — the user
/// may have asked for JSON data.
pub fn is_degenerate_final_output(content: &str) -> bool {
    let trimmed = content.trim();
    if is_degenerate_fence_only_output(trimmed) {
        return true;
    }
    match serde_json::from_str::<serde_json::Value>(trimmed) {
        Ok(v) => match v {
            serde_json::Value::Array(a) => a.is_empty(),
            serde_json::Value::Object(o) => {
                o.is_empty()
                    || o.contains_key("_new_operation")
                    || (o.get("command").and_then(|v| v.as_str()).is_some()
                        && o.keys().all(|k| {
                            matches!(
                                k.as_str(),
                                "command"
                                    | "description"
                                    | "timeout"
                                    | "background"
                                    | "stdin"
                                    | "workdir"
                                    | "_new_operation"
                            )
                        }))
            }
            // A literal `null` reply is as empty as an empty string.
            serde_json::Value::Null => true,
            _ => false,
        },
        Err(_) => false,
    }
}

/// True when a reply leaks pseudo tool-call lines such as
/// `[call] [tool] shell(command="...")` or `[Called tools: ...]`
/// instead of producing a genuine user-facing answer.
pub fn contains_pseudo_tool_call_leak(content: &str) -> bool {
    let trimmed = content.trim();
    if trimmed
        .to_ascii_lowercase()
        .starts_with("in a previous turn i called ")
    {
        return true;
    }
    if (trimmed.starts_with("（思考中）") || trimmed.starts_with("(思考中)"))
        && !trimmed.contains("\n\n")
    {
        return true;
    }
    content.lines().any(|line| {
        let mut t = line.trim_start();
        while let Some(bullet) = t.strip_prefix("- ").or_else(|| t.strip_prefix("* ")) {
            t = bullet.trim_start();
        }
        let lower = t.to_ascii_lowercase();
        if lower.starts_with("[called tools:") {
            return true;
        }
        if !(lower.starts_with("[call]") || lower.starts_with("[tool]")) {
            return false;
        }
        // Strip stacked `[call]` / `[tool]` markers and look for `tool_ident(`
        // with no whitespace before `(` (avoiding false positives on prose like
        // `[tool] python3 (3.11.4) ok` or `[call] timeout (30s)`).
        let mut rest = t;
        loop {
            let trimmed = rest.trim_start();
            let low = trimmed.to_ascii_lowercase();
            if low.starts_with("[call]") || low.starts_with("[tool]") {
                rest = &trimmed[6..];
            } else {
                rest = trimmed;
                break;
            }
        }
        let Some(open_idx) = rest.find('(') else {
            return false;
        };
        if open_idx == 0 {
            return false;
        }
        let ident = &rest[..open_idx];
        if !ident
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
        {
            return false;
        }
        let after_paren = &rest[open_idx + 1..];
        after_paren.contains(')') || after_paren.contains('=')
    })
}

/// Targeted guidance when the LLM hallucinates a tool name that doesn't exist.
///
/// LLMs trained on many agent frameworks often invent a `message`/`notify`/`alert`
/// tool, or try to call a neomind CLI *domain* (`device`, `dashboard`, ...) as if
/// it were a standalone tool. Rather than returning a bare "not found", redirect
/// them to the real mechanism (`shell` → `neomind <domain> ...`) so they
/// self-correct next round. Returns None for names with no specific hint
/// (caller falls back to listing the actually-available tools).
pub fn hallucinated_tool_hint(tool_name: &str) -> Option<String> {
    let lower = tool_name.to_lowercase();
    // 1. Message/alert family — give the exact send syntax (most common hallucination).
    if matches!(
        lower.as_str(),
        "message"
            | "notify"
            | "notification"
            | "alert"
            | "send_message"
            | "send_notification"
            | "send_alert"
    ) {
        return Some(format!(
            " There is NO `{}` tool. To send notifications or alerts, use the `shell` tool with: \
             `neomind message send --title \"<title>\" --body \"<body>\" --severity \
             <info|warning|error|critical>`.",
            tool_name
        ));
    }
    // 2. neomind CLI domains used as tool names — redirect to shell.
    //    (Reuses the canonical domain list `CLI_DOMAINS` to stay in sync.)
    if crate::types::CLI_DOMAINS.contains(&lower.as_str()) {
        return Some(format!(
            " There is NO `{}` tool — `{}` is a neomind CLI domain. Use the `shell` tool: \
             `neomind {} <action>` (e.g. `neomind {} list`, or `neomind {} --help` for all actions).",
            tool_name, tool_name, lower, lower, lower
        ));
    }
    // 3. A full `neomind <...>` command emitted as a tool name. Small/weak models
    //    do this when they can't map intent -> shell(command=...): they emit the
    //    whole command (e.g. "neomind device list") as the tool name with empty
    //    args, get NotFound, and loop. Redirect verbatim so they recover in one
    //    round instead of looping.
    if lower.trim_start().starts_with("neomind ") {
        let cmd = tool_name.trim();
        return Some(format!(
            " There is NO `{}` tool — that is a shell command. Re-issue it via the `shell` tool \
             with arguments {{\"command\": \"{cmd}\"}}.",
            tool_name
        ));
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    // ---- qwen3_coder XML (LFM3 native protocol) ----

    #[test]
    fn qwen_coder_parses_the_lfm3_card_sample() {
        // Verbatim shape from the LiquidAI LFM3 tool-calling docs.
        let text = "Let me check the weather.\n<tool_call>\n<function=get_weather>\n<parameter=city>\nParis\n</parameter>\n</function>\n</tool_call>";
        let (content, calls) = parse_tool_calls(text).expect("parses");
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].name, "get_weather");
        assert_eq!(calls[0].arguments["city"], "Paris");
        assert_eq!(content, "Let me check the weather.");
    }

    #[test]
    fn qwen_coder_parses_multiple_calls_and_inline_values() {
        let text = "<tool_call>\n<function=a>\n<parameter=x>1</parameter>\n<parameter=y>two words</parameter>\n</function>\n</tool_call>\nmiddle\n<tool_call>\n<function=b>\n<parameter=z>\nmulti\nline\n</parameter>\n</function>\n</tool_call>";
        let (content, calls) = parse_tool_calls(text).expect("parses");
        assert_eq!(calls.len(), 2);
        assert_eq!(calls[0].name, "a");
        assert_eq!(calls[0].arguments["x"], "1");
        assert_eq!(calls[0].arguments["y"], "two words");
        assert_eq!(calls[1].name, "b");
        assert_eq!(calls[1].arguments["z"], "multi\nline");
        assert!(content.contains("middle"));
        assert!(!content.contains("<tool_call>"));
    }

    #[test]
    fn hermes_quoted_attr_format_still_parses_after_the_new_arm() {
        // The Hermes shape keys on name="..." — the qwen_coder arm must NOT
        // claim it (fast path is singular <tool_call> only).
        let text = "<function name=\"get_weather\"><param name=\"city\">Paris</param></function>";
        let (_, calls) = parse_tool_calls(text).expect("parses");
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].name, "get_weather");
        assert_eq!(calls[0].arguments["city"], "Paris");
    }

    #[test]
    fn plural_tool_calls_xml_still_parses_after_the_new_arm() {
        let text = "<tool_calls><invoke name=\"t\"><parameter name=\"k\">v</parameter></invoke></tool_calls>";
        let (_, calls) = parse_tool_calls(text).expect("parses");
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].name, "t");
    }

    #[test]
    fn plain_text_never_yields_qwen_coder_calls() {
        let (_, calls) =
            parse_tool_calls("Just talking about <function=x> shapes.").expect("parses");
        assert!(calls.is_empty());
    }

    #[test]
    fn test_degenerate_fence_only_single_marker() {
        assert!(is_degenerate_fence_only_output("```"));
        assert!(is_degenerate_fence_only_output("  ```\n"));
        assert!(is_degenerate_fence_only_output("\n```  "));
    }

    #[test]
    fn test_degenerate_fence_only_empty_pair() {
        assert!(is_degenerate_fence_only_output("```\n```"));
        assert!(is_degenerate_fence_only_output("```\n\n```"));
        assert!(is_degenerate_fence_only_output("```json\n```"));
    }

    #[test]
    fn test_degenerate_fence_only_with_language_tags() {
        assert!(is_degenerate_fence_only_output("```python\n```bash"));
        assert!(is_degenerate_fence_only_output("```json"));
    }

    #[test]
    fn test_degenerate_not_triggered_for_real_content() {
        // Prose anywhere → not degenerate.
        assert!(!is_degenerate_fence_only_output(
            "Done. The file is 45 bytes."
        ));
        // Code fence WITH body content → not degenerate.
        assert!(!is_degenerate_fence_only_output("```json\n{\"a\": 1}\n```"));
        assert!(!is_degenerate_fence_only_output(
            "Here is the result:\n```json\n{\"a\": 1}\n```"
        ));
        // Prose wrapping a fence → not degenerate.
        assert!(!is_degenerate_fence_only_output(
            "Summary:\n```\nsome output\n```\nThat's it."
        ));
        // Empty input is the only overlap — treated as degenerate so recovery runs.
        assert!(is_degenerate_fence_only_output(""));
        assert!(is_degenerate_fence_only_output("   \n  "));
    }

    #[test]
    fn test_degenerate_final_empty_json_containers() {
        // The narration-nudge `[]` failure (live 2026-10-20).
        assert!(is_degenerate_final_output("[]"));
        assert!(is_degenerate_final_output("  []  "));
        assert!(is_degenerate_final_output("[\n]"));
        assert!(is_degenerate_final_output("{}"));
        assert!(is_degenerate_final_output("null"));
        // Empty / fence-only supersets still caught.
        assert!(is_degenerate_final_output(""));
        assert!(is_degenerate_final_output("```"));
        assert!(is_degenerate_final_output("```json\n```"));
    }

    #[test]
    fn test_degenerate_final_not_triggered_for_real_content() {
        // A non-empty array is a legitimate data answer ("give me the list as JSON").
        assert!(!is_degenerate_final_output(
            r#"[{"id":"demo-001","online":true}]"#
        ));
        assert!(!is_degenerate_final_output(r#"{"status":"ok"}"#));
        assert!(!is_degenerate_final_output("设备在线，温度 23.5°C。"));
        assert!(!is_degenerate_final_output("null pointer? No — prose."));
        // Prose that merely CONTAINS brackets/braces is not a bare container.
        assert!(!is_degenerate_final_output(
            "Result: [] (no devices matched) — done."
        ));
    }

    #[test]
    fn test_parse_json_array_with_id() {
        let text =
            r#"[{"id": "call_abc123", "name": "list_devices", "arguments": {"type": "sensor"}}]"#;
        let (content, calls) = parse_tool_calls(text).unwrap();

        assert!(content.is_empty());
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].name, "list_devices");
        assert_eq!(calls[0].id, "call_abc123"); // ID preserved!
        assert_eq!(calls[0].arguments["type"], "sensor");
    }

    #[test]
    fn test_parse_json_array_without_id() {
        let text = r#"[{"name": "list_devices", "arguments": {}}]"#;
        let (_content, calls) = parse_tool_calls(text).unwrap();

        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].name, "list_devices");
        // ID should be generated (UUID format)
        assert!(!calls[0].id.is_empty());
    }

    #[test]
    fn test_parse_json_object_with_id() {
        let text =
            r#"{"id": "call_xyz", "name": "query_data", "arguments": {"device": "sensor1"}}"#;
        let (_content, calls) = parse_tool_calls(text).unwrap();

        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].id, "call_xyz"); // ID preserved!
    }

    #[test]
    fn test_parse_multiple_tool_calls() {
        let text =
            r#"[{"id": "call_1", "name": "list_devices"}, {"id": "call_2", "name": "list_rules"}]"#;
        let (_, calls) = parse_tool_calls(text).unwrap();

        assert_eq!(calls.len(), 2);
        assert_eq!(calls[0].id, "call_1");
        assert_eq!(calls[1].id, "call_2");
    }

    #[test]
    fn test_parse_xml_fallback() {
        let text = r#"<tool_calls><invoke name="device.query"><parameter name="device_id">sensor1</parameter></invoke></tool_calls>"#;
        let (_content, calls) = parse_tool_calls(text).unwrap();

        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].name, "device.query");
        assert_eq!(calls[0].arguments["device_id"], "sensor1");
        // XML format generates UUID
        assert!(!calls[0].id.is_empty());
    }

    #[test]
    fn test_parse_hermes_function_format() {
        // Hermes-style tool call, emitted as *text* by Hermes-finetuned models
        // (e.g. MiniCPM5-1B-Agentic-Tooluse) when the model writes the call into
        // content instead of producing structured `tool_calls`. Without a parser
        // for this format the call is shown to the user as plain text.
        let text = r#"<function name="get_weather_by_city_zone"><param name="city_zone">US</param></function>"#;
        let (content, calls) = parse_tool_calls(text).unwrap();

        assert!(
            content.is_empty(),
            "no leading prose → content should be empty, got: {content:?}"
        );
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].name, "get_weather_by_city_zone");
        assert_eq!(calls[0].arguments["city_zone"], "US");
        // Hermes text format carries no tool id → a UUID must be generated.
        assert!(!calls[0].id.is_empty());
    }

    #[test]
    fn test_parse_hermes_multiple_params() {
        let text = r#"<function name="set_thermostat"><param name="device_id">living-room</param><param name="temperature">22</param><param name="unit">celsius</param></function>"#;
        let (_content, calls) = parse_tool_calls(text).unwrap();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].name, "set_thermostat");
        assert_eq!(calls[0].arguments["device_id"], "living-room");
        assert_eq!(calls[0].arguments["temperature"], "22");
        assert_eq!(calls[0].arguments["unit"], "celsius");
    }

    #[test]
    fn test_parse_hermes_parallel_functions() {
        // Two sibling <function> blocks = parallel tool calls.
        let text = r#"<function name="get_weather"><param name="city">北京</param></function><function name="get_time"><param name="zone">UTC</param></function>"#;
        let (_content, calls) = parse_tool_calls(text).unwrap();
        assert_eq!(calls.len(), 2);
        assert_eq!(calls[0].name, "get_weather");
        assert_eq!(calls[0].arguments["city"], "北京"); // multibyte value
        assert_eq!(calls[1].name, "get_time");
        assert_eq!(calls[1].arguments["zone"], "UTC");
    }

    #[test]
    fn test_parse_pythonic_lfm25_bracket_call() {
        // LFM2.5 native format (rkNN deployments reply in exactly this shape).
        let (content, calls) = parse_tool_calls("[shell(command='neomind device list')]").unwrap();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].name, "shell");
        assert_eq!(calls[0].arguments["command"], "neomind device list");
        assert!(
            content.trim().is_empty(),
            "call span removed, got: {content:?}"
        );
    }

    #[test]
    fn test_parse_pythonic_after_think_block() {
        // Only text after </think> is scanned: planned-but-not-made calls in
        // the reasoning must not become phantom invokes.
        let text = "<think>I could call shell(command='X') here.\n</think>[shell(command='neomind device list')]";
        let (_content, calls) = parse_tool_calls(text).unwrap();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].arguments["command"], "neomind device list");
    }

    #[test]
    fn test_parse_pythonic_multiple_and_multibyte() {
        let text = "[device_data(device_id='sensor_01'), shell(command='neomind 规则 列表')]";
        let (_content, calls) = parse_tool_calls(text).unwrap();
        assert_eq!(calls.len(), 2);
        assert_eq!(calls[0].name, "device_data");
        assert_eq!(calls[0].arguments["device_id"], "sensor_01");
        assert_eq!(calls[1].arguments["command"], "neomind 规则 列表");
    }

    #[test]
    fn test_parse_pythonic_ignores_prose_without_keyword_args() {
        // `f(x)` with no key= inside must not be mistaken for a tool call.
        let (content, calls) = parse_tool_calls("The result is max(a, b) in general.").unwrap();
        assert!(calls.is_empty());
        assert!(content.contains("max(a, b)"));
    }

    #[test]
    fn test_parse_hermes_preserves_surrounding_text_and_trims_values() {
        let text = "Let me check the weather.\n<function name=\"get_weather\"><param name=\"city\">  北京  </param></function>\nDone.";
        let (content, calls) = parse_tool_calls(text).unwrap();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].name, "get_weather");
        assert_eq!(calls[0].arguments["city"], "北京"); // value trimmed
        assert!(
            content.contains("Let me check the weather."),
            "leading prose must survive as content, got: {content:?}"
        );
        assert!(
            content.contains("Done."),
            "trailing prose must survive as content, got: {content:?}"
        );
        assert!(
            !content.contains("<function"),
            "function span must be stripped from content, got: {content:?}"
        );
    }

    #[test]
    fn test_parse_hermes_no_params() {
        // Real emission from MiniCPM5-1B-Agentic in NeoMind chat (2026-07-24):
        // user asked "今天是什么日子？", model wrote a parameter-less call as text.
        let text = r#"<function name="get_datetime"></function>"#;
        let (content, calls) = parse_tool_calls(text).unwrap();
        assert!(content.is_empty(), "got: {content:?}");
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].name, "get_datetime");
        assert!(
            calls[0].arguments.as_object().unwrap().is_empty(),
            "no <param> → empty arguments object"
        );
        assert!(!calls[0].id.is_empty());
    }

    #[test]
    fn test_json_priority_over_xml() {
        // When both formats exist, JSON should be parsed first
        let text = r#"[{"id": "call_json", "name": "list_devices"}]<tool_calls><invoke name="list_rules"></invoke></tool_calls>"#;
        let (_, calls) = parse_tool_calls(text).unwrap();

        // Should parse JSON, not XML
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].id, "call_json");
        assert_eq!(calls[0].name, "list_devices");
    }

    #[test]
    fn test_parse_tool_calls_no_tools() {
        let text = "Hello, how can I help you today?";
        let (content, calls) = parse_tool_calls(text).unwrap();

        assert_eq!(content, text);
        assert_eq!(calls.len(), 0);
    }

    #[test]
    fn test_parse_with_content() {
        let text = r#"Let me check. [{"id": "call_1", "name": "list_devices"}]"#;
        let (content, calls) = parse_tool_calls(text).unwrap();

        assert_eq!(content, "Let me check.");
        assert_eq!(calls.len(), 1);
    }

    #[test]
    fn test_parse_does_not_steal_quoted_json_object_in_prose() {
        // Regression (eval qwen4b-en push-observability, 2026-08-03): a model
        // summary that quotes a data object carrying a "name" field (here a
        // push target echoed from a tool result) must NOT be parsed as a tool
        // call — doing so stole the object and truncated the answer to `":`.
        let text = "Here are the delivery logs:\n\
            {\"name\": \"obs-target\", \"type\": \"webhook\", \"url\": \"https://example.com/obs\"}\n\
            No deliveries yet.";
        let (content, calls) = parse_tool_calls(text).unwrap();
        assert!(
            calls.is_empty(),
            "quoted data object must not be parsed as a tool call"
        );
        assert_eq!(content, text, "content must be preserved verbatim");
    }

    #[test]
    fn test_parse_does_not_steal_deeply_nested_quoted_object() {
        // Same class: a config/payload object quoted inside a longer summary,
        // where the leading `{` is not the first non-whitespace token.
        let text = "Payload sent: {\"name\": \"event\", \"value\": 42, \"meta\": {\"ok\": true}} — delivered.";
        let (content, calls) = parse_tool_calls(text).unwrap();
        assert!(calls.is_empty());
        assert_eq!(content, text);
    }

    #[test]
    fn test_remove_tool_calls_preserves_quoted_object_in_prose() {
        let text = "Logs for {\"name\": \"obs-target\", \"type\": \"webhook\"} show 0 deliveries.";
        let cleaned = remove_tool_calls_from_response(text);
        assert_eq!(
            cleaned, text,
            "quoted data object in prose must not be stripped"
        );
    }

    #[test]
    fn test_parse_leading_bare_json_object_still_parses() {
        // Sanity: the "object must lead" guard must not break a genuine
        // bare-object tool call emitted as the whole response.
        let text = "{\"name\": \"list_devices\", \"arguments\": {\"type\": \"sensor\"}}";
        let (_content, calls) = parse_tool_calls(text).unwrap();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].name, "list_devices");
        assert_eq!(calls[0].arguments["type"], "sensor");
    }

    #[test]
    fn test_remove_tool_calls_strips_leading_bare_object() {
        // Sanity: a leading bare-object tool call IS still stripped.
        let text = "{\"name\": \"list_devices\", \"arguments\": {}}";
        let cleaned = remove_tool_calls_from_response(text);
        assert_eq!(cleaned, "");
    }

    #[test]
    fn test_remove_tool_calls() {
        let response = r#"Checking... [{"id": "call_1", "name": "test"}] done"#;
        let cleaned = remove_tool_calls_from_response(response);

        assert!(cleaned.contains("Checking..."));
        assert!(cleaned.contains("done"));
        assert!(!cleaned.contains("call_1"));
    }

    /// Same over-broad-match family as the 2026-10-20 narration incident: a
    /// fenced DATA array (device list) carries "name" fields but no
    /// "arguments" — the old name-only patterns deleted the whole block from
    /// the reply.
    #[test]
    fn fenced_data_array_with_name_fields_is_preserved() {
        let reply = "设备列表：\n```json\n[{\"id\":\"demo-001\",\"name\":\"Demo\",\"online\":true}]\n```\n以上共 1 台。";
        let cleaned = remove_tool_calls_from_response(reply);
        assert!(
            cleaned.contains("demo-001"),
            "fenced device-list data must survive cleanup: {cleaned}"
        );
        assert!(cleaned.contains("以上共 1 台"));
    }

    /// A leading data OBJECT without arguments is an answer, not a call.
    #[test]
    fn leading_name_only_object_is_data_not_stripped() {
        let reply = "{\"name\":\"obs-target\",\"url\":\"https://example.com/hook\"}";
        let cleaned = remove_tool_calls_from_response(reply);
        assert_eq!(cleaned, reply, "data object with no arguments must survive");
    }

    /// An early DATA array must not blind the pass to a later real call
    /// array (scan-advance, mirroring the detector fix in tool_detect).
    #[test]
    fn early_data_array_does_not_block_later_tool_call_strip() {
        let reply = "趋势 [1, 2, 3]，现在调用：[{\"name\":\"echo\",\"arguments\":{}}]";
        let cleaned = remove_tool_calls_from_response(reply);
        assert!(
            cleaned.contains("[1, 2, 3]"),
            "data array preserved: {cleaned}"
        );
        assert!(!cleaned.contains("echo"), "later real call array stripped");
    }

    /// Real call arrays (name + arguments) still stripped, fenced and bare.
    #[test]
    fn fenced_and_bare_call_arrays_still_stripped() {
        let fenced =
            "调用如下：\n```json\n[{\"name\":\"shell\",\"arguments\":{\"command\":\"ls\"}}]\n```";
        assert!(!remove_tool_calls_from_response(fenced).contains("shell"));
        let bare = "好的。[{\"name\":\"shell\",\"arguments\":{\"command\":\"ls\"}}]";
        assert!(!remove_tool_calls_from_response(bare).contains("shell"));
    }

    /// String-aware span matching in the CLEANUP pass: an UNBALANCED bracket
    /// inside a string argument (`grep 'a]b'`) used to close the span early,
    /// fail the JSON parse, and leak the whole call as visible text.
    #[test]
    fn cleanup_span_ignores_brackets_inside_string_arguments() {
        let reply = r#"运行 [{"name":"shell","arguments":{"command":"grep 'a]b' f"}}] 完成"#;
        let cleaned = remove_tool_calls_from_response(reply);
        assert!(
            !cleaned.contains("shell"),
            "call must be stripped: {cleaned}"
        );
        assert!(cleaned.contains("完成"));
        // Same for a brace inside a string in the leading-object form.
        let obj = r#"{"name":"shell","arguments":{"command":"awk '{print $1}' f"}}"#;
        assert_eq!(remove_tool_calls_from_response(obj), "");
    }
}

#[cfg(test)]
mod string_aware_tests {
    use super::*;

    #[test]
    fn json_array_tool_call_with_bracket_in_string_arg() {
        // The detector is string-aware; the parser used not to be — a `]`
        // inside a string argument broke the balance and the extracted call
        // was silently swallowed.
        let text = r#"[{"name": "shell", "arguments": {"command": "ls foo[1].txt"}}]"#;
        let (_content, calls) = parse_tool_calls(text).expect("parse ok");
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].name, "shell");
    }

    #[test]
    fn json_object_tool_call_with_brace_in_string_arg() {
        let text = r#"{"name": "file_edit", "arguments": {"old_string": "fn main() {", "new_string": "fn main() {}"}}"#;
        let (_content, calls) = parse_tool_calls(text).expect("parse ok");
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].name, "file_edit");
    }

    #[test]
    fn xml_arg_key_arg_value_tool_call_parsed_and_stripped() {
        let text = "我将核实后台脚本当前状态。<tool_call>task<arg_key>action</arg_key><arg_value>wait</arg_value><arg_key>task_id</arg_key><arg_value>t1</arg_value><arg_key>wait_seconds</arg_key><arg_value>30</arg_value></tool_call>";
        let (content, calls) = parse_tool_calls(text).expect("parse arg_key xml");
        assert_eq!(content, "我将核实后台脚本当前状态。");
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].name, "task");
        assert_eq!(calls[0].arguments["action"], "wait");
        assert_eq!(calls[0].arguments["task_id"], "t1");
        assert_eq!(calls[0].arguments["wait_seconds"], 30);

        let cleaned = remove_tool_calls_from_response(text);
        assert_eq!(cleaned, "我将核实后台脚本当前状态。");
    }

    #[test]
    fn xml_arg_key_parallel_calls_and_multiline_values() {
        let text = "<tool_call>file_write<arg_key>path</arg_key><arg_value>/tmp/a.py</arg_value><arg_key>content</arg_key><arg_value>print(1)\nprint(2)</arg_value></tool_call>\n<tool_call>task<arg_key>action</arg_key><arg_value>stop</arg_value><arg_key>task_id</arg_key><arg_value>t1</arg_value></tool_call>";
        let (content, calls) = parse_tool_calls(text).expect("parallel arg_key calls");
        assert_eq!(content, "");
        assert_eq!(calls.len(), 2);
        assert_eq!(calls[0].name, "file_write");
        assert_eq!(calls[0].arguments["content"], "print(1)\nprint(2)");
        assert_eq!(calls[1].name, "task");
        assert_eq!(calls[1].arguments["action"], "stop");
    }

    #[test]
    fn contains_pseudo_tool_call_leak_flags_imitated_call_lines_only() {
        assert!(contains_pseudo_tool_call_leak(
            "I'll diagnose the failure.\n[call] [tool] shell(command=\"ls -la\")"
        ));
        assert!(contains_pseudo_tool_call_leak(
            "I'll check it now.\n- [CALL] shell(command=\"a\nb\")"
        ));
        assert!(contains_pseudo_tool_call_leak(
            "[Called tools: shell(cmd: ls)]"
        ));
        assert!(!contains_pseudo_tool_call_leak(
            "[tool] python3 (3.11.4) ok\n[call] timeout (30s)"
        ));
        assert!(!contains_pseudo_tool_call_leak(
            "扫描已完成，共发现 3 台局域网设备（192.168.1.1）。"
        ));
        assert!(contains_pseudo_tool_call_leak(
            "In a previous turn I called the shell tool with cmd: neomind device list and received: ok."
        ));
        assert!(contains_pseudo_tool_call_leak(
            "（思考中）现有数据缺口：device list 返回 0，需继续核实。"
        ));
        assert!(!contains_pseudo_tool_call_leak(
            "（思考中）已掌握数据。\n\n**1. 结果**\n- 共 40 台设备。"
        ));
    }

    #[test]
    fn is_degenerate_final_output_flags_bare_tool_arg_json_only() {
        assert!(is_degenerate_final_output(
            r#"{"command":"neomind device history cam-01","description":"Fetch telemetry","_new_operation":true}"#
        ));
        assert!(is_degenerate_final_output(
            r#"{"command":"ls -la","timeout":30}"#
        ));
        assert!(!is_degenerate_final_output(r#"{"status":"ok","count":3}"#));
    }

    #[test]
    fn bare_arg_key_without_open_tag_recovers_tool_call_and_skips_fences() {
        let leaked = "调用：\nshell<arg_key>command</arg_key><arg_value>neomind agent control agt_b7863b24 paused</arg_value></tool_call>";
        let (content, calls) = parse_tool_calls(leaked).expect("parse bare arg_key");
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].name, "shell");
        assert_eq!(
            calls[0].arguments["command"],
            "neomind agent control agt_b7863b24 paused"
        );
        assert!(!content.contains("<arg_key>"));
        assert!(!content.contains("</tool_call>"));
        assert_eq!(content, "调用：");

        let fenced = "Example:\n```xml\nshell<arg_key>command</arg_key><arg_value>echo hi</arg_value></tool_call>\n```";
        let (f_content, f_calls) = parse_tool_calls(fenced).expect("fenced ignored");
        assert!(f_calls.is_empty());
        assert_eq!(f_content, fenced);
    }
}

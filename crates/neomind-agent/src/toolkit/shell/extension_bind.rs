use super::argv_normalize::*;
use super::*;

/// NM-240/247: for `extension invoke`, claim the **classify-time** PreparedInvoke
/// (never re-prepare) exclusively from the host-managed [`ExtensionInvokeHostContext`].
/// `strip_host_meta_from_argv` already removes any model-supplied
/// `--prepared-operation-id` tokens before this point, so argv never carries a
/// ticket. Missing/stale → "not executed; resubmit business call".
pub(crate) fn bind_extension_invoke_prepared_token(
    argv: Vec<String>,
) -> std::result::Result<Vec<String>, String> {
    use clap::Parser;
    use neomind_cli_ops::dispatch::commands::{Args, Command, ExtensionCommand};

    let host = neomind_cli_ops::dispatch::peek_extension_invoke_host_context();
    let host_op = host.as_ref().and_then(|h| h.prepared_operation_id.clone());
    let ticket_stripped = host
        .as_ref()
        .map(|h| h.ticket_stripped_without_restore)
        .unwrap_or(false);
    let host_params = host.and_then(|h| h.structured_params);

    let Some(op_id) = host_op else {
        let parsed = match Args::try_parse_from(argv.iter()) {
            Ok(a) => a,
            Err(_) => return Ok(argv),
        };
        return match parsed.command {
            Command::Extension {
                extension_cmd:
                    ExtensionCommand::Invoke {
                        extension_id,
                        command,
                        params,
                        ..
                    },
            } => {
                let tip = extension_invoke_params_retry_tip();
                let params_unparseable = match params.as_deref() {
                    Some(s) => serde_json::from_str::<serde_json::Value>(s).is_err(),
                    None => false,
                };
                if params_unparseable {
                    tracing::warn!(
                        extension_id = %extension_id,
                        command = %command,
                        stage = "shell_bind",
                        "PreparedInvoke missing — invoke --params is not valid JSON"
                    );
                    return Err(format!(
                        "could not parse invoke params for '{extension_id}/{command}' — {tip}"
                    ));
                }
                if ticket_stripped {
                    tracing::warn!(
                        extension_id = %extension_id,
                        command = %command,
                        stage = "shell_bind",
                        "PreparedInvoke missing at Shell bind — host ticket was present then                          stripped at execute canonicalize without restore"
                    );
                    Err(format!(
                        "PreparedInvoke missing for '{extension_id}/{command}' — not executed;                          host ticket was stripped at execute canonicalize without restore.                          Resubmit the business call (command + params). Do not invent                          prepared-operation tickets."
                    ))
                } else {
                    tracing::warn!(
                        extension_id = %extension_id,
                        command = %command,
                        stage = "shell_bind",
                        "PreparedInvoke missing at Shell bind — host context had no ticket                          (never minted at classify)"
                    );
                    Err(format!(
                        "PreparedInvoke missing for '{extension_id}/{command}' — not executed;                          no ticket was minted at classify. Resubmit the business call                          (prefer shell `params` object). Do not invent prepared-operation tickets. {tip}"
                    ))
                }
            }
            _ => Ok(argv),
        };
    };
    tracing::debug!(
        prepared_operation_id = %op_id,
        stage = "shell_bind",
        "claiming PreparedInvoke for Shell → HTTP consume"
    );

    // Ownership check: prefer host structured params, else argv --params.
    let ownership = (|| {
        let parsed = Args::try_parse_from(argv.iter()).ok()?;
        let Command::Extension {
            extension_cmd:
                ExtensionCommand::Invoke {
                    extension_id,
                    command,
                    params,
                    params_file,
                    ..
                },
        } = parsed.command
        else {
            return None;
        };
        let raw = if let Some(v) = host_params.clone() {
            if v.is_null() {
                serde_json::json!({})
            } else {
                v
            }
        } else if let Some(path) = params_file.as_ref() {
            let text = std::fs::read_to_string(path).ok()?;
            serde_json::from_str(text.trim()).ok()?
        } else {
            match params.as_deref() {
                None => serde_json::json!({}),
                Some(s) => serde_json::from_str(s).ok()?,
            }
        };
        Some((extension_id, command, raw))
    })();

    match ownership {
        Some((ext_id, command, raw)) => {
            neomind_core::extension::claim_prepared_for_dispatch(&op_id, &ext_id, &command, &raw)
                .map_err(|e| {
                format!(
                    "PreparedInvoke stale or unbound ('{op_id}'): {e} — not executed; \
                         resubmit the business call (command + params). Do not invent \
                         or reuse prepared-operation tickets."
                )
            })?;
        }
        None => {
            neomind_core::extension::claim_prepared_by_id(&op_id).map_err(|e| {
                format!(
                    "PreparedInvoke stale or unbound ('{op_id}'): {e} — not executed; \
                     resubmit the business call (command + params). Do not invent \
                     or reuse prepared-operation tickets."
                )
            })?;
        }
    }
    Ok(argv)
}

/// Reject when shell `params` conflicts with the command's primary JSON flag
/// (`--params`/`--set`/`--components`/`--ids`/`--body`/`--input`/`--config`),
/// or when `params` has the wrong JSON container kind (object vs array).
pub fn validate_extension_params_sources(args: &Value) -> std::result::Result<(), String> {
    let Some(params_val) = args.get("params") else {
        return Ok(());
    };
    if params_val.is_null() {
        return Ok(());
    }
    if !params_val.is_object() && !params_val.is_array() {
        return Err(
            "shell params must be a JSON object or array (primary JSON payload for --params/--set/--components/--ids/--body/--input/--config)"
                .into(),
        );
    }
    let cmd = args
        .get("command")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim();
    if cmd.is_empty() {
        return Ok(());
    }
    let argv = tokenize_neomind_command(cmd).map_err(|e| e.to_string())?;
    let argv = normalize_leaked_shell_params_flags(strip_host_meta_from_argv(argv));
    let Some(spec) = neomind_cli_ops::json_arg::primary_json_spec(&argv) else {
        // Structured params with no known primary flag — ignore (legacy callers).
        return Ok(());
    };
    if spec.flag != "--params" && params_val.as_object().is_some_and(|m| m.is_empty()) {
        // LLMs often emit harmless `"params": {}` alongside CLI fast-path flags
        // (e.g. `neomind rule update <id> --trigger-device ...`); treat as no-op.
        return Ok(());
    }
    if let Some(contract) = neomind_cli_ops::json_arg::find_domain_command_contract_for_argv(&argv)
    {
        let normalized_payload = if contract.domain == "dashboard"
            && matches!(contract.action, "add-components" | "create" | "update")
        {
            extract_components_array_owned(params_val)
        } else if contract.domain == "dashboard" && contract.action == "update-component" {
            extract_set_object_owned(params_val)
        } else {
            None
        };
        contract.validate_primary_json(normalized_payload.as_ref().unwrap_or(params_val))?;
    }
    match spec.kind {
        neomind_cli_ops::json_arg::ExpectedJsonKind::Object if !params_val.is_object() => {
            return Err(format!(
                "shell params for `{}` must be a JSON object",
                spec.flag
            ));
        }
        neomind_cli_ops::json_arg::ExpectedJsonKind::Array if !params_val.is_array() => {
            let wrapped_components_or_single = spec.flag == "--components"
                && (extract_components_array_owned(params_val).is_some()
                    || params_val.as_object().is_some_and(|o| {
                        o.get("type")
                            .or_else(|| o.get("component_type"))
                            .or_else(|| o.get("componentType"))
                            .and_then(|v| v.as_str())
                            .is_some_and(|s| !s.trim().is_empty())
                    }));
            let wrapped_ids_array = spec.flag == "--ids" && extract_ids_array(params_val).is_some();
            if !wrapped_components_or_single && !wrapped_ids_array {
                return Err(format!(
                    "shell params for `{}` must be a JSON array",
                    spec.flag
                ));
            }
        }
        _ => {}
    }
    let flag = spec.flag;
    let file_flag = format!("{flag}-file");
    let accepts_params_alias = flag == "--components" || flag == "--set";
    let has_conflict_flag = |t: &str| {
        t == flag
            || t == file_flag
            || t.starts_with(&format!("{flag}="))
            || t.starts_with(&format!("{file_flag}="))
            || (accepts_params_alias && (t == "--params" || t.starts_with("--params=")))
    };
    if argv.iter().any(|a| has_conflict_flag(a)) {
        // When both `params` and `--params` carry identical JSON (common with
        // smaller models that mirror the flag), or when CLI holds an empty
        // `[]`/`{}` placeholder alongside non-empty `params`, allow and resolve
        // in `inject_structured_json_argv`. Differing non-empty payloads and
        // `*-file` conflicts remain rejected.
        let has_file = argv
            .iter()
            .any(|a| a == &file_flag || a.starts_with(&format!("{file_flag}=")));
        if !has_file {
            let flag_names: &[&str] = if accepts_params_alias {
                &[flag, "--params"]
            } else {
                &[flag]
            };
            if let Some(raw_cli) = extract_cli_flag_value(&argv, flag_names)
                && let Ok(cli_val) = neomind_cli_ops::json_arg::parse_json_arg(raw_cli)
            {
                let is_empty_cli_placeholder =
                    cli_val == serde_json::json!([]) || cli_val == serde_json::json!({});
                let non_empty_params = !params_val.as_object().is_some_and(|m| m.is_empty())
                    && !params_val.as_array().is_some_and(|a| a.is_empty());
                let identical = (is_empty_cli_placeholder && non_empty_params)
                    || if flag == "--components" {
                        matches!(
                            (
                                extract_components_array_owned(&cli_val),
                                extract_components_array_owned(params_val)
                            ),
                            (Some(a), Some(b)) if a == b
                        )
                    } else if flag == "--ids" {
                        matches!(
                            (extract_ids_array(&cli_val), extract_ids_array(params_val)),
                            (Some(a), Some(b)) if a == b
                        )
                    } else if flag == "--set" {
                        matches!(
                            (
                                extract_set_object_owned(&cli_val),
                                extract_set_object_owned(params_val)
                            ),
                            (Some(a), Some(b)) if a == b
                        )
                    } else {
                        cli_val == *params_val
                    };
                if identical {
                    return Ok(());
                }
            }
        }
        return Err(format!(
            "conflict: pass JSON via shell `params` OR `{flag}` in command — not both. Preferred: omit `{flag}` from `command` and pass the JSON payload in shell `params` only."
        ));
    }
    Ok(())
}

pub(super) fn parse_dot_param_scalar(raw: &str) -> Value {
    let trimmed = raw.trim();
    if trimmed == "true" {
        return Value::Bool(true);
    }
    if trimmed == "false" {
        return Value::Bool(false);
    }
    if ((trimmed.starts_with('{') && trimmed.ends_with('}'))
        || (trimmed.starts_with('[') && trimmed.ends_with(']')))
        && let Ok(v) = neomind_cli_ops::json_arg::parse_json_arg(trimmed)
    {
        return v;
    }
    if !trimmed.is_empty() && !trimmed.chars().any(|c| c.is_whitespace()) && !trimmed.contains('/')
    {
        if let Ok(n) = trimmed.parse::<i64>() {
            return Value::Number(n.into());
        }
        if let Ok(f) = trimmed.parse::<f64>()
            && let Some(num) = serde_json::Number::from_f64(f)
        {
            return Value::Number(num);
        }
    }
    Value::String(trimmed.to_string())
}

pub(super) fn quote_argv_for_shell_command(argv: &[String]) -> String {
    argv.iter()
        .map(|tok| {
            if tok.is_empty() || tok.chars().any(|c| c.is_whitespace() || c == '"') {
                format!("\"{}\"", tok.replace('\\', "\\\\").replace('"', "\\\""))
            } else {
                tok.clone()
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// Normalize `--params.<key>=<val>` (or `--params.<key> <val>`) flags emitted by
/// smaller models on `extension invoke` into canonical `{command, params}`.
/// Preserves unquoted file paths containing spaces (e.g. macOS Application Support).
pub fn normalize_extension_invoke_dot_params(args: &mut Value) -> bool {
    let Some(cmd) = args
        .get("command")
        .and_then(|v| v.as_str())
        .map(str::to_string)
    else {
        return false;
    };
    if !args.get("params").is_none_or(|v| v.is_null()) {
        return false;
    }
    let Ok(argv) = tokenize_neomind_command(cmd.trim()) else {
        return false;
    };
    let is_invoke = matches!(
        neomind_core::command_contract::domain_action_from_argv(&argv),
        Some(("extension", "invoke"))
    );
    if !is_invoke {
        return false;
    }
    if argv.iter().any(|t| {
        t == "--params"
            || t.starts_with("--params=")
            || t == "--params-file"
            || t.starts_with("--params-file=")
    }) {
        return false;
    }
    if !argv.iter().any(|t| t.starts_with("--params.")) {
        return false;
    }

    let mut cleaned_argv = Vec::with_capacity(argv.len());
    let mut base_non_flags = 0usize;
    let mut params_map = serde_json::Map::new();
    let mut i = 0usize;
    while i < argv.len() {
        let tok = &argv[i];
        if let Some(after_dot) = tok.strip_prefix("--params.") {
            let (key, mut val_str) = if let Some((k, v)) = after_dot.split_once('=') {
                (k.trim(), v.to_string())
            } else if i + 1 < argv.len() && !argv[i + 1].starts_with('-') {
                i += 1;
                (after_dot.trim(), argv[i].clone())
            } else {
                return false;
            };
            if key.is_empty() {
                return false;
            }
            while base_non_flags >= 5 && i + 1 < argv.len() && !argv[i + 1].starts_with('-') {
                i += 1;
                if !val_str.is_empty() {
                    val_str.push(' ');
                }
                val_str.push_str(&argv[i]);
            }
            params_map.insert(key.to_string(), parse_dot_param_scalar(&val_str));
            i += 1;
            continue;
        }
        if !tok.starts_with('-') {
            base_non_flags += 1;
        }
        cleaned_argv.push(tok.clone());
        i += 1;
    }

    if params_map.is_empty() {
        return false;
    }

    let parsed = <neomind_cli_ops::dispatch::commands::Args as clap::Parser>::try_parse_from(
        cleaned_argv.iter(),
    );
    let Ok(parsed_args) = parsed else {
        return false;
    };
    if !matches!(
        parsed_args.command,
        neomind_cli_ops::dispatch::commands::Command::Extension {
            extension_cmd: neomind_cli_ops::dispatch::commands::ExtensionCommand::Invoke { .. },
        }
    ) {
        return false;
    }

    if let Some(obj) = args.as_object_mut() {
        obj.insert(
            "command".into(),
            Value::String(quote_argv_for_shell_command(&cleaned_argv)),
        );
        obj.insert("params".into(), Value::Object(params_map));
        true
    } else {
        false
    }
}

pub(super) fn extract_components_array_owned(val: &Value) -> Option<Value> {
    let mut cur = val;
    for _ in 0..4 {
        if cur.is_array() {
            return Some(cur.clone());
        }
        if let Some(s) = cur.as_str()
            && let Ok(parsed) = neomind_cli_ops::json_arg::parse_json_arg(s)
            && parsed.is_array()
        {
            return Some(parsed);
        }
        let obj = cur.as_object()?;
        cur = obj
            .get("components")
            .or_else(|| obj.get("--components"))
            .or_else(|| obj.get("params"))?;
    }
    if cur.is_array() {
        Some(cur.clone())
    } else if let Some(s) = cur.as_str() {
        neomind_cli_ops::json_arg::parse_json_arg(s)
            .ok()
            .filter(|v| v.is_array())
    } else {
        None
    }
}

pub(super) fn extract_set_object_owned(val: &Value) -> Option<Value> {
    const WIDGET_FIELDS: &[&str] = &[
        "data_source",
        "dataSource",
        "title",
        "type",
        "position",
        "config",
        "style",
    ];
    let mut cur = val.clone();
    for _ in 0..4 {
        if let Some(s) = cur.as_str() {
            if let Ok(parsed) = neomind_cli_ops::json_arg::parse_json_arg(s)
                && parsed.is_object()
            {
                cur = parsed;
                continue;
            }
            return None;
        }
        let obj = cur.as_object()?;
        let has_widget_field = WIDGET_FIELDS.iter().any(|k| obj.contains_key(*k));
        let wrapped = obj.get("set").or_else(|| obj.get("--set")).or_else(|| {
            if !has_widget_field {
                obj.get("params")
            } else {
                None
            }
        });
        if let Some(next) = wrapped {
            cur = next.clone();
            continue;
        }
        return Some(cur);
    }
    if cur.is_object() {
        Some(cur)
    } else if let Some(s) = cur.as_str() {
        neomind_cli_ops::json_arg::parse_json_arg(s)
            .ok()
            .filter(|v| v.is_object())
    } else {
        None
    }
}

pub(super) fn extract_ids_array(val: &Value) -> Option<&Value> {
    if val.is_array() {
        return Some(val);
    }
    val.as_object()
        .and_then(|o| o.get("ids").filter(|v| v.is_array()))
}

pub(super) fn extract_cli_flag_value<'a>(argv: &'a [String], names: &[&str]) -> Option<&'a str> {
    let mut idx = 0;
    while idx < argv.len() {
        let tok = argv[idx].as_str();
        for name in names {
            if tok == *name {
                return argv.get(idx + 1).map(String::as_str);
            }
            if let Some(rest) = tok.strip_prefix(name).and_then(|r| r.strip_prefix('=')) {
                return Some(rest);
            }
        }
        idx += 1;
    }
    None
}

pub(super) fn strip_cli_flag_occurrences(argv: Vec<String>, names: &[&str]) -> Vec<String> {
    let mut cleaned = Vec::with_capacity(argv.len());
    let mut i = 0;
    while i < argv.len() {
        let tok = argv[i].as_str();
        if names.contains(&tok) {
            i += 2;
            continue;
        }
        if names
            .iter()
            .any(|n| tok.strip_prefix(n).is_some_and(|r| r.starts_with('=')))
        {
            i += 1;
            continue;
        }
        cleaned.push(argv[i].clone());
        i += 1;
    }
    cleaned
}

pub(super) fn extension_invoke_host_context_from_args(
    args: &Value,
) -> Option<neomind_cli_ops::dispatch::ExtensionInvokeHostContext> {
    let cmd = args.get("command").and_then(|v| v.as_str()).unwrap_or("");
    let is_invoke = cmd.contains("extension invoke") || cmd.contains("extension  invoke");
    let ticket = args
        .get(crate::agent::task_continuity::HOST_PREPARED_OPERATION_ARG)
        .and_then(|v| v.as_str())
        .map(str::to_string);
    let structured = args.get("params").and_then(|v| {
        if v.is_object() || v.is_array() {
            Some(v.clone())
        } else if is_invoke && v.is_null() {
            Some(serde_json::json!({}))
        } else {
            None
        }
    });
    let stripped = args
        .get(crate::agent::task_continuity::HOST_TICKET_STRIPPED_ARG)
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    // Prepared ticket only applies to extension invoke; structured JSON applies
    // to any primary-JSON-flag command.
    if ticket.is_none() && structured.is_none() && !(stripped && is_invoke) {
        return None;
    }
    Some(neomind_cli_ops::dispatch::ExtensionInvokeHostContext {
        // Drop ticket for non-invoke — never leak into unrelated domains.
        prepared_operation_id: if is_invoke { ticket } else { None },
        structured_params: structured,
        ticket_stripped_without_restore: stripped && is_invoke,
    })
}

/// Strip Chat lifecycle / PreparedInvoke tokens from argv before clap.
///
/// Models sometimes append `_new_operation=true` or `--_new_operation` inside
/// the `command` string. Those are tool-schema fields, never CLI flags.
pub(crate) fn strip_host_meta_from_argv(argv: Vec<String>) -> Vec<String> {
    let mut out = Vec::with_capacity(argv.len());
    let mut i = 0;
    while i < argv.len() {
        let tok = argv[i].as_str();
        if is_host_meta_token(tok) {
            i += 1;
            continue;
        }
        if tok == "--prepared-operation-id" {
            i += 1;
            if i < argv.len() {
                i += 1;
            }
            continue;
        }
        if let Some(rest) = tok.strip_prefix("--prepared-operation-id=") {
            let _ = rest;
            i += 1;
            continue;
        }
        out.push(argv[i].clone());
        i += 1;
    }
    out
}

/// Edge 1.7B–4B models occasionally leak the `shell` tool schema's `params`
/// key onto the CLI string (e.g. `neomind device delete pump-A --params `,
/// `neomind rule disable <id> --param name=<id>`, or `neomind rule create --params '{...}'`).
/// Normalize only on tokenized `Vec<String>` execution/classify paths for commands
/// that do NOT natively accept `--params` / `--param`.
pub(crate) fn normalize_leaked_shell_params_flags(argv: Vec<String>) -> Vec<String> {
    let Some((domain, action)) = neomind_core::command_contract::domain_action_from_argv(&argv)
    else {
        return argv;
    };
    // Commands with native `--params` or `--param` flags must never be touched.
    if (domain == "device" && action == "control")
        || (domain == "extension" && action == "invoke")
        || (domain == "message" && matches!(action, "channel-create" | "channel-update"))
    {
        return argv;
    }

    let is_unary_id_action = matches!(
        action,
        "delete"
            | "remove"
            | "enable"
            | "disable"
            | "start"
            | "stop"
            | "pause"
            | "resume"
            | "activate"
            | "get"
            | "show"
            | "channel-delete"
            | "channel-test"
    ) || (domain == "agent" && action == "control");
    // Inspect stripped-global argv starting at `idx = 3` (`neomind <domain> <action> ...`)
    // so global flags like `--json` / `--format json` never shift indices, and `--id <val>`
    // flag values are not mistaken for a positional `<ID>`.
    let core_argv = neomind_cli_ops::json_arg::strip_global_cli_flags(&argv);
    let has_positional_target = {
        let mut idx = 3;
        let mut found = false;
        while idx < core_argv.len() {
            let t = core_argv[idx].as_str();
            if t == "--param" || t == "--params" || t == "--id" {
                idx += if idx + 1 < core_argv.len() && !core_argv[idx + 1].starts_with('-') {
                    2
                } else {
                    1
                };
                continue;
            }
            if !t.starts_with('-') {
                found = true;
                break;
            }
            idx += 1;
        }
        found
    };

    if is_unary_id_action && has_positional_target {
        let mut cleaned = Vec::with_capacity(argv.len());
        let mut idx = 0;
        while idx < argv.len() {
            let t = argv[idx].as_str();
            if t == "--param" || t == "--params" {
                idx += if idx + 1 < argv.len() && !argv[idx + 1].starts_with('-') {
                    2
                } else {
                    1
                };
                continue;
            }
            if t.starts_with("--param=") || t.starts_with("--params=") {
                idx += 1;
                continue;
            }
            cleaned.push(argv[idx].clone());
            idx += 1;
        }
        return cleaned;
    }

    if domain == "dashboard" && action == "snapshot" {
        let is_img_fmt = |val: &str| {
            matches!(
                val.trim().to_ascii_lowercase().as_str(),
                "png"
                    | "jpg"
                    | "jpeg"
                    | "ek410-frame"
                    | "ek410_frame"
                    | "ek410"
                    | "ek410-raw"
                    | "ek410_raw"
                    | "raw4bpp"
            )
        };
        let mut normalized = Vec::with_capacity(argv.len());
        let mut idx = 0;
        while idx < argv.len() {
            let t = argv[idx].as_str();
            if t == "--format" && idx + 1 < argv.len() && is_img_fmt(&argv[idx + 1]) {
                normalized.push("--image-format".to_string());
                normalized.push(argv[idx + 1].clone());
                idx += 2;
                continue;
            }
            if let Some(val) = t.strip_prefix("--format=")
                && is_img_fmt(val)
            {
                normalized.push(format!("--image-format={val}"));
                idx += 1;
                continue;
            }
            normalized.push(argv[idx].clone());
            idx += 1;
        }
        return normalize_trailing_empty_params(normalized);
    }

    normalize_trailing_empty_params(argv)
}

pub(super) fn normalize_trailing_empty_params(argv: Vec<String>) -> Vec<String> {
    let mut cleaned = Vec::with_capacity(argv.len());
    let mut idx = 0;
    while idx < argv.len() {
        let t = argv[idx].as_str();
        // Drop trailing empty `--params` / `--param` or `--params=` with empty value.
        if (t == "--params" || t == "--param")
            && (idx + 1 == argv.len() || argv[idx + 1].trim().is_empty())
        {
            idx += if idx + 1 < argv.len() { 2 } else { 1 };
            continue;
        }
        if t == "--params=" || t == "--param=" {
            idx += 1;
            continue;
        }
        cleaned.push(argv[idx].clone());
        idx += 1;
    }
    cleaned
}

pub(super) fn is_host_meta_token(tok: &str) -> bool {
    matches!(
        tok,
        "_new_operation"
            | "_new_operation=true"
            | "_new_operation=false"
            | "--_new_operation"
            | "--_new_operation=true"
            | "--_new_operation=false"
            | crate::agent::task_continuity::HOST_PREPARED_OPERATION_ARG
            | crate::agent::task_continuity::PREPARED_OPERATION_ARG
    ) || tok.starts_with("_new_operation=")
        || tok.starts_with("--_new_operation=")
        || tok.starts_with(&format!(
            "{}=",
            crate::agent::task_continuity::HOST_PREPARED_OPERATION_ARG
        ))
        || tok.starts_with(&format!(
            "{}=",
            crate::agent::task_continuity::PREPARED_OPERATION_ARG
        ))
}

/// Inject host structured JSON as the command's primary JSON flag argv pair.
pub(super) fn inject_structured_json_argv(
    argv: Vec<String>,
) -> std::result::Result<Vec<String>, String> {
    let host = neomind_cli_ops::dispatch::peek_extension_invoke_host_context();
    let Some(params) = host.and_then(|h| h.structured_params) else {
        return Ok(argv);
    };
    let Some(flag) = neomind_cli_ops::json_arg::primary_json_flag(&argv) else {
        return Ok(argv);
    };
    if flag != "--params" && params.as_object().is_some_and(|m| m.is_empty()) {
        return Ok(argv);
    }
    let payload_str = if flag == "--components" {
        extract_components_array_owned(&params)
            .unwrap_or(params)
            .to_string()
    } else if flag == "--set" {
        extract_set_object_owned(&params)
            .unwrap_or(params)
            .to_string()
    } else {
        params.to_string()
    };
    let file_flag = format!("{flag}-file");
    let accepts_params_alias = flag == "--components" || flag == "--set";
    let has_any_flag = argv.iter().any(|a| {
        a == flag
            || a.as_str() == file_flag
            || a.starts_with(&format!("{flag}="))
            || a.starts_with(&format!("{file_flag}="))
            || (accepts_params_alias && (a == "--params" || a.starts_with("--params=")))
    });
    if has_any_flag {
        // validate_extension_params_sources should have rejected differing flags; keep
        // host params preferred by dropping any duplicate CLI flag pairs before injecting.
        let mut out = if accepts_params_alias {
            strip_cli_flag_occurrences(argv, &[flag, file_flag.as_str(), "--params"])
        } else {
            strip_cli_flag_occurrences(argv, &[flag, file_flag.as_str()])
        };
        out.push(flag.to_string());
        out.push(payload_str);
        return Ok(out);
    }
    let mut out = argv;
    out.push(flag.to_string());
    out.push(payload_str);
    Ok(out)
}

/// Annotate localhost API transport failures so PreferKnown / recovery can
/// distinguish transport from extension business errors (NM-247 / 10:50 weather).
///
/// Kind comes from [`neomind_cli_ops::ApiClient`] prefixes (`http_timeout:` /
/// `http_connect:` / `http_transport:`) when available:
/// - **connect refuse** → not submitted (body not reached)
/// - **timeout / ambiguous send** → result unknown (request may have been
///   accepted; do not claim "not executed" or auto-resend)
pub(super) fn classify_extension_transport_error(msg: &str) -> String {
    let lower = msg.to_lowercase();
    let local = lower.contains("9375")
        || lower.contains("localhost")
        || lower.contains("127.0.0.1")
        || lower.contains("/api/extensions/")
        || lower.starts_with("http_timeout:")
        || lower.starts_with("http_connect:")
        || lower.starts_with("http_transport:");
    if !local {
        return msg.to_string();
    }

    let is_timeout = lower.starts_with("http_timeout:")
        || lower.contains("http_timeout:")
        || ((lower.contains("timed out") || lower.contains("timeout"))
            && !lower.contains("http_connect:"));
    let is_connect = lower.starts_with("http_connect:")
        || lower.contains("http_connect:")
        || lower.contains("connection refused")
        || lower.contains("connect error")
        || lower.contains("failed to connect")
        || lower.contains("dns error");
    let looks_transport = is_timeout
        || is_connect
        || lower.starts_with("http_transport:")
        || lower.contains("error sending request");

    if !looks_transport {
        return msg.to_string();
    }

    if is_connect && !is_timeout {
        format!(
            "transport error (localhost API): {msg}. \
             Stage=transport — connection failed before submit; extension \
             business body was not reached (not submitted). PreferKnown of \
             this failure is not a new execution; retry the business call \
             after the API is reachable."
        )
    } else {
        // Timeout or ambiguous send: request may already have hit the server.
        format!(
            "transport error (localhost API): {msg}. \
             Stage=transport — result unknown (request may already have been \
             submitted; do not assume 'not executed'). PreferKnown of a prior \
             failure is not a new execution. Before `_new_operation`, check \
             ledger / inquire status / re-auth; do not auto-resend on timeout alone."
        )
    }
}

/// Preferred Chat/shell tip when extension invoke `--params` cannot be parsed.
pub(crate) fn extension_invoke_params_retry_tip() -> String {
    let base =
        ShellTool::structured_params_retry_tip("extension", Some("invoke")).unwrap_or_else(|| {
            "use shell `params` object or quoted --params '{\"city\":\"…\"}'. \
             Example shape: {\"command\":\"neomind extension invoke <id> <command>\", \
             \"params\":{\"city\":\"Xiamen\"}}"
                .to_string()
        });
    format!("{base} Do NOT pass business fields as CLI flags (e.g. --image or --params.image=...).")
}

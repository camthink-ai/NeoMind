use super::*;

/// Mutating tools that advertise [`NEW_OPERATION_ARG`] in the LLM schema.
pub const NEW_OPERATION_PROTOCOL_TOOLS: &[&str] = &[
    "shell",
    "run_now",
    "device_command",
    "file_write",
    "file_edit",
    "image_edit",
];

/// Whether tool args request a fresh same-args Operation (model protocol bit).
pub fn wants_new_operation(arguments: &serde_json::Value) -> bool {
    arguments
        .get(NEW_OPERATION_ARG)
        .and_then(|v| v.as_bool())
        .unwrap_or(false)
}

/// Strip the production new-op flag before the tool actually executes.
pub fn strip_new_operation_flag(arguments: &mut serde_json::Value) {
    if let Some(obj) = arguments.as_object_mut() {
        obj.remove(NEW_OPERATION_ARG);
    }
}

/// Inject the discoverable `{NEW_OPERATION_ARG}` boolean into mutating tool
/// schemas so models can find “run again / new execution” without a hidden
/// manual flag. Idempotent.
pub fn inject_new_operation_protocol(defs: &mut [crate::toolkit::tool::ToolDefinition]) {
    let all: std::collections::HashSet<String> = NEW_OPERATION_PROTOCOL_TOOLS
        .iter()
        .map(|s| (*s).to_string())
        .collect();
    inject_new_operation_protocol_filtered(defs, &all);
}

/// Inject `{NEW_OPERATION_ARG}` only into the subset of `NEW_OPERATION_PROTOCOL_TOOLS`
/// present in `active_tools` (registry-level helper; the production LLM
/// request path uses [`inject_new_operation_protocol_for_all_llm_tools`]).
pub fn inject_new_operation_protocol_filtered(
    defs: &mut [crate::toolkit::tool::ToolDefinition],
    active_tools: &std::collections::HashSet<String>,
) {
    if active_tools.is_empty() {
        return;
    }
    let desc = new_operation_arg_description();
    for def in defs.iter_mut() {
        if !NEW_OPERATION_PROTOCOL_TOOLS.contains(&def.name.as_str())
            || !active_tools.contains(def.name.as_str())
        {
            continue;
        }
        inject_new_operation_into_schema(&mut def.parameters, &mut def.description, desc);
    }
}

/// Core-LLM variant of [`inject_new_operation_protocol_filtered`] for an
/// explicit tool subset (kept for callers/tests that need filtered exposure).
pub fn inject_new_operation_protocol_for_llm_tools(
    defs: &mut [neomind_core::llm::backend::ToolDefinition],
    active_tools: &std::collections::HashSet<String>,
) {
    if active_tools.is_empty() {
        return;
    }
    let desc = new_operation_arg_description();
    for def in defs.iter_mut() {
        if !NEW_OPERATION_PROTOCOL_TOOLS.contains(&def.name.as_str())
            || !active_tools.contains(def.name.as_str())
        {
            continue;
        }
        inject_new_operation_into_schema(&mut def.parameters, &mut def.description, desc);
    }
}

/// Core-LLM variant of [`inject_new_operation_protocol`] that statically
/// declares `_new_operation` on every tool in `NEW_OPERATION_PROTOCOL_TOOLS`
/// so outbound `tools` JSON stays byte-identical across clean and post-write
/// rounds (preserving KV-prefix cache) while remaining valid under strict
/// `additionalProperties: false` schemas. Only the parameter is added (no
/// tool-description suffix) to keep the per-request token overhead minimal.
pub fn inject_new_operation_protocol_for_all_llm_tools(
    defs: &mut [neomind_core::llm::backend::ToolDefinition],
) {
    let desc = new_operation_arg_description();
    for def in defs.iter_mut() {
        if !NEW_OPERATION_PROTOCOL_TOOLS.contains(&def.name.as_str()) {
            continue;
        }
        inject_new_operation_param_only(&mut def.parameters, desc);
    }
}

fn new_operation_arg_description() -> &'static str {
    "Optional: set true only to begin a NEW Operation with the same args after a \
     prior terminal result (Succeeded/Failed; after Unknown also requires user \
     confirm re-run). Default false = resume/block; stripped before execution."
}

fn inject_new_operation_param_only(parameters: &mut serde_json::Value, arg_desc: &str) {
    let Some(obj) = parameters.as_object_mut() else {
        return;
    };
    let props = obj
        .entry("properties")
        .or_insert_with(|| serde_json::json!({}));
    let Some(props) = props.as_object_mut() else {
        return;
    };
    props
        .entry(NEW_OPERATION_ARG.to_string())
        .or_insert_with(|| {
            serde_json::json!({
                "type": "boolean",
                "description": arg_desc,
            })
        });
}

fn inject_new_operation_into_schema(
    parameters: &mut serde_json::Value,
    description: &mut String,
    arg_desc: &str,
) {
    let Some(obj) = parameters.as_object_mut() else {
        return;
    };
    let props = obj
        .entry("properties")
        .or_insert_with(|| serde_json::json!({}));
    let Some(props) = props.as_object_mut() else {
        return;
    };
    props
        .entry(NEW_OPERATION_ARG.to_string())
        .or_insert_with(|| {
            serde_json::json!({
                "type": "boolean",
                "description": arg_desc,
            })
        });
    if !description.contains(NEW_OPERATION_ARG) {
        description.push_str(&format!(
            " Lifecycle: optional `{NEW_OPERATION_ARG}` starts a fresh same-args \
             Operation after a known terminal result; after Unknown, user \
             authorization is required."
        ));
    }
}

/// Set `{NEW_OPERATION_ARG}=true` only when the registered tool schema exposes it.
///
/// Tests and hosts must use this (or equivalent schema lookup) instead of
/// injecting the flag as a stand-in for model entry discovery.
pub fn apply_new_operation_from_tool_schema(
    def: &crate::toolkit::tool::ToolDefinition,
    mut args: serde_json::Value,
) -> Result<serde_json::Value, &'static str> {
    let exposed = def
        .parameters
        .get("properties")
        .and_then(|p| p.get(NEW_OPERATION_ARG))
        .is_some();
    if !exposed {
        return Err("tool schema does not expose _new_operation");
    }
    let obj = args
        .as_object_mut()
        .ok_or("arguments must be a JSON object")?;
    obj.insert(NEW_OPERATION_ARG.into(), serde_json::json!(true));
    Ok(args)
}

/// True when `arguments` already look like a mapped shell payload
/// (`{"command":"neomind …"}` ± timeout) — re-running domain inference would
/// misread the command string as a device-control `command` field.
fn already_canonical_shell_args(arguments: &serde_json::Value) -> bool {
    let Some(obj) = arguments.as_object() else {
        return false;
    };
    let Some(cmd) = obj.get("command").and_then(|v| v.as_str()) else {
        return false;
    };
    if !cmd.trim_start().starts_with("neomind ") && !cmd.trim_start().starts_with("neomind\t") {
        return false;
    }
    // Allow only shell-shaped keys (+ lifecycle flag if a caller forgot to strip).
    obj.keys().all(|k| {
        k == "command"
            || k == "timeout"
            || k == "description"
            || k == "working_dir"
            || k == "params"
            || k == NEW_OPERATION_ARG
            || k == HOST_PREPARED_OPERATION_ARG
            || k == PREPARED_OPERATION_ARG
            || k == HOST_ATTACH_ERROR_ARG
            || k == HOST_TICKET_STRIPPED_ARG
    })
}

/// Canonicalize tool args before capability / fingerprint classification.
///
/// - Strips lifecycle-only [`NEW_OPERATION_ARG`] **before** CLI serialization
///   so the flag never becomes `--_new_operation` inside the command string.
/// - Strips host PreparedInvoke carriage ([`HOST_PREPARED_OPERATION_ARG`] /
///   [`PREPARED_OPERATION_ARG`]) so fingerprints stay business-only.
/// - CLI-domain structured calls (`device` / …) map to `neomind …` once.
/// - Idempotent: already-canonical `{command:"neomind …"}` is returned as-is
///   (does not re-enter mapper action inference).
///
/// **Execute path must call [`restore_host_prepared_carriage`] after this** —
/// otherwise Shell loses the classify-time ticket and fails with
/// `PreparedInvoke missing` (NM-247 case-c / 10:50 weather follow-up).
pub fn canonicalize_tool_arguments(
    tool_name: &str,
    arguments: &serde_json::Value,
) -> serde_json::Value {
    let mut cleaned = arguments.clone();
    strip_new_operation_flag(&mut cleaned);
    // Host ticket / attach diagnostics are dispatch-internal — never part of
    // business fingerprint.
    if let Some(obj) = cleaned.as_object_mut() {
        obj.remove(HOST_PREPARED_OPERATION_ARG);
        obj.remove(PREPARED_OPERATION_ARG);
        obj.remove(HOST_ATTACH_ERROR_ARG);
        obj.remove(HOST_TICKET_STRIPPED_ARG);
    }
    let real = crate::tools::resolve_tool_name(tool_name);
    if real == "shell" {
        crate::toolkit::shell::unwrap_nested_shell_json_args(&mut cleaned);
        crate::toolkit::shell::sanitize_leaked_xml_tool_fragments(&mut cleaned);
        // Strip lifecycle/internal flags again in case they were inside the nested JSON.
        strip_new_operation_flag(&mut cleaned);
        if let Some(obj) = cleaned.as_object_mut() {
            obj.remove(HOST_PREPARED_OPERATION_ARG);
            obj.remove(PREPARED_OPERATION_ARG);
            obj.remove(HOST_ATTACH_ERROR_ARG);
            obj.remove(HOST_TICKET_STRIPPED_ARG);
        }
    }
    if real == "shell" && tool_name != "shell" {
        if already_canonical_shell_args(&cleaned) {
            return cleaned;
        }
        crate::tools::mapper::build_cli_command(tool_name, &cleaned).unwrap_or(cleaned)
    } else {
        cleaned
    }
}

/// Re-attach dispatch-internal PreparedInvoke carriage after
/// [`canonicalize_tool_arguments`] (fingerprint-safe strip).
///
/// Stages: attach mints `_host_prepared_operation_id` → write-gate fingerprints
/// without it → execute restores it → Shell host context → claim → HTTP consume.
pub fn restore_host_prepared_carriage(
    original: &serde_json::Value,
    canonicalized: &mut serde_json::Value,
) {
    let Some(src) = original.as_object() else {
        return;
    };
    let Some(dst) = canonicalized.as_object_mut() else {
        return;
    };
    for key in [
        HOST_PREPARED_OPERATION_ARG,
        PREPARED_OPERATION_ARG,
        HOST_ATTACH_ERROR_ARG,
        HOST_TICKET_STRIPPED_ARG,
    ] {
        if let Some(v) = src.get(key)
            && !v.is_null()
        {
            dst.insert(key.to_string(), v.clone());
        }
    }
}

/// Strip host-only PreparedInvoke carriage from args before model-visible
/// history / tool-call persistence (NM-247).
pub fn strip_host_prepared_from_arguments(arguments: &mut serde_json::Value) {
    if let Some(obj) = arguments.as_object_mut() {
        obj.remove(HOST_PREPARED_OPERATION_ARG);
        obj.remove(PREPARED_OPERATION_ARG);
        obj.remove(HOST_ATTACH_ERROR_ARG);
        obj.remove(HOST_TICKET_STRIPPED_ARG);
        if let Some(cmd) = obj.get("command").and_then(|v| v.as_str())
            && let Some(stripped) = strip_prepared_id_from_shell_command(cmd)
        {
            obj.insert("command".into(), serde_json::Value::String(stripped));
        }
    }
}

fn strip_prepared_id_from_shell_command(cmd: &str) -> Option<String> {
    let argv = crate::toolkit::shell::tokenize_neomind_command(cmd.trim()).ok()?;
    let stripped = crate::toolkit::shell::strip_host_meta_from_argv(argv.clone());
    if stripped.len() == argv.len() && stripped == argv {
        return None;
    }
    Some(
        stripped
            .iter()
            .map(|t| posix_quote_token_if_needed(t))
            .collect::<Vec<_>>()
            .join(" "),
    )
}

fn posix_quote_token_if_needed(tok: &str) -> String {
    if tok.is_empty() {
        return "''".to_string();
    }
    let needs_quote = tok.chars().any(|c| {
        c.is_whitespace()
            || matches!(
                c,
                '\'' | '"'
                    | '\\'
                    | '|'
                    | '<'
                    | '>'
                    | '$'
                    | '`'
                    | ';'
                    | '&'
                    | '('
                    | ')'
                    | '*'
                    | '?'
                    | '['
                    | ']'
                    | '{'
                    | '}'
                    | '#'
                    | '~'
            )
    });
    if !needs_quote {
        return tok.to_string();
    }
    format!("'{}'", tok.replace('\'', "'\\''"))
}

/// Classify capability from a **resolved** tool name + already-canonical args.
///
/// Does **not** re-canonicalize — callers must pass shell-shaped args for
/// CLI domains (see [`canonicalize_tool_arguments`]).
pub fn derive_tool_capability_resolved(
    real_tool_name: &str,
    canonical_arguments: &serde_json::Value,
) -> ToolCapability {
    match real_tool_name {
        "shell" => {
            let cmd = canonical_arguments
                .get("command")
                .and_then(|v| v.as_str())
                .unwrap_or("");
            // Platform CLI → parsed command type; other/unknown shell →
            // unknown side-effects. Keyword absence is NOT proven read-only.
            crate::toolkit::shell::classify_shell_capability_with_args(cmd, canonical_arguments)
        }
        "file_read" | "web_search" | "web_fetch" | "vision" | "task" => {
            ToolCapability::read_query()
        }
        // Skill is polymorphic: search/load are RO; create/update/delete
        // mutate persisted skill files — must enter the write gate (a blanket
        // read_query let writes skip it). Missing/unknown action → fail closed.
        "skill" => match canonical_arguments
            .get("action")
            .and_then(|v| v.as_str())
            .unwrap_or("")
        {
            "list" | "search" | "load" => ToolCapability::read_query(),
            "create" | "update" | "delete" => ToolCapability::mutating_write(),
            _ => ToolCapability::mutating_unknown_sensitive(),
        },
        // Memory is polymorphic: most actions write durable facts. Classify
        // by `action` so add/rewrite/replace/remove/create enter the write
        // gate (a blanket read_query let 5/7 actions skip it).
        "memory" => match canonical_arguments
            .get("action")
            .and_then(|v| v.as_str())
            .unwrap_or("")
        {
            "read" | "list" => ToolCapability::read_query(),
            "add" | "rewrite" | "replace" | "remove" | "create" => ToolCapability::mutating_write(),
            // Missing / unknown action: fail closed into the gate.
            _ => ToolCapability::mutating_unknown_sensitive(),
        },
        "file_write" | "file_edit" | "image_edit" | "run_now" | "device_command" => {
            ToolCapability::mutating_write()
        }
        other => {
            // Extension tools (`ext:cmd` / sanitized `ext_cmd`): NM-240 binds
            // Chat write-gate to a real PreparedInvoke (prepare→authorize for
            // RO). Cache-only RO without a prepareable snapshot cannot skip.
            if let Some((ext_id, cmd)) = neomind_core::extension::parse_extension_tool_name(other) {
                // Prefer an already-attached classify-time token (no remint).
                if let Some(op_id) = canonical_arguments
                    .get(PREPARED_OPERATION_ARG)
                    .and_then(|v| v.as_str())
                {
                    if let Some(prep) = neomind_core::extension::peek_prepared_invoke(op_id) {
                        return match prep.contract.effect {
                            neomind_core::extension::CommandEffect::ReadOnly => {
                                ToolCapability::read_query()
                                    .with_prepared_operation_id(Some(op_id.to_string()))
                            }
                            neomind_core::extension::CommandEffect::Mutating => {
                                ToolCapability::mutating_write()
                                    .with_prepared_operation_id(Some(op_id.to_string()))
                            }
                        };
                    }
                    // Stale/missing token → fail closed into the write gate.
                    return ToolCapability::mutating_write();
                }
                let bind = neomind_core::extension::classify_and_bind_chat_invoke(
                    &ext_id,
                    &cmd,
                    canonical_arguments,
                );
                return match bind.effect {
                    neomind_core::extension::CommandEffect::ReadOnly => {
                        ToolCapability::read_query()
                            .with_prepared_operation_id(bind.prepared_operation_id)
                    }
                    neomind_core::extension::CommandEffect::Mutating => {
                        ToolCapability::mutating_write()
                            .with_prepared_operation_id(bind.prepared_operation_id)
                    }
                };
            }
            // Conservative default: unknown tools enter the write gate.
            ToolCapability::mutating_unknown_sensitive()
        }
    }
}

/// NM-240: classify once and attach `prepared_operation_id` to **this** call's
/// arguments so execute claims that exact ticket (no global FIFO by params).
///
/// - `shell` + `extension invoke`: appends `--prepared-operation-id <id>` to
///   the command string when missing.
/// - Extension tools (`ext:cmd`): sets [`PREPARED_OPERATION_ARG`] when missing.
/// - Already attached: peeks the ticket (no remint).
///
/// Returns the capability for write-gate decisions. Call before fingerprint /
/// gate / execute on the stream path.
fn sanitize_attach_arguments(real_tool_name: &str, arguments: &mut serde_json::Value) {
    let Some(obj) = arguments.as_object_mut() else {
        return;
    };
    obj.remove(HOST_ATTACH_ERROR_ARG);
    obj.remove(HOST_TICKET_STRIPPED_ARG);
    let is_shell = real_tool_name == "shell";
    let (allowed_key, forbidden_key) = if is_shell {
        (HOST_PREPARED_OPERATION_ARG, PREPARED_OPERATION_ARG)
    } else {
        (PREPARED_OPERATION_ARG, HOST_PREPARED_OPERATION_ARG)
    };
    obj.remove(forbidden_key);
    let keep = obj
        .get(allowed_key)
        .and_then(|v| v.as_str())
        .is_some_and(|id| neomind_core::extension::peek_prepared_invoke(id).is_some());
    if !keep {
        obj.remove(allowed_key);
    }
    if is_shell
        && let Some(cmd) = obj.get("command").and_then(|v| v.as_str())
        && let Some(stripped) = strip_prepared_id_from_shell_command(cmd)
    {
        obj.insert("command".into(), serde_json::Value::String(stripped));
    }
}

pub fn attach_chat_prepared_invoke(
    tool_name: &str,
    arguments: &mut serde_json::Value,
) -> ToolCapability {
    let real = crate::tools::resolve_tool_name(tool_name);
    sanitize_attach_arguments(real.as_str(), arguments);
    match real.as_str() {
        "shell" => attach_shell_prepared_invoke(arguments),
        other => {
            if let Some((ext_id, cmd)) = neomind_core::extension::parse_extension_tool_name(other) {
                attach_extension_tool_prepared_invoke(&ext_id, &cmd, arguments)
            } else {
                derive_tool_capability_resolved(other, arguments)
            }
        }
    }
}

pub(super) fn attach_shell_prepared_invoke(arguments: &mut serde_json::Value) -> ToolCapability {
    crate::toolkit::shell::normalize_extension_invoke_dot_params(arguments);
    let cmd = arguments
        .get("command")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    if cmd.trim().is_empty()
        || arguments
            .get("task_id")
            .and_then(|v| v.as_str())
            .is_some_and(|s| !s.trim().is_empty())
    {
        return crate::toolkit::shell::classify_shell_capability_with_args(&cmd, arguments);
    }

    // Non-extension shell: strip any spoofed/stale host ticket and classify ordinary CLI call.
    if !shell_cmd_is_extension_invoke(&cmd) {
        if let Some(obj) = arguments.as_object_mut() {
            obj.remove(HOST_PREPARED_OPERATION_ARG);
        }
        return crate::toolkit::shell::classify_shell_capability_with_args(&cmd, arguments);
    }

    // `neomind extension invoke --help` / `-h` (or `neomind --help` forms) are read-only discovery.
    if shell_cmd_has_help_flag(&cmd) {
        if let Some(obj) = arguments.as_object_mut() {
            obj.remove(HOST_PREPARED_OPERATION_ARG);
        }
        return ToolCapability::read_query();
    }

    // Structured params vs --params/--params-file conflict → param error later;
    // fail closed here (no ticket) and surface the conflict cleanly in tool_batch.
    if let Err(msg) = crate::toolkit::shell::validate_extension_params_sources(arguments) {
        tracing::warn!(error = %msg, "extension invoke params conflict at attach");
        if let Some(obj) = arguments.as_object_mut() {
            obj.remove(HOST_PREPARED_OPERATION_ARG);
            obj.insert(HOST_ATTACH_ERROR_ARG.into(), serde_json::Value::String(msg));
        }
        return ToolCapability::mutating_unknown_sensitive();
    }

    // Extension invoke: tokenize and resolve business `(ext_id, command, params)`
    // before validating any pre-existing host ticket.
    let argv = match crate::toolkit::shell::tokenize_neomind_command(cmd.trim()) {
        Ok(a) => a,
        Err(e) => {
            let msg = format!(
                "could not tokenize extension invoke command ({e}) — run ONE bare command with NO pipes (`|`), redirections (`2>&1`, `>`), loops, or `$var`/`$(...)`. Pass JSON via the shell `params` object."
            );
            tracing::warn!(
                error = %e,
                stage = "attach_classify",
                "{msg}"
            );
            if let Some(obj) = arguments.as_object_mut() {
                obj.remove(HOST_PREPARED_OPERATION_ARG);
                obj.insert(HOST_ATTACH_ERROR_ARG.into(), serde_json::Value::String(msg));
            }
            return ToolCapability::mutating_unknown_sensitive();
        }
    };
    let (ext_id, command, raw) = match resolve_extension_invoke_business(arguments, &argv) {
        Some(v) => v,
        None => {
            // NM-302: illegal / unquoted --params used to fall through to
            // classify_shell_capability with no ticket and no WARN — Shell bind
            // then reported a misleading case-c "PreparedInvoke missing".
            let tip = crate::toolkit::shell::extension_invoke_params_retry_tip();
            let msg = format!("could not parse invoke params — {tip}");
            tracing::warn!(
                command = %cmd,
                stage = "attach_classify",
                tip = %tip,
                "extension invoke attach could not resolve business params — no PreparedInvoke ticket minted"
            );
            if let Some(obj) = arguments.as_object_mut() {
                obj.remove(HOST_PREPARED_OPERATION_ARG);
                obj.insert(HOST_ATTACH_ERROR_ARG.into(), serde_json::Value::String(msg));
            }
            return ToolCapability::mutating_unknown_sensitive();
        }
    };

    // NM-247: host ticket already on this dispatch — reuse only if bound to the exact
    // `(ext_id, command, canonical_params)` of this invocation.
    if let Some(op_id) = arguments
        .get(HOST_PREPARED_OPERATION_ARG)
        .and_then(|v| v.as_str())
        .map(str::to_string)
    {
        if let Some(prep) = neomind_core::extension::peek_prepared_invoke(&op_id)
            && prep.target.instance_id == ext_id
            && prep.command == command
            && neomind_core::extension::validate_and_normalize(&prep.contract.input_schema, &raw)
                .is_ok_and(|c| c == prep.canonical_params)
        {
            return match prep.contract.effect {
                neomind_core::extension::CommandEffect::ReadOnly => {
                    ToolCapability::read_query().with_prepared_operation_id(Some(op_id))
                }
                neomind_core::extension::CommandEffect::Mutating => {
                    ToolCapability::mutating_write().with_prepared_operation_id(Some(op_id))
                }
            };
        }
        if let Some(obj) = arguments.as_object_mut() {
            obj.remove(HOST_PREPARED_OPERATION_ARG);
        }
    }

    let bind = neomind_core::extension::classify_and_bind_chat_invoke(&ext_id, &command, &raw);
    if let Some(op_id) = bind.prepared_operation_id.clone() {
        tracing::debug!(
            extension_id = %ext_id,
            command = %command,
            prepared_operation_id = %op_id,
            stage = "attach_classify",
            "minted host PreparedInvoke ticket for shell invoke"
        );
        if let Some(obj) = arguments.as_object_mut() {
            obj.insert(
                HOST_PREPARED_OPERATION_ARG.into(),
                serde_json::Value::String(op_id),
            );
        }
    } else {
        tracing::warn!(
            extension_id = %ext_id,
            command = %command,
            error = ?bind.error,
            stage = "attach_classify",
            "extension invoke classify produced no PreparedInvoke ticket"
        );
        if let Some(err) = bind.error.as_deref()
            && let Some(obj) = arguments.as_object_mut()
        {
            obj.insert(
                HOST_ATTACH_ERROR_ARG.into(),
                serde_json::Value::String(format_extension_bind_attach_error(
                    &ext_id, &command, err, true,
                )),
            );
        }
    }
    match bind.effect {
        neomind_core::extension::CommandEffect::ReadOnly => {
            ToolCapability::read_query().with_prepared_operation_id(bind.prepared_operation_id)
        }
        neomind_core::extension::CommandEffect::Mutating => {
            ToolCapability::mutating_write().with_prepared_operation_id(bind.prepared_operation_id)
        }
    }
}

/// Business (ext, command, params) for classify — prefers shell `params` object.
fn resolve_extension_invoke_business(
    arguments: &serde_json::Value,
    argv: &[String],
) -> Option<(String, String, serde_json::Value)> {
    if let Some(p) = arguments.get("params") {
        if !p.is_object() && !p.is_null() {
            return None;
        }
        let (ext_id, command, _) = parse_extension_invoke_argv(argv)?;
        let raw = if p.is_null() {
            serde_json::json!({})
        } else {
            p.clone()
        };
        return Some((ext_id, command, raw));
    }
    parse_extension_invoke_argv(argv)
}

fn attach_extension_tool_prepared_invoke(
    ext_id: &str,
    cmd: &str,
    arguments: &mut serde_json::Value,
) -> ToolCapability {
    if let Some(op_id) = arguments
        .get(PREPARED_OPERATION_ARG)
        .and_then(|v| v.as_str())
        .map(str::to_string)
    {
        let mut clean_args = arguments.clone();
        if let Some(obj) = clean_args.as_object_mut() {
            obj.remove(PREPARED_OPERATION_ARG);
            obj.remove(HOST_PREPARED_OPERATION_ARG);
            obj.remove(HOST_ATTACH_ERROR_ARG);
            obj.remove(HOST_TICKET_STRIPPED_ARG);
        }
        if let Some(prep) = neomind_core::extension::peek_prepared_invoke(&op_id)
            && prep.target.instance_id == ext_id
            && prep.command == cmd
            && neomind_core::extension::validate_and_normalize(
                &prep.contract.input_schema,
                &clean_args,
            )
            .is_ok_and(|c| c == prep.canonical_params)
        {
            return match prep.contract.effect {
                neomind_core::extension::CommandEffect::ReadOnly => {
                    ToolCapability::read_query().with_prepared_operation_id(Some(op_id))
                }
                neomind_core::extension::CommandEffect::Mutating => {
                    ToolCapability::mutating_write().with_prepared_operation_id(Some(op_id))
                }
            };
        }
        if let Some(obj) = arguments.as_object_mut() {
            obj.remove(PREPARED_OPERATION_ARG);
        }
    }
    let bind = neomind_core::extension::classify_and_bind_chat_invoke(ext_id, cmd, arguments);
    if let Some(op_id) = &bind.prepared_operation_id
        && let Some(obj) = arguments.as_object_mut()
    {
        obj.insert(
            PREPARED_OPERATION_ARG.into(),
            serde_json::Value::String(op_id.clone()),
        );
    } else if let Some(err) = bind.error.as_deref()
        && let Some(obj) = arguments.as_object_mut()
    {
        obj.insert(
            HOST_ATTACH_ERROR_ARG.into(),
            serde_json::Value::String(format_extension_bind_attach_error(ext_id, cmd, err, false)),
        );
    }
    match bind.effect {
        neomind_core::extension::CommandEffect::ReadOnly => {
            ToolCapability::read_query().with_prepared_operation_id(bind.prepared_operation_id)
        }
        neomind_core::extension::CommandEffect::Mutating => {
            ToolCapability::mutating_write().with_prepared_operation_id(bind.prepared_operation_id)
        }
    }
}

fn format_extension_bind_attach_error(
    ext_id: &str,
    command: &str,
    err: &str,
    is_shell: bool,
) -> String {
    if err.starts_with("no prepareable snapshot")
        || err.starts_with("no active capability generation")
    {
        format!(
            "extension '{ext_id}' is not installed or not loaded ({err}). Run `neomind extension list` to inspect available extensions; do not retry invoking an unavailable extension."
        )
    } else if err.starts_with("authorization failed")
        || err.starts_with("stale prepareable snapshot")
        || err.starts_with("stale capability generation")
    {
        format!(
            "extension '{ext_id}' was reloaded while preparing '{command}' ({err}). Retry the call once."
        )
    } else if err.contains("poisoned") {
        format!(
            "extension '{ext_id}' capability store state was unavailable while preparing '{command}' ({err}). Retry or reload the extension."
        )
    } else if err.starts_with("command ") && err.contains("not in prepareable catalog") {
        format!(
            "extension '{ext_id}' has no command '{command}' ({err}). Run `neomind extension commands {ext_id}` to inspect available commands."
        )
    } else if is_shell {
        format!(
            "extension invoke '{ext_id}/{command}' rejected: {err}. Pass required fields via shell `params` object (run `neomind extension commands {ext_id}` to inspect the schema)."
        )
    } else {
        format!("extension invoke '{ext_id}/{command}' rejected: {err}.")
    }
}

fn scan_shell_tokens_with_quoted(cmd: &str) -> Vec<(String, bool)> {
    let mut toks = Vec::new();
    let mut cur = String::new();
    let mut in_tok = false;
    let mut was_quoted = false;
    let mut in_single = false;
    let mut in_double = false;
    let mut escaped = false;
    for ch in cmd.chars() {
        if escaped {
            cur.push(ch);
            in_tok = true;
            escaped = false;
            continue;
        }
        if ch == '\\' && !in_single {
            escaped = true;
            in_tok = true;
            continue;
        }
        if ch == '\'' && !in_double {
            in_single = !in_single;
            in_tok = true;
            was_quoted = true;
            continue;
        }
        if ch == '"' && !in_single {
            in_double = !in_double;
            in_tok = true;
            was_quoted = true;
            continue;
        }
        if !in_single && !in_double && ch.is_whitespace() {
            if in_tok {
                toks.push((std::mem::take(&mut cur), was_quoted));
                in_tok = false;
                was_quoted = false;
            }
            continue;
        }
        cur.push(ch);
        in_tok = true;
    }
    if in_tok {
        toks.push((cur, was_quoted));
    }
    toks
}

fn scan_unquoted_shell_tokens(cmd: &str) -> Vec<String> {
    scan_shell_tokens_with_quoted(cmd)
        .into_iter()
        .map(|(t, _)| t)
        .collect()
}

fn shell_cmd_has_help_flag(cmd: &str) -> bool {
    if crate::toolkit::shell::exec::has_unquoted_shell_chain_or_redirect(cmd) {
        return false;
    }
    let toks = scan_shell_tokens_with_quoted(cmd);
    let mut i = 0usize;
    while i < toks.len() {
        let (ref tok, quoted) = toks[i];
        if !quoted {
            if tok == "--" {
                break;
            }
            if matches!(tok.as_str(), "--help" | "-h") {
                return true;
            }
            if matches!(
                tok.as_str(),
                "--format"
                    | "-f"
                    | "--url"
                    | "--api-base"
                    | "--api-key"
                    | "--token"
                    | "--timeout"
                    | "--params"
                    | "-p"
                    | "--params-file"
                    | "--prepared-operation-id"
            ) {
                i += 2;
                continue;
            }
        }
        i += 1;
    }
    false
}

pub(crate) fn shell_cmd_is_extension_invoke(cmd: &str) -> bool {
    let toks = scan_unquoted_shell_tokens(cmd);
    let Some(first) = toks.first() else {
        return false;
    };
    let bin = first.rsplit('/').next().unwrap_or(first.as_str());
    if !bin.eq_ignore_ascii_case("neomind") {
        return false;
    }
    let mut i = 1usize;
    while i < toks.len() {
        let tok = toks[i].as_str();
        if matches!(
            tok,
            "--json" | "--verbose" | "-v" | "--quiet" | "-q" | "--no-color" | "--help" | "-h"
        ) || tok.starts_with("--format=")
            || tok.starts_with("--url=")
            || tok.starts_with("--api-base=")
            || tok.starts_with("--api-key=")
            || tok.starts_with("--token=")
            || tok.starts_with("--timeout=")
        {
            i += 1;
            continue;
        }
        if matches!(
            tok,
            "--format" | "-f" | "--url" | "--api-base" | "--api-key" | "--token" | "--timeout"
        ) {
            i += 2;
            continue;
        }
        break;
    }
    toks.get(i).map(String::as_str) == Some("extension")
        && toks.get(i + 1).map(String::as_str) == Some("invoke")
}

fn parse_extension_invoke_argv(argv: &[String]) -> Option<(String, String, serde_json::Value)> {
    use clap::Parser;
    use neomind_cli_ops::dispatch::commands::{Args, Command, ExtensionCommand};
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
    let raw = if let Some(path) = params_file.as_ref() {
        let text = std::fs::read_to_string(path).ok()?;
        serde_json::from_str(text.trim()).ok()?
    } else {
        match params.as_deref() {
            None => serde_json::json!({}),
            Some(s) => neomind_cli_ops::json_arg::parse_json_arg(s).ok()?,
        }
    };
    Some((extension_id, command, raw))
}

/// Derive [`ToolCapability`] from tool name + args (CLI mutation when shell).
///
/// Classifies from the **canonical** executable call (see
/// [`canonicalize_tool_arguments`]). Missing / empty shell command is **not**
/// proven read-only.
pub fn derive_tool_capability(tool_name: &str, arguments: &serde_json::Value) -> ToolCapability {
    let real = crate::tools::resolve_tool_name(tool_name);
    let canonical = canonicalize_tool_arguments(tool_name, arguments);
    derive_tool_capability_resolved(real.as_str(), &canonical)
}

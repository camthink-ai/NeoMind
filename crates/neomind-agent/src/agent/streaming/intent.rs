/// Structured delivery status returned by `device control` API / CLI responses.
///
/// Mirrors `neomind_devices::service::CommandDelivery` JSON encoding:
/// - `{"adapter_accepted": {"adapters": N}}` (object)
/// - `"extension_accepted"` (string)
/// - `"device_acknowledged"` (string)
/// - `"physical_effect_verified"` (string, reserved)
#[cfg(test)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum CommandDeliveryState {
    AdapterAccepted { adapters: u32 },
    ExtensionAccepted,
    DeviceAcknowledged,
    PhysicalEffectVerified,
}

/// Parsed structured delivery receipt extracted from a tool result payload.
#[cfg(test)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct CommandDeliveryReceipt {
    pub device_id: Option<String>,
    pub command: Option<String>,
    pub delivery: CommandDeliveryState,
    pub delivery_note: Option<String>,
}

#[cfg(test)]
fn parse_delivery_value(val: &serde_json::Value) -> Option<CommandDeliveryState> {
    match val {
        serde_json::Value::String(s) => match s.as_str() {
            "extension_accepted" => Some(CommandDeliveryState::ExtensionAccepted),
            "device_acknowledged" => Some(CommandDeliveryState::DeviceAcknowledged),
            "physical_effect_verified" => Some(CommandDeliveryState::PhysicalEffectVerified),
            "adapter_accepted" => Some(CommandDeliveryState::AdapterAccepted { adapters: 1 }),
            _ => None,
        },
        serde_json::Value::Object(map) => {
            if let Some(inner) = map.get("adapter_accepted") {
                let adapters = inner
                    .get("adapters")
                    .and_then(|v| v.as_u64())
                    .map(|n| n as u32)
                    .unwrap_or(1);
                return Some(CommandDeliveryState::AdapterAccepted { adapters });
            }
            None
        }
        _ => None,
    }
}

#[cfg(test)]
fn extract_delivery_receipt_from_json(v: &serde_json::Value) -> Option<CommandDeliveryReceipt> {
    let payload = v
        .get("data")
        .filter(|d| d.get("delivery").is_some())
        .or_else(|| v.get("delivery").map(|_| v))?;
    let delivery = parse_delivery_value(payload.get("delivery")?)?;
    let device_id = payload
        .get("device_id")
        .or_else(|| payload.get("id"))
        .and_then(|x| x.as_str())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    let command = payload
        .get("command")
        .and_then(|x| x.as_str())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    let delivery_note = payload
        .get("delivery_note")
        .and_then(|x| x.as_str())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    Some(CommandDeliveryReceipt {
        device_id,
        command,
        delivery,
        delivery_note,
    })
}

/// Parse a `CommandDeliveryReceipt` from a raw tool result string (handling
/// shell wrapper `{"exit_code":0,"stdout":"{...}"}`, API wrapper `{"data":{...}}`,
/// and direct JSON payloads).
#[cfg(test)]
pub(crate) fn parse_command_delivery_from_tool_result(raw: &str) -> Option<CommandDeliveryReceipt> {
    let v: serde_json::Value = serde_json::from_str(raw.trim()).ok()?;
    if let Some(stdout) = v.get("stdout").and_then(|s| s.as_str())
        && let Ok(inner) = serde_json::from_str::<serde_json::Value>(stdout.trim())
        && let Some(receipt) = extract_delivery_receipt_from_json(&inner)
    {
        return Some(receipt);
    }
    extract_delivery_receipt_from_json(&v)
}

/// Mutation command patterns (shared): a shell command containing any of
/// these mutates platform state. Used by the read-only detector AND the
/// turn-end "did any mutation SUCCEED" tracker. Audited against the full
/// live CLI surface: every state-changing subcommand must appear here or
/// its successes go untracked (market-install, push start/stop, llm
/// activate, draft approve/reject, …) — and read-only ones must NOT
/// (`push list` used to match the bare " push" shell pattern, killing
/// dead-end detection for the whole push domain).
#[cfg(test)]
pub(crate) const MUTATION_COMMAND_PATTERNS: &[&str] = &[
    " create",
    " delete",
    " update",
    " control",
    " enable",
    " disable",
    " write-metric",
    " send-message",
    " share",
    " install ",
    " uninstall ",
    " control ",
    " send ",
    " channel-create",
    " channel-update",
    " channel-delete",
    " add-component",
    " remove-component",
    " update-component",
    // Market installs register a component — bare " install " misses them
    // (hyphen prefix). Bounded: market-install takes a required id.
    " market-install ",
    // Lifecycle switches; bounded with a trailing space so filter values
    // ("--status starting", "--filter activated") don't match.
    " start ",
    " stop ",
    " activate ",
    // State changes with no action class of their own (generic): broker
    // subscriptions, agent runs, memory wipes, onboarding draft decisions,
    // extension lifecycle, config setters, retention.
    " subscribe ",
    " unsubscribe ",
    " invoke ",
    " clear-memory ",
    " approve ",
    " reject ",
    " reload ",
    " build ",
    " --set",
    " set-retention",
    // Generic shell-side mutations. NOTE "git push", not " push": the bare
    // form matched the read-only `neomind push list` domain commands.
    " publish",
    "git push",
    " register",
    " import",
];

#[cfg(test)]
fn matched_mutation_patterns(lower: &str) -> Vec<&'static str> {
    let is_neomind_cli = lower.contains("neomind ");
    MUTATION_COMMAND_PATTERNS
        .iter()
        .copied()
        .filter(|&p| (p != " import" || is_neomind_cli) && lower.contains(p))
        .collect()
}

/// Does this shell command look like a mutation?
///
/// Detection is case-insensitive; callers that need a write fingerprint must
/// pass the **original** command (arg values keep their case) to
/// [`mutating_write_fingerprint`], not a lowercased copy.
#[cfg(test)]
pub(crate) fn is_mutation_command(cmd: &str) -> bool {
    let lower = cmd.to_lowercase();
    !matched_mutation_patterns(&lower).is_empty()
}

/// Canonical business fingerprint for ANY tool call (both read-only and mutating).
///
/// **Single source of truth** across the read-only layer (turn reuse,
/// `ToolResultCache`, duplicate-call advisory, no-progress loop detection) and
/// the write layer (`OperationLedger`, `failed_tool_signatures` circuit breaker).
///
/// Normalizes:
/// - strips `_new_operation` / `_host_prepared_operation_id` / `_prepared_operation_id`
/// - maps CLI-domain aliases (`device`, `rule`, …) to canonical `shell`
/// - folds shell structured `params` (object or array) and CLI `--params` /
///   `--set` / `--components` / `--ids` / `--config` into one sorted-key shape
/// - sorts nested JSON object keys via `stable_json_string`
pub(crate) fn canonical_tool_call_fingerprint(
    tool_name: &str,
    arguments: &serde_json::Value,
) -> String {
    let canonical =
        crate::agent::task_continuity::canonicalize_tool_arguments(tool_name, arguments);
    let real = crate::tools::resolve_tool_name(tool_name);
    canonical_tool_call_fingerprint_from_canonical(real.as_str(), &canonical)
}

/// Fingerprint for the per-turn consecutive-failure circuit breaker.
///
/// Same as [`canonical_tool_call_fingerprint`] except shell commands drop
/// high-churn JSON payload flags so models that rewrite the payload while
/// leaving a bad scaffold still accumulate failure-circuit strikes:
/// - `transform create|update`: drop `--code`/`-c` (NM-322 `sr-clear-transform`)
/// - `dashboard create|update|add-components`: drop `--components` (Stage-3
///   `haccp-compliance-deploy` timed out rewriting dashboard component JSON)
///
/// Write-gate PreferKnown fingerprints stay full-argv.
pub(crate) fn failure_circuit_fingerprint(
    tool_name: &str,
    arguments: &serde_json::Value,
) -> String {
    let canonical =
        crate::agent::task_continuity::canonicalize_tool_arguments(tool_name, arguments);
    let real = crate::tools::resolve_tool_name(tool_name);
    if real.as_str() == "shell"
        && let Some(cmd) = canonical.get("command").and_then(|v| v.as_str())
    {
        let trimmed = cmd.trim();
        let base_cmd = if crate::agent::task_continuity::shell_cmd_is_extension_invoke(trimmed) {
            trimmed.to_string()
        } else {
            crate::toolkit::shell::strip_truncation_pipeline_base(trimmed)
                .unwrap_or_else(|| trimmed.to_string())
        };
        let is_neomind_prefixed = base_cmd
            .split_whitespace()
            .next()
            .is_some_and(|w| w.eq_ignore_ascii_case("neomind"));
        if is_neomind_prefixed
            && crate::toolkit::shell::tokenize_neomind_command(&base_cmd).is_err()
        {
            let mut words = base_cmd.split_whitespace();
            let _ = words.next();
            let sanitize = |raw: Option<&str>, fallback: &str| -> String {
                let s: String = raw
                    .unwrap_or("")
                    .chars()
                    .filter(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-')
                    .collect::<String>()
                    .to_ascii_lowercase();
                if s.is_empty() {
                    fallback.to_string()
                } else {
                    s
                }
            };
            let domain = sanitize(words.next(), "cli");
            let action = sanitize(words.next(), "cmd");
            return format!("shell:family:{domain}_{action}_tokenize_err");
        }
        if let Some((stripped, strip_structured_params)) =
            strip_churn_flags_for_failure_circuit(&base_cmd)
        {
            let mut adjusted = canonical.clone();
            if let Some(obj) = adjusted.as_object_mut() {
                obj.insert("command".into(), serde_json::Value::String(stripped));
                if strip_structured_params {
                    obj.remove("params");
                }
            }
            return canonical_tool_call_fingerprint_from_canonical(real.as_str(), &adjusted);
        }
    }
    canonical_tool_call_fingerprint_from_canonical(real.as_str(), &canonical)
}

/// Drop high-churn payload flags from known wedge families. Returns `None`
/// when the command is not in those families (caller keeps the original fp).
fn strip_churn_flags_for_failure_circuit(cmd: &str) -> Option<(String, bool)> {
    let Ok(argv) = crate::toolkit::shell::tokenize_neomind_command(cmd.trim()) else {
        return None;
    };
    let (domain, action) = neomind_cli_ops::json_arg::domain_action_from_argv(&argv)?;
    let flags: &[&str] = match (domain, action) {
        ("transform", "create" | "update") => &["--code", "-c"],
        ("dashboard", "create" | "update" | "add-components") => &["--components"],
        ("extension", "invoke") => &["--params", "-p", "--params-file"],
        _ => return None,
    };
    let mut out = Vec::with_capacity(argv.len());
    let mut i = 0;
    while i < argv.len() {
        let a = argv[i].as_str();
        let mut skip = false;
        for flag in flags {
            if a == *flag {
                i += 2; // skip flag + value (best-effort)
                skip = true;
                break;
            }
            let eq_prefix = format!("{flag}=");
            if a.starts_with(&eq_prefix) {
                i += 1;
                skip = true;
                break;
            }
        }
        if skip {
            continue;
        }
        out.push(argv[i].clone());
        i += 1;
    }
    // Stable token serialization (preserve multi-word arg boundaries).
    let serialized = serde_json::to_string(&out).unwrap_or_else(|_| out.join(" "));
    Some((serialized, flags.contains(&"--params")))
}

/// Back-compat alias used by unit tests.
#[cfg(test)]
fn strip_transform_code_flag_for_failure_circuit(cmd: &str) -> Option<String> {
    strip_churn_flags_for_failure_circuit(cmd)
        .filter(|_| cmd.contains("transform create") || cmd.contains("transform update"))
        .map(|(s, _)| s)
}

fn canonical_tool_call_fingerprint_from_canonical(
    real_tool_name: &str,
    canonical: &serde_json::Value,
) -> String {
    match real_tool_name {
        "shell" => {
            let cmd = canonical
                .get("command")
                .and_then(|v| v.as_str())
                .unwrap_or("");
            let body = shell_command_fingerprint_body(cmd, canonical);
            if !body.is_empty() {
                super::super::task_continuity::write_fingerprint("shell", body.as_str())
            } else if canonical
                .as_object()
                .is_some_and(|m| m.iter().any(|(k, v)| k != "command" && !v.is_null()))
            {
                let args = super::super::task_continuity::stable_json_string(canonical);
                super::super::task_continuity::write_fingerprint("shell", &args)
            } else {
                super::super::task_continuity::write_fingerprint("shell", "<empty>")
            }
        }
        other => {
            let mut for_fp = canonical.clone();
            if let Some(obj) = for_fp.as_object_mut() {
                obj.remove(crate::agent::task_continuity::PREPARED_OPERATION_ARG);
                obj.remove(crate::agent::task_continuity::HOST_PREPARED_OPERATION_ARG);
            }
            let args = super::super::task_continuity::stable_json_string(&for_fp);
            super::super::task_continuity::write_fingerprint(other, &args)
        }
    }
}

/// Fingerprint for a mutating tool call, if this call is a write.
///
/// **Single source of truth:** canonicalize once (lifecycle flag stripped
/// **before** CLI serialize), then
/// [`crate::agent::task_continuity::derive_tool_capability_resolved`] on the
/// resolved tool + canonical args — never re-enter domain action inference.
/// Read-only capability → `None` (never gated). **Any** non-read-only path
/// (proven CLI mutation, unknown shell, unknown extension tool) returns
/// `Some` so the durable write-intent gate cannot be skipped.
///
/// Shell fingerprints keep the original command string (arg values are not
/// lowercased) so `DeviceA` and `devicea` do not collapse into one gate key.
pub(crate) fn mutating_write_fingerprint(
    tool_name: &str,
    arguments: &serde_json::Value,
) -> Option<String> {
    let canonical =
        crate::agent::task_continuity::canonicalize_tool_arguments(tool_name, arguments);
    let real = crate::tools::resolve_tool_name(tool_name);
    let cap =
        crate::agent::task_continuity::derive_tool_capability_resolved(real.as_str(), &canonical);
    mutating_write_fingerprint_resolved(real.as_str(), &canonical, &cap)
}

/// Same as [`mutating_write_fingerprint`] using an already-classified
/// [`ToolCapability`] (e.g. from `attach_chat_prepared_invoke`) so
/// `extension invoke` classify/prepare is not repeated.
pub(crate) fn mutating_write_fingerprint_with_cap(
    tool_name: &str,
    arguments: &serde_json::Value,
    cap: &crate::agent::task_continuity::ToolCapability,
) -> Option<String> {
    let canonical =
        crate::agent::task_continuity::canonicalize_tool_arguments(tool_name, arguments);
    let real = crate::tools::resolve_tool_name(tool_name);
    mutating_write_fingerprint_resolved(real.as_str(), &canonical, cap)
}

fn mutating_write_fingerprint_resolved(
    real_tool_name: &str,
    canonical: &serde_json::Value,
    cap: &crate::agent::task_continuity::ToolCapability,
) -> Option<String> {
    if cap.read_only {
        return None;
    }
    Some(canonical_tool_call_fingerprint_from_canonical(
        real_tool_name,
        canonical,
    ))
}

/// Shell write-fingerprint body.
///
/// - Always strip host-meta tokens (`_new_operation`, prepared-operation-id)
///   so PreferKnown keys stay business-only regardless of flag placement.
/// - When a primary JSON flag / structured `params` is present, normalize to
///   `{argv, flag, params}` so object form and CLI string form share one key.
/// - Otherwise fingerprint stripped argv as stable JSON (token boundaries).
fn shell_command_fingerprint_body(cmd: &str, args: &serde_json::Value) -> String {
    let trimmed = cmd.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let Ok(argv) = crate::toolkit::shell::tokenize_neomind_command(trimmed) else {
        return cmd.to_string();
    };
    let orig_len = argv.len();
    let stripped = crate::toolkit::shell::strip_host_meta_from_argv(argv);
    let meta_stripped = stripped.len() != orig_len;
    if let Some((base_argv, flag, params)) = primary_json_fingerprint_parts(&stripped, args) {
        return super::super::task_continuity::stable_json_string(&serde_json::json!({
            "argv": base_argv,
            "flag": flag,
            "params": params,
        }));
    }
    if !meta_stripped {
        // No host-meta tokens were stripped and no primary JSON payload is present:
        // keep the original command string so persisted ledger fingerprints remain
        // compatible across upgrades and quoted arg boundaries stay intact.
        return cmd.to_string();
    }
    // Host-meta tokens were stripped from a non-JSON command: when every remaining
    // token is plain (no whitespace or quotes), rejoin with spaces so it matches
    // the clean command string; otherwise serialize as an argv array to preserve
    // quoted token boundaries.
    if stripped.iter().all(|t| {
        !t.chars()
            .any(|c| c.is_whitespace() || c == '\'' || c == '"')
    }) {
        return stripped.join(" ");
    }
    serde_json::Value::Array(
        stripped
            .into_iter()
            .map(serde_json::Value::String)
            .collect(),
    )
    .to_string()
}

/// Split argv into business argv + primary JSON payload.
///
/// Structured shell `params` (object or array) and CLI `--params`/`--set`/
/// `--components`/`--ids`/… canonicalize to the same pair so write-gate
/// PreferKnown treats them as one operation.
fn primary_json_fingerprint_parts(
    argv: &[String],
    args: &serde_json::Value,
) -> Option<(Vec<String>, &'static str, serde_json::Value)> {
    let spec = neomind_cli_ops::json_arg::primary_json_spec(argv)?;
    let flag = spec.flag;
    let file_flag = format!("{flag}-file");
    let structured = args.get("params").and_then(|p| {
        if p.is_object() || p.is_array() {
            Some(p.clone())
        } else if p.is_null() {
            Some(match spec.kind {
                neomind_cli_ops::json_arg::ExpectedJsonKind::Object => serde_json::json!({}),
                neomind_cli_ops::json_arg::ExpectedJsonKind::Array => serde_json::json!([]),
            })
        } else {
            None
        }
    });

    let mut base = Vec::new();
    let mut cli_params: Option<serde_json::Value> = None;
    let mut i = 0;
    while i < argv.len() {
        let a = &argv[i];
        if a == flag || a.as_str() == file_flag {
            if let Some(raw) = argv.get(i + 1) {
                cli_params = if a.as_str() == file_flag {
                    std::fs::read_to_string(raw)
                        .ok()
                        .and_then(|t| neomind_cli_ops::json_arg::parse_json_arg_str(t.trim()).ok())
                } else {
                    neomind_cli_ops::json_arg::parse_json_arg_str(raw).ok()
                };
            }
            i += 2;
            continue;
        }
        base.push(a.clone());
        i += 1;
    }

    let params = match (structured, cli_params) {
        (Some(s), _) => s,
        (None, Some(c)) => c,
        (None, None) => return None,
    };
    Some((
        base,
        flag,
        if params.is_null() {
            match spec.kind {
                neomind_cli_ops::json_arg::ExpectedJsonKind::Object => serde_json::json!({}),
                neomind_cli_ops::json_arg::ExpectedJsonKind::Array => serde_json::json!([]),
            }
        } else {
            params
        },
    ))
}

/// Parse `(target_device, subcommand)` from `neomind device control <target> <subcmd> ...`.
#[cfg(all(test, feature = "test-utils"))]
pub(crate) fn extract_device_control_target_and_subcmd(seg: &str) -> Option<(String, String)> {
    let argv: Vec<String> = crate::toolkit::shell::tokenize_neomind_command(seg.trim())
        .unwrap_or_else(|_| seg.split_whitespace().map(str::to_string).collect());
    let mut i = 0usize;
    while i + 1 < argv.len() {
        if argv[i].eq_ignore_ascii_case("device") && argv[i + 1].eq_ignore_ascii_case("control") {
            let mut pos = Vec::new();
            let mut j = i + 2;
            while j < argv.len() {
                let tok = argv[j].as_str();
                if tok.starts_with("--") {
                    if tok.contains('=') {
                        j += 1;
                    } else {
                        j += 2;
                    }
                    continue;
                }
                if tok.starts_with('-') && tok.len() == 2 {
                    j += 2;
                    continue;
                }
                let cleaned = tok.trim_matches(|c| c == '"' || c == '\'');
                if !cleaned.is_empty() {
                    pos.push(cleaned.to_string());
                    if pos.len() == 2 {
                        return Some((pos[0].clone(), pos[1].clone()));
                    }
                }
                j += 1;
            }
            return None;
        }
        i += 1;
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn failure_circuit_collapses_transform_code_churn_keeps_scope() {
        // Overnight wedge: model rewrote --code while leaving --scope device.
        let a = serde_json::json!({
            "command": "neomind transform create --name batt --scope device --code \"return input.battery * 100\""
        });
        let b = serde_json::json!({
            "command": "neomind transform create --name batt --scope device --code \"function f(input){ return input.battery * 100; }\""
        });
        let c = serde_json::json!({
            "command": "neomind transform create --name batt --scope device:sensor-001 --code \"return input.battery * 100\""
        });
        assert_eq!(
            failure_circuit_fingerprint("shell", &a),
            failure_circuit_fingerprint("shell", &b),
            "code-only churn must share one failure-circuit key"
        );
        assert_ne!(
            failure_circuit_fingerprint("shell", &a),
            failure_circuit_fingerprint("shell", &c),
            "scope change must be a different failure-circuit key"
        );
        // PreferKnown / canonical fingerprint still distinguishes code.
        assert_ne!(
            canonical_tool_call_fingerprint("shell", &a),
            canonical_tool_call_fingerprint("shell", &b),
        );
    }

    #[test]
    fn strip_transform_code_flag_only_for_create_update() {
        assert!(strip_transform_code_flag_for_failure_circuit("neomind transform list").is_none());
        let stripped = strip_transform_code_flag_for_failure_circuit(
            "neomind transform create --name x --scope global --code \"return 1\"",
        )
        .expect("create");
        assert!(!stripped.contains("--code"), "{stripped}");
        // Fingerprint may be JSON-serialized argv (preserves multi-word args).
        assert!(
            stripped.contains("--scope") && stripped.contains("global"),
            "{stripped}"
        );
        let stripped_eq = strip_transform_code_flag_for_failure_circuit(
            "neomind transform create --name x --scope global -c=\"return 1\"",
        )
        .expect("-c= form");
        assert!(!stripped_eq.contains("-c="), "{stripped_eq}");
        assert!(!stripped_eq.contains("return 1"), "{stripped_eq}");
    }

    #[test]
    fn failure_circuit_collapses_dashboard_components_churn() {
        // Stage-3 overnight: haccp-compliance-deploy[en] timed out rewriting
        // --components JSON on the same dashboard create / add-components.
        let a = serde_json::json!({
            "command": "neomind dashboard create --name \"HACCP Dashboard\" --components '[{\"type_id\":\"metric-card\",\"display_name\":\"Frozen\"}]'"
        });
        let b = serde_json::json!({
            "command": "neomind dashboard create --name \"HACCP Dashboard\" --components '[{\"type_id\":\"metric-card\",\"display_name\":\"Dairy\"}]'"
        });
        let c = serde_json::json!({
            "command": "neomind dashboard create --name \"Other Board\" --components '[{\"type_id\":\"metric-card\",\"display_name\":\"Frozen\"}]'"
        });
        assert_eq!(
            failure_circuit_fingerprint("shell", &a),
            failure_circuit_fingerprint("shell", &b),
            "components-only churn must share one failure-circuit key"
        );
        assert_ne!(
            failure_circuit_fingerprint("shell", &a),
            failure_circuit_fingerprint("shell", &c),
            "dashboard name change must be a different failure-circuit key"
        );
        let add_a = serde_json::json!({
            "command": "neomind dashboard add-components dash-1 --components '[{\"id\":\"a\"}]'"
        });
        let add_b = serde_json::json!({
            "command": "neomind dashboard add-components dash-1 --components '[{\"id\":\"b\"}]'"
        });
        assert_eq!(
            failure_circuit_fingerprint("shell", &add_a),
            failure_circuit_fingerprint("shell", &add_b),
        );
    }

    /// The mutation-pattern audit (against the full live CLI surface):
    /// every state-changing subcommand must register as a mutation, and
    /// read-only commands must not — the bare " push" shell pattern used
    /// to match `neomind push list`, killing dead-end detection for the
    /// whole push domain, while market-install / push start / llm
    /// activate / draft approve successes went entirely untracked.
    #[test]
    fn mutating_write_fingerprint_covers_shell_and_direct_writes() {
        let shell_mut = serde_json::json!({
            "command": "neomind device control sensor-001 reboot"
        });
        let fp = mutating_write_fingerprint("shell", &shell_mut).expect("shell mutation");
        assert!(fp.starts_with("shell|"));
        assert!(fp.contains("control"));

        let shell_ro = serde_json::json!({"command": "neomind device list"});
        assert!(mutating_write_fingerprint("shell", &shell_ro).is_none());

        let fw = serde_json::json!({"path": "/tmp/a", "content": "x"});
        let fp2 = mutating_write_fingerprint("file_write", &fw).expect("file_write");
        assert!(fp2.starts_with("file_write|"));

        let dc = serde_json::json!({
            "device": "cam-1",
            "command": "render_text",
            "params": {"text": "hello"}
        });
        let fp_dc = mutating_write_fingerprint("device_command", &dc).expect("device_command");
        assert!(fp_dc.starts_with("device_command|"));
        assert!(fp_dc.contains("cam-1"));

        // Missing/unknown skill action fails closed into the write gate; RO
        // search/load must stay fingerprint-free.
        assert!(
            mutating_write_fingerprint(
                "skill",
                &serde_json::json!({"action": "load", "name": "x"})
            )
            .is_none()
        );
    }

    /// Quoted `--param` value that embeds another `--param …` must not collide
    /// with the two-flag form after any PreparedInvoke token stripping.
    #[test]
    fn shell_write_fingerprint_preserves_quoted_param_boundaries() {
        let quoted = serde_json::json!({
            "command": "neomind device control D render_text --param 'text=a --param color=black'"
        });
        let split = serde_json::json!({
            "command": "neomind device control D render_text --param text=a --param color=black"
        });
        let fp_quoted = mutating_write_fingerprint("shell", &quoted).expect("quoted write");
        let fp_split = mutating_write_fingerprint("shell", &split).expect("split write");
        assert_ne!(
            fp_quoted, fp_split,
            "quoted single --param value must not share a write fingerprint with two --param flags"
        );
    }

    /// Chat `--prepared-operation-id` must not enter the business fingerprint:
    /// same extension invoke with different tokens → identical write key.
    #[test]
    fn shell_extension_invoke_fingerprint_ignores_prepared_operation_id() {
        let a = serde_json::json!({
            "command": "neomind extension invoke weather-forecast-v2 get_weather --params '{\"city\":\"Xiamen\"}' --prepared-operation-id aaa-111"
        });
        let b = serde_json::json!({
            "command": "neomind extension invoke weather-forecast-v2 get_weather --params '{\"city\":\"Xiamen\"}' --prepared-operation-id bbb-222"
        });
        let fp_a = mutating_write_fingerprint("shell", &a).expect("ext invoke a");
        let fp_b = mutating_write_fingerprint("shell", &b).expect("ext invoke b");
        assert_eq!(
            fp_a, fp_b,
            "PreparedInvoke id must not splinter the business write fingerprint"
        );
        // Sanity: a different business arg still diverges.
        let c = serde_json::json!({
            "command": "neomind extension invoke weather-forecast-v2 get_weather --params '{\"city\":\"Beijing\"}' --prepared-operation-id aaa-111"
        });
        let fp_c = mutating_write_fingerprint("shell", &c).expect("ext invoke c");
        assert_ne!(
            fp_a, fp_c,
            "different params must keep distinct fingerprints"
        );
    }

    /// NM-247: shell `params` object and `--params` JSON share one write key.
    #[test]
    fn shell_structured_params_fingerprint_equals_cli_params() {
        // Quote the JSON so tokenize keeps one --params value (same as live CLI).
        let via_flag = serde_json::json!({
            "command": "neomind extension invoke weather-forecast-v2 get_weather --params '{\"city\":\"Xiamen\"}'"
        });
        let via_object = serde_json::json!({
            "command": "neomind extension invoke weather-forecast-v2 get_weather",
            "params": {"city": "Xiamen"}
        });
        let fp_a = mutating_write_fingerprint("shell", &via_flag).expect("flag form");
        let fp_b = mutating_write_fingerprint("shell", &via_object).expect("object form");
        assert_eq!(
            fp_a, fp_b,
            "structured params must canonicalize to the same write fingerprint as --params"
        );
        // CJK / nested / bool shapes stay equal across forms.
        let nested_flag = serde_json::json!({
            "command": "neomind extension invoke ext-x cmd --params '{\"q\":\"厦门\",\"n\":2,\"ok\":true,\"tags\":[\"a\"],\"meta\":{\"k\":1}}'"
        });
        let nested_obj = serde_json::json!({
            "command": "neomind extension invoke ext-x cmd",
            "params": {"q":"厦门","n":2,"ok":true,"tags":["a"],"meta":{"k":1}}
        });
        assert_eq!(
            mutating_write_fingerprint("shell", &nested_flag).unwrap(),
            mutating_write_fingerprint("shell", &nested_obj).unwrap()
        );
    }

    /// Host meta leaked into `command` must not splinter PreferKnown keys, and
    /// dashboard `--set` / structured `params` must share one write fingerprint.
    #[test]
    fn shell_host_meta_and_dashboard_set_fingerprint_hygiene() {
        let clean = serde_json::json!({
            "command": "neomind dashboard update-component dash-1 --component-id c1 --set '{\"position\":{\"w\":2,\"h\":2}}'"
        });
        let polluted = serde_json::json!({
            "command": "neomind dashboard update-component dash-1 --component-id c1 --set '{\"position\":{\"w\":2,\"h\":2}}' _new_operation=true"
        });
        let flagged = serde_json::json!({
            "command": "neomind dashboard update-component dash-1 --component-id c1 --set '{\"position\":{\"w\":2,\"h\":2}}'",
            "_new_operation": true
        });
        let via_object = serde_json::json!({
            "command": "neomind dashboard update-component dash-1 --component-id c1",
            "params": {"position":{"w":2,"h":2}}
        });
        let fp_clean = mutating_write_fingerprint("shell", &clean).expect("clean");
        let fp_polluted = mutating_write_fingerprint("shell", &polluted).expect("polluted");
        let fp_flagged = mutating_write_fingerprint("shell", &flagged).expect("flagged");
        let fp_obj = mutating_write_fingerprint("shell", &via_object).expect("object");
        assert_eq!(
            fp_clean, fp_polluted,
            "_new_operation inside command must not change business fingerprint"
        );
        assert_eq!(
            fp_clean, fp_flagged,
            "_new_operation tool field must not change business fingerprint"
        );
        assert_eq!(
            fp_clean, fp_obj,
            "dashboard --set and structured params must share one fingerprint"
        );
    }

    #[test]
    fn shell_array_params_and_cli_flag_share_stable_fingerprint() {
        let add_cli = serde_json::json!({
            "command": "neomind dashboard add-components dash-1 --components '[{\"type\":\"value-card\",\"id\":\"c1\"}]'"
        });
        let add_arr = serde_json::json!({
            "command": "neomind dashboard add-components dash-1",
            "params": [{"id": "c1", "type": "value-card"}]
        });
        assert_eq!(
            mutating_write_fingerprint("shell", &add_cli).unwrap(),
            mutating_write_fingerprint("shell", &add_arr).unwrap(),
            "add-components CLI string and structured array params must share one key regardless of object key order"
        );

        let rem_cli = serde_json::json!({
            "command": "neomind dashboard remove-components dash-1 --ids '[\"c1\",\"c2\"]'"
        });
        let rem_arr = serde_json::json!({
            "command": "neomind dashboard remove-components dash-1",
            "params": ["c1", "c2"]
        });
        assert_eq!(
            mutating_write_fingerprint("shell", &rem_cli).unwrap(),
            mutating_write_fingerprint("shell", &rem_arr).unwrap(),
            "remove-components CLI string and structured array params must share one key"
        );

        // Read-only commands with leaked _new_operation must return None (never enter write gate).
        let ro_polluted = serde_json::json!({
            "command": "neomind extension logs weather-forecast-v2 _new_operation=true"
        });
        assert_eq!(
            mutating_write_fingerprint("shell", &ro_polluted),
            None,
            "RO command with leaked _new_operation must not enter write gate"
        );
    }

    #[test]
    fn device_command_is_mutating_write_and_gates() {
        use crate::agent::task_continuity::{
            NEW_OPERATION_ARG, derive_tool_capability, inject_new_operation_protocol,
        };

        let args = serde_json::json!({
            "device": "speaker-9",
            "command": "play_cue",
            "params": {"cue": "chime"}
        });
        let cap = derive_tool_capability("device_command", &args);
        assert!(!cap.read_only, "device_command must not be read-only");
        assert!(
            !cap.idempotent,
            "device_command must be non-idempotent mutating write"
        );
        assert!(
            matches!(
                cap.retry_policy,
                crate::agent::task_continuity::RetryPolicy::OnFailure { max_attempts: 2 }
            ),
            "device_command must use mutating_write retry policy, got {:?}",
            cap.retry_policy
        );
        let fp = mutating_write_fingerprint("device_command", &args).expect("fp");
        let mut with_flag = args.clone();
        with_flag
            .as_object_mut()
            .unwrap()
            .insert(NEW_OPERATION_ARG.into(), serde_json::json!(true));
        let fp2 = mutating_write_fingerprint("device_command", &with_flag).expect("fp+flag");
        assert_eq!(fp, fp2, "_new_operation must not change business fp");

        let mut defs = vec![crate::toolkit::tool::ToolDefinition {
            name: "device_command".into(),
            description: "Send a native command".into(),
            parameters: serde_json::json!({
                "type": "object",
                "properties": {
                    "device": {"type": "string"},
                    "command": {"type": "string"},
                    "params": {"type": "object"}
                },
                "required": ["device", "command"]
            }),
            example: None,
            category: crate::toolkit::tool::ToolCategory::System,
            scenarios: vec![],
            relationships: Default::default(),
            deprecated: false,
            replaced_by: None,
            version: "1.0.0".into(),
            examples: vec![],
            response_format: None,
            namespace: None,
        }];
        inject_new_operation_protocol(&mut defs);
        assert!(
            defs[0]
                .parameters
                .get("properties")
                .and_then(|p| p.get(NEW_OPERATION_ARG))
                .is_some(),
            "device_command schema must advertise _new_operation"
        );
    }

    /// GPT tip 5d8ed5f0: non-CLI writes + compound / unknown shell must not
    /// skip the execution-intent gate (no keyword-absence ⇒ read-only).
    #[test]
    fn unknown_and_compound_shell_cannot_skip_write_gate() {
        use crate::agent::task_continuity::derive_tool_capability;

        // Proven allowlisted host query (`echo`) is read-only; unallowlisted
        // host command (`custom_script`) still has unknown side-effects.
        let echo = serde_json::json!({"command": "echo hello-world"});
        assert!(
            derive_tool_capability("shell", &echo).read_only,
            "allowlisted echo is a proven RO query"
        );
        assert!(
            mutating_write_fingerprint("shell", &echo).is_none(),
            "proven RO host command should skip write gate"
        );

        let unknown = serde_json::json!({"command": "custom_script --check"});
        assert!(
            !derive_tool_capability("shell", &unknown).read_only,
            "unallowlisted host command has unknown side-effects"
        );
        assert!(
            mutating_write_fingerprint("shell", &unknown).is_some(),
            "non-CLI unknown shell must fingerprint → gate"
        );

        let curl = serde_json::json!({
            "command": "curl -X POST https://example.com/hook -d '{}'"
        });
        assert!(mutating_write_fingerprint("shell", &curl).is_some());

        // Compound: proven RO + mutation → gated mutation.
        let compound_mut = serde_json::json!({
            "command": "neomind device list; neomind device delete cam-1"
        });
        assert!(!derive_tool_capability("shell", &compound_mut).read_only);
        assert!(mutating_write_fingerprint("shell", &compound_mut).is_some());

        // Compound: RO + non-CLI → unknown side-effects, still gated.
        let compound_unk = serde_json::json!({
            "command": "neomind device list; custom_script --check"
        });
        let cap = derive_tool_capability("shell", &compound_unk);
        assert!(!cap.read_only);
        assert!(
            matches!(
                cap.retry_policy,
                crate::agent::task_continuity::RetryPolicy::Never
            ),
            "mixed CLI+shell must be unknown-sensitive"
        );
        assert!(mutating_write_fingerprint("shell", &compound_unk).is_some());

        // Unparseable neomind → unknown, gated (not keyword-RO).
        let bogus = serde_json::json!({"command": "neomind totally-bogus list"});
        assert!(!derive_tool_capability("shell", &bogus).read_only);
        assert!(mutating_write_fingerprint("shell", &bogus).is_some());

        // Unknown extension-shaped tool name → gated.
        let ext = serde_json::json!({"action": "run", "payload": {}});
        assert!(
            mutating_write_fingerprint("my_custom_extension_tool", &ext).is_some(),
            "unknown tools must not skip the write gate"
        );
    }

    #[test]
    fn fingerprint_ignores_json_object_key_order() {
        // preserve_order: insertion order survives to_string unless we sort.
        let a = serde_json::json!({"agent_id": "A", "param": "x"});
        let b = serde_json::json!({"param": "x", "agent_id": "A"});
        assert_ne!(
            serde_json::to_string(&a).unwrap(),
            serde_json::to_string(&b).unwrap(),
            "precondition: preserve_order yields different strings"
        );
        let fp_a = mutating_write_fingerprint("run_now", &a).expect("a");
        let fp_b = mutating_write_fingerprint("run_now", &b).expect("b");
        assert_eq!(fp_a, fp_b, "reordered keys must share one fingerprint");

        let nested_a = serde_json::json!({
            "device_id": "D",
            "params": {"z": 1, "a": 2}
        });
        let nested_b = serde_json::json!({
            "params": {"a": 2, "z": 1},
            "device_id": "D"
        });
        let fp_na = mutating_write_fingerprint("device_command", &nested_a).expect("na");
        let fp_nb = mutating_write_fingerprint("device_command", &nested_b).expect("nb");
        assert_eq!(
            fp_na, fp_nb,
            "nested key order must not diverge fingerprints"
        );
    }

    #[test]
    fn new_operation_flag_excluded_from_business_fingerprint() {
        let base = serde_json::json!({"agent_id": "A"});
        let mut with_flag = base.clone();
        with_flag.as_object_mut().unwrap().insert(
            crate::agent::task_continuity::NEW_OPERATION_ARG.into(),
            serde_json::json!(true),
        );
        let fp1 = mutating_write_fingerprint("run_now", &base).expect("run_now");
        let fp2 = mutating_write_fingerprint("run_now", &with_flag).expect("run_now+flag");
        assert_eq!(
            fp1, fp2,
            "_new_operation must not enter the business fingerprint"
        );

        // Structured device control maps before fingerprinting.
        let alias = serde_json::json!({
            "action": "control",
            "device_id": "D",
            "command": "render_text",
            "param": "text=weather"
        });
        let fp = mutating_write_fingerprint("device", &alias).expect("device control is a write");
        assert!(fp.contains("control"), "fp={fp}");
        assert!(
            !fp.contains("_new_operation"),
            "lifecycle flag must not appear in fp: {fp}"
        );

        // CLI alias + flag must share the same business fingerprint (strip
        // before build_cli_command — otherwise `--_new_operation` is baked in).
        let mut alias_flag = alias.clone();
        alias_flag.as_object_mut().unwrap().insert(
            crate::agent::task_continuity::NEW_OPERATION_ARG.into(),
            serde_json::json!(true),
        );
        let fp_flag = mutating_write_fingerprint("device", &alias_flag).expect("flagged write");
        assert_eq!(
            fp, fp_flag,
            "CLI alias fingerprint must ignore _new_operation; plain={fp} flagged={fp_flag}"
        );
    }

    #[test]
    fn device_list_read_query_is_not_write_leased() {
        let list = serde_json::json!({"action": "list"});
        assert!(
            crate::agent::task_continuity::derive_tool_capability("device", &list).read_only,
            "device list is read_only"
        );
        assert!(
            mutating_write_fingerprint("device", &list).is_none(),
            "read/list must not enter the write lease"
        );
        // Idempotent: already-canonical shell form must stay read_only.
        let canon = crate::agent::task_continuity::canonicalize_tool_arguments("device", &list);
        assert!(
            crate::agent::task_continuity::derive_tool_capability("device", &canon).read_only,
            "re-deriving on canonical args must not flip list→control"
        );
        assert!(mutating_write_fingerprint("device", &canon).is_none());
    }

    #[test]
    fn shell_write_fingerprint_preserves_command_case_and_arg_values() {
        let mixed = serde_json::json!({
            "command": "neomind device control DeviceA --action Reboot --note 'KeepCASE'"
        });
        let fp = mutating_write_fingerprint("shell", &mixed).expect("mutation");
        assert!(fp.contains("DeviceA"), "device id case must survive: {fp}");
        assert!(
            fp.contains("Reboot") || fp.contains("KeepCASE"),
            "arg values must not be lowercased away: {fp}"
        );
        assert!(
            !fp.contains("devicea --action reboot"),
            "must not fingerprint the fully-lowercased command: {fp}"
        );
        // Detection still case-insensitive.
        let upper = serde_json::json!({
            "command": "NEOMIND DEVICE CONTROL sensor-001 --action reboot"
        });
        assert!(mutating_write_fingerprint("shell", &upper).is_some());
    }

    #[test]
    fn mutation_patterns_cover_the_live_surface() {
        // Mutations the old table missed.
        for cmd in [
            "neomind widget market-install gauge-chart",
            "neomind extension market-install laya-decision",
            "neomind push start webhook-1",
            "neomind push stop webhook-1",
            "neomind llm activate ollama-local",
            "neomind connector subscribe device/+/status",
            "neomind connector unsubscribe device/+/status",
            "neomind agent invoke inspect-agent",
            "neomind agent clear-memory demo-agent",
            "neomind device drafts approve ne101-001",
            "neomind device drafts reject ne101-001",
            "neomind extension reload laya-decision",
            "neomind extension build ./my-ext/",
            "neomind extension config laya-decision --set '{\"k\":1}'",
            "neomind settings set-retention --enabled true --days 30",
        ] {
            assert!(is_mutation_command(cmd), "must be a mutation: {cmd}");
        }
        // Keyword detector must not false-positive on bounded/substring traps.
        assert!(
            !is_mutation_command("neomind agent list --status starting"),
            "`starting` must not match bounded ` start ` pattern"
        );
        // Proven CLI queries (parseable) stay read-only for the write gate.
        for cmd in [
            "neomind push list",
            "neomind push get webhook-1",
            "neomind push stats",
            "neomind connector subscriptions",
            "neomind agent list",
            "neomind llm list",
            "neomind device drafts list",
        ] {
            assert!(!is_mutation_command(cmd), "false mutation: {cmd}");
        }
        assert!(!is_mutation_command(
            "python3 -c \"import sys; print(sys.version)\""
        ));
        assert!(!is_mutation_command("echo \"simple import test\""));
        assert!(is_mutation_command("neomind rule import f.csv"));
    }

    /// P1-2: canonical fingerprint is the single source of truth shared across
    /// `ToolResultCache::make_key`, read-only reuse / loop detection, and
    /// `mutating_write_fingerprint` (write ledger).
    #[test]
    fn canonical_fingerprint_unifies_read_cache_and_write_ledger() {
        use super::super::cache::ToolResultCache;

        // 1) Read-only tool with reordered nested JSON keys shares one key.
        let ro_a = serde_json::json!({
            "image": "img.png",
            "options": {"z": 1, "a": 2}
        });
        let ro_b = serde_json::json!({
            "options": {"a": 2, "z": 1},
            "image": "img.png"
        });
        let fp_ro_a = canonical_tool_call_fingerprint("vision", &ro_a);
        let fp_ro_b = canonical_tool_call_fingerprint("vision", &ro_b);
        assert_eq!(fp_ro_a, fp_ro_b);
        assert_eq!(ToolResultCache::make_key("vision", &ro_a), fp_ro_a);
        assert_eq!(ToolResultCache::make_key("vision", &ro_b), fp_ro_b);

        // 2) Mutating shell call: CLI flag form, structured params form, and
        //    `_new_operation` form all collapse to the exact same canonical
        //    fingerprint as `mutating_write_fingerprint` and `ToolResultCache::make_key`.
        let mut_flag = serde_json::json!({
            "command": "neomind dashboard add-components d1 --components '[{\"type\":\"card\",\"id\":\"c1\"}]'"
        });
        let mut_struct = serde_json::json!({
            "command": "neomind dashboard add-components d1",
            "params": [{"id": "c1", "type": "card"}],
            "_new_operation": true
        });
        let fp_flag = canonical_tool_call_fingerprint("shell", &mut_flag);
        let fp_struct = canonical_tool_call_fingerprint("shell", &mut_struct);
        assert_eq!(fp_flag, fp_struct);
        assert_eq!(
            mutating_write_fingerprint("shell", &mut_flag).as_deref(),
            Some(fp_flag.as_str())
        );
        assert_eq!(
            mutating_write_fingerprint("shell", &mut_struct).as_deref(),
            Some(fp_struct.as_str())
        );
        assert_eq!(ToolResultCache::make_key("shell", &mut_flag), fp_flag);
        assert_eq!(ToolResultCache::make_key("shell", &mut_struct), fp_struct);
    }

    /// P2-1 anti-drift check: every `DomainCommandContract` across the ten core
    /// domains must stay aligned with `derive_tool_capability_resolved`,
    /// `mutating_write_fingerprint`, and structured-vs-flag canonical equivalence.
    #[test]
    fn core_domain_contracts_align_with_agent_capability_and_fingerprints() {
        use neomind_core::command_contract::{DomainCommandSideEffect, core_domain_contracts};

        for contract in core_domain_contracts() {
            let ex = contract.shell_example_value();
            let cap = crate::agent::task_continuity::derive_tool_capability_resolved("shell", &ex);
            let expected_ro = contract.side_effect == DomainCommandSideEffect::ReadOnly;
            assert_eq!(
                cap.read_only, expected_ro,
                "derive_tool_capability_resolved disagreed with contract for `{} {}`",
                contract.domain, contract.action
            );

            let fp_structured = mutating_write_fingerprint("shell", &ex);
            assert_eq!(
                fp_structured.is_some(),
                !expected_ro,
                "mutating_write_fingerprint presence mismatch for `{} {}`",
                contract.domain,
                contract.action
            );

            // When a primary JSON flag exists, passing the same payload via
            // CLI flag string vs shell `params` must produce the exact same
            // canonical write fingerprint and pass ShellTool validation.
            if let (Some(spec), Some(params)) = (contract.primary_json, ex.get("params")) {
                crate::toolkit::shell::validate_extension_params_sources(&ex).unwrap_or_else(|e| {
                    panic!(
                        "validate_extension_params_sources rejected contract example for `{} {}`: {e}",
                        contract.domain, contract.action
                    )
                });
                let base_cmd = ex["command"].as_str().unwrap();
                let flag_cmd = format!(
                    "{base_cmd} {} '{}'",
                    spec.flag,
                    params.to_string().replace('\'', "'\\''")
                );
                let flag_args = serde_json::json!({ "command": flag_cmd });
                let fp_flag = mutating_write_fingerprint("shell", &flag_args);
                assert_eq!(
                    fp_structured, fp_flag,
                    "structured params vs CLI flag fingerprint mismatch for `{} {}`",
                    contract.domain, contract.action
                );
            }
        }
    }

    #[test]
    fn section6_1_parses_mixed_command_delivery_json_shapes() {
        // Object form: {"adapter_accepted": {"adapters": 1}} inside shell stdout wrapper.
        let adapter_raw = r#"{"exit_code":0,"stdout":"{\"success\":true,\"data\":{\"device_id\":\"20545d67\",\"command\":\"display_url\",\"sent\":true,\"delivery\":{\"adapter_accepted\":{\"adapters\":2}},\"delivery_note\":\"queued\"}}","stderr":""}"#;
        let r1 = parse_command_delivery_from_tool_result(adapter_raw).expect("adapter_accepted");
        assert_eq!(r1.device_id.as_deref(), Some("20545d67"));
        assert_eq!(r1.command.as_deref(), Some("display_url"));
        assert_eq!(
            r1.delivery,
            CommandDeliveryState::AdapterAccepted { adapters: 2 }
        );

        // String form: "extension_accepted"
        let ext_raw = r#"{"success":true,"data":{"device_id":"screen-01","command":"render_text","delivery":"extension_accepted"}}"#;
        let r2 = parse_command_delivery_from_tool_result(ext_raw).expect("extension_accepted");
        assert_eq!(r2.delivery, CommandDeliveryState::ExtensionAccepted);

        // String form: "device_acknowledged"
        let ack_raw =
            r#"{"device_id":"screen-01","command":"display_url","delivery":"device_acknowledged"}"#;
        let r3 = parse_command_delivery_from_tool_result(ack_raw).expect("device_acknowledged");
        assert_eq!(r3.delivery, CommandDeliveryState::DeviceAcknowledged);
    }
}

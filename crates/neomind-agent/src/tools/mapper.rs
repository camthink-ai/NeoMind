//! Minimal CLI-domain routing and argument normalization.

use std::collections::HashSet;
use std::sync::OnceLock;

use clap::CommandFactory;
use serde_json::Value;

pub use neomind_llm_loop::types::CLI_DOMAINS;

fn is_safe_cli_ident(s: &str) -> bool {
    !s.is_empty()
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

fn set_true_flags() -> &'static HashSet<(String, String, String)> {
    static SET: OnceLock<HashSet<(String, String, String)>> = OnceLock::new();
    SET.get_or_init(|| {
        let root = neomind_cli_ops::dispatch::commands::Args::command();
        let mut set = HashSet::new();
        for arg in root.get_arguments() {
            if matches!(arg.get_action(), clap::ArgAction::SetTrue)
                && let Some(long) = arg.get_long()
            {
                set.insert((String::new(), String::new(), long.to_string()));
            }
        }
        for dom in root.get_subcommands() {
            let d = dom.get_name().to_string();
            for sub in dom.get_subcommands() {
                let s = sub.get_name().to_string();
                for arg in sub.get_arguments() {
                    if matches!(arg.get_action(), clap::ArgAction::SetTrue)
                        && let Some(long) = arg.get_long()
                    {
                        set.insert((d.clone(), s.clone(), long.to_string()));
                    }
                }
            }
        }
        set
    })
}

fn is_set_true_flag(domain: &str, action: &str, flag: &str) -> bool {
    let set = set_true_flags();
    set.contains(&(domain.to_string(), action.to_string(), flag.to_string()))
        || set.contains(&(String::new(), String::new(), flag.to_string()))
}

/// Normalize legacy, shell-alias, or domain tool names to the underlying registered tool (`shell`, `skill`, ...).
pub fn resolve_tool_name(input: &str) -> String {
    let trimmed = input.trim();
    if CLI_DOMAINS.contains(&trimmed)
        || matches!(
            trimmed,
            "alert"
                | "agent_history"
                | "bash"
                | "sh"
                | "terminal"
                | "execute_command"
                | "run_command"
        )
    {
        return "shell".to_string();
    }
    trimmed.to_string()
}

/// Normalize a domain tool name without routing CLI domains to `shell`.
pub fn resolve_domain_name(input: &str) -> String {
    match input.trim() {
        "alert" => "message".to_string(),
        "agent_history" => "agent".to_string(),
        other => other.to_string(),
    }
}

/// Pass-through parameter mapping (all active tools accept native JSON arguments directly).
pub fn map_tool_parameters(_tool_name: &str, arguments: &Value) -> Value {
    arguments.clone()
}

/// Convert a CLI domain tool call (e.g. `device`, `rule`, `alert`) into a `neomind` CLI command for `shell`.
pub fn build_cli_command(original_tool_name: &str, arguments: &Value) -> Option<Value> {
    let domain = resolve_domain_name(original_tool_name);
    if !CLI_DOMAINS.contains(&domain.as_str()) {
        return None;
    }

    tracing::debug!(
        target: "neomind::agent::mapper",
        tool = %original_tool_name,
        domain = %domain,
        "structured tool call rewritten to CLI command string"
    );

    let obj = arguments.as_object()?;
    if let Some(raw_cmd) = obj.get("command").and_then(|v| v.as_str())
        && !obj.contains_key("action")
        && raw_cmd.trim_start().starts_with("neomind ")
    {
        return Some(serde_json::json!({ "command": raw_cmd }));
    }

    let action = obj.get("action").and_then(|v| v.as_str()).unwrap_or("list");
    if !is_safe_cli_ident(action) {
        return None;
    }
    let mut cmd = format!("neomind {domain} {action}");

    if domain == "device"
        && action == "control"
        && let Some(id) = obj.get("device_id").and_then(|v| v.as_str())
    {
        cmd.push(' ');
        cmd.push_str(&shell_quote_value(id));
        if let Some(command) = obj.get("command").and_then(|v| v.as_str()) {
            cmd.push(' ');
            cmd.push_str(&shell_quote_value(command));
        }
        for (k, v) in obj {
            if !matches!(k.as_str(), "action" | "device_id" | "command") {
                append_param(&mut cmd, k, v);
            }
        }
        return Some(serde_json::json!({ "command": cmd }));
    }

    for (k, v) in obj {
        if k != "action" {
            append_flag(&mut cmd, &domain, action, k, v);
        }
    }

    Some(serde_json::json!({ "command": cmd }))
}

fn shell_quote_value(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for ch in s.chars() {
        match ch {
            '\\' | '"' | '$' | '`' => {
                out.push('\\');
                out.push(ch);
            }
            _ => out.push(ch),
        }
    }
    out.push('"');
    out
}

fn append_flag(cmd: &mut String, domain: &str, action: &str, key: &str, value: &Value) {
    if !is_safe_cli_ident(key) {
        return;
    }
    let flag = key.replace('_', "-");
    match value {
        Value::String(s) => cmd.push_str(&format!(" --{flag} {}", shell_quote_value(s))),
        Value::Bool(b) => {
            if is_set_true_flag(domain, action, &flag) {
                if *b {
                    cmd.push_str(&format!(" --{flag}"));
                }
            } else {
                cmd.push_str(&format!(" --{flag}={b}"));
            }
        }
        Value::Number(n) => cmd.push_str(&format!(" --{flag} {n}")),
        Value::Array(_) | Value::Object(_) => {
            if let Ok(raw) = serde_json::to_string(value) {
                cmd.push_str(&format!(" --{flag} {}", shell_quote_value(&raw)));
            }
        }
        Value::Null => {}
    }
}

fn append_param(cmd: &mut String, key: &str, value: &Value) {
    if !is_safe_cli_ident(key) {
        return;
    }
    let val_str = match value {
        Value::String(s) => s.clone(),
        Value::Bool(b) => b.to_string(),
        Value::Number(n) => n.to_string(),
        Value::Array(_) | Value::Object(_) => serde_json::to_string(value).unwrap_or_default(),
        Value::Null => return,
    };
    let pair = format!("{key}={val_str}");
    cmd.push_str(&format!(" --param {}", shell_quote_value(&pair)));
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn resolves_cli_domains_and_preserves_builtins_and_unknown() {
        assert_eq!(resolve_tool_name("device"), "shell");
        assert_eq!(resolve_tool_name("rule"), "shell");
        assert_eq!(resolve_tool_name("alert"), "shell");
        assert_eq!(resolve_tool_name("shell"), "shell");
        assert_eq!(resolve_tool_name("skill"), "skill");
        assert_eq!(resolve_tool_name("vision"), "vision");
        assert_eq!(resolve_tool_name("device_command"), "device_command");
        assert_eq!(resolve_tool_name("unknown_tool"), "unknown_tool");

        assert_eq!(resolve_domain_name("alert"), "message");
        assert_eq!(resolve_domain_name("agent_history"), "agent");
        assert_eq!(resolve_domain_name("device"), "device");
    }

    #[test]
    fn build_cli_command_handles_domains_and_rejects_builtins() {
        assert!(build_cli_command("skill", &json!({"action": "list"})).is_none());
        assert!(build_cli_command("vision", &json!({"prompt": "hi"})).is_none());

        let rule = build_cli_command("rule", &json!({"action": "list"})).unwrap();
        assert_eq!(rule["command"], "neomind rule list");

        let alert = build_cli_command("alert", &json!({"action": "list"})).unwrap();
        assert_eq!(alert["command"], "neomind message list");

        let hist = build_cli_command(
            "agent_history",
            &json!({"action": "executions", "id": "a1"}),
        )
        .unwrap();
        assert_eq!(hist["command"], "neomind agent executions --id \"a1\"");

        let bool_flag =
            build_cli_command("rule", &json!({"action": "update", "enabled": false})).unwrap();
        assert_eq!(bool_flag["command"], "neomind rule update --enabled=false");

        let ctl = build_cli_command(
            "device",
            &json!({"action": "control", "device_id": "lamp1", "command": "on", "level": 80}),
        )
        .unwrap();
        assert_eq!(
            ctl["command"],
            "neomind device control \"lamp1\" \"on\" --param \"level=80\""
        );

        let summary_true =
            build_cli_command("device", &json!({"action": "list", "summary": true})).unwrap();
        assert_eq!(summary_true["command"], "neomind device list --summary");
        let summary_false =
            build_cli_command("device", &json!({"action": "list", "summary": false})).unwrap();
        assert_eq!(summary_false["command"], "neomind device list");

        assert!(build_cli_command("device", &json!({"action": "list; reboot"})).is_none());
        let bad_key =
            build_cli_command("device", &json!({"action": "get", "id; reboot #": "x"})).unwrap();
        assert_eq!(bad_key["command"], "neomind device get");

        let multiline =
            build_cli_command("device", &json!({"action": "get", "id": "line1\nline2"})).unwrap();
        assert_eq!(
            multiline["command"],
            "neomind device get --id \"line1\nline2\""
        );
    }
}

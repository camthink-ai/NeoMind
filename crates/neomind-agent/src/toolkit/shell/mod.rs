//! Shell tool for executing system commands.
//!
//! Allows the AI agent to run arbitrary shell commands on the host system.
//! Cross-platform: uses `/bin/sh -c` on Unix, `cmd /C` on Windows.
//! Disabled by default — must be explicitly enabled in agent configuration.

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::process::Stdio;
use std::time::Duration;
use tokio::io::AsyncReadExt;

use neomind_core::tools::ToolCategory;

use super::error::{Result, ToolError};
use super::tool::{object_schema, Tool, ToolOutput};

/// Shell tool configuration, stored as part of agent config.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ShellConfig {
    /// Whether shell tool is enabled. Default: false.
    #[serde(default)]
    pub enabled: bool,

    /// Maximum execution time per command in seconds. Default: 30.
    #[serde(default = "default_timeout")]
    pub timeout_secs: u64,

    /// Maximum output characters (stdout + stderr combined). Default: 10000.
    #[serde(default = "default_max_output")]
    pub max_output_chars: usize,
}

fn default_timeout() -> u64 {
    crate::toolkit::timeouts::shell_default().as_secs()
}

fn default_max_output() -> usize {
    10000
}

impl Default for ShellConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            timeout_secs: default_timeout(),
            max_output_chars: default_max_output(),
        }
    }
}

/// Output from a shell command execution.
#[derive(Debug)]
pub(super) struct CommandOutput {
    pub(super) exit_code: Option<i32>,
    pub(super) stdout: String,
    pub(super) stderr: String,
    pub(super) timed_out: bool,
    /// Cross-domain CLI index card emitted once per session as a separate JSON
    /// field (never concatenated onto `stdout`).
    pub(super) domain_index: Option<String>,
    /// In-process clap `--help` reference emitted ONLY on clap parse failure /
    /// unknown subcommand as a separate JSON field (never concatenated onto
    /// `stdout` or `stderr`).
    pub(super) usage_hint: Option<String>,
}

impl CommandOutput {
    pub(super) fn plain(
        exit_code: Option<i32>,
        stdout: String,
        stderr: String,
        timed_out: bool,
    ) -> Self {
        Self {
            exit_code,
            stdout,
            stderr,
            timed_out,
            domain_index: None,
            usage_hint: None,
        }
    }
}

/// Cross-domain subcommand index (channel D). Delivered ONCE per session in
/// the separate `domain_index` field of the first in-process `neomind` shell
/// tool result (never appended to `stdout`, so `stdout` stays 100% valid JSON).
///
/// History: first shipped inside the static description (2026-08-17); the
/// 2026-08-18 full eval showed the 2600-char description re-triggered the
/// ≤3B tool-selection suppression (wrong-tool grabs like file_write), so it
/// moved here. The 27 "detoured via a wrong-but-succeeding command" failures
/// it fixes need the map BEFORE detouring, which channel D satisfies for
/// every session that touches shell at least once.
const DOMAIN_INDEX: &str = r#"

[neomind CLI domain index — the exact subcommands that exist (one line per domain; `neomind <domain> --help` for flags)]
- device: list get create update delete history latest control <ID> <CMD> types write-metric webhook-url drafts (`device create --adapter-type webhook --sample '<JSON>'` for virtual devices; `write-metric <ID> --data '<JSON>'` pushes simulated telemetry and marks device online; `device get <ID> --commands` before `device control`)
- agent: list get create update delete control <ID> <active|paused> invoke test plan-preview memory clear-memory executions <ID> latest-execution conversation <ID> send-message <ID> (talking to an agent, NOT `message`; "is X OK right now" → `agent list` then `latest-execution <ID>`, not device/system)
- rule: list get create update delete enable disable test history explain
- dashboard: list get create update delete add-components update-component remove-components share snapshot (ADD widgets → add-components (append); TWEAK one widget → update-component; `update --components` replaces ALL and needs --replace-all — almost never what you want; `dashboard get <ID>` first to see layout/ids)
- connector: list get create update delete enable disable test subscribe subscriptions unsubscribe (external MQTT data ingestion / subscriptions; outbound webhook or MQTT data targets use push)
- extension: list get install uninstall status logs config reload create build market-list market-install validate commands invoke
- transform: list get create update delete enable disable metrics test-code data-sources executions (executions = recent run records; check it when a transform outputs nothing or fails)
- widget: list get create validate install uninstall bundle market-list market-install (`widget list` aggregates built-in, custom/market, and extension widgets; `widget get <id>` returns `config_schema` and a copy-ready `usage_example` for `dashboard add-components`)
- message: list get send read delete channel-list channel-get channel-types channel-type-schema channel-create channel-update channel-enable channel-disable channel-filter channel-recipients channel-delete channel-test (`message send` creates a platform message — NOT for talking to agents; to act on any device use `device get <id> --commands` then `device control <id> <command>`)
- push: list get create update delete enable disable start stop test logs stats
- llm: list get models create update delete activate test
- settings: timezone set-timezone timezones retention set-retention cleanup
- operation: list get (inspect persisted write-operation ledger status by operation_id; check whether an unknown/timed-out operation succeeded or failed)
- system: info health stats
- health: (server readiness and system stats summary)
- api-key: create list delete
Deliberately not available here (do not try them): serve prompt chat logs list-models
check-update upgrade uninstall login logout whoami user config data — the first group only runs as a
separate process, the rest are operator commands with their own session or irreversible effects.

This is a common cheat sheet of domain verbs; full flags and aliases come from `neomind <domain> --help` (or `neomind <domain> <command> --help`). Do not invent near-miss subcommands — use an exact listed name or discover via `--help`."#;

pub struct ShellTool {
    pub(super) config: ShellConfig,
    /// Session-scoped flag: set to `true` once `DOMAIN_INDEX` has been emitted
    /// for this chat session / tool instance. Replaces the former process-global
    /// `INDEX_INJECTED` static so Session A and Session B in a long-running
    /// server receive identical domain-index injection.
    index_injected: std::sync::atomic::AtomicBool,
}

impl ShellTool {
    pub(super) fn command_timeout(&self, args: &Value) -> Result<Duration> {
        // Resolve timeout: per-command override or config default, capped at 600s
        // Accepts both number and string forms (LLM may pass "30" as string)
        let timeout = if let Some(user_timeout) = args.get("timeout") {
            let secs = user_timeout
                .as_u64()
                .or_else(|| user_timeout.as_str().and_then(|s| s.parse::<u64>().ok()))
                .ok_or_else(|| {
                    ToolError::InvalidArguments("timeout must be a positive number".into())
                })?;
            Duration::from_secs(secs.min(crate::toolkit::timeouts::shell_max().as_secs()))
        } else {
            Duration::from_secs(
                self.config
                    .timeout_secs
                    .min(crate::toolkit::timeouts::shell_max().as_secs()),
            )
        };

        Ok(timeout)
    }

    pub fn new(config: ShellConfig) -> Self {
        Self {
            config,
            index_injected: std::sync::atomic::AtomicBool::new(false),
        }
    }

    /// Create an isolated `ShellTool` for a single chat session with fresh
    /// per-session injection state.
    pub(crate) fn for_chat_session(&self, _session_id: &str) -> Self {
        Self::new(self.config.clone())
    }

    /// Emit the cross-domain index card once per session.
    pub(super) fn take_domain_index_once(&self) -> Option<String> {
        if !self
            .index_injected
            .swap(true, std::sync::atomic::Ordering::Relaxed)
        {
            Some(DOMAIN_INDEX.trim().to_string())
        } else {
            None
        }
    }
}

mod argv_normalize;
mod classify;
mod dispatch;
mod exec;
mod extension_bind;
mod subprocess;

#[cfg(test)]
mod tests;

pub(crate) use argv_normalize::tokenize_neomind_command;
pub use argv_normalize::{
    has_residual_nested_command_json, sanitize_leaked_xml_tool_fragments,
    unwrap_nested_shell_json_args,
};
#[cfg(test)]
pub(crate) use classify::is_proven_readonly_host_shell;
pub(crate) use classify::{
    classify_shell_capability, classify_shell_capability_with_args,
    is_proven_readonly_host_shell_args, not_in_process_uses_parsed_argv,
};
pub(crate) use extension_bind::extension_invoke_params_retry_tip;
pub use extension_bind::{
    normalize_extension_invoke_dot_params, validate_extension_params_sources,
};
pub(crate) use extension_bind::{normalize_leaked_shell_params_flags, strip_host_meta_from_argv};

use extension_bind::*;
use subprocess::*;

#[async_trait]
impl Tool for ShellTool {
    fn name(&self) -> &str {
        "shell"
    }

    fn description(&self) -> &str {
        // Slim description (canonical): Critical Syntax Rules (hard
        // constraints) + CLI concept. The per-domain subcommand INDEX lives
        // in DOMAIN_INDEX below and is INJECTED into the first shell tool
        // result instead of living here — the 2026-08-18 full eval proved a
        // 2600-char static description re-triggers the ≤3B tool-selection
        // suppression (models grabbed file_write/web_fetch instead of shell:
        // the description-avoidance signature from the 6510-char era), which
        // cost more cases than the index's recall gained. Defensive knowledge
        // (easy-to-miss list, GUI guard) stays out — discoverable via
        // `neomind <domain> <action> --help` or the skill tool.
        #[cfg(target_os = "macos")]
        static SLIM: &str = r#"PRIMARY tool for NeoMind `neomind` CLI (JSON default; omit `--json`) + host shell (macOS/zsh BSD: ifconfig/netstat/scutil/lsof; not ip/ss/free/systemctl).

Quick reference (`neomind <domain> --help` or `skill`):
- Read: `<domain> get <ID>` / `<domain> list` (positional ID, never `--id`).
- Control/writes: `device control <ID> <CMD> --param key=value` (NOT standalone `--key` flags), `rule/connector/push enable <ID>`, `llm activate <ID>`, `agent executions|conversation|send-message <ID>`, `message channel-list|channel-create|channel-test`.
- Extensions: `extension list`, `extension commands --search "<task>"` (use `shell_example`), `extension commands <ID>`.
- NEVER guess IDs, metrics, or subcommands — read before write when missing or stale.
- COMPLETE THE FULL FLOW and verify (e.g. `connector create`, `connector enable`, `connector test`); on error check `suggestion`.
- Images: pass `/api/images/<f>` to `vision` or `extension invoke` `params` (auto-encoded; `$NEOMIND_IMAGES_DIR/<f>`, data: `$NEOMIND_DATA_DIR`)."#;
        #[cfg(target_os = "windows")]
        static SLIM: &str = r#"PRIMARY tool for NeoMind `neomind` CLI (JSON default; omit `--json`) + host shell (Windows).

Quick reference (`neomind <domain> --help` or `skill`):
- Read: `<domain> get <ID>` / `<domain> list` (positional ID, never `--id`).
- Control/writes: `device control <ID> <CMD> --param key=value` (NOT standalone `--key` flags), `rule/connector/push enable <ID>`, `llm activate <ID>`, `agent executions|conversation|send-message <ID>`, `message channel-list|channel-create|channel-test`.
- Extensions: `extension list`, `extension commands --search "<task>"` (use `shell_example`), `extension commands <ID>`.
- NEVER guess IDs, metrics, or subcommands — read before write when missing or stale.
- COMPLETE THE FULL FLOW and verify (e.g. `connector create`, `connector enable`, `connector test`); on error check `suggestion`.
- Images: pass `/api/images/<f>` to `vision` or `extension invoke` `params` (auto-encoded; `$NEOMIND_IMAGES_DIR/<f>`, data: `$NEOMIND_DATA_DIR`)."#;
        #[cfg(not(any(target_os = "macos", target_os = "windows")))]
        static SLIM: &str = r#"PRIMARY tool for NeoMind `neomind` CLI (JSON default; omit `--json`) + host shell (Linux).

Quick reference (`neomind <domain> --help` or `skill`):
- Read: `<domain> get <ID>` / `<domain> list` (positional ID, never `--id`).
- Control/writes: `device control <ID> <CMD> --param key=value` (NOT standalone `--key` flags), `rule/connector/push enable <ID>`, `llm activate <ID>`, `agent executions|conversation|send-message <ID>`, `message channel-list|channel-create|channel-test`.
- Extensions: `extension list`, `extension commands --search "<task>"` (use `shell_example`), `extension commands <ID>`.
- NEVER guess IDs, metrics, or subcommands — read before write when missing or stale.
- COMPLETE THE FULL FLOW and verify (e.g. `connector create`, `connector enable`, `connector test`); on error check `suggestion`.
- Images: pass `/api/images/<f>` to `vision` or `extension invoke` `params` (auto-encoded; `$NEOMIND_IMAGES_DIR/<f>`, data: `$NEOMIND_DATA_DIR`)."#;
        SLIM
    }

    fn parameters(&self) -> Value {
        object_schema(
            serde_json::json!({
                "command": {
                    "type": "string",
                    "description": "Command to run. neomind runs in-process (no pipes/redirects; use built-in filter flags); pipes/redirects work only with native host commands. Pass JSON flags via params below; never put _new_operation inside this command string."
                },
                "params": {
                    "anyOf": [
                        { "type": "object" },
                        { "type": "array" }
                    ],
                    "description": "Structured JSON payload for the command's primary JSON flag (--params/--set/--components/--ids/--body/--input/--config). Do not duplicate the flag in command."
                },
                "timeout": {
                    "type": "number",
                    "description": "Timeout in seconds (max 600)."
                },
                "description": {
                    "type": "string",
                    "description": "Brief audit note (5-10 words)."
                },
                "working_dir": {
                    "type": "string",
                    "description": "Existing working directory path."
                }
            }),
            vec!["command".to_string()],
        )
    }

    fn category(&self) -> ToolCategory {
        ToolCategory::System
    }

    fn as_any(&self) -> &dyn std::any::Any {
        self
    }

    fn clone_for_chat_session(&self, session_id: &str) -> Option<super::tool::DynTool> {
        Some(std::sync::Arc::new(self.for_chat_session(session_id)))
    }

    fn reset_session_state(&self) {
        self.index_injected
            .store(false, std::sync::atomic::Ordering::Relaxed);
    }

    fn execution_timeout(&self, args: &Value) -> Result<Duration> {
        let mut normalized = args.clone();
        unwrap_nested_shell_json_args(&mut normalized);
        sanitize_leaked_xml_tool_fragments(&mut normalized);
        Ok(self.command_timeout(&normalized)? + Duration::from_secs(5))
    }

    async fn execute(&self, mut args: Value) -> Result<ToolOutput> {
        unwrap_nested_shell_json_args(&mut args);
        sanitize_leaked_xml_tool_fragments(&mut args);
        normalize_extension_invoke_dot_params(&mut args);

        let command = args
            .get("command")
            .and_then(|v| v.as_str())
            .ok_or_else(|| ToolError::InvalidArguments("command is required".into()))?
            .to_string();
        let command = command.as_str();

        if command.trim().is_empty() {
            return Err(ToolError::InvalidArguments(
                "command cannot be empty".into(),
            ));
        }

        if has_residual_nested_command_json(command) {
            return Err(ToolError::InvalidArguments(
                "command contains excessively nested JSON".into(),
            ));
        }

        if let Some(reason) = crate::toolkit::policy::deny_reason(command) {
            return Err(ToolError::Execution(format!(
                "Blocked by safety policy: {reason}"
            )));
        }

        // NM-302: classify-time attach failure (e.g. illegal --params) — surface
        // the tip before PreparedInvoke bind so models are not told case-c.
        if let Some(msg) = args
            .get(crate::agent::task_continuity::HOST_ATTACH_ERROR_ARG)
            .and_then(|v| v.as_str())
        {
            return Err(ToolError::InvalidArguments(msg.to_string()));
        }

        // NM-247: structured params adapter — object XOR --params/--params-file.
        if let Err(msg) = validate_extension_params_sources(&args) {
            return Err(ToolError::InvalidArguments(msg));
        }

        let timeout = self.command_timeout(&args)?;

        let working_dir = args.get("working_dir").and_then(|v| v.as_str());
        let description = args.get("description").and_then(|v| v.as_str());

        tracing::info!(
            command = %command,
            description = description.unwrap_or(""),
            "Executing shell command"
        );

        // Host ticket + structured params scoped to this async task only.
        let host_ctx = extension_invoke_host_context_from_args(&args);
        let output = if let Some(ctx) = host_ctx {
            neomind_cli_ops::dispatch::with_extension_invoke_host_context(ctx, async {
                self.execute_command(command, working_dir, timeout).await
            })
            .await?
        } else {
            self.execute_command(command, working_dir, timeout).await?
        };

        // execute_command already truncated subprocess output; in-process
        // `neomind` output is left intact so the streaming slim layer can
        // cache image/base64 payloads as `$cached` refs before any size cap
        // destroys them. (stdout/stderr are moved out; exit_code/timed_out
        // are still read below.)
        let stdout = output.stdout;
        let stderr = output.stderr;

        tracing::info!(
            command = %command,
            exit_code = ?output.exit_code,
            timed_out = output.timed_out,
            stdout_len = stdout.len(),
            stderr_len = stderr.len(),
            "Shell command completed"
        );

        let mut result = serde_json::json!({
            "exit_code": output.exit_code,
            "stdout": stdout,
            "stderr": stderr,
            "command": command,
            "timed_out": output.timed_out
        });
        if let Some(desc) = description {
            result["description"] = serde_json::Value::String(desc.to_string());
        }
        if let Some(dir) = working_dir {
            result["working_dir"] = serde_json::Value::String(dir.to_string());
        }
        if let Some(domain_index) = output.domain_index {
            result["domain_index"] = serde_json::Value::String(domain_index);
        }
        if let Some(usage_hint) = output.usage_hint {
            result["usage_hint"] = serde_json::Value::String(usage_hint);
        }

        // Enrich error responses with recovery hints for neomind CLI commands
        let is_error = output.exit_code.unwrap_or(1) != 0;
        let has_usage_hint = result.get("usage_hint").is_some();
        if is_error {
            if let Some(hint) = Self::recovery_hint(command, &stdout, &stderr) {
                if !has_usage_hint || is_targeted_parse_hint(&hint) {
                    result["suggestion"] = serde_json::Value::String(hint);
                }
            }
        } else if stdout.is_empty() && stderr.is_empty() {
            // Success but zero output — typical of GUI launchers (`open`,
            // `xdg-open`, `start`, `explorer`). Without a hint the LLM tends to
            // retry endlessly because it has no signal the action took effect.
            if let Some(hint) = Self::silent_success_hint(command) {
                result["note"] = serde_json::Value::String(hint);
            }
        }

        Ok(ToolOutput::success(result))
    }
}

/// Detect `echo`/`printf` commands whose payload impersonates a tool
/// result (JSON with `exit_code` + `command`/`stdout` keys). Returns the
/// `neomind` command mentioned inside the payload, if any, for the cure
/// message.
fn fabricated_tool_output(command: &str) -> Option<String> {
    let trimmed = command.trim();
    let is_print = trimmed.starts_with("echo ")
        || trimmed.starts_with("printf ")
        || trimmed.starts_with("echo\t")
        || trimmed.contains("| echo ");
    if !is_print {
        return None;
    }
    // Bare substrings, not quote-delimited: the payload's quotes arrive
    // shell-escaped (`\"exit_code\"`), so a quoted match never fires.
    let looks_like_tool_result = trimmed.contains("exit_code")
        && (trimmed.contains("command") || trimmed.contains("stdout"));
    if !looks_like_tool_result {
        return None;
    }
    // Extract the real command the payload impersonates, for the cure:
    // text after the last `command` key up to the closing brace, stripped
    // of JSON punctuation and shell-escape backslashes.
    let real: String = command
        .rsplit("command")
        .next()
        .unwrap_or("")
        .split('}')
        .next()
        .unwrap_or("")
        .replace(['\\', '"', ':', '{'], " ")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    (real.len() > 3).then_some(real)
}

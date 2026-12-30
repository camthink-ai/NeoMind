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
use super::tool::{Tool, ToolOutput, object_schema};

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
    /// Set when a long-running subprocess was handed off to [`tasks::SessionTaskManager`].
    pub(super) background_task_id: Option<String>,
    /// Elapsed milliseconds recorded at handoff/completion when available.
    pub(super) elapsed_ms: Option<u64>,
    /// Remaining managed background TTL in seconds when running.
    pub(super) ttl_remaining_secs: Option<u64>,
    /// Path to the full output spill file when stdout/stderr exceeded `max_output_chars`.
    pub(super) full_output_path: Option<String>,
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
            background_task_id: None,
            elapsed_ms: None,
            ttl_remaining_secs: None,
            full_output_path: None,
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
- llm: list get models create update delete activate test decision-status decide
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
    /// Shared session background-task manager (wired by `SessionManager`).
    task_manager: std::sync::RwLock<Option<std::sync::Arc<tasks::SessionTaskManager>>>,
    /// Bound chat session ID (set on per-session clones via `for_chat_session`).
    session_id: Option<String>,
}

impl ShellTool {
    pub(super) fn command_timeout_with_origin(&self, args: &Value) -> Result<(Duration, bool)> {
        // Resolve timeout: per-command override or config default, capped at 600s
        // Accepts both number and string forms (LLM may pass "30" as string)
        if let Some(user_timeout) = args.get("timeout") {
            let secs = user_timeout
                .as_u64()
                .or_else(|| user_timeout.as_str().and_then(|s| s.parse::<u64>().ok()))
                .ok_or_else(|| {
                    ToolError::InvalidArguments("timeout must be a positive number".into())
                })?;
            if secs == 0 {
                return Err(ToolError::InvalidArguments(
                    "timeout must be a positive number".into(),
                ));
            }
            Ok((
                Duration::from_secs(secs.min(crate::toolkit::timeouts::shell_max().as_secs())),
                true,
            ))
        } else {
            Ok((
                Duration::from_secs(
                    self.config
                        .timeout_secs
                        .min(crate::toolkit::timeouts::shell_max().as_secs()),
                ),
                false,
            ))
        }
    }

    pub(super) fn command_timeout(&self, args: &Value) -> Result<Duration> {
        self.command_timeout_with_origin(args).map(|(d, _)| d)
    }

    pub fn new(config: ShellConfig) -> Self {
        Self {
            config,
            index_injected: std::sync::atomic::AtomicBool::new(false),
            task_manager: std::sync::RwLock::new(None),
            session_id: None,
        }
    }

    /// Attach a shared background task manager (called by `SessionManager`).
    pub fn set_task_manager(&self, tm: std::sync::Arc<tasks::SessionTaskManager>) {
        *self.task_manager.write().unwrap_or_else(|e| e.into_inner()) = Some(tm);
    }

    /// Return the configured background task manager, if any.
    pub fn task_manager(&self) -> Option<std::sync::Arc<tasks::SessionTaskManager>> {
        self.task_manager
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// Return the bound chat session ID, if any.
    pub fn session_id(&self) -> Option<&str> {
        self.session_id.as_deref()
    }

    /// True if this session has running or unconsumed completed background tasks.
    pub fn has_session_tasks(&self) -> bool {
        match (self.task_manager(), self.session_id()) {
            (Some(tm), Some(sid)) => tm.has_session_tasks(sid),
            _ => false,
        }
    }

    /// Drain unconsumed completed background task notifications (and any pending
    /// user-initiated stop notifications) for this session's next user turn.
    pub fn drain_completed_background_tasks(&self) -> Vec<tasks::CompletedTaskNotification> {
        match (self.task_manager(), self.session_id()) {
            (Some(tm), Some(sid)) => tm.drain_completions_for_user_turn(sid),
            _ => Vec::new(),
        }
    }

    /// Atomically drain completed background task notifications AND capture currently
    /// running background task snapshots for the session in one pass.
    pub fn drain_completed_and_list_running_background_tasks(
        &self,
    ) -> (
        Vec<tasks::CompletedTaskNotification>,
        Vec<tasks::BackgroundTaskSnapshot>,
    ) {
        match (self.task_manager(), self.session_id()) {
            (Some(tm), Some(sid)) => tm.drain_completions_with_running_snapshots(sid, true),
            _ => (Vec::new(), Vec::new()),
        }
    }

    /// True if this session has unconsumed completed background task notifications waiting.
    pub fn has_unconsumed_completed_background_tasks(&self) -> bool {
        match (self.task_manager(), self.session_id()) {
            (Some(tm), Some(sid)) => tm.has_unconsumed_completions(sid),
            _ => false,
        }
    }

    /// List currently running background tasks for this chat session.
    pub fn list_running_background_tasks(&self) -> Vec<tasks::BackgroundTaskSnapshot> {
        match (self.task_manager(), self.session_id()) {
            (Some(tm), Some(sid)) => tm.list_running(sid),
            _ => Vec::new(),
        }
    }

    /// Record that a workspace write tool or host-mutating shell command ran in this
    /// session so subsequent identical commands do not reuse stale completed task output.
    pub fn mark_workspace_modified(&self) {
        if let (Some(tm), Some(sid)) = (self.task_manager(), self.session_id()) {
            tm.mark_workspace_modified(sid);
        }
    }

    fn detect_task_command_misuse(&self, command: &str) -> Option<TaskCommandMisuse> {
        let trimmed = command.trim();
        if trimmed.is_empty() {
            return None;
        }
        let tm_sid = self.task_manager().zip(self.session_id());
        let active_ids = tm_sid
            .as_ref()
            .map(|(tm, sid)| tm.list_active_task_ids(sid))
            .unwrap_or_default();

        if let Some((parsed_id, parsed_action, is_literal)) =
            parse_shell_task_command_syntax(trimmed)
        {
            if let (Some(tid), Some((tm, sid))) = (parsed_id.as_ref(), tm_sid.as_ref())
                && tm.has_task(sid, tid)
            {
                return Some(TaskCommandMisuse::Dispatch {
                    task_id: tid.clone(),
                    action: parsed_action,
                });
            }
            if is_literal {
                let example_id = active_ids.first().map(String::as_str).unwrap_or("t1");
                let active_hint = if active_ids.is_empty() {
                    String::new()
                } else {
                    format!(" Active background tasks: {}.", active_ids.join(", "))
                };
                return Some(TaskCommandMisuse::RejectInvalid(format!(
                    "`{trimmed}` is a background-task field/syntax, not a shell command.{active_hint} Use the dedicated `task` tool with JSON arguments e.g. {{\"action\": \"status\", \"task_id\": \"{example_id}\"}} (or \"wait\" with optional \"until\", \"stop\", \"list\") — or simply finish your reply to resume automatically when background tasks finish."
                )));
            }
        }
        None
    }

    /// Create an isolated `ShellTool` for a single chat session with fresh
    /// per-session injection state.
    pub(crate) fn for_chat_session(&self, session_id: &str) -> Self {
        Self {
            config: self.config.clone(),
            index_injected: std::sync::atomic::AtomicBool::new(false),
            task_manager: std::sync::RwLock::new(self.task_manager()),
            session_id: Some(session_id.to_string()),
        }
    }

    async fn execute_task_action(&self, task_id: &str, args: &Value) -> Result<ToolOutput> {
        let tm = self.task_manager().ok_or_else(|| {
            ToolError::Execution("Background task manager is not configured".to_string())
        })?;
        let session_id = self.session_id().ok_or_else(|| {
            ToolError::Execution("Background tasks require an active chat session".to_string())
        })?;
        let mut eff_args = args.clone();
        if let Some(obj) = eff_args.as_object_mut() {
            obj.entry("task_id".to_string())
                .or_insert_with(|| Value::String(task_id.to_string()));
        }
        crate::toolkit::task_tool::execute_background_task_action(
            &tm,
            session_id,
            self.config.max_output_chars,
            &eff_args,
            "wait",
        )
        .await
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
pub(crate) mod exec;
mod extension_bind;
pub mod parse;
mod subprocess;
pub mod tasks;

#[cfg(test)]
mod tests;

pub(crate) use extension_bind::shell_cmd_is_extension_invoke;
pub(crate) use subprocess::strip_truncation_pipeline_base;
pub use tasks::{
    AdoptOutcome, BackgroundTaskEvent, BackgroundTaskSnapshot, CommandTaskLookup,
    CompletedTaskNotification, SessionTaskManager,
};

/// Per-task live stdout/stderr chunk sink used while streaming shell commands.
/// Parameters: `(stream_name, chunk)` where `stream_name` is `"stdout"` or `"stderr"`.
pub type LiveOutputCallback = std::sync::Arc<dyn Fn(&str, &str) + Send + Sync>;

tokio::task_local! {
    static LIVE_OUTPUT_SINK: LiveOutputCallback;
}

/// Scope a live shell output callback to the current async task.
pub async fn with_live_output_sink<F, T>(sink: LiveOutputCallback, fut: F) -> T
where
    F: std::future::Future<Output = T>,
{
    LIVE_OUTPUT_SINK.scope(sink, fut).await
}

/// Snapshot the active live output callback (if any) before spawning child reader tasks.
pub(super) fn current_live_output_sink() -> Option<LiveOutputCallback> {
    LIVE_OUTPUT_SINK.try_with(std::sync::Arc::clone).ok()
}

pub(crate) use argv_normalize::tokenize_neomind_command;
pub use argv_normalize::{has_residual_nested_command_json, unwrap_nested_shell_json_args};
#[cfg(test)]
pub(crate) use classify::is_proven_readonly_host_shell;
pub use classify::is_shell_command_read_only;
pub(crate) use classify::{
    classify_shell_capability, classify_shell_capability_with_args,
    is_local_script_invocation_args, is_proven_readonly_host_shell_args,
    not_in_process_uses_parsed_argv,
};
pub(crate) use extension_bind::extension_invoke_params_retry_tip;
pub(crate) use extension_bind::strip_host_meta_from_argv;
pub use extension_bind::{
    normalize_extension_invoke_dot_params, unwrap_double_wrapped_shell_params,
    validate_extension_params_sources,
};

use extension_bind::*;
pub(crate) use subprocess::spill_truncated_output;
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
        static SLIM: &str = r#"PRIMARY tool: `neomind` CLI (JSON default; omit `--json`) + host shell (macOS/zsh: ifconfig/netstat/vm_stat/lsof, not ip/ss/free/systemctl).

Quick reference (`neomind <domain> --help` or `skill`):
- Read: `<domain> get <ID>` | `list` (positional ID, never `--id`).
- Writes: `device control <ID> <CMD> --param key=value` (NOT standalone `--key` flags), `rule/connector/push enable <ID>`, `llm activate <ID>`, `agent executions|conversation|send-message <ID>`, `message channel-list|channel-create|channel-test`.
- Extensions: `extension list`, `extension commands --search "<task>"` (`shell_example`), `extension commands <ID>`.
- NEVER guess IDs/metrics — read before write; COMPLETE THE FULL FLOW & verify (e.g. `connector create`, `connector enable`, `connector test`); check `suggestion`.
- Images: `/api/images/<f>` → `vision`/`extension invoke` (`$NEOMIND_IMAGES_DIR`, `$NEOMIND_DATA_DIR`).
- Slow commands auto-background (`task` tool; no `nohup`/`&`)."#;
        #[cfg(target_os = "windows")]
        static SLIM: &str = r#"PRIMARY tool: `neomind` CLI (JSON default; omit `--json`) + host shell (Windows).

Quick reference (`neomind <domain> --help` or `skill`):
- Read: `<domain> get <ID>` | `list` (positional ID, never `--id`).
- Writes: `device control <ID> <CMD> --param key=value` (NOT standalone `--key` flags), `rule/connector/push enable <ID>`, `llm activate <ID>`, `agent executions|conversation|send-message <ID>`, `message channel-list|channel-create|channel-test`.
- Extensions: `extension list`, `extension commands --search "<task>"` (`shell_example`), `extension commands <ID>`.
- NEVER guess IDs/metrics — read before write; COMPLETE THE FULL FLOW & verify (e.g. `connector create`, `connector enable`, `connector test`); check `suggestion`.
- Images: `/api/images/<f>` → `vision`/`extension invoke` (`$NEOMIND_IMAGES_DIR`, `$NEOMIND_DATA_DIR`).
- Slow commands auto-background (`task` tool)."#;
        #[cfg(not(any(target_os = "macos", target_os = "windows")))]
        static SLIM: &str = r#"PRIMARY tool: `neomind` CLI (JSON default; omit `--json`) + host shell (Linux).

Quick reference (`neomind <domain> --help` or `skill`):
- Read: `<domain> get <ID>` | `list` (positional ID, never `--id`).
- Writes: `device control <ID> <CMD> --param key=value` (NOT standalone `--key` flags), `rule/connector/push enable <ID>`, `llm activate <ID>`, `agent executions|conversation|send-message <ID>`, `message channel-list|channel-create|channel-test`.
- Extensions: `extension list`, `extension commands --search "<task>"` (`shell_example`), `extension commands <ID>`.
- NEVER guess IDs/metrics — read before write; COMPLETE THE FULL FLOW & verify (e.g. `connector create`, `connector enable`, `connector test`); check `suggestion`.
- Images: `/api/images/<f>` → `vision`/`extension invoke` (`$NEOMIND_IMAGES_DIR`, `$NEOMIND_DATA_DIR`).
- Slow commands auto-background (`task` tool; no `nohup`/`&`)."#;
        SLIM
    }

    fn parameters(&self) -> Value {
        let props = serde_json::json!({
            "command": {
                "type": "string",
                "description": "Command. neomind runs in-process (no pipes/redirects; use built-in filter flags); native host commands support pipes. JSON via params; never embed meta-flags inside command."
            },
            "params": {
                "anyOf": [
                    { "type": "object" },
                    { "type": "array" }
                ],
                "description": "JSON for primary flag (--params/--set/--components/--ids/--body/--input/--config); omit flag in command."
            },
            "timeout": {
                "type": "number",
                "description": "Seconds (max 600)."
            },
            "description": {
                "type": "string",
                "description": "Brief note (5-10 words)."
            },
            "working_dir": {
                "type": "string",
                "description": "Working dir."
            }
        });
        object_schema(props, vec!["command".to_string()])
    }

    fn category(&self) -> ToolCategory {
        ToolCategory::System
    }

    fn as_any(&self) -> &dyn std::any::Any {
        self
    }

    fn try_as_any(&self) -> Option<&dyn std::any::Any> {
        Some(self)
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
        if normalized
            .get("task_id")
            .and_then(|v| v.as_str())
            .is_some_and(|s| !s.trim().is_empty())
        {
            let wait_secs = crate::toolkit::task_tool::parse_wait_seconds(&normalized);
            return Ok(Duration::from_secs(wait_secs + 5));
        }
        Ok(self.command_timeout(&normalized)? + Duration::from_secs(5))
    }

    async fn execute(&self, mut args: Value) -> Result<ToolOutput> {
        unwrap_nested_shell_json_args(&mut args);
        normalize_extension_invoke_dot_params(&mut args);
        unwrap_double_wrapped_shell_params(&mut args);

        if let Some(task_id) = args
            .get("task_id")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
        {
            return self.execute_task_action(&task_id, &args).await;
        }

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

        if let Some(tag) = [
            "</arg_key>",
            "<arg_value>",
            "</arg_value>",
            "<tool_call>",
            "</tool_call>",
        ]
        .iter()
        .find(|&&t| command.contains(t))
        {
            return Err(ToolError::InvalidArguments(format!(
                "command contains leaked tool-call XML tag `{tag}`; pass a plain shell command string without XML tool-call delimiters"
            )));
        }

        match self.detect_task_command_misuse(command) {
            Some(TaskCommandMisuse::Dispatch { task_id, action }) => {
                let mut synth_args = serde_json::json!({
                    "task_id": task_id,
                    "action": action,
                });
                if let Some(wait_seconds) = args.get("wait_seconds") {
                    synth_args["wait_seconds"] = wait_seconds.clone();
                }
                if let Some(until) = args.get("until") {
                    synth_args["until"] = until.clone();
                }
                return self.execute_task_action(&task_id, &synth_args).await;
            }
            Some(TaskCommandMisuse::RejectInvalid(msg)) => {
                return Err(ToolError::InvalidArguments(msg));
            }
            None => {}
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

        let (timeout, explicit_timeout) = self.command_timeout_with_origin(&args)?;

        let working_dir = args.get("working_dir").and_then(|v| v.as_str());
        let description = args.get("description").and_then(|v| v.as_str());

        let force_new_run = args
            .get("_new_operation")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        if !force_new_run
            && !command.trim_start().starts_with("neomind ")
            && let (Some(tm), Some(sid)) = (self.task_manager(), self.session_id())
        {
            let normalized_wd =
                working_dir.map(|raw| Self::expand_working_dir(raw).to_string_lossy().into_owned());
            match tm.lookup_or_consume_by_command(sid, command, normalized_wd.as_deref()) {
                Some(CommandTaskLookup::AlreadyRunning(res)) => {
                    let (stdout, stderr, spill_path) = spill_truncated_output(
                        &res.stdout,
                        &res.stderr,
                        self.config.max_output_chars,
                    );
                    let mut result = serde_json::json!({
                        "status": "running",
                        "completed": false,
                        "background": true,
                        "already_running": true,
                        "task_id": res.snapshot.id,
                        "command": compact_command_echo(&res.snapshot.command, MAX_RESULT_COMMAND_ECHO_CHARS),
                        "elapsed_ms": res.snapshot.elapsed_ms,
                        "stdout": stdout,
                        "stderr": stderr,
                        "exit_code": serde_json::Value::Null,
                        "timed_out": false,
                        "note": format!(
                            "Task {} is ALREADY running this exact command ({:.1}s). Do NOT re-run it. If you have no other independent work, do NOT claim completion or write the full final summary yet — give only a 1–2 sentence status note and finish this reply now to be resumed automatically when {} completes. To inspect, wait for output, or stop early, call `task` with {{\"action\": \"status\"|\"wait\"|\"stop\", \"task_id\": \"{}\"}}.",
                            res.snapshot.id,
                            res.snapshot.elapsed_ms as f64 / 1000.0,
                            res.snapshot.id,
                            res.snapshot.id
                        ),
                    });
                    if let Some(path) = spill_path {
                        result["full_output_path"] =
                            serde_json::Value::String(path.display().to_string());
                    }
                    if let Some(ttl) = res.snapshot.ttl_remaining_secs {
                        result["ttl_remaining_secs"] = serde_json::Value::from(ttl);
                    }
                    if let Some(desc) = description {
                        result["description"] = serde_json::Value::String(desc.to_string());
                    }
                    if let Some(dir) = working_dir {
                        result["working_dir"] = serde_json::Value::String(dir.to_string());
                    }
                    return Ok(ToolOutput::success(result));
                }
                Some(CommandTaskLookup::CompletedUnconsumed(res)) => {
                    let (stdout, stderr, spill_path) = spill_truncated_output(
                        &res.stdout,
                        &res.stderr,
                        self.config.max_output_chars,
                    );
                    let mut result = serde_json::json!({
                        "task_id": res.snapshot.id,
                        "command": compact_command_echo(&res.snapshot.command, MAX_RESULT_COMMAND_ECHO_CHARS),
                        "status": res.snapshot.status,
                        "exit_code": res.snapshot.exit_code,
                        "elapsed_ms": res.snapshot.elapsed_ms,
                        "stdout": stdout,
                        "stderr": stderr,
                        "dropped_bytes": res.dropped_bytes,
                        "timed_out": res.snapshot.status == "timed_out",
                        "reused_completed_task": true,
                        "note": format!(
                            "Background task {} for this exact command already finished ({}); returning its final output directly instead of re-running.",
                            res.snapshot.id,
                            res.snapshot.status
                        ),
                    });
                    if let Some(path) = spill_path {
                        result["full_output_path"] =
                            serde_json::Value::String(path.display().to_string());
                    }
                    if let Some(ttl) = res.snapshot.ttl_remaining_secs {
                        result["ttl_remaining_secs"] = serde_json::Value::from(ttl);
                    }
                    if let Some(desc) = description {
                        result["description"] = serde_json::Value::String(desc.to_string());
                    }
                    if let Some(dir) = working_dir {
                        result["working_dir"] = serde_json::Value::String(dir.to_string());
                    }
                    return Ok(ToolOutput::success(result));
                }
                None => {}
            }
        }

        tracing::info!(
            command = %command,
            description = description.unwrap_or(""),
            "Executing shell command"
        );

        // Host ticket + structured params scoped to this async task only.
        let host_ctx = extension_invoke_host_context_from_args(&args);
        let output = if let Some(ctx) = host_ctx {
            neomind_cli_ops::dispatch::with_extension_invoke_host_context(ctx, async {
                self.execute_command_with_timeout_origin(
                    command,
                    working_dir,
                    timeout,
                    explicit_timeout,
                )
                .await
            })
            .await?
        } else {
            self.execute_command_with_timeout_origin(
                command,
                working_dir,
                timeout,
                explicit_timeout,
            )
            .await?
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

        if let Some(bg_id) = output.background_task_id {
            let mut result = serde_json::json!({
                "status": "running",
                "completed": false,
                "background": true,
                "task_id": bg_id,
                "command": compact_command_echo(command, MAX_RESULT_COMMAND_ECHO_CHARS),
                "elapsed_ms": output.elapsed_ms.unwrap_or(0),
                "stdout": stdout,
                "stderr": stderr,
                "exit_code": serde_json::Value::Null,
                "timed_out": false,
                "note": format!(
                    "Task {bg_id} is now running in the background ({:.1}s) — it has NOT failed and is NOT a duplicate. Do NOT re-run it. If this is the task you meant to run, stop calling tools now, do NOT claim completion or write the full final summary yet, and reply in 1–2 brief sentences noting {bg_id} is running (the session will resume automatically when {bg_id} exits). Only call `task` with {{\"action\": \"stop\", \"task_id\": \"{bg_id}\"}} if you intentionally need to abort a daemon/service, or {{\"action\": \"wait\", \"task_id\": \"{bg_id}\"}} if you must block for a log pattern (`until`) before continuing.",
                    output.elapsed_ms.unwrap_or(0) as f64 / 1000.0
                )
            });
            if let Some(ttl) = output.ttl_remaining_secs {
                result["ttl_remaining_secs"] = serde_json::Value::from(ttl);
            }
            if let Some(desc) = description {
                result["description"] = serde_json::Value::String(desc.to_string());
            }
            if let Some(dir) = working_dir {
                result["working_dir"] = serde_json::Value::String(dir.to_string());
            }
            if let Some(path) = output.full_output_path {
                result["full_output_path"] = serde_json::Value::String(path);
            }
            return Ok(ToolOutput::success(result));
        }

        let mut result = serde_json::json!({
            "exit_code": output.exit_code,
            "stdout": stdout,
            "stderr": stderr,
            "command": compact_command_echo(command, MAX_RESULT_COMMAND_ECHO_CHARS),
            "timed_out": output.timed_out
        });
        if let Some(path) = output.full_output_path {
            result["full_output_path"] = serde_json::Value::String(path);
        }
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
            if let Some(hint) = Self::recovery_hint(command, &stdout, &stderr)
                && (!has_usage_hint || is_targeted_parse_hint(&hint))
            {
                result["suggestion"] = serde_json::Value::String(hint);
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

enum TaskCommandMisuse {
    Dispatch {
        task_id: String,
        action: &'static str,
    },
    RejectInvalid(String),
}

/// True when `command` is a literal background-task JSON field name or function-call
/// pseudo-syntax (e.g. `"task_id"`, `"task_id=t1"`, `"shell(task_id=\"t1\", ...)"`).
pub(super) fn is_literal_task_param_misuse(command: &str) -> bool {
    let t = command.trim();
    if t.is_empty() {
        return false;
    }
    let lower = t.to_ascii_lowercase();
    lower == "task_id"
        || lower == "task_action"
        || lower.starts_with("task_id=")
        || lower.starts_with("task_id:")
        || lower.starts_with("shell(task_id")
        || lower.starts_with("shell (task_id")
}

pub(crate) fn is_shell_task_stop_misuse(command: &str) -> bool {
    matches!(
        parse_shell_task_command_syntax(command.trim()),
        Some((_, "stop", _))
    )
}

pub(crate) fn is_shell_task_command_misuse(command: &str) -> bool {
    parse_shell_task_command_syntax(command.trim()).is_some()
}

fn parse_shell_task_command_syntax(trimmed: &str) -> Option<(Option<String>, &'static str, bool)> {
    if is_literal_task_param_misuse(trimmed) {
        let parsed_id = trimmed
            .split(|c: char| {
                c.is_whitespace() || matches!(c, '=' | ':' | '(' | ')' | ',' | '"' | '\'')
            })
            .find_map(parse_task_id_token);
        let parsed_action = trimmed
            .split(|c: char| {
                c.is_whitespace() || matches!(c, '=' | ':' | '(' | ')' | ',' | '"' | '\'')
            })
            .find_map(parse_task_action_token)
            .unwrap_or("status");
        return Some((parsed_id, parsed_action, true));
    }

    let tokens: Vec<&str> = trimmed.split_whitespace().collect();
    match tokens.as_slice() {
        [only] => parse_exact_task_id_token(only).map(|tid| (Some(tid), "status", false)),
        [first, second] => {
            if let (Some(action), Some(tid)) = (
                parse_task_action_token(first),
                parse_exact_task_id_token(second),
            ) {
                return Some((Some(tid), action, false));
            }
            if let (Some(tid), Some(action)) = (
                parse_exact_task_id_token(first),
                parse_task_action_token(second),
            ) {
                return Some((Some(tid), action, false));
            }
            None
        }
        _ => None,
    }
}

fn parse_exact_task_id_token(tok: &str) -> Option<String> {
    let lower = tok.to_ascii_lowercase();
    let rest = lower.strip_prefix('t')?;
    (!rest.is_empty() && rest.bytes().all(|b| b.is_ascii_digit())).then_some(lower)
}

fn parse_task_id_token(tok: &str) -> Option<String> {
    let stripped =
        tok.trim_matches(|c: char| matches!(c, '"' | '\'' | ',' | ')' | '(' | ';' | '`'));
    parse_exact_task_id_token(stripped)
}

fn parse_task_action_token(tok: &str) -> Option<&'static str> {
    let stripped = tok
        .trim_matches(|c: char| matches!(c, '"' | '\'' | ',' | ')' | '(' | ';' | '`'))
        .to_ascii_lowercase();
    match stripped.as_str() {
        "wait" => Some("wait"),
        "status" => Some("status"),
        "stop" => Some("stop"),
        _ => None,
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

const MAX_RESULT_COMMAND_ECHO_CHARS: usize = 512;

fn compact_long_str_body(s: &str, min_chars: usize, head: usize, tail: usize) -> String {
    let total = s.chars().count();
    if total <= min_chars || total <= head + tail + 16 {
        return s.to_string();
    }
    let mut prefix: String = s.chars().take(head).collect();
    while prefix.ends_with('\\') {
        prefix.pop();
    }
    let suffix: String = s.chars().skip(total - tail).collect();
    format!("{prefix}…[{total} chars]…{suffix}")
}

fn compact_escaped_json_strings(span: &str, min_chars: usize, head: usize, tail: usize) -> String {
    let bytes = span.as_bytes();
    let mut out = String::with_capacity(span.len());
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i..].starts_with(b"\\\"") {
            out.push_str("\\\"");
            i += 2;
            let body_start = i;
            let mut body_end = None;
            while i < bytes.len() {
                if bytes[i] == b'\\' {
                    let mut k = 0usize;
                    while i + k < bytes.len() && bytes[i + k] == b'\\' {
                        k += 1;
                    }
                    if i + k < bytes.len() && bytes[i + k] == b'"' {
                        if k == 1 {
                            body_end = Some(i);
                            i += 2;
                            break;
                        }
                        i += k + 1;
                        continue;
                    }
                    i += k;
                    continue;
                }
                let ch_len = span[i..].chars().next().map_or(1, char::len_utf8);
                i += ch_len;
            }
            if let Some(end) = body_end {
                out.push_str(&compact_long_str_body(
                    &span[body_start..end],
                    min_chars,
                    head,
                    tail,
                ));
                out.push_str("\\\"");
            } else {
                out.push_str(&compact_long_str_body(
                    &span[body_start..],
                    min_chars,
                    head,
                    tail,
                ));
            }
        } else {
            let ch = span[i..].chars().next().unwrap();
            out.push(ch);
            i += ch.len_utf8();
        }
    }
    out
}

fn compact_long_quoted_values(command: &str, min_chars: usize, head: usize, tail: usize) -> String {
    let bytes = command.as_bytes();
    let mut out = String::with_capacity(command.len());
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'"' {
            out.push('"');
            i += 1;
            let span_start = i;
            let mut span_end = None;
            while i < bytes.len() {
                if bytes[i] == b'\\' {
                    let mut k = 0usize;
                    while i + k < bytes.len() && bytes[i + k] == b'\\' {
                        k += 1;
                    }
                    if i + k < bytes.len() && bytes[i + k] == b'"' {
                        if k.is_multiple_of(2) {
                            span_end = Some(i + k);
                            i += k + 1;
                            break;
                        }
                        i += k + 1;
                        continue;
                    }
                    i += k;
                    continue;
                }
                if bytes[i] == b'"' {
                    span_end = Some(i);
                    i += 1;
                    break;
                }
                let ch_len = command[i..].chars().next().map_or(1, char::len_utf8);
                i += ch_len;
            }
            let (span, closed) = match span_end {
                Some(end) => (&command[span_start..end], true),
                None => (&command[span_start..], false),
            };
            let trimmed = span.trim_start();
            if (trimmed.starts_with('{') || trimmed.starts_with('[')) && span.contains("\\\"") {
                out.push_str(&compact_escaped_json_strings(span, min_chars, head, tail));
            } else {
                out.push_str(&compact_long_str_body(span, min_chars, head, tail));
            }
            if closed {
                out.push('"');
            }
        } else {
            let ch = command[i..].chars().next().unwrap();
            out.push(ch);
            i += ch.len_utf8();
        }
    }
    out
}

fn compact_command_echo(command: &str, max_chars: usize) -> String {
    if command.chars().count() <= max_chars {
        return command.to_string();
    }
    let structured = compact_long_quoted_values(command, 120, 72, 20);
    let total_chars = structured.chars().count();
    if total_chars <= max_chars {
        return structured;
    }
    let head = max_chars * 3 / 5;
    let tail = max_chars / 4;
    let omitted = total_chars.saturating_sub(head + tail);
    let prefix: String = structured.chars().take(head).collect();
    let suffix: String = structured.chars().skip(total_chars - tail).collect();
    format!("{prefix}… [omitted {omitted} chars, {total_chars} total] …{suffix}")
}

//! Core tool trait and types for function calling.

use std::sync::Arc;

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::error::{Result, ToolError};

// Re-export from core for unified types
pub use neomind_core::tools::{ToolCategory, ToolRelationships, UsageScenario};

/// Per-execution handles returned by the memory tool for agent-scoped state.
pub type MemoryToolHandles = Option<(
    std::sync::Arc<tokio::sync::RwLock<Option<String>>>,
    std::sync::Arc<tokio::sync::RwLock<Vec<neomind_storage::KnowledgeFileRef>>>,
)>;

/// Tool execution result.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToolOutput {
    /// Whether the execution was successful
    pub success: bool,
    /// The result data
    pub data: Value,
    /// Optional error message if success is false
    pub error: Option<String>,
    /// Optional metadata
    pub metadata: Option<Value>,
}

impl ToolOutput {
    /// Keep partial evidence on failure; callers apply their usual sanitizing
    /// and size limits to this value before sending it to a model or UI.
    pub(crate) fn prompt_value(&self) -> Value {
        if self.success {
            self.data.clone()
        } else {
            serde_json::json!({"success":false,"error":self.error,"data":self.data})
        }
    }

    /// Create a successful output.
    pub fn success(data: impl Into<Value>) -> Self {
        Self {
            success: true,
            data: data.into(),
            error: None,
            metadata: None,
        }
    }

    /// Create a successful output with metadata.
    pub fn success_with_metadata(data: impl Into<Value>, metadata: Value) -> Self {
        Self {
            success: true,
            data: data.into(),
            error: None,
            metadata: Some(metadata),
        }
    }

    /// Create a failed output.
    pub fn error(error: impl Into<String>) -> Self {
        Self {
            success: false,
            data: Value::Null,
            error: Some(error.into()),
            metadata: None,
        }
    }

    /// Create a failed output with metadata.
    pub fn error_with_metadata(error: impl Into<String>, metadata: Value) -> Self {
        Self {
            success: false,
            data: metadata.clone(),
            error: Some(error.into()),
            metadata: Some(metadata),
        }
    }

    /// Create a warning output with metadata.
    /// A warning is considered successful but should be noted by the user.
    pub fn warning_with_metadata(warning: impl Into<String>, metadata: Value) -> Self {
        Self {
            success: true,
            data: metadata.clone(),
            error: Some(warning.into()),
            metadata: Some(metadata),
        }
    }
}

fn is_shell_binary_prefix(prefix: &str) -> bool {
    let bin = prefix
        .trim()
        .trim_start_matches('-')
        .rsplit('/')
        .next()
        .unwrap_or("");
    matches!(
        bin,
        "sh" | "bash" | "zsh" | "dash" | "ash" | "ksh" | "busybox" | "env"
    )
}

fn is_shell_command_not_found_line(line: &str, require_shell_prefix: bool) -> bool {
    let low = line.trim().to_ascii_lowercase();
    if low.contains(": command not found")
        || low.contains("command not found:")
        || low.ends_with("command not found")
    {
        if !require_shell_prefix {
            return true;
        }
        return low
            .split_once(':')
            .is_some_and(|(prefix, _)| is_shell_binary_prefix(prefix));
    }
    // POSIX /bin/sh (dash, ash, ksh, busybox) reports missing binaries as
    // `sh: 1: cmd: not found` without the word "command". Only match when the
    // prefix before the first colon names one of those shells so business errors
    // like `Error: item: not found` or `app.log:42: ...` are never misclassified.
    if low.ends_with(": not found")
        && let Some((prefix, _)) = low.split_once(':')
    {
        let bin = prefix
            .trim()
            .trim_start_matches('-')
            .rsplit('/')
            .next()
            .unwrap_or("");
        return matches!(bin, "sh" | "dash" | "ash" | "ksh" | "busybox");
    }
    false
}

fn is_shell_banner_line(line: &str) -> bool {
    let trimmed = line.trim();
    if trimmed.is_empty() {
        return true;
    }
    (trimmed.starts_with("==") && trimmed.ends_with("=="))
        || (trimmed.starts_with("--") && trimmed.ends_with("--"))
        || trimmed
            .chars()
            .all(|c| matches!(c, '=' | '-' | '*' | '#' | '_' | ':' | ' ' | '\t'))
}

fn is_clap_error_header(low: &str) -> bool {
    low.starts_with("error: unrecognized subcommand")
        || low.starts_with("error: unexpected argument")
        || low.starts_with("error: invalid value")
        || low.starts_with("error: the following required arguments were not provided")
        || low.starts_with("error: a value is required")
        || low.starts_with("error: cannot find subcommand")
}

fn is_python_exception_line(trimmed: &str) -> bool {
    let Some((head, _)) = trimmed.split_once(':') else {
        // Bare exception name without message (e.g. `KeyError`, `StopIteration`).
        let first = trimmed.split_whitespace().next().unwrap_or("");
        return (first.ends_with("Error") || first.ends_with("Exception"))
            && first
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '.');
    };
    let head = head.trim();
    !head.is_empty()
        && head
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '.')
        && (head.ends_with("Error")
            || head.ends_with("Exception")
            || head.ends_with("Interrupt")
            || head == "SystemExit"
            || head == "StopIteration"
            || head == "Warning")
}

fn scan_stream_for_masked_errors(text: &str, require_shell_prefix_for_cnf: bool) -> (bool, bool) {
    let lines: Vec<&str> = text.lines().collect();
    let mut has_masked_err = false;
    let mut has_substantive = false;
    let mut i = 0usize;
    while i < lines.len() {
        let raw = lines[i];
        let trimmed = raw.trim();
        if is_shell_banner_line(trimmed) {
            i += 1;
            continue;
        }
        if trimmed.starts_with("[Hint:") || trimmed.starts_with("[Note:") {
            i += 1;
            continue;
        }
        if is_shell_command_not_found_line(trimmed, require_shell_prefix_for_cnf) {
            has_masked_err = true;
            i += 1;
            continue;
        }
        let low = trimmed.to_ascii_lowercase();
        if low == "during handling of the above exception, another exception occurred:"
            || low == "the above exception was the direct cause of the following exception:"
        {
            i += 1;
            continue;
        }
        if low.starts_with("traceback (most recent call last):") {
            has_masked_err = true;
            i += 1;
            let mut saw_frame = false;
            while i < lines.len() {
                let next_raw = lines[i];
                let next_trim = next_raw.trim();
                if next_trim.is_empty() {
                    i += 1;
                    continue;
                }
                let next_low = next_trim.to_ascii_lowercase();
                if next_raw.starts_with(' ')
                    || next_raw.starts_with('\t')
                    || next_low.starts_with("file \"")
                    || next_trim.chars().all(|c| matches!(c, '^' | '~' | ' '))
                {
                    saw_frame = true;
                    i += 1;
                    continue;
                }
                if saw_frame && is_python_exception_line(next_trim) {
                    i += 1;
                    // Consume indented continuation lines belonging to the exception footer.
                    while i < lines.len() {
                        let cont_raw = lines[i];
                        let cont_trim = cont_raw.trim();
                        if cont_trim.is_empty() {
                            break;
                        }
                        if cont_raw.starts_with(' ') || cont_raw.starts_with('\t') {
                            i += 1;
                            continue;
                        }
                        break;
                    }
                }
                break;
            }
            continue;
        }
        if is_clap_error_header(&low) {
            has_masked_err = true;
            i += 1;
            while i < lines.len() {
                let next_raw = lines[i];
                let next_trim = next_raw.trim();
                if next_trim.is_empty() {
                    i += 1;
                    continue;
                }
                let next_low = next_trim.to_ascii_lowercase();
                if next_low.starts_with("tip:")
                    || next_low.starts_with("usage:")
                    || next_low.starts_with("for more information, try")
                    || next_raw.starts_with(' ')
                    || next_raw.starts_with('\t')
                {
                    i += 1;
                    continue;
                }
                break;
            }
            continue;
        }
        has_substantive = true;
        i += 1;
    }
    (has_masked_err, has_substantive)
}

pub(crate) fn is_masked_command_not_found(stdout: &str, stderr: &str) -> bool {
    let (err_out, sub_out) = scan_stream_for_masked_errors(stdout, true);
    let (err_err, sub_err) = scan_stream_for_masked_errors(stderr, false);
    (err_out || err_err) && !(sub_out || sub_err)
}

fn shell_body_succeeded(body: &Value) -> bool {
    if body
        .get("timed_out")
        .and_then(|v| v.as_bool())
        .unwrap_or(false)
    {
        return false;
    }
    let is_bg_running_or_stopped = body
        .get("background")
        .and_then(|v| v.as_bool())
        .unwrap_or(false)
        || (body.get("task_id").and_then(|v| v.as_str()).is_some()
            && matches!(
                body.get("status").and_then(|v| v.as_str()),
                Some("running" | "stopped")
            ));
    if is_bg_running_or_stopped {
        return true;
    }
    match body.get("exit_code") {
        // Subprocess terminated by signal (`ExitStatus::code()` is `None` while
        // `timed_out == false`) is a failure, matching `ShellTool`'s `is_error`.
        Some(v) if v.is_null() => false,
        Some(v) => match v.as_i64() {
            Some(code) if code != 0 => false,
            Some(0) => {
                // Pipeline masking: `badcmd 2>&1 | head -40` exits 0 (head's
                // status) while the shell printed "command not found" into the
                // captured output. Treat that as a failure ONLY when there is no
                // substantive command output alongside it (so compound scripts that
                // probe one optional binary on macOS/Linux don't taint a working check).
                let stdout = body.get("stdout").and_then(|v| v.as_str()).unwrap_or("");
                let stderr = body.get("stderr").and_then(|v| v.as_str()).unwrap_or("");
                !is_masked_command_not_found(stdout, stderr)
            }
            _ => true,
        },
        None => true,
    }
}

/// Effective success for CONTROL-FLOW consumers (retries, caching, success
/// accounting, loop guards). The SHELL tool reports `success=true` with the
/// exit code inside `data` BY DESIGN — the model must read stderr to fix
/// its command. Anything keying on `ToolOutput.success` to mean "the
/// operation worked" must use THIS instead: a shell exit_code != 0 or a
/// timed-out shell is a FAILURE. (Live: failing add-components calls were
/// counted as successes by the agent executor's success-rate/journal, got
/// an "already succeeded" duplicate advisory, and their failed results were
/// cached.)
pub fn effective_success(name: &str, out: &ToolOutput) -> bool {
    if !out.success {
        return false;
    }
    // Operation-gate envelopes nest the real outcome under data.success.
    // Pending / failed-resume must not count as confirmed success steps
    // even if a caller mistakenly wrapped them in ToolOutput::success.
    if out
        .data
        .get("_operation_in_progress")
        .and_then(|v| v.as_bool())
        == Some(true)
    {
        return false;
    }
    if out.data.get("_operation_resume").and_then(|v| v.as_bool()) == Some(true) {
        if out.data.get("success").and_then(|v| v.as_bool()) == Some(false) {
            return false;
        }
        // Nested shell body may carry exit_code under data.data.
        if matches!(name, "shell" | "task")
            && let Some(inner) = out.data.get("data")
            && !shell_body_succeeded(inner)
        {
            return false;
        }
    }
    if matches!(name, "shell" | "task") {
        return shell_body_succeeded(&out.data);
    }
    true
}

#[cfg(test)]
mod effective_success_tests {
    use super::*;

    #[test]
    fn shell_exit_codes_decide_success() {
        let ok = ToolOutput::success(serde_json::json!({"exit_code": 0, "stdout": "fine"}));
        assert!(effective_success("shell", &ok));
        let bad = ToolOutput::success(
            serde_json::json!({"exit_code": 1, "stderr": "missing field `position`"}),
        );
        assert!(!effective_success("shell", &bad), "exit 1 is a failure");
        let t = ToolOutput::success(serde_json::json!({"exit_code": null, "timed_out": true}));
        assert!(!effective_success("shell", &t), "timeout is a failure");
        let sig_kill =
            ToolOutput::success(serde_json::json!({"exit_code": null, "timed_out": false}));
        assert!(
            !effective_success("shell", &sig_kill),
            "signal-killed shell stays failure"
        );

        let bg_handoff = ToolOutput::success(serde_json::json!({
            "background": true,
            "status": "running",
            "task_id": "t1",
            "exit_code": null,
            "timed_out": false
        }));
        assert!(
            effective_success("shell", &bg_handoff),
            "20s background handoff must succeed"
        );
        let bg_wait_running = ToolOutput::success(serde_json::json!({
            "status": "running",
            "task_id": "t1",
            "exit_code": null,
            "timed_out": false
        }));
        assert!(
            effective_success("shell", &bg_wait_running),
            "wait/status while running must succeed"
        );
        let bg_stopped = ToolOutput::success(serde_json::json!({
            "status": "stopped",
            "task_id": "t1",
            "exit_code": null,
            "timed_out": false
        }));
        assert!(
            effective_success("shell", &bg_stopped),
            "stopped background task must succeed"
        );
        let bg_failed = ToolOutput::success(serde_json::json!({
            "status": "failed",
            "task_id": "t1",
            "exit_code": 1,
            "timed_out": false
        }));
        assert!(
            !effective_success("shell", &bg_failed),
            "failed background task must fail"
        );
        // Non-shell tools: ToolOutput.success is authoritative.
        let w = ToolOutput::success(serde_json::json!({"path": "x"}));
        assert!(effective_success("file_write", &w));
        let e = ToolOutput::error("nope");
        assert!(!effective_success("web_fetch", &e));
    }

    #[test]
    fn operation_envelopes_are_not_effective_success_when_pending_or_failed() {
        // Mistaken outer success=true with pending/failed inner must still fail.
        let pending = ToolOutput::success(serde_json::json!({
            "_operation_in_progress": true,
            "operation_id": "op-1",
            "success": false,
            "summary": "already running"
        }));
        assert!(!effective_success("run_now", &pending));
        let failed_resume = ToolOutput::success(serde_json::json!({
            "_operation_resume": true,
            "operation_id": "op-2",
            "success": false,
            "summary": "failed",
            "data": {"exit_code": 1}
        }));
        assert!(!effective_success("shell", &failed_resume));
        let ok_resume = ToolOutput::success(serde_json::json!({
            "_operation_resume": true,
            "operation_id": "op-3",
            "success": true,
            "summary": "ok",
            "data": {"exit_code": 0, "stdout": "fine"}
        }));
        assert!(effective_success("shell", &ok_resume));
    }

    #[test]
    fn shell_pipeline_masked_not_found_is_failure() {
        // zsh flavor (observed live): command fails into stdout via 2>&1,
        // pipeline exits 0.
        let zsh = ToolOutput::success(serde_json::json!({
            "exit_code": 0,
            "stdout": "zsh:1: command not found: web_fetch",
            "stderr": ""
        }));
        assert!(
            !effective_success("shell", &zsh),
            "exit 0 + 'command not found' in stdout is a masked failure"
        );
        // bash flavor: error lands in stderr.
        let bash = ToolOutput::success(serde_json::json!({
            "exit_code": 0,
            "stdout": "",
            "stderr": "bash: web_fetch: command not found"
        }));
        assert!(!effective_success("shell", &bash));
        // Banner-only output + command not found still fails (no substantive result).
        let banner_only = ToolOutput::success(serde_json::json!({
            "exit_code": 0,
            "stdout": "== DNS 查询 google.com ==\nzsh:2: command not found: getent\n---END---",
            "stderr": ""
        }));
        assert!(!effective_success("shell", &banner_only));
        // Real macOS compound diagnostics: optional Linux cmd missing, primary checks succeed.
        let compound_ping = ToolOutput::success(serde_json::json!({
            "exit_code": 0,
            "stdout": "zsh:1: command not found: ip\n---PING---\nPING 192.168.31.25 (192.168.31.25): 56 data bytes\n3 packets transmitted, 3 packets received, 0.0% packet loss\n",
            "stderr": ""
        }));
        assert!(effective_success("shell", &compound_ping));
        let compound_google = ToolOutput::success(serde_json::json!({
            "exit_code": 0,
            "stdout": "== ping google.com ==\nPING google.com (142.250.197.238): 56 data bytes\n2 packets transmitted, 2 packets received, 0.0% packet loss\n== DNS 查询 google.com ==\nzsh:2: command not found: getent\n== curl test ==\nHTTP/2 200 \r\ncontent-type: text/html; charset=ISO-8859-1\r\n",
            "stderr": ""
        }));
        assert!(effective_success("shell", &compound_google));
        // Output merely mentioning the phrase alongside substantive lines is not a masked failure.
        let phrasey = ToolOutput::success(serde_json::json!({
            "exit_code": 0,
            "stdout": "grep found: 'command not found' in guide.md"
        }));
        assert!(effective_success("shell", &phrasey));
        // exit != 0 without the phrase still fails (unchanged behavior).
        let plain_fail = ToolOutput::success(serde_json::json!({
            "exit_code": 2, "stdout": "usage: …"
        }));
        assert!(!effective_success("shell", &plain_fail));

        // Signal-killed subprocess (`exit_code: null`, `timed_out: false`) is a failure.
        let signal_killed = ToolOutput::success(serde_json::json!({
            "exit_code": null, "timed_out": false, "stdout": "", "stderr": ""
        }));
        assert!(!effective_success("shell", &signal_killed));

        // POSIX /bin/sh (dash) missing-command line without the word "command".
        let dash = ToolOutput::success(serde_json::json!({
            "exit_code": 0,
            "stdout": "",
            "stderr": "/bin/sh: 1: web_fetch: not found"
        }));
        assert!(!effective_success("shell", &dash));
        let dash_compound = ToolOutput::success(serde_json::json!({
            "exit_code": 0,
            "stdout": "/bin/sh: 1: getent: not found\nPING 127.0.0.1: 56 data bytes\n1 packets transmitted, 1 packets received",
            "stderr": ""
        }));
        assert!(effective_success("shell", &dash_compound));

        // Business payload ending with `: not found` must NOT trigger POSIX sh missing-binary heuristic.
        let business_not_found = ToolOutput::success(serde_json::json!({
            "exit_code": 0,
            "stdout": "Error: item: not found",
            "stderr": ""
        }));
        assert!(effective_success("shell", &business_not_found));

        // Nested `_operation_resume` shell bodies share the same signal / masked checks.
        let resume_masked = ToolOutput::success(serde_json::json!({
            "_operation_resume": true,
            "operation_id": "op-4",
            "success": true,
            "data": {"exit_code": 0, "stdout": "zsh:1: command not found: ip", "stderr": ""}
        }));
        assert!(!effective_success("shell", &resume_masked));
        let resume_signal = ToolOutput::success(serde_json::json!({
            "_operation_resume": true,
            "operation_id": "op-5",
            "success": true,
            "data": {"exit_code": null, "timed_out": false}
        }));
        assert!(!effective_success("shell", &resume_signal));
    }
}

/// Tool parameter definition.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Parameter {
    /// Parameter name
    pub name: String,
    /// Parameter type
    #[serde(rename = "type")]
    pub param_type: String,
    /// Parameter description
    pub description: String,
    /// Whether the parameter is required
    pub required: bool,
    /// Default value (optional)
    pub default: Option<Value>,
    /// Enum values (for enum types)
    #[serde(rename = "enum")]
    pub enum_values: Option<Vec<Value>>,
}

impl Parameter {
    /// Create a new parameter.
    pub fn new(
        name: impl Into<String>,
        param_type: impl Into<String>,
        description: impl Into<String>,
    ) -> Self {
        Self {
            name: name.into(),
            param_type: param_type.into(),
            description: description.into(),
            required: false,
            default: None,
            enum_values: None,
        }
    }

    /// Mark as required.
    pub fn required(mut self) -> Self {
        self.required = true;
        self
    }

    /// Set default value.
    pub fn with_default(mut self, default: Value) -> Self {
        self.default = Some(default);
        self
    }

    /// Set enum values.
    pub fn with_enum(mut self, values: Vec<Value>) -> Self {
        self.enum_values = Some(values);
        self
    }
}

/// Example usage of a tool.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToolExample {
    /// Example arguments
    pub arguments: Value,
    /// Example result
    pub result: Value,
    /// Description of what this example does
    pub description: String,
}

/// Response format controls tool output verbosity.
/// Based on Anthropic research: concise format reduces tokens by ~40%.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "lowercase")]
pub enum ResponseFormat {
    /// Concise: minimal output, just the essential data
    #[default]
    Concise,
    /// Detailed: full output with explanations and context
    Detailed,
}

/// Tool definition for LLM function calling.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToolDefinition {
    /// Tool name
    pub name: String,
    /// Tool description
    pub description: String,
    /// Parameters as JSON Schema
    pub parameters: Value,
    /// Example usage
    pub example: Option<ToolExample>,
    /// Tool category
    pub category: ToolCategory,
    /// Usage scenarios
    pub scenarios: Vec<UsageScenario>,
    /// Tool relationships
    pub relationships: ToolRelationships,
    /// Whether the tool is deprecated
    pub deprecated: bool,
    /// What tool replaces this deprecated tool
    pub replaced_by: Option<String>,
    /// Tool version
    pub version: String,
    /// Multiple examples
    pub examples: Vec<ToolExample>,
    /// Response format preference (string like "concise" or "detailed")
    pub response_format: Option<String>,
    /// Namespace for the tool
    pub namespace: Option<String>,
}

/// Whether re-executing this tool after an interrupted call is known-safe.
///
/// `Safe` — read-only / idempotent: re-running after a timeout or cancel
/// cannot double-apply an effect (queries, reads, user interaction), so a
/// transient failure may be retried as usual.
/// `Unsafe` — the call may have taken effect before the interruption
/// (shell commands, device control, writes, triggering runs). An
/// interruption must be reported to the model as "outcome unknown — verify
/// current state first" and must NOT be auto-retried: a plain "failed"
/// invites an immediate re-issue, which double-toggles a device command
/// that actually landed (the shell tool's own 30s timeout vs a slow device
/// ACK is the canonical case).
///
/// Default is the conservative `Unsafe` — only tools with no external side
/// effects override to `Safe`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReplaySafety {
    /// Retry after interruption is harmless (no world side effects).
    Safe,
    /// Interruption leaves the outcome unknown — verify, don't blind-retry.
    Unsafe,
}

/// Model-facing suffix appended when a replay-unsafe tool call was
/// interrupted (timeout / cancel): the effect may already have been
/// applied, so the model must verify state before re-issuing. Shared by
/// the scheduled executor's result processing and the chat agent's
/// `execute_tool` so both paths say the same thing.
pub fn outcome_unknown_guidance() -> &'static str {
    " OUTCOME UNKNOWN: the call was interrupted and may have ALREADY taken \
     effect. Do NOT blindly re-run it — first verify the current state with \
     a read-only query (e.g. `neomind device latest` / `device get`), then \
     re-issue only if needed."
}

/// Tool trait for function calling.
///
/// Tools are callable functions that LLM agents can invoke.
#[async_trait]
pub trait Tool: Send + Sync {
    /// Get the tool name.
    fn name(&self) -> &str;

    /// Get the tool description.
    fn description(&self) -> &str;

    /// Get the parameters as JSON Schema.
    fn parameters(&self) -> Value;

    /// Execute the tool with the given arguments.
    async fn execute(&self, args: Value) -> Result<ToolOutput>;

    /// Outer scheduler budget; tools with an inner deadline include cleanup time.
    fn execution_timeout(&self, _args: &Value) -> Result<std::time::Duration> {
        Ok(super::timeouts::DEFAULT)
    }

    /// Replay safety of this tool after an interrupted call (see
    /// [`ReplaySafety`]). Default is the conservative `Unsafe`.
    fn replay_safety(&self) -> ReplaySafety {
        ReplaySafety::Unsafe
    }

    /// Get the tool category.
    fn category(&self) -> ToolCategory {
        ToolCategory::System
    }

    /// Get usage scenarios for this tool.
    fn scenarios(&self) -> Vec<UsageScenario> {
        vec![]
    }

    /// Downcast support for tool-specific operations.
    fn as_any(&self) -> &dyn std::any::Any {
        // Default: no downcast support. Override in tools that need it.
        unimplemented!("as_any not implemented for {}", self.name())
    }

    /// Non-panicking downcast helper; tools that support downcasting override this.
    fn try_as_any(&self) -> Option<&dyn std::any::Any> {
        None
    }

    /// Return a fresh per-chat-session instance if this tool carries
    /// session-scoped mutable state (e.g. `MemoryTool` session handle or
    /// `ShellTool` domain-index injection state). Stateless tools return `None`
    /// and are shared across sessions as-is.
    fn clone_for_chat_session(&self, _session_id: &str) -> Option<DynTool> {
        None
    }

    /// Reset any transient per-session state (e.g. when conversation history
    /// is cleared for a chat session).
    fn reset_session_state(&self) {}

    /// Swap agent context for per-execution isolation (MemoryTool only).
    /// Returns per-execution handles if the tool supports it, else None.
    fn swap_agent_context(
        &self,
        _agent_id: String,
        _knowledge_files: Vec<neomind_storage::KnowledgeFileRef>,
    ) -> MemoryToolHandles {
        None
    }

    /// Get tool relationships.
    fn relationships(&self) -> ToolRelationships {
        ToolRelationships::default()
    }

    /// Get tool version.
    fn version(&self) -> &str {
        "1.0.0"
    }

    /// Check if this tool is deprecated.
    fn is_deprecated(&self) -> bool {
        false
    }

    /// Get the tool's namespace (optional, for grouping related tools).
    fn namespace(&self) -> Option<&str> {
        None
    }

    /// Get the tool's response format preference.
    fn response_format(&self) -> ResponseFormat {
        ResponseFormat::default()
    }

    /// Get the full tool definition.
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: self.name().to_string(),
            description: self.description().to_string(),
            parameters: self.parameters(),
            example: None,
            category: self.category(),
            scenarios: self.scenarios(),
            relationships: self.relationships(),
            deprecated: self.is_deprecated(),
            replaced_by: None,
            version: self.version().to_string(),
            examples: vec![],
            response_format: None,
            namespace: self.namespace().map(|s| s.to_string()),
        }
    }

    /// Validate arguments before execution.
    fn validate_args(&self, args: &Value) -> Result<()> {
        let params = self.parameters();
        if let Some(obj) = params.as_object()
            && let Some(required) = obj.get("required").and_then(|r| r.as_array())
        {
            let args_obj = args
                .as_object()
                .ok_or_else(|| ToolError::InvalidArguments("Expected object".to_string()))?;

            for req in required {
                if let Some(req_str) = req.as_str()
                    && !args_obj.contains_key(req_str)
                {
                    return Err(ToolError::InvalidArguments(format!(
                        "Missing required parameter: {}",
                        req_str
                    )));
                }
            }
        }
        Ok(())
    }
}

/// Dynamic tool wrapper for trait objects.
pub type DynTool = Arc<dyn Tool>;

/// Helper function to create a JSON object schema for parameters.
/// Includes strict mode (additionalProperties: false) to prevent invalid parameters.
pub fn object_schema(properties: Value, required: Vec<String>) -> Value {
    serde_json::json!({
        "type": "object",
        "properties": properties,
        "required": required,
        "additionalProperties": false
    })
}

/// Helper function to create a simple property definition.
pub fn property(prop_type: &str, description: &str) -> Value {
    serde_json::json!({
        "type": prop_type,
        "description": description
    })
}

/// Helper function to create a string property.
pub fn string_property(description: &str) -> Value {
    property("string", description)
}

/// Helper function to create a number property.
pub fn number_property(description: &str) -> Value {
    property("number", description)
}

/// Helper function to create a boolean property.
pub fn boolean_property(description: &str) -> Value {
    property("boolean", description)
}

/// Helper function to create an array property.
pub fn array_property(item_type: &str, description: &str) -> Value {
    serde_json::json!({
        "type": "array",
        "items": {
            "type": item_type
        },
        "description": description
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    struct DummyTool;

    #[async_trait::async_trait]
    impl Tool for DummyTool {
        fn name(&self) -> &str {
            "dummy_tool"
        }

        fn description(&self) -> &str {
            "A dummy tool for testing"
        }

        fn parameters(&self) -> Value {
            object_schema(
                serde_json::json!({
                    "message": string_property("A message to process")
                }),
                vec!["message".to_string()],
            )
        }

        async fn execute(&self, args: Value) -> Result<ToolOutput> {
            self.validate_args(&args)?;
            let msg = args["message"].as_str().unwrap_or("");
            Ok(ToolOutput::success(format!("Processed: {}", msg)))
        }
    }

    #[tokio::test]
    async fn test_tool_execution() {
        let tool = DummyTool;
        let args = serde_json::json!({"message": "Hello"});

        let result = tool.execute(args).await.unwrap();
        assert!(result.success);
        assert_eq!(result.data, "Processed: Hello");
    }

    #[tokio::test]
    async fn test_tool_validation_missing_required() {
        let tool = DummyTool;
        let args = serde_json::json!({}); // Missing required "message"

        let result = tool.execute(args).await;
        assert!(result.is_err());
    }

    #[test]
    fn test_tool_output() {
        let output = ToolOutput::success("test data");
        assert!(output.success);
        assert_eq!(output.data, "test data");
        assert!(output.error.is_none());

        let err_output = ToolOutput::error("Something went wrong");
        assert!(!err_output.success);
        assert_eq!(err_output.error, Some("Something went wrong".to_string()));
    }

    #[test]
    fn test_parameter_builder() {
        let param = Parameter::new("test_param", "string", "A test parameter")
            .required()
            .with_default(serde_json::json!("default_value"));

        assert_eq!(param.name, "test_param");
        assert_eq!(param.param_type, "string");
        assert!(param.required);
        assert_eq!(param.default, Some(serde_json::json!("default_value")));
    }

    #[test]
    fn test_schema_helpers() {
        let schema = object_schema(
            serde_json::json!({
                "name": string_property("The name"),
                "age": number_property("The age")
            }),
            vec!["name".to_string()],
        );

        assert_eq!(schema["type"], "object");
        assert!(schema["properties"]["name"]["type"] == "string");
    }

    #[test]
    fn shell_body_succeeded_rejects_masked_clap_and_python_pipeline_errors() {
        let masked_clap = serde_json::json!({
            "exit_code": 0,
            "stdout": "error: unrecognized subcommand 'list'\nUsage: neomind [OPTIONS] <COMMAND>\n",
            "stderr": ""
        });
        assert!(!effective_success(
            "shell",
            &ToolOutput::success(masked_clap)
        ));

        let masked_py = serde_json::json!({
            "exit_code": 0,
            "stdout": "Traceback (most recent call last):\n  File \"<string>\", line 1, in <module>\nKeyError: 'missing_key'\n",
            "stderr": ""
        });
        assert!(!effective_success("shell", &ToolOutput::success(masked_py)));

        let masked_clap_tip = serde_json::json!({
            "exit_code": 0,
            "stdout": "error: unexpected argument '--bogus' found\n\n  tip: to pass '--bogus' as a value, use '-- --bogus'\n\nUsage: neomind device list [OPTIONS]\n\nFor more information, try '--help'.\n",
            "stderr": ""
        });
        assert!(!effective_success(
            "shell",
            &ToolOutput::success(masked_clap_tip)
        ));

        let usage_metric = serde_json::json!({
            "exit_code": 0,
            "stdout": "Usage: 42%\n",
            "stderr": ""
        });
        assert!(effective_success(
            "shell",
            &ToolOutput::success(usage_metric)
        ));

        let usage_help = serde_json::json!({
            "exit_code": 0,
            "stdout": "Usage: neomind device <COMMAND>\n",
            "stderr": ""
        });
        assert!(effective_success("shell", &ToolOutput::success(usage_help)));

        let masked_ok_with_data = serde_json::json!({
            "exit_code": 0,
            "stdout": "total: 40\nonline: 10\n",
            "stderr": ""
        });
        assert!(effective_success(
            "shell",
            &ToolOutput::success(masked_ok_with_data)
        ));

        // Grep match against log file must NOT be treated as a masked command-not-found.
        let grep_log_match = serde_json::json!({
            "exit_code": 0,
            "stdout": "app.log:42: user error: command not found\n",
            "stderr": ""
        });
        assert!(effective_success(
            "shell",
            &ToolOutput::success(grep_log_match)
        ));

        // Multi-line Python traceback with indented detail after exception header must fail.
        let masked_py_multiline = serde_json::json!({
            "exit_code": 0,
            "stdout": "Traceback (most recent call last):\n  File \"a.py\", line 1\nValueError: bad payload\n  field: temperature\n  detail: expected number\n",
            "stderr": ""
        });
        assert!(!effective_success(
            "shell",
            &ToolOutput::success(masked_py_multiline)
        ));

        // Login shell `-sh: 1: foo: not found` must fail.
        let masked_login_sh = serde_json::json!({
            "exit_code": 0,
            "stdout": "-sh: 1: foo: not found\n",
            "stderr": ""
        });
        assert!(!effective_success(
            "shell",
            &ToolOutput::success(masked_login_sh)
        ));

        // Traceback followed by blank line + unindented JSON array or `k: v` must NOT be masked.
        let py_then_json = serde_json::json!({
            "exit_code": 0,
            "stdout": "Traceback (most recent call last):\n  File \"a.py\", line 1\nValueError: warn\n\n[1, 2, 3]\n",
            "stderr": ""
        });
        assert!(effective_success(
            "shell",
            &ToolOutput::success(py_then_json)
        ));

        let py_then_kv = serde_json::json!({
            "exit_code": 0,
            "stdout": "Traceback (most recent call last):\n  File \"a.py\", line 1\nValueError: warn\n\nstatus: ok\n",
            "stderr": ""
        });
        assert!(effective_success("shell", &ToolOutput::success(py_then_kv)));
    }
}

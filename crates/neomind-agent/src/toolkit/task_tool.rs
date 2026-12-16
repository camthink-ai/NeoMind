//! Dedicated tool for inspecting, waiting on, and stopping session background tasks.
//!
//! Separated from [`super::shell::ShellTool`] so both `shell` and `task` keep 100%
//! static JSON schemas across every round and turn (preserving KV-cache prefixes
//! and preventing ≤3B models from passing task parameters into `shell.command`).

use std::sync::{Arc, RwLock};
use std::time::Duration;

use async_trait::async_trait;
use neomind_core::tools::ToolCategory;
use serde_json::Value;

use super::error::{Result, ToolError};
use super::shell::spill_truncated_output;
use super::shell::tasks::{self, SessionTaskManager};
use super::tool::{Tool, ToolOutput, object_schema};

/// Session-scoped tool for managing background tasks started by `shell`.
pub struct TaskTool {
    max_output_chars: usize,
    task_manager: RwLock<Option<Arc<SessionTaskManager>>>,
    session_id: Option<String>,
}

impl Default for TaskTool {
    fn default() -> Self {
        Self::new()
    }
}

impl TaskTool {
    /// Create a `TaskTool` with default output budget (10,000 chars).
    pub fn new() -> Self {
        Self::with_max_output_chars(10_000)
    }

    /// Create a `TaskTool` sharing `ShellConfig.max_output_chars`.
    pub fn with_max_output_chars(max_output_chars: usize) -> Self {
        Self {
            max_output_chars: max_output_chars.max(512),
            task_manager: RwLock::new(None),
            session_id: None,
        }
    }

    /// Attach a shared background task manager (called by `SessionManager`).
    pub fn set_task_manager(&self, tm: Arc<SessionTaskManager>) {
        *self.task_manager.write().unwrap_or_else(|e| e.into_inner()) = Some(tm);
    }

    /// Return the configured background task manager, if any.
    pub fn task_manager(&self) -> Option<Arc<SessionTaskManager>> {
        self.task_manager
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// Return the bound chat session ID, if any.
    pub fn session_id(&self) -> Option<&str> {
        self.session_id.as_deref()
    }

    /// Create an isolated `TaskTool` bound to `session_id`.
    pub(crate) fn for_chat_session(&self, session_id: &str) -> Self {
        Self {
            max_output_chars: self.max_output_chars,
            task_manager: RwLock::new(self.task_manager()),
            session_id: Some(session_id.to_string()),
        }
    }
}

pub(crate) fn parse_raw_wait_seconds(args: &Value) -> Option<u64> {
    args.get("wait_seconds").and_then(|v| {
        v.as_u64()
            .or_else(|| v.as_str().and_then(|s| s.trim().parse::<u64>().ok()))
    })
}

pub(crate) fn parse_wait_seconds(args: &Value) -> u64 {
    parse_raw_wait_seconds(args)
        .unwrap_or(tasks::DEFAULT_SOFT_HANDOFF_SECS)
        .clamp(1, 30)
}

fn extract_task_id(args: &Value) -> Option<String> {
    args.get("task_id")
        .or_else(|| args.get("id"))
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

fn extract_action<'a>(args: &'a Value, has_task_id: bool, default_with_id: &'a str) -> &'a str {
    if let Some(raw) = args
        .get("action")
        .or_else(|| args.get("task_action"))
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        raw
    } else if has_task_id {
        default_with_id
    } else {
        "list"
    }
}

/// Shared execution helper used by [`TaskTool`] and legacy `ShellTool` `task_id` fallbacks.
pub(crate) async fn execute_background_task_action(
    tm: &SessionTaskManager,
    session_id: &str,
    max_output_chars: usize,
    args: &Value,
    default_action_with_id: &str,
) -> Result<ToolOutput> {
    let task_id_opt = extract_task_id(args);
    let action = extract_action(args, task_id_opt.is_some(), default_action_with_id);

    if !matches!(action, "list" | "status" | "wait" | "stop") {
        return Err(ToolError::InvalidArguments(format!(
            "Invalid action '{action}': expected list, status, wait, or stop"
        )));
    }

    if action == "list" {
        let tasks = tm.list_session_tasks(session_id);
        let running_count = tasks.iter().filter(|t| t.status == "running").count();
        let total = tasks.len();
        return Ok(ToolOutput::success(serde_json::json!({
            "tasks": tasks,
            "running_count": running_count,
            "total": total,
        })));
    }

    let task_id = match task_id_opt {
        Some(id) => id,
        None => {
            if action == "status" {
                let tasks = tm.list_session_tasks(session_id);
                let running_count = tasks.iter().filter(|t| t.status == "running").count();
                let total = tasks.len();
                return Ok(ToolOutput::success(serde_json::json!({
                    "tasks": tasks,
                    "running_count": running_count,
                    "total": total,
                    "note": "No task_id provided; listing all background tasks in this session.",
                })));
            }
            let active = tm.list_active_task_ids(session_id);
            let hint = if active.is_empty() {
                "No active background tasks in this session.".to_string()
            } else {
                format!("Active background task IDs: {}.", active.join(", "))
            };
            return Err(ToolError::InvalidArguments(format!(
                "task_id is required for action `{action}`. {hint}"
            )));
        }
    };

    let until_trimmed = args
        .get("until")
        .and_then(|v| v.as_str())
        .map(SessionTaskManager::normalize_until_pattern)
        .filter(|s| !s.is_empty());

    let requested_wait_over_cap =
        action == "wait" && parse_raw_wait_seconds(args).is_some_and(|s| s > 30);

    let raw_res: Result<Option<tasks::TaskActionResult>> = match action {
        "wait" => {
            let wait_secs = parse_wait_seconds(args);
            tm.wait_until_opt(
                session_id,
                &task_id,
                Duration::from_secs(wait_secs),
                until_trimmed,
            )
            .await
        }
        "status" => Ok(tm.status_opt(session_id, &task_id)),
        "stop" => Ok(tm.stop_opt(session_id, &task_id, true).await),
        other => {
            return Err(ToolError::InvalidArguments(format!(
                "Invalid action '{other}': expected list, status, wait, or stop"
            )));
        }
    };

    let res = match raw_res {
        Ok(Some(r)) => r,
        Ok(None) => {
            return Ok(ToolOutput::success(serde_json::json!({
                "task_id": task_id,
                "status": "lost",
                "exit_code": serde_json::Value::Null,
                "stdout": "",
                "stderr": "",
                "dropped_bytes": 0,
                "timed_out": false,
                "note": format!(
                    "Background task `{task_id}` is no longer available (the server was restarted or the task expired). Re-run the command with `shell` if you still need its result."
                ),
            })));
        }
        Err(e) => return Err(e),
    };

    let (stdout, stderr, spill_path) =
        spill_truncated_output(&res.stdout, &res.stderr, max_output_chars);
    let mut payload = serde_json::json!({
        "task_id": res.snapshot.id,
        "command": res.snapshot.command,
        "status": res.snapshot.status,
        "exit_code": res.snapshot.exit_code,
        "elapsed_ms": res.snapshot.elapsed_ms,
        "stdout": stdout,
        "stderr": stderr,
        "dropped_bytes": res.dropped_bytes,
        "timed_out": res.snapshot.status == "timed_out",
    });
    if let Some(path) = spill_path {
        payload["full_output_path"] = Value::String(path.display().to_string());
    }
    let had_prior_output =
        stdout.is_empty() && stderr.is_empty() && !res.snapshot.output_tail.is_empty();
    if had_prior_output {
        payload["captured_output_tail"] = Value::String(res.snapshot.output_tail.clone());
    }
    if let (Some(matched), Some(pat)) = (res.matched_pattern, until_trimmed) {
        payload["matched_pattern"] = Value::Bool(matched);
        payload["until"] = Value::String(pat.to_string());
    }
    if res.matched_prior_output {
        payload["matched_prior_output"] = Value::Bool(true);
    }
    if res.snapshot.status == "running" {
        payload["completed"] = Value::Bool(false);
        payload["background"] = Value::Bool(true);
        if let Some(ttl) = res.snapshot.ttl_remaining_secs {
            payload["ttl_remaining_secs"] = Value::from(ttl);
        }
        let elapsed_s = res.snapshot.elapsed_ms as f64 / 1000.0;
        let is_silent_wait = action == "wait"
            && stdout.is_empty()
            && stderr.is_empty()
            && res.consecutive_empty_waits >= 1;
        if is_silent_wait {
            payload["silent_wait_streak"] = Value::from(res.consecutive_empty_waits);
        }
        let cap_suffix = if requested_wait_over_cap {
            " (note: each wait call is capped at 30s)"
        } else {
            ""
        };
        let note = match (res.matched_pattern, until_trimmed) {
            (Some(true), Some(pat)) if res.matched_prior_output => format!(
                "Pattern `{pat}` ALREADY appeared in earlier captured output (shown in `captured_output_tail`) — returned immediately without waiting ({elapsed_s:.1}s running). Proceed to your next step (e.g. probe the service or call `task({{\"action\": \"stop\", \"task_id\": \"{}\"}})`) instead of calling wait again.",
                res.snapshot.id
            ),
            (Some(true), Some(pat)) => format!(
                "Pattern `{pat}` matched while task {} is still running ({elapsed_s:.1}s). You can read stdout/stderr above, keep working, call `task` (`{{\"action\": \"stop\", \"task_id\": \"{}\"}}`) if it is a daemon, or — do NOT claim completion or write the full final summary yet — finish your reply to be resumed automatically on exit.",
                res.snapshot.id, res.snapshot.id
            ),
            (Some(false), Some(pat)) => format!(
                "Pattern `{pat}` did not appear within the wait window{cap_suffix}; task {} is still running ({elapsed_s:.1}s). You can wait longer via `task` (`{{\"action\": \"wait\", \"task_id\": \"{}\", \"until\": \"...\"}}`), call `stop` if it is a daemon, or — do NOT claim completion or write the full final summary yet — finish your reply to resume automatically when {} exits.",
                res.snapshot.id, res.snapshot.id, res.snapshot.id
            ),
            _ if is_silent_wait => {
                let prior_hint = if had_prior_output {
                    " Earlier output is shown in `captured_output_tail`."
                } else {
                    ""
                };
                format!(
                    "Zero new output arrived during this wait window ({elapsed_s:.1}s running, {} empty wait(s){cap_suffix}).{prior_hint} If this is a long-running service/daemon and the expected output already appeared, call `task` with `{{\"action\": \"stop\", \"task_id\": \"{}\"}}` instead of calling `wait` again; otherwise do NOT claim completion or write the full final summary yet — finish this reply to be resumed automatically on exit.",
                    res.consecutive_empty_waits, res.snapshot.id
                )
            }
            _ => format!(
                "Task {} is still running ({elapsed_s:.1}s). Do NOT re-run this command. If you have no other independent work, do NOT claim completion or write the full final summary yet — give only a 1–2 sentence status note and finish this reply now to be resumed automatically when {} completes. To inspect, wait for output, or stop early, call `task` with `{{\"action\": \"status\"|\"wait\"|\"stop\", \"task_id\": \"{}\"}}`.",
                res.snapshot.id, res.snapshot.id, res.snapshot.id
            ),
        };
        payload["note"] = Value::String(note);
    }
    Ok(ToolOutput::success(payload))
}

#[async_trait]
impl Tool for TaskTool {
    fn name(&self) -> &str {
        "task"
    }

    fn description(&self) -> &str {
        "Manage background tasks started by long-running `shell` commands in this session. Actions: `list` (all tasks), `status` (non-blocking output), `wait` (wait until exit or `until` regex matches stdout/stderr), `stop` (terminate). Completed tasks also auto-resume this conversation; call `task` only to inspect, wait for a log pattern, or stop early."
    }

    fn parameters(&self) -> Value {
        object_schema(
            serde_json::json!({
                "action": {
                    "type": "string",
                    "enum": ["list", "status", "wait", "stop"],
                    "description": "Operation: list (all session tasks), status (non-blocking output), wait (wait for exit or until pattern), or stop (terminate process)."
                },
                "task_id": {
                    "type": "string",
                    "description": "Background task ID (e.g. t1). Required for status, wait, stop."
                },
                "wait_seconds": {
                    "type": "number",
                    "description": "Max seconds to block for action=wait (1-30, default 20)."
                },
                "until": {
                    "type": "string",
                    "description": "Optional regex pattern for action=wait; returns early once matched in unread stdout or stderr."
                }
            }),
            vec!["action".to_string()],
        )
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
        Some(Arc::new(self.for_chat_session(session_id)))
    }

    fn execution_timeout(&self, args: &Value) -> Result<Duration> {
        let task_id_present = extract_task_id(args).is_some();
        let action = extract_action(args, task_id_present, "status");
        if action == "wait" {
            Ok(Duration::from_secs(parse_wait_seconds(args) + 5))
        } else {
            Ok(Duration::from_secs(10))
        }
    }

    async fn execute(&self, args: Value) -> Result<ToolOutput> {
        let tm = self.task_manager().ok_or_else(|| {
            ToolError::Execution("Background task manager is not configured".to_string())
        })?;
        let session_id = self.session_id().ok_or_else(|| {
            ToolError::Execution("Background tasks require an active chat session".to_string())
        })?;
        execute_background_task_action(&tm, session_id, self.max_output_chars, &args, "status")
            .await
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use crate::toolkit::registry::ToolRegistryBuilder;
    use crate::toolkit::shell::ShellConfig;
    use crate::toolkit::shell::tasks::{
        AdoptOutcome, ByteRing, STDERR_RING_BYTES, STDOUT_RING_BYTES,
    };
    use std::process::Stdio;
    use std::sync::Mutex;
    use std::time::Instant;
    use tokio::io::AsyncReadExt;
    use tokio::sync::Notify;

    #[test]
    fn task_tool_schema_is_static_four_fields() {
        let tool = TaskTool::new();
        assert_eq!(tool.name(), "task");
        let params = tool.parameters();
        let props = params["properties"].as_object().unwrap();
        assert_eq!(props.len(), 4);
        assert!(props.contains_key("action"));
        assert!(props.contains_key("task_id"));
        assert!(props.contains_key("wait_seconds"));
        assert!(props.contains_key("until"));
        assert_eq!(params["required"], serde_json::json!(["action"]));
    }

    #[test]
    fn task_tool_is_host_privileged_in_registry() {
        let registry = ToolRegistryBuilder::new()
            .with_shell_tool(Some(ShellConfig {
                enabled: true,
                ..Default::default()
            }))
            .build();
        assert!(registry.get("shell").is_some());
        assert!(registry.get("task").is_some());

        // Non-admin chat sessions disable HOST_PRIVILEGED_TOOLS -> task must be gated too.
        registry.set_host_tools_enabled(false);
        assert!(registry.is_disabled("shell"));
        assert!(registry.is_disabled("task"));
        assert!(
            registry
                .definitions_for_llm()
                .iter()
                .all(|d| d.name != "task")
        );

        registry.set_host_tools_enabled(true);
        let defs = registry.definitions_for_llm();
        assert!(defs.iter().any(|d| d.name == "task"));
    }

    #[tokio::test]
    async fn task_tool_list_wait_until_status_stop_and_lost() {
        let tm = Arc::new(SessionTaskManager::with_timeouts(
            Duration::from_millis(20),
            Duration::from_secs(10),
        ));
        let base = TaskTool::with_max_output_chars(4096);
        base.set_task_manager(Arc::clone(&tm));
        let sess_tool = base.for_chat_session("s-task-tool");
        let other_tool = base.for_chat_session("s-other");

        // Empty list initially
        let empty_list = sess_tool
            .execute(serde_json::json!({ "action": "list" }))
            .await
            .unwrap();
        assert_eq!(empty_list.data["total"], 0);
        assert_eq!(empty_list.data["running_count"], 0);

        // Missing task -> structured lost envelope
        let lost = sess_tool
            .execute(serde_json::json!({ "action": "status", "task_id": "t99" }))
            .await
            .unwrap();
        assert_eq!(lost.data["status"], "lost");
        assert_eq!(lost.data["task_id"], "t99");

        // Missing task_id for status/wait/stop -> InvalidArguments
        // status without task_id gracefully falls back to session task listing;
        // wait/stop without task_id still require an explicit task_id.
        let status_list = sess_tool
            .execute(serde_json::json!({ "action": "status" }))
            .await
            .expect("status without task_id falls back to list");
        assert_eq!(status_list.data["total"], 0);
        assert!(
            status_list.data["note"]
                .as_str()
                .unwrap_or("")
                .contains("listing all background tasks")
        );
        assert!(matches!(
            sess_tool
                .execute(serde_json::json!({ "action": "wait" }))
                .await,
            Err(ToolError::InvalidArguments(_))
        ));
        assert!(matches!(
            sess_tool
                .execute(serde_json::json!({ "action": "stop" }))
                .await,
            Err(ToolError::InvalidArguments(_))
        ));

        // Invalid action even without task_id -> explicit Invalid action error
        let invalid_err = sess_tool
            .execute(serde_json::json!({ "action": "bogus" }))
            .await
            .unwrap_err();
        match invalid_err {
            ToolError::InvalidArguments(msg) => {
                assert!(msg.contains("Invalid action 'bogus'"), "got: {msg}");
            }
            other => panic!("expected InvalidArguments, got {other:?}"),
        }

        // Spawn long process printing "READY port=9000" after 80ms, then staying alive.
        let mut cmd = tokio::process::Command::new("/bin/sh");
        cmd.arg("-c")
            .arg("sleep 0.08; echo 'READY port=9000'; sleep 10")
            .process_group(0);
        cmd.stdout(Stdio::piped()).stderr(Stdio::piped());
        let mut child = cmd.spawn().unwrap();
        let stdout_ring = Arc::new(Mutex::new(ByteRing::new(STDOUT_RING_BYTES)));
        let stderr_ring = Arc::new(Mutex::new(ByteRing::new(STDERR_RING_BYTES)));
        let output_notify = Arc::new(Notify::new());
        let out_pipe = child.stdout.take().unwrap();
        let out_ring_c = Arc::clone(&stdout_ring);
        let notify_c = Arc::clone(&output_notify);
        let oh = tokio::spawn(async move {
            let mut pipe = out_pipe;
            let mut buf = [0u8; 256];
            while let Ok(n) = pipe.read(&mut buf).await {
                if n == 0 {
                    break;
                }
                out_ring_c.lock().unwrap().push(&buf[..n]);
                notify_c.notify_waiters();
            }
        });

        match tm.adopt_running_process_in_dir_with_notify(
            "s-task-tool",
            "server --port 9000".to_string(),
            None,
            child,
            stdout_ring,
            stderr_ring,
            Some(oh),
            None,
            output_notify,
            Instant::now(),
            1_700_000_000_000,
            Duration::from_secs(10),
        ) {
            AdoptOutcome::Adopted(_) => {}
            _ => panic!("expected Adopted"),
        }

        // Session isolation: s-other cannot see t1
        assert_eq!(
            other_tool
                .execute(serde_json::json!({ "action": "list" }))
                .await
                .unwrap()
                .data["total"],
            0
        );

        // List sees t1 running
        let listed = sess_tool
            .execute(serde_json::json!({ "action": "list" }))
            .await
            .unwrap();
        assert_eq!(listed.data["running_count"], 1);
        assert_eq!(listed.data["tasks"][0]["id"], "t1");

        // Reactive wait until="READY port=\\d+" returns early while process is still running
        let waited = sess_tool
            .execute(serde_json::json!({
                "action": "wait",
                "task_id": "t1",
                "wait_seconds": 5,
                "until": "READY port=\\d+"
            }))
            .await
            .unwrap();
        assert_eq!(waited.data["status"], "running");
        assert_eq!(waited.data["matched_pattern"], true);
        assert!(
            waited.data["stdout"]
                .as_str()
                .unwrap()
                .contains("READY port=9000")
        );

        // Subsequent short silent wait includes captured_output_tail and silent_wait_streak: 1
        let silent = sess_tool
            .execute(serde_json::json!({
                "action": "wait",
                "task_id": "t1",
                "wait_seconds": 1
            }))
            .await
            .unwrap();
        assert_eq!(silent.data["status"], "running");
        assert_eq!(silent.data["stdout"], "");
        assert_eq!(silent.data["silent_wait_streak"], 1);
        assert!(
            silent.data["captured_output_tail"]
                .as_str()
                .unwrap_or("")
                .contains("READY port=9000")
        );
        assert!(
            silent.data["note"]
                .as_str()
                .unwrap_or("")
                .contains("captured_output_tail")
        );

        // Wrapped-quote `until` matching already-captured prior output returns immediately
        // with matched_pattern: true, matched_prior_output: true, and captured_output_tail.
        let prior_match = sess_tool
            .execute(serde_json::json!({
                "action": "wait",
                "task_id": "t1",
                "wait_seconds": 10,
                "until": "\"READY port=9000\""
            }))
            .await
            .unwrap();
        assert_eq!(prior_match.data["matched_pattern"], true);
        assert_eq!(prior_match.data["matched_prior_output"], true);
        assert_eq!(prior_match.data["until"], "READY port=9000");
        assert!(
            prior_match.data["captured_output_tail"]
                .as_str()
                .unwrap_or("")
                .contains("READY port=9000")
        );

        // Stop t1 cleanly
        let stopped = sess_tool
            .execute(serde_json::json!({ "action": "stop", "task_id": "t1" }))
            .await
            .unwrap();
        assert_eq!(stopped.data["status"], "stopped");
    }
}

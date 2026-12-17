//! Session-scoped background task manager for long-running shell subprocesses.
//!
//! When a host subprocess runs past the soft handoff threshold (default 20s),
//! [`ShellTool`] hands ownership of the live `Child` + output rings to
//! [`SessionTaskManager`], returning a structured `task_id` (`t1`, `t2`, ...)
//! to the LLM and emitting live [`BackgroundTaskEvent`] updates to the API
//! coordinator / WebSocket hub.
//!
//! Purely general-purpose: manages arbitrary subprocesses across sessions with
//! bounded ring buffers (320 KiB/task), per-session/global concurrency caps,
//! process-group cleanup (`killpg`), incremental reads, and reactive wakeup.

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use tokio::sync::{Notify, broadcast, watch};
use tokio::task::JoinHandle;

use super::super::error::{Result, ToolError};
use super::subprocess::{kill_process_by_pid, verify_orphaned_pgid_matches};

/// Default wait time before handing a still-running subprocess to background.
pub const DEFAULT_SOFT_HANDOFF_SECS: u64 = 20;

/// Maximum concurrent running background tasks per chat session.
pub const MAX_RUNNING_PER_SESSION: usize = 2;

/// Maximum concurrent running background tasks across all sessions.
pub const MAX_RUNNING_GLOBAL: usize = 8;

/// Bounded per-task ring buffer sizes (320 KiB combined).
pub const STDOUT_RING_BYTES: usize = 256 * 1024;
pub const STDERR_RING_BYTES: usize = 64 * 1024;

/// Default wall-clock lifetime of a background task before forced kill
/// (an explicit shell `timeout` can override this up to 600s).
pub const TASK_MAX_TTL: Duration = Duration::from_secs(300);

/// Retention window and max count for finished tasks per session.
pub const COMPLETED_TASK_TTL: Duration = Duration::from_secs(600);
pub const MAX_FINISHED_PER_SESSION: usize = 10;

/// Tail bytes retained per consumed terminal background task after compaction.
pub const CONSUMED_TASK_TAIL_BYTES: usize = 4 * 1024;

/// Safety cap on back-to-back idle auto-wakes without an intervening user turn.
pub const MAX_CONSECUTIVE_AUTO_WAKES: u32 = 3;

/// Fixed-capacity byte ring buffer with monotonic write & read cursors.
#[derive(Debug)]
pub struct ByteRing {
    buf: VecDeque<u8>,
    cap: usize,
    total_written: u64,
    read_cursor: u64,
}

impl ByteRing {
    /// Create a ring buffer holding at most `cap` most recent bytes.
    pub fn new(cap: usize) -> Self {
        Self {
            buf: VecDeque::with_capacity(cap.min(4096)),
            cap: cap.max(1),
            total_written: 0,
            read_cursor: 0,
        }
    }

    /// Append bytes, evicting the oldest bytes when capacity is exceeded.
    pub fn push(&mut self, bytes: &[u8]) {
        if bytes.is_empty() {
            return;
        }
        self.total_written = self.total_written.saturating_add(bytes.len() as u64);
        if bytes.len() >= self.cap {
            self.buf.clear();
            self.buf
                .extend(bytes[bytes.len() - self.cap..].iter().copied());
            return;
        }
        let overflow = (self.buf.len() + bytes.len()).saturating_sub(self.cap);
        if overflow > 0 {
            self.buf.drain(..overflow);
        }
        self.buf.extend(bytes.iter().copied());
    }

    /// Read unread text since the previous incremental read, returning
    /// `(text, dropped_bytes)` and advancing `read_cursor`.
    pub fn read_incremental(&mut self) -> (String, u64) {
        self.read_incremental_with_flush(false)
    }

    /// Read unread text since the previous incremental read. When `flush_incomplete_utf8`
    /// is `false` (running stream), trailing incomplete multi-byte UTF-8 sequences are
    /// held back until the next chunk arrives rather than emitting `U+FFFD`.
    pub fn read_incremental_with_flush(&mut self, flush_incomplete_utf8: bool) -> (String, u64) {
        let oldest = self.total_written.saturating_sub(self.buf.len() as u64);
        let dropped = oldest.saturating_sub(self.read_cursor);
        let start = self.read_cursor.max(oldest);
        let skip = (start - oldest) as usize;
        let bytes: Vec<u8> = self.buf.iter().skip(skip).copied().collect();
        if flush_incomplete_utf8 {
            self.read_cursor = self.total_written;
            return (String::from_utf8_lossy(&bytes).into_owned(), dropped);
        }
        let mut emit_len = bytes.len();
        let mut idx = 0usize;
        while idx < bytes.len() {
            match std::str::from_utf8(&bytes[idx..]) {
                Ok(_) => break,
                Err(err) => {
                    let valid_up_to = idx + err.valid_up_to();
                    if let Some(bad_len) = err.error_len() {
                        idx = valid_up_to + bad_len;
                    } else {
                        emit_len = valid_up_to;
                        break;
                    }
                }
            }
        }
        self.read_cursor = start.saturating_add(emit_len as u64);
        (
            String::from_utf8_lossy(&bytes[..emit_len]).into_owned(),
            dropped,
        )
    }

    /// Return unread text since the previous incremental read without advancing `read_cursor`.
    pub fn peek_unread(&self) -> String {
        let oldest = self.total_written.saturating_sub(self.buf.len() as u64);
        let start = self.read_cursor.max(oldest);
        let skip = (start - oldest) as usize;
        let bytes: Vec<u8> = self.buf.iter().skip(skip).copied().collect();
        String::from_utf8_lossy(&bytes).into_owned()
    }

    /// Return up to `max_chars` from the tail of the buffer without advancing `read_cursor`.
    pub fn tail_preview(&self, max_chars: usize) -> String {
        if self.buf.is_empty() || max_chars == 0 {
            return String::new();
        }
        // Take enough trailing bytes to accommodate multi-byte UTF-8 sequences,
        // and advance past any split continuation bytes (10xx_xxxx) at the cut boundary
        // so the preview never starts with a U+FFFD replacement character.
        let byte_take = max_chars.saturating_mul(4).min(self.buf.len());
        let mut skip = self.buf.len().saturating_sub(byte_take);
        if skip > 0 {
            while skip < self.buf.len()
                && self
                    .buf
                    .get(skip)
                    .is_some_and(|b| (b & 0b1100_0000) == 0b1000_0000)
            {
                skip += 1;
            }
        }
        let tail_bytes: Vec<u8> = self.buf.iter().skip(skip).copied().collect();
        let text = String::from_utf8_lossy(&tail_bytes);
        let chars: Vec<char> = text.chars().collect();
        if chars.len() <= max_chars {
            text.into_owned()
        } else {
            chars[chars.len() - max_chars..].iter().collect()
        }
    }

    /// Return the full retained buffer snapshot without advancing `read_cursor`.
    pub fn full_snapshot(&self) -> String {
        let bytes: Vec<u8> = self.buf.iter().copied().collect();
        String::from_utf8_lossy(&bytes).into_owned()
    }

    /// Total bytes written since creation.
    pub fn total_written(&self) -> u64 {
        self.total_written
    }

    /// Bytes evicted from the front of the ring due to capacity limit.
    pub fn dropped_from_capacity(&self) -> u64 {
        self.total_written.saturating_sub(self.buf.len() as u64)
    }

    /// Compact retained buffer down to the most recent `max_bytes` and release excess heap memory.
    pub fn shrink_to_tail(&mut self, max_bytes: usize) {
        if self.buf.len() > max_bytes {
            let drop_n = self.buf.len() - max_bytes;
            self.buf.drain(..drop_n);
        }
        self.buf.shrink_to_fit();
    }
}

/// Lifecycle state of a session background task.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BackgroundTaskStatus {
    Running,
    Completed(Option<i32>),
    Failed(Option<i32>),
    TimedOut,
    Stopped,
}

impl BackgroundTaskStatus {
    /// Wire status string sent in tool payloads and WebSocket events.
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Running => "running",
            Self::Completed(_) => "completed",
            Self::Failed(_) => "failed",
            Self::TimedOut => "timed_out",
            Self::Stopped => "stopped",
        }
    }

    /// Whether the task has finished and will no longer mutate.
    pub fn is_terminal(&self) -> bool {
        !matches!(self, Self::Running)
    }

    /// Process exit code, when available.
    pub fn exit_code(&self) -> Option<i32> {
        match self {
            Self::Completed(code) | Self::Failed(code) => *code,
            Self::Running | Self::TimedOut | Self::Stopped => None,
        }
    }
}

/// Serializable background task snapshot pushed to frontend clients.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct BackgroundTaskSnapshot {
    pub id: String,
    pub session_id: String,
    pub command: String,
    pub status: String,
    pub started_at_ms: i64,
    pub finished_at_ms: Option<i64>,
    pub elapsed_ms: u64,
    pub exit_code: Option<i32>,
    pub output_tail: String,
    pub manually_stopped: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ttl_remaining_secs: Option<u64>,
}

/// Drained completion payload fed back into ReAct rounds or idle continuation.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct CompletedTaskNotification {
    pub id: String,
    pub session_id: String,
    pub command: String,
    pub status: String,
    pub exit_code: Option<i32>,
    #[serde(default)]
    pub started_at_ms: i64,
    pub elapsed_ms: u64,
    pub stdout: String,
    pub stderr: String,
    pub dropped_bytes: u64,
}

/// Result returned from explicit `wait` / `status` / `stop` actions.
#[derive(Debug, Clone)]
pub struct TaskActionResult {
    pub snapshot: BackgroundTaskSnapshot,
    pub stdout: String,
    pub stderr: String,
    pub dropped_bytes: u64,
    pub matched_pattern: Option<bool>,
    pub matched_prior_output: bool,
    pub consecutive_empty_waits: u32,
}

/// Snapshot + initial output tail produced when adopting a running child process.
#[derive(Debug, Clone)]
pub struct AdoptResult {
    pub snapshot: BackgroundTaskSnapshot,
    pub stdout_tail: String,
    pub stderr_tail: String,
}

/// Outcome of attempting to adopt a running subprocess into background management.
pub enum AdoptOutcome {
    Adopted(AdoptResult),
    CapacityFull {
        child: tokio::process::Child,
        out_task: Option<JoinHandle<()>>,
        err_task: Option<JoinHandle<()>>,
    },
    SessionClosed,
}

/// Match returned when a shell command duplicates a running or recently finished
/// unconsumed background task in the same session and working directory.
#[derive(Debug, Clone)]
pub enum CommandTaskLookup {
    AlreadyRunning(TaskActionResult),
    CompletedUnconsumed(TaskActionResult),
}

/// Broadcast events emitted by [`SessionTaskManager`].
#[derive(Debug, Clone)]
pub enum BackgroundTaskEvent {
    Updated(BackgroundTaskSnapshot),
    ReadyForAutoWake {
        session_id: String,
        task_id: String,
    },
    AutoWakeDeferred {
        session_id: String,
        task_ids: Vec<String>,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct PersistedBgPid {
    session_id: String,
    task_id: String,
    pid: u32,
    started_at_ms: i64,
}

fn parse_task_seq_number(raw: &str) -> Option<u32> {
    let trimmed = raw.trim();
    if let Some(rest) = trimmed.strip_prefix("bg_t") {
        let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
        return digits.parse::<u32>().ok();
    }
    if let Some(rest) = trimmed.strip_prefix('t')
        && !rest.is_empty()
        && rest.chars().all(|c| c.is_ascii_digit())
    {
        return rest.parse::<u32>().ok();
    }
    None
}

struct TaskState {
    status: BackgroundTaskStatus,
    finished_at: Option<Instant>,
    finished_at_ms: Option<i64>,
    elapsed_ms: u64,
    manually_stopped: bool,
    notify_stop_on_next_user_turn: bool,
    consumed_by_llm: bool,
    unnotified_completion: bool,
    pending_requeue: Option<CompletedTaskNotification>,
    consecutive_empty_waits: u32,
}

struct TaskEntry {
    id: String,
    session_id: String,
    command: String,
    working_dir: Option<String>,
    started_at: Instant,
    started_at_ms: i64,
    max_ttl: Duration,
    stdout: Arc<Mutex<ByteRing>>,
    stderr: Arc<Mutex<ByteRing>>,
    state: Mutex<TaskState>,
    pid: AtomicU32,
    done_notify: Arc<Notify>,
    output_notify: Arc<Notify>,
    stop_tx: watch::Sender<bool>,
}

impl TaskEntry {
    fn snapshot(&self) -> BackgroundTaskSnapshot {
        let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        self.snapshot_with_state(&st)
    }

    fn snapshot_with_state(&self, st: &TaskState) -> BackgroundTaskSnapshot {
        let elapsed_ms = if st.status.is_terminal() {
            st.elapsed_ms
        } else {
            self.started_at.elapsed().as_millis() as u64
        };
        let out_tail = self
            .stdout
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .tail_preview(1600);
        let err_tail = self
            .stderr
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .tail_preview(400);
        let output_tail = match (out_tail.trim().is_empty(), err_tail.trim().is_empty()) {
            (false, true) => out_tail.trim().to_string(),
            (true, false) => err_tail.trim().to_string(),
            (false, false) => format!("{}\n{}", out_tail.trim(), err_tail.trim()),
            (true, true) => String::new(),
        };
        let ttl_remaining_secs = (!st.status.is_terminal()).then(|| {
            self.max_ttl
                .saturating_sub(self.started_at.elapsed())
                .as_secs()
        });
        BackgroundTaskSnapshot {
            id: self.id.clone(),
            session_id: self.session_id.clone(),
            command: self.command.clone(),
            status: st.status.as_str().to_string(),
            started_at_ms: self.started_at_ms,
            finished_at_ms: st.finished_at_ms,
            elapsed_ms,
            exit_code: st.status.exit_code(),
            output_tail,
            manually_stopped: st.manually_stopped,
            ttl_remaining_secs,
        }
    }

    fn is_terminal(&self) -> bool {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .status
            .is_terminal()
    }
}

#[derive(Default)]
struct ManagerInner {
    next_seq_by_session: HashMap<String, u32>,
    tasks: HashMap<(String, String), Arc<TaskEntry>>,
    consecutive_auto_wakes: HashMap<String, u32>,
    ws_sessions: HashSet<String>,
    suppressed_auto_wake_sessions: HashSet<String>,
    last_workspace_write_by_session: HashMap<String, Instant>,
}

impl ManagerInner {
    fn running_counts(&self, session_id: &str) -> (usize, usize) {
        let mut session_running = 0usize;
        let mut global_running = 0usize;
        for entry in self.tasks.values() {
            if !entry.is_terminal() {
                global_running += 1;
                if entry.session_id == session_id {
                    session_running += 1;
                }
            }
        }
        (session_running, global_running)
    }

    fn prune_expired_all_sessions(&mut self) {
        let now = Instant::now();
        let expired: Vec<(String, String)> = self
            .tasks
            .iter()
            .filter_map(|(key, entry)| {
                let st = entry.state.lock().unwrap_or_else(|e| e.into_inner());
                if !st.status.is_terminal() {
                    return None;
                }
                let fin_at = st.finished_at.unwrap_or(entry.started_at);
                (now.duration_since(fin_at) >= COMPLETED_TASK_TTL).then(|| key.clone())
            })
            .collect();
        for key in expired {
            self.tasks.remove(&key);
        }
    }

    fn prune_finished_for_session(&mut self, session_id: &str) {
        let now = Instant::now();
        let mut expired_keys: Vec<(String, String)> = Vec::new();
        let mut retained_consumed: Vec<(String, Instant)> = Vec::new();
        for ((sid, tid), entry) in &self.tasks {
            if sid != session_id {
                continue;
            }
            let st = entry.state.lock().unwrap_or_else(|e| e.into_inner());
            if !st.status.is_terminal() {
                continue;
            }
            let fin_at = st.finished_at.unwrap_or(entry.started_at);
            // Always expire terminal entries older than COMPLETED_TASK_TTL even if unnotified
            // (e.g. session closed/abandoned) so ring buffers cannot leak indefinitely.
            if now.duration_since(fin_at) >= COMPLETED_TASK_TTL {
                expired_keys.push((sid.clone(), tid.clone()));
            } else if !st.unnotified_completion && !st.notify_stop_on_next_user_turn {
                retained_consumed.push((tid.clone(), fin_at));
            }
        }
        for key in expired_keys {
            self.tasks.remove(&key);
        }

        if retained_consumed.len() > MAX_FINISHED_PER_SESSION {
            retained_consumed.sort_by_key(|(_, fin_at)| *fin_at);
            let drop_count = retained_consumed.len() - MAX_FINISHED_PER_SESSION;
            for (tid, _) in retained_consumed.into_iter().take(drop_count) {
                self.tasks.remove(&(session_id.to_string(), tid));
            }
        }
    }
}

/// Shared manager coordinating background subprocesses across sessions.
pub struct SessionTaskManager {
    inner: Arc<Mutex<ManagerInner>>,
    event_tx: broadcast::Sender<BackgroundTaskEvent>,
    soft_handoff: Duration,
    max_ttl: Duration,
    /// Unit tests constructing `with_timeouts` enable handoff on all sessions;
    /// production `new()` limits background handoff to WS-attached sessions so
    /// IM / REST / autonomous sessions never orphan background results.
    allow_all_sessions: bool,
    /// Optional disk registry of running background PGIDs so orphaned child
    /// process groups can be cleaned up after a crash or unclean restart.
    pid_registry_path: Option<std::path::PathBuf>,
}

impl Default for SessionTaskManager {
    fn default() -> Self {
        Self::new()
    }
}

fn snapshot_running_pids(inner: &ManagerInner) -> Vec<PersistedBgPid> {
    inner
        .tasks
        .values()
        .filter_map(|entry| {
            let pid = entry.pid.load(Ordering::Acquire);
            if pid > 1 && !entry.is_terminal() {
                Some(PersistedBgPid {
                    session_id: entry.session_id.clone(),
                    task_id: entry.id.clone(),
                    pid,
                    started_at_ms: entry.started_at_ms,
                })
            } else {
                None
            }
        })
        .collect()
}

fn write_running_pids(path: Option<&std::path::Path>, active: &[PersistedBgPid]) {
    let Some(path) = path else {
        return;
    };
    if active.is_empty() {
        let _ = std::fs::remove_file(path);
        return;
    }
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    if let Ok(bytes) = serde_json::to_vec(active) {
        let tmp = path.with_extension("json.tmp");
        if std::fs::write(&tmp, &bytes).is_ok()
            && let Err(e) = std::fs::rename(&tmp, path)
        {
            let _ = std::fs::remove_file(&tmp);
            tracing::warn!(error = %e, path = %path.display(), "Failed to persist background PGID registry");
        }
    }
}

impl SessionTaskManager {
    /// Create a task manager with production defaults (20s soft handoff, 300s hard TTL,
    /// background handoff restricted to explicitly enabled WebSocket sessions).
    pub fn new() -> Self {
        let (event_tx, _) = broadcast::channel(256);
        Self {
            inner: Arc::new(Mutex::new(ManagerInner::default())),
            event_tx,
            soft_handoff: Duration::from_secs(DEFAULT_SOFT_HANDOFF_SECS),
            max_ttl: TASK_MAX_TTL,
            allow_all_sessions: false,
            pid_registry_path: Some(neomind_core::paths::data_dir().join("bg_shell_pids.json")),
        }
    }

    /// Create a task manager with custom timeouts (used in tests; allows all sessions).
    pub fn with_timeouts(soft_handoff: Duration, max_ttl: Duration) -> Self {
        let (event_tx, _) = broadcast::channel(256);
        Self {
            inner: Arc::new(Mutex::new(ManagerInner::default())),
            event_tx,
            soft_handoff,
            max_ttl,
            allow_all_sessions: true,
            pid_registry_path: None,
        }
    }

    /// Override the persistent PGID registry path (primarily for isolated tests).
    pub fn with_pid_registry_path(mut self, path: std::path::PathBuf) -> Self {
        self.pid_registry_path = Some(path);
        self
    }

    /// Seed the per-session task sequence counter from persisted history so
    /// post-restart task IDs (`t1`, `t2`, ...) never collide with prior turns.
    pub fn seed_session_sequence_from_history(
        &self,
        session_id: &str,
        history: &[crate::agent::types::AgentMessage],
    ) {
        let mut max_seq = 0u32;
        for msg in history {
            if let Some(calls) = msg.tool_calls.as_ref() {
                for tc in calls {
                    if let Some(seq) = parse_task_seq_number(&tc.id) {
                        max_seq = max_seq.max(seq);
                    }
                    if let Some(tid) = tc.arguments.get("task_id").and_then(|v| v.as_str())
                        && let Some(seq) = parse_task_seq_number(tid)
                    {
                        max_seq = max_seq.max(seq);
                    }
                    if let Some(tid) = tc
                        .result
                        .as_ref()
                        .and_then(|r| r.get("task_id"))
                        .and_then(|v| v.as_str())
                        && let Some(seq) = parse_task_seq_number(tid)
                    {
                        max_seq = max_seq.max(seq);
                    }
                }
            }
        }
        if max_seq > 0 {
            let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            let slot = inner
                .next_seq_by_session
                .entry(session_id.to_string())
                .or_insert(0);
            *slot = (*slot).max(max_seq);
        }
    }

    /// Terminate any orphaned background shell process groups recorded before a
    /// crash or unclean server shutdown, then clear the registry file.
    pub fn cleanup_orphaned_tasks_on_startup(&self) -> usize {
        let Some(ref path) = self.pid_registry_path else {
            return 0;
        };
        let Ok(bytes) = std::fs::read(path) else {
            return 0;
        };
        let entries = serde_json::from_slice::<Vec<PersistedBgPid>>(&bytes).unwrap_or_default();
        let mut killed = 0usize;
        for entry in entries {
            if verify_orphaned_pgid_matches(entry.pid, entry.started_at_ms)
                && kill_process_by_pid(Some(entry.pid))
            {
                killed += 1;
            }
        }
        let _ = std::fs::remove_file(path);
        if killed > 0 {
            tracing::info!(
                killed,
                "Cleaned up orphaned background shell process groups"
            );
        }
        killed
    }

    /// Mark `session_id` as an interactive WebSocket session eligible for 20s background handoff.
    pub fn enable_session_handoff(&self, session_id: &str) {
        if session_id.trim().is_empty() {
            return;
        }
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        inner.ws_sessions.insert(session_id.to_string());
    }

    /// Whether `session_id` is eligible for soft handoff to background tasks.
    pub fn is_handoff_enabled(&self, session_id: &str) -> bool {
        if self.allow_all_sessions {
            return true;
        }
        let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        inner.ws_sessions.contains(session_id)
    }

    /// Configured soft handoff threshold before a subprocess moves to background.
    pub fn soft_handoff(&self) -> Duration {
        self.soft_handoff
    }

    /// Configured maximum wall-clock lifetime of a background task.
    pub fn max_ttl(&self) -> Duration {
        self.max_ttl
    }

    /// Subscribe to real-time background task updates and idle wake triggers.
    pub fn subscribe(&self) -> broadcast::Receiver<BackgroundTaskEvent> {
        self.event_tx.subscribe()
    }

    /// Whether another running task can be admitted for `session_id`.
    pub fn has_capacity(&self, session_id: &str) -> bool {
        let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let (session_running, global_running) = inner.running_counts(session_id);
        session_running < MAX_RUNNING_PER_SESSION && global_running < MAX_RUNNING_GLOBAL
    }

    /// True if `session_id` has any running task or unconsumed completed task
    /// (controls dynamic `task_id` / `task_action` parameters on the `shell` schema).
    pub fn has_session_tasks(&self, session_id: &str) -> bool {
        let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        inner.tasks.values().any(|entry| {
            if entry.session_id != session_id {
                return false;
            }
            let st = entry.state.lock().unwrap_or_else(|e| e.into_inner());
            !st.status.is_terminal() || !st.consumed_by_llm
        })
    }

    /// Return true if any finished task on `session_id` is still awaiting LLM consumption.
    pub fn has_unconsumed_completions(&self, session_id: &str) -> bool {
        let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        inner.tasks.values().any(|entry| {
            if entry.session_id != session_id {
                return false;
            }
            let st = entry.state.lock().unwrap_or_else(|e| e.into_inner());
            st.status.is_terminal() && !st.manually_stopped && st.unnotified_completion
        })
    }

    /// True if `task_id` exists (running or retained) in `session_id`.
    pub fn has_task(&self, session_id: &str, task_id: &str) -> bool {
        let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        inner
            .tasks
            .contains_key(&(session_id.to_string(), task_id.to_string()))
    }

    /// Return task IDs in `session_id` that are either running or have not yet been consumed,
    /// sorted chronologically by start time.
    pub fn list_active_task_ids(&self, session_id: &str) -> Vec<String> {
        let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let mut items: Vec<(i64, String)> = inner
            .tasks
            .values()
            .filter_map(|entry| {
                if entry.session_id != session_id {
                    return None;
                }
                let st = entry.state.lock().unwrap_or_else(|e| e.into_inner());
                (!st.status.is_terminal() || !st.consumed_by_llm)
                    .then(|| (entry.started_at_ms, entry.id.clone()))
            })
            .collect();
        items.sort_by_key(|(ts, _)| *ts);
        items.into_iter().map(|(_, id)| id).collect()
    }

    /// True if any background task across all sessions is still running.
    pub fn has_any_running_tasks(&self) -> bool {
        let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        inner.tasks.values().any(|entry| !entry.is_terminal())
    }

    /// Record a workspace modification timestamp for `session_id` so subsequent
    /// identical commands do not reuse pre-edit completed task outputs.
    pub fn mark_workspace_modified(&self, session_id: &str) {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        inner
            .last_workspace_write_by_session
            .insert(session_id.to_string(), Instant::now());
    }

    /// Check if `command` (with normalized `working_dir`) matches an already-running
    /// task or a finished-but-unconsumed task (not invalidated by later workspace writes).
    pub fn lookup_or_consume_by_command(
        &self,
        session_id: &str,
        command: &str,
        working_dir: Option<&str>,
    ) -> Option<CommandTaskLookup> {
        let trimmed = command.trim();
        if trimmed.is_empty() {
            return None;
        }
        enum MatchKind {
            Running(Arc<TaskEntry>),
            CompletedUnconsumed(Arc<TaskEntry>),
        }
        let matched = {
            let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            let last_write = inner
                .last_workspace_write_by_session
                .get(session_id)
                .copied();
            let running = inner
                .tasks
                .values()
                .filter(|entry| {
                    entry.session_id == session_id
                        && entry.command.trim() == trimmed
                        && entry.working_dir.as_deref() == working_dir
                        && !entry.is_terminal()
                        && last_write.is_none_or(|w| entry.started_at > w)
                })
                .max_by_key(|entry| entry.started_at_ms)
                .cloned();
            if let Some(entry) = running {
                Some(MatchKind::Running(entry))
            } else {
                inner
                    .tasks
                    .values()
                    .filter(|entry| {
                        if entry.session_id != session_id
                            || entry.command.trim() != trimmed
                            || entry.working_dir.as_deref() != working_dir
                        {
                            return false;
                        }
                        if last_write.is_some_and(|w| entry.started_at <= w) {
                            return false;
                        }
                        let st = entry.state.lock().unwrap_or_else(|e| e.into_inner());
                        st.status.is_terminal() && !st.consumed_by_llm && !st.manually_stopped
                    })
                    .max_by_key(|entry| entry.started_at_ms)
                    .cloned()
                    .map(MatchKind::CompletedUnconsumed)
            }
        }?;
        match matched {
            MatchKind::Running(entry) => Some(CommandTaskLookup::AlreadyRunning(
                Self::collect_action_result(&entry, false),
            )),
            MatchKind::CompletedUnconsumed(entry) => Some(CommandTaskLookup::CompletedUnconsumed(
                Self::collect_action_result(&entry, true),
            )),
        }
    }

    /// List snapshots of currently running tasks for `session_id`.
    pub fn list_running(&self, session_id: &str) -> Vec<BackgroundTaskSnapshot> {
        let entries: Vec<Arc<TaskEntry>> = {
            let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            inner
                .tasks
                .values()
                .filter(|e| e.session_id == session_id && !e.is_terminal())
                .cloned()
                .collect()
        };
        let mut out: Vec<BackgroundTaskSnapshot> =
            entries.into_iter().map(|e| e.snapshot()).collect();
        out.sort_by_key(|s| s.started_at_ms);
        out
    }

    /// List snapshots of all tasks (running and retained finished) for `session_id`,
    /// sorted chronologically by start time.
    pub fn list_session_tasks(&self, session_id: &str) -> Vec<BackgroundTaskSnapshot> {
        let entries: Vec<Arc<TaskEntry>> = {
            let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            inner
                .tasks
                .values()
                .filter(|e| e.session_id == session_id)
                .cloned()
                .collect()
        };
        let mut out: Vec<BackgroundTaskSnapshot> =
            entries.into_iter().map(|e| e.snapshot()).collect();
        out.sort_by_key(|s| s.started_at_ms);
        out
    }

    /// Adopt an already-spawned running subprocess after its soft handoff elapses.
    /// Returns [`AdoptOutcome::CapacityFull`] with the live child & reader handles intact
    /// if session/global capacity was reached concurrently so the caller can continue waiting.
    #[allow(clippy::too_many_arguments)]
    pub fn adopt_running_process(
        &self,
        session_id: &str,
        command: String,
        child: tokio::process::Child,
        stdout_ring: Arc<Mutex<ByteRing>>,
        stderr_ring: Arc<Mutex<ByteRing>>,
        out_task: Option<JoinHandle<()>>,
        err_task: Option<JoinHandle<()>>,
        started_at: Instant,
        started_at_ms: i64,
        remaining_ttl: Duration,
    ) -> AdoptOutcome {
        self.adopt_running_process_in_dir(
            session_id,
            command,
            None,
            child,
            stdout_ring,
            stderr_ring,
            out_task,
            err_task,
            started_at,
            started_at_ms,
            remaining_ttl,
        )
    }

    /// Adopt an already-spawned running subprocess with its normalized `working_dir`.
    #[allow(clippy::too_many_arguments)]
    pub fn adopt_running_process_in_dir(
        &self,
        session_id: &str,
        command: String,
        working_dir: Option<String>,
        child: tokio::process::Child,
        stdout_ring: Arc<Mutex<ByteRing>>,
        stderr_ring: Arc<Mutex<ByteRing>>,
        out_task: Option<JoinHandle<()>>,
        err_task: Option<JoinHandle<()>>,
        started_at: Instant,
        started_at_ms: i64,
        remaining_ttl: Duration,
    ) -> AdoptOutcome {
        self.adopt_running_process_in_dir_with_notify(
            session_id,
            command,
            working_dir,
            child,
            stdout_ring,
            stderr_ring,
            out_task,
            err_task,
            Arc::new(Notify::new()),
            started_at,
            started_at_ms,
            remaining_ttl,
        )
    }

    /// Adopt an already-spawned running subprocess with its normalized `working_dir`
    /// and a shared `output_notify` woken whenever pipe readers push new bytes.
    #[allow(clippy::too_many_arguments)]
    pub fn adopt_running_process_in_dir_with_notify(
        &self,
        session_id: &str,
        command: String,
        working_dir: Option<String>,
        mut child: tokio::process::Child,
        stdout_ring: Arc<Mutex<ByteRing>>,
        stderr_ring: Arc<Mutex<ByteRing>>,
        out_task: Option<JoinHandle<()>>,
        err_task: Option<JoinHandle<()>>,
        output_notify: Arc<Notify>,
        started_at: Instant,
        started_at_ms: i64,
        remaining_ttl: Duration,
    ) -> AdoptOutcome {
        let pid_val = child.id().unwrap_or(0);
        let (stop_tx, mut stop_rx) = watch::channel(false);
        let done_notify = Arc::new(Notify::new());

        let (entry, active_pids) = {
            let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            inner.prune_expired_all_sessions();
            if !self.allow_all_sessions && !inner.ws_sessions.contains(session_id) {
                drop(inner);
                kill_process_by_pid(child.id());
                let _ = child.try_wait();
                if let Some(h) = out_task {
                    h.abort();
                }
                if let Some(h) = err_task {
                    h.abort();
                }
                return AdoptOutcome::SessionClosed;
            }
            let (session_running, global_running) = inner.running_counts(session_id);
            if session_running >= MAX_RUNNING_PER_SESSION || global_running >= MAX_RUNNING_GLOBAL {
                return AdoptOutcome::CapacityFull {
                    child,
                    out_task,
                    err_task,
                };
            }
            inner.prune_finished_for_session(session_id);
            let seq = {
                let count = inner
                    .next_seq_by_session
                    .entry(session_id.to_string())
                    .or_insert(0);
                *count += 1;
                *count
            };
            let task_id = format!("t{seq}");
            let max_ttl = started_at.elapsed().saturating_add(remaining_ttl);
            let entry = Arc::new(TaskEntry {
                id: task_id.clone(),
                session_id: session_id.to_string(),
                command,
                working_dir,
                started_at,
                started_at_ms,
                max_ttl,
                stdout: Arc::clone(&stdout_ring),
                stderr: Arc::clone(&stderr_ring),
                state: Mutex::new(TaskState {
                    status: BackgroundTaskStatus::Running,
                    finished_at: None,
                    finished_at_ms: None,
                    elapsed_ms: 0,
                    manually_stopped: false,
                    notify_stop_on_next_user_turn: false,
                    consumed_by_llm: false,
                    unnotified_completion: false,
                    pending_requeue: None,
                    consecutive_empty_waits: 0,
                }),
                pid: AtomicU32::new(pid_val),
                done_notify: done_notify.clone(),
                output_notify,
                stop_tx,
            });
            inner
                .tasks
                .insert((session_id.to_string(), task_id), Arc::clone(&entry));
            let active_pids = snapshot_running_pids(&inner);
            (entry, active_pids)
        };
        write_running_pids(self.pid_registry_path.as_deref(), &active_pids);

        // Advance the incremental cursors ONLY after capacity check succeeded so
        // CapacityFull callers preserve full unread output on fallback wait.
        let (stdout_tail, _) = stdout_ring
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .read_incremental();
        let (stderr_tail, _) = stderr_ring
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .read_incremental();

        let snapshot = entry.snapshot();
        let _ = self
            .event_tx
            .send(BackgroundTaskEvent::Updated(snapshot.clone()));

        // Spawn supervisor task that waits for exit, manual stop, or TTL expiry,
        // pushing periodic snapshot updates whenever live output grows.
        let sup_entry = Arc::clone(&entry);
        let sup_tx = self.event_tx.clone();
        let sup_inner = Arc::clone(&self.inner);
        let sup_pid_path = self.pid_registry_path.clone();
        tokio::spawn(async move {
            let sleep_ttl = tokio::time::sleep(remaining_ttl.max(Duration::from_millis(1)));
            tokio::pin!(sleep_ttl);

            let mut progress_tick = tokio::time::interval_at(
                tokio::time::Instant::now() + Duration::from_secs(1),
                Duration::from_secs(1),
            );
            progress_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            let mut last_total_bytes = sup_entry
                .stdout
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .total_written()
                .saturating_add(
                    sup_entry
                        .stderr
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .total_written(),
                );

            enum ExitKind {
                Exited(std::io::Result<std::process::ExitStatus>),
                Stopped,
                TimedOut,
            }

            let exit_kind = if *stop_rx.borrow() {
                ExitKind::Stopped
            } else {
                loop {
                    tokio::select! {
                        res = child.wait() => break ExitKind::Exited(res),
                        _ = async {
                            while stop_rx.changed().await.is_ok() {
                                if *stop_rx.borrow() {
                                    break;
                                }
                            }
                        } => break ExitKind::Stopped,
                        _ = &mut sleep_ttl => break ExitKind::TimedOut,
                        _ = progress_tick.tick() => {
                            let cur_bytes = sup_entry
                                .stdout
                                .lock()
                                .unwrap_or_else(|e| e.into_inner())
                                .total_written()
                                .saturating_add(
                                    sup_entry
                                        .stderr
                                        .lock()
                                        .unwrap_or_else(|e| e.into_inner())
                                        .total_written(),
                                );
                            if cur_bytes > last_total_bytes {
                                last_total_bytes = cur_bytes;
                                let _ = sup_tx.send(BackgroundTaskEvent::Updated(sup_entry.snapshot()));
                            }
                        }
                    }
                }
            };

            let status = match exit_kind {
                ExitKind::Exited(Ok(exit_status)) => {
                    let code = exit_status.code();
                    if code == Some(0) {
                        BackgroundTaskStatus::Completed(code)
                    } else {
                        BackgroundTaskStatus::Failed(code)
                    }
                }
                ExitKind::Exited(Err(_)) => BackgroundTaskStatus::Failed(None),
                ExitKind::Stopped => {
                    kill_process_by_pid(child.id());
                    let _ = tokio::time::timeout(Duration::from_secs(2), child.wait()).await;
                    BackgroundTaskStatus::Stopped
                }
                ExitKind::TimedOut => {
                    kill_process_by_pid(child.id());
                    let _ = tokio::time::timeout(Duration::from_secs(2), child.wait()).await;
                    BackgroundTaskStatus::TimedOut
                }
            };

            let pgid = sup_entry.pid.load(Ordering::Acquire);
            sup_entry.pid.store(0, Ordering::Release);

            // Briefly drain output pipe readers so trailing lines arrive before finalizing.
            let mut out_h = out_task;
            let mut err_h = err_task;
            let _ = tokio::time::timeout(Duration::from_millis(200), async {
                if let Some(h) = &mut out_h {
                    let _ = h.await;
                }
                out_h = None;
                if let Some(h) = &mut err_h {
                    let _ = h.await;
                }
                err_h = None;
            })
            .await;
            if let Some(h) = out_h.take() {
                h.abort();
            }
            if let Some(h) = err_h.take() {
                h.abort();
            }
            // Terminate any untracked `&` grandchildren that may outlive the exited leader.
            if matches!(exit_kind, ExitKind::Exited(_)) && pgid > 1 {
                kill_process_by_pid(Some(pgid));
            }

            let finished_at = Instant::now();
            let finished_at_ms = chrono::Utc::now().timestamp_millis();
            let elapsed_ms = sup_entry.started_at.elapsed().as_millis() as u64;

            let emit_wake = {
                let mut st = sup_entry.state.lock().unwrap_or_else(|e| e.into_inner());
                let final_status = if st.manually_stopped {
                    BackgroundTaskStatus::Stopped
                } else {
                    status
                };
                st.status = final_status;
                st.finished_at = Some(finished_at);
                st.finished_at_ms = Some(finished_at_ms);
                st.elapsed_ms = elapsed_ms;
                let should_wake = !st.manually_stopped && !st.consumed_by_llm;
                st.unnotified_completion = should_wake;
                should_wake
            };

            let active_pids = {
                let mut inner = sup_inner.lock().unwrap_or_else(|e| e.into_inner());
                inner.prune_finished_for_session(&sup_entry.session_id);
                snapshot_running_pids(&inner)
            };
            write_running_pids(sup_pid_path.as_deref(), &active_pids);

            sup_entry.done_notify.notify_waiters();
            let final_snapshot = sup_entry.snapshot();
            let _ = sup_tx.send(BackgroundTaskEvent::Updated(final_snapshot));

            if emit_wake {
                let _ = sup_tx.send(BackgroundTaskEvent::ReadyForAutoWake {
                    session_id: sup_entry.session_id.clone(),
                    task_id: sup_entry.id.clone(),
                });
            }
        });

        AdoptOutcome::Adopted(AdoptResult {
            snapshot,
            stdout_tail,
            stderr_tail,
        })
    }

    fn get_entry_opt(&self, session_id: &str, task_id: &str) -> Option<Arc<TaskEntry>> {
        let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        inner
            .tasks
            .get(&(session_id.to_string(), task_id.to_string()))
            .cloned()
    }

    fn get_entry(&self, session_id: &str, task_id: &str) -> Result<Arc<TaskEntry>> {
        self.get_entry_opt(session_id, task_id).ok_or_else(|| {
            ToolError::Execution(format!(
                "Background task `{}` not found in session",
                task_id
            ))
        })
    }

    fn merge_requeued_output(
        prev_requeue: Option<CompletedTaskNotification>,
        mut stdout: String,
        mut stderr: String,
        mut dropped_out: u64,
        dropped_err: u64,
    ) -> (String, String, u64) {
        if let Some(prev) = prev_requeue {
            if !prev.stdout.is_empty() {
                stdout = if stdout.is_empty() {
                    prev.stdout
                } else {
                    format!("{}{}", prev.stdout, stdout)
                };
            }
            if !prev.stderr.is_empty() {
                stderr = if stderr.is_empty() {
                    prev.stderr
                } else {
                    format!("{}{}", prev.stderr, stderr)
                };
            }
            dropped_out = dropped_out.saturating_add(prev.dropped_bytes);
        }
        (stdout, stderr, dropped_out.saturating_add(dropped_err))
    }

    fn collect_action_result(
        entry: &TaskEntry,
        mark_consumed_if_terminal: bool,
    ) -> TaskActionResult {
        let (is_terminal, prev_requeue) = {
            let mut st = entry.state.lock().unwrap_or_else(|e| e.into_inner());
            let terminal = st.status.is_terminal();
            if mark_consumed_if_terminal && terminal {
                st.consumed_by_llm = true;
                st.unnotified_completion = false;
                st.notify_stop_on_next_user_turn = false;
            }
            (terminal, st.pending_requeue.take())
        };
        let (raw_stdout, dropped_out) = entry
            .stdout
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .read_incremental_with_flush(is_terminal);
        let (raw_stderr, dropped_err) = entry
            .stderr
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .read_incremental_with_flush(is_terminal);
        let (stdout, stderr, dropped_bytes) = Self::merge_requeued_output(
            prev_requeue,
            raw_stdout,
            raw_stderr,
            dropped_out,
            dropped_err,
        );
        let res = TaskActionResult {
            snapshot: entry.snapshot(),
            stdout,
            stderr,
            dropped_bytes,
            matched_pattern: None,
            matched_prior_output: false,
            consecutive_empty_waits: 0,
        };
        Self::compact_if_terminal_and_consumed(entry);
        res
    }

    fn compact_if_terminal_and_consumed(entry: &TaskEntry) {
        let should_compact = {
            let st = entry.state.lock().unwrap_or_else(|e| e.into_inner());
            st.status.is_terminal()
                && st.consumed_by_llm
                && !st.unnotified_completion
                && !st.notify_stop_on_next_user_turn
                && st.pending_requeue.is_none()
        };
        if should_compact {
            entry
                .stdout
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .shrink_to_tail(CONSUMED_TASK_TAIL_BYTES);
            entry
                .stderr
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .shrink_to_tail(CONSUMED_TASK_TAIL_BYTES);
        }
    }

    pub(crate) fn normalize_until_pattern(raw: &str) -> &str {
        let mut s = raw.trim();
        for q in ['"', '\''] {
            if s.len() >= 2 && s.starts_with(q) && s.ends_with(q) {
                s = s[1..s.len() - 1].trim();
                break;
            }
        }
        s
    }

    fn captured_matches(entry: &TaskEntry, re: &regex::Regex) -> bool {
        let out_all = entry
            .stdout
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .full_snapshot();
        if !out_all.is_empty() && re.is_match(&out_all) {
            return true;
        }
        let err_all = entry
            .stderr
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .full_snapshot();
        !err_all.is_empty() && re.is_match(&err_all)
    }

    fn reset_wait_silence(entry: &TaskEntry) {
        entry
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .consecutive_empty_waits = 0;
    }

    fn unread_matches(entry: &TaskEntry, re: &regex::Regex) -> bool {
        {
            let st = entry.state.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(ref prev) = st.pending_requeue
                && (re.is_match(&prev.stdout) || re.is_match(&prev.stderr))
            {
                return true;
            }
        }
        let out_unread = entry
            .stdout
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .peek_unread();
        if !out_unread.is_empty() && re.is_match(&out_unread) {
            return true;
        }
        let err_unread = entry
            .stderr
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .peek_unread();
        !err_unread.is_empty() && re.is_match(&err_unread)
    }

    /// Inspect incremental status & output of a task without waiting (`None` if missing).
    pub fn status_opt(&self, session_id: &str, task_id: &str) -> Option<TaskActionResult> {
        let entry = self.get_entry_opt(session_id, task_id)?;
        Some(Self::collect_action_result(&entry, true))
    }

    /// Inspect incremental status & output of a task without waiting.
    pub fn status(&self, session_id: &str, task_id: &str) -> Result<TaskActionResult> {
        let entry = self.get_entry(session_id, task_id)?;
        Ok(Self::collect_action_result(&entry, true))
    }

    /// Wait up to `max_wait` for a background task to finish (returns early if done).
    pub async fn wait(
        &self,
        session_id: &str,
        task_id: &str,
        max_wait: Duration,
    ) -> Result<TaskActionResult> {
        self.wait_until(session_id, task_id, max_wait, None).await
    }

    /// Wait up to `max_wait` for a background task (`Ok(None)` when task does not exist).
    pub async fn wait_until_opt(
        &self,
        session_id: &str,
        task_id: &str,
        max_wait: Duration,
        until: Option<&str>,
    ) -> Result<Option<TaskActionResult>> {
        let pattern = match until
            .map(Self::normalize_until_pattern)
            .filter(|s| !s.is_empty())
        {
            Some(pat) => {
                let re = regex::RegexBuilder::new(pat)
                    .size_limit(256 * 1024)
                    .build()
                    .map_err(|e| {
                        ToolError::InvalidArguments(format!(
                            "Invalid `until` regex pattern '{}': {}",
                            pat, e
                        ))
                    })?;
                Some(re)
            }
            None => None,
        };

        let Some(entry) = self.get_entry_opt(session_id, task_id) else {
            return Ok(None);
        };

        let Some(re) = pattern else {
            if !entry.is_terminal() && !max_wait.is_zero() {
                let notified = entry.done_notify.notified();
                tokio::pin!(notified);
                notified.as_mut().enable();
                if !entry.is_terminal() {
                    let _ = tokio::time::timeout(max_wait, notified).await;
                }
            }
            let mut res = Self::collect_action_result(&entry, true);
            res.consecutive_empty_waits = Self::record_wait_silence(&entry, &res);
            return Ok(Some(res));
        };

        if !Self::unread_matches(&entry, &re) && Self::captured_matches(&entry, &re) {
            let mut res = Self::collect_action_result(&entry, true);
            res.matched_pattern = Some(true);
            res.matched_prior_output = true;
            Self::reset_wait_silence(&entry);
            return Ok(Some(res));
        }

        let deadline = tokio::time::Instant::now() + max_wait;
        let mut matched = false;
        let mut last_check: Option<Instant> = None;

        loop {
            if let Some(prev_check) = last_check {
                let elapsed = prev_check.elapsed();
                let coalesce = Duration::from_millis(20);
                if elapsed < coalesce {
                    let done_during_coalesce = entry.done_notify.notified();
                    tokio::pin!(done_during_coalesce);
                    done_during_coalesce.as_mut().enable();
                    if !entry.is_terminal() {
                        let until_tick =
                            (tokio::time::Instant::now() + (coalesce - elapsed)).min(deadline);
                        tokio::select! {
                            _ = &mut done_during_coalesce => {}
                            _ = tokio::time::sleep_until(until_tick) => {}
                        }
                    }
                }
            }

            let done_fut = entry.done_notify.notified();
            let out_fut = entry.output_notify.notified();
            tokio::pin!(done_fut);
            tokio::pin!(out_fut);
            done_fut.as_mut().enable();
            out_fut.as_mut().enable();

            if Self::unread_matches(&entry, &re) {
                matched = true;
                break;
            }
            if entry.is_terminal() {
                matched = Self::unread_matches(&entry, &re);
                break;
            }
            if max_wait.is_zero() || tokio::time::Instant::now() >= deadline {
                break;
            }
            last_check = Some(Instant::now());

            tokio::select! {
                _ = &mut done_fut => {}
                _ = &mut out_fut => {}
                _ = tokio::time::sleep_until(deadline) => break,
            }
        }

        let mut res = Self::collect_action_result(&entry, true);
        if !matched {
            matched = re.is_match(&res.stdout) || re.is_match(&res.stderr);
        }
        res.matched_pattern = Some(matched);
        res.consecutive_empty_waits = Self::record_wait_silence(&entry, &res);
        Ok(Some(res))
    }

    /// Wait up to `max_wait` for a background task to finish, or (when `until` is
    /// non-empty) return as soon as the regex matches unread stdout/stderr.
    pub async fn wait_until(
        &self,
        session_id: &str,
        task_id: &str,
        max_wait: Duration,
        until: Option<&str>,
    ) -> Result<TaskActionResult> {
        self.wait_until_opt(session_id, task_id, max_wait, until)
            .await?
            .ok_or_else(|| {
                ToolError::Execution(format!(
                    "Background task `{}` not found in session",
                    task_id
                ))
            })
    }

    fn record_wait_silence(entry: &TaskEntry, res: &TaskActionResult) -> u32 {
        let mut st = entry.state.lock().unwrap_or_else(|e| e.into_inner());
        if !st.status.is_terminal() && res.stdout.is_empty() && res.stderr.is_empty() {
            st.consecutive_empty_waits = st.consecutive_empty_waits.saturating_add(1);
        } else {
            st.consecutive_empty_waits = 0;
        }
        st.consecutive_empty_waits
    }

    /// Terminate a running background task if still present (`None` when missing).
    pub async fn stop_opt(
        &self,
        session_id: &str,
        task_id: &str,
        manual: bool,
    ) -> Option<TaskActionResult> {
        let entry = self.get_entry_opt(session_id, task_id)?;
        Some(
            self.stop_entry_inner(session_id, task_id, entry, manual, false)
                .await,
        )
    }

    /// Terminate a running background task (`manual = true` suppresses auto-wake).
    pub async fn stop(
        &self,
        session_id: &str,
        task_id: &str,
        manual: bool,
    ) -> Result<TaskActionResult> {
        let entry = self.get_entry(session_id, task_id)?;
        Ok(self
            .stop_entry_inner(session_id, task_id, entry, manual, false)
            .await)
    }

    /// Terminate a running background task on explicit user click from the UI,
    /// suppressing idle auto-wake while recording a concise stop notification
    /// for the next real user turn so the LLM knows the task was stopped.
    pub async fn stop_from_user(
        &self,
        session_id: &str,
        task_id: &str,
    ) -> Result<TaskActionResult> {
        let entry = self.get_entry(session_id, task_id)?;
        Ok(self
            .stop_entry_inner(session_id, task_id, entry, true, true)
            .await)
    }

    async fn stop_entry_inner(
        &self,
        session_id: &str,
        task_id: &str,
        entry: Arc<TaskEntry>,
        manual: bool,
        notify_on_next_user_turn: bool,
    ) -> TaskActionResult {
        let (already_terminal, preserve_natural_completion) = {
            let mut st = entry.state.lock().unwrap_or_else(|e| e.into_inner());
            let terminal = st.status.is_terminal();
            if terminal && notify_on_next_user_turn {
                // UI stop raced with natural exit: preserve the natural completion
                // flags and unread output so idle wake / next user turn still receives it.
                (true, true)
            } else {
                if manual {
                    st.manually_stopped = true;
                }
                st.unnotified_completion = false;
                if notify_on_next_user_turn && !terminal {
                    st.notify_stop_on_next_user_turn = true;
                    st.consumed_by_llm = false;
                } else {
                    st.notify_stop_on_next_user_turn = false;
                    st.consumed_by_llm = true;
                }
                (terminal, false)
            }
        };

        if preserve_natural_completion {
            return TaskActionResult {
                snapshot: entry.snapshot(),
                stdout: String::new(),
                stderr: String::new(),
                dropped_bytes: 0,
                matched_pattern: None,
                matched_prior_output: false,
                consecutive_empty_waits: 0,
            };
        }

        if !already_terminal {
            let notified = entry.done_notify.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();

            let _ = entry.stop_tx.send(true);
            let pid = entry.pid.load(Ordering::Acquire);
            let kill_confirmed = if pid != 0 {
                kill_process_by_pid(Some(pid))
            } else {
                true
            };
            if !entry.is_terminal() {
                let _ = tokio::time::timeout(Duration::from_secs(1), notified).await;
            }
            // Fallback state transition only when kill delivery/exit was confirmed;
            // if killpg failed (e.g. EPERM), keep Running so concurrency caps hold.
            let fallback_snapshot = {
                let mut st = entry.state.lock().unwrap_or_else(|e| e.into_inner());
                if !st.status.is_terminal() {
                    if kill_confirmed {
                        st.status = BackgroundTaskStatus::Stopped;
                        st.finished_at = Some(Instant::now());
                        st.finished_at_ms = Some(chrono::Utc::now().timestamp_millis());
                        st.elapsed_ms = entry.started_at.elapsed().as_millis() as u64;
                        entry.pid.store(0, Ordering::Release);
                        true
                    } else {
                        tracing::warn!(
                            session_id,
                            task_id,
                            pid,
                            "Kill signal failed; keeping background task marked running to preserve concurrency limit"
                        );
                        false
                    }
                } else {
                    false
                }
            };
            let active_pids = {
                let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
                snapshot_running_pids(&inner)
            };
            write_running_pids(self.pid_registry_path.as_deref(), &active_pids);
            if fallback_snapshot {
                let _ = self
                    .event_tx
                    .send(BackgroundTaskEvent::Updated(entry.snapshot()));
            }
        }

        if notify_on_next_user_turn {
            // Do not drain the stdout/stderr incremental cursors when returning
            // the UI stop snapshot — `drain_completions_for_user_turn` needs
            // those unread bytes so the LLM learns what the stopped task produced.
            return TaskActionResult {
                snapshot: entry.snapshot(),
                stdout: String::new(),
                stderr: String::new(),
                dropped_bytes: 0,
                matched_pattern: None,
                matched_prior_output: false,
                consecutive_empty_waits: 0,
            };
        }
        Self::collect_action_result(&entry, true)
    }

    /// Atomically drain finished non-manually-stopped tasks for idle auto-wake (Path B).
    pub fn drain_unconsumed_completions(&self, session_id: &str) -> Vec<CompletedTaskNotification> {
        self.drain_completions_inner(session_id, false).0
    }

    /// Atomically drain finished non-manually-stopped tasks AND capture the
    /// currently still-running sibling task IDs in the same per-entry lock pass so
    /// concurrent completions between draining and prompt construction cannot slip
    /// through undetected or appear in both lists.
    pub fn drain_unconsumed_completions_with_running(
        &self,
        session_id: &str,
    ) -> (Vec<CompletedTaskNotification>, Vec<String>) {
        let (drained, running) = self.drain_completions_inner(session_id, false);
        let running_ids = running.into_iter().map(|s| s.id).collect();
        (drained, running_ids)
    }

    /// Atomically drain finished tasks (optionally including user-stopped notices)
    /// AND return snapshots of currently still-running tasks in the same per-entry lock pass.
    pub fn drain_completions_with_running_snapshots(
        &self,
        session_id: &str,
        include_user_stops: bool,
    ) -> (Vec<CompletedTaskNotification>, Vec<BackgroundTaskSnapshot>) {
        self.drain_completions_inner(session_id, include_user_stops)
    }

    /// Atomically drain finished tasks plus any manually stopped notifications
    /// queued for the next user turn (Path A text / multimodal).
    pub fn drain_completions_for_user_turn(
        &self,
        session_id: &str,
    ) -> Vec<CompletedTaskNotification> {
        self.drain_completions_inner(session_id, true).0
    }

    fn drain_completions_inner(
        &self,
        session_id: &str,
        include_user_stops: bool,
    ) -> (Vec<CompletedTaskNotification>, Vec<BackgroundTaskSnapshot>) {
        let entries: Vec<Arc<TaskEntry>> = {
            let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            inner
                .tasks
                .values()
                .filter(|e| e.session_id == session_id)
                .cloned()
                .collect()
        };

        let mut drained = Vec::new();
        let mut running = Vec::new();
        for entry in entries {
            let take = {
                let mut st = entry.state.lock().unwrap_or_else(|e| e.into_inner());
                if !st.status.is_terminal() {
                    running.push(entry.snapshot_with_state(&st));
                    None
                } else {
                    let normal_ready = !st.manually_stopped && st.unnotified_completion;
                    let user_stop_ready = include_user_stops && st.notify_stop_on_next_user_turn;
                    if normal_ready || user_stop_ready {
                        st.unnotified_completion = false;
                        st.notify_stop_on_next_user_turn = false;
                        st.consumed_by_llm = true;
                        Some((
                            st.status.as_str().to_string(),
                            st.status.exit_code(),
                            st.elapsed_ms,
                            st.pending_requeue.take(),
                        ))
                    } else {
                        None
                    }
                }
            };

            if let Some((status, exit_code, elapsed_ms, prev_requeue)) = take {
                let (new_stdout, dropped_out) = entry
                    .stdout
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .read_incremental_with_flush(true);
                let (new_stderr, dropped_err) = entry
                    .stderr
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .read_incremental_with_flush(true);
                let (stdout, stderr, dropped_bytes) = Self::merge_requeued_output(
                    prev_requeue,
                    new_stdout,
                    new_stderr,
                    dropped_out,
                    dropped_err,
                );
                drained.push(CompletedTaskNotification {
                    id: entry.id.clone(),
                    session_id: entry.session_id.clone(),
                    command: entry.command.clone(),
                    status,
                    exit_code,
                    started_at_ms: entry.started_at_ms,
                    elapsed_ms,
                    stdout,
                    stderr,
                    dropped_bytes,
                });
                Self::compact_if_terminal_and_consumed(&entry);
            }
        }
        running.sort_by(|a, b| {
            (
                a.started_at_ms,
                parse_task_seq_number(&a.id).unwrap_or(u32::MAX),
                a.id.as_str(),
            )
                .cmp(&(
                    b.started_at_ms,
                    parse_task_seq_number(&b.id).unwrap_or(u32::MAX),
                    b.id.as_str(),
                ))
        });
        drained.sort_by(|a, b| {
            (
                parse_task_seq_number(&a.id).unwrap_or(u32::MAX),
                a.id.as_str(),
            )
                .cmp(&(
                    parse_task_seq_number(&b.id).unwrap_or(u32::MAX),
                    b.id.as_str(),
                ))
        });
        (drained, running)
    }

    /// Return task IDs of currently unconsumed completions for `session_id` without draining them.
    pub fn unconsumed_completion_ids(&self, session_id: &str) -> Vec<String> {
        let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let mut ids: Vec<String> = inner
            .tasks
            .values()
            .filter_map(|entry| {
                if entry.session_id != session_id {
                    return None;
                }
                let st = entry.state.lock().unwrap_or_else(|e| e.into_inner());
                (st.status.is_terminal() && !st.manually_stopped && st.unnotified_completion)
                    .then(|| entry.id.clone())
            })
            .collect();
        ids.sort_by(|a, b| {
            (parse_task_seq_number(a).unwrap_or(u32::MAX), a.as_str())
                .cmp(&(parse_task_seq_number(b).unwrap_or(u32::MAX), b.as_str()))
        });
        ids
    }

    /// Notify UI subscribers that completions exist but idle auto-wake hit its limit.
    pub fn notify_auto_wake_deferred(&self, session_id: &str, task_ids: Vec<String>) {
        if task_ids.is_empty() {
            return;
        }
        let _ = self.event_tx.send(BackgroundTaskEvent::AutoWakeDeferred {
            session_id: session_id.to_string(),
            task_ids,
        });
    }

    /// Requeue drained notifications (preserving previously drained stdout/stderr)
    /// when an idle auto-wake loses a race or fails before entering the stream,
    /// so Path A or a subsequent wake delivers them losslessly.
    pub fn requeue_unconsumed_completions(
        &self,
        session_id: &str,
        notifications: Vec<CompletedTaskNotification>,
    ) {
        let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        for notif in notifications {
            if let Some(entry) = inner.tasks.get(&(session_id.to_string(), notif.id.clone())) {
                let mut st = entry.state.lock().unwrap_or_else(|e| e.into_inner());
                if st.status.is_terminal() && !st.manually_stopped {
                    st.unnotified_completion = true;
                    st.consumed_by_llm = false;
                    st.pending_requeue = Some(notif);
                }
            }
        }
    }

    /// Consume one consecutive auto-wake slot for `session_id` (max 3).
    pub fn try_consume_auto_wake_budget(&self, session_id: &str) -> bool {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let count = inner
            .consecutive_auto_wakes
            .entry(session_id.to_string())
            .or_insert(0);
        if *count >= MAX_CONSECUTIVE_AUTO_WAKES {
            return false;
        }
        *count += 1;
        true
    }

    /// Refund one auto-wake slot when a scheduled wake aborts before starting a turn.
    pub fn refund_auto_wake_budget(&self, session_id: &str) {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(count) = inner.consecutive_auto_wakes.get_mut(session_id) {
            *count = count.saturating_sub(1);
            if *count == 0 {
                inner.consecutive_auto_wakes.remove(session_id);
            }
        }
    }

    /// List all session IDs currently holding unconsumed terminal task completions.
    pub fn sessions_with_unconsumed_completions(&self) -> Vec<String> {
        let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let mut sessions = std::collections::BTreeSet::new();
        for entry in inner.tasks.values() {
            let st = entry.state.lock().unwrap_or_else(|e| e.into_inner());
            if st.status.is_terminal() && !st.manually_stopped && st.unnotified_completion {
                sessions.insert(entry.session_id.clone());
            }
        }
        sessions.into_iter().collect()
    }

    /// Suppress background idle auto-wake for `session_id` after user cancellation
    /// until the user sends a fresh message (`reset_auto_wake_budget`).
    pub fn suppress_auto_wake_for_session(&self, session_id: &str) {
        if session_id.trim().is_empty() {
            return;
        }
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        inner
            .suppressed_auto_wake_sessions
            .insert(session_id.to_string());
    }

    /// Whether idle auto-wake is suppressed for `session_id` due to an interrupted turn.
    pub fn is_auto_wake_suppressed(&self, session_id: &str) -> bool {
        let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        inner.suppressed_auto_wake_sessions.contains(session_id)
    }

    /// Reset consecutive auto-wake counter when a real user message is accepted.
    pub fn reset_auto_wake_budget(&self, session_id: &str) {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        inner.consecutive_auto_wakes.remove(session_id);
        inner.suppressed_auto_wake_sessions.remove(session_id);
    }

    /// Stop all running tasks for a single session (session deletion).
    pub async fn stop_all_for_session(&self, session_id: &str) {
        self.stop_all_for_session_inner(session_id, true).await;
    }

    /// Stop and discard tasks on `/clear` while preserving the active WebSocket
    /// session's handoff eligibility so post-clear commands still hand off.
    pub async fn clear_session_tasks(&self, session_id: &str) {
        self.stop_all_for_session_inner(session_id, false).await;
    }

    async fn stop_all_for_session_inner(&self, session_id: &str, remove_ws_registration: bool) {
        let entries: Vec<(String, Arc<TaskEntry>)> = {
            let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            inner
                .tasks
                .iter()
                .filter_map(|((sid, tid), entry)| {
                    if sid == session_id && !entry.is_terminal() {
                        Some((tid.clone(), Arc::clone(entry)))
                    } else {
                        None
                    }
                })
                .collect()
        };
        for (tid, entry) in entries {
            let _ = self
                .stop_entry_inner(session_id, &tid, entry, true, false)
                .await;
        }
        let active_pids = {
            let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            inner.tasks.retain(|(sid, _), _| sid != session_id);
            inner.consecutive_auto_wakes.remove(session_id);
            inner.last_workspace_write_by_session.remove(session_id);
            inner.suppressed_auto_wake_sessions.remove(session_id);
            if remove_ws_registration {
                inner.ws_sessions.remove(session_id);
                inner.next_seq_by_session.remove(session_id);
            }
            snapshot_running_pids(&inner)
        };
        write_running_pids(self.pid_registry_path.as_deref(), &active_pids);
    }

    /// Stop every running task across all sessions (server shutdown).
    pub async fn stop_all(&self) {
        let entries: Vec<(String, String, Arc<TaskEntry>)> = {
            let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            inner
                .tasks
                .iter()
                .filter_map(|((sid, tid), entry)| {
                    if !entry.is_terminal() {
                        Some((sid.clone(), tid.clone(), Arc::clone(entry)))
                    } else {
                        None
                    }
                })
                .collect()
        };
        for (sid, tid, entry) in entries {
            let _ = self.stop_entry_inner(&sid, &tid, entry, true, false).await;
        }
        let active_pids = {
            let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            snapshot_running_pids(&inner)
        };
        write_running_pids(self.pid_registry_path.as_deref(), &active_pids);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Stdio;
    use tokio::io::AsyncReadExt;

    fn spawn_test_reader(
        pipe: Option<impl tokio::io::AsyncRead + Unpin + Send + 'static>,
        ring: Arc<Mutex<ByteRing>>,
    ) -> JoinHandle<()> {
        tokio::spawn(async move {
            let Some(mut r) = pipe else { return };
            let mut buf = [0u8; 1024];
            loop {
                match r.read(&mut buf).await {
                    Ok(0) | Err(_) => break,
                    Ok(n) => ring
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .push(&buf[..n]),
                }
            }
        })
    }

    #[test]
    fn byte_ring_tracks_incremental_reads_and_overflow_drops() {
        let mut ring = ByteRing::new(10);
        ring.push(b"hello");
        assert_eq!(ring.read_incremental(), ("hello".to_string(), 0));
        assert_eq!(ring.read_incremental(), (String::new(), 0));

        // Exceeds capacity of 10: 15 bytes pushed -> oldest 5 lost before cursor 5
        ring.push(b"0123456789abcde");
        let (text, dropped) = ring.read_incremental();
        assert_eq!(text, "56789abcde");
        assert_eq!(dropped, 5);
        assert_eq!(ring.tail_preview(4), "bcde");
    }

    #[tokio::test]
    async fn adopt_completes_and_emits_ready_for_auto_wake_once() {
        let tm =
            SessionTaskManager::with_timeouts(Duration::from_millis(50), Duration::from_secs(10));
        let mut rx = tm.subscribe();

        #[cfg(unix)]
        let mut cmd = tokio::process::Command::new("/bin/sh");
        #[cfg(unix)]
        cmd.arg("-c").arg("echo first; sleep 0.5; echo second");
        #[cfg(windows)]
        let mut cmd = tokio::process::Command::new("cmd");
        #[cfg(windows)]
        cmd.arg("/C")
            .arg("echo first & ping -n 2 127.0.0.1 >nul & echo second");

        cmd.stdout(Stdio::piped()).stderr(Stdio::piped());
        #[cfg(unix)]
        cmd.process_group(0);
        let mut child = cmd.spawn().unwrap();
        let out_ring = Arc::new(Mutex::new(ByteRing::new(STDOUT_RING_BYTES)));
        let err_ring = Arc::new(Mutex::new(ByteRing::new(STDERR_RING_BYTES)));
        let out_h = spawn_test_reader(child.stdout.take(), Arc::clone(&out_ring));
        let err_h = spawn_test_reader(child.stderr.take(), Arc::clone(&err_ring));

        let wait_first = Instant::now() + Duration::from_secs(2);
        while Instant::now() < wait_first {
            if out_ring.lock().unwrap().full_snapshot().contains("first") {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        let adopted = match tm.adopt_running_process(
            "s1",
            "sleep_echo".to_string(),
            child,
            out_ring,
            err_ring,
            Some(out_h),
            Some(err_h),
            Instant::now(),
            chrono::Utc::now().timestamp_millis(),
            Duration::from_secs(10),
        ) {
            AdoptOutcome::Adopted(res) => res,
            _ => panic!("expected adoption"),
        };
        assert_eq!(adopted.snapshot.id, "t1");
        assert_eq!(adopted.snapshot.status, "running");

        let mut wake_count = 0usize;
        let deadline = Instant::now() + Duration::from_secs(3);
        while Instant::now() < deadline {
            if let Ok(Ok(BackgroundTaskEvent::ReadyForAutoWake {
                session_id,
                task_id,
            })) = tokio::time::timeout(Duration::from_millis(300), rx.recv()).await
            {
                assert_eq!(session_id, "s1");
                assert_eq!(task_id, "t1");
                wake_count += 1;
                break;
            }
        }
        assert_eq!(wake_count, 1, "expected ReadyForAutoWake once");

        let drained = tm.drain_unconsumed_completions("s1");
        assert_eq!(drained.len(), 1);
        assert_eq!(drained[0].id, "t1");
        assert_eq!(drained[0].status, "completed");
        assert!(
            drained[0].stdout.contains("second"),
            "expected post-handoff output, got {:?}",
            drained[0].stdout
        );
        // Second drain returns empty.
        assert!(tm.drain_unconsumed_completions("s1").is_empty());
    }

    #[tokio::test]
    async fn manual_stop_kills_process_and_suppresses_auto_wake() {
        let tm =
            SessionTaskManager::with_timeouts(Duration::from_millis(50), Duration::from_secs(30));
        let mut rx = tm.subscribe();

        #[cfg(unix)]
        let mut cmd = tokio::process::Command::new("/bin/sh");
        #[cfg(unix)]
        cmd.arg("-c").arg("echo started; sleep 10");
        #[cfg(windows)]
        let mut cmd = tokio::process::Command::new("cmd");
        #[cfg(windows)]
        cmd.arg("/C")
            .arg("echo started & ping -n 11 127.0.0.1 >nul");

        cmd.stdout(Stdio::piped()).stderr(Stdio::piped());
        #[cfg(unix)]
        cmd.process_group(0);
        let mut child = cmd.spawn().unwrap();
        let out_ring = Arc::new(Mutex::new(ByteRing::new(STDOUT_RING_BYTES)));
        let err_ring = Arc::new(Mutex::new(ByteRing::new(STDERR_RING_BYTES)));
        let out_h = spawn_test_reader(child.stdout.take(), Arc::clone(&out_ring));
        let err_h = spawn_test_reader(child.stderr.take(), Arc::clone(&err_ring));

        let adopted = match tm.adopt_running_process(
            "s-stop",
            "sleep 10".to_string(),
            child,
            out_ring,
            err_ring,
            Some(out_h),
            Some(err_h),
            Instant::now(),
            chrono::Utc::now().timestamp_millis(),
            Duration::from_secs(30),
        ) {
            AdoptOutcome::Adopted(res) => res,
            _ => panic!("expected adoption"),
        };
        assert_eq!(tm.list_running("s-stop").len(), 1);

        let stopped = tm.stop("s-stop", &adopted.snapshot.id, true).await.unwrap();
        assert_eq!(stopped.snapshot.status, "stopped");
        assert!(stopped.snapshot.manually_stopped);
        assert!(tm.list_running("s-stop").is_empty());
        assert!(tm.drain_unconsumed_completions("s-stop").is_empty());

        tokio::time::sleep(Duration::from_millis(120)).await;
        while let Ok(ev) = rx.try_recv() {
            if matches!(ev, BackgroundTaskEvent::ReadyForAutoWake { .. }) {
                panic!("manual stop must suppress ReadyForAutoWake");
            }
        }
    }

    #[tokio::test]
    async fn enforces_session_cap_and_auto_wake_budget() {
        let tm =
            SessionTaskManager::with_timeouts(Duration::from_millis(50), Duration::from_secs(30));
        assert!(tm.has_capacity("s-cap"));

        #[cfg(unix)]
        let mk_cmd = || {
            let mut c = tokio::process::Command::new("/bin/sh");
            c.arg("-c").arg("sleep 5");
            c.stdout(Stdio::piped()).stderr(Stdio::piped());
            c.process_group(0);
            c.spawn().unwrap()
        };
        #[cfg(windows)]
        let mk_cmd = || {
            let mut c = tokio::process::Command::new("cmd");
            c.arg("/C").arg("ping -n 6 127.0.0.1 >nul");
            c.stdout(Stdio::piped()).stderr(Stdio::piped());
            c.spawn().unwrap()
        };

        for _ in 0..MAX_RUNNING_PER_SESSION {
            let mut ch = mk_cmd();
            let o = Arc::new(Mutex::new(ByteRing::new(1024)));
            let e = Arc::new(Mutex::new(ByteRing::new(1024)));
            let oh = spawn_test_reader(ch.stdout.take(), Arc::clone(&o));
            let eh = spawn_test_reader(ch.stderr.take(), Arc::clone(&e));
            match tm.adopt_running_process(
                "s-cap",
                "sleep 5".to_string(),
                ch,
                o,
                e,
                Some(oh),
                Some(eh),
                Instant::now(),
                0,
                Duration::from_secs(10),
            ) {
                AdoptOutcome::Adopted(_) => {}
                _ => panic!("expected capacity"),
            }
        }
        assert!(!tm.has_capacity("s-cap"));
        assert!(tm.has_capacity("s-other"));

        // Attempting to adopt past session capacity returns CapacityFull without killing child.
        let mut extra_ch = mk_cmd();
        let eo = Arc::new(Mutex::new(ByteRing::new(1024)));
        let ee = Arc::new(Mutex::new(ByteRing::new(1024)));
        let eoh = spawn_test_reader(extra_ch.stdout.take(), Arc::clone(&eo));
        let eeh = spawn_test_reader(extra_ch.stderr.take(), Arc::clone(&ee));
        match tm.adopt_running_process(
            "s-cap",
            "sleep 5".to_string(),
            extra_ch,
            eo,
            ee,
            Some(eoh),
            Some(eeh),
            Instant::now(),
            0,
            Duration::from_secs(10),
        ) {
            AdoptOutcome::CapacityFull {
                mut child,
                out_task,
                err_task,
            } => {
                kill_process_by_pid(child.id());
                let _ = child.wait().await;
                if let Some(h) = out_task {
                    h.abort();
                }
                if let Some(h) = err_task {
                    h.abort();
                }
            }
            _ => panic!("expected CapacityFull"),
        }

        for _ in 0..MAX_CONSECUTIVE_AUTO_WAKES {
            assert!(tm.try_consume_auto_wake_budget("s-cap"));
        }
        assert!(!tm.try_consume_auto_wake_budget("s-cap"));
        tm.reset_auto_wake_budget("s-cap");
        assert!(tm.try_consume_auto_wake_budget("s-cap"));

        tm.stop_all_for_session("s-cap").await;
        assert!(tm.list_running("s-cap").is_empty());
    }

    #[test]
    fn byte_ring_tail_preview_skips_split_multibyte_utf8() {
        let mut ring = ByteRing::new(64);
        // Push "A" + three 3-byte Chinese chars (10 bytes total).
        let text = "A你好世界";
        ring.push(text.as_bytes());
        // Asking for 1 char cuts at byte len - 4 (middle of a 3-byte sequence).
        let p = ring.tail_preview(1);
        assert_eq!(p, "界");
        assert!(!p.contains('\u{FFFD}'));
    }

    #[test]
    fn handoff_gating_defaults_off_for_non_ws_and_enables_per_session() {
        let tm = SessionTaskManager::new();
        assert!(!tm.is_handoff_enabled("im-feishu-1"));
        assert!(!tm.is_handoff_enabled("rest-1"));
        tm.enable_session_handoff("ws-1");
        assert!(tm.is_handoff_enabled("ws-1"));
        assert!(!tm.is_handoff_enabled("im-feishu-1"));
    }

    #[tokio::test]
    async fn budget_exhaustion_clears_has_session_tasks_once_drained() {
        let tm =
            SessionTaskManager::with_timeouts(Duration::from_millis(50), Duration::from_secs(10));
        #[cfg(unix)]
        let mut cmd = tokio::process::Command::new("/bin/sh");
        #[cfg(unix)]
        cmd.arg("-c").arg("echo hi");
        #[cfg(windows)]
        let mut cmd = tokio::process::Command::new("cmd");
        #[cfg(windows)]
        cmd.arg("/C").arg("echo hi");
        cmd.stdout(Stdio::piped()).stderr(Stdio::piped());
        #[cfg(unix)]
        cmd.process_group(0);
        let mut child = cmd.spawn().unwrap();
        let o = Arc::new(Mutex::new(ByteRing::new(1024)));
        let e = Arc::new(Mutex::new(ByteRing::new(1024)));
        let oh = spawn_test_reader(child.stdout.take(), Arc::clone(&o));
        let eh = spawn_test_reader(child.stderr.take(), Arc::clone(&e));

        match tm.adopt_running_process(
            "s-budget",
            "echo hi".to_string(),
            child,
            o,
            e,
            Some(oh),
            Some(eh),
            Instant::now(),
            0,
            Duration::from_secs(5),
        ) {
            AdoptOutcome::Adopted(_) => {}
            _ => panic!("expected Adopted"),
        }

        // Wait until process exits
        let _ = tm.wait("s-budget", "t1", Duration::from_secs(2)).await;
        // Wait called read/consumed -> has_session_tasks should already be false!
        assert!(!tm.has_session_tasks("s-budget"));
    }

    #[tokio::test]
    async fn requeue_unconsumed_completions_preserves_drained_stdout_and_stderr() {
        let tm =
            SessionTaskManager::with_timeouts(Duration::from_millis(50), Duration::from_secs(10));
        #[cfg(unix)]
        let mut cmd = tokio::process::Command::new("/bin/sh");
        #[cfg(unix)]
        cmd.arg("-c").arg("echo out-line; echo err-line >&2");
        #[cfg(windows)]
        let mut cmd = tokio::process::Command::new("cmd");
        #[cfg(windows)]
        cmd.arg("/C").arg("echo out-line & echo err-line 1>&2");
        cmd.stdout(Stdio::piped()).stderr(Stdio::piped());
        #[cfg(unix)]
        cmd.process_group(0);
        let mut child = cmd.spawn().unwrap();
        let o = Arc::new(Mutex::new(ByteRing::new(1024)));
        let e = Arc::new(Mutex::new(ByteRing::new(1024)));
        let oh = spawn_test_reader(child.stdout.take(), Arc::clone(&o));
        let eh = spawn_test_reader(child.stderr.take(), Arc::clone(&e));

        match tm.adopt_running_process(
            "s-requeue",
            "echo test".to_string(),
            child,
            o,
            e,
            Some(oh),
            Some(eh),
            Instant::now(),
            0,
            Duration::from_secs(5),
        ) {
            AdoptOutcome::Adopted(_) => {}
            _ => panic!("expected Adopted"),
        }

        // Wait until process finalizes unnotified_completion
        let deadline = Instant::now() + Duration::from_secs(2);
        while !tm.has_unconsumed_completions("s-requeue") && Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(tm.has_unconsumed_completions("s-requeue"));
        assert_eq!(
            tm.sessions_with_unconsumed_completions(),
            vec!["s-requeue".to_string()]
        );

        let drained_first = tm.drain_unconsumed_completions("s-requeue");
        assert_eq!(drained_first.len(), 1);
        assert!(drained_first[0].stdout.contains("out-line"));
        assert!(drained_first[0].stderr.contains("err-line"));
        assert!(!tm.has_unconsumed_completions("s-requeue"));

        // Requeue after a simulated race loss and verify output is preserved on second drain.
        tm.requeue_unconsumed_completions("s-requeue", drained_first);
        assert!(tm.has_unconsumed_completions("s-requeue"));
        let drained_second = tm.drain_unconsumed_completions("s-requeue");
        assert_eq!(drained_second.len(), 1);
        assert!(
            drained_second[0].stdout.contains("out-line"),
            "stdout must survive requeue: {:?}",
            drained_second[0].stdout
        );
        assert!(
            drained_second[0].stderr.contains("err-line"),
            "stderr must survive requeue: {:?}",
            drained_second[0].stderr
        );
    }

    #[test]
    fn auto_wake_budget_refund_and_clear_session_tasks_preserve_ws() {
        let tm = SessionTaskManager::new();
        tm.enable_session_handoff("s-ws");
        assert!(tm.is_handoff_enabled("s-ws"));

        assert!(tm.try_consume_auto_wake_budget("s-ws"));
        assert!(tm.try_consume_auto_wake_budget("s-ws"));
        assert!(tm.try_consume_auto_wake_budget("s-ws"));
        assert!(!tm.try_consume_auto_wake_budget("s-ws"));
        tm.refund_auto_wake_budget("s-ws");
        assert!(tm.try_consume_auto_wake_budget("s-ws"));
        assert!(!tm.try_consume_auto_wake_budget("s-ws"));
    }

    #[tokio::test]
    async fn clear_session_tasks_preserves_ws_handoff_registration() {
        let tm = SessionTaskManager::new();
        tm.enable_session_handoff("s-clear");
        assert!(tm.is_handoff_enabled("s-clear"));
        tm.clear_session_tasks("s-clear").await;
        assert!(
            tm.is_handoff_enabled("s-clear"),
            "/clear must preserve active WebSocket handoff eligibility"
        );
        tm.stop_all_for_session("s-clear").await;
        assert!(
            !tm.is_handoff_enabled("s-clear"),
            "session deletion must remove WebSocket handoff registration"
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn seed_session_sequence_from_history_avoids_restart_id_collision() {
        use crate::agent::types::{AgentMessage, ToolCall};

        let tm =
            SessionTaskManager::with_timeouts(Duration::from_millis(20), Duration::from_secs(5));
        let history = vec![
            AgentMessage::assistant_with_tools(
                "",
                vec![ToolCall {
                    name: "shell".to_string(),
                    id: "call_1".to_string(),
                    arguments: serde_json::json!({"command": "sleep 5"}),
                    result: Some(serde_json::json!({"background": true, "task_id": "t3"})),
                    round: Some(1),
                }],
            ),
            AgentMessage::assistant_with_tools(
                "",
                vec![ToolCall {
                    name: "shell".to_string(),
                    id: "bg_t4_1700000000".to_string(),
                    arguments: serde_json::json!({"task_id": "t4", "task_action": "result"}),
                    result: Some(serde_json::json!({"task_id": "t4", "exit_code": 0})),
                    round: Some(1),
                }],
            ),
        ];
        tm.seed_session_sequence_from_history("s-seed", &history);

        let mut cmd = tokio::process::Command::new("/bin/sh");
        cmd.arg("-c").arg("sleep 0.5").process_group(0);
        cmd.stdout(Stdio::piped()).stderr(Stdio::piped());
        let child = cmd.spawn().unwrap();
        let outcome = tm.adopt_running_process(
            "s-seed",
            "sleep 0.5".to_string(),
            child,
            Arc::new(Mutex::new(ByteRing::new(1024))),
            Arc::new(Mutex::new(ByteRing::new(1024))),
            None,
            None,
            Instant::now(),
            1_700_000_005_000,
            Duration::from_secs(5),
        );
        match outcome {
            AdoptOutcome::Adopted(res) => {
                assert_eq!(res.snapshot.id, "t5", "next task ID after t4 must be t5");
            }
            _ => panic!("expected adoption"),
        }
        tm.stop_all_for_session("s-seed").await;
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn pid_registry_cleans_up_orphans_on_startup() {
        let dir = tempfile::tempdir().unwrap();
        let reg_path = dir.path().join("bg_shell_pids.json");

        // Start a child in its own process group simulating an orphan left behind after crash.
        let started_at_ms = chrono::Utc::now().timestamp_millis();
        let mut cmd = tokio::process::Command::new("/bin/sh");
        cmd.arg("-c").arg("sleep 37").process_group(0);
        cmd.stdout(Stdio::null()).stderr(Stdio::null());
        let mut child = cmd.spawn().unwrap();
        let orphan_pid = child.id().expect("child pid");

        let tm =
            SessionTaskManager::with_timeouts(Duration::from_millis(20), Duration::from_secs(5))
                .with_pid_registry_path(reg_path.clone());

        let record = serde_json::json!([{
            "session_id": "s-orphan",
            "task_id": "t1",
            "pid": orphan_pid,
            "started_at_ms": started_at_ms,
        }]);
        std::fs::write(&reg_path, serde_json::to_vec(&record).unwrap()).unwrap();

        let killed = tm.cleanup_orphaned_tasks_on_startup();
        assert_eq!(killed, 1);
        assert!(
            !reg_path.exists(),
            "startup cleanup must remove stale registry file"
        );
        let status = tokio::time::timeout(Duration::from_secs(2), child.wait())
            .await
            .expect("orphan child must terminate immediately after killpg")
            .unwrap();
        assert!(!status.success());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn stop_from_user_defers_notice_to_user_turn_without_triggering_auto_wake() {
        let tm =
            SessionTaskManager::with_timeouts(Duration::from_millis(20), Duration::from_secs(10));
        let mut cmd = tokio::process::Command::new("/bin/sh");
        cmd.arg("-c").arg("sleep 10").process_group(0);
        cmd.stdout(Stdio::piped()).stderr(Stdio::piped());
        let child = cmd.spawn().unwrap();
        match tm.adopt_running_process(
            "s-user-stop",
            "sleep 10".to_string(),
            child,
            Arc::new(Mutex::new(ByteRing::new(1024))),
            Arc::new(Mutex::new(ByteRing::new(1024))),
            None,
            None,
            Instant::now(),
            1_700_000_000_000,
            Duration::from_secs(10),
        ) {
            AdoptOutcome::Adopted(_) => {}
            _ => panic!("expected adoption"),
        }

        let res = tm.stop_from_user("s-user-stop", "t1").await.unwrap();
        assert_eq!(res.snapshot.status, "stopped");

        // Must NEVER trigger idle auto-wake Path B:
        assert!(!tm.has_unconsumed_completions("s-user-stop"));
        assert!(tm.drain_unconsumed_completions("s-user-stop").is_empty());

        // Must be delivered once to the next real user turn (Path A):
        let user_turn = tm.drain_completions_for_user_turn("s-user-stop");
        assert_eq!(user_turn.len(), 1);
        assert_eq!(user_turn[0].id, "t1");
        assert_eq!(user_turn[0].status, "stopped");
        assert!(tm.drain_completions_for_user_turn("s-user-stop").is_empty());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn lookup_or_consume_deduplicates_running_and_completed_respecting_wd_and_writes() {
        let tm =
            SessionTaskManager::with_timeouts(Duration::from_millis(20), Duration::from_secs(10));

        let mut cmd = tokio::process::Command::new("/bin/sh");
        cmd.arg("-c")
            .arg("sleep 0.25 && echo DEDUP_OUTPUT")
            .process_group(0);
        cmd.stdout(Stdio::piped()).stderr(Stdio::piped());
        let mut child = cmd.spawn().unwrap();
        let stdout_ring = Arc::new(Mutex::new(ByteRing::new(1024)));
        let stderr_ring = Arc::new(Mutex::new(ByteRing::new(1024)));
        let out_pipe = child.stdout.take().unwrap();
        let out_ring_clone = Arc::clone(&stdout_ring);
        let oh = tokio::spawn(async move {
            use tokio::io::AsyncReadExt;
            let mut pipe = out_pipe;
            let mut buf = [0u8; 256];
            while let Ok(n) = pipe.read(&mut buf).await {
                if n == 0 {
                    break;
                }
                out_ring_clone.lock().unwrap().push(&buf[..n]);
            }
        });

        match tm.adopt_running_process_in_dir(
            "s-dedup",
            "sleep 0.25 && echo DEDUP_OUTPUT".to_string(),
            Some("/tmp/dir_a".to_string()),
            child,
            stdout_ring,
            stderr_ring,
            Some(oh),
            None,
            Instant::now(),
            1_700_000_000_000,
            Duration::from_secs(10),
        ) {
            AdoptOutcome::Adopted(_) => {}
            _ => panic!("expected adoption"),
        }

        assert!(tm.has_any_running_tasks());
        assert!(tm.has_task("s-dedup", "t1"));
        assert!(!tm.has_task("s-dedup", "t2"));
        assert_eq!(tm.list_active_task_ids("s-dedup"), vec!["t1".to_string()]);

        // Different working_dir must not collide.
        assert!(
            tm.lookup_or_consume_by_command(
                "s-dedup",
                "sleep 0.25 && echo DEDUP_OUTPUT",
                Some("/tmp/dir_b"),
            )
            .is_none()
        );

        // Same command + working_dir while running -> AlreadyRunning (does not consume).
        match tm.lookup_or_consume_by_command(
            "s-dedup",
            "  sleep 0.25 && echo DEDUP_OUTPUT  ",
            Some("/tmp/dir_a"),
        ) {
            Some(CommandTaskLookup::AlreadyRunning(res)) => {
                assert_eq!(res.snapshot.id, "t1");
                assert_eq!(res.snapshot.status, "running");
            }
            other => panic!("expected AlreadyRunning, got {other:?}"),
        }

        // Wait for natural completion.
        let deadline = Instant::now() + Duration::from_secs(3);
        while !tm.has_unconsumed_completions("s-dedup") && Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(15)).await;
        }
        assert!(tm.has_unconsumed_completions("s-dedup"));
        assert!(!tm.has_any_running_tasks());

        // After completion, same command returns CompletedUnconsumed and consumes it atomically.
        match tm.lookup_or_consume_by_command(
            "s-dedup",
            "sleep 0.25 && echo DEDUP_OUTPUT",
            Some("/tmp/dir_a"),
        ) {
            Some(CommandTaskLookup::CompletedUnconsumed(res)) => {
                assert_eq!(res.snapshot.id, "t1");
                assert_eq!(res.snapshot.status, "completed");
                assert_eq!(res.snapshot.exit_code, Some(0));
                assert!(res.stdout.contains("DEDUP_OUTPUT"), "got {:?}", res.stdout);
            }
            other => panic!("expected CompletedUnconsumed, got {other:?}"),
        }
        assert!(!tm.has_unconsumed_completions("s-dedup"));
        assert!(tm.list_active_task_ids("s-dedup").is_empty());
        assert!(
            tm.lookup_or_consume_by_command(
                "s-dedup",
                "sleep 0.25 && echo DEDUP_OUTPUT",
                Some("/tmp/dir_a"),
            )
            .is_none()
        );

        // Workspace modification invalidates unconsumed completed-task reuse.
        let mut cmd2 = tokio::process::Command::new("/bin/sh");
        cmd2.arg("-c").arg("echo v1").process_group(0);
        cmd2.stdout(Stdio::piped()).stderr(Stdio::piped());
        let child2 = cmd2.spawn().unwrap();
        match tm.adopt_running_process_in_dir(
            "s-dedup",
            "echo v1".to_string(),
            None,
            child2,
            Arc::new(Mutex::new(ByteRing::new(1024))),
            Arc::new(Mutex::new(ByteRing::new(1024))),
            None,
            None,
            Instant::now(),
            1_700_000_001_000,
            Duration::from_secs(10),
        ) {
            AdoptOutcome::Adopted(_) => {}
            _ => panic!("expected adoption"),
        }
        let deadline = Instant::now() + Duration::from_secs(2);
        while !tm.has_unconsumed_completions("s-dedup") && Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        tm.mark_workspace_modified("s-dedup");
        assert!(
            tm.lookup_or_consume_by_command("s-dedup", "echo v1", None)
                .is_none(),
            "workspace write must invalidate reusing completed unconsumed task"
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn running_task_dedupe_invalidated_after_mark_workspace_modified() {
        let tm =
            SessionTaskManager::with_timeouts(Duration::from_millis(20), Duration::from_secs(10));
        let mut cmd = tokio::process::Command::new("/bin/sh");
        cmd.arg("-c").arg("sleep 5").process_group(0);
        cmd.stdout(Stdio::piped()).stderr(Stdio::piped());
        let child = cmd.spawn().unwrap();
        match tm.adopt_running_process_in_dir(
            "s-run-stale",
            "python3 script.py".to_string(),
            None,
            child,
            Arc::new(Mutex::new(ByteRing::new(1024))),
            Arc::new(Mutex::new(ByteRing::new(1024))),
            None,
            None,
            Instant::now(),
            1_700_000_000_000,
            Duration::from_secs(10),
        ) {
            AdoptOutcome::Adopted(_) => {}
            _ => panic!("expected adoption"),
        }
        assert!(matches!(
            tm.lookup_or_consume_by_command("s-run-stale", "python3 script.py", None),
            Some(CommandTaskLookup::AlreadyRunning(_))
        ));

        tm.mark_workspace_modified("s-run-stale");
        assert!(
            tm.lookup_or_consume_by_command("s-run-stale", "python3 script.py", None)
                .is_none(),
            "workspace write must invalidate AlreadyRunning dedupe for pre-edit process"
        );
        tm.stop_all_for_session("s-run-stale").await;
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn wait_until_matches_reactive_stdout_and_stderr_pattern_while_running() {
        let tm =
            SessionTaskManager::with_timeouts(Duration::from_millis(20), Duration::from_secs(10));
        let mut cmd = tokio::process::Command::new("/bin/sh");
        cmd.arg("-c")
            .arg("sleep 0.08; echo 'LISTENING 127.0.0.1:8080' >&2; sleep 10")
            .process_group(0);
        cmd.stdout(Stdio::piped()).stderr(Stdio::piped());
        let mut child = cmd.spawn().unwrap();
        let stdout_ring = Arc::new(Mutex::new(ByteRing::new(STDOUT_RING_BYTES)));
        let stderr_ring = Arc::new(Mutex::new(ByteRing::new(STDERR_RING_BYTES)));
        let output_notify = Arc::new(Notify::new());
        let err_pipe = child.stderr.take().unwrap();
        let err_ring_c = Arc::clone(&stderr_ring);
        let notify_c = Arc::clone(&output_notify);
        let eh = tokio::spawn(async move {
            use tokio::io::AsyncReadExt;
            let mut pipe = err_pipe;
            let mut buf = [0u8; 256];
            while let Ok(n) = pipe.read(&mut buf).await {
                if n == 0 {
                    break;
                }
                err_ring_c.lock().unwrap().push(&buf[..n]);
                notify_c.notify_waiters();
            }
        });

        match tm.adopt_running_process_in_dir_with_notify(
            "s-until-run",
            "serve".to_string(),
            None,
            child,
            stdout_ring,
            stderr_ring,
            None,
            Some(eh),
            output_notify,
            Instant::now(),
            1_700_000_000_000,
            Duration::from_secs(10),
        ) {
            AdoptOutcome::Adopted(_) => {}
            _ => panic!("expected adoption"),
        }

        let started = Instant::now();
        let res = tm
            .wait_until(
                "s-until-run",
                "t1",
                Duration::from_secs(5),
                Some(r"LISTENING \d+\.\d+\.\d+\.\d+:\d+"),
            )
            .await
            .unwrap();
        assert!(
            started.elapsed() < Duration::from_secs(2),
            "reactive match must wake quickly without waiting for full timeout"
        );
        assert_eq!(res.snapshot.status, "running");
        assert_eq!(res.matched_pattern, Some(true));
        assert!(res.stderr.contains("LISTENING 127.0.0.1:8080"));
        assert!(tm.has_session_tasks("s-until-run"));
        tm.stop_all_for_session("s-until-run").await;
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn wait_until_returns_matched_false_on_timeout_and_rejects_invalid_regex() {
        let tm =
            SessionTaskManager::with_timeouts(Duration::from_millis(20), Duration::from_secs(10));
        let bad = tm
            .wait_until(
                "s-until-err",
                "t1",
                Duration::from_secs(1),
                Some("[unclosed"),
            )
            .await
            .unwrap_err();
        assert!(matches!(bad, ToolError::InvalidArguments(_)));

        let mut cmd = tokio::process::Command::new("/bin/sh");
        cmd.arg("-c")
            .arg("echo 'booting...'; sleep 5")
            .process_group(0);
        cmd.stdout(Stdio::piped()).stderr(Stdio::piped());
        let child = cmd.spawn().unwrap();
        match tm.adopt_running_process_in_dir(
            "s-until-err",
            "sleep 5".to_string(),
            None,
            child,
            Arc::new(Mutex::new(ByteRing::new(1024))),
            Arc::new(Mutex::new(ByteRing::new(1024))),
            None,
            None,
            Instant::now(),
            1_700_000_000_000,
            Duration::from_secs(10),
        ) {
            AdoptOutcome::Adopted(_) => {}
            _ => panic!("expected adoption"),
        }

        let res = tm
            .wait_until(
                "s-until-err",
                "t1",
                Duration::from_millis(120),
                Some("NEVER_APPEARS"),
            )
            .await
            .unwrap();
        assert_eq!(res.snapshot.status, "running");
        assert_eq!(res.matched_pattern, Some(false));
        tm.stop_all_for_session("s-until-err").await;
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn wait_until_returns_on_early_exit_with_final_output_checked() {
        let tm =
            SessionTaskManager::with_timeouts(Duration::from_millis(20), Duration::from_secs(10));
        let spawn_adopted = |tm: &SessionTaskManager, sid: &str, script: &str| {
            let mut cmd = tokio::process::Command::new("/bin/sh");
            cmd.arg("-c").arg(script).process_group(0);
            cmd.stdout(Stdio::piped()).stderr(Stdio::piped());
            let mut child = cmd.spawn().unwrap();
            let stdout_ring = Arc::new(Mutex::new(ByteRing::new(STDOUT_RING_BYTES)));
            let stderr_ring = Arc::new(Mutex::new(ByteRing::new(STDERR_RING_BYTES)));
            let output_notify = Arc::new(Notify::new());
            let out_pipe = child.stdout.take().unwrap();
            let out_ring_c = Arc::clone(&stdout_ring);
            let notify_c = Arc::clone(&output_notify);
            let oh = tokio::spawn(async move {
                use tokio::io::AsyncReadExt;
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
                sid,
                script.to_string(),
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
                _ => panic!("expected adoption"),
            }
        };

        // Case 1: Process exits early without matching `until` -> returns quickly on exit with `matched_pattern = Some(false)` and full stdout.
        spawn_adopted(&tm, "s-until-exit-1", "sleep 0.06; echo EARLY_EXIT_ONLY");
        let t0 = Instant::now();
        let res1 = tm
            .wait_until(
                "s-until-exit-1",
                "t1",
                Duration::from_secs(5),
                Some("NEVER_MATCHES"),
            )
            .await
            .unwrap();
        assert!(t0.elapsed() < Duration::from_secs(2));
        assert_eq!(res1.snapshot.status, "completed");
        assert_eq!(res1.matched_pattern, Some(false));
        assert!(res1.stdout.contains("EARLY_EXIT_ONLY"));

        // Case 2: Process already completed before `wait_until` runs -> terminal branch still inspects final unread output and returns `matched_pattern = Some(true)`.
        spawn_adopted(&tm, "s-until-exit-2", "echo FINAL_EXIT_OK");
        let deadline = Instant::now() + Duration::from_secs(2);
        while !tm.has_unconsumed_completions("s-until-exit-2") && Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        let res2 = tm
            .wait_until(
                "s-until-exit-2",
                "t1",
                Duration::from_secs(5),
                Some("FINAL_EXIT_OK"),
            )
            .await
            .unwrap();
        assert_eq!(res2.snapshot.status, "completed");
        assert_eq!(res2.matched_pattern, Some(true));
        assert!(res2.stdout.contains("FINAL_EXIT_OK"));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn list_session_tasks_returns_running_and_finished_chronologically() {
        let tm =
            SessionTaskManager::with_timeouts(Duration::from_millis(20), Duration::from_secs(10));
        let mut c1 = tokio::process::Command::new("/bin/sh");
        c1.arg("-c").arg("echo fast").process_group(0);
        c1.stdout(Stdio::piped()).stderr(Stdio::piped());
        let child1 = c1.spawn().unwrap();
        match tm.adopt_running_process_in_dir(
            "s-list-all",
            "echo fast".to_string(),
            None,
            child1,
            Arc::new(Mutex::new(ByteRing::new(1024))),
            Arc::new(Mutex::new(ByteRing::new(1024))),
            None,
            None,
            Instant::now(),
            1_700_000_000_100,
            Duration::from_secs(10),
        ) {
            AdoptOutcome::Adopted(_) => {}
            _ => panic!("expected adoption"),
        }
        let _ = tm
            .wait("s-list-all", "t1", Duration::from_secs(2))
            .await
            .unwrap();

        let mut c2 = tokio::process::Command::new("/bin/sh");
        c2.arg("-c").arg("sleep 5").process_group(0);
        c2.stdout(Stdio::piped()).stderr(Stdio::piped());
        let child2 = c2.spawn().unwrap();
        match tm.adopt_running_process_in_dir(
            "s-list-all",
            "sleep 5".to_string(),
            None,
            child2,
            Arc::new(Mutex::new(ByteRing::new(1024))),
            Arc::new(Mutex::new(ByteRing::new(1024))),
            None,
            None,
            Instant::now(),
            1_700_000_000_200,
            Duration::from_secs(10),
        ) {
            AdoptOutcome::Adopted(_) => {}
            _ => panic!("expected adoption"),
        }

        let all = tm.list_session_tasks("s-list-all");
        assert_eq!(all.len(), 2);
        assert_eq!(all[0].id, "t1");
        assert_eq!(all[0].status, "completed");
        assert_eq!(all[1].id, "t2");
        assert_eq!(all[1].status, "running");
        tm.stop_all_for_session("s-list-all").await;
    }

    #[tokio::test]
    async fn consecutive_empty_waits_increment_while_silent_and_reset_on_output() {
        let tm = SessionTaskManager::with_timeouts(
            Duration::from_secs(DEFAULT_SOFT_HANDOFF_SECS),
            TASK_MAX_TTL,
        );
        tm.enable_session_handoff("s-silence");
        let mut c = tokio::process::Command::new("/bin/sh");
        c.arg("-c")
            .arg("echo EARLY_OUT; sleep 0.25; echo LATER_OUT; sleep 5")
            .process_group(0);
        c.stdout(Stdio::piped()).stderr(Stdio::piped());
        let mut child = c.spawn().unwrap();
        let stdout_ring = Arc::new(Mutex::new(ByteRing::new(STDOUT_RING_BYTES)));
        let stderr_ring = Arc::new(Mutex::new(ByteRing::new(STDERR_RING_BYTES)));
        let output_notify = Arc::new(Notify::new());
        let out_pipe = child.stdout.take().unwrap();
        let out_c = Arc::clone(&stdout_ring);
        let notify_c = Arc::clone(&output_notify);
        let oh = tokio::spawn(async move {
            let mut pipe = out_pipe;
            let mut buf = [0u8; 128];
            while let Ok(n) = pipe.read(&mut buf).await {
                if n == 0 {
                    break;
                }
                out_c.lock().unwrap().push(&buf[..n]);
                notify_c.notify_waiters();
            }
        });

        match tm.adopt_running_process_in_dir_with_notify(
            "s-silence",
            "daemon".to_string(),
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
            AdoptOutcome::Adopted(adopted) => {
                // Consume initial output if not already drained during adoption
                let _ = adopted;
            }
            _ => panic!("expected adoption"),
        }

        // Ensure EARLY_OUT is flushed and consumed by status()
        tokio::time::sleep(Duration::from_millis(60)).await;
        let _ = tm.status("s-silence", "t1").unwrap();

        let w1 = tm
            .wait_until("s-silence", "t1", Duration::from_millis(30), None)
            .await
            .unwrap();
        assert_eq!(w1.consecutive_empty_waits, 1);

        let w2 = tm
            .wait_until("s-silence", "t1", Duration::from_millis(30), None)
            .await
            .unwrap();
        assert_eq!(w2.consecutive_empty_waits, 2);

        // Wait until LATER_OUT arrives -> resets streak to 0
        let w3 = tm
            .wait_until(
                "s-silence",
                "t1",
                Duration::from_millis(400),
                Some("LATER_OUT"),
            )
            .await
            .unwrap();
        assert_eq!(w3.matched_pattern, Some(true));
        assert_eq!(w3.consecutive_empty_waits, 0);

        // Wrapped outer quotes in `until` strip cleanly and match already-captured output
        // immediately without blocking until timeout.
        let started = Instant::now();
        let w4 = tm
            .wait_until(
                "s-silence",
                "t1",
                Duration::from_secs(5),
                Some("\"EARLY_OUT\""),
            )
            .await
            .unwrap();
        assert!(
            started.elapsed() < Duration::from_millis(500),
            "prior captured match must return immediately, took {:?}",
            started.elapsed()
        );
        assert_eq!(w4.matched_pattern, Some(true));
        assert!(w4.matched_prior_output);

        tm.stop_all_for_session("s-silence").await;
    }

    #[test]
    fn byte_ring_shrink_to_tail_keeps_recent_tail_and_cursor() {
        let mut ring = ByteRing::new(64 * 1024);
        let payload: String = (0..1000)
            .map(|i| format!("row-{i:04}-payload-content\n"))
            .collect();
        ring.push(payload.as_bytes());
        let (read_text, dropped_before) = ring.read_incremental();
        assert_eq!(dropped_before, 0);
        assert_eq!(read_text.len(), payload.len());

        ring.shrink_to_tail(CONSUMED_TASK_TAIL_BYTES);
        let snap = ring.full_snapshot();
        assert!(snap.len() <= CONSUMED_TASK_TAIL_BYTES);
        assert!(snap.contains("row-0999-payload-content"));
        assert!(!snap.contains("row-0000-payload-content"));

        // Incremental read after already-consumed compaction yields empty with 0 dropped.
        let (after_text, dropped_after) = ring.read_incremental();
        assert!(after_text.is_empty());
        assert_eq!(dropped_after, 0);
    }

    #[test]
    fn byte_ring_read_incremental_holds_back_split_utf8_across_chunks() {
        let mut ring = ByteRing::new(1024);
        let bytes = "ab你好cd".as_bytes();
        // Cut right inside '你' (3 bytes: 0xE4 0xBD 0xA0)
        ring.push(&bytes[..4]);
        let (part1, d1) = ring.read_incremental();
        assert_eq!(d1, 0);
        assert_eq!(part1, "ab");

        ring.push(&bytes[4..]);
        let (part2, d2) = ring.read_incremental();
        assert_eq!(d2, 0);
        assert_eq!(part2, "你好cd");
    }

    #[test]
    fn suppress_auto_wake_toggles_and_resets_with_budget() {
        let tm = SessionTaskManager::with_timeouts(
            Duration::from_secs(DEFAULT_SOFT_HANDOFF_SECS),
            TASK_MAX_TTL,
        );
        assert!(!tm.is_auto_wake_suppressed("s1"));
        tm.suppress_auto_wake_for_session("s1");
        assert!(tm.is_auto_wake_suppressed("s1"));
        tm.reset_auto_wake_budget("s1");
        assert!(!tm.is_auto_wake_suppressed("s1"));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn stop_from_user_race_after_natural_exit_preserves_completion() {
        let tm =
            SessionTaskManager::with_timeouts(Duration::from_millis(20), Duration::from_secs(10));
        let mut cmd = tokio::process::Command::new("/bin/sh");
        cmd.arg("-c").arg("echo DONE_OK");
        cmd.stdout(Stdio::piped()).stderr(Stdio::piped());
        cmd.process_group(0);
        let mut child = cmd.spawn().unwrap();
        let out_ring = Arc::new(Mutex::new(ByteRing::new(STDOUT_RING_BYTES)));
        let err_ring = Arc::new(Mutex::new(ByteRing::new(STDERR_RING_BYTES)));
        let out_h = spawn_test_reader(child.stdout.take(), Arc::clone(&out_ring));
        let err_h = spawn_test_reader(child.stderr.take(), Arc::clone(&err_ring));
        let _ = match tm.adopt_running_process(
            "s-race",
            "echo DONE_OK".to_string(),
            child,
            out_ring,
            err_ring,
            Some(out_h),
            Some(err_h),
            Instant::now(),
            chrono::Utc::now().timestamp_millis(),
            Duration::from_secs(10),
        ) {
            AdoptOutcome::Adopted(r) => r,
            _ => panic!("expected adoption"),
        };

        // Wait until natural exit completes.
        let deadline = Instant::now() + Duration::from_secs(3);
        while Instant::now() < deadline && !tm.has_unconsumed_completions("s-race") {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(tm.has_unconsumed_completions("s-race"));

        // Racing UI stop must NOT discard the natural completion or advance cursors.
        let stop_res = tm.stop_from_user("s-race", "t1").await.unwrap();
        assert_eq!(stop_res.snapshot.status, "completed");
        let drained = tm.drain_unconsumed_completions("s-race");
        assert_eq!(drained.len(), 1);
        assert!(drained[0].stdout.contains("DONE_OK"), "{:?}", drained[0]);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn startup_orphan_cleanup_verifies_process_start_time() {
        let tmp = tempfile::tempdir().unwrap();
        let reg_path = tmp.path().join("bg_pids.json");
        let tm = SessionTaskManager::with_timeouts(Duration::from_secs(1), Duration::from_secs(10))
            .with_pid_registry_path(reg_path.clone());

        let mut cmd = tokio::process::Command::new("/bin/sh");
        cmd.arg("-c").arg("sleep 37");
        cmd.process_group(0);
        let mut child = cmd.spawn().unwrap();
        let pid = child.id().unwrap();
        let now_ms = chrono::Utc::now().timestamp_millis();

        // Stale timestamp (e.g. before reboot) must NOT kill unrelated PGID.
        let stale = serde_json::json!([{
            "session_id": "s1",
            "task_id": "t1",
            "pid": pid,
            "started_at_ms": 1_000_000_i64,
        }]);
        std::fs::write(&reg_path, serde_json::to_vec(&stale).unwrap()).unwrap();
        assert_eq!(tm.cleanup_orphaned_tasks_on_startup(), 0);
        assert!(
            child.try_wait().unwrap().is_none(),
            "stale entry must not kill process"
        );

        // Matching timestamp must kill the orphaned PGID.
        let matching = serde_json::json!([{
            "session_id": "s1",
            "task_id": "t1",
            "pid": pid,
            "started_at_ms": now_ms,
        }]);
        std::fs::write(&reg_path, serde_json::to_vec(&matching).unwrap()).unwrap();
        assert_eq!(tm.cleanup_orphaned_tasks_on_startup(), 1);
        let status = tokio::time::timeout(Duration::from_secs(2), child.wait())
            .await
            .expect("orphan must exit after SIGKILL")
            .unwrap();
        assert!(!status.success());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn drain_completions_with_running_is_disjoint_and_deterministic() {
        let tm =
            SessionTaskManager::with_timeouts(Duration::from_millis(20), Duration::from_secs(10));

        // t1: fast exit (completed)
        let mut cmd1 = tokio::process::Command::new("/bin/sh");
        cmd1.arg("-c").arg("echo T1_DONE");
        cmd1.stdout(Stdio::piped()).stderr(Stdio::piped());
        cmd1.process_group(0);
        let mut c1 = cmd1.spawn().unwrap();
        let o1 = Arc::new(Mutex::new(ByteRing::new(STDOUT_RING_BYTES)));
        let e1 = Arc::new(Mutex::new(ByteRing::new(STDERR_RING_BYTES)));
        let oh1 = spawn_test_reader(c1.stdout.take(), Arc::clone(&o1));
        let eh1 = spawn_test_reader(c1.stderr.take(), Arc::clone(&e1));
        let _ = tm.adopt_running_process(
            "s-disjoint",
            "echo T1_DONE".to_string(),
            c1,
            o1,
            e1,
            Some(oh1),
            Some(eh1),
            Instant::now(),
            1000,
            Duration::from_secs(10),
        );

        // t2: long running (still running)
        let mut cmd2 = tokio::process::Command::new("/bin/sh");
        cmd2.arg("-c").arg("sleep 30");
        cmd2.stdout(Stdio::piped()).stderr(Stdio::piped());
        cmd2.process_group(0);
        let mut c2 = cmd2.spawn().unwrap();
        let o2 = Arc::new(Mutex::new(ByteRing::new(STDOUT_RING_BYTES)));
        let e2 = Arc::new(Mutex::new(ByteRing::new(STDERR_RING_BYTES)));
        let oh2 = spawn_test_reader(c2.stdout.take(), Arc::clone(&o2));
        let eh2 = spawn_test_reader(c2.stderr.take(), Arc::clone(&e2));
        let _ = tm.adopt_running_process(
            "s-disjoint",
            "sleep 30".to_string(),
            c2,
            o2,
            e2,
            Some(oh2),
            Some(eh2),
            Instant::now(),
            2000,
            Duration::from_secs(10),
        );

        // t3: manually stopped before drain
        let mut cmd3 = tokio::process::Command::new("/bin/sh");
        cmd3.arg("-c").arg("sleep 30");
        cmd3.stdout(Stdio::piped()).stderr(Stdio::piped());
        cmd3.process_group(0);
        let mut c3 = cmd3.spawn().unwrap();
        let o3 = Arc::new(Mutex::new(ByteRing::new(STDOUT_RING_BYTES)));
        let e3 = Arc::new(Mutex::new(ByteRing::new(STDERR_RING_BYTES)));
        let oh3 = spawn_test_reader(c3.stdout.take(), Arc::clone(&o3));
        let eh3 = spawn_test_reader(c3.stderr.take(), Arc::clone(&e3));
        let _ = tm.adopt_running_process(
            "s-disjoint",
            "sleep 30b".to_string(),
            c3,
            o3,
            e3,
            Some(oh3),
            Some(eh3),
            Instant::now(),
            3000,
            Duration::from_secs(10),
        );

        let deadline = Instant::now() + Duration::from_secs(3);
        while Instant::now() < deadline && !tm.has_unconsumed_completions("s-disjoint") {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        let _ = tm.stop_from_user("s-disjoint", "t3").await;

        let (drained, running_ids) = tm.drain_unconsumed_completions_with_running("s-disjoint");
        let drained_ids: Vec<&str> = drained.iter().map(|d| d.id.as_str()).collect();
        assert_eq!(drained_ids, vec!["t1"]);
        assert_eq!(running_ids, vec!["t2".to_string()]);
        assert!(
            !running_ids
                .iter()
                .any(|id| drained_ids.contains(&id.as_str()))
        );

        tm.stop_all().await;
    }

    #[test]
    fn snapshot_retains_extended_stdout_and_combines_stderr_tail() {
        let stdout = Arc::new(Mutex::new(ByteRing::new(STDOUT_RING_BYTES)));
        let stderr = Arc::new(Mutex::new(ByteRing::new(STDERR_RING_BYTES)));
        let long_out = "x".repeat(600);
        stdout.lock().unwrap().push(long_out.as_bytes());
        stderr.lock().unwrap().push(b"stderr diagnostic line\n");

        let entry = TaskEntry {
            id: "t-tail".to_string(),
            session_id: "s-tail".to_string(),
            command: "python3 scan.py".to_string(),
            working_dir: None,
            started_at: Instant::now(),
            started_at_ms: 1_000,
            max_ttl: Duration::from_secs(60),
            stdout,
            stderr,
            state: Mutex::new(TaskState {
                status: BackgroundTaskStatus::Running,
                finished_at: None,
                finished_at_ms: None,
                elapsed_ms: 0,
                manually_stopped: false,
                notify_stop_on_next_user_turn: false,
                consumed_by_llm: false,
                unnotified_completion: false,
                pending_requeue: None,
                consecutive_empty_waits: 0,
            }),
            pid: AtomicU32::new(0),
            done_notify: Arc::new(Notify::new()),
            output_notify: Arc::new(Notify::new()),
            stop_tx: tokio::sync::watch::channel(false).0,
        };

        let snap = entry.snapshot();
        assert!(
            snap.output_tail.contains(&long_out),
            "stdout tail must retain >240 chars, len={}",
            snap.output_tail.len()
        );
        assert!(
            snap.output_tail.contains("stderr diagnostic line"),
            "combined snapshot output_tail must retain stderr alongside stdout: {}",
            snap.output_tail
        );
    }

    #[tokio::test]
    async fn stop_from_user_preserves_unread_output_for_next_user_turn() {
        let mgr = SessionTaskManager::new();
        let out = Arc::new(Mutex::new(ByteRing::new(STDOUT_RING_BYTES)));
        let err = Arc::new(Mutex::new(ByteRing::new(STDERR_RING_BYTES)));
        out.lock()
            .unwrap()
            .push(b"scanned 192.168.1.10\nscanned 192.168.1.20\n");

        let entry = Arc::new(TaskEntry {
            id: "t-user-stop".to_string(),
            session_id: "s-user-stop".to_string(),
            command: "python3 scan.py".to_string(),
            working_dir: None,
            started_at: Instant::now(),
            started_at_ms: 1_000,
            max_ttl: Duration::from_secs(60),
            stdout: out,
            stderr: err,
            state: Mutex::new(TaskState {
                status: BackgroundTaskStatus::Running,
                finished_at: None,
                finished_at_ms: None,
                elapsed_ms: 0,
                manually_stopped: false,
                notify_stop_on_next_user_turn: false,
                consumed_by_llm: false,
                unnotified_completion: false,
                pending_requeue: None,
                consecutive_empty_waits: 0,
            }),
            pid: AtomicU32::new(0),
            done_notify: Arc::new(Notify::new()),
            output_notify: Arc::new(Notify::new()),
            stop_tx: tokio::sync::watch::channel(false).0,
        });
        mgr.inner.lock().unwrap().tasks.insert(
            ("s-user-stop".to_string(), "t-user-stop".to_string()),
            Arc::clone(&entry),
        );

        let ui_res = mgr
            .stop_from_user("s-user-stop", "t-user-stop")
            .await
            .expect("stop_from_user");
        assert!(ui_res.stdout.is_empty());

        let notes = mgr.drain_completions_for_user_turn("s-user-stop");
        assert_eq!(notes.len(), 1);
        assert!(
            notes[0].stdout.contains("192.168.1.10"),
            "next user turn must receive unread stdout from user-stopped task: {:?}",
            notes[0]
        );
    }
}

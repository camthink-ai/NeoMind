//! Session storage using redb.
//!
//! Provides persistent storage for chat sessions and message history.
//!
//! NOTE: Uses JSON serialization instead of Bincode for better schema compatibility.
//! JSON is more forgiving when fields are added/removed from structs over time.

use parking_lot::Mutex;
use std::path::Path;
use std::sync::Arc;

use redb::{Database, ReadableTable, TableDefinition};
use serde::{Deserialize, Serialize};
use serde_json;

use crate::Error;

// Session table: key = session_id, value = timestamp
const SESSIONS_TABLE: TableDefinition<&str, i64> = TableDefinition::new("sessions");

// Session metadata table: key = session_id, value = JSON metadata (title, etc.)
const SESSIONS_META_TABLE: TableDefinition<&str, Vec<u8>> = TableDefinition::new("sessions_meta");

// History table: key = (session_id, message_index), value = Message (serialized)
const HISTORY_TABLE: TableDefinition<(&str, u64), Vec<u8>> = TableDefinition::new("history");

// Pending stream states: key = session_id, value = PendingStreamState (serialized)
// P0.3: Track in-progress streaming responses for recovery after disconnection
const PENDING_STREAM_TABLE: TableDefinition<&str, Vec<u8>> =
    TableDefinition::new("pending_streams");

// Minimal Operation + write ledger per session (JSON). Auth grants / stream
// leases are never stored here — agent sanitizes Running→Unknown on restore.
const OP_LEDGER_TABLE: TableDefinition<&str, Vec<u8>> = TableDefinition::new("op_ledgers");

// Per-operation status index keyed by operation_id (JSON) for O(1) lookup via
// `GET /api/v1/operations/:id` and `neomind operation get <op_id>`.
const OPERATIONS_INDEX_TABLE: TableDefinition<&str, Vec<u8>> =
    TableDefinition::new("operations_index");

/// Persisted operation status entry queryable by `operation_id`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PersistedOperationRecord {
    pub operation_id: String,
    #[serde(default)]
    pub session_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub domain: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub action: Option<String>,
    #[serde(default)]
    pub tool_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<String>,
    /// One of: `in_progress`, `succeeded`, `failed`, `unknown`, `rejected`, `cancelled`.
    pub status: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result_summary: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_summary: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub evidence: Vec<String>,
    #[serde(default)]
    pub origin_turn_id: u64,
    #[serde(default)]
    pub created_at_ms: u64,
    #[serde(default)]
    pub updated_at_ms: u64,
}

impl PersistedOperationRecord {
    /// True when the operation has reached a confirmed terminal outcome
    /// (`succeeded`, `failed`, `rejected`, or `cancelled`).
    pub fn is_terminal(&self) -> bool {
        matches!(
            self.status.as_str(),
            "succeeded" | "failed" | "rejected" | "cancelled"
        )
    }
}

/// Default value for memory_enabled: true.
const fn default_memory_enabled() -> bool {
    true
}

/// Session metadata (title, etc.).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionMetadata {
    /// User-defined title for the session
    #[serde(default)]
    pub title: Option<String>,
    /// Whether on-demand memory access is enabled for this session (defaults to true)
    #[serde(default = "default_memory_enabled")]
    pub memory_enabled: bool,
    /// Conversation summary for context compression (injected when context exceeds threshold)
    #[serde(default)]
    pub conversation_summary: Option<String>,
    /// Index of the last message that has been summarized (messages up to this index can be removed)
    #[serde(default)]
    pub summary_up_to_index: Option<u64>,
    /// Preview text derived from the first user message (truncated)
    #[serde(default)]
    pub preview: Option<String>,
    /// Owning principal ("user:<name>" or "apikey"), stamped at the
    /// session's first WS attachment. A connection authenticated as a
    /// different principal may not attach — the pre-owner WS path let any
    /// valid token take over any sessionId and replay its full history.
    #[serde(default)]
    pub owner: Option<String>,
    /// Optional session-scoped system prompt suffix (e.g., floating chat page focus).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub system_prompt_suffix: Option<String>,
    /// Optional session-scoped tool allowlist (empty = all tools).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub allowed_tools: Vec<String>,
}

impl Default for SessionMetadata {
    fn default() -> Self {
        Self {
            title: None,
            memory_enabled: true,
            conversation_summary: None,
            summary_up_to_index: None,
            preview: None,

            owner: None,
            system_prompt_suffix: None,
            allowed_tools: Vec::new(),
        }
    }
}

/// A message in a session.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionMessage {
    /// Message role (user, assistant, system, tool).
    pub role: String,
    /// Message content.
    pub content: String,
    /// Tool calls made by the assistant.
    pub tool_calls: Option<Vec<serde_json::Value>>,
    /// Tool call ID for tool responses.
    pub tool_call_id: Option<String>,
    /// Tool call name for tracking which tool was called.
    pub tool_call_name: Option<String>,
    /// Thinking/reasoning content.
    pub thinking: Option<String>,
    /// Images attached to the message (base64 data URLs).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub images: Option<Vec<SessionMessageImage>>,
    /// Round contents for multi-step tool calls (round number → intermediate text).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub round_contents: Option<serde_json::Value>,
    /// Per-round thinking content for grouped rendering (round number → thinking text).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub round_thinking: Option<serde_json::Value>,
    /// Runtime guard notes for the user (incomplete action, guard budget
    /// spent, …) — rendered as callouts by the frontend, never part of
    /// `content`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub system_notes: Option<Vec<String>>,
    /// Persisted End.goalStatus snapshot (opaque JSON). History returns
    /// this as-is — never recomputed from live TaskState. Wire key
    /// `goalStatus` (camelCase, matches the live End event).
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        rename = "goalStatus"
    )]
    pub goal_status: Option<serde_json::Value>,
    /// Persisted End.endReason (`normal` / `interrupted` / …).
    #[serde(default, skip_serializing_if = "Option::is_none", rename = "endReason")]
    pub end_reason: Option<String>,
    /// Ordered content nodes (v1 inline-@ protocol). Opaque JSON matching
    /// the API `ChatContentNode` shape; camelCase on the wire for the
    /// history client (`contentNodes`).
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        rename = "contentNodes"
    )]
    pub content_nodes: Option<Vec<serde_json::Value>>,
    /// Protocol version for `content_nodes` (currently `1`).
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        rename = "contentVersion"
    )]
    pub content_version: Option<u32>,
    /// Server-extracted structured reply attachments (v1: image media, entity
    /// chips, result cards). Opaque JSON; never injected into LLM context.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attachments: Option<Vec<serde_json::Value>>,
    /// Message timestamp.
    pub timestamp: i64,
}

/// An image attached to a message.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionMessageImage {
    /// Base64 data URL (e.g., "data:image/png;base64,...") or durable
    /// `/api/images/<file>` reference after persistence.
    pub data: String,
    /// MIME type (e.g., "image/png").
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mime_type: Option<String>,
    /// Optional companion / VLM caption for this image (session album).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub caption: Option<String>,
}

impl SessionMessage {
    /// Create a new user message.
    pub fn user(content: impl Into<String>) -> Self {
        Self {
            role: "user".to_string(),
            content: content.into(),
            tool_calls: None,
            tool_call_id: None,
            tool_call_name: None,
            thinking: None,
            images: None,
            round_contents: None,
            round_thinking: None,
            system_notes: None,
            goal_status: None,
            end_reason: None,
            content_nodes: None,
            content_version: None,
            attachments: None,
            timestamp: chrono::Utc::now().timestamp(),
        }
    }

    /// Create a new user message with images.
    pub fn user_with_images(content: impl Into<String>, images: Vec<SessionMessageImage>) -> Self {
        Self {
            role: "user".to_string(),
            content: content.into(),
            tool_calls: None,
            tool_call_id: None,
            tool_call_name: None,
            thinking: None,
            images: Some(images),
            round_contents: None,
            round_thinking: None,
            system_notes: None,
            goal_status: None,
            end_reason: None,
            content_nodes: None,
            content_version: None,
            attachments: None,
            timestamp: chrono::Utc::now().timestamp(),
        }
    }

    /// Create a new assistant message.
    pub fn assistant(content: impl Into<String>) -> Self {
        Self {
            role: "assistant".to_string(),
            content: content.into(),
            tool_calls: None,
            tool_call_id: None,
            tool_call_name: None,
            thinking: None,
            images: None,
            round_contents: None,
            round_thinking: None,
            system_notes: None,
            goal_status: None,
            end_reason: None,
            content_nodes: None,
            content_version: None,
            attachments: None,
            timestamp: chrono::Utc::now().timestamp(),
        }
    }

    /// Create a new system message.
    pub fn system(content: impl Into<String>) -> Self {
        Self {
            role: "system".to_string(),
            content: content.into(),
            tool_calls: None,
            tool_call_id: None,
            tool_call_name: None,
            thinking: None,
            images: None,
            round_contents: None,
            round_thinking: None,
            system_notes: None,
            goal_status: None,
            end_reason: None,
            content_nodes: None,
            content_version: None,
            attachments: None,
            timestamp: chrono::Utc::now().timestamp(),
        }
    }

    /// Create a new tool message.
    pub fn tool(tool_call_id: impl Into<String>, content: impl Into<String>) -> Self {
        Self {
            role: "tool".to_string(),
            content: content.into(),
            tool_calls: None,
            tool_call_id: Some(tool_call_id.into()),
            tool_call_name: None,
            thinking: None,
            images: None,
            round_contents: None,
            round_thinking: None,
            system_notes: None,
            goal_status: None,
            end_reason: None,
            content_nodes: None,
            content_version: None,
            attachments: None,
            timestamp: chrono::Utc::now().timestamp(),
        }
    }

    /// Add tool calls to an assistant message.
    pub fn with_tool_calls(mut self, tool_calls: Vec<serde_json::Value>) -> Self {
        self.tool_calls = Some(tool_calls);
        self
    }

    /// Add thinking content.
    pub fn with_thinking(mut self, thinking: impl Into<String>) -> Self {
        self.thinking = Some(thinking.into());
        self
    }

    /// Set timestamp.
    pub fn with_timestamp(mut self, timestamp: i64) -> Self {
        self.timestamp = timestamp;
        self
    }
}

/// P0.3: Pending stream state for tracking in-progress streaming responses.
///
/// This is used to recover from disconnections or page refreshes during
/// long-running LLM responses.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PendingStreamState {
    /// Session ID
    pub session_id: String,
    /// User message that triggered the stream
    pub user_message: String,
    /// Accumulated content so far
    pub content: String,
    /// Accumulated thinking content so far
    pub thinking: String,
    /// Current processing stage
    pub stage: StreamStage,
    /// When the stream started
    pub started_at: i64,
    /// Last update timestamp
    pub updated_at: i64,
    /// Tool calls detected so far (if any)
    pub tool_calls: Option<Vec<serde_json::Value>>,
    /// Per-round narration content (the client moves each round's text out
    /// of `content` on IntermediateEnd; the pending snapshot mirrors that
    /// so a restored bubble shows rounds correctly and the final content is
    /// only the LAST round's). Stringified round numbers as keys.
    #[serde(default)]
    pub round_contents: Option<serde_json::Map<String, serde_json::Value>>,
    /// The round the turn is CURRENTLY in (1-based). Restoring a page mid-
    /// turn without this left the client's round counter at 1 — the next
    /// intermediate_end wrote round 3's narration into the round-1 slot,
    /// overwriting the recovered round 1.
    #[serde(default = "default_round")]
    pub current_round: u32,
    /// Byte length in `thinking` already committed by completed rounds (`IntermediateEnd`).
    /// `discard_transient_content` truncates back to this boundary instead of wiping
    /// prior completed rounds' thinking.
    #[serde(default, skip_serializing_if = "is_zero_usize")]
    pub thinking_committed_len: usize,
    /// Per-turn correlation ID so a late cleanup task from an earlier stream
    /// never deletes a newer turn's active pending state on the same session.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn_id: Option<String>,
    /// Whether this pending stream was triggered by a headless background-task
    /// auto-continuation rather than a user-initiated (possibly image-only) message.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub is_auto_continue: bool,
}

fn is_zero_usize(v: &usize) -> bool {
    *v == 0
}

fn default_round() -> u32 {
    1
}

/// Current stage of stream processing.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub enum StreamStage {
    /// Initial stage - waiting for response
    #[serde(rename = "waiting")]
    #[default]
    Waiting,
    /// Model is thinking/reasoning
    #[serde(rename = "thinking")]
    Thinking,
    /// Generating actual response content
    #[serde(rename = "generating")]
    Generating,
    /// Executing tools
    #[serde(rename = "tool_execution")]
    ToolExecution,
    /// Stream complete
    #[serde(rename = "complete")]
    Complete,
}

/// Pending tool results are the one UNBOUNDED field: a shell cat of a
/// large file lands verbatim in the snapshot, rewritten to redb on every
/// ToolCallEnd and shipped whole on every 3s poll. Cap at 8 KiB with a
/// marker — the restored display shows the head, the completed turn
/// persists the full result regardless.
fn truncate_pending_tool_result(result: &serde_json::Value) -> serde_json::Value {
    const MAX_TOOL_RESULT_BYTES: usize = 8 * 1024;
    let s = match result.as_str() {
        Some(s) => s,
        None => return result.clone(),
    };
    if s.len() <= MAX_TOOL_RESULT_BYTES {
        return result.clone();
    }
    let mut cut = MAX_TOOL_RESULT_BYTES;
    while cut > 0 && !s.is_char_boundary(cut) {
        cut -= 1;
    }
    serde_json::Value::String(format!(
        "{}\n…[pending snapshot truncated at 8 KiB — full result persists in the completed turn]",
        &s[..cut]
    ))
}

impl PendingStreamState {
    /// Create a new pending stream state.
    pub fn new(session_id: String, user_message: String) -> Self {
        let now = chrono::Utc::now().timestamp();
        Self {
            session_id,
            user_message,
            content: String::new(),
            thinking: String::new(),
            stage: StreamStage::Waiting,
            started_at: now,
            updated_at: now,
            tool_calls: None,
            round_contents: None,
            current_round: 1,
            thinking_committed_len: 0,
            turn_id: None,
            is_auto_continue: false,
        }
    }

    /// Mark whether this pending stream represents a background-task auto-continuation.
    pub fn with_auto_continue(mut self, is_auto_continue: bool) -> Self {
        self.is_auto_continue = is_auto_continue;
        self
    }

    /// Update the content and timestamp.
    ///
    /// APPENDS the delta — the stream delivers Content events as chunks
    /// (the WS client concatenates them the same way). The old replace
    /// semantics stored only the LAST chunk, so resuming after a page
    /// refresh restored an answer missing everything but its final few
    /// characters (live-test regression 2026-10-08).
    pub fn update_content(&mut self, delta: impl Into<String>) {
        self.content.push_str(&delta.into());
        Self::truncate_pending_field(&mut self.content);
        self.updated_at = chrono::Utc::now().timestamp();
    }

    /// Update the thinking content and timestamp (same append semantics —
    /// see [`update_content`]).
    pub fn update_thinking(&mut self, delta: impl Into<String>) {
        self.thinking.push_str(&delta.into());
        let removed = Self::truncate_pending_field(&mut self.thinking);
        if removed > 0 {
            self.thinking_committed_len = if removed >= self.thinking_committed_len {
                0
            } else {
                (self.thinking_committed_len - removed + "…".len()).min(self.thinking.len())
            };
        }
        self.stage = StreamStage::Thinking;
        self.updated_at = chrono::Utc::now().timestamp();
    }

    /// Register a tool-call START (result filled later by
    /// [`complete_tool_call`]). Bounded: display-only artifact.
    pub fn push_tool_call(&mut self, call: serde_json::Value) {
        const MAX_PENDING_TOOL_CALLS: usize = 200;
        self.thinking_committed_len = self.thinking.len();
        let v = self.tool_calls.get_or_insert_with(Vec::new);
        if v.len() >= MAX_PENDING_TOOL_CALLS {
            v.remove(0);
        }
        v.push(call);
        self.touch();
    }

    /// Fill the result of the matching call in `tool_calls`.
    /// Prefers an exact `id` match when `call_id` is supplied, falling back to
    /// the FIRST still-resultless call matching `(name, round)` — the SAME
    /// forward direction the client's ToolCallStart/End pairing uses.
    pub fn complete_tool_call(
        &mut self,
        name: &str,
        round: Option<u32>,
        result: &serde_json::Value,
        success: bool,
    ) {
        self.complete_tool_call_with_meta(name, round, None, None, result, success);
    }

    pub fn complete_tool_call_with_meta(
        &mut self,
        name: &str,
        round: Option<u32>,
        call_id: Option<&str>,
        duration_ms: Option<u64>,
        result: &serde_json::Value,
        success: bool,
    ) {
        if let Some(v) = self.tool_calls.as_mut() {
            let mut matched_idx = None;
            if let Some(cid) = call_id.filter(|s| !s.is_empty()) {
                matched_idx = v.iter().position(|c| {
                    c.get("id").and_then(|x| x.as_str()) == Some(cid)
                        && c.get("result").map(|r| r.is_null()).unwrap_or(true)
                });
            }
            if matched_idx.is_none() {
                matched_idx = v.iter().position(|c| {
                    let name_ok = c.get("name").and_then(|n| n.as_str()) == Some(name);
                    let resultless = c.get("result").map(|r| r.is_null()).unwrap_or(true);
                    let round_ok = match round {
                        Some(r) => c.get("round").and_then(|x| x.as_u64()) == Some(r as u64),
                        None => true,
                    };
                    name_ok && resultless && round_ok
                });
            }
            if let Some(idx) = matched_idx {
                let c = &mut v[idx];
                c["result"] = truncate_pending_tool_result(result);
                c["success"] = serde_json::Value::Bool(success);
                if let Some(ms) = duration_ms {
                    c["durationMs"] = serde_json::json!(ms);
                }
            }
        }
        self.touch();
    }

    /// Move the current round's accumulated content into `round_contents`
    /// and reset `content` — the client does the same on IntermediateEnd:
    /// the restored bubble's final content must be the LAST round's text,
    /// with earlier rounds' narration in the round sections.
    pub fn rotate_round(&mut self, round: u32) {
        // Track even on empty content: an intermediate round with no text
        // still advances the round the client must resume into.
        self.current_round = self.current_round.max(round + 1);
        self.thinking_committed_len = self.thinking.len();
        self.touch();
        if self.content.is_empty() {
            return;
        }
        let map = self.round_contents.get_or_insert_with(serde_json::Map::new);
        let key = round.to_string();
        let prev = map.get(&key).and_then(|v| v.as_str()).unwrap_or("");
        let merged = format!("{prev}{}", self.content);
        map.insert(key, serde_json::Value::String(merged));
        self.content.clear();
    }

    /// Discard buffered transient prose before a forced guard/truncation retry
    /// round without storing it into `round_contents`, advancing `current_round`,
    /// or wiping prior completed rounds' committed thinking.
    pub fn discard_transient_content(&mut self) {
        self.content.clear();
        let mut keep = self.thinking_committed_len.min(self.thinking.len());
        while keep > 0 && !self.thinking.is_char_boundary(keep) {
            keep -= 1;
        }
        self.thinking.truncate(keep);
        self.touch();
    }

    /// Pending state is a display/recovery artifact — the completed turn is
    /// persisted in full by `persist_history`. Beyond the cap the OLDEST
    /// text is dropped (char-boundary-safe) so a pathological stream cannot
    /// grow redb writes unboundedly. Returns the number of leading bytes removed.
    fn truncate_pending_field(field: &mut String) -> usize {
        const MAX_PENDING_FIELD_BYTES: usize = 1024 * 1024;
        if field.len() <= MAX_PENDING_FIELD_BYTES {
            return 0;
        }
        let cut = field.len() - MAX_PENDING_FIELD_BYTES;
        let mut boundary = cut;
        while boundary < field.len() && !field.is_char_boundary(boundary) {
            boundary += 1;
        }
        field.replace_range(0..boundary, "…");
        boundary
    }

    /// Refresh `updated_at` so active streams emitting tool/progress/heartbeat
    /// events do not trigger the 10-minute `is_stale()` cutoff during long turns.
    pub fn touch(&mut self) {
        self.updated_at = chrono::Utc::now().timestamp();
    }

    /// Update the processing stage.
    pub fn set_stage(&mut self, stage: StreamStage) {
        self.stage = stage;
        self.updated_at = chrono::Utc::now().timestamp();
    }

    /// Check if the state is stale (older than 10 minutes).
    pub fn is_stale(&self) -> bool {
        let now = chrono::Utc::now().timestamp();
        now - self.updated_at > 600 // 10 minutes
    }

    /// Get elapsed time in seconds.
    pub fn elapsed_secs(&self) -> i64 {
        chrono::Utc::now().timestamp() - self.started_at
    }
}

/// Session storage using redb.
pub struct SessionStore {
    db: Arc<Database>,
    path: String,
}

/// Global session store singleton (thread-safe).
static SESSION_STORE_SINGLETON: Mutex<Option<Arc<SessionStore>>> = Mutex::new(None);

impl SessionStore {
    /// Open or create a session store at the given path.
    /// Uses a singleton pattern to prevent multiple opens of the same database.
    pub fn open<P: AsRef<Path>>(path: P) -> Result<Arc<Self>, Error> {
        let path_str = path.as_ref().to_string_lossy().to_string();

        // Check if we already have a store for this path
        {
            let singleton = SESSION_STORE_SINGLETON.lock();
            if let Some(store) = singleton.as_ref()
                && store.path == path_str
            {
                return Ok(store.clone());
            }
        }

        // Create new store and save to singleton
        let path_ref = path.as_ref();
        let db = if path_ref.exists() {
            Database::open(path_ref)?
        } else {
            Database::create(path_ref)?
        };
        // Rollback guard: refuse databases stamped by a newer build (see schema.rs).
        crate::schema::check_or_stamp(&db)
            .map_err(|e| Error::Storage(format!("schema version: {e}")))?;

        let store = Arc::new(SessionStore {
            db: Arc::new(db),
            path: path_str,
        });

        {
            let mut singleton = SESSION_STORE_SINGLETON.lock();
            *singleton = Some(store.clone());
        }
        tracing::debug!("[SessionStore] Opened session store at: {}", store.path);
        Ok(store)
    }

    /// Open a session store WITHOUT registering the global singleton.
    ///
    /// Each call creates a fresh, independent instance. Use in tests / isolated
    /// runs where sharing the singleton would cause cross-test interference
    /// (e.g. parallel sessions-handler tests racing on one shared store).
    /// `":memory:"` maps to redb's in-memory backend so every call is truly
    /// independent; other paths open/create that file directly. Production
    /// code should keep using [`open`](Self::open).
    pub fn open_isolated<P: AsRef<Path>>(path: P) -> Result<Arc<Self>, Error> {
        let path_str = path.as_ref().to_string_lossy().to_string();
        // ":memory:" gets a genuine in-memory database, so each call is
        // independent (the singleton would otherwise make parallel tests share
        // one store). It used to fall back to a unique temp file because "redb
        // 2.1 has no in-memory backend" — true when that note was written, and
        // not any more; the file was never removed, so a test run left
        // thousands behind.
        let db = if path_str == ":memory:" {
            Database::builder()
                .create_with_backend(redb::backends::InMemoryBackend::new())
                .map_err(|e| Error::Storage(e.to_string()))?
        } else {
            let db_path = path.as_ref();
            if db_path.exists() {
                Database::open(db_path)?
            } else {
                Database::create(db_path)?
            }
        };
        Ok(Arc::new(SessionStore {
            db: Arc::new(db),
            path: path_str,
        }))
    }

    /// Save a session ID.
    pub fn save_session_id(&self, session_id: &str) -> Result<(), Error> {
        let write_txn = self.db.begin_write()?;
        {
            let mut table = write_txn.open_table(SESSIONS_TABLE)?;
            let timestamp = chrono::Utc::now().timestamp();
            table.insert(session_id, timestamp)?;
        }
        write_txn.commit()?;
        Ok(())
    }

    /// Save message history for a session.
    /// NOTE: If messages is empty and history exists, this will NOT clear the history.
    /// This prevents accidental data loss when called with stale/incomplete data.
    pub fn save_history(&self, session_id: &str, messages: &[SessionMessage]) -> Result<(), Error> {
        // If messages is empty, don't overwrite existing history
        // This prevents accidental data loss
        if messages.is_empty() {
            // Check if there's existing history
            let read_txn = self.db.begin_read()?;
            let table = read_txn.open_table(HISTORY_TABLE);
            if let Ok(t) = table {
                let start_key = (session_id, 0u64);
                let end_key = (session_id, u64::MAX);
                let range = t.range(start_key..=end_key);
                if let Ok(mut r) = range
                    && r.next().is_some()
                {
                    // Existing history found, don't clear it
                    tracing::debug!(
                        "[save_history] Refusing to clear existing history for session {}",
                        session_id
                    );
                    return Ok(());
                }
            }
        }

        let write_txn = self.db.begin_write()?;
        {
            let mut table = write_txn.open_table(HISTORY_TABLE)?;

            // If messages is empty, don't delete existing data
            // This prevents accidental data loss
            if messages.is_empty() {
                tracing::warn!(
                    "[save_history] Warning: Attempting to save empty message list for session {}, skipping to avoid data loss",
                    session_id
                );
                return Ok(());
            }

            // Delete old records for this session
            let start_key = (session_id, 0u64);
            let end_key = (session_id, u64::MAX);

            // Collect keys as owned tuples
            let mut keys_to_delete: Vec<(String, u64)> = Vec::new();
            let mut range = table.range(start_key..=end_key)?;
            for result in range.by_ref() {
                let (key_ref, _val_ref) = result?;
                let sid: &str = key_ref.value().0;
                let idx: u64 = key_ref.value().1;
                keys_to_delete.push((sid.to_string(), idx));
            }
            drop(range);

            for key in &keys_to_delete {
                table.remove((key.0.as_str(), key.1))?;
            }

            // Insert new messages
            for (index, message) in messages.iter().enumerate() {
                let key = (session_id, index as u64);
                let value = serde_json::to_vec(message)?;
                table.insert(key, value)?;
            }

            tracing::debug!(
                "[save_history] Saved {} messages for session {}",
                messages.len(),
                session_id
            );

            // Touch the session's recency stamp in the SAME transaction:
            // list_sessions (and the summary worker's "recent sessions")
            // sorts by this stamp, and it used to be creation-only — a
            // long-lived active session never came up for summarization
            // while newest-created ones were re-picked every cycle.
            let mut sessions_table = write_txn.open_table(SESSIONS_TABLE)?;
            sessions_table.insert(session_id, chrono::Utc::now().timestamp())?;
        }
        write_txn.commit()?;
        Ok(())
    }

    /// Clear message history for a session.
    /// This is the ONLY method that should be used to intentionally clear history.
    pub fn clear_history(&self, session_id: &str) -> Result<(), Error> {
        let write_txn = self.db.begin_write()?;
        {
            let mut table = write_txn.open_table(HISTORY_TABLE)?;

            let start_key = (session_id, 0u64);
            let end_key = (session_id, u64::MAX);

            // Collect keys to delete
            let mut keys_to_delete: Vec<(String, u64)> = Vec::new();
            let mut range = table.range(start_key..=end_key)?;
            for result in range.by_ref() {
                let (key_ref, _val_ref) = result?;
                let sid: &str = key_ref.value().0;
                let idx: u64 = key_ref.value().1;
                keys_to_delete.push((sid.to_string(), idx));
            }
            drop(range);

            for key in &keys_to_delete {
                table.remove((key.0.as_str(), key.1))?;
            }
        }
        write_txn.commit()?;
        Ok(())
    }

    /// Load message history for a session.
    /// Skips corrupted messages and logs warnings instead of failing completely.
    pub fn load_history(&self, session_id: &str) -> Result<Vec<SessionMessage>, Error> {
        let read_txn = self.db.begin_read()?;
        let table = read_txn.open_table(HISTORY_TABLE)?;

        let start_key = (session_id, 0u64);
        let end_key = (session_id, u64::MAX);

        let mut messages = Vec::new();
        let mut skipped_count = 0;
        for result in table.range(start_key..=end_key)? {
            let (_key, value) = result?;
            let value_vec = value.value(); // This is now &Vec<u8>

            // Handle deserialization errors gracefully
            match serde_json::from_slice::<SessionMessage>(value_vec.as_slice()) {
                Ok(message) => messages.push(message),
                Err(e) => {
                    skipped_count += 1;
                    // Only log the first few errors to avoid spam
                    if skipped_count <= 3 {
                        tracing::warn!(
                            session_id = %session_id,
                            error = %e,
                            "Failed to deserialize session message (schema mismatch or corruption), skipping"
                        );
                    }
                }
            }
        }

        if skipped_count > 0 {
            tracing::info!(
                session_id = %session_id,
                total = messages.len() + skipped_count,
                skipped = skipped_count,
                loaded = messages.len(),
                "Session history loaded with some skipped messages due to corruption"
            );
        }

        Ok(messages)
    }

    /// First `limit` persisted messages of a session, in order.
    ///
    /// For a caller that only needs the opening of a history — the session
    /// listing reads the first user message for its preview — this avoids
    /// reading and deserializing every message. Messages that fail to
    /// deserialize are skipped, as in [`Self::load_history`].
    pub fn load_history_prefix(
        &self,
        session_id: &str,
        limit: usize,
    ) -> Result<Vec<SessionMessage>, Error> {
        let read_txn = self.db.begin_read()?;
        let table = match read_txn.open_table(HISTORY_TABLE) {
            Ok(t) => t,
            Err(redb::TableError::TableDoesNotExist(_)) => return Ok(Vec::new()),
            Err(e) => return Err(Error::Storage(format!("Failed to open table: {}", e))),
        };

        let start_key = (session_id, 0u64);
        let end_key = (session_id, u64::MAX);

        let mut messages = Vec::new();
        for result in table.range(start_key..=end_key)?.take(limit) {
            let (_key, value) = result?;
            if let Ok(message) = serde_json::from_slice(value.value().as_slice()) {
                messages.push(message);
            }
        }

        Ok(messages)
    }

    /// Append a single message to session history (incremental save).
    /// This is more efficient than save_history for adding new messages.
    pub fn append_message(&self, session_id: &str, message: &SessionMessage) -> Result<u64, Error> {
        let write_txn = self.db.begin_write()?;
        let index = {
            let mut table = write_txn.open_table(HISTORY_TABLE)?;

            // Find the next available index
            let start_key = (session_id, 0u64);
            let end_key = (session_id, u64::MAX);

            let mut max_index: u64 = 0;
            for result in table.range(start_key..=end_key)? {
                let (key, _) = result?;
                let idx = key.value().1;
                if idx >= max_index {
                    max_index = idx + 1;
                }
            }

            // Insert the new message
            let key = (session_id, max_index);
            let value = serde_json::to_vec(message)?;
            table.insert(key, value)?;

            // Refresh the recency stamp (see save_history) in the same
            // transaction so incremental appends keep the session "recent".
            let mut sessions_table = write_txn.open_table(SESSIONS_TABLE)?;
            sessions_table.insert(session_id, chrono::Utc::now().timestamp())?;

            max_index
        };
        write_txn.commit()?;
        Ok(index)
    }

    /// Append multiple messages to session history (batch incremental save).
    /// More efficient than save_history when adding new messages.
    pub fn append_messages(
        &self,
        session_id: &str,
        messages: &[SessionMessage],
    ) -> Result<usize, Error> {
        if messages.is_empty() {
            return Ok(0);
        }

        let write_txn = self.db.begin_write()?;
        let count = {
            let mut table = write_txn.open_table(HISTORY_TABLE)?;

            // Find the next available index
            let start_key = (session_id, 0u64);
            let end_key = (session_id, u64::MAX);

            let mut next_index: u64 = 0;
            for result in table.range(start_key..=end_key)? {
                let (key, _) = result?;
                let idx = key.value().1;
                if idx >= next_index {
                    next_index = idx + 1;
                }
            }

            // Insert all messages
            for message in messages {
                let key = (session_id, next_index);
                let value = serde_json::to_vec(message)?;
                table.insert(key, value)?;
                next_index += 1;
            }

            // Refresh the recency stamp (see save_history) in the same
            // transaction so incremental appends keep the session "recent".
            let mut sessions_table = write_txn.open_table(SESSIONS_TABLE)?;
            sessions_table.insert(session_id, chrono::Utc::now().timestamp())?;

            messages.len()
        };
        write_txn.commit()?;
        Ok(count)
    }

    /// Get the message count for a session without loading all messages.
    pub fn message_count(&self, session_id: &str) -> Result<usize, Error> {
        let read_txn = self.db.begin_read()?;
        let table = read_txn.open_table(HISTORY_TABLE)?;

        let start_key = (session_id, 0u64);
        let end_key = (session_id, u64::MAX);

        let count = table.range(start_key..=end_key)?.count();
        Ok(count)
    }

    /// Delete a session.
    pub fn delete_session(&self, session_id: &str) -> Result<(), Error> {
        tracing::debug!("[SessionStore] Deleting session: {}", session_id);
        let write_txn = self.db.begin_write()?;

        // Delete from sessions table
        {
            let mut sessions_table = write_txn.open_table(SESSIONS_TABLE)?;
            sessions_table.remove(session_id)?;
        }

        // Delete from metadata table
        {
            let mut meta_table = write_txn.open_table(SESSIONS_META_TABLE)?;
            let _ = meta_table.remove(session_id); // Ignore error if not exists
        }

        // Delete op ledger (table may not exist on older DBs). Errors
        // propagate — mirroring delete_op_ledger's fail-closed contract — so
        // a partially-deleted session can never silently leave ledger rows
        // under a dead session id.
        match write_txn.open_table(OP_LEDGER_TABLE) {
            Ok(mut ledger_table) => {
                ledger_table.remove(session_id)?;
            }
            Err(redb::TableError::TableDoesNotExist(_)) => {
                // Nothing to delete on older DBs.
            }
            Err(e) => {
                return Err(Error::Storage(format!(
                    "Failed to open op_ledgers table for delete: {e}"
                )));
            }
        }

        // Delete from history table - we need to collect the actual key tuples
        {
            let mut history_table = write_txn.open_table(HISTORY_TABLE)?;
            let start_key = (session_id, 0u64);
            let end_key = (session_id, u64::MAX);

            let mut keys_to_delete: Vec<(String, u64)> = Vec::new();
            let mut range = history_table.range(start_key..=end_key)?;
            for result in range.by_ref() {
                let (key_ref, _val_ref) = result?;
                let sid: &str = key_ref.value().0;
                let idx: u64 = key_ref.value().1;
                keys_to_delete.push((sid.to_string(), idx));
            }
            drop(range);
            tracing::debug!(
                "[SessionStore] found {} history keys to delete",
                keys_to_delete.len()
            );

            for key in &keys_to_delete {
                history_table.remove((key.0.as_str(), key.1))?;
            }
            tracing::debug!("[SessionStore] removed history entries");
        }

        tracing::debug!("[SessionStore] committing transaction");
        write_txn.commit()?;
        tracing::debug!("[SessionStore] delete_session complete");
        Ok(())
    }

    /// List all session IDs.
    pub fn list_sessions(&self) -> Result<Vec<String>, Error> {
        let read_txn = self.db.begin_read()?;
        let table = match read_txn.open_table(SESSIONS_TABLE) {
            Ok(t) => t,
            Err(_) => return Ok(Vec::new()),
        };

        // The table value is the session's recency stamp: set at creation
        // and refreshed by every history write (save_history and the
        // append_* paths touch it in the same transaction). redb iterates
        // in KEY order — with UUID session IDs that is a random-but-fixed
        // order, so a `take(n)` caller summarizing "recent sessions" would
        // keep picking the same arbitrary subset forever. Sort by the
        // stamp, newest first — ACTIVITY order, not creation order.
        let mut sessions: Vec<(String, i64)> = Vec::new();
        for result in table.iter()? {
            let (key, value) = result?;
            sessions.push((key.value().to_string(), value.value()));
        }
        sessions.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| b.0.cmp(&a.0)));

        Ok(sessions.into_iter().map(|(id, _)| id).collect())
    }

    /// Check if a session exists.
    pub fn session_exists(&self, session_id: &str) -> Result<bool, Error> {
        let read_txn = self.db.begin_read()?;
        let table = match read_txn.open_table(SESSIONS_TABLE) {
            Ok(t) => t,
            Err(_) => return Ok(false),
        };
        Ok(table.get(session_id)?.is_some())
    }

    /// Get session timestamp.
    pub fn get_session_timestamp(&self, session_id: &str) -> Result<Option<i64>, Error> {
        let read_txn = self.db.begin_read()?;
        let table = match read_txn.open_table(SESSIONS_TABLE) {
            Ok(t) => t,
            Err(_) => return Ok(None),
        };
        Ok(table.get(session_id)?.map(|v| v.value()))
    }

    /// Delete sessions whose last-update timestamp is older than
    /// `max_age_secs`. Returns the number of sessions removed.
    ///
    /// Chat sessions had no retention — sessions.redb grew forever on
    /// long-lived edge boxes (telemetry already had retention). Sessions
    /// without a timestamp are kept (never delete what we cannot date).
    pub fn cleanup_old_sessions(&self, max_age_secs: i64) -> Result<usize, Error> {
        let cutoff = chrono::Utc::now().timestamp() - max_age_secs;
        let mut to_delete = Vec::new();
        for session_id in self.list_sessions()? {
            match self.get_session_timestamp(&session_id)? {
                Some(ts) if ts < cutoff => to_delete.push(session_id),
                _ => {}
            }
        }
        let count = to_delete.len();
        for session_id in &to_delete {
            if let Err(e) = self.delete_session(session_id) {
                tracing::warn!(
                    category = "storage",
                    session_id = %session_id,
                    error = %e,
                    "Session retention: failed to delete expired session"
                );
            }
        }
        if count > 0 {
            tracing::info!(
                category = "storage",
                count,
                "Session retention: removed expired chat sessions"
            );
        }
        Ok(count)
    }

    /// Save session metadata (title, etc.).
    pub fn save_session_metadata(
        &self,
        session_id: &str,
        metadata: &SessionMetadata,
    ) -> Result<(), Error> {
        let write_txn = self.db.begin_write()?;
        {
            let mut table = write_txn.open_table(SESSIONS_META_TABLE)?;
            let value = serde_json::to_vec(metadata)?;
            table.insert(session_id, value)?;
        }
        write_txn.commit()?;
        Ok(())
    }

    /// Get session metadata.
    pub fn get_session_metadata(&self, session_id: &str) -> Result<SessionMetadata, Error> {
        let read_txn = self.db.begin_read()?;

        // Table might not exist in older databases, handle gracefully
        let table = match read_txn.open_table(SESSIONS_META_TABLE) {
            Ok(t) => t,
            Err(_) => return Ok(SessionMetadata::default()),
        };

        match table.get(session_id)? {
            Some(value) => {
                let metadata: SessionMetadata = serde_json::from_slice(value.value().as_slice())?;
                Ok(metadata)
            }
            None => Ok(SessionMetadata::default()),
        }
    }

    /// Toggle memory enabled state for a session.
    pub fn toggle_memory(&self, session_id: &str, enabled: bool) -> Result<(), Error> {
        let mut metadata = self.get_session_metadata(session_id)?;
        metadata.memory_enabled = enabled;
        self.save_session_metadata(session_id, &metadata)
    }

    /// Delete session metadata.
    pub fn delete_session_metadata(&self, session_id: &str) -> Result<(), Error> {
        let write_txn = self.db.begin_write()?;
        {
            let mut table = write_txn.open_table(SESSIONS_META_TABLE)?;
            table.remove(session_id)?;
        }
        write_txn.commit()?;
        Ok(())
    }

    // ========== Op ledger (anti-replay across process restart) ==========

    /// Peek `version` from persisted op-ledger JSON (default 0 when absent).
    fn peek_op_ledger_version(ledger_json: &[u8]) -> Result<u64, Error> {
        #[derive(Deserialize)]
        struct VersionPeek {
            #[serde(default)]
            version: u64,
        }
        let peek: VersionPeek = serde_json::from_slice(ledger_json).map_err(|e| {
            Error::Storage(format!(
                "op ledger JSON unreadable (refusing overwrite until clear/recover): {e}"
            ))
        })?;
        Ok(peek.version)
    }

    /// Persist a session's minimal Operation + write ledger (opaque JSON).
    ///
    /// Single durable write path for production: callers must supply
    /// strictly increasing `version`. Stale snapshots (`version` ≤ on-disk)
    /// are rejected so interleaved `persist_history` cannot clobber a newer
    /// write-intent commit. Unreadable on-disk bytes are also refused —
    /// only [`Self::delete_op_ledger`] (explicit clear/recover) clears them.
    pub fn save_op_ledger(&self, session_id: &str, ledger_json: &[u8]) -> Result<(), Error> {
        let incoming_version = Self::peek_op_ledger_version(ledger_json)?;

        let write_txn = self.db.begin_write()?;
        {
            let mut table = write_txn
                .open_table(OP_LEDGER_TABLE)
                .map_err(|e| Error::Storage(format!("Failed to open op_ledgers table: {}", e)))?;
            if let Some(existing) = table.get(session_id)? {
                let existing_bytes = existing.value();
                let existing_version = match Self::peek_op_ledger_version(&existing_bytes) {
                    Ok(v) => v,
                    Err(e) => {
                        return Err(Error::Storage(format!(
                            "refusing to overwrite unreadable op ledger until clear/recover: {e}"
                        )));
                    }
                };
                if incoming_version <= existing_version {
                    return Err(Error::Storage(format!(
                        "stale op ledger write rejected (incoming version {incoming_version} <= on-disk {existing_version})"
                    )));
                }
            }
            table.insert(session_id, ledger_json.to_vec())?;
        }
        write_txn.commit()?;
        Ok(())
    }

    /// Test seam: write raw op-ledger bytes bypassing version/parse gates
    /// (seed corrupt fixtures). Never compiled into release builds.
    #[cfg(any(test, feature = "test-utils"))]
    #[doc(hidden)]
    pub fn debug_write_op_ledger_raw(
        &self,
        session_id: &str,
        ledger_json: &[u8],
    ) -> Result<(), Error> {
        let write_txn = self.db.begin_write()?;
        {
            let mut table = write_txn
                .open_table(OP_LEDGER_TABLE)
                .map_err(|e| Error::Storage(format!("Failed to open op_ledgers table: {}", e)))?;
            table.insert(session_id, ledger_json.to_vec())?;
        }
        write_txn.commit()?;
        Ok(())
    }

    /// Load a session's persisted op ledger JSON, if any.
    ///
    /// Fail-closed: only a truly missing table or missing key yields
    /// `Ok(None)`. `begin_read` / non-missing table errors (type mismatch,
    /// storage, already-open, …) return `Err` so callers mark the ledger
    /// untrusted instead of treating failure as an empty trusted ledger.
    pub fn load_op_ledger(&self, session_id: &str) -> Result<Option<Vec<u8>>, Error> {
        let read_txn = self.db.begin_read()?;
        let table = match read_txn.open_table(OP_LEDGER_TABLE) {
            Ok(t) => t,
            Err(redb::TableError::TableDoesNotExist(_)) => return Ok(None),
            Err(e) => {
                return Err(Error::Storage(format!(
                    "Failed to open op_ledgers table: {}",
                    e
                )));
            }
        };
        match table.get(session_id)? {
            Some(value) => Ok(Some(value.value())),
            None => Ok(None),
        }
    }

    /// Test seam: replace `op_ledgers` with a wrong value type so
    /// [`load_op_ledger`] returns `Err` (TableTypeMismatch), not `Ok(None)`.
    ///
    /// Gated behind `test-utils` so it never compiles into a release binary.
    #[cfg(feature = "test-utils")]
    #[doc(hidden)]
    pub fn debug_corrupt_op_ledger_table_type(&self) -> Result<(), Error> {
        let write_txn = self.db.begin_write()?;
        {
            let _ = write_txn.delete_table(OP_LEDGER_TABLE)?;
            const WRONG: TableDefinition<&str, i64> = TableDefinition::new("op_ledgers");
            let mut table = write_txn.open_table(WRONG)?;
            table.insert("__type_mismatch__", 0i64)?;
        }
        write_txn.commit()?;
        Ok(())
    }

    /// Delete a session's persisted op ledger (no-op when missing).
    ///
    /// Missing table → Ok (nothing to delete). Non-missing open errors
    /// (type mismatch, …) → Err so `clear_history` can fail closed to the
    /// caller instead of reporting success while the ledger remains.
    pub fn delete_op_ledger(&self, session_id: &str) -> Result<(), Error> {
        let write_txn = self.db.begin_write()?;
        {
            let mut table = match write_txn.open_table(OP_LEDGER_TABLE) {
                Ok(t) => t,
                Err(redb::TableError::TableDoesNotExist(_)) => return Ok(()),
                Err(e) => {
                    return Err(Error::Storage(format!(
                        "Failed to open op_ledgers table for delete: {e}"
                    )));
                }
            };
            table.remove(session_id)?;
        }
        write_txn.commit()?;
        Ok(())
    }

    /// List all persisted `(session_id, ledger_json)` entries from `op_ledgers`.
    pub fn list_op_ledgers(&self) -> Result<Vec<(String, Vec<u8>)>, Error> {
        let read_txn = self.db.begin_read()?;
        let table = match read_txn.open_table(OP_LEDGER_TABLE) {
            Ok(t) => t,
            Err(redb::TableError::TableDoesNotExist(_)) => return Ok(Vec::new()),
            Err(e) => {
                return Err(Error::Storage(format!(
                    "Failed to open op_ledgers table: {e}"
                )));
            }
        };
        let mut out = Vec::new();
        for entry in table.iter()? {
            let (k, v) = entry?;
            out.push((k.value().to_string(), v.value()));
        }
        Ok(out)
    }

    /// Insert or update a persisted operation record by `operation_id`.
    pub fn upsert_operation_record(&self, record: &PersistedOperationRecord) -> Result<(), Error> {
        if record.operation_id.trim().is_empty() {
            return Err(Error::InvalidInput("operation_id must not be empty".into()));
        }
        let bytes = serde_json::to_vec(record)
            .map_err(|e| Error::Storage(format!("Failed to serialize operation record: {e}")))?;
        let write_txn = self.db.begin_write()?;
        {
            let mut table = write_txn.open_table(OPERATIONS_INDEX_TABLE).map_err(|e| {
                Error::Storage(format!("Failed to open operations_index table: {e}"))
            })?;
            table.insert(record.operation_id.as_str(), bytes)?;
        }
        write_txn.commit()?;
        Ok(())
    }

    /// Look up one persisted operation record by `operation_id`.
    pub fn get_operation_record(
        &self,
        operation_id: &str,
    ) -> Result<Option<PersistedOperationRecord>, Error> {
        let read_txn = self.db.begin_read()?;
        let table = match read_txn.open_table(OPERATIONS_INDEX_TABLE) {
            Ok(t) => t,
            Err(redb::TableError::TableDoesNotExist(_)) => return Ok(None),
            Err(e) => {
                return Err(Error::Storage(format!(
                    "Failed to open operations_index table: {e}"
                )));
            }
        };
        let Some(raw) = table.get(operation_id)? else {
            return Ok(None);
        };
        let record = serde_json::from_slice::<PersistedOperationRecord>(&raw.value())
            .map_err(|e| Error::Storage(format!("Failed to decode operation record: {e}")))?;
        Ok(Some(record))
    }

    /// List persisted operation records ordered newest-first (`updated_at_ms` desc).
    pub fn list_operation_records(
        &self,
        session_id: Option<&str>,
        status: Option<&str>,
        limit: usize,
    ) -> Result<Vec<PersistedOperationRecord>, Error> {
        let read_txn = self.db.begin_read()?;
        let table = match read_txn.open_table(OPERATIONS_INDEX_TABLE) {
            Ok(t) => t,
            Err(redb::TableError::TableDoesNotExist(_)) => return Ok(Vec::new()),
            Err(e) => {
                return Err(Error::Storage(format!(
                    "Failed to open operations_index table: {e}"
                )));
            }
        };
        let mut out = Vec::new();
        for entry in table.iter()? {
            let (_k, v) = entry?;
            let Ok(rec) = serde_json::from_slice::<PersistedOperationRecord>(&v.value()) else {
                continue;
            };
            if let Some(sid) = session_id
                && rec.session_id != sid
            {
                continue;
            }
            if let Some(st) = status
                && !rec.status.eq_ignore_ascii_case(st)
            {
                continue;
            }
            out.push(rec);
        }
        out.sort_by(|a, b| {
            b.updated_at_ms
                .cmp(&a.updated_at_ms)
                .then_with(|| b.created_at_ms.cmp(&a.created_at_ms))
                .then_with(|| a.operation_id.cmp(&b.operation_id))
        });
        if limit > 0 && out.len() > limit {
            out.truncate(limit);
        }
        Ok(out)
    }

    // ========== P0.3: Pending Stream State Management ==========

    /// Save or update a pending stream state for a session.
    /// Returns Ok(()) even if the table doesn't exist (creates it automatically).
    pub fn save_pending_stream(&self, state: &PendingStreamState) -> Result<(), Error> {
        let serialized = serde_json::to_vec(state).map_err(|e| {
            Error::Storage(format!("Failed to serialize pending stream state: {}", e))
        })?;

        let write_txn = self.db.begin_write()?;
        {
            // Use open_table which creates the table if it doesn't exist
            let mut table = write_txn.open_table(PENDING_STREAM_TABLE).map_err(|e| {
                Error::Storage(format!("Failed to open pending_streams table: {}", e))
            })?;
            table.insert(state.session_id.as_str(), serialized)?;
        }
        write_txn.commit()?;
        Ok(())
    }

    /// Get the pending stream state for a session (if any).
    /// Returns Ok(None) if the table doesn't exist or session not found.
    pub fn get_pending_stream(
        &self,
        session_id: &str,
    ) -> Result<Option<PendingStreamState>, Error> {
        let read_txn = match self.db.begin_read() {
            Ok(txn) => txn,
            Err(_) => return Ok(None), // Database error, return None
        };

        let table = match read_txn.open_table(PENDING_STREAM_TABLE) {
            Ok(t) => t,
            Err(e) => {
                // Table doesn't exist yet - this is normal for new databases
                let error_msg = e.to_string();
                if error_msg.contains("does not exist") || error_msg.contains("Table") {
                    return Ok(None);
                }
                return Err(Error::Storage(format!("Redb table error: {}", e)));
            }
        };

        match table.get(session_id)? {
            Some(value) => {
                let value_vec = value.value();
                let state = serde_json::from_slice::<PendingStreamState>(value_vec.as_slice())
                    .map_err(|e| {
                        Error::Storage(format!("Failed to deserialize pending stream state: {}", e))
                    })?;
                Ok(Some(state))
            }
            None => Ok(None),
        }
    }

    /// Delete the pending stream state for a session.
    /// Returns Ok(()) even if the table doesn't exist.
    pub fn delete_pending_stream(&self, session_id: &str) -> Result<(), Error> {
        let write_txn = self.db.begin_write()?;
        {
            let mut table = match write_txn.open_table(PENDING_STREAM_TABLE) {
                Ok(t) => t,
                Err(e) => {
                    // Table doesn't exist yet - nothing to delete
                    let error_msg = e.to_string();
                    if error_msg.contains("does not exist") || error_msg.contains("Table") {
                        return Ok(());
                    }
                    return Err(Error::Storage(format!("Redb table error: {}", e)));
                }
            };
            table.remove(session_id)?;
        }
        write_txn.commit()?;
        Ok(())
    }

    /// Delete the pending stream state only if its stored `turn_id` matches `turn_id`.
    /// Prevents a slow cleanup from wiping a newer turn's active stream state.
    pub fn delete_pending_stream_if_turn(
        &self,
        session_id: &str,
        turn_id: &str,
    ) -> Result<(), Error> {
        let write_txn = self.db.begin_write()?;
        {
            let mut table = match write_txn.open_table(PENDING_STREAM_TABLE) {
                Ok(t) => t,
                Err(e) => {
                    let error_msg = e.to_string();
                    if error_msg.contains("does not exist") || error_msg.contains("Table") {
                        return Ok(());
                    }
                    return Err(Error::Storage(format!("Redb table error: {}", e)));
                }
            };
            let matches = match table.get(session_id)? {
                Some(guard) => serde_json::from_slice::<PendingStreamState>(&guard.value())
                    .map(|s| s.turn_id.as_deref() == Some(turn_id))
                    .unwrap_or(false),
                None => false,
            };
            if matches {
                table.remove(session_id)?;
            }
        }
        write_txn.commit()?;
        Ok(())
    }

    /// Get all pending stream states (e.g., for recovery after server restart).
    /// Returns empty vec if the table doesn't exist yet (graceful handling for new databases).
    pub fn get_all_pending_streams(&self) -> Result<Vec<PendingStreamState>, Error> {
        let read_txn = match self.db.begin_read() {
            Ok(txn) => txn,
            Err(_) => return Ok(vec![]), // Database error, return empty
        };

        let table = match read_txn.open_table(PENDING_STREAM_TABLE) {
            Ok(t) => t,
            Err(e) => {
                // Table doesn't exist yet - this is normal for new databases
                let error_msg = e.to_string();
                if error_msg.contains("does not exist") || error_msg.contains("Table") {
                    return Ok(vec![]);
                }
                return Err(Error::Storage(format!("Redb table error: {}", e)));
            }
        };

        let mut states = Vec::new();
        for result in table.iter()? {
            let (key, value) = result?;
            let value_vec = value.value();
            match serde_json::from_slice::<PendingStreamState>(value_vec.as_slice()) {
                Ok(state) => {
                    states.push(state);
                }
                Err(e) => {
                    tracing::warn!(
                        "Failed to deserialize pending stream state for key '{}': {}",
                        key.value(),
                        e
                    );
                }
            }
        }
        Ok(states)
    }

    /// Clean up stale pending stream states (older than 10 minutes).
    /// Returns Ok(0) if the table doesn't exist yet (graceful handling for new databases).
    pub fn cleanup_stale_pending_streams(&self) -> Result<usize, Error> {
        let read_txn = match self.db.begin_read() {
            Ok(txn) => txn,
            Err(_) => return Ok(0), // Database error, nothing to clean
        };

        let table = match read_txn.open_table(PENDING_STREAM_TABLE) {
            Ok(t) => t,
            Err(e) => {
                // Table doesn't exist yet - this is normal for new databases
                let error_msg = e.to_string();
                if error_msg.contains("does not exist") || error_msg.contains("Table") {
                    return Ok(0);
                }
                return Err(Error::Storage(format!("Redb table error: {}", e)));
            }
        };

        let mut stale_session_ids = Vec::new();
        for result in table.iter()? {
            let (key, value) = result?;
            let key_str = key.value().to_string();
            let value_vec = value.value();
            match serde_json::from_slice::<PendingStreamState>(value_vec.as_slice()) {
                Ok(state) => {
                    if state.is_stale() {
                        stale_session_ids.push(key_str);
                    }
                }
                Err(_) => {
                    // Corrupted state, mark for cleanup
                    stale_session_ids.push(key_str);
                }
            }
        }
        drop(read_txn);

        // Delete stale states
        let count = stale_session_ids.len();
        if !stale_session_ids.is_empty() {
            let write_txn = self.db.begin_write()?;
            {
                let mut table = write_txn.open_table(PENDING_STREAM_TABLE)?;
                for session_id in stale_session_ids {
                    let _ = table.remove(session_id.as_str());
                }
            }
            write_txn.commit()?;
        }

        Ok(count)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Helper to create a temporary SessionStore for tests
    fn create_temp_store() -> Arc<SessionStore> {
        crate::prune_stale_temp_entries("session_test_", std::time::Duration::from_secs(3600));
        let temp_dir = std::env::temp_dir().join(format!("session_test_{}", uuid::Uuid::new_v4()));
        // Remove existing directory if it exists
        let _ = std::fs::remove_dir_all(&temp_dir);
        // Create the directory
        std::fs::create_dir_all(&temp_dir).unwrap();
        let db_path = temp_dir.join("sessions.redb");
        SessionStore::open(&db_path).unwrap()
    }

    #[test]
    fn test_session_store() {
        let store = create_temp_store();

        // Save session
        store.save_session_id("test-session").unwrap();

        // Check exists
        assert!(store.session_exists("test-session").unwrap());
        assert!(!store.session_exists("non-existent").unwrap());

        // Save messages - without tool_calls to test basic functionality
        let msg1 = SessionMessage {
            role: "user".to_string(),
            content: "Hello".to_string(),
            tool_calls: None,
            tool_call_id: None,
            tool_call_name: None,
            thinking: None,
            images: None,
            round_contents: None,
            round_thinking: None,
            system_notes: None,
            goal_status: None,
            end_reason: None,
            content_nodes: None,
            content_version: None,
            attachments: None,
            timestamp: chrono::Utc::now().timestamp(),
        };
        let msg2 = SessionMessage {
            role: "assistant".to_string(),
            content: "Hi there!".to_string(),
            tool_calls: None,
            tool_call_id: None,
            tool_call_name: None,
            thinking: None,
            images: None,
            round_contents: None,
            round_thinking: None,
            system_notes: None,
            goal_status: None,
            end_reason: None,
            content_nodes: None,
            content_version: None,
            attachments: None,
            timestamp: chrono::Utc::now().timestamp(),
        };
        let messages = vec![msg1, msg2];

        store.save_history("test-session", &messages).unwrap();

        // Load messages
        let loaded = store.load_history("test-session").unwrap();
        assert_eq!(loaded.len(), 2);
        assert_eq!(loaded[0].role, "user");
        assert_eq!(loaded[0].content, "Hello");
        assert_eq!(loaded[1].role, "assistant");
        assert_eq!(loaded[1].content, "Hi there!");

        // List sessions
        let sessions = store.list_sessions().unwrap();
        assert!(sessions.contains(&"test-session".to_string()));

        // Delete session
        store.delete_session("test-session").unwrap();
        assert!(!store.session_exists("test-session").unwrap());
    }

    /// The session listing reads a history's opening messages only: it must
    /// get the first `limit` in stored order and nothing else.
    #[test]
    fn load_history_prefix_reads_only_the_opening() {
        let store = create_temp_store();
        store.save_session_id("test-session").unwrap();
        let messages: Vec<SessionMessage> = (0..10)
            .map(|i| {
                if i % 2 == 0 {
                    SessionMessage::user(format!("u{i}"))
                } else {
                    SessionMessage::assistant(format!("a{i}"))
                }
            })
            .collect();
        store.save_history("test-session", &messages).unwrap();

        let head = store.load_history_prefix("test-session", 3).unwrap();
        assert_eq!(
            head.iter().map(|m| m.content.as_str()).collect::<Vec<_>>(),
            vec!["u0", "a1", "u2"]
        );

        // A limit past the end yields everything, in order.
        let all = store.load_history_prefix("test-session", 50).unwrap();
        assert_eq!(all.len(), 10);
        assert_eq!(all[9].content, "a9");

        // Unknown session: nothing, not an error.
        assert!(
            store
                .load_history_prefix("no-such-session", 3)
                .unwrap()
                .is_empty()
        );
    }

    /// A store that never held a history has no history table yet.
    #[test]
    fn load_history_prefix_on_a_store_without_history_table() {
        let store = SessionStore::open_isolated(":memory:").unwrap();
        assert!(store.load_history_prefix("any", 3).unwrap().is_empty());
    }

    #[test]
    fn test_session_metadata() {
        let store = create_temp_store();

        // Save session
        store.save_session_id("test-session").unwrap();

        // Initially no metadata - table might not exist, which is fine
        let meta = store
            .get_session_metadata("test-session")
            .unwrap_or_else(|_| SessionMetadata::default());
        assert!(meta.title.is_none());

        // Set title
        store
            .save_session_metadata(
                "test-session",
                &SessionMetadata {
                    title: Some("My Chat Session".to_string()),
                    ..Default::default()
                },
            )
            .unwrap();

        // Get title
        let meta = store.get_session_metadata("test-session").unwrap();
        assert_eq!(meta.title, Some("My Chat Session".to_string()));

        // Update with different title
        store
            .save_session_metadata(
                "test-session",
                &SessionMetadata {
                    title: Some("New Title".to_string()),
                    ..Default::default()
                },
            )
            .unwrap();
        let meta = store.get_session_metadata("test-session").unwrap();
        assert_eq!(meta.title, Some("New Title".to_string()));

        // Clear title
        store
            .save_session_metadata(
                "test-session",
                &SessionMetadata {
                    title: None,
                    ..Default::default()
                },
            )
            .unwrap();
        let meta = store.get_session_metadata("test-session").unwrap();
        assert!(meta.title.is_none());
    }

    #[test]
    fn test_session_message_serialization() {
        let msg = SessionMessage {
            role: "user".to_string(),
            content: "Hello".to_string(),
            tool_calls: None,
            tool_call_id: None,
            tool_call_name: None,
            thinking: None,
            images: None,
            round_contents: None,
            round_thinking: None,
            system_notes: None,
            goal_status: None,
            end_reason: None,
            content_nodes: None,
            content_version: None,
            attachments: None,
            timestamp: 12345,
        };

        let serialized = serde_json::to_vec(&msg).unwrap();
        let deserialized: SessionMessage = serde_json::from_slice(&serialized).unwrap();
        assert_eq!(deserialized.role, "user");
        assert_eq!(deserialized.content, "Hello");
        assert_eq!(deserialized.timestamp, 12345);
    }

    #[test]
    fn session_message_goal_status_round_trip_camel_case() {
        let msg = SessionMessage {
            role: "assistant".to_string(),
            content: "trying".to_string(),
            tool_calls: None,
            tool_call_id: None,
            tool_call_name: None,
            thinking: None,
            images: None,
            round_contents: None,
            round_thinking: None,
            system_notes: None,
            goal_status: Some(serde_json::json!({
                "status": "incomplete",
                "reason": "missing delivery",
                "operation_id": "op-1"
            })),
            end_reason: Some("normal".to_string()),
            content_nodes: None,
            content_version: None,
            attachments: None,
            timestamp: 42,
        };
        let v: serde_json::Value =
            serde_json::from_slice(&serde_json::to_vec(&msg).unwrap()).unwrap();
        assert!(v.get("goalStatus").is_some(), "wire key must be camelCase");
        assert_eq!(v["goalStatus"]["status"], "incomplete");
        assert_eq!(v["endReason"], "normal");
        assert!(v.get("goal_status").is_none());

        let back: SessionMessage = serde_json::from_value(v).unwrap();
        assert_eq!(back.goal_status.as_ref().unwrap()["status"], "incomplete");
        assert_eq!(back.end_reason.as_deref(), Some("normal"));
    }

    #[test]
    fn session_message_content_nodes_round_trip_camel_case() {
        let msg = SessionMessage {
            role: "user".to_string(),
            content: "检查".to_string(),
            tool_calls: None,
            tool_call_id: None,
            tool_call_name: None,
            thinking: None,
            images: None,
            round_contents: None,
            round_thinking: None,
            system_notes: None,
            goal_status: None,
            end_reason: None,
            content_nodes: Some(vec![
                serde_json::json!({"kind":"text","text":"检查"}),
                serde_json::json!({
                    "kind":"reference",
                    "type":"device",
                    "id":"sensor-001",
                    "labelSnapshot":"温湿度"
                }),
            ]),
            content_version: Some(1),
            attachments: None,
            timestamp: 99,
        };
        let v: serde_json::Value =
            serde_json::from_slice(&serde_json::to_vec(&msg).unwrap()).unwrap();
        assert!(
            v.get("contentNodes").is_some(),
            "wire key must be camelCase"
        );
        assert!(v.get("contentVersion").is_some());
        assert!(v.get("content_nodes").is_none());

        let back: SessionMessage = serde_json::from_value(v).unwrap();
        assert_eq!(back.content_version, Some(1));
        assert_eq!(back.content_nodes.as_ref().unwrap().len(), 2);
        assert_eq!(back.content_nodes.as_ref().unwrap()[1]["id"], "sensor-001");
    }

    #[test]
    fn session_message_attachments_round_trip_and_compat() {
        let mut msg = SessionMessage::assistant("已创建规则");
        msg.attachments = Some(vec![serde_json::json!({
            "id": "rule:r-1",
            "version": 1,
            "kind": "rule",
            "action": "created",
            "display": "card",
            "entityId": "r-1",
            "title": "高温告警",
            "snapshot": {"enabled": true}
        })]);

        let v: serde_json::Value =
            serde_json::from_slice(&serde_json::to_vec(&msg).unwrap()).unwrap();
        assert_eq!(v["attachments"][0]["id"], "rule:r-1");
        assert_eq!(v["attachments"][0]["display"], "card");

        let back: SessionMessage = serde_json::from_value(v).unwrap();
        assert_eq!(back.attachments.as_ref().unwrap().len(), 1);
        assert_eq!(back.attachments.as_ref().unwrap()[0]["entityId"], "r-1");

        // Legacy messages without `attachments` deserialize cleanly as None.
        let legacy: SessionMessage = serde_json::from_value(serde_json::json!({
            "role": "assistant",
            "content": "legacy",
            "tool_calls": null,
            "tool_call_id": null,
            "tool_call_name": null,
            "thinking": null,
            "timestamp": 1
        }))
        .unwrap();
        assert!(legacy.attachments.is_none());
    }

    #[test]
    fn test_session_message_builder() {
        let msg = SessionMessage::user("test").with_timestamp(12345);
        assert_eq!(msg.content, "test");
        assert_eq!(msg.timestamp, 12345);

        let msg = SessionMessage::assistant("response").with_thinking("Let me think...");
        assert_eq!(msg.thinking, Some("Let me think...".to_string()));

        let tool_calls = vec![serde_json::json!({"name": "test"})];
        let msg = SessionMessage::assistant("I'll use a tool").with_tool_calls(tool_calls);
        assert!(msg.tool_calls.is_some());
    }

    #[test]
    fn test_append_message() {
        let store = create_temp_store();

        // Save session
        store.save_session_id("test-session").unwrap();

        // Append single message
        let msg = SessionMessage::user("Hello");
        let index = store.append_message("test-session", &msg).unwrap();
        assert_eq!(index, 0);

        // Append another message
        let msg2 = SessionMessage::assistant("Hi there!");
        let index2 = store.append_message("test-session", &msg2).unwrap();
        assert_eq!(index2, 1);

        // Verify both messages are stored
        let loaded = store.load_history("test-session").unwrap();
        assert_eq!(loaded.len(), 2);
        assert_eq!(loaded[0].content, "Hello");
        assert_eq!(loaded[1].content, "Hi there!");
    }

    #[test]
    fn test_append_messages() {
        let store = create_temp_store();

        // Save session
        store.save_session_id("test-session").unwrap();

        // Append batch of messages
        let messages = vec![
            SessionMessage::user("First"),
            SessionMessage::assistant("Response 1"),
            SessionMessage::user("Second"),
        ];
        let count = store.append_messages("test-session", &messages).unwrap();
        assert_eq!(count, 3);

        // Append another batch
        let more_messages = vec![
            SessionMessage::assistant("Response 2"),
            SessionMessage::user("Third"),
        ];
        let count2 = store
            .append_messages("test-session", &more_messages)
            .unwrap();
        assert_eq!(count2, 2);

        // Verify all messages are stored
        let loaded = store.load_history("test-session").unwrap();
        assert_eq!(loaded.len(), 5);
        assert_eq!(loaded[0].content, "First");
        assert_eq!(loaded[4].content, "Third");
    }

    #[test]
    fn test_append_messages_empty() {
        let store = create_temp_store();

        // Save session (this creates the sessions table)
        store.save_session_id("test-session").unwrap();

        // First, create the history table by saving at least one message
        store
            .append_message("test-session", &SessionMessage::user("First"))
            .unwrap();

        // Now test appending empty batch
        let count = store.append_messages("test-session", &[]).unwrap();
        assert_eq!(count, 0);

        // Verify only the first message exists
        let loaded = store.load_history("test-session").unwrap();
        assert_eq!(loaded.len(), 1);
    }

    #[test]
    fn test_clear_history() {
        let store = create_temp_store();

        // Save session with messages
        store.save_session_id("test-session").unwrap();
        let messages = vec![
            SessionMessage::user("Hello"),
            SessionMessage::assistant("Hi"),
        ];
        store.save_history("test-session", &messages).unwrap();

        // Verify messages exist
        let loaded = store.load_history("test-session").unwrap();
        assert_eq!(loaded.len(), 2);

        // Clear history
        store.clear_history("test-session").unwrap();

        // Verify history is cleared
        let loaded = store.load_history("test-session").unwrap();
        assert_eq!(loaded.len(), 0);

        // Session should still exist
        assert!(store.session_exists("test-session").unwrap());
    }

    #[test]
    fn test_message_count() {
        let store = create_temp_store();

        // Save session (this creates the sessions table)
        store.save_session_id("test-session").unwrap();

        // Add messages (this creates the history table)
        let messages = vec![
            SessionMessage::user("First"),
            SessionMessage::assistant("Response 1"),
            SessionMessage::user("Second"),
        ];
        store.save_history("test-session", &messages).unwrap();

        // Count should be 3
        let count = store.message_count("test-session").unwrap();
        assert_eq!(count, 3);

        // Add more messages via append
        store
            .append_message("test-session", &SessionMessage::assistant("Response 2"))
            .unwrap();

        // Count should be 4
        let count = store.message_count("test-session").unwrap();
        assert_eq!(count, 4);
    }

    #[test]
    fn test_save_history_empty_prevents_data_loss() {
        let store = create_temp_store();

        // Save session with initial messages
        store.save_session_id("test-session").unwrap();
        let messages = vec![
            SessionMessage::user("Original message"),
            SessionMessage::assistant("Original response"),
        ];
        store.save_history("test-session", &messages).unwrap();

        // Verify messages exist
        let loaded = store.load_history("test-session").unwrap();
        assert_eq!(loaded.len(), 2);

        // Try to save empty history - should be rejected to prevent data loss
        store.save_history("test-session", &[]).unwrap();

        // Original messages should still be there
        let loaded = store.load_history("test-session").unwrap();
        assert_eq!(loaded.len(), 2);
        assert_eq!(loaded[0].content, "Original message");
    }

    #[test]
    fn test_get_session_timestamp() {
        let store = create_temp_store();

        // Save session
        store.save_session_id("test-session").unwrap();

        // Get timestamp
        let timestamp = store
            .get_session_timestamp("test-session")
            .unwrap()
            .expect("Timestamp should exist");
        assert!(timestamp > 0);

        // Non-existent session should return None
        let timestamp = store.get_session_timestamp("non-existent").unwrap();
        assert!(timestamp.is_none());
    }

    #[test]
    fn test_toggle_memory() {
        let store = create_temp_store();

        // Save session
        store.save_session_id("test-session").unwrap();

        // Initially memory_enabled should be true (default)
        let meta = store.get_session_metadata("test-session").unwrap();
        assert!(meta.memory_enabled);

        // Enable memory
        store.toggle_memory("test-session", true).unwrap();
        let meta = store.get_session_metadata("test-session").unwrap();
        assert!(meta.memory_enabled);

        // Disable memory
        store.toggle_memory("test-session", false).unwrap();
        let meta = store.get_session_metadata("test-session").unwrap();
        assert!(!meta.memory_enabled);
    }

    #[test]
    fn test_delete_session_metadata() {
        let store = create_temp_store();

        // Save session with metadata
        store.save_session_id("test-session").unwrap();
        let metadata = SessionMetadata {
            title: Some("Test Session".to_string()),
            memory_enabled: true,
            ..Default::default()
        };
        store
            .save_session_metadata("test-session", &metadata)
            .unwrap();

        // Verify metadata exists
        let meta = store.get_session_metadata("test-session").unwrap();
        assert_eq!(meta.title, Some("Test Session".to_string()));
        assert!(meta.memory_enabled);

        // Delete metadata
        store.delete_session_metadata("test-session").unwrap();

        // Metadata should be default
        let meta = store.get_session_metadata("test-session").unwrap();
        assert!(meta.title.is_none());
        assert!(meta.memory_enabled); // defaults to true now
    }

    #[test]
    fn test_session_not_found() {
        let store = create_temp_store();

        // First create a session to ensure tables exist
        store.save_session_id("dummy-session").unwrap();
        store
            .append_message("dummy-session", &SessionMessage::user("Dummy"))
            .unwrap();

        // Now test operations on non-existent session
        assert!(!store.session_exists("non-existent").unwrap());

        // Load history should return empty vec
        let loaded = store.load_history("non-existent").unwrap();
        assert_eq!(loaded.len(), 0);

        // Message count should be 0
        let count = store.message_count("non-existent").unwrap();
        assert_eq!(count, 0);

        // Delete should succeed (no-op)
        store.delete_session("non-existent").unwrap();

        // Clear history should succeed (no-op)
        store.clear_history("non-existent").unwrap();
    }

    #[test]
    fn test_multiple_sessions() {
        let store = create_temp_store();

        // Create multiple sessions
        store.save_session_id("session-1").unwrap();
        store.save_session_id("session-2").unwrap();
        store.save_session_id("session-3").unwrap();

        // List all sessions
        let sessions = store.list_sessions().unwrap();
        assert_eq!(sessions.len(), 3);
        assert!(sessions.contains(&"session-1".to_string()));
        assert!(sessions.contains(&"session-2".to_string()));
        assert!(sessions.contains(&"session-3".to_string()));

        // Add messages to each session
        store
            .save_history("session-1", &[SessionMessage::user("Message 1")])
            .unwrap();
        store
            .save_history("session-2", &[SessionMessage::user("Message 2")])
            .unwrap();
        store
            .save_history("session-3", &[SessionMessage::user("Message 3")])
            .unwrap();

        // Verify each session has its own messages
        let loaded1 = store.load_history("session-1").unwrap();
        let loaded2 = store.load_history("session-2").unwrap();
        let loaded3 = store.load_history("session-3").unwrap();
        assert_eq!(loaded1.len(), 1);
        assert_eq!(loaded2.len(), 1);
        assert_eq!(loaded3.len(), 1);
        assert_eq!(loaded1[0].content, "Message 1");
        assert_eq!(loaded2[0].content, "Message 2");
        assert_eq!(loaded3[0].content, "Message 3");

        // Delete one session
        store.delete_session("session-2").unwrap();

        // Verify only session-2 is deleted
        assert!(store.session_exists("session-1").unwrap());
        assert!(!store.session_exists("session-2").unwrap());
        assert!(store.session_exists("session-3").unwrap());

        let sessions = store.list_sessions().unwrap();
        assert_eq!(sessions.len(), 2);
    }

    #[test]
    fn test_op_ledger_round_trip_and_delete() {
        let store = create_temp_store();
        store.save_session_id("ledger-session").unwrap();
        let payload = br#"{"version":1,"operations":[],"write_ledger":[],"current_operation_id":"op-1","turn_count":3}"#;
        store.save_op_ledger("ledger-session", payload).unwrap();
        let loaded = store.load_op_ledger("ledger-session").unwrap().unwrap();
        assert_eq!(loaded, payload);
        store.delete_op_ledger("ledger-session").unwrap();
        assert!(store.load_op_ledger("ledger-session").unwrap().is_none());
        // delete_session also drops the ledger
        store.save_op_ledger("ledger-session", payload).unwrap();
        store.delete_session("ledger-session").unwrap();
        assert!(store.load_op_ledger("ledger-session").unwrap().is_none());
    }

    #[test]
    fn save_op_ledger_rejects_stale_version_keeps_newer() {
        let store = create_temp_store();
        store.save_session_id("race-session").unwrap();
        // Minimal JSON — version gate only peeks `version`, not full schema.
        let newer = br#"{"version":2,"operations":[],"write_ledger":[],"current_operation_id":"op-intent","turn_count":1}"#;
        store.save_op_ledger("race-session", newer).unwrap();

        let stale = br#"{"version":1,"operations":[],"write_ledger":[],"current_operation_id":"","turn_count":0}"#;
        let err = store
            .save_op_ledger("race-session", stale)
            .expect_err("stale version must be rejected");
        assert!(
            err.to_string().contains("stale op ledger write rejected"),
            "got: {err}"
        );

        let loaded = store.load_op_ledger("race-session").unwrap().unwrap();
        assert_eq!(
            loaded, newer,
            "newer write intent must survive stale snapshot"
        );
    }

    #[test]
    fn save_op_ledger_refuses_overwrite_of_unreadable_bytes() {
        let store = create_temp_store();
        store.save_session_id("corrupt-session").unwrap();
        store
            .debug_write_op_ledger_raw("corrupt-session", b"not-json{{{")
            .unwrap();
        let newer = br#"{"version":1,"operations":[]}"#;
        let err = store
            .save_op_ledger("corrupt-session", newer)
            .expect_err("unreadable on-disk ledger must block overwrite");
        assert!(err.to_string().contains("unreadable"), "got: {err}");
        let loaded = store.load_op_ledger("corrupt-session").unwrap().unwrap();
        assert_eq!(loaded, b"not-json{{{");
        // Explicit clear/recover unlocks writes.
        store.delete_op_ledger("corrupt-session").unwrap();
        store.save_op_ledger("corrupt-session", newer).unwrap();
    }

    #[test]
    fn load_op_ledger_missing_table_or_key_is_none() {
        // Fresh store never created op_ledgers → TableDoesNotExist → Ok(None).
        let store = SessionStore::open_isolated(":memory:").unwrap();
        assert!(store.load_op_ledger("no-such-session").unwrap().is_none());

        // Table exists after a save, but a different key is still Ok(None).
        store
            .save_op_ledger("other-session", br#"{"version":1,"operations":[]}"#)
            .unwrap();
        assert!(store.load_op_ledger("no-such-session").unwrap().is_none());
    }

    #[test]
    fn load_op_ledger_table_type_mismatch_is_err_not_none() {
        // Same table name, wrong value type: must Err (fail closed), not Ok(None).
        // Pre-fix string match on "Table" swallowed TableTypeMismatch as missing.
        let temp_dir =
            std::env::temp_dir().join(format!("session_ledger_mismatch_{}", uuid::Uuid::new_v4()));
        let _ = std::fs::remove_dir_all(&temp_dir);
        std::fs::create_dir_all(&temp_dir).unwrap();
        let db_path = temp_dir.join("sessions.redb");

        {
            let db = Database::create(&db_path).unwrap();
            let write = db.begin_write().unwrap();
            {
                const WRONG: TableDefinition<&str, i64> = TableDefinition::new("op_ledgers");
                let mut table = write.open_table(WRONG).unwrap();
                table.insert("sid", 1i64).unwrap();
            }
            write.commit().unwrap();
        }

        let store = SessionStore::open_isolated(&db_path).unwrap();
        let err = store
            .load_op_ledger("sid")
            .expect_err("type mismatch must not look like a missing ledger");
        let msg = err.to_string();
        assert!(
            msg.contains("op_ledgers") || msg.contains("Failed to open"),
            "unexpected error: {msg}"
        );
    }

    #[test]
    fn test_save_history_overwrites() {
        let store = create_temp_store();

        // Save session with initial messages
        store.save_session_id("test-session").unwrap();
        let messages1 = vec![
            SessionMessage::user("Original 1"),
            SessionMessage::assistant("Original 2"),
        ];
        store.save_history("test-session", &messages1).unwrap();

        // Overwrite with new messages
        let messages2 = vec![
            SessionMessage::user("New 1"),
            SessionMessage::assistant("New 2"),
            SessionMessage::user("New 3"),
        ];
        store.save_history("test-session", &messages2).unwrap();

        // Verify new messages replaced old ones
        let loaded = store.load_history("test-session").unwrap();
        assert_eq!(loaded.len(), 3);
        assert_eq!(loaded[0].content, "New 1");
        assert_eq!(loaded[1].content, "New 2");
        assert_eq!(loaded[2].content, "New 3");
    }

    #[test]
    fn test_session_metadata_with_all_fields() {
        let store = create_temp_store();

        // Save session
        store.save_session_id("test-session").unwrap();

        // Set all metadata fields
        let metadata = SessionMetadata {
            title: Some("Test Session".to_string()),
            memory_enabled: true,
            conversation_summary: Some("This is a summary".to_string()),
            summary_up_to_index: Some(5),
            preview: None,
            owner: None,
            system_prompt_suffix: None,
            allowed_tools: Vec::new(),
        };
        store
            .save_session_metadata("test-session", &metadata)
            .unwrap();

        // Retrieve and verify
        let loaded = store.get_session_metadata("test-session").unwrap();
        assert_eq!(loaded.title, Some("Test Session".to_string()));
        assert!(loaded.memory_enabled);
        assert_eq!(
            loaded.conversation_summary,
            Some("This is a summary".to_string())
        );
        assert_eq!(loaded.summary_up_to_index, Some(5));
    }

    #[test]
    fn test_pending_stream_state() {
        let store = create_temp_store();

        // Create and save pending stream state
        let mut state = PendingStreamState::new("test-session".to_string(), "Hello".to_string());
        state.update_content("Response so far");
        state.update_thinking("Thinking...");
        state.set_stage(StreamStage::Generating);

        store.save_pending_stream(&state).unwrap();

        // Retrieve state
        let loaded = store.get_pending_stream("test-session").unwrap();
        assert!(loaded.is_some());
        let loaded = loaded.unwrap();
        assert_eq!(loaded.session_id, "test-session");
        assert_eq!(loaded.user_message, "Hello");
        assert_eq!(loaded.content, "Response so far");
        assert_eq!(loaded.thinking, "Thinking...");
        assert!(matches!(loaded.stage, StreamStage::Generating));

        // Delete state
        store.delete_pending_stream("test-session").unwrap();

        // Verify deleted
        let loaded = store.get_pending_stream("test-session").unwrap();
        assert!(loaded.is_none());
    }

    /// Regression (2026-10-08 live test): Content/Thinking events are
    /// DELTAS. The old replace semantics kept only the last chunk, so a
    /// page refresh mid-answer restored an answer missing everything but
    /// its final few characters, plus a stray fragmentary thinking block.
    #[test]
    fn test_pending_stream_accumulates_deltas() {
        let mut state = PendingStreamState::new("s".to_string(), "q".to_string());
        state.update_content("你好");
        state.update_content("，");
        state.update_content("世界");
        assert_eq!(state.content, "你好，世界");

        state.update_thinking("先想");
        state.update_thinking("第一步");
        assert_eq!(state.thinking, "先想第一步");
    }

    /// The cap drops the OLDEST text and never splits a CJK char.
    #[test]
    fn test_pending_stream_cap_keeps_newest_tail() {
        let mut state = PendingStreamState::new("s".to_string(), "q".to_string());
        let big = "汉".repeat(600_000); // 1.8 MB > the 1 MiB cap
        state.update_content(&big);
        state.update_content("结尾");
        assert!(state.content.len() <= 1024 * 1024 + 10);
        assert!(state.content.ends_with("结尾"));
        assert!(state.content.starts_with('…'));
    }

    /// The restored bubble needs the tool process: Start registers a
    /// resultless call, End fills the most recent match (name+round).
    #[test]
    fn test_pending_stream_tool_call_pairing() {
        let mut state = PendingStreamState::new("s".to_string(), "q".to_string());
        state.push_tool_call(serde_json::json!({
            "name": "shell", "id": "", "arguments": {"command": "ls"},
            "result": null, "round": 1,
        }));
        state.push_tool_call(serde_json::json!({
            "name": "shell", "id": "", "arguments": {"command": "pwd"},
            "result": null, "round": 2,
        }));
        // End for round 2's call must not clobber round 1's resultless one.
        state.complete_tool_call("shell", Some(2), &serde_json::json!({"exit_code": 0}), true);
        let calls = state.tool_calls.unwrap();
        assert!(calls[0]["result"].is_null());
        assert_eq!(calls[1]["result"]["exit_code"], 0);
        assert_eq!(calls[1]["success"], serde_json::Value::Bool(true));

        // Failure flags survive both plain-text errors and >8 KiB truncated results.
        let mut state_err = PendingStreamState::new("s2".to_string(), "q".to_string());
        state_err.push_tool_call(serde_json::json!({
            "name": "web_search", "id": "", "arguments": {}, "result": null, "round": 1,
        }));
        state_err.push_tool_call(serde_json::json!({
            "name": "shell", "id": "", "arguments": {}, "result": null, "round": 1,
        }));
        state_err.complete_tool_call(
            "web_search",
            Some(1),
            &serde_json::json!("Tool execution failed: timeout"),
            false,
        );
        let big_payload = format!("{{\"exit_code\":1,\"stderr\":\"{}\"}}", "x".repeat(9000));
        state_err.complete_tool_call(
            "shell",
            Some(1),
            &serde_json::Value::String(big_payload),
            false,
        );
        let err_calls = state_err.tool_calls.unwrap();
        assert_eq!(err_calls[0]["success"], serde_json::Value::Bool(false));
        assert_eq!(err_calls[1]["success"], serde_json::Value::Bool(false));
        assert!(
            err_calls[1]["result"]
                .as_str()
                .unwrap_or("")
                .contains("pending snapshot truncated at 8 KiB")
        );
    }

    /// Multi-round semantics: IntermediateEnd moves the round's text into
    /// round_contents and resets content — the restored bubble's final
    /// content must be the LAST round's, not a concatenation of all.
    #[test]
    fn test_pending_stream_round_rotation() {
        let mut state = PendingStreamState::new("s".to_string(), "q".to_string());
        state.update_content("第一轮旁白");
        state.rotate_round(1);
        state.update_content("最终回答");
        assert_eq!(state.content, "最终回答");
        let rounds = state.round_contents.unwrap();
        assert_eq!(rounds.get("1").unwrap().as_str().unwrap(), "第一轮旁白");
    }

    #[test]
    fn test_pending_stream_transient_discard_preserves_prior_round_thinking() {
        let mut state = PendingStreamState::new("s".to_string(), "q".to_string());
        state.update_thinking("round1-thought");
        state.update_content("round1-prose");
        state.rotate_round(1);
        state.update_thinking("round2-transient-thought");
        state.update_content("round2-transient-prose");
        state.discard_transient_content();
        assert!(state.content.is_empty());
        assert_eq!(state.thinking, "round1-thought");
    }

    #[test]
    fn test_pending_stream_transient_discard_preserves_tool_round_thinking() {
        let mut state = PendingStreamState::new("s".to_string(), "q".to_string());
        state.update_thinking("tool-round-thought");
        state.push_tool_call(serde_json::json!({"name": "shell", "round": 1}));
        state.update_content("transient-prose");
        state.discard_transient_content();
        assert!(state.content.is_empty());
        assert_eq!(state.thinking, "tool-round-thought");
    }

    #[test]
    fn test_pending_stream_touch_and_transitions_refresh_updated_at() {
        let mut state = PendingStreamState::new("s".to_string(), "q".to_string());
        state.updated_at = 100;
        state.touch();
        assert!(state.updated_at > 100);

        state.updated_at = 100;
        state.push_tool_call(serde_json::json!({"name": "shell", "id": "c1", "round": 1}));
        assert!(state.updated_at > 100);

        state.updated_at = 100;
        state.complete_tool_call_with_meta(
            "shell",
            Some(1),
            Some("c1"),
            Some(10),
            &serde_json::json!({"ok": true}),
            true,
        );
        assert!(state.updated_at > 100);

        state.updated_at = 100;
        state.rotate_round(1);
        assert!(state.updated_at > 100);

        state.updated_at = 100;
        state.discard_transient_content();
        assert!(state.updated_at > 100);
    }

    #[test]
    fn test_pending_stream_state_not_found() {
        let store = create_temp_store();

        // Non-existent session should return None
        let loaded = store.get_pending_stream("non-existent").unwrap();
        assert!(loaded.is_none());

        // Delete should succeed (no-op)
        store.delete_pending_stream("non-existent").unwrap();
    }

    #[test]
    fn test_get_all_pending_streams() {
        let store = create_temp_store();

        // Initially empty
        let all = store.get_all_pending_streams().unwrap();
        assert_eq!(all.len(), 0);

        // Add multiple pending streams
        let state1 = PendingStreamState::new("session-1".to_string(), "Message 1".to_string());
        let state2 = PendingStreamState::new("session-2".to_string(), "Message 2".to_string());
        let state3 = PendingStreamState::new("session-3".to_string(), "Message 3".to_string());

        store.save_pending_stream(&state1).unwrap();
        store.save_pending_stream(&state2).unwrap();
        store.save_pending_stream(&state3).unwrap();

        // Retrieve all
        let all = store.get_all_pending_streams().unwrap();
        assert_eq!(all.len(), 3);

        let session_ids: Vec<&str> = all.iter().map(|s| s.session_id.as_str()).collect();
        assert!(session_ids.contains(&"session-1"));
        assert!(session_ids.contains(&"session-2"));
        assert!(session_ids.contains(&"session-3"));
    }

    #[test]
    fn test_cleanup_stale_pending_streams() {
        let store = create_temp_store();

        // Create a stale stream state (manually set old timestamp)
        let mut stale_state =
            PendingStreamState::new("stale-session".to_string(), "Old".to_string());
        stale_state.updated_at = chrono::Utc::now().timestamp() - 700; // 11.6 minutes ago
        store.save_pending_stream(&stale_state).unwrap();

        // Create a fresh stream state
        let fresh_state = PendingStreamState::new("fresh-session".to_string(), "New".to_string());
        store.save_pending_stream(&fresh_state).unwrap();

        // Cleanup should remove the stale one
        let cleaned = store.cleanup_stale_pending_streams().unwrap();
        assert_eq!(cleaned, 1);

        // Verify stale is gone, fresh remains
        let stale = store.get_pending_stream("stale-session").unwrap();
        assert!(stale.is_none());

        let fresh = store.get_pending_stream("fresh-session").unwrap();
        assert!(fresh.is_some());
    }

    #[test]
    fn test_session_message_with_images() {
        let store = create_temp_store();

        // Create message with images
        let images = vec![
            SessionMessageImage {
                data: "data:image/png;base64,iVBORw0KG...".to_string(),
                mime_type: Some("image/png".to_string()),
                caption: None,
            },
            SessionMessageImage {
                data: "data:image/jpeg;base64,/9j/4AAQ...".to_string(),
                mime_type: Some("image/jpeg".to_string()),
                caption: None,
            },
        ];

        let msg = SessionMessage::user_with_images("Look at these images", images);
        store.save_session_id("test-session").unwrap();
        store.append_message("test-session", &msg).unwrap();

        // Retrieve and verify
        let loaded = store.load_history("test-session").unwrap();
        assert_eq!(loaded.len(), 1);
        assert_eq!(loaded[0].content, "Look at these images");
        assert!(loaded[0].images.is_some());
        let images = loaded[0].images.as_ref().unwrap();
        assert_eq!(images.len(), 2);
        assert_eq!(images[0].mime_type, Some("image/png".to_string()));
        assert_eq!(images[1].mime_type, Some("image/jpeg".to_string()));
    }

    #[test]
    fn test_tool_message() {
        let store = create_temp_store();

        // Create tool message
        let msg = SessionMessage::tool("call_123", "Tool execution result");
        store.save_session_id("test-session").unwrap();
        store.append_message("test-session", &msg).unwrap();

        // Retrieve and verify
        let loaded = store.load_history("test-session").unwrap();
        assert_eq!(loaded.len(), 1);
        assert_eq!(loaded[0].role, "tool");
        assert_eq!(loaded[0].tool_call_id, Some("call_123".to_string()));
        assert_eq!(loaded[0].content, "Tool execution result");
    }

    #[test]
    fn test_system_message() {
        let store = create_temp_store();

        // Create system message
        let msg = SessionMessage::system("You are a helpful assistant");
        store.save_session_id("test-session").unwrap();
        store.append_message("test-session", &msg).unwrap();

        // Retrieve and verify
        let loaded = store.load_history("test-session").unwrap();
        assert_eq!(loaded.len(), 1);
        assert_eq!(loaded[0].role, "system");
        assert_eq!(loaded[0].content, "You are a helpful assistant");
    }

    #[tokio::test]
    async fn test_concurrent_session_access() {
        let store = create_temp_store();

        // Create session
        store.save_session_id("test-session").unwrap();

        // Spawn multiple tasks that append messages concurrently
        let store_clone = store.clone();
        let handle1 = tokio::spawn(async move {
            for i in 0..5 {
                store_clone
                    .append_message("test-session", &SessionMessage::user(format!("Msg1-{}", i)))
                    .unwrap();
            }
        });

        let store_clone = store.clone();
        let handle2 = tokio::spawn(async move {
            for i in 0..5 {
                store_clone
                    .append_message(
                        "test-session",
                        &SessionMessage::assistant(format!("Msg2-{}", i)),
                    )
                    .unwrap();
            }
        });

        let store_clone = store.clone();
        let handle3 = tokio::spawn(async move {
            for i in 0..5 {
                store_clone
                    .append_message("test-session", &SessionMessage::user(format!("Msg3-{}", i)))
                    .unwrap();
            }
        });

        // Wait for all tasks to complete
        let results = tokio::join!(handle1, handle2, handle3);
        assert!(results.0.is_ok());
        assert!(results.1.is_ok());
        assert!(results.2.is_ok());

        // Verify all messages were saved
        let loaded = store.load_history("test-session").unwrap();
        assert_eq!(loaded.len(), 15);

        // Verify message count
        let count = store.message_count("test-session").unwrap();
        assert_eq!(count, 15);
    }

    #[tokio::test]
    async fn test_concurrent_different_sessions() {
        let store = create_temp_store();

        let store_clone = store.clone();
        let handle1 = tokio::spawn(async move {
            for i in 0..3 {
                let session_id = format!("session-1-{}", i);
                store_clone.save_session_id(&session_id).unwrap();
                store_clone
                    .append_message(&session_id, &SessionMessage::user(format!("Msg {}", i)))
                    .unwrap();
            }
        });

        let store_clone = store.clone();
        let handle2 = tokio::spawn(async move {
            for i in 0..3 {
                let session_id = format!("session-2-{}", i);
                store_clone.save_session_id(&session_id).unwrap();
                store_clone
                    .append_message(&session_id, &SessionMessage::user(format!("Msg {}", i)))
                    .unwrap();
            }
        });

        // Wait for completion
        let results = tokio::join!(handle1, handle2);
        assert!(results.0.is_ok());
        assert!(results.1.is_ok());

        // Verify all sessions exist
        let sessions = store.list_sessions().unwrap();
        assert_eq!(sessions.len(), 6);

        // Verify each session has its messages
        for session_id in sessions {
            let loaded = store.load_history(&session_id).unwrap();
            assert_eq!(loaded.len(), 1);
        }
    }

    #[test]
    fn test_session_metadata_default_values() {
        let store = create_temp_store();

        // Save session
        store.save_session_id("test-session").unwrap();

        // Get metadata without setting it first
        let meta = store.get_session_metadata("test-session").unwrap();

        // Should have default values
        assert!(meta.title.is_none());
        assert!(meta.memory_enabled); // defaults to true
        assert!(meta.conversation_summary.is_none());
        assert!(meta.summary_up_to_index.is_none());
    }

    #[test]
    fn test_duplicate_session_id() {
        let store = create_temp_store();

        // Save session twice with same ID
        store.save_session_id("test-session").unwrap();
        store.save_session_id("test-session").unwrap();

        // Should only have one session
        let sessions = store.list_sessions().unwrap();
        assert_eq!(sessions.len(), 1);

        // Session should exist
        assert!(store.session_exists("test-session").unwrap());

        // Save messages and verify
        store
            .save_history("test-session", &[SessionMessage::user("Test")])
            .unwrap();
        let loaded = store.load_history("test-session").unwrap();
        assert_eq!(loaded.len(), 1);
    }

    #[test]
    fn test_large_message_history() {
        let store = create_temp_store();

        // Save session
        store.save_session_id("test-session").unwrap();

        // Add many messages (100 messages)
        let messages: Vec<SessionMessage> = (0..100)
            .map(|i| {
                SessionMessage::user(format!("This is message number {} with some content", i))
                    .with_thinking(format!("Thinking about message {}", i))
            })
            .collect();

        store.save_history("test-session", &messages).unwrap();

        // Verify all messages are saved
        let loaded = store.load_history("test-session").unwrap();
        assert_eq!(loaded.len(), 100);

        // Verify message count
        let count = store.message_count("test-session").unwrap();
        assert_eq!(count, 100);

        // Verify first and last messages
        assert_eq!(
            loaded[0].content,
            "This is message number 0 with some content"
        );
        assert_eq!(
            loaded[99].content,
            "This is message number 99 with some content"
        );
        assert_eq!(
            loaded[0].thinking,
            Some("Thinking about message 0".to_string())
        );
        assert_eq!(
            loaded[99].thinking,
            Some("Thinking about message 99".to_string())
        );
    }

    #[test]
    fn test_save_history_updates_timestamp() {
        let store = create_temp_store();

        // Save session
        store.save_session_id("test-session").unwrap();

        // Get initial timestamp
        let timestamp1 = store
            .get_session_timestamp("test-session")
            .unwrap()
            .unwrap();

        // Wait a bit and save again
        std::thread::sleep(std::time::Duration::from_millis(10));
        store.save_session_id("test-session").unwrap();

        // Get updated timestamp
        let timestamp2 = store
            .get_session_timestamp("test-session")
            .unwrap()
            .unwrap();

        // Timestamp should be updated
        assert!(timestamp2 >= timestamp1);
    }

    #[test]
    fn test_pending_stream_state_default_values() {
        let state = PendingStreamState::new("test-session".to_string(), "Hello".to_string());

        // Check default values
        assert_eq!(state.session_id, "test-session");
        assert_eq!(state.user_message, "Hello");
        assert!(state.content.is_empty());
        assert!(state.thinking.is_empty());
        assert!(matches!(state.stage, StreamStage::Waiting));
        assert!(state.tool_calls.is_none());

        // Elapsed time should be small
        let elapsed = state.elapsed_secs();
        assert!((0..2).contains(&elapsed));

        // Should not be stale
        assert!(!state.is_stale());
    }

    #[test]
    fn test_pending_stream_state_stage_transitions() {
        let mut state = PendingStreamState::new("test".to_string(), "Msg".to_string());

        // Initial stage
        assert!(matches!(state.stage, StreamStage::Waiting));

        // Transition to thinking
        state.update_thinking("Thinking...");
        assert!(matches!(state.stage, StreamStage::Thinking));

        // Transition to generating
        state.set_stage(StreamStage::Generating);
        assert!(matches!(state.stage, StreamStage::Generating));

        // Transition to tool execution
        state.tool_calls = Some(vec![serde_json::json!({"name": "test"})]);
        state.set_stage(StreamStage::ToolExecution);
        assert!(matches!(state.stage, StreamStage::ToolExecution));

        // Transition to complete
        state.set_stage(StreamStage::Complete);
        assert!(matches!(state.stage, StreamStage::Complete));
    }

    #[test]
    fn test_cleanup_stale_pending_streams_empty() {
        let store = create_temp_store();

        // Cleanup on empty database should return 0
        let cleaned = store.cleanup_stale_pending_streams().unwrap();
        assert_eq!(cleaned, 0);
    }
}

#[cfg(test)]
mod retention_tests {
    use super::*;

    fn scratch(tag: &str) -> std::path::PathBuf {
        let dir =
            std::env::temp_dir().join(format!("nm-session-retention-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn seed(store: &SessionStore, id: &str, age_secs: i64) {
        store.save_session_id(id).unwrap();
        store
            .save_history(id, &[SessionMessage::user("hello")])
            .unwrap();
        // Overwrite the stamp with an artificial LAST-ACTIVITY age. History
        // writes refresh the stamp (activity semantics — see save_history),
        // so the overwrite must come AFTER the write to simulate a session
        // whose last message landed N seconds ago.
        let old_ts = chrono::Utc::now().timestamp() - age_secs;
        let write_txn = store.db.begin_write().unwrap();
        {
            let mut table = write_txn.open_table(SESSIONS_TABLE).unwrap();
            table.insert(id, old_ts).unwrap();
        }
        write_txn.commit().unwrap();
    }

    #[test]
    fn cleanup_removes_only_expired_sessions() {
        let dir = scratch("expired");
        let store = SessionStore::open_isolated(dir.join("sessions.redb")).unwrap();

        seed(&store, "ancient", 100 * 24 * 3600); // 100 days old
        seed(&store, "fresh", 60); // one minute old

        let removed = store.cleanup_old_sessions(30 * 24 * 3600).unwrap(); // 30-day window
        assert_eq!(removed, 1);
        assert!(!store.session_exists("ancient").unwrap());
        assert!(store.session_exists("fresh").unwrap());
        // history went with the session
        assert!(store.load_history("ancient").unwrap().is_empty());
        assert_eq!(store.load_history("fresh").unwrap().len(), 1);

        // Idempotent second pass
        assert_eq!(store.cleanup_old_sessions(30 * 24 * 3600).unwrap(), 0);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A history write REFRESHES the session's recency stamp: list_sessions
    /// sorts by it and the chat-summary worker picks "recent sessions" from
    /// it, so the stamp must mean last ACTIVITY, not creation (the
    /// creation-only stamp starved long-lived active sessions of
    /// summarization forever).
    #[test]
    fn history_write_refreshes_recency_stamp() {
        let dir = scratch("touch");
        let store = SessionStore::open_isolated(dir.join("sessions.redb")).unwrap();

        store.save_session_id("s").unwrap();
        // Age the stamp artificially: a session whose last activity was
        // 90 days ago.
        let old_ts = chrono::Utc::now().timestamp() - 90 * 24 * 3600;
        let write_txn = store.db.begin_write().unwrap();
        {
            let mut table = write_txn.open_table(SESSIONS_TABLE).unwrap();
            table.insert("s", old_ts).unwrap();
        }
        write_txn.commit().unwrap();

        // One incremental append — any history write counts — must bring the
        // session back inside the retention window.
        store
            .append_message("s", &SessionMessage::user("still alive"))
            .unwrap();

        assert_eq!(
            store.cleanup_old_sessions(30 * 24 * 3600).unwrap(),
            0,
            "an active session must not be reaped as old"
        );
        assert!(store.session_exists("s").unwrap());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn cleanup_keeps_sessions_without_timestamp() {
        let dir = scratch("undated");
        let store = SessionStore::open_isolated(dir.join("sessions.redb")).unwrap();
        store.save_session_id("undated").unwrap();
        // remove its timestamp entirely
        let write_txn = store.db.begin_write().unwrap();
        {
            let mut table = write_txn.open_table(SESSIONS_TABLE).unwrap();
            table.remove("undated").unwrap();
        }
        write_txn.commit().unwrap();
        // list_sessions comes from the sessions table — undated is now
        // invisible to listing, so cleanup cannot touch it (safe by design).
        assert_eq!(store.cleanup_old_sessions(1).unwrap(), 0);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// `list_sessions` orders by the session stamp, newest first. The old
    /// implementation returned redb's key order — with UUID session IDs that
    /// is a random-but-fixed permutation, so the chat-summary background job's
    /// "take 5 recent sessions" kept summarizing the same arbitrary subset
    /// forever (UUIDs that happen to sort first), never picking up new ones.
    #[test]
    fn list_sessions_orders_by_recency_not_key_order() {
        let dir = scratch("recency");
        let store = SessionStore::open_isolated(dir.join("sessions.redb")).unwrap();

        seed(&store, "aaa-created-first", 500);
        seed(&store, "zzz-created-last", 50);
        seed(&store, "mmm-created-middle", 250);

        let listed = store.list_sessions().unwrap();
        assert_eq!(
            listed,
            vec![
                "zzz-created-last".to_string(),
                "mmm-created-middle".to_string(),
                "aaa-created-first".to_string()
            ],
            "newest stamp must come first regardless of key order"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn persisted_operation_records_roundtrip_filter_and_order() {
        let dir = scratch("op-index");
        let db_path = dir.join("sessions.redb");
        {
            let store = SessionStore::open_isolated(&db_path).unwrap();
            store
                .upsert_operation_record(&PersistedOperationRecord {
                    operation_id: "op-1".into(),
                    session_id: "sess-a".into(),
                    domain: Some("device".into()),
                    action: Some("control".into()),
                    tool_name: "shell".into(),
                    target: Some("device_a".into()),
                    status: "succeeded".into(),
                    result_summary: Some("adapter_accepted".into()),
                    error_summary: None,
                    evidence: vec!["delivery=adapter_accepted".into()],
                    origin_turn_id: 1,
                    created_at_ms: 1000,
                    updated_at_ms: 1100,
                })
                .unwrap();
            store
                .upsert_operation_record(&PersistedOperationRecord {
                    operation_id: "op-2".into(),
                    session_id: "sess-b".into(),
                    domain: Some("rule".into()),
                    action: Some("create".into()),
                    tool_name: "shell".into(),
                    target: Some("rule_1".into()),
                    status: "failed".into(),
                    result_summary: None,
                    error_summary: Some("offline".into()),
                    evidence: vec![],
                    origin_turn_id: 2,
                    created_at_ms: 2000,
                    updated_at_ms: 2500,
                })
                .unwrap();
        }
        // Reopen to prove redb persistence.
        let reopened = SessionStore::open_isolated(&db_path).unwrap();
        let got = reopened.get_operation_record("op-1").unwrap().unwrap();
        assert_eq!(got.status, "succeeded");
        assert!(got.is_terminal());
        assert_eq!(got.target.as_deref(), Some("device_a"));

        let all = reopened.list_operation_records(None, None, 10).unwrap();
        assert_eq!(all.len(), 2);
        assert_eq!(all[0].operation_id, "op-2");
        assert_eq!(all[1].operation_id, "op-1");

        let only_failed = reopened
            .list_operation_records(None, Some("failed"), 10)
            .unwrap();
        assert_eq!(only_failed.len(), 1);
        assert_eq!(only_failed[0].operation_id, "op-2");

        let only_sess_a = reopened
            .list_operation_records(Some("sess-a"), None, 10)
            .unwrap();
        assert_eq!(only_sess_a.len(), 1);
        assert_eq!(only_sess_a[0].operation_id, "op-1");

        let _ = std::fs::remove_dir_all(&dir);
    }
}

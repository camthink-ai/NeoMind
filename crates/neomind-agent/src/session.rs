//! Session manager for multiple agent sessions with persistence.

use std::collections::HashMap;
use std::pin::Pin;
use std::sync::Arc;

use futures::{Stream, StreamExt};
use tokio::sync::RwLock;
use uuid::Uuid;

/// Drop-safe mid-clear mark: removes `session_id` from `clearing_sessions` on
/// Drop so a cancelled/panicked `clear_history` Future cannot leave the
/// session permanently refusing new turns.
struct ClearingGuard {
    clearing_sessions: Arc<std::sync::Mutex<HashMap<String, ()>>>,
    session_id: String,
}

impl ClearingGuard {
    /// Atomically acquire the clearing mark iff no compaction is active.
    ///
    /// Lock order is fixed (`compacting_sessions` → `clearing_sessions`) across
    /// both guards so concurrent clear/compact callers cannot deadlock or pass
    /// each other's checks.
    fn try_arm(
        clearing_sessions: Arc<std::sync::Mutex<HashMap<String, ()>>>,
        compacting_sessions: &Arc<
            std::sync::Mutex<HashMap<String, tokio::sync::watch::Sender<bool>>>,
        >,
        session_id: &str,
    ) -> Option<Self> {
        let compacting = compacting_sessions
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if compacting.contains_key(session_id) {
            return None;
        }
        clearing_sessions
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(session_id.to_string(), ());
        Some(Self {
            clearing_sessions,
            session_id: session_id.to_string(),
        })
    }
}

impl Drop for ClearingGuard {
    fn drop(&mut self) {
        self.clearing_sessions
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&self.session_id);
    }
}

/// Drop-safe mid-compaction lock: prevents overlapping auto/manual compactions
/// and concurrent chat/clear requests while a session's summary is updating.
pub struct CompactingGuard {
    compacting_sessions: Arc<std::sync::Mutex<HashMap<String, tokio::sync::watch::Sender<bool>>>>,
    session_id: String,
}

impl CompactingGuard {
    fn try_arm(
        compacting_sessions: &Arc<
            std::sync::Mutex<HashMap<String, tokio::sync::watch::Sender<bool>>>,
        >,
        clearing_sessions: &Arc<std::sync::Mutex<HashMap<String, ()>>>,
        session_id: &str,
    ) -> Option<Self> {
        // Same lock order (`compacting_sessions` → `clearing_sessions`) as `ClearingGuard::try_arm`.
        let mut map = compacting_sessions
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let clearing = clearing_sessions
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .contains_key(session_id);
        if clearing || map.contains_key(session_id) {
            return None;
        }
        let (tx, _rx) = tokio::sync::watch::channel(false);
        map.insert(session_id.to_string(), tx);
        Some(Self {
            compacting_sessions: compacting_sessions.clone(),
            session_id: session_id.to_string(),
        })
    }
}

impl Drop for CompactingGuard {
    fn drop(&mut self) {
        let tx = self
            .compacting_sessions
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&self.session_id);
        if let Some(tx) = tx {
            let _ = tx.send(true);
        }
    }
}

/// Optional barriers used only by session persist/clear race tests.
///
/// Kept on [`SessionManager`] (not process globals) so parallel `cargo test`
/// workers cannot steal each other's pauses.
#[derive(Default)]
struct PersistClearHooks {
    /// After persist snapshots messages/gen, before `history_io`.
    persist_after_snapshot: std::sync::Mutex<Option<PersistClearPause>>,
    /// After clearing mark is armed, before durable clear IO.
    clear_after_mark: std::sync::Mutex<Option<PersistClearPause>>,
    /// Test hook: next turn-start save returns Storage error (MessageReceived reject).
    fail_next_turn_start_save: std::sync::atomic::AtomicBool,
}

struct PersistClearPause {
    entered: Arc<tokio::sync::Notify>,
    resume: Arc<tokio::sync::Notify>,
}

impl PersistClearHooks {
    #[cfg(test)]
    fn arm_fail_next_turn_start_save(&self) {
        self.fail_next_turn_start_save
            .store(true, std::sync::atomic::Ordering::SeqCst);
    }

    fn take_fail_next_turn_start_save(&self) -> bool {
        self.fail_next_turn_start_save
            .swap(false, std::sync::atomic::Ordering::SeqCst)
    }

    #[cfg(test)]
    fn install_persist_pause(&self) -> (Arc<tokio::sync::Notify>, Arc<tokio::sync::Notify>) {
        let entered = Arc::new(tokio::sync::Notify::new());
        let resume = Arc::new(tokio::sync::Notify::new());
        *self
            .persist_after_snapshot
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = Some(PersistClearPause {
            entered: entered.clone(),
            resume: resume.clone(),
        });
        (entered, resume)
    }

    #[cfg(test)]
    fn install_clear_hold(&self) -> (Arc<tokio::sync::Notify>, Arc<tokio::sync::Notify>) {
        let entered = Arc::new(tokio::sync::Notify::new());
        let resume = Arc::new(tokio::sync::Notify::new());
        *self
            .clear_after_mark
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = Some(PersistClearPause {
            entered: entered.clone(),
            resume: resume.clone(),
        });
        (entered, resume)
    }

    async fn yield_after_persist_snapshot(&self) {
        let pause = self
            .persist_after_snapshot
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take();
        if let Some(p) = pause {
            p.entered.notify_one();
            p.resume.notified().await;
        }
    }

    async fn yield_after_clear_mark(&self) {
        let hold = self
            .clear_after_mark
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take();
        if let Some(h) = hold {
            h.entered.notify_one();
            h.resume.notified().await;
        }
    }
}

use crate::llm::{BackendRequestDefaults, LlmInterface};

use neomind_storage::SessionStore;

use super::agent::{Agent, AgentConfig, AgentEvent, AgentMessage, LlmBackend};
use super::error::{NeoMindError, Result};

// Re-export instance manager for convenience
pub use crate::llm_backends::{
    BackendTypeDefinition, LlmBackendInstanceManager, get_instance_manager,
};

use neomind_storage::LlmBackendInstance;

#[derive(Clone)]
struct SessionBackend {
    runtime: LlmBackend,
    defaults: Option<BackendRequestDefaults>,
}

/// Optional overrides applied on top of `SessionManager::default_config` when
/// creating a new session. All fields are `Option<...>`; `None` means "inherit
/// the default". Used by callers (e.g. the `chat_session_open` capability, the
/// WS chat auto-create path) that need to customize a session at creation time
/// — most notably to inject a `system_prompt` for the voice-assistant without
/// polluting every user message via `pageContext`.
///
/// Only applied to **newly-created** sessions. Existing sessions (reused via
/// `get_or_create_session` with a known id) keep their original config; the
/// override is silently ignored for them.
#[derive(Debug, Clone, Default)]
pub struct CreateSessionOptions {
    /// Override the agent's system prompt.
    pub system_prompt: Option<String>,
    /// Append to the agent's system prompt (keeps the platform default as
    /// the base). Ignored when `system_prompt` is also set — an explicit
    /// full override wins.
    pub system_prompt_suffix: Option<String>,
    /// Override the LLM sampling temperature.
    pub temperature: Option<f32>,
    /// Override the model identifier (e.g. "qwen3:1.7b").
    pub model: Option<String>,
    /// Enable or disable tool calling.
    pub enable_tools: Option<bool>,
    /// Restrict the session to these tools (empty/absent = all tools).
    /// The user-interaction tools are always kept regardless.
    pub allowed_tools: Vec<String>,
}

/// Ephemeral per-turn runtime overrides applied before streaming begins and
/// restored on completion, setup error, or early stream drop.
#[derive(Debug, Clone, Default)]
pub struct TurnOverrides {
    /// Additional instructions appended to the session's system prompt suffix
    /// for this turn only (e.g. concise spoken voice reply rules).
    pub system_prompt_suffix: Option<String>,
    /// Override thinking/reasoning mode for this turn only (e.g. `Some(false)`
    /// for low-latency voice turns on reasoning models).
    pub enable_thinking: Option<bool>,
    /// Optional per-turn upper cap on per-round reasoning tokens (e.g. `Some(256)`
    /// for bounded-thinking voice turns so small reasoning models retain tool
    /// routing without multi-second thinking delays).
    pub reasoning_budget: Option<i32>,
    /// Optional per-turn backend ID override (routed through
    /// `configure_agent_by_backend_id` after acquiring the session busy lock).
    /// Temporarily applied for this turn only and restored on completion,
    /// setup error, or early stream drop.
    pub backend_id: Option<String>,
    /// Optional per-turn upper cap on output tokens (`GenerationParams.max_tokens`).
    pub max_tokens: Option<usize>,
    /// Optional per-turn override for the maximum ReAct tool rounds.
    pub max_tool_iterations: Option<usize>,
    /// Optional per-turn override for the wall-clock turn timeout in seconds.
    pub turn_wall_clock_budget_secs: Option<u64>,
    /// Optional per-turn flag to skip the semantic stop gate classifier LLM call.
    pub skip_semantic_stop_gate: Option<bool>,
}

struct TurnOverridesRestoreGuard {
    agent: Arc<Agent>,
    prev_suffix: Option<Option<String>>,
    prev_thinking: Option<Option<bool>>,
    prev_reasoning_budget: Option<Option<i32>>,
    prev_max_tokens: Option<Option<usize>>,
    prev_backend_binding: Option<crate::llm::LlmBackendBindingSnapshot>,
    restored: bool,
}

impl TurnOverridesRestoreGuard {
    async fn restore(&mut self) {
        if self.restored {
            return;
        }
        self.restored = true;
        if let Some(prev) = self.prev_suffix.take() {
            self.agent
                .llm_interface()
                .set_system_prompt_suffix(prev)
                .await;
        }
        if let Some(prev) = self.prev_thinking.take() {
            self.agent
                .llm_interface()
                .restore_thinking_enabled(prev)
                .await;
        }
        if let Some(prev) = self.prev_reasoning_budget.take() {
            self.agent
                .llm_interface()
                .set_reasoning_budget_cap(prev)
                .await;
        }
        if let Some(prev) = self.prev_max_tokens.take() {
            self.agent.llm_interface().set_max_tokens_cap(prev).await;
        }
        if let Some(prev) = self.prev_backend_binding.take() {
            self.agent
                .llm_interface()
                .restore_backend_binding(prev)
                .await;
        }
    }
}

impl Drop for TurnOverridesRestoreGuard {
    fn drop(&mut self) {
        if self.restored {
            return;
        }
        self.restored = true;
        let prev_suffix = self.prev_suffix.take();
        let prev_thinking = self.prev_thinking.take();
        let prev_reasoning_budget = self.prev_reasoning_budget.take();
        let prev_max_tokens = self.prev_max_tokens.take();
        let prev_backend_binding = self.prev_backend_binding.take();
        if prev_suffix.is_none()
            && prev_thinking.is_none()
            && prev_reasoning_budget.is_none()
            && prev_max_tokens.is_none()
            && prev_backend_binding.is_none()
        {
            return;
        }
        let agent = self.agent.clone();
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            handle.spawn(async move {
                if let Some(prev) = prev_suffix {
                    agent.llm_interface().set_system_prompt_suffix(prev).await;
                }
                if let Some(prev) = prev_thinking {
                    agent.llm_interface().restore_thinking_enabled(prev).await;
                }
                if let Some(prev) = prev_reasoning_budget {
                    agent.llm_interface().set_reasoning_budget_cap(prev).await;
                }
                if let Some(prev) = prev_max_tokens {
                    agent.llm_interface().set_max_tokens_cap(prev).await;
                }
                if let Some(prev) = prev_backend_binding {
                    agent.llm_interface().restore_backend_binding(prev).await;
                }
            });
        }
    }
}

/// Convert an LlmBackendInstance to LlmBackend enum for agent configuration.
/// Convert storage BackendCapabilities to core BackendCapabilities
fn convert_capabilities(
    storage_caps: &neomind_storage::BackendCapabilities,
) -> neomind_core::BackendCapabilities {
    neomind_core::BackendCapabilities {
        streaming: storage_caps.supports_streaming,
        multimodal: storage_caps.supports_multimodal,
        function_calling: storage_caps.supports_tools,
        thinking_display: storage_caps.supports_thinking,
        max_context: Some(storage_caps.max_context),
        multiple_models: false,
        modalities: Vec::new(),
        supports_images: storage_caps.supports_multimodal,
        reasoning: neomind_core::ReasoningCapabilities::default(),
    }
}

fn instance_to_llm_backend(instance: &LlmBackendInstance) -> Result<LlmBackend> {
    use neomind_storage::LlmBackendType;

    // Convert capabilities from storage type to core type
    let capabilities = Some(convert_capabilities(&instance.capabilities));

    Ok(match instance.backend_type {
        LlmBackendType::Ollama => LlmBackend::Ollama {
            endpoint: instance
                .endpoint
                .clone()
                .unwrap_or_else(|| "http://localhost:11434".to_string()),
            model: instance.model.clone(),
            capabilities,
        },
        LlmBackendType::LlamaCpp => LlmBackend::LlamaCpp {
            endpoint: instance
                .endpoint
                .clone()
                .unwrap_or_else(|| "http://127.0.0.1:8080".to_string()),
            model: instance.model.clone(),
            is_rknn3: instance.is_rknn3,
            capabilities,
        },
        LlmBackendType::OpenAi => LlmBackend::OpenAi {
            api_key: instance.api_key.clone().unwrap_or_default(),
            endpoint: instance
                .endpoint
                .clone()
                .unwrap_or_else(|| "https://api.openai.com/v1".to_string()),
            model: instance.model.clone(),
            capabilities,
        },
        LlmBackendType::Anthropic => LlmBackend::Anthropic {
            api_key: instance.api_key.clone().unwrap_or_default(),
            endpoint: instance
                .endpoint
                .clone()
                .unwrap_or_else(|| "https://api.anthropic.com/v1".to_string()),
            model: instance.model.clone(),
            capabilities,
        },
        LlmBackendType::Google => LlmBackend::Google {
            api_key: instance.api_key.clone().unwrap_or_default(),
            endpoint: instance
                .endpoint
                .clone()
                .unwrap_or_else(|| "https://generativelanguage.googleapis.com/v1beta".to_string()),
            model: instance.model.clone(),
            capabilities,
        },
        LlmBackendType::XAi => LlmBackend::XAi {
            api_key: instance.api_key.clone().unwrap_or_default(),
            endpoint: instance
                .endpoint
                .clone()
                .unwrap_or_else(|| "https://api.x.ai/v1".to_string()),
            model: instance.model.clone(),
            capabilities,
        },
        LlmBackendType::Qwen => LlmBackend::Qwen {
            api_key: instance.api_key.clone().unwrap_or_default(),
            endpoint: instance
                .endpoint
                .clone()
                .unwrap_or_else(|| "https://dashscope.aliyuncs.com/compatible-mode/v1".to_string()),
            model: instance.model.clone(),
            capabilities,
        },
        LlmBackendType::DeepSeek => LlmBackend::DeepSeek {
            api_key: instance.api_key.clone().unwrap_or_default(),
            endpoint: instance
                .endpoint
                .clone()
                .unwrap_or_else(|| "https://api.deepseek.com".to_string()),
            model: instance.model.clone(),
            capabilities,
        },
        LlmBackendType::GLM => LlmBackend::GLM {
            api_key: instance.api_key.clone().unwrap_or_default(),
            endpoint: instance
                .endpoint
                .clone()
                .unwrap_or_else(|| "https://open.bigmodel.cn/api/paas/v4".to_string()),
            model: instance.model.clone(),
            capabilities,
        },
        LlmBackendType::MiniMax => LlmBackend::MiniMax {
            api_key: instance.api_key.clone().unwrap_or_default(),
            endpoint: instance
                .endpoint
                .clone()
                .unwrap_or_else(|| "https://api.minimax.chat/v1".to_string()),
            model: instance.model.clone(),
            capabilities,
        },
    })
}

/// How many leading messages the session listing reads to find its preview.
/// A session opens with the user's request (after at most a system line).
const LISTING_PREVIEW_SCAN: usize = 8;

/// First user message of a history, trimmed to 50 characters.
fn listing_preview(messages: &[neomind_storage::SessionMessage]) -> Option<String> {
    let content = messages.iter().find(|m| m.role == "user")?.content.trim();
    Some(if content.chars().count() > 50 {
        format!("{}...", content.chars().take(50).collect::<String>())
    } else {
        content.to_string()
    })
}

/// Information about a session for listing.
#[derive(Debug, Clone, serde::Serialize)]
pub struct SessionInfo {
    /// Session ID
    #[serde(rename = "sessionId")]
    pub session_id: String,
    /// Creation timestamp
    #[serde(rename = "createdAt")]
    pub created_at: i64,
    /// Number of messages in the session
    #[serde(rename = "messageCount")]
    pub message_count: u32,
    /// User-defined title
    pub title: Option<String>,
    /// Preview of the first user message
    pub preview: Option<String>,
    /// Whether memory injection is enabled
    #[serde(rename = "memoryEnabled", default)]
    pub memory_enabled: bool,
}

/// Type alias for the cancel-sender map shared between manager and stream
/// wrappers. The `u64` is a per-registration identity token: removals are
/// owner-checked so a timed-out clear's zombie cleanup can never evict a
/// NEWER stream's registration (remove by identity, never by bare session
/// key — the same class of bug the stream-lease owner token fixed).
struct ActiveStreamEntry {
    token: u64,
    sender: tokio::sync::watch::Sender<bool>,
    is_auto_continue: bool,
    preempted: Arc<std::sync::atomic::AtomicBool>,
}

type CancelSenderMap = Arc<RwLock<HashMap<String, ActiveStreamEntry>>>;

/// Monotonic identity tokens for cancel-sender registrations.
static CANCEL_SENDER_TOKEN: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

/// RAII guard that ensures a registered cancel sender is removed from the
/// `cancel_senders` map when the stream wrapper is dropped — regardless of
/// whether the consumer fully drained the stream.
///
/// Without this guard, a client disconnect / downstream error that drops the
/// stream early would leak the sender entry, blocking future cancel attempts
/// and pinning memory until process exit.
///
/// `Drop` cannot await on `tokio::sync::RwLock`, so cleanup is dispatched to
/// a background task. This is cheap (cleanup runs once per session turn) and
/// avoids holding the runtime's worker threads.
pub struct CancelSenderGuard {
    senders: CancelSenderMap,
    cancel_notify: Arc<tokio::sync::Notify>,
    session_id: String,
    /// Registration identity captured at sign-up; `Drop` removes only when
    /// the map still holds THIS token.
    token: u64,
    /// Optional ephemeral turn-override restore guard owned here so early-drop
    /// cleanup strictly restores overrides BEFORE releasing the session lock.
    overrides_guard: Option<TurnOverridesRestoreGuard>,
    /// Captured runtime handle so `Drop` can spawn cleanup even outside an active
    /// runtime-context guard.
    runtime_handle: Option<tokio::runtime::Handle>,
    /// Set to true once the natural-end cleanup has run, so `Drop` doesn't
    /// double-spawn a redundant removal.
    cleaned_up: bool,
}

impl CancelSenderGuard {
    fn new(
        senders: CancelSenderMap,
        cancel_notify: Arc<tokio::sync::Notify>,
        session_id: String,
        token: u64,
    ) -> Self {
        Self {
            senders,
            cancel_notify,
            session_id,
            token,
            overrides_guard: None,
            runtime_handle: tokio::runtime::Handle::try_current().ok(),
            cleaned_up: false,
        }
    }

    fn attach_overrides_guard(&mut self, overrides_guard: TurnOverridesRestoreGuard) {
        self.overrides_guard = Some(overrides_guard);
    }

    fn overrides_guard_mut(&mut self) -> Option<&mut TurnOverridesRestoreGuard> {
        self.overrides_guard.as_mut()
    }

    async fn restore_overrides(&mut self) {
        if let Some(mut og) = self.overrides_guard.take() {
            let owns = self
                .senders
                .read()
                .await
                .get(&self.session_id)
                .is_some_and(|e| e.token == self.token);
            if owns {
                og.restore().await;
            } else {
                og.restored = true;
            }
        }
    }

    pub(crate) fn token(&self) -> u64 {
        self.token
    }

    /// Mark as cleaned up so `Drop` becomes a no-op. Callers that already
    /// performed the removal explicitly should invoke this before going out
    /// of scope.
    fn mark_cleaned_up(&mut self) {
        self.cleaned_up = true;
    }
}

impl Drop for CancelSenderGuard {
    fn drop(&mut self) {
        if self.cleaned_up {
            return;
        }
        let senders = self.senders.clone();
        let cancel_notify = self.cancel_notify.clone();
        let session_id = std::mem::take(&mut self.session_id);
        let token = self.token;
        let overrides_guard = self.overrides_guard.take();
        if let Some(handle) = self
            .runtime_handle
            .clone()
            .or_else(|| tokio::runtime::Handle::try_current().ok())
        {
            handle.spawn(async move {
                if let Some(mut og) = overrides_guard {
                    let owns = senders
                        .read()
                        .await
                        .get(&session_id)
                        .is_some_and(|e| e.token == token);
                    if owns {
                        og.restore().await;
                    } else {
                        og.restored = true;
                    }
                }
                SessionManager::remove_cancel_sender_if_token(
                    &senders,
                    Some(&cancel_notify),
                    &session_id,
                    token,
                )
                .await;
            });
        } else if let Some(mut og) = overrides_guard {
            og.restored = true;
        }
    }
}

/// Serializes first-claim ownership stamping (see
/// [`SessionManager::claim_session_owner`]): the read-check-write must be
/// atomic within this process. Process-wide rather than a manager field —
/// there is one session store per process, so there is one claim order.
static OWNER_CLAIM_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

pub struct SessionManager {
    /// Active sessions (in-memory cache)
    sessions: Arc<RwLock<HashMap<String, Arc<Agent>>>>,
    /// Message history for sessions
    session_messages: Arc<RwLock<HashMap<String, Vec<AgentMessage>>>>,
    /// Persistent storage for sessions
    store: Arc<SessionStore>,
    /// In-memory cache of session ownership (`session_id -> Option<owner>`).
    /// Eliminates per-WS-frame and N+1 list_sessions blocking redb reads on Tokio workers.
    session_owners: Arc<std::sync::RwLock<HashMap<String, Option<String>>>>,
    /// Default agent config
    default_config: AgentConfig,
    /// Default LLM backend (configured for new sessions)
    default_llm_backend: Arc<RwLock<Option<SessionBackend>>>,
    /// Tool registry for all sessions
    tool_registry: Arc<RwLock<Option<Arc<crate::toolkit::ToolRegistry>>>>,
    /// Skill registry for scenario-driven prompt injection
    skill_registry: crate::skills::SharedSkillRegistry,
    /// Cancel signal senders for active streaming sessions
    /// (session_id → active stream entry)
    cancel_senders: CancelSenderMap,
    /// Notifier woken whenever an active stream registration is removed.
    cancel_notify: Arc<tokio::sync::Notify>,
    /// Sessions mid-`clear_history`: new turns are refused until clear finishes
    /// (cancel + await stream → memory wipe → durable deletes).
    ///
    /// `std::sync::Mutex` (not tokio) so [`ClearingGuard`] can release the mark
    /// from `Drop` when a clear Future is cancelled mid-flight.
    clearing_sessions: Arc<std::sync::Mutex<HashMap<String, ()>>>,
    /// Sessions mid-compaction: serializes overlapping auto/manual summaries
    /// and blocks concurrent chat/clear mutations until summary persistence completes.
    compacting_sessions: Arc<std::sync::Mutex<HashMap<String, tokio::sync::watch::Sender<bool>>>>,
    /// Serializes durable history IO: `persist_history` (generation recheck →
    /// `save_history`) and `clear_history` (generation bump → store clear /
    /// ledger delete). Closes the generation-check → unlock → save race with
    /// clear without relying on a post-save undo that could wipe a newer turn.
    history_io: Arc<tokio::sync::Mutex<()>>,
    /// Per-manager test barriers for persist/clear interleave + mid-cancel
    /// coverage (production paths leave these empty).
    persist_clear_hooks: Arc<PersistClearHooks>,
    /// Per-session event subscribers. ChatSessionCapabilityProvider
    /// registers one mpsc::Sender per session-stream subscription. Each
    /// AgentEvent yielded by `process_message_events` is teed (best-effort,
    /// `try_send`) to all subscribers of the session. Voice-assistant and
    /// other low-latency consumers use this to skip the EventBus hop; the
    /// EventBus path remains as a fallback for ordinary ChatStream callers.
    ///
    /// Typically 0 or 1 subscribers per session; fan-out is a future
    /// extension. A slow subscriber that fills its channel just drops events
    /// (deliberate: voice workloads should never accumulate backlog).
    event_subscribers: Arc<RwLock<HashMap<String, Vec<tokio::sync::mpsc::Sender<AgentEvent>>>>>,
    /// Shared session-scoped background shell task manager.
    task_manager: Arc<crate::toolkit::shell::SessionTaskManager>,
}

// ---------------------------------------------------------------------------
// Memory-extraction output parsing (pure — unit-tested without an LLM)
// ---------------------------------------------------------------------------

/// Strip one round of tag-separator junk from the front of a fact.
///
/// Separators `:` `：` `-` strip freely (no word boundary); the template word
/// `fact` strips ONLY as a standalone word — followed by whitespace, a
/// colon, or end (a bare `strip_prefix("fact")` mangled real facts
/// ("factory line 3" → "ory line 3"), and treating a following `-` as a
/// separator ate the word "fact-checking"). Both caught in review,
/// 2026-10-14.
fn strip_leading_separators(f: &str) -> String {
    let mut s = f.trim().to_string();
    loop {
        let before = s.clone();
        for sep in [":", "：", "-"] {
            if let Some(stripped) = s.strip_prefix(sep) {
                s = stripped.to_string();
            }
        }
        if let Some(rest) = s.strip_prefix("fact") {
            let standalone = rest.is_empty()
                || rest.starts_with(|c: char| c.is_whitespace() || c == ':' || c == '：');
            if standalone {
                s = rest.to_string();
            }
        }
        s = s.trim().to_string();
        if s == before {
            break;
        }
    }
    s
}

/// Case-insensitive tagged-bullet match: accepts `- [user]: x`,
/// `- [User] x`, `- [USER] fact x`. `rest` is one trimmed output line.
fn strip_tag(line: &str, tag: &str) -> Option<String> {
    let raw = line
        .strip_prefix("- ")
        .or_else(|| line.strip_prefix("• "))?;
    // Boundary-safe: `raw[..tag.len()]` PANICS when the tag length lands
    // inside a multibyte char — any unlabeled Chinese bullet line hit this
    // ("- [knowledge]" is 11 bytes = mid-4th-CJK-char), killing the whole
    // extraction task and losing every fact that turn. `get` returns None
    // on a non-boundary → the line is simply not a tagged fact.
    if raw.len() < tag.len()
        || !raw
            .get(..tag.len())
            .is_some_and(|prefix| prefix.eq_ignore_ascii_case(tag))
    {
        return None;
    }
    Some(strip_leading_separators(&raw[tag.len()..]))
}

/// Quality gate: 2B-class models pad extraction output with meta chatter
/// about the ASSISTANT itself and degenerate fragments — neither is a
/// durable fact, and both pollute KNOWLEDGE.md semantically (exact-text
/// dedup cannot catch reworded repeats of the same observation).
fn is_junk_fact(f: &str) -> bool {
    const META_OPENERS: [&str; 9] = [
        "the assistant",
        "assistant can",
        "assistant mentions",
        "assistant provides",
        "assistant includes",
        "assistant needs",
        "assistant offers",
        "the model",
        "the ai",
    ];
    let lowered = f.to_lowercase();
    // The <6 gate targets English filler ("ok", "yes"); CJK carries ~3x
    // the information per char, so a 2-char Chinese fact ("住沪") is real —
    // CJK floor is 2, non-CJK stays 6. Single-char CJK ("好") is still
    // interjection noise.
    let has_cjk = f.chars().any(|c| ('\u{4E00}'..='\u{9FFF}').contains(&c));
    let floor = if has_cjk { 2 } else { 6 };
    f.chars().count() < floor || META_OPENERS.iter().any(|p| lowered.starts_with(p))
}

/// Parse extraction LLM output into (user, knowledge) fact lists. Lines that
/// are not tagged bullets, or whose content fails the quality gate, are
/// dropped.
fn parse_extracted_facts(text: &str) -> (Vec<String>, Vec<String>) {
    let mut user = Vec::new();
    let mut knowledge = Vec::new();
    for line in text.lines() {
        let line = line.trim();
        if let Some(f) = strip_tag(line, "[user]") {
            if !is_junk_fact(&f) {
                user.push(f);
            }
        } else if let Some(f) = strip_tag(line, "[knowledge]")
            && !is_junk_fact(&f)
        {
            knowledge.push(f);
        }
    }
    (user, knowledge)
}

/// Result of companion image delegation for a text-only primary.
struct ImageDelegation {
    /// One-shot prompt for the current LLM turn (includes captions + paths).
    prompt: String,
    /// Per-image captions in upload order (persisted onto history images).
    captions: Vec<String>,
    /// Durable `/api/images/…` paths in upload order (when persistence succeeded).
    paths: Vec<Option<String>>,
}

fn is_decision_only_companion(inst: &neomind_storage::LlmBackendInstance) -> bool {
    inst.capabilities.is_decision_only() || inst.id.starts_with("builtin-decision-")
}

fn companion_priority(inst: &neomind_storage::LlmBackendInstance) -> u8 {
    if inst.id.starts_with("builtin-vlm-") {
        0
    } else if matches!(
        inst.capabilities.multimodal_source.as_deref(),
        Some("runtime_api" | "registry" | "user_override")
    ) {
        1
    } else {
        2
    }
}

#[cfg(test)]
fn select_companion_instance(
    manager: &crate::llm_backends::LlmBackendInstanceManager,
) -> Option<neomind_storage::LlmBackendInstance> {
    select_companion_candidates(manager).into_iter().next()
}

fn select_companion_candidates(
    manager: &crate::llm_backends::LlmBackendInstanceManager,
) -> Vec<neomind_storage::LlmBackendInstance> {
    let active_id = manager.get_active_instance().map(|i| i.id);
    let mut candidates: Vec<_> = manager
        .list_instances()
        .into_iter()
        .filter(|i| {
            i.capabilities.supports_multimodal
                && !is_decision_only_companion(i)
                && Some(&i.id) != active_id.as_ref()
        })
        .collect();
    candidates.sort_by_key(|i| (companion_priority(i), i.id.clone()));
    candidates
}

async fn delegate_images_to_companion(message: &str, images: &[String]) -> Option<ImageDelegation> {
    if let Ok(v) = std::env::var("NEOMIND_BUILTIN_VLM_DELEGATE")
        && v.trim().eq_ignore_ascii_case("off")
    {
        return None;
    }
    let manager = get_instance_manager().ok()?;
    let candidates = select_companion_candidates(&manager);
    if candidates.is_empty() {
        return None;
    }

    use neomind_core::llm::backend::{GenerationParams, LlmInput, ThinkingEffort};
    use neomind_core::message::{Content, ContentPart, Message, MessageRole};

    const MAX_COMPANION_IMAGE_BYTES: usize = 20 * 1024 * 1024;
    const COMPANION_IMAGE_MAX_DIM: u32 = 1280;

    let images_dir = neomind_core::paths::images_dir();
    let images_data_dir = neomind_core::paths::data_dir();
    let mut paths = Vec::with_capacity(images.len());
    let mut encoded_images: Vec<(String, String)> = Vec::with_capacity(images.len());
    for img in images {
        let raw_input = img.trim().to_string();
        let persist_dir = images_dir.clone();
        let data_dir = images_data_dir.clone();
        let prepared =
            tokio::task::spawn_blocking(move || -> Option<(String, String, Option<String>)> {
                let (bytes, orig_mime, path) = if raw_input.starts_with("/api/images/") {
                    let (bytes, mime) = neomind_devices::image_storage::read_internal_image_url(
                        &raw_input, &data_dir,
                    )
                    .ok()?;
                    (bytes, mime.to_string(), Some(raw_input))
                } else {
                    let parsed = if raw_input
                        .get(..5)
                        .is_some_and(|p| p.eq_ignore_ascii_case("data:"))
                    {
                        crate::image_utils::parse_data_image_url(&raw_input)?
                    } else {
                        crate::image_utils::parse_image_data(&raw_input)?
                    };
                    let mime = parsed.mime_type.to_string();
                    let bytes = base64::Engine::decode(
                        &base64::engine::general_purpose::STANDARD,
                        parsed.base64,
                    )
                    .ok()?;
                    let persisted = SessionManager::persist_image_to_file(&raw_input, &persist_dir);
                    (bytes, mime, persisted)
                };
                if bytes.is_empty() || bytes.len() > MAX_COMPANION_IMAGE_BYTES {
                    return None;
                }
                let (final_bytes, model_mime) = crate::image_utils::resize_image_if_needed(
                    bytes,
                    &orig_mime,
                    COMPANION_IMAGE_MAX_DIM,
                );
                let b64 = base64::Engine::encode(
                    &base64::engine::general_purpose::STANDARD,
                    &final_bytes,
                );
                Some((b64, model_mime, path))
            })
            .await
            .ok()
            .flatten()?;
        let (data, mime, path) = prepared;
        paths.push(path);
        encoded_images.push((data, mime));
    }

    let mut chosen: Option<(String, Vec<String>)> = None;
    for companion in candidates {
        let runtime = match manager.get_runtime(&companion.id).await {
            Ok(rt) => rt,
            Err(e) => {
                tracing::warn!(
                    companion = %companion.id,
                    error = %e,
                    "session: vision companion failed to initialize, trying next"
                );
                continue;
            }
        };
        let mut captions = Vec::with_capacity(encoded_images.len());
        let mut all_ok = true;
        for (data, mime) in &encoded_images {
            let build_caption_input = |max_tokens: usize| {
                let msg = Message::new(
                    MessageRole::User,
                    Content::Parts(vec![
                        ContentPart::text(
                            "Describe this image factually and concisely: objects, people, visible text, colors, and the overall scene. Describe only what is visible — do not speculate. Keep under 120 Chinese characters or ~60 English words.",
                        ),
                        ContentPart::image_base64(data, mime),
                    ]),
                );
                LlmInput {
                    messages: vec![msg],
                    params: GenerationParams {
                        max_tokens: Some(max_tokens),
                        cache_prompt: Some(false),
                        // Companion captioning is a short factual summary: disable thinking so
                        // reasoning-by-default VLMs (e.g. MiniCPM-V-4.7-1B) do not exhaust
                        // max_tokens inside <think> and emit an empty caption.
                        thinking_enabled: Some(false),
                        thinking_effort: Some(ThinkingEffort::None),
                        ..Default::default()
                    },
                    model: None,
                    stream: false,
                    tools: None,
                    tool_choice: None,
                }
            };
            let first = tokio::time::timeout(
                std::time::Duration::from_secs(120),
                runtime.generate(build_caption_input(384)),
            )
            .await;
            let resolved = match first {
                Ok(Ok(out)) if !out.text.trim().is_empty() => Ok(Ok(out)),
                Ok(Ok(_)) => {
                    tracing::warn!(
                        companion = %companion.id,
                        "session: vision companion returned empty caption, retrying once with larger max_tokens"
                    );
                    tokio::time::timeout(
                        std::time::Duration::from_secs(120),
                        runtime.generate(build_caption_input(1024)),
                    )
                    .await
                }
                other => other,
            };
            match resolved {
                Ok(Ok(out)) if !out.text.trim().is_empty() => {
                    // Soft-clip caption for album/prompt budget.
                    let clipped: String = out.text.trim().chars().take(160).collect();
                    captions.push(clipped);
                }
                Ok(Ok(_)) => {
                    tracing::warn!(
                        companion = %companion.id,
                        "session: vision companion returned empty caption after retry, trying next"
                    );
                    all_ok = false;
                    break;
                }
                Ok(Err(e)) => {
                    tracing::warn!(
                        companion = %companion.id,
                        error = %e,
                        "session: vision companion failed, trying next"
                    );
                    all_ok = false;
                    break;
                }
                Err(_) => {
                    tracing::warn!(
                        companion = %companion.id,
                        "session: vision companion timed out, trying next"
                    );
                    all_ok = false;
                    break;
                }
            }
        }
        if all_ok {
            chosen = Some((companion.id, captions));
            break;
        }
    }

    let (companion_id, captions) = chosen?;

    let mut combined = message.to_string();
    // Pixels are not inline on the text-only primary; durable paths remain
    // usable with vision / OCR / image_edit. Short captions ≠ OCR full text.
    combined.push_str(&format!(
        "\n\n[The user attached {} image(s). A local vision companion wrote short \
         captions below — useful for orientation, NOT a substitute for OCR or \
         coordinates. Pixels are not inline on this text model. Answer directly \
         when the caption already suffices. Pass the /api/images/… path (or \
         img_N from Session images): to find and box an object in one step, call \
         vision(image=..., locate=\"<specific object name>\", annotate=true) \
         (e.g. locate=\"yellow crane\" or locate=\"person in blue jacket\"; omit \
         annotate only when you need pixel boxes for image_edit crop/custom edits \
         — never guess coordinates); for exact text or finer detail call \
         vision(image=..., prompt=...).]\n",
        captions.len()
    ));
    for (i, d) in captions.iter().enumerate() {
        let path_note = paths
            .get(i)
            .and_then(|p| p.as_deref())
            .map(|p| format!(" path={p}"))
            .unwrap_or_default();
        combined.push_str(&format!("[Image {}{}] {}\n", i + 1, path_note, d));
    }
    tracing::info!(
        companion = %companion_id,
        images = captions.len(),
        "session: delegated chat images to the vision companion"
    );
    Some(ImageDelegation {
        prompt: combined,
        captions,
        paths,
    })
}

async fn apply_image_delegation(
    llm: std::sync::Arc<crate::llm::LlmInterface>,
    delegation: ImageDelegation,
) {
    // Paths are re-derived idempotently (content-hash) when accepting the
    // user message; captions must stage here for history persistence.
    let _paths = delegation.paths;
    llm.set_image_delegation_captions(delegation.captions).await;
    llm.set_image_delegation_prompt(delegation.prompt).await;
}

impl SessionManager {
    /// Create a new session manager with persistent storage.
    pub fn new() -> Result<Self> {
        Self::with_path(neomind_core::paths::store_path("sessions.redb"))
    }

    /// Create a new session manager with in-memory storage.
    /// This does not open any database files, avoiding lock conflicts.
    pub fn memory() -> Self {
        Self::memory_with_task_manager(Arc::new(crate::toolkit::shell::SessionTaskManager::new()))
    }

    /// Create an in-memory session manager with a caller-supplied
    /// [`SessionTaskManager`] (primarily for fast end-to-end tests).
    pub fn memory_with_task_manager(
        task_manager: Arc<crate::toolkit::shell::SessionTaskManager>,
    ) -> Self {
        tracing::debug!(message = "Creating memory SessionManager (fallback mode)");
        let store = SessionStore::open_isolated(":memory:").unwrap_or_else(|e| {
            // Fallback to temp file if :memory: fails
            tracing::error!(error = %e, ":memory: failed, using temp file");
            let temp_path = std::env::temp_dir()
                .join(format!("sessions_fallback_{}.redb", uuid::Uuid::new_v4()));
            tracing::debug!(path = ?temp_path, "Using fallback path for session store");
            SessionStore::open_isolated(&temp_path)
                .expect("Failed to create fallback session store")
        });
        Self {
            sessions: Arc::new(RwLock::new(HashMap::new())),
            session_messages: Arc::new(RwLock::new(HashMap::new())),
            store,
            session_owners: Arc::new(std::sync::RwLock::new(HashMap::new())),
            default_config: AgentConfig::default(),
            default_llm_backend: Arc::new(RwLock::new(None)),
            tool_registry: Arc::new(RwLock::new(None)),
            skill_registry: crate::skills::create_shared_registry(None),
            cancel_senders: Arc::new(RwLock::new(HashMap::new())),
            cancel_notify: Arc::new(tokio::sync::Notify::new()),
            clearing_sessions: Arc::new(std::sync::Mutex::new(HashMap::new())),
            compacting_sessions: Arc::new(std::sync::Mutex::new(HashMap::new())),
            history_io: Arc::new(tokio::sync::Mutex::new(())),
            persist_clear_hooks: Arc::new(PersistClearHooks::default()),
            event_subscribers: Arc::new(RwLock::new(HashMap::new())),
            task_manager,
        }
    }

    /// Create a new session manager with a custom database path.
    pub fn with_path(path: impl AsRef<std::path::Path>) -> Result<Self> {
        // Create or open the database
        let store = SessionStore::open(path)
            .map_err(|e| NeoMindError::Storage(format!("Failed to open session store: {}", e)))?;

        let data_dir = &neomind_core::paths::data_dir();
        let manager = Self {
            sessions: Arc::new(RwLock::new(HashMap::new())),
            session_messages: Arc::new(RwLock::new(HashMap::new())),
            store,
            session_owners: Arc::new(std::sync::RwLock::new(HashMap::new())),
            default_config: AgentConfig::default(),
            default_llm_backend: Arc::new(RwLock::new(None)),
            tool_registry: Arc::new(RwLock::new(None)),
            skill_registry: crate::skills::create_shared_registry(Some(data_dir)),
            cancel_senders: Arc::new(RwLock::new(HashMap::new())),
            cancel_notify: Arc::new(tokio::sync::Notify::new()),
            clearing_sessions: Arc::new(std::sync::Mutex::new(HashMap::new())),
            compacting_sessions: Arc::new(std::sync::Mutex::new(HashMap::new())),
            history_io: Arc::new(tokio::sync::Mutex::new(())),
            persist_clear_hooks: Arc::new(PersistClearHooks::default()),
            event_subscribers: Arc::new(RwLock::new(HashMap::new())),
            task_manager: Arc::new(crate::toolkit::shell::SessionTaskManager::new()),
        };

        // Restore sessions from database on startup
        // Note: This requires LLM backend to be configured later via set_llm_backend
        let session_ids = manager.store.list_sessions().unwrap_or_else(|e| {
            tracing::error!(error = %e, message = "Failed to list sessions from database");
            Vec::new()
        });

        if !session_ids.is_empty() {
            tracing::info!(
                count = session_ids.len(),
                "Found persisted sessions, will restore lazily"
            );
        }

        tracing::info!(message = "SessionManager initialized with persistent storage");

        Ok(manager)
    }

    /// Save a session ID to persistent storage.
    fn save_session_id(&self, session_id: &str) -> Result<()> {
        self.store
            .save_session_id(session_id)
            .map_err(|e| NeoMindError::Storage(format!("Failed to save session: {}", e)))
    }

    /// Delete a session from persistent storage.
    fn delete_session_id(&self, session_id: &str) -> Result<()> {
        tracing::debug!(" delete_session_id called for: {}", session_id);
        let result = self.store.delete_session(session_id);
        tracing::debug!(" delete_session result: {:?}", result);
        if result.is_ok() {
            self.session_owners
                .write()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .remove(session_id);
        }
        result.map_err(|e| NeoMindError::Storage(format!("Failed to delete session: {}", e)))
    }

    /// Write a `data:image/...;base64,...` payload to `<images_dir>/<uuid>.<ext>`
    /// and return the served reference (`/api/images/<file>`).
    ///
    /// `None` on any failure (decode / write) — the caller then keeps the
    /// original data URL, degrading to the legacy inline form.
    pub(crate) fn persist_image_to_file(
        data_url: &str,
        images_dir: &std::path::Path,
    ) -> Option<String> {
        let parsed = crate::image_utils::parse_data_image_url(data_url)?;
        use base64::Engine as _;
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(parsed.base64)
            .ok()?;
        if bytes.is_empty() {
            return None;
        }
        std::fs::create_dir_all(images_dir).ok()?;
        let ext = mime_to_ext(parsed.mime_type);
        // Content-hash filename — idempotent across re-saves. `save_history`
        // runs EVERY turn over the full history while in-memory images stay
        // data URLs, so a fresh uuid per save would orphan one file per image
        // per turn. SipHash-1-3 via DefaultHasher (std, fixed keys —
        // deterministic) is ample: a collision needs ~4 billion images, and
        // the worst case is one orphaned duplicate, never data loss.
        use std::hash::{Hash, Hasher};
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        bytes.hash(&mut hasher);
        let name = format!("chat-{:016x}.{}", hasher.finish(), ext);
        let full_path = images_dir.join(&name);
        std::fs::write(&full_path, &bytes).ok()?;
        neomind_core::s3::notify_image_saved(&name, &full_path, parsed.mime_type);
        tracing::debug!(file = %name, bytes = bytes.len(), "Persisted chat image to file");
        Some(format!("/api/images/{}", name))
    }

    /// Save message history for a session to persistent storage.
    fn save_history(&self, session_id: &str, messages: &[AgentMessage]) -> Result<()> {
        let session_messages = Self::agent_messages_to_session_messages(messages);
        self.store.save_history(session_id, &session_messages)?;
        Ok(())
    }

    /// Convert in-memory [`AgentMessage`]s to the persisted
    /// [`SessionMessage`] form. Associated (no `&self`) so the turn-start
    /// snapshot writer inside a 'static stream can reuse the exact same
    /// conversion — including image persistence — as `save_history`.
    ///
    /// [storage economy] Image payloads live on disk, not in redb: the
    /// persisted form is the served reference `/api/images/<file>`, not
    /// the full base64 data URL (a 5MB photo ≈ 6.7MB of base64 PER
    /// MESSAGE otherwise — bloating the DB, the history API payload, and
    /// session-restore RAM). In-memory AgentMessages keep data URLs; the
    /// streaming window-build hydrates references back to bytes for the
    /// few images still eligible to reach the LLM (strip_stale_images).
    /// Legacy base64 rows from older sessions pass through unchanged and
    /// convert naturally on their session's next save.
    fn agent_messages_to_session_messages(
        messages: &[AgentMessage],
    ) -> Vec<neomind_storage::SessionMessage> {
        let images_dir = neomind_core::paths::images_dir();
        // Convert AgentMessage to SessionMessage
        let session_messages: Vec<neomind_storage::SessionMessage> = messages
            .iter()
            .map(|msg| {
                // Convert ToolCall to serde_json::Value, including result and round fields
                let tool_calls = msg.tool_calls.as_ref().map(|calls| {
                    calls
                        .iter()
                        .map(|call| {
                            let mut obj = serde_json::json!({
                                "name": call.name,
                                "id": call.id,
                                "arguments": call.arguments,
                            });
                            // Add result field if present
                            if let Some(ref result) = call.result
                                && let Some(obj_map) = obj.as_object_mut()
                            {
                                obj_map.insert("result".to_string(), result.clone());
                            }
                            // Add round field if present
                            if let Some(ref round) = call.round
                                && let Some(obj_map) = obj.as_object_mut()
                            {
                                obj_map.insert("round".to_string(), serde_json::json!(round));
                            }
                            obj
                        })
                        .collect()
                });

                // Convert images from AgentMessageImage to SessionMessageImage
                let images = msg.images.as_ref().map(|imgs| {
                    imgs.iter()
                        .map(|img| {
                            let data = if img.data.starts_with("data:image/") {
                                Self::persist_image_to_file(&img.data, &images_dir)
                                    .unwrap_or_else(|| img.data.clone())
                            } else {
                                img.data.clone()
                            };
                            neomind_storage::SessionMessageImage {
                                data,
                                mime_type: img.mime_type.clone(),
                                caption: img.caption.clone(),
                            }
                        })
                        .collect()
                });

                neomind_storage::SessionMessage {
                    role: msg.role.clone(),
                    content: msg.content.to_string(),
                    tool_calls,
                    tool_call_id: msg.tool_call_id.clone(),
                    tool_call_name: msg.tool_call_name.clone(),
                    thinking: msg.thinking.clone(),
                    images,
                    round_contents: msg.round_contents.clone(),
                    round_thinking: msg.round_thinking.clone(),
                    system_notes: msg.system_notes.clone(),
                    goal_status: msg
                        .goal_status
                        .as_ref()
                        .and_then(|g| serde_json::to_value(g).ok()),
                    end_reason: msg.end_reason.as_ref().map(|r| r.as_str().to_string()),
                    content_nodes: msg.content_nodes.clone(),
                    content_version: msg.content_version,
                    attachments: msg.attachments.clone(),
                    timestamp: msg.timestamp,
                }
            })
            .collect();

        session_messages
    }

    /// Load message history for a session from persistent storage.
    fn load_history(&self, session_id: &str) -> Result<Vec<AgentMessage>> {
        let session_messages = self
            .store
            .load_history(session_id)
            .map_err(|e| NeoMindError::Storage(format!("Failed to load history: {}", e)))?;

        // Debug: Log loaded messages
        tracing::debug!(
            " Loaded {} messages from DB for session {}",
            session_messages.len(),
            session_id
        );
        for (i, sm) in session_messages.iter().enumerate() {
            if sm.role == "assistant" {
                tracing::debug!(
                    " Message {}: role={}, content_len={}, has_thinking={}, tool_calls_count={}",
                    i,
                    sm.role,
                    sm.content.len(),
                    sm.thinking.is_some(),
                    sm.tool_calls.as_ref().map_or(0, |c| c.len())
                );
            }
        }

        // Convert SessionMessage back to AgentMessage
        let messages = session_messages
            .into_iter()
            .map(|sm| {
                // Convert serde_json::Value to ToolCall, including result and round fields
                let tool_calls = sm.tool_calls.map(|values| {
                    values
                        .into_iter()
                        .filter_map(|v| {
                            if let (Some(name), Some(id), Some(args)) = (
                                v.get("name").and_then(|n| n.as_str()),
                                v.get("id").and_then(|i| i.as_str()),
                                v.get("arguments"),
                            ) {
                                // Extract result field if present
                                let result = v.get("result").cloned();
                                // Extract round field if present
                                let round =
                                    v.get("round").and_then(|r| r.as_u64()).map(|r| r as usize);
                                Some(super::agent::ToolCall {
                                    name: name.to_string(),
                                    id: id.to_string(),
                                    arguments: args.clone(),
                                    result,
                                    round,
                                })
                            } else {
                                None
                            }
                        })
                        .collect()
                });

                // Convert images from SessionMessageImage to AgentMessageImage
                let images = sm.images.map(|imgs| {
                    imgs.into_iter()
                        .map(|img| super::agent::AgentMessageImage {
                            data: img.data,
                            mime_type: img.mime_type,
                            caption: img.caption,
                        })
                        .collect()
                });

                AgentMessage {
                    role: sm.role,
                    content: sm.content.into(),
                    tool_calls,
                    tool_call_id: sm.tool_call_id,
                    tool_call_name: sm.tool_call_name,
                    thinking: sm.thinking,
                    raw_thinking: None,
                    images,
                    round_contents: sm.round_contents,
                    round_thinking: sm.round_thinking,
                    system_notes: sm.system_notes,
                    goal_status: sm.goal_status.and_then(|v| serde_json::from_value(v).ok()),
                    end_reason: sm
                        .end_reason
                        .and_then(|s| serde_json::from_value(serde_json::Value::String(s)).ok()),
                    content_nodes: sm.content_nodes,
                    content_version: sm.content_version,
                    attachments: sm.attachments,
                    timestamp: sm.timestamp,
                }
            })
            .collect();

        Ok(messages)
    }

    /// Set the default LLM backend for NEW sessions only.
    /// Does NOT modify existing sessions (they may have their own backend configuration).
    pub async fn set_default_llm_backend(&self, backend: LlmBackend) {
        *self.default_llm_backend.write().await = Some(SessionBackend {
            runtime: backend,
            defaults: None,
        });
    }

    /// Set the default LLM backend for all new and existing sessions.
    /// WARNING: This will override backend configuration for ALL existing sessions,
    /// including AI Agents with their own llm_backend_id.
    /// Use set_default_llm_backend() instead unless you specifically need this behavior.
    pub async fn set_llm_backend(&self, backend: LlmBackend) -> Result<()> {
        // Store as default for new sessions
        *self.default_llm_backend.write().await = Some(SessionBackend {
            runtime: backend.clone(),
            defaults: None,
        });

        // Configure LLM for all existing sessions
        let sessions = self.sessions.read().await;
        for agent in sessions.values() {
            let _ = agent.configure_llm(backend.clone()).await;
        }

        Ok(())
    }

    /// Activate a persisted backend for chat sessions, retaining its request settings.
    /// Scheduled agents remain bound to their own backend IDs.
    pub async fn set_llm_backend_instance(&self, instance: &LlmBackendInstance) -> Result<()> {
        let backend = instance_to_llm_backend(instance)?;
        let defaults = BackendRequestDefaults::from(instance);
        *self.default_llm_backend.write().await = Some(SessionBackend {
            runtime: backend.clone(),
            defaults: Some(defaults.clone()),
        });
        let agents: Vec<_> = self.sessions.read().await.values().cloned().collect();
        for agent in agents {
            agent.configure_llm(backend.clone()).await?;
            agent
                .llm_interface()
                .set_backend_defaults(defaults.clone())
                .await;
        }
        Ok(())
    }

    /// Refresh the request-defaults snapshot of sessions bound to `instance`.
    ///
    /// Snapshots are captured at bind time (activation, session creation, or
    /// a per-call `backend_id`), so editing a backend must retune every
    /// session still holding its snapshot — otherwise a mid-session
    /// thinking-effort or sampling PATCH applies only after a restart or
    /// manual re-activation. The backend PATCH handler historically retuned
    /// only when the edited backend was the globally ACTIVE one, leaving
    /// sessions pinned to a non-active backend stale. Matching is by the
    /// snapshot's recorded backend id; sessions bound elsewhere keep their
    /// own settings (isolation by design). Returns how many sessions were
    /// retuned, for the caller's log line.
    pub async fn retune_sessions_bound_to_instance(&self, instance: &LlmBackendInstance) -> usize {
        let defaults = BackendRequestDefaults::from(instance);
        let agents: Vec<_> = self.sessions.read().await.values().cloned().collect();
        let mut retuned = 0usize;
        for agent in agents {
            if agent
                .llm_interface()
                .bound_backend_id()
                .await
                .is_some_and(|bound| bound == instance.id)
            {
                agent
                    .llm_interface()
                    .set_backend_defaults(defaults.clone())
                    .await;
                retuned += 1;
            }
        }
        retuned
    }

    /// Get the default LLM backend if configured.
    pub async fn get_llm_backend(&self) -> Result<Option<LlmBackend>> {
        Ok(self
            .default_llm_backend
            .read()
            .await
            .as_ref()
            .map(|backend| backend.runtime.clone()))
    }

    /// Configure LLM using the LlmBackendInstanceManager.
    /// This sets the default backend for NEW sessions only.
    pub async fn configure_llm_from_instance_manager(&self) -> Result<()> {
        // Get the instance manager
        let manager = get_instance_manager()
            .map_err(|e| NeoMindError::Llm(format!("Failed to get instance manager: {}", e)))?;

        // Get the active backend instance
        let active_instance = manager
            .get_active_instance()
            .ok_or_else(|| NeoMindError::Llm("No active LLM backend configured".to_string()))?;

        // Convert to LlmBackend enum based on backend type
        let backend = instance_to_llm_backend(&active_instance)?;

        // Only set as default for new sessions, don't modify existing sessions
        *self.default_llm_backend.write().await = Some(SessionBackend {
            runtime: backend,
            defaults: Some(BackendRequestDefaults::from(&active_instance)),
        });
        Ok(())
    }

    /// Configure LLM using a specific backend ID from the instance manager.
    /// Returns the LlmBackend for direct agent configuration.
    pub fn get_backend_by_id(backend_id: &str) -> Result<LlmBackend> {
        tracing::debug!(backend_id = %backend_id, "get_backend_by_id called");

        let manager = get_instance_manager().map_err(|e| {
            tracing::error!(error = %e, "Failed to get instance manager");
            NeoMindError::Llm(format!("Failed to get instance manager: {}", e))
        })?;

        // Get the instance by ID using the public method
        let instance = manager.get_instance(backend_id).ok_or_else(|| {
            tracing::error!(backend_id = %backend_id, "Backend not found");
            NeoMindError::Llm(format!("Backend '{}' not found", backend_id))
        })?;

        tracing::debug!(
            backend_id = %backend_id,
            model = %instance.model,
            supports_multimodal = %instance.capabilities.supports_multimodal,
            "Found backend instance"
        );

        instance_to_llm_backend(&instance)
    }

    /// Configure LLM using a specific backend ID from the instance manager.
    /// This configures the specified backend for the current session agent.
    pub async fn configure_agent_by_backend_id(
        &self,
        session_id: &str,
        backend_id: &str,
    ) -> Result<()> {
        tracing::debug!(session_id = %session_id, backend_id = %backend_id, "configure_agent_by_backend_id called");

        let manager = get_instance_manager().map_err(|e| NeoMindError::Llm(e.to_string()))?;
        let instance = manager
            .get_instance(backend_id)
            .ok_or_else(|| NeoMindError::Llm(format!("Backend '{}' not found", backend_id)))?;
        let backend = instance_to_llm_backend(&instance)?;

        tracing::debug!(
            session_id = %session_id,
            backend_type = ?std::mem::discriminant(&backend),
            "Got backend, configuring agent"
        );

        let agent = self.get_session(session_id).await?;
        agent.configure_llm(backend).await?;
        agent
            .llm_interface()
            .set_backend_defaults(BackendRequestDefaults::from(&instance))
            .await;
        Ok(())
    }

    /// Set the tool registry for all new sessions.
    pub async fn set_tool_registry(&self, registry: Arc<crate::toolkit::ToolRegistry>) {
        if let Some(shell_tool) = registry.get("shell")
            && let Some(shell) = shell_tool
                .try_as_any()
                .and_then(|a| a.downcast_ref::<crate::toolkit::shell::ShellTool>())
        {
            shell.set_task_manager(self.task_manager.clone());
        }
        if let Some(task_tool) = registry.get("task")
            && let Some(task) = task_tool
                .try_as_any()
                .and_then(|a| a.downcast_ref::<crate::toolkit::task_tool::TaskTool>())
        {
            task.set_task_manager(self.task_manager.clone());
        }
        *self.tool_registry.write().await = Some(registry);
    }

    /// Shared background shell task manager.
    pub fn task_manager(&self) -> Arc<crate::toolkit::shell::SessionTaskManager> {
        Arc::clone(&self.task_manager)
    }

    /// True while a turn stream is actively registered for `session_id`.
    pub async fn is_session_streaming(&self, session_id: &str) -> bool {
        self.cancel_senders.read().await.contains_key(session_id)
    }

    /// True while any chat session currently has an active streaming turn
    /// (including tool execution pauses between LLM rounds).
    pub async fn has_active_streaming_sessions(&self) -> bool {
        !self.cancel_senders.read().await.is_empty()
    }

    /// Get a clone of the tool registry (if set).
    pub async fn get_tool_registry(&self) -> Option<Arc<crate::toolkit::ToolRegistry>> {
        self.tool_registry.read().await.clone()
    }

    /// Get the shared skill registry.
    pub fn skill_registry(&self) -> crate::skills::SharedSkillRegistry {
        self.skill_registry.clone()
    }

    /// P0.3: Get the session store for direct access (for pending stream state management).
    pub fn session_store(&self) -> Arc<SessionStore> {
        self.store.clone()
    }

    /// Choose the more authoritative of two records for the same `operation_id`:
    /// - Confirmed terminal (`succeeded`/`failed`/`rejected`/`cancelled`) beats non-terminal (`unknown`/`in_progress`)
    /// - Live `in_progress` beats persisted restart-sanitized `unknown`
    /// - Otherwise newer `updated_at_ms` wins.
    fn merge_operation_record(
        a: neomind_storage::PersistedOperationRecord,
        b: neomind_storage::PersistedOperationRecord,
    ) -> neomind_storage::PersistedOperationRecord {
        if a.is_terminal() && !b.is_terminal() {
            return a;
        }
        if b.is_terminal() && !a.is_terminal() {
            return b;
        }
        if a.status == "in_progress" && b.status == "unknown" {
            return a;
        }
        if b.status == "in_progress" && a.status == "unknown" {
            return b;
        }
        if b.updated_at_ms > a.updated_at_ms {
            b
        } else {
            a
        }
    }

    /// Look up one operation by `operation_id` across the persistent index,
    /// live in-memory sessions, and persisted session `op_ledgers`.
    pub async fn get_operation_record(
        &self,
        operation_id: &str,
    ) -> Result<Option<neomind_storage::PersistedOperationRecord>> {
        let mut best = self
            .store
            .get_operation_record(operation_id)
            .map_err(|e| NeoMindError::Storage(format!("Failed to query operation index: {e}")))?;

        let live_agents: Vec<Arc<Agent>> = {
            let guard = self.sessions.read().await;
            guard.values().cloned().collect()
        };
        for agent in live_agents {
            for rec in agent.list_operation_records().await {
                if rec.operation_id == operation_id {
                    best = Some(match best {
                        Some(cur) => Self::merge_operation_record(cur, rec),
                        None => rec,
                    });
                }
            }
        }

        // Fall back to persisted `op_ledgers` for evicted / pre-upgrade sessions.
        if best.is_none() {
            let ledgers = self
                .store
                .list_op_ledgers()
                .map_err(|e| NeoMindError::Storage(format!("Failed to list op ledgers: {e}")))?;
            for (sid, bytes) in ledgers {
                let Ok(ledger) = serde_json::from_slice::<
                    crate::agent::task_continuity::PersistedOpLedger,
                >(&bytes) else {
                    continue;
                };
                for op in &ledger.operations {
                    if op.operation_id == operation_id {
                        let rec = op.to_persisted_record(&sid);
                        best = Some(match best {
                            Some(cur) => Self::merge_operation_record(cur, rec),
                            None => rec,
                        });
                    }
                }
            }
        }

        Ok(best)
    }

    /// List operations across persisted index, live sessions, and persisted
    /// `op_ledgers`, ordered newest-first.
    pub async fn list_operation_records(
        &self,
        session_id: Option<&str>,
        status: Option<&str>,
        limit: usize,
    ) -> Result<Vec<neomind_storage::PersistedOperationRecord>> {
        let mut by_id: std::collections::HashMap<
            String,
            neomind_storage::PersistedOperationRecord,
        > = std::collections::HashMap::new();

        for rec in self
            .store
            .list_operation_records(session_id, None, 0)
            .map_err(|e| NeoMindError::Storage(format!("Failed to list operation index: {e}")))?
        {
            by_id.insert(rec.operation_id.clone(), rec);
        }

        if let Ok(ledgers) = self.store.list_op_ledgers() {
            for (sid, bytes) in ledgers {
                if let Some(want_sid) = session_id
                    && sid != want_sid
                {
                    continue;
                }
                let Ok(ledger) = serde_json::from_slice::<
                    crate::agent::task_continuity::PersistedOpLedger,
                >(&bytes) else {
                    continue;
                };
                for op in &ledger.operations {
                    let rec = op.to_persisted_record(&sid);
                    let id = rec.operation_id.clone();
                    if let Some(existing) = by_id.remove(&id) {
                        by_id.insert(id, Self::merge_operation_record(existing, rec));
                    } else {
                        by_id.insert(id, rec);
                    }
                }
            }
        }

        let live_agents: Vec<(String, Arc<Agent>)> = {
            let guard = self.sessions.read().await;
            guard
                .iter()
                .filter(|(sid, _)| session_id.is_none_or(|want| sid.as_str() == want))
                .map(|(sid, a)| (sid.clone(), a.clone()))
                .collect()
        };
        for (_sid, agent) in live_agents {
            for rec in agent.list_operation_records().await {
                let id = rec.operation_id.clone();
                if let Some(existing) = by_id.remove(&id) {
                    by_id.insert(id, Self::merge_operation_record(existing, rec));
                } else {
                    by_id.insert(id, rec);
                }
            }
        }

        let mut out: Vec<_> = by_id
            .into_values()
            .filter(|rec| status.is_none_or(|st| rec.status.eq_ignore_ascii_case(st)))
            .collect();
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

    /// Register a cancel signal sender for an active streaming session.
    /// The sender is stored so that `cancel_session` can interrupt the stream.
    ///
    /// [single-stream mutex] Returns `None` WITHOUT registering when a
    /// stream is already active for the session — the registration doubles
    /// as the per-session mutual exclusion. Previously a second concurrent
    /// stream silently OVERWROTE the first's sender (making it
    /// uncancellable) and interleaved history writes into the same
    /// AgentInternalState.
    ///
    /// On success returns the registration's identity token; all removals
    /// must present it ([`Self::remove_cancel_sender_if_token`]) so a stale
    /// wrapper can never evict a newer stream's sender.
    pub async fn register_cancel_sender(
        &self,
        session_id: &str,
        sender: tokio::sync::watch::Sender<bool>,
    ) -> Option<u64> {
        self.register_cancel_sender_with_kind(session_id, sender, false)
            .await
    }

    /// Register a cancel signal sender tagged with whether this turn is a
    /// background `auto_continue` wake so real user messages can preempt it.
    pub async fn register_cancel_sender_with_kind(
        &self,
        session_id: &str,
        sender: tokio::sync::watch::Sender<bool>,
        is_auto_continue: bool,
    ) -> Option<u64> {
        let mut map = self.cancel_senders.write().await;
        if map.contains_key(session_id) {
            return None;
        }
        let token = CANCEL_SENDER_TOKEN.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        map.insert(
            session_id.to_string(),
            ActiveStreamEntry {
                token,
                sender,
                is_auto_continue,
                preempted: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            },
        );
        Some(token)
    }

    /// Maximum time an incoming real user message waits for a preempted
    /// background `auto_continue` stream to release the session generation slot.
    const AUTO_CONTINUE_PREEMPT_WAIT: std::time::Duration = std::time::Duration::from_secs(3);

    /// Register a cancel sender for a real user turn, automatically cancelling
    /// and briefly awaiting any in-flight background `auto_continue` stream on
    /// the same session (while still rejecting overlapping user-initiated turns).
    async fn acquire_user_stream_cancel_sender(
        &self,
        session_id: &str,
        sender: tokio::sync::watch::Sender<bool>,
    ) -> Option<u64> {
        let deadline = tokio::time::Instant::now() + Self::AUTO_CONTINUE_PREEMPT_WAIT;
        let mut logged_preempt = false;
        loop {
            let notified = self.cancel_notify.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            {
                let mut map = self.cancel_senders.write().await;
                match map.get(session_id) {
                    None => {
                        let token =
                            CANCEL_SENDER_TOKEN.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                        map.insert(
                            session_id.to_string(),
                            ActiveStreamEntry {
                                token,
                                sender,
                                is_auto_continue: false,
                                preempted: Arc::new(std::sync::atomic::AtomicBool::new(false)),
                            },
                        );
                        return Some(token);
                    }
                    Some(entry) if !entry.is_auto_continue => {
                        return None;
                    }
                    Some(entry) => {
                        entry
                            .preempted
                            .store(true, std::sync::atomic::Ordering::Release);
                        let _ = entry.sender.send(true);
                        if !logged_preempt {
                            logged_preempt = true;
                            tracing::info!(
                                session_id = %session_id,
                                "Preempting active background auto-continue stream for incoming user message"
                            );
                        }
                    }
                }
            }
            let now = tokio::time::Instant::now();
            if now >= deadline {
                return None;
            }
            let remaining = deadline - now;
            if tokio::time::timeout(remaining, notified).await.is_err() {
                return None;
            }
        }
    }

    /// Remove the session's cancel sender only when `token` still identifies
    /// the registered entry. Identity-checked: a zombie wrapper left over
    /// from a timed-out clear holds an older token and must NOT evict a
    /// newer stream's registration.
    async fn remove_cancel_sender_if_token(
        senders: &CancelSenderMap,
        cancel_notify: Option<&tokio::sync::Notify>,
        session_id: &str,
        token: u64,
    ) {
        let removed = {
            let mut map = senders.write().await;
            if map
                .get(session_id)
                .is_some_and(|entry| entry.token == token)
            {
                map.remove(session_id);
                true
            } else {
                false
            }
        };
        if removed && let Some(notify) = cancel_notify {
            notify.notify_waiters();
        }
    }

    /// Remove a cancel sender (called when streaming ends naturally).
    /// Identity-checked: only removes when `token` matches the registration.
    pub async fn remove_cancel_sender(&self, session_id: &str, token: u64) {
        Self::remove_cancel_sender_if_token(
            &self.cancel_senders,
            Some(&self.cancel_notify),
            session_id,
            token,
        )
        .await;
    }

    // ---- Direct event subscribers (Phase 2: ChatSession direct routing) ----

    /// Register a direct subscriber for events on this session. Returns the
    /// `Receiver` end. The subscriber receives every `AgentEvent` yielded by
    /// any future `process_message_events` call on this session, until
    /// dropped via `remove_subscriber` (or until the Sender half is dropped
    /// when the subscriber holder tears down).
    ///
    /// `buffer` is the mpsc channel capacity. Use a small bounded channel
    /// (e.g. 256): a slow consumer just drops events via `try_send` in
    /// `publish_to_subscribers` — voice workloads should never accumulate
    /// backlog, and a stuck subscriber must not wedge the agent stream.
    pub async fn subscribe_events(
        &self,
        session_id: &str,
        buffer: usize,
    ) -> tokio::sync::mpsc::Receiver<AgentEvent> {
        let (tx, rx) = tokio::sync::mpsc::channel(buffer);
        self.event_subscribers
            .write()
            .await
            .entry(session_id.to_string())
            .or_insert_with(Vec::new)
            .push(tx);
        rx
    }

    /// Drop the most recently registered subscriber for this session
    /// (LIFO; today we assume at most one subscriber per session — the
    /// ChatSessionCapabilityProvider). The dropped `Sender` closes the
    /// channel; the holder's `Receiver::recv` will return `None`.
    pub async fn remove_subscriber(&self, session_id: &str) {
        // [deadlock fix] The old body held the write guard from the
        // `if let` scrutinee and then acquired `.write()` AGAIN on the same
        // non-reentrant tokio RwLock whenever the popped vec became empty —
        // a permanent deadlock wedging `event_subscribers` globally the
        // moment a subscriber ever registered and disconnected. Remove
        // through the same guard instead.
        let mut subs = self.event_subscribers.write().await;
        if let Some(v) = subs.get_mut(session_id) {
            v.pop();
            if v.is_empty() {
                subs.remove(session_id);
            }
        }
    }

    /// Best-effort tee of one AgentEvent to all direct subscribers of this
    /// session. Never blocks the agent stream on a slow subscriber: uses
    /// `try_send`; channel-full / closed errors are silently dropped
    /// (the subscriber misses that event).
    pub async fn publish_to_subscribers(&self, session_id: &str, event: AgentEvent) {
        let subs = self.event_subscribers.read().await;
        if let Some(v) = subs.get(session_id) {
            for tx in v.iter() {
                let _ = tx.try_send(event.clone());
            }
        }
    }

    /// Cancel an active streaming session by session ID.
    /// Returns true if a stream was active and newly interrupted.
    ///
    /// Keeps the `cancel_senders` entry registered until the in-flight stream
    /// actually unwinds (and `CancelSenderGuard` removes it), preserving the
    /// per-session mutual-exclusion lock so a second turn cannot race with
    /// the cancelling turn's teardown or history writes.
    pub async fn cancel_session(&self, session_id: &str) -> bool {
        self.task_manager.suppress_auto_wake_for_session(session_id);
        let senders = self.cancel_senders.read().await;
        if let Some(entry) = senders.get(session_id) {
            let already_cancelled = *entry.sender.borrow();
            let _ = entry.sender.send(true);
            if !already_cancelled {
                tracing::info!(session_id = %session_id, "Sent interrupt signal to streaming session");
            }
            !already_cancelled
        } else {
            tracing::debug!(session_id = %session_id, "No active stream to cancel");
            false
        }
    }

    /// Get the LLM interface for a session's agent (for background tasks like summarization).
    pub async fn get_agent_llm(&self, session_id: &str) -> Option<Arc<LlmInterface>> {
        let sessions = self.sessions.read().await;
        sessions.get(session_id).map(|agent| agent.llm_interface())
    }

    /// Create a new session using the manager's `default_config`.
    ///
    /// Equivalent to `create_session_with_config(self.default_config.clone())`.
    /// Existing callers (CLI, capability providers, tests) keep this behavior.
    pub async fn create_session(&self) -> Result<String> {
        self.create_session_with_config(self.default_config.clone())
            .await
    }

    /// Wire durable op-ledger commit on a freshly constructed Agent.
    async fn attach_op_ledger_commit(&self, agent: &Agent) {
        struct StoreOpLedgerCommit {
            store: Arc<SessionStore>,
            session_id: String,
        }
        impl crate::agent::task_continuity::OpLedgerCommit for StoreOpLedgerCommit {
            fn commit(&self, ledger_json: &[u8]) -> std::result::Result<(), String> {
                self.store
                    .save_op_ledger(&self.session_id, ledger_json)
                    .map_err(|e| e.to_string())?;
                // Best-effort index sync for O(1) `GET /api/v1/operations/:id` lookup.
                // Never clobber an already-terminal indexed record with a restart-sanitized
                // `unknown` snapshot.
                if let Ok(ledger) = serde_json::from_slice::<
                    crate::agent::task_continuity::PersistedOpLedger,
                >(ledger_json)
                {
                    for op in &ledger.operations {
                        let candidate = op.to_persisted_record(&self.session_id);
                        let should_skip = self
                            .store
                            .get_operation_record(&candidate.operation_id)
                            .ok()
                            .flatten()
                            .is_some_and(|existing| {
                                existing.is_terminal() && !candidate.is_terminal()
                            });
                        if !should_skip {
                            let _ = self.store.upsert_operation_record(&candidate);
                        }
                    }
                }
                Ok(())
            }
        }
        let commit: Arc<dyn crate::agent::task_continuity::OpLedgerCommit> =
            Arc::new(StoreOpLedgerCommit {
                store: self.store.clone(),
                session_id: agent.session_id().to_string(),
            });
        agent.set_op_ledger_commit(Some(commit)).await;
    }

    /// Create a new session with the given (full) `AgentConfig`.
    ///
    /// This is the canonical implementation; the no-arg and options variants
    /// are thin wrappers. The provided config is used verbatim — no merging
    /// with `default_config` happens here.
    pub async fn create_session_with_config(&self, config: AgentConfig) -> Result<String> {
        let session_id = Uuid::new_v4().to_string();

        // Use tool registry if set, otherwise create default mock tools
        let tool_registry = self.tool_registry.read().await.clone();

        let agent = if let Some(tools) = tool_registry {
            Agent::with_tools(config, session_id.clone(), tools)
        } else {
            Agent::new(config, session_id.clone())
        };

        // Configure LLM if a default backend is set
        let llm_backend = self.default_llm_backend.read().await.clone();
        if let Some(backend) = llm_backend {
            agent.configure_llm(backend.runtime).await?;
            if let Some(defaults) = backend.defaults {
                agent.llm_interface().set_backend_defaults(defaults).await;
            }
        }

        // Inject skill registry into agent's LLM interface
        agent
            .llm_interface()
            .set_skill_registry(self.skill_registry.clone())
            .await;

        self.attach_op_ledger_commit(&agent).await;
        let agent = Arc::new(agent);

        self.sessions
            .write()
            .await
            .insert(session_id.clone(), agent);
        self.session_messages
            .write()
            .await
            .insert(session_id.clone(), Vec::new());

        // Save session ID to database
        self.save_session_id(&session_id)?;

        Ok(session_id)
    }

    const MAX_SESSION_OWNERS_CACHE: usize = 4096;

    fn bounded_owner_cache_insert(
        cache: &mut HashMap<String, Option<String>>,
        session_id: String,
        owner: Option<String>,
    ) {
        if cache.len() >= Self::MAX_SESSION_OWNERS_CACHE && !cache.contains_key(&session_id) {
            cache.clear();
        }
        cache.insert(session_id, owner);
    }

    /// Stamp the owning principal on a session (first attachment wins).
    /// Best-effort: a failure to stamp never blocks the conversation.
    /// Raw stamper — for the race-free first-CLAIM decision use
    /// [`SessionManager::claim_session_owner`].
    pub fn set_session_owner(&self, session_id: &str, owner: &str) {
        if let Ok(mut meta) = self.store.get_session_metadata(session_id) {
            if meta.owner.is_none() {
                meta.owner = Some(owner.to_string());
                if self.store.save_session_metadata(session_id, &meta).is_ok() {
                    let mut cache = self
                        .session_owners
                        .write()
                        .unwrap_or_else(|poisoned| poisoned.into_inner());
                    Self::bounded_owner_cache_insert(
                        &mut cache,
                        session_id.to_string(),
                        Some(owner.to_string()),
                    );
                }
            } else {
                let mut cache = self
                    .session_owners
                    .write()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                Self::bounded_owner_cache_insert(&mut cache, session_id.to_string(), meta.owner);
            }
        }
    }

    /// The session's owning principal, if stamped. `None` = unclaimed
    /// (created before ownership tracking, or created outside WS) — callers
    /// treat unclaimed as attachable-once and stamp it.
    pub fn session_owner(&self, session_id: &str) -> Option<String> {
        if let Some(cached) = self
            .session_owners
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .get(session_id)
            .cloned()
        {
            return cached;
        }
        match self.store.get_session_metadata(session_id) {
            Ok(meta) => {
                let owner = meta.owner;
                let mut cache = self
                    .session_owners
                    .write()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                let keep_existing = matches!(cache.get(session_id), Some(Some(_)));
                if !keep_existing {
                    Self::bounded_owner_cache_insert(
                        &mut cache,
                        session_id.to_string(),
                        owner.clone(),
                    );
                }
                owner
            }
            Err(_) => None,
        }
    }

    /// First-claim ownership decision, ATOMIC within this process: returns
    /// `true` (stamping `principal` as owner) for an unclaimed session or
    /// one this principal already owns; `false` when a different principal
    /// holds it. The naive read-check-write raced: two concurrent FIRST
    /// attachments (a WS attach and a REST history read on a fresh session)
    /// could both observe "unclaimed" and each stamp themselves. The claim
    /// runs under [`OWNER_CLAIM_LOCK`].
    pub fn claim_session_owner(&self, session_id: &str, principal: &str) -> bool {
        let _guard = OWNER_CLAIM_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        match self.session_owner(session_id) {
            Some(owner) if owner != principal => false,
            _ => {
                self.set_session_owner(session_id, principal);
                true
            }
        }
    }

    pub async fn create_session_with_options(&self, opts: CreateSessionOptions) -> Result<String> {
        let temperature = opts.temperature;
        let persisted_suffix = if opts.system_prompt.is_none() {
            opts.system_prompt_suffix
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
        } else {
            None
        };
        let persisted_tools = opts.allowed_tools.clone();
        let config = self.merge_options(opts);
        let session_id = self.create_session_with_config(config).await?;
        if persisted_suffix.is_some() || !persisted_tools.is_empty() {
            let mut meta = self
                .store
                .get_session_metadata(&session_id)
                .unwrap_or_default();
            meta.system_prompt_suffix = persisted_suffix;
            meta.allowed_tools = persisted_tools;
            let _ = self.store.save_session_metadata(&session_id, &meta);
        }
        if let Some(temperature) = temperature {
            self.get_session(&session_id)
                .await?
                .llm_interface()
                .set_temperature_override(temperature)
                .await;
        }
        Ok(session_id)
    }

    /// Merge `CreateSessionOptions` on top of `default_config`. Any `None`
    /// field inherits the default; `Some(v)` overrides that single field.
    fn merge_options(&self, opts: CreateSessionOptions) -> AgentConfig {
        let mut cfg = self.default_config.clone();
        if let Some(sp) = opts.system_prompt {
            cfg.system_prompt = sp;
        } else if let Some(suffix) = opts.system_prompt_suffix
            && !suffix.trim().is_empty()
        {
            // Append on top of the platform default — page-scoped focus
            // without losing the base agent instructions. Both slots get
            // it: `system_prompt` feeds the non-streaming paths, the new
            // dedicated suffix field feeds the streaming chat builder
            // (which builds its own slim-template prompt and never read
            // `system_prompt` — the suffix used to die there silently).
            let trimmed = suffix.trim().to_string();
            cfg.system_prompt = format!("{}\n\n{}", cfg.system_prompt.trim_end(), trimmed);
            cfg.system_prompt_suffix = Some(trimmed);
        }
        if let Some(t) = opts.temperature {
            cfg.temperature = t;
        }
        if let Some(m) = opts.model {
            cfg.model = m;
        }
        if let Some(et) = opts.enable_tools {
            cfg.enable_tools = et;
        }
        if !opts.allowed_tools.is_empty() {
            cfg.allowed_tools = opts.allowed_tools;
        }
        cfg
    }

    /// Get an existing session.
    /// If the session is not in memory but exists in the database, it will be restored.
    pub async fn get_session(&self, session_id: &str) -> Result<Arc<Agent>> {
        // First check if session is in memory
        if let Some(agent) = self.sessions.read().await.get(session_id).cloned() {
            agent.set_memory_enabled(self.is_memory_enabled(session_id).await);
            return Ok(agent);
        }

        // Session not in memory, check if it exists in database
        let in_db = self.store.session_exists(session_id).map_err(|e| {
            NeoMindError::Storage(format!("Failed to check session existence: {}", e))
        })?;

        if in_db {
            // Session exists in database, restore it
            self.restore_session_from_db(session_id).await
        } else {
            Err(NeoMindError::NotFound(format!("Session: {}", session_id)))
        }
    }

    /// Restore a session from the database into memory.
    async fn restore_session_from_db(&self, session_id: &str) -> Result<Arc<Agent>> {
        tracing::info!(session_id = %session_id, message = "Restoring session from database");

        // Use tool registry if set, otherwise create default agent
        let tool_registry = self.tool_registry.read().await.clone();
        let agent_config = match self.store.get_session_metadata(session_id).ok() {
            Some(meta) if meta.system_prompt_suffix.is_some() || !meta.allowed_tools.is_empty() => {
                self.merge_options(CreateSessionOptions {
                    system_prompt_suffix: meta.system_prompt_suffix,
                    allowed_tools: meta.allowed_tools,
                    ..Default::default()
                })
            }
            _ => self.default_config.clone(),
        };

        let agent = if let Some(tools) = tool_registry {
            Agent::with_tools(agent_config, session_id.to_string(), tools)
        } else {
            Agent::new(agent_config, session_id.to_string())
        };

        agent.set_memory_enabled(self.is_memory_enabled(session_id).await);

        // Configure LLM if a default backend is set
        let llm_backend = self.default_llm_backend.read().await.clone();
        if let Some(backend) = llm_backend {
            let _ = agent.configure_llm(backend.runtime).await;
            if let Some(defaults) = backend.defaults {
                agent.llm_interface().set_backend_defaults(defaults).await;
            }
        }

        // Inject skill registry into agent's LLM interface
        agent
            .llm_interface()
            .set_skill_registry(self.skill_registry.clone())
            .await;

        self.attach_op_ledger_commit(&agent).await;
        let agent = Arc::new(agent);

        // Load message history from database
        let history = self.load_history(session_id)?;

        // Restore history to agent's memory
        if !history.is_empty() {
            self.task_manager
                .seed_session_sequence_from_history(session_id, &history);
            agent.restore_history(history.clone()).await;
            tracing::debug!(session_id = %session_id, count = history.len(), "Restored messages for session");
        }

        // Restore minimal op ledger (Succeeded / Unknown survive; Running→Unknown;
        // auth grants and stream leases are never restored).
        // Deserialize/load failure → mark untrusted (fail closed); never silent empty.
        match self.store.load_op_ledger(session_id) {
            Ok(Some(bytes)) => {
                match serde_json::from_slice::<crate::agent::task_continuity::PersistedOpLedger>(
                    &bytes,
                ) {
                    Ok(ledger) => {
                        let op_count = ledger.operations.len();
                        agent.restore_op_ledger(ledger).await;
                        tracing::debug!(
                            session_id = %session_id,
                            op_count,
                            "Restored op ledger for session"
                        );
                    }
                    Err(e) => {
                        tracing::error!(
                            session_id = %session_id,
                            error = %e,
                            "Failed to deserialize op ledger — marking untrusted (fail closed)"
                        );
                        agent.mark_op_ledger_untrusted().await;
                    }
                }
            }
            Ok(None) => {}
            Err(e) => {
                tracing::error!(
                    session_id = %session_id,
                    error = %e,
                    "Failed to load op ledger — marking untrusted (fail closed)"
                );
                agent.mark_op_ledger_untrusted().await;
            }
        }

        // Save to in-memory cache.
        //
        // Double-checked locking: between the read-lock check in `get_session`
        // and this write, a concurrent restore for the same session_id may
        // have already inserted its own Agent. If we blindly insert, we'd
        // overwrite the winner — leaving the loser's caller with a stale Arc
        // whose state updates (memory, history) silently evaporate.
        //
        // If a concurrent restore won, return THAT agent and discard ours.
        let mut sessions = self.sessions.write().await;
        if let Some(existing) = sessions.get(session_id).cloned() {
            tracing::debug!(
                session_id = %session_id,
                "Concurrent restore won — discarding duplicate agent"
            );
            drop(sessions);
            return Ok(existing);
        }
        // Configuration can change while the backend/history is restoring.
        // Refresh under the cache lock so a concurrent toggle cannot miss it.
        agent.set_memory_enabled(self.is_memory_enabled(session_id).await);
        sessions.insert(session_id.to_string(), agent.clone());
        drop(sessions);

        self.session_messages
            .write()
            .await
            .insert(session_id.to_string(), history);

        Ok(agent)
    }

    /// Get or create a session (never fails).
    /// If the session exists, returns it. If not, creates a new one.
    pub async fn get_or_create_session(&self, session_id: Option<String>) -> String {
        match session_id {
            Some(id) => {
                // Check if session exists in memory
                if self.sessions.read().await.contains_key(&id) {
                    id
                } else {
                    // Session doesn't exist in memory, check if it's in the database
                    let in_db = self.store.session_exists(&id).unwrap_or(false);

                    if in_db {
                        // Restore from database (reuses restore_session_from_db which
                        // includes tool registry, LLM config, skill registry, and history)
                        match self.restore_session_from_db(&id).await {
                            Ok(_) => id,
                            Err(e) => {
                                tracing::error!(session_id = %id, error = %e, "Failed to restore session, creating new");
                                self.create_session()
                                    .await
                                    .unwrap_or_else(|_| Uuid::new_v4().to_string())
                            }
                        }
                    } else {
                        // Create a new session
                        tracing::info!(session_id = %id, "Session not found in database, creating new session");
                        self.create_session()
                            .await
                            .unwrap_or_else(|_| Uuid::new_v4().to_string())
                    }
                }
            }
            None => self
                .create_session()
                .await
                .unwrap_or_else(|_| Uuid::new_v4().to_string()),
        }
    }

    /// Get or create a session with optional per-session config overrides.
    ///
    /// **Override semantics**: `opts` is applied **only when a new session is
    /// created** in this call. If `session_id` references an existing session
    /// (in memory or DB), the existing session's config is preserved — `opts`
    /// is silently ignored. This is intentional: callers like the
    /// `chat_session_open` capability may pass `system_prompt` on every call,
    /// but we must not silently rewrite the prompt of a long-running session
    /// just because a client retried the open handshake.
    ///
    /// Use this when you want per-session defaults (e.g. voice-assistant
    /// baking in a system prompt) without losing the idempotent "give me this
    /// session or make one" property of `get_or_create_session`.
    pub async fn get_or_create_session_with_options(
        &self,
        session_id: Option<String>,
        opts: CreateSessionOptions,
    ) -> String {
        match session_id {
            // Existing session — explicitly DO NOT apply opts (see doc above).
            Some(id) => self.get_or_create_session(Some(id)).await,
            None => self
                .create_session_with_options(opts)
                .await
                .unwrap_or_else(|_| Uuid::new_v4().to_string()),
        }
    }

    /// Remove a session.
    /// Removes from both memory and database, even if not currently loaded in memory.
    pub async fn remove_session(&self, session_id: &str) -> Result<()> {
        tracing::debug!(" remove_session called for: {}", session_id);

        // Check if session exists (in memory or database)
        let in_memory = self.sessions.read().await.contains_key(session_id);
        tracing::debug!(" in_memory: {}", in_memory);

        let in_db = self
            .store
            .session_exists(session_id)
            .map_err(|e| NeoMindError::Storage(format!("Failed to check session: {}", e)))?;
        tracing::debug!(" in_db: {}", in_db);

        if !in_memory && !in_db {
            tracing::debug!(" Session not found in memory or database");
            return Err(NeoMindError::NotFound(format!("Session: {}", session_id)));
        }

        // Stop any running background shell tasks before dropping session state.
        self.task_manager.stop_all_for_session(session_id).await;

        // Remove from memory (if present)
        self.sessions.write().await.remove(session_id);
        self.session_messages.write().await.remove(session_id);

        // Remove from database
        tracing::debug!(" Deleting from database...");
        self.delete_session_id(session_id)?;
        tracing::debug!(" Session deleted successfully");

        Ok(())
    }

    /// Update session title.
    pub async fn update_session_title(
        &self,
        session_id: &str,
        title: Option<String>,
    ) -> Result<()> {
        // Check if session exists (in memory or database)
        let in_memory = self.sessions.read().await.contains_key(session_id);
        let in_db = self
            .store
            .session_exists(session_id)
            .map_err(|e| NeoMindError::Storage(format!("Failed to check session: {}", e)))?;

        if !in_memory && !in_db {
            return Err(NeoMindError::NotFound(format!("Session: {}", session_id)));
        }

        // Save the metadata
        let mut metadata = self
            .store
            .get_session_metadata(session_id)
            .unwrap_or_default();
        metadata.title = title.filter(|t| !t.trim().is_empty()); // Filter out empty titles

        self.store
            .save_session_metadata(session_id, &metadata)
            .map_err(|e| {
                NeoMindError::Storage(format!("Failed to save session metadata: {}", e))
            })?;

        Ok(())
    }

    /// Toggle memory enabled state for a session.
    pub async fn toggle_memory(&self, session_id: &str, enabled: bool) -> Result<bool> {
        // Check if session exists
        let in_memory = self.sessions.read().await.contains_key(session_id);
        let in_db = self
            .store
            .session_exists(session_id)
            .map_err(|e| NeoMindError::Storage(format!("Failed to check session: {}", e)))?;

        if !in_memory && !in_db {
            return Err(NeoMindError::NotFound(format!("Session: {}", session_id)));
        }

        self.store
            .toggle_memory(session_id, enabled)
            .map_err(|e| NeoMindError::Storage(format!("Failed to toggle memory: {}", e)))?;

        let agent = self.sessions.read().await.get(session_id).cloned();
        if let Some(agent) = agent {
            // Read the latest value: another toggle may have completed while
            // this call waited for the sessions lock.
            agent.set_memory_enabled(self.is_memory_enabled(session_id).await);
            agent.update_tool_definitions().await;
        }

        Ok(enabled)
    }

    /// Optional background memory extraction, disabled by default.
    /// Explicit memory-tool writes remain available; ordinary conversation
    /// must not silently turn temporary tasks or assistant claims into facts.
    pub async fn maybe_extract_memory(
        &self,
        session_id: &str,
        user_message: &str,
        assistant_reply: &str,
    ) {
        let mem_cfg = neomind_storage::MemoryConfig::load();
        if !mem_cfg.enabled || !mem_cfg.auto_extract || !self.is_memory_enabled(session_id).await {
            tracing::info!(session_id, "memory extraction: memory disabled, skip");
            return;
        }
        let um = user_message.trim().to_string();
        let ar = assistant_reply.trim().to_string();
        // A substantive exchange only — greetings/pings shouldn't mint memory.
        if um.is_empty() || ar.chars().count() < 40 {
            tracing::info!(
                session_id,
                ar_len = ar.chars().count(),
                "memory extraction: reply too short, skip"
            );
            return;
        }
        let agent = match self.get_session(session_id).await {
            Ok(a) => a,
            Err(e) => {
                tracing::warn!(session_id, error = %e, "memory extraction: no session");
                return;
            }
        };
        let runtime = match agent.llm_interface().get_runtime().await {
            Ok(r) => r,
            Err(e) => {
                tracing::warn!(session_id, error = %e, "memory extraction: no runtime");
                return;
            }
        };
        let model = runtime.model_name().to_string();
        let is_rknn3 = runtime.is_rknn3();

        // Explicit reads use the latest files; no snapshot is injected into chat.
        // Path AND merge limits come from the configured MemorySystemConfig —
        // hardcoding 2000/3000 here would truncate files the user had raised
        // the limits for (Settings → Preferences), silently destroying memory.
        // with_config — `new` silently uses DEFAULT limits, so a user who
        // raised the limits had the fit pass (configured limit) and the
        // write rejected (default limit) on every extraction.
        let store = neomind_storage::MarkdownMemoryStore::with_config(
            &mem_cfg.storage_path,
            mem_cfg.clone(),
        );
        // new() does NOT create the directory tree — only the server's
        // init() does. Core-path consumers (CLI/eval/embedded) run before or
        // without that init, and every write into the missing dir failed
        // silently (write_file error swallowed by the merge below), so
        // extracted facts vanished. Initialize best-effort; idempotent.
        let _ = store.init();
        let session_id = session_id.to_string();
        let session_store = self.store.clone();

        tokio::spawn(async move {
            use neomind_core::llm::backend::{GenerationParams, LlmInput};
            use neomind_core::message::{Content, Message, MessageRole};

            let prompt = format!(
                "You are the memory extractor for an IoT edge platform assistant. \
From this user turn and the assistant's reply, extract AT MOST 3 durable, reusable \
facts that would help FUTURE conversations. Two kinds, tagged exactly:\n\
[user] fact        — durable facts about the user (preferences, identity, context)\n\
[knowledge] fact   — durable facts about the system/domain (device names, locations, conventions)\n\
Output ONLY bullet lines starting with \"- \", one per fact, each tagged. \
Skip transient or session-specific chatter. NEVER record facts about the \
assistant itself (what it mentioned, can do, or did) — those are not knowledge. \
Do not restate what a previous fact already covers. Empty output if nothing durable.\n\n\
User: {um}\n\
Assistant: {ar}\n"
            );

            let input = LlmInput {
                messages: vec![Message::new(MessageRole::User, Content::text(prompt))],
                params: GenerationParams {
                    temperature: Some(0.2),
                    // LFM's integral thinking eats a big budget before content
                    // (measured ~5700 chars of reasoning); 800 still ended
                    // empty. 2000 leaves room for the tagged facts. Background
                    // call, so the latency is invisible to the user.
                    max_tokens: Some(2000),
                    thinking_enabled: Some(false), // gotcha #7 — no wasted thinking tokens
                    cache_prompt: Some(false),     // keep active chat Slot 0 KV intact
                    ..Default::default()
                },
                model: Some(model),
                stream: false,
                tools: None,
                tool_choice: None,
            };
            // [shared-backend contention] This extraction rides the same
            // runtime as the user's chat. On a small local llama-server a
            // background call landing mid-turn queues behind / steals decode
            // from the foreground stream (observed 2026-10-14: a 34s
            // extraction overlapped the next turn's generation, and the turns
            // right after returned empty content after retry). Wait for
            // foreground silence — bounded, because extraction must never
            // starve forever.
            // The initial delay covers the common rhythm where the user sends
            // the next message within seconds of the previous End: without
            // it, the extraction LLM call is already in flight when that
            // turn starts (the wait below can only gate calls not yet sent,
            // it cannot cancel one already running on the server).
            // Single-slot RKNN3 backends cannot preserve prefix KV across
            // two concurrent/different-prompt conversations cleanly without heavy
            // cold prefill on the next user turn, so give them a longer quiet window.
            let default_idle_secs: u64 = if is_rknn3 { 90 } else { 15 };
            let idle_wait_secs: u64 = std::env::var("NEOMIND_MEMORY_EXTRACT_IDLE_SECS")
                .ok()
                .and_then(|v| v.trim().parse::<u64>().ok())
                .filter(|&v| v > 0)
                .unwrap_or(default_idle_secs);
            let max_defer_secs: u64 = if is_rknn3 { 300 } else { 120 };

            // Pre-LLM System One gate: skip idle wait and 2,000-token main-LLM
            // extraction on transient live queries/commands/greetings.
            if let crate::memory::extract_gate_sysone::MemoryGateOutcome::SkipLlm {
                p_worth,
                category,
                latency_ms,
                model,
            } = crate::memory::extract_gate_sysone::evaluate_memory_extract_gate(&um, &ar).await
            {
                tracing::info!(
                    session_id,
                    p_worth,
                    category = %category,
                    latency_ms,
                    model = %model,
                    "memory extraction: skipped by System One gate"
                );
                return;
            }

            tokio::time::sleep(std::time::Duration::from_secs(idle_wait_secs)).await;
            let deadline =
                tokio::time::Instant::now() + std::time::Duration::from_secs(max_defer_secs);
            let mut deferred = false;
            while crate::llm::FOREGROUND_CHAT_INFLIGHT.load(std::sync::atomic::Ordering::Relaxed)
                > 0
                || (is_rknn3
                    && crate::llm::foreground_chat_idle_ms() < idle_wait_secs.saturating_mul(1000))
            {
                if !deferred {
                    deferred = true;
                    tracing::info!(
                        session_id,
                        is_rknn3,
                        idle_wait_secs,
                        "memory extraction: deferring — foreground chat active or cooling down (shared backend)"
                    );
                }
                if tokio::time::Instant::now() >= deadline {
                    if is_rknn3 {
                        tracing::warn!(
                            session_id,
                            max_defer_secs,
                            "memory extraction: foreground chat still active/cooling after timeout — skipping on single-slot RKNN3"
                        );
                        return;
                    }
                    tracing::warn!(
                        session_id,
                        max_defer_secs,
                        "memory extraction: foreground chat still active/cooling after timeout — proceeding anyway"
                    );
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_secs(2)).await;
            }

            let memory_still_enabled = || {
                let config = neomind_storage::MemoryConfig::load();
                config.enabled
                    && config.auto_extract
                    && session_store
                        .get_session_metadata(&session_id)
                        .map(|m| m.memory_enabled)
                        .unwrap_or(false)
            };
            if !memory_still_enabled() {
                return;
            }
            let out = match runtime.generate(input).await {
                Ok(o) => o,
                Err(e) => {
                    tracing::warn!(session_id, error = %e, "memory extraction: LLM generate failed");
                    return;
                }
            };
            tracing::info!(
                session_id,
                out_chars = out.text.chars().count(),
                "memory extraction: LLM responded"
            );

            // Parse tagged bullets (pure fn above — see its unit tests for
            // the separator/quality edge cases).
            let (new_user, new_knowledge) = parse_extracted_facts(&out.text);
            if new_user.is_empty() && new_knowledge.is_empty() {
                tracing::info!(session_id, "memory extraction: no tagged facts in output");
                return;
            }
            tracing::info!(
                session_id,
                user_facts = new_user.len(),
                knowledge_facts = new_knowledge.len(),
                "memory extraction: parsed facts"
            );

            // Persist via the store's marker-aware append: one locked
            // read-modify-write per target (the shared per-path lock also
            // serializes against background marker jobs), exact dedup
            // inside, marker bodies shrink BEFORE facts when over budget.
            // Pre-filter here: cap runaway per-fact length, then fuzzy
            // dedup (n-gram Jaccard — the store's exact normalizer cannot
            // catch reworded repeats, which Chinese produces a lot of since
            // it has no whitespace to normalize).
            const FACT_CHAR_CAP: usize = 300;
            let cap_fact = |f: &str| -> String {
                if f.chars().count() <= FACT_CHAR_CAP {
                    f.to_string()
                } else {
                    let cut: String = f.chars().take(FACT_CHAR_CAP - 1).collect();
                    format!("{cut}…")
                }
            };
            let fuzzy = crate::memory::dedup::DedupProcessor::with_defaults();
            let prep = |target: &str, additions: &[String]| -> Vec<String> {
                let existing_bullets: Vec<String> = store
                    .read_file_sync(target)
                    .lines()
                    .map(|l| {
                        l.trim()
                            .trim_start_matches("- ")
                            .trim_start_matches("• ")
                            .to_string()
                    })
                    .filter(|l| !l.is_empty())
                    .collect();
                additions
                    .iter()
                    .map(|f| cap_fact(f))
                    .filter(|f| fuzzy.find_similar(f, &existing_bullets).is_none())
                    .collect()
            };
            if !memory_still_enabled() {
                return;
            }
            let user_fresh = prep("user", &new_user);
            let knowledge_fresh = prep("knowledge", &new_knowledge);

            let mut wrote_any = false;
            let mut fresh_user = 0usize;
            let mut fresh_knowledge = 0usize;
            match store.append_facts("user", &user_fresh).await {
                Ok((wrote, n)) => {
                    wrote_any |= wrote;
                    fresh_user = n;
                }
                Err(e) => tracing::warn!(
                    category = "memory",
                    error = %e,
                    "Failed to persist extracted user facts — this extraction's \
                         facts are lost"
                ),
            }
            match store.append_facts("knowledge", &knowledge_fresh).await {
                Ok((wrote, n)) => {
                    wrote_any |= wrote;
                    fresh_knowledge = n;
                }
                Err(e) => tracing::warn!(
                    category = "memory",
                    error = %e,
                    "Failed to persist extracted knowledge facts — this \
                         extraction's facts are lost"
                ),
            }

            if wrote_any {
                tracing::info!(
                    session_id,
                    fresh_user_facts = fresh_user,
                    fresh_knowledge_facts = fresh_knowledge,
                    "chat memory extraction: merged durable facts"
                );
            }
        });
    }

    pub async fn is_memory_enabled(&self, session_id: &str) -> bool {
        self.store
            .get_session_metadata(session_id)
            .map(|m| m.memory_enabled)
            // Bare sessions allow explicit memory-tool access. Automatic
            // chat extraction has a separate opt-in configuration flag.
            .unwrap_or(true)
    }

    /// Gate host-privileged tools (`shell`, `file_read`, `file_write`, `file_edit`)
    /// for a chat session based on caller RBAC role (`is_admin`).
    ///
    /// When `enabled == false`, host tools are excluded from LLM tool schemas
    /// AND refused at execution time in `ToolRegistry::execute`.
    pub async fn set_session_host_tools_enabled(&self, session_id: &str, enabled: bool) {
        if let Ok(agent) = self.get_session(session_id).await
            && agent.set_host_tools_enabled(enabled)
        {
            agent.update_tool_definitions().await;
        }
    }

    /// List all active sessions with their metadata.
    /// Returns sessions from both memory and database (for persistence after restart).
    pub async fn list_sessions_with_info(&self) -> Vec<SessionInfo> {
        let mut infos = Vec::new();

        // Get all session IDs from database (including those not in memory)
        let db_session_ids = match self.store.list_sessions() {
            Ok(ids) => ids,
            Err(e) => {
                tracing::error!(error = %e, message = "Failed to list sessions from database");
                // Fallback to memory-only sessions
                self.sessions.read().await.keys().cloned().collect()
            }
        };

        for session_id in db_session_ids {
            // Get timestamp from store (in seconds)
            let timestamp_seconds = self
                .store
                .get_session_timestamp(&session_id)
                .ok()
                .and_then(|r| r);

            // Convert seconds to milliseconds for frontend compatibility
            let timestamp_ms =
                timestamp_seconds.unwrap_or_else(|| chrono::Utc::now().timestamp()) * 1000;

            // Try to get messages from memory first, then from database.
            // The store counts persisted keys without deserializing them.
            let message_count =
                if let Some(msgs) = self.session_messages.read().await.get(&session_id) {
                    msgs.len() as u32
                } else {
                    self.store
                        .message_count(&session_id)
                        .map(|n| n as u32)
                        .unwrap_or(0)
                };

            // Preview: the first user message. A session opens with the
            // user's request, so its first few messages are enough — this
            // listing used to read and deserialize every session's whole
            // history twice (300KB tool results included) just to cut 50
            // characters out of the first one, and the chat input's
            // suggestion request did that for all of T4's 81 sessions on
            // every keystroke.
            let preview = match self
                .store
                .load_history_prefix(&session_id, LISTING_PREVIEW_SCAN)
            {
                Ok(prefix) => match listing_preview(&prefix) {
                    Some(preview) => Some(preview),
                    // No user message up front (a restored or imported
                    // session): rare — only then look at the rest.
                    None if prefix.len() >= LISTING_PREVIEW_SCAN => self
                        .store
                        .load_history(&session_id)
                        .ok()
                        .and_then(|msgs| listing_preview(&msgs)),
                    None => None,
                },
                Err(_) => None,
            };

            // Get title and memory_enabled from metadata
            let metadata = self
                .store
                .get_session_metadata(&session_id)
                .unwrap_or_default();
            let title = metadata.title.filter(|t| !t.is_empty());

            infos.push(SessionInfo {
                session_id: session_id.clone(),
                created_at: timestamp_ms,
                message_count,
                title,
                preview,
                memory_enabled: metadata.memory_enabled,
            });
        }

        // Sort by created_at descending (newest first)
        infos.sort_by_key(|i| std::cmp::Reverse(i.created_at));

        infos
    }

    /// List sessions with basic info (lightweight version).
    ///
    /// Performance optimization: Does NOT load message count or preview.
    /// Use this for listing sessions where full details aren't needed.
    /// This is significantly faster than `list_sessions_with_info` for large session counts.
    pub async fn list_sessions_with_info_light(&self) -> Vec<SessionInfo> {
        let mut infos = Vec::new();

        // Get all session IDs from database
        let db_session_ids = match self.store.list_sessions() {
            Ok(ids) => ids,
            Err(e) => {
                tracing::error!(error = %e, message = "Failed to list sessions from database");
                self.sessions.read().await.keys().cloned().collect()
            }
        };

        let mut owners_seen: Vec<(String, Option<String>)> =
            Vec::with_capacity(db_session_ids.len());

        for session_id in db_session_ids {
            // Get timestamp from store (in seconds)
            let timestamp_seconds = self
                .store
                .get_session_timestamp(&session_id)
                .ok()
                .and_then(|r| r);

            // Convert seconds to milliseconds for frontend compatibility
            let timestamp_ms =
                timestamp_seconds.unwrap_or_else(|| chrono::Utc::now().timestamp()) * 1000;

            // Get title and memory_enabled from metadata
            let metadata = match self.store.get_session_metadata(&session_id) {
                Ok(m) => {
                    owners_seen.push((session_id.clone(), m.owner.clone()));
                    m
                }
                Err(_) => Default::default(),
            };
            let title = metadata.title.filter(|t| !t.is_empty());
            let preview = metadata.preview.filter(|p| !p.is_empty());

            infos.push(SessionInfo {
                session_id: session_id.clone(),
                created_at: timestamp_ms,
                message_count: 0, // Not loaded in light version
                title,
                preview,
                memory_enabled: metadata.memory_enabled,
            });
        }

        // Prime ownership cache in a single lock acquisition so subsequent
        // visibility filtering avoids N+1 redb reads.
        if !owners_seen.is_empty() {
            let mut cache = self
                .session_owners
                .write()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            for (sid, owner) in owners_seen {
                let keep_existing = matches!(cache.get(&sid), Some(Some(_)));
                if !keep_existing {
                    Self::bounded_owner_cache_insert(&mut cache, sid, owner);
                }
            }
        }

        // Sort by created_at descending (newest first)
        infos.sort_by_key(|i| std::cmp::Reverse(i.created_at));

        infos
    }

    /// List all active sessions (IDs only).
    /// Returns sessions from both memory and database (for persistence after restart).
    pub async fn list_sessions(&self) -> Vec<String> {
        // Get all session IDs from database (including those not in memory)
        match self.store.list_sessions() {
            Ok(ids) => ids,
            Err(e) => {
                tracing::error!(error = %e, message = "Failed to list sessions from database");
                // Fallback to memory-only sessions
                self.sessions.read().await.keys().cloned().collect()
            }
        }
    }

    /// Get the number of active sessions.
    pub async fn session_count(&self) -> usize {
        self.sessions.read().await.len()
    }

    /// Process a message in a session.
    pub async fn process_message(
        &self,
        session_id: &str,
        message: &str,
    ) -> Result<super::agent::AgentResponse> {
        tracing::debug!(session_id = %session_id, message = %message, "SessionManager::process_message");
        self.wait_for_compaction_if_active(session_id, Self::CHAT_COMPACTION_WAIT_TIMEOUT)
            .await;
        self.refuse_if_clearing(session_id).await?;
        let agent = self.get_session(session_id).await?;

        let response = agent.process(message).await?;

        // Update message history
        let messages = agent.history().await;
        self.session_messages
            .write()
            .await
            .insert(session_id.to_string(), messages.clone());

        // Persist history to database
        if let Err(e) = self.save_history(session_id, &messages) {
            tracing::error!(session_id = %session_id, error = %e, message = "Failed to save history");
        }

        // Optional extraction uses the same opt-in gate as the REST path.
        self.maybe_extract_memory(session_id, message, &response.message.content)
            .await;

        Ok(response)
    }

    /// Process a message in a session with optional LLM backend override.
    pub async fn process_message_with_backend(
        &self,
        session_id: &str,
        message: &str,
        backend_id: Option<&str>,
    ) -> Result<super::agent::AgentResponse> {
        self.wait_for_compaction_if_active(session_id, Self::CHAT_COMPACTION_WAIT_TIMEOUT)
            .await;
        self.refuse_if_clearing(session_id).await?;
        // If a specific backend is requested, configure the agent with it.
        // Propagate the error (mirrors process_message_multimodal_with_backend):
        // if the user explicitly chose a backend and it can't be applied, fail
        // loud rather than silently running on the previously-configured one.
        if let Some(backend) = backend_id {
            self.configure_agent_by_backend_id(session_id, backend)
                .await
                .map_err(|e| {
                    tracing::error!(
                        backend_id = %backend,
                        error = ?e,
                        "Failed to configure agent with backend"
                    );
                    e
                })?;
        }
        self.process_message(session_id, message).await
    }

    pub async fn process_message_events(
        &self,
        session_id: &str,
        message: &str,
    ) -> Result<Pin<Box<dyn Stream<Item = AgentEvent> + Send>>> {
        self.process_message_events_with_authorize(session_id, message, None, None)
            .await
    }

    /// Like [`Self::process_message_events`], with optional host/UI
    /// `AuthorizeNewOperation` and content nodes traveling with the message
    /// into atomic accept (not shared pending hops).
    pub async fn process_message_events_with_authorize(
        &self,
        session_id: &str,
        message: &str,
        authorize_new_operation: Option<crate::agent::task_continuity::AuthorizeNewOpSubmit>,
        content_nodes: Option<(Vec<serde_json::Value>, u32)>,
    ) -> Result<Pin<Box<dyn Stream<Item = AgentEvent> + Send>>> {
        self.process_message_events_with_authorize_and_skills(
            session_id,
            message,
            authorize_new_operation,
            content_nodes,
            None,
        )
        .await
    }

    pub async fn process_message_events_with_authorize_and_skills(
        &self,
        session_id: &str,
        message: &str,
        authorize_new_operation: Option<crate::agent::task_continuity::AuthorizeNewOpSubmit>,
        content_nodes: Option<(Vec<serde_json::Value>, u32)>,
        selected_skills: Option<&[String]>,
    ) -> Result<Pin<Box<dyn Stream<Item = AgentEvent> + Send>>> {
        self.process_message_events_inner(
            session_id,
            message,
            None,
            authorize_new_operation,
            content_nodes,
            selected_skills,
            None,
        )
        .await
    }

    /// Process a message with ephemeral per-turn overrides (e.g. spoken-reply
    /// suffix and `enable_thinking: false` for voice turns) that are restored
    /// cleanly on completion, error, or early cancellation.
    pub async fn process_message_events_with_turn_overrides(
        &self,
        session_id: &str,
        message: &str,
        overrides: TurnOverrides,
    ) -> Result<Pin<Box<dyn Stream<Item = AgentEvent> + Send>>> {
        self.process_message_events_inner(
            session_id,
            message,
            None,
            None,
            None,
            None,
            Some(overrides),
        )
        .await
    }

    pub async fn process_message_events_with_extension_options(
        &self,
        session_id: &str,
        message: &str,
        authorize_new_operation: Option<crate::agent::task_continuity::AuthorizeNewOpSubmit>,
        overrides: Option<TurnOverrides>,
    ) -> Result<Pin<Box<dyn Stream<Item = AgentEvent> + Send>>> {
        self.process_message_events_inner(
            session_id,
            message,
            None,
            authorize_new_operation,
            None,
            None,
            overrides,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    async fn process_message_events_inner(
        &self,
        session_id: &str,
        message: &str,
        backend_id: Option<&str>,
        authorize_new_operation: Option<crate::agent::task_continuity::AuthorizeNewOpSubmit>,
        content_nodes: Option<(Vec<serde_json::Value>, u32)>,
        selected_skills: Option<&[String]>,
        turn_overrides: Option<TurnOverrides>,
    ) -> Result<Pin<Box<dyn Stream<Item = AgentEvent> + Send>>> {
        self.wait_for_compaction_if_active(session_id, Self::CHAT_COMPACTION_WAIT_TIMEOUT)
            .await;
        self.refuse_if_clearing(session_id).await?;
        let agent = self.get_session(session_id).await?;

        // Read conversation summary from session metadata for context compression
        let (conversation_summary, summary_up_to_index) = self
            .store
            .get_session_metadata(session_id)
            .map(|m| (m.conversation_summary, m.summary_up_to_index))
            .unwrap_or((None, None));

        // Create a cancel signal channel so the stream can be interrupted
        let (cancel_tx, cancel_rx) = tokio::sync::watch::channel(false);
        let Some(cancel_token) = self
            .acquire_user_stream_cancel_sender(session_id, cancel_tx)
            .await
        else {
            return Err(NeoMindError::validation(
                "A response is already being generated for this session — wait for it to finish or cancel it first",
            ));
        };
        // A real user turn resets the consecutive idle auto-wake budget.
        self.task_manager.reset_auto_wake_budget(session_id);

        let session_id_owned = session_id.to_string();
        let cancel_senders = self.cancel_senders.clone();
        let cancel_notify = self.cancel_notify.clone();

        // Guard immediately after registration so any early `?` error below
        // (or stream drop) automatically removes `cancel_token`.
        let mut guard = CancelSenderGuard::new(
            cancel_senders.clone(),
            cancel_notify.clone(),
            session_id_owned.clone(),
            cancel_token,
        );

        // Close TOCTOU window: re-check after acquiring the session busy slot
        // in case clear_history or compaction began concurrently.
        if let Err(e) = self.refuse_if_clearing(session_id).await {
            Self::remove_cancel_sender_if_token(
                &cancel_senders,
                Some(&cancel_notify),
                session_id,
                cancel_token,
            )
            .await;
            guard.mark_cleaned_up();
            return Err(e);
        }

        // Configure requested backend ONLY after acquiring the session busy lock
        // so rejected concurrent requests cannot mutate the active turn's backend.
        // Sticky `backend_id` persists on the session; ephemeral `turn_overrides.backend_id`
        // Attach an empty restore guard BEFORE mutating any backend or override
        // state so even a cancel/drop mid-setup rolls back cleanly.
        guard.attach_overrides_guard(TurnOverridesRestoreGuard {
            agent: agent.clone(),
            prev_suffix: None,
            prev_thinking: None,
            prev_reasoning_budget: None,
            prev_max_tokens: None,
            prev_backend_binding: None,
            restored: false,
        });

        // Switch backend for this request when requested.
        // An ephemeral `turn_overrides.backend_id` snapshots prior binding and
        // restores on completion, setup error, or early drop.
        if let Some(backend) = backend_id {
            if let Err(e) = self
                .configure_agent_by_backend_id(session_id, backend)
                .await
            {
                tracing::error!(
                    session_id = %session_id,
                    backend_id = %backend,
                    error = %e,
                    "Failed to configure agent backend for streaming — falling back to current runtime"
                );
            }
        } else if let Some(backend) = turn_overrides
            .as_ref()
            .and_then(|ov| ov.backend_id.as_deref())
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            let snap = agent.llm_interface().snapshot_backend_binding().await;
            if let Some(og) = guard.overrides_guard_mut() {
                og.prev_backend_binding = Some(snap);
            }
            if let Err(e) = self
                .configure_agent_by_backend_id(session_id, backend)
                .await
            {
                tracing::error!(
                    session_id = %session_id,
                    backend_id = %backend,
                    error = %e,
                    "Failed to configure ephemeral override backend for streaming — falling back to current runtime"
                );
            }
        }

        // Apply per-message pinned skills ONLY after acquiring the session busy lock
        // and snapshot prior pins so turn-setup failures can restore them cleanly.
        let prev_pinned = if let Some(skills) = selected_skills {
            let prev = agent.llm_interface().get_pinned_skills().await;
            agent.set_pinned_skills(skills.to_vec()).await;
            Some(prev)
        } else {
            None
        };

        // Apply optional ephemeral per-turn overrides (suffix + thinking flag +
        // token caps) under the session busy lock, recording each `prev_*`
        // snapshot on the guard RIGHT BEFORE mutating `llm_interface()`.
        let mut max_tool_iterations_ov = None;
        let mut wall_clock_budget_ov = None;
        let mut skip_stop_gate_ov = false;
        if let Some(ov) = turn_overrides {
            max_tool_iterations_ov = ov.max_tool_iterations.filter(|&n| n > 0);
            wall_clock_budget_ov = ov
                .turn_wall_clock_budget_secs
                .filter(|&s| s > 0)
                .map(std::time::Duration::from_secs);
            skip_stop_gate_ov = ov.skip_semantic_stop_gate.unwrap_or(false);
            if let Some(raw_suffix) = ov.system_prompt_suffix {
                let trimmed = raw_suffix.trim().to_string();
                if !trimmed.is_empty() {
                    let existing = agent.llm_interface().get_system_prompt_suffix().await;
                    let combined =
                        match existing.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                            Some(base) => format!("{base}\n\n{trimmed}"),
                            None => trimmed,
                        };
                    if let Some(og) = guard.overrides_guard_mut() {
                        og.prev_suffix = Some(existing);
                    }
                    agent
                        .llm_interface()
                        .set_system_prompt_suffix(Some(combined))
                        .await;
                }
            }
            if let Some(enabled) = ov.enable_thinking {
                let prev = agent.llm_interface().get_thinking_enabled().await;
                if let Some(og) = guard.overrides_guard_mut() {
                    og.prev_thinking = Some(prev);
                }
                agent.llm_interface().set_thinking_enabled(enabled).await;
            }
            if let Some(budget) = ov.reasoning_budget.filter(|&b| b > 0) {
                let prev = agent.llm_interface().get_reasoning_budget_cap().await;
                if let Some(og) = guard.overrides_guard_mut() {
                    og.prev_reasoning_budget = Some(prev);
                }
                agent
                    .llm_interface()
                    .set_reasoning_budget_cap(Some(budget))
                    .await;
            }
            if let Some(max_tok) = ov.max_tokens.filter(|&n| n > 0) {
                let prev = agent.llm_interface().get_max_tokens_cap().await;
                if let Some(og) = guard.overrides_guard_mut() {
                    og.prev_max_tokens = Some(prev);
                }
                agent
                    .llm_interface()
                    .set_max_tokens_cap(Some(max_tok))
                    .await;
            }
        }

        let safeguards = super::agent::StreamSafeguards::default()
            .with_interrupt_signal(cancel_rx)
            .with_max_tool_rounds_override(max_tool_iterations_ov)
            .with_turn_wall_clock_budget_override(wall_clock_budget_ov)
            .with_skip_semantic_stop_gate(skip_stop_gate_ov);

        let stream = match agent
            .process_stream_events_with_safeguards(
                message,
                conversation_summary,
                summary_up_to_index,
                safeguards,
                authorize_new_operation,
                content_nodes,
            )
            .await
        {
            Ok(s) => s,
            Err(e) => {
                let rolled = agent.rollback_pending_accept().await;
                tracing::debug!(
                    session_id = %session_id,
                    rolled,
                    error = %e,
                    "text stream setup failed; rolled back accept"
                );
                if let Some(prev) = prev_pinned {
                    agent.set_pinned_skills(prev).await;
                }
                guard.restore_overrides().await;
                Self::remove_cancel_sender_if_token(
                    &cancel_senders,
                    Some(&cancel_notify),
                    session_id,
                    cancel_token,
                )
                .await;
                guard.mark_cleaned_up();
                return Err(e);
            }
        };

        // [crash window] Persist the turn's start NOW. The user message is
        // already in agent memory at this point, and until persist_history
        // ran at stream end / disconnect the whole exchange lived only in
        // RAM — a kill -9 mid-turn (window up to the 1200s stream timeout)
        // silently dropped the user's words. Fail closed: a save error
        // aborts the turn so WS MessageReceived stays rejected (composer
        // draft restore). Same persist/clear guards as persist_history.
        // Accept already mutated Turn/auth/memory — on save failure roll that
        // back so rejected ≡ server (retry must not duplicate user msg / auth).
        if let Err(e) = self.snapshot_history_at_turn_start(session_id).await {
            let rolled = agent.rollback_pending_accept().await;
            if let Some(prev) = prev_pinned {
                agent.set_pinned_skills(prev).await;
            }
            guard.restore_overrides().await;
            tracing::warn!(
                session_id = %session_id,
                rolled,
                error = %e,
                "turn-start save failed; rolled back accept"
            );
            Self::remove_cancel_sender_if_token(
                &cancel_senders,
                Some(&cancel_notify),
                session_id,
                cancel_token,
            )
            .await;
            guard.mark_cleaned_up();
            return Err(e);
        }
        agent.clear_pending_accept_rollback().await;
        if let Some(skills) = selected_skills
            && !skills.is_empty()
        {
            let guard = self.skill_registry.read().await;
            for skill_id in skills {
                guard.record_usage(skill_id);
            }
        }

        // Move the scopeguard into the returned stream so the cancel sender is
        // removed on both natural-end and early-drop paths.
        let cleanup_stream = Box::pin(async_stream::stream! {
            let mut guard = guard;
            let mut stream = stream;
            while let Some(event) = stream.next().await {
                yield event;
            }
            // Stream ended naturally — restore per-turn overrides and remove
            // the cancel sender inline (identity-checked: a newer registration
            // is left alone).
            guard.restore_overrides().await;
            Self::remove_cancel_sender_if_token(
                &cancel_senders,
                Some(&cancel_notify),
                &session_id_owned,
                cancel_token,
            )
            .await;
            guard.mark_cleaned_up();
        });

        Ok(cleanup_stream)
    }

    /// Register a cancel watch channel and guard before an inline mid-turn
    /// compaction + resume sequence so `__CANCEL__` remains active across
    /// the compaction gap.
    pub async fn arm_stream_cancel(
        &self,
        session_id: &str,
    ) -> Option<(CancelSenderGuard, tokio::sync::watch::Receiver<bool>)> {
        self.arm_stream_cancel_with_kind(session_id, false).await
    }

    /// Register a cancel watch channel and guard tagged with `is_auto_continue`.
    pub async fn arm_stream_cancel_with_kind(
        &self,
        session_id: &str,
        is_auto_continue: bool,
    ) -> Option<(CancelSenderGuard, tokio::sync::watch::Receiver<bool>)> {
        let (cancel_tx, cancel_rx) = tokio::sync::watch::channel(false);
        let token = self
            .register_cancel_sender_with_kind(session_id, cancel_tx, is_auto_continue)
            .await?;
        let guard = CancelSenderGuard::new(
            self.cancel_senders.clone(),
            self.cancel_notify.clone(),
            session_id.to_string(),
            token,
        );
        Some((guard, cancel_rx))
    }

    /// Resume the active session turn after inline compaction using the
    /// previously armed cancel guard/receiver and refreshed summary metadata.
    pub async fn resume_message_events_after_compaction(
        &self,
        session_id: &str,
        cancel_guard: CancelSenderGuard,
        cancel_rx: tokio::sync::watch::Receiver<bool>,
    ) -> Result<Pin<Box<dyn Stream<Item = AgentEvent> + Send>>> {
        self.refuse_if_clearing(session_id).await?;
        let agent = self.get_session(session_id).await?;

        let (conversation_summary, summary_up_to_index) = self
            .store
            .get_session_metadata(session_id)
            .map(|m| (m.conversation_summary, m.summary_up_to_index))
            .unwrap_or((None, None));

        let safeguards = super::agent::StreamSafeguards::default().with_interrupt_signal(cancel_rx);
        let stream = agent
            .resume_after_compaction_stream_events(
                conversation_summary,
                summary_up_to_index,
                safeguards,
            )
            .await?;

        let session_id_owned = session_id.to_string();
        let cancel_senders = self.cancel_senders.clone();
        let cancel_notify = self.cancel_notify.clone();
        let cancel_token = cancel_guard.token();

        let cleanup_stream = Box::pin(async_stream::stream! {
            let mut cancel_guard = cancel_guard;
            let mut stream = stream;
            while let Some(event) = stream.next().await {
                yield event;
            }
            Self::remove_cancel_sender_if_token(
                &cancel_senders,
                Some(&cancel_notify),
                &session_id_owned,
                cancel_token,
            )
            .await;
            cancel_guard.mark_cleaned_up();
        });

        Ok(cleanup_stream)
    }

    /// Headlessly resume an idle session when background shell task(s) finish,
    /// without inserting a synthetic user message or advancing turn count.
    ///
    /// Acquires the exclusive session stream lease BEFORE checking budget /
    /// draining completions, and creates the initial pending snapshot BEFORE
    /// awaiting the LLM stream setup so reconnect recovery immediately sees
    /// `isAutoContinue: true` even during slow local prefill.
    pub async fn continue_after_background_tasks(
        &self,
        session_id: &str,
    ) -> Result<Option<(Vec<String>, Pin<Box<dyn Stream<Item = AgentEvent> + Send>>)>> {
        Ok(self
            .continue_after_background_tasks_tracked(session_id)
            .await?
            .map(|(task_ids, stream, _)| (task_ids, stream)))
    }

    /// Variant of [`Self::continue_after_background_tasks`] that also returns
    /// the shared `preempted` atomic flag so event forwarders can suppress
    /// trailing `[Interrupted]` / `end` frames if a real user message preempts
    /// this background continuation.
    pub async fn continue_after_background_tasks_tracked(
        &self,
        session_id: &str,
    ) -> Result<
        Option<(
            Vec<String>,
            Pin<Box<dyn Stream<Item = AgentEvent> + Send>>,
            Arc<std::sync::atomic::AtomicBool>,
        )>,
    > {
        self.wait_for_compaction_if_active(session_id, Self::CHAT_COMPACTION_WAIT_TIMEOUT)
            .await;
        self.refuse_if_clearing(session_id).await?;
        let agent = self.get_session(session_id).await?;

        let (cancel_guard, cancel_rx) =
            self.arm_stream_cancel_with_kind(session_id, true)
                .await
                .ok_or_else(|| {
                    NeoMindError::validation(
                        "A response is already being generated for this session — wait for it to finish or cancel it first",
                    )
                })?;
        let preempted = self
            .cancel_senders
            .read()
            .await
            .get(session_id)
            .map(|entry| Arc::clone(&entry.preempted))
            .unwrap_or_else(|| Arc::new(std::sync::atomic::AtomicBool::new(false)));

        if !self.task_manager.has_unconsumed_completions(session_id) {
            return Ok(None);
        }
        if !self.task_manager.try_consume_auto_wake_budget(session_id) {
            tracing::warn!(
                session_id = %session_id,
                "Idle auto-wake budget reached; preserving completions for next user turn"
            );
            let deferred_ids = self.task_manager.unconsumed_completion_ids(session_id);
            if !deferred_ids.is_empty() {
                self.task_manager
                    .notify_auto_wake_deferred(session_id, deferred_ids);
            }
            return Ok(None);
        }
        let (completed, running_ids) = self
            .task_manager
            .drain_unconsumed_completions_with_running(session_id);
        if completed.is_empty() {
            self.task_manager.refund_auto_wake_budget(session_id);
            return Ok(None);
        }
        let completed_backup = completed.clone();
        let task_ids: Vec<String> = completed.iter().map(|c| c.id.clone()).collect();

        let (conversation_summary, summary_up_to_index) = self
            .store
            .get_session_metadata(session_id)
            .map(|m| (m.conversation_summary, m.summary_up_to_index))
            .unwrap_or((None, None));

        // Persist an initial pending snapshot BEFORE awaiting LLM connect/prefill
        // so reconnect polling immediately sees an active auto-continuation turn.
        let provisional_turn_id = uuid::Uuid::new_v4().to_string();
        let created_pending = if matches!(self.store.get_pending_stream(session_id), Ok(None)) {
            let mut pending =
                neomind_storage::PendingStreamState::new(session_id.to_string(), String::new())
                    .with_auto_continue(true);
            pending.turn_id = Some(provisional_turn_id.clone());
            self.store.save_pending_stream(&pending).is_ok()
        } else {
            false
        };

        let cancel_check = cancel_rx.clone();
        let safeguards = super::agent::StreamSafeguards::default().with_interrupt_signal(cancel_rx);
        let stream = match agent
            .continue_background_tasks_stream_events(
                completed,
                running_ids,
                conversation_summary,
                summary_up_to_index,
                safeguards,
            )
            .await
        {
            Ok(s) => {
                if *cancel_check.borrow() {
                    drop(s);
                    if created_pending {
                        let _ = self
                            .store
                            .delete_pending_stream_if_turn(session_id, &provisional_turn_id);
                    }
                    let _ = self.persist_history(session_id).await;
                    return Ok(None);
                }
                s
            }
            Err(e) => {
                if created_pending {
                    let _ = self
                        .store
                        .delete_pending_stream_if_turn(session_id, &provisional_turn_id);
                }
                self.task_manager.refund_auto_wake_budget(session_id);
                self.task_manager
                    .requeue_unconsumed_completions(session_id, completed_backup);
                return Err(e);
            }
        };

        let session_id_owned = session_id.to_string();
        let cancel_senders = self.cancel_senders.clone();
        let cancel_notify = self.cancel_notify.clone();
        let cancel_token = cancel_guard.token();

        let cleanup_stream = Box::pin(async_stream::stream! {
            let mut cancel_guard = cancel_guard;
            let mut stream = stream;
            while let Some(event) = stream.next().await {
                yield event;
            }
            Self::remove_cancel_sender_if_token(
                &cancel_senders,
                Some(&cancel_notify),
                &session_id_owned,
                cancel_token,
            )
            .await;
            cancel_guard.mark_cleaned_up();
        });

        Ok(Some((task_ids, cleanup_stream, preempted)))
    }

    /// Process a message in a session with event streaming and optional LLM backend override.
    pub async fn process_message_events_with_backend(
        &self,
        session_id: &str,
        message: &str,
        backend_id: Option<&str>,
    ) -> Result<Pin<Box<dyn Stream<Item = AgentEvent> + Send>>> {
        self.process_message_events_with_backend_and_skills(
            session_id, message, backend_id, None, None, None,
        )
        .await
    }

    /// Process a message in a session with event streaming, optional backend override, and pinned skills.
    ///
    /// `selected_skills`: `None` = leave the session's pins untouched;
    /// `Some(list)` = replace the pins (an empty list clears them).
    /// `authorize_new_operation` / `content_nodes` travel with the message into
    /// atomic accept (no shared pending hops).
    pub async fn process_message_events_with_backend_and_skills(
        &self,
        session_id: &str,
        message: &str,
        backend_id: Option<&str>,
        selected_skills: Option<&[String]>,
        authorize_new_operation: Option<crate::agent::task_continuity::AuthorizeNewOpSubmit>,
        content_nodes: Option<(Vec<serde_json::Value>, u32)>,
    ) -> Result<Pin<Box<dyn Stream<Item = AgentEvent> + Send>>> {
        self.process_message_events_inner(
            session_id,
            message,
            backend_id,
            authorize_new_operation,
            content_nodes,
            selected_skills,
            None,
        )
        .await
    }

    /// Process a multimodal message with images in a session.
    pub async fn process_message_multimodal(
        &self,
        session_id: &str,
        message: &str,
        images: Vec<String>, // Base64 data URLs
    ) -> Result<super::agent::AgentResponse> {
        tracing::debug!(
            session_id = %session_id,
            image_count = images.len(),
            "SessionManager::process_message_multimodal"
        );
        self.wait_for_compaction_if_active(session_id, Self::CHAT_COMPACTION_WAIT_TIMEOUT)
            .await;
        self.refuse_if_clearing(session_id).await?;
        let agent = self.get_session(session_id).await?;
        let response = agent.process_multimodal(message, images).await?;

        // Update message history
        let messages = agent.history().await;
        self.session_messages
            .write()
            .await
            .insert(session_id.to_string(), messages.clone());

        // Persist history to database
        if let Err(e) = self.save_history(session_id, &messages) {
            tracing::error!(session_id = %session_id, error = %e, message = "Failed to save history");
        }

        Ok(response)
    }

    /// Process a multimodal message with optional LLM backend override.
    pub async fn process_message_multimodal_with_backend(
        &self,
        session_id: &str,
        message: &str,
        images: Vec<String>,
        backend_id: Option<&str>,
    ) -> Result<super::agent::AgentResponse> {
        self.wait_for_compaction_if_active(session_id, Self::CHAT_COMPACTION_WAIT_TIMEOUT)
            .await;
        self.refuse_if_clearing(session_id).await?;
        // If a specific backend is requested, configure the agent with it
        if let Some(backend) = backend_id {
            self.configure_agent_by_backend_id(session_id, backend)
                .await
                .map_err(|e| {
                    tracing::error!(backend_id = %backend, error = ?e, "Failed to configure agent with backend");
                    e
                })?;
        }

        // Check if images are provided and model supports vision
        if !images.is_empty() {
            let agent = self.get_session(session_id).await?;
            if !agent.llm_interface().supports_multimodal().await {
                // Text-only active model: a healthy vision companion can
                // describe the images and the turn continues as text.
                // Companion describes the images; the ORIGINAL message +
                // attachments still go to history (clean bubble), while the
                // LLM turn consumes the combined prompt via the one-shot
                // transient on the agent's LLM interface.
                match delegate_images_to_companion(message, &images).await {
                    Some(delegation) => {
                        apply_image_delegation(agent.llm_interface(), delegation).await;
                    }
                    None => {
                        return Err(super::error::NeoMindError::Validation(
                            "Current model does not support image input. Please select a vision-capable model or remove images before retrying."
                                .to_string(),
                        ));
                    }
                }
            }
        }

        self.process_message_multimodal(session_id, message, images)
            .await
    }

    /// Process a multimodal message (text + images) with streaming response and optional backend override.
    pub async fn process_message_multimodal_with_backend_stream(
        &self,
        session_id: &str,
        message: &str,
        images: Vec<String>,
        backend_id: Option<&str>,
    ) -> Result<Pin<Box<dyn Stream<Item = super::agent::AgentEvent> + Send>>> {
        self.process_message_multimodal_with_backend_stream_authorize(
            session_id, message, images, backend_id, None, None,
        )
        .await
    }

    /// Multimodal stream with optional `AuthorizeNewOperation` / content nodes
    /// traveling with the message into atomic accept.
    pub async fn process_message_multimodal_with_backend_stream_authorize(
        &self,
        session_id: &str,
        message: &str,
        images: Vec<String>,
        backend_id: Option<&str>,
        authorize_new_operation: Option<crate::agent::task_continuity::AuthorizeNewOpSubmit>,
        content_nodes: Option<(Vec<serde_json::Value>, u32)>,
    ) -> Result<Pin<Box<dyn Stream<Item = super::agent::AgentEvent> + Send>>> {
        self.process_message_multimodal_with_backend_and_skills_stream_authorize(
            session_id,
            message,
            images,
            backend_id,
            None,
            authorize_new_operation,
            content_nodes,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn process_message_multimodal_with_backend_and_skills_stream_authorize(
        &self,
        session_id: &str,
        message: &str,
        images: Vec<String>,
        backend_id: Option<&str>,
        selected_skills: Option<&[String]>,
        authorize_new_operation: Option<crate::agent::task_continuity::AuthorizeNewOpSubmit>,
        content_nodes: Option<(Vec<serde_json::Value>, u32)>,
    ) -> Result<Pin<Box<dyn Stream<Item = super::agent::AgentEvent> + Send>>> {
        self.process_message_multimodal_inner(
            session_id,
            message,
            images,
            backend_id,
            selected_skills,
            authorize_new_operation,
            content_nodes,
        )
        .await
    }

    /// Process a multimodal message (text + images) with streaming response.
    pub async fn process_message_multimodal_stream(
        &self,
        session_id: &str,
        message: &str,
        images: Vec<String>,
    ) -> Result<Pin<Box<dyn Stream<Item = super::agent::AgentEvent> + Send>>> {
        self.process_message_multimodal_stream_authorize(session_id, message, images, None, None)
            .await
    }

    /// Multimodal stream with authorization / content nodes traveling into atomic accept.
    pub async fn process_message_multimodal_stream_authorize(
        &self,
        session_id: &str,
        message: &str,
        images: Vec<String>,
        authorize_new_operation: Option<crate::agent::task_continuity::AuthorizeNewOpSubmit>,
        content_nodes: Option<(Vec<serde_json::Value>, u32)>,
    ) -> Result<Pin<Box<dyn Stream<Item = super::agent::AgentEvent> + Send>>> {
        self.process_message_multimodal_stream_authorize_and_skills(
            session_id,
            message,
            images,
            None,
            authorize_new_operation,
            content_nodes,
        )
        .await
    }

    async fn process_message_multimodal_stream_authorize_and_skills(
        &self,
        session_id: &str,
        message: &str,
        images: Vec<String>,
        selected_skills: Option<&[String]>,
        authorize_new_operation: Option<crate::agent::task_continuity::AuthorizeNewOpSubmit>,
        content_nodes: Option<(Vec<serde_json::Value>, u32)>,
    ) -> Result<Pin<Box<dyn Stream<Item = super::agent::AgentEvent> + Send>>> {
        self.process_message_multimodal_inner(
            session_id,
            message,
            images,
            None,
            selected_skills,
            authorize_new_operation,
            content_nodes,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    async fn process_message_multimodal_inner(
        &self,
        session_id: &str,
        message: &str,
        images: Vec<String>,
        backend_id: Option<&str>,
        selected_skills: Option<&[String]>,
        authorize_new_operation: Option<crate::agent::task_continuity::AuthorizeNewOpSubmit>,
        content_nodes: Option<(Vec<serde_json::Value>, u32)>,
    ) -> Result<Pin<Box<dyn Stream<Item = super::agent::AgentEvent> + Send>>> {
        self.wait_for_compaction_if_active(session_id, Self::CHAT_COMPACTION_WAIT_TIMEOUT)
            .await;
        self.refuse_if_clearing(session_id).await?;
        let agent = self.get_session(session_id).await?;

        // Create a cancel signal channel BEFORE backend switch / companion delegation /
        // skill pinning so rejected busy requests cannot mutate in-flight session state.
        let (cancel_tx, cancel_rx) = tokio::sync::watch::channel(false);
        let Some(cancel_token) = self
            .acquire_user_stream_cancel_sender(session_id, cancel_tx)
            .await
        else {
            return Err(NeoMindError::validation(
                "A response is already being generated for this session — wait for it to finish or cancel it first",
            ));
        };
        self.task_manager.reset_auto_wake_budget(session_id);

        // Guard immediately after registration so any early `?` error below
        // (or stream drop) automatically removes `cancel_token`.
        let session_id_owned = session_id.to_string();
        let cancel_senders = self.cancel_senders.clone();
        let cancel_notify = self.cancel_notify.clone();
        let mut guard = CancelSenderGuard::new(
            cancel_senders.clone(),
            cancel_notify.clone(),
            session_id_owned.clone(),
            cancel_token,
        );

        // Close TOCTOU window: re-check after acquiring the session busy slot
        // in case clear_history or compaction began concurrently.
        if let Err(e) = self.refuse_if_clearing(session_id).await {
            Self::remove_cancel_sender_if_token(
                &cancel_senders,
                Some(&cancel_notify),
                session_id,
                cancel_token,
            )
            .await;
            guard.mark_cleaned_up();
            return Err(e);
        }

        if let Some(backend) = backend_id
            && let Err(e) = self
                .configure_agent_by_backend_id(session_id, backend)
                .await
        {
            tracing::error!(backend_id = %backend, error = ?e, "Failed to configure agent with backend");
            Self::remove_cancel_sender_if_token(
                &cancel_senders,
                Some(&cancel_notify),
                session_id,
                cancel_token,
            )
            .await;
            guard.mark_cleaned_up();
            return Err(e);
        }

        // Validate multimodal support / companion delegation BEFORE mutating pinned skills.
        if !images.is_empty() && !agent.llm_interface().supports_multimodal().await {
            match delegate_images_to_companion(message, &images).await {
                Some(delegation) => {
                    apply_image_delegation(agent.llm_interface(), delegation).await;
                }
                None => {
                    Self::remove_cancel_sender_if_token(
                        &cancel_senders,
                        Some(&cancel_notify),
                        session_id,
                        cancel_token,
                    )
                    .await;
                    guard.mark_cleaned_up();
                    return Err(super::error::NeoMindError::Validation(
                        "Current model does not support image input. Please select a vision-capable model or remove images before retrying."
                            .to_string(),
                    ));
                }
            }
        }

        let prev_pinned = if let Some(skills) = selected_skills {
            let prev = agent.llm_interface().get_pinned_skills().await;
            agent.set_pinned_skills(skills.to_vec()).await;
            Some(prev)
        } else {
            None
        };

        let safeguards = super::agent::StreamSafeguards::default().with_interrupt_signal(cancel_rx);

        let stream = match agent
            .process_multimodal_stream_events_with_safeguards(
                message,
                images,
                safeguards,
                authorize_new_operation,
                content_nodes,
            )
            .await
        {
            Ok(s) => s,
            Err(e) => {
                let rolled = agent.rollback_pending_accept().await;
                let _ = agent.llm_interface().take_image_delegation_captions().await;
                let _ = agent.llm_interface().take_image_delegation_prompt().await;
                tracing::debug!(
                    session_id = %session_id,
                    rolled,
                    error = %e,
                    "multimodal stream setup failed; rolled back accept"
                );
                if let Some(prev) = prev_pinned {
                    agent.set_pinned_skills(prev).await;
                }
                Self::remove_cancel_sender_if_token(
                    &cancel_senders,
                    Some(&cancel_notify),
                    session_id,
                    cancel_token,
                )
                .await;
                guard.mark_cleaned_up();
                return Err(e);
            }
        };

        // Accept already ran inside process_multimodal_* (eager). Persist
        // BEFORE returning Ok so WS MessageReceived:accepted means the user
        // message is on disk — same contract as the text path.
        if let Err(e) = self.snapshot_history_at_turn_start(session_id).await {
            let rolled = agent.rollback_pending_accept().await;
            let _ = agent.llm_interface().take_image_delegation_captions().await;
            let _ = agent.llm_interface().take_image_delegation_prompt().await;
            if let Some(prev) = prev_pinned {
                agent.set_pinned_skills(prev).await;
            }
            tracing::warn!(
                session_id = %session_id,
                rolled,
                error = %e,
                "multimodal turn-start save failed; rolled back accept"
            );
            Self::remove_cancel_sender_if_token(
                &cancel_senders,
                Some(&cancel_notify),
                session_id,
                cancel_token,
            )
            .await;
            guard.mark_cleaned_up();
            return Err(e);
        }
        agent.clear_pending_accept_rollback().await;
        if let Some(skills) = selected_skills
            && !skills.is_empty()
        {
            let guard = self.skill_registry.read().await;
            for skill_id in skills {
                guard.record_usage(skill_id);
            }
        }

        // Move scopeguard into the returned stream so cancel sender is removed
        // on both natural stream end and early drop (matches text streaming path).
        let cleanup_stream = Box::pin(async_stream::stream! {
            let mut guard = guard;
            let mut stream = stream;
            while let Some(event) = stream.next().await {
                yield event;
            }
            Self::remove_cancel_sender_if_token(
                &cancel_senders,
                Some(&cancel_notify),
                &session_id_owned,
                cancel_token,
            )
            .await;
            guard.mark_cleaned_up();
        });

        Ok(cleanup_stream)
    }

    /// Get conversation history for a session.
    /// If session doesn't exist, returns empty history (soft fail for dirty data).
    /// History in the PERSISTED client form: images are served references
    /// (`/api/images/<file>`), not in-memory base64 data URLs. The HTTP
    /// history endpoint used to serialize `AgentMessage.images` verbatim —
    /// a session with a few 5MB photos answered every pull with tens of
    /// megabytes of base64, and disagreed with the WS replay (which sends
    /// no images at all). Reuses the exact save_history conversion, so
    /// images land on disk content-hash named (idempotent) and the client
    /// gets stable URLs.
    pub async fn get_history_for_client(
        &self,
        session_id: &str,
    ) -> Result<Vec<neomind_storage::SessionMessage>> {
        let messages = self.get_history(session_id).await?;
        Ok(Self::agent_messages_to_session_messages(&messages))
    }

    /// Persist server-extracted structured reply attachments onto the last
    /// assistant message of the session (both in-memory agent history and
    /// durable SessionStore), guarded against concurrent clear_history.
    pub async fn attach_attachments_to_last_assistant(
        &self,
        session_id: &str,
        attachments: Vec<serde_json::Value>,
    ) -> Result<bool> {
        if attachments.is_empty() || self.is_clearing(session_id) {
            return Ok(false);
        }
        let agent = self.get_session(session_id).await?;
        let updated = agent.set_last_assistant_attachments(attachments).await;
        if updated {
            self.persist_history(session_id).await?;
        }
        Ok(updated)
    }

    pub async fn get_history(&self, session_id: &str) -> Result<Vec<AgentMessage>> {
        // Try to get the session - this will restore from DB if needed
        match self.get_session(session_id).await {
            Ok(agent) => Ok(agent.history().await),
            Err(NeoMindError::NotFound(_)) => {
                // Session not found in memory or DB - might be dirty data
                // Return empty history instead of error
                tracing::warn!(session_id = %session_id, "Session not found, returning empty history");
                Ok(Vec::new())
            }
            Err(NeoMindError::Storage(e)) => {
                // Storage error (database corrupted, etc.) - try to load directly from store
                tracing::error!(session_id = %session_id, error = %e, "Storage error, trying direct load");
                // Try to load history directly from storage as a fallback
                match self.load_history(session_id) {
                    Ok(messages) => {
                        tracing::debug!(
                            count = messages.len(),
                            "Successfully loaded messages via direct load"
                        );
                        Ok(messages)
                    }
                    Err(load_err) => {
                        tracing::error!(error = %load_err, "Direct load also failed, returning empty history");
                        Ok(Vec::new())
                    }
                }
            }
            Err(e) => Err(e),
        }
    }

    /// Whether this session is mid-clear (new turns must refuse).
    fn is_clearing(&self, session_id: &str) -> bool {
        self.clearing_sessions
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .contains_key(session_id)
    }

    /// Whether this session is currently compacting history.
    pub fn is_compacting(&self, session_id: &str) -> bool {
        self.compacting_sessions
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .contains_key(session_id)
    }

    /// Whether a streaming turn is currently registered for this session.
    pub async fn is_streaming(&self, session_id: &str) -> bool {
        self.cancel_senders.read().await.contains_key(session_id)
    }

    /// Try to acquire the per-session compaction lock. Returns `None` if this
    /// session is already compacting or being cleared.
    pub fn try_begin_compacting(&self, session_id: &str) -> Option<CompactingGuard> {
        CompactingGuard::try_arm(
            &self.compacting_sessions,
            &self.clearing_sessions,
            session_id,
        )
    }

    /// Maximum time a new incoming chat turn waits for in-flight background compaction.
    const CHAT_COMPACTION_WAIT_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(160);

    /// Wait until any in-flight compaction for `session_id` finishes (or `timeout` elapses).
    ///
    /// Level-triggered via `watch`: subscribes under the lock and re-checks the
    /// latest state so a concurrent `CompactingGuard::drop` cannot miss a wakeup.
    pub async fn wait_for_compaction_if_active(
        &self,
        session_id: &str,
        timeout: std::time::Duration,
    ) {
        let deadline = tokio::time::Instant::now().checked_add(timeout);
        loop {
            if self.is_clearing(session_id) {
                return;
            }
            let rx_opt = {
                let map = self
                    .compacting_sessions
                    .lock()
                    .unwrap_or_else(|e| e.into_inner());
                map.get(session_id).map(|tx| tx.subscribe())
            };
            let Some(mut rx) = rx_opt else {
                return;
            };
            if *rx.borrow_and_update() {
                continue;
            }
            if let Some(dl) = deadline {
                let remaining = dl.saturating_duration_since(tokio::time::Instant::now());
                if remaining.is_zero() {
                    tracing::warn!(
                        session_id = %session_id,
                        timeout_secs = timeout.as_secs(),
                        "Timed out waiting for session compaction to finish"
                    );
                    return;
                }
                match tokio::time::timeout(remaining, rx.changed()).await {
                    Ok(_) => continue,
                    Err(_) => {
                        tracing::warn!(
                            session_id = %session_id,
                            timeout_secs = timeout.as_secs(),
                            "Timed out waiting for session compaction to finish"
                        );
                        return;
                    }
                }
            } else if rx.changed().await.is_err() {
                return;
            }
        }
    }

    /// Refuse new turns while `clear_history` or compaction is in flight.
    async fn refuse_if_clearing(&self, session_id: &str) -> Result<()> {
        if self.is_clearing(session_id) {
            return Err(NeoMindError::validation(
                "Session history is being cleared — wait for clear to finish before sending a new message",
            ));
        }
        if self.is_compacting(session_id) {
            return Err(NeoMindError::validation(
                "Session context is currently compacting — wait for compaction to finish before sending a new message",
            ));
        }
        Ok(())
    }

    /// Cancel any active stream and wait until its cancel-sender is gone.
    async fn cancel_and_await_stream(&self, session_id: &str) {
        let _ = self.cancel_session(session_id).await;
        // Poll until the stream wrapper removes its cancel sender (natural
        // end or CancelSenderGuard Drop). Bound wait so a wedged consumer
        // cannot block clear forever.
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(30);
        loop {
            if !self.cancel_senders.read().await.contains_key(session_id) {
                break;
            }
            if tokio::time::Instant::now() >= deadline {
                tracing::warn!(
                    session_id = %session_id,
                    "clear_history: stream cancel await timed out — proceeding with generation bump"
                );
                // Force-drop the registration so new turns are not stuck
                // behind a zombie sender after clear unmarks. Safe to be
                // unconditional: tokens are monotonic, so the zombie's own
                // later cleanup (old token) can never evict whatever newer
                // stream registers here.
                self.cancel_senders.write().await.remove(session_id);
                self.cancel_notify.notify_waiters();
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    }

    /// Clear conversation history for a session.
    ///
    /// Order (ledger-consistency): mark clearing (block new turns), cancel and
    /// await in-flight stream, acquire [`Self::history_io`], bump history
    /// generation and wipe memory, durable history clear, then durable
    /// op-ledger delete.
    ///
    /// DB failures propagate to the caller (no silent Ok). The clearing mark
    /// is Drop-safe ([`ClearingGuard`]) so Future cancel cannot leave the
    /// session stuck. Stale stream persists that observed a pre-clear
    /// generation are no-ops under `history_io`.
    pub async fn clear_history(&self, session_id: &str) -> Result<()> {
        if self.is_compacting(session_id) {
            return Err(NeoMindError::validation(
                "Session context is currently compacting — wait for compaction to finish before clearing history",
            ));
        }
        let agent = self.get_session(session_id).await?;

        // Atomically acquire the clearing mark iff no compaction is running.
        // Drop releases even on abort/cancel.
        let _clearing = ClearingGuard::try_arm(
            self.clearing_sessions.clone(),
            &self.compacting_sessions,
            session_id,
        )
        .ok_or_else(|| {
            NeoMindError::validation(
                "Session context is currently compacting — wait for compaction to finish before clearing history",
            )
        })?;

        self.cancel_and_await_stream(session_id).await;
        self.task_manager.clear_session_tasks(session_id).await;

        self.persist_clear_hooks.yield_after_clear_mark().await;

        // Serialize with persist_history so a snapshotted pre-clear generation
        // cannot save_history after we wipe disk.
        let _io = self.history_io.lock().await;

        // Generation bump happens inside clear_memory — any concurrent /
        // late persist_history that snapshotted the old generation skips
        // once it rechecks under history_io.
        agent.clear_history().await;

        self.session_messages
            .write()
            .await
            .insert(session_id.to_string(), Vec::new());

        self.store
            .clear_history(session_id)
            .map_err(|e| NeoMindError::Storage(format!("Failed to clear session history: {e}")))?;

        self.store.delete_op_ledger(session_id).map_err(|e| {
            NeoMindError::Storage(format!("Failed to clear op ledger on history clear: {e}"))
        })?;

        // [ghost-summary fix] Reset conversation summary so a cleared
        // session starts truly fresh.
        match self.store.get_session_metadata(session_id) {
            Ok(mut meta) => {
                if meta.conversation_summary.is_some() || meta.summary_up_to_index.is_some() {
                    meta.conversation_summary = None;
                    meta.summary_up_to_index = None;
                    if let Err(e) = self.store.save_session_metadata(session_id, &meta) {
                        tracing::error!(
                            session_id = %session_id,
                            error = %e,
                            message = "Failed to reset conversation summary on clear"
                        );
                    }
                }
            }
            Err(e) => {
                tracing::debug!(
                    session_id = %session_id,
                    error = %e,
                    "No session metadata to reset on clear"
                );
            }
        }

        Ok(())
        // _clearing Drop unmarks here (and on cancel/panic).
    }

    /// Turn-start history snapshot under the same guards as
    /// [`Self::persist_history`]: refuse while clearing, hold `history_io`,
    /// and refuse if history generation advanced (cleared mid-flight).
    ///
    /// Failures propagate so callers (WS MessageReceived) can reject the
    /// client request id instead of clearing the composer draft.
    async fn snapshot_history_at_turn_start(&self, session_id: &str) -> Result<()> {
        let agent = self.get_session(session_id).await?;
        Self::guarded_turn_start_save(
            &self.store,
            &self.history_io,
            &self.clearing_sessions,
            &agent,
            session_id,
            &self.persist_clear_hooks,
        )
        .await
    }

    /// Shared crash-window / multimodal turn-start save (Arcs for stream move).
    async fn guarded_turn_start_save(
        store: &Arc<SessionStore>,
        history_io: &Arc<tokio::sync::Mutex<()>>,
        clearing_sessions: &Arc<std::sync::Mutex<HashMap<String, ()>>>,
        agent: &Arc<Agent>,
        session_id: &str,
        persist_clear_hooks: &PersistClearHooks,
    ) -> Result<()> {
        if persist_clear_hooks.take_fail_next_turn_start_save() {
            return Err(NeoMindError::Storage(
                "Failed to save user message: injected test failure".into(),
            ));
        }
        let clearing = || {
            clearing_sessions
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .contains_key(session_id)
        };
        if clearing() {
            return Err(NeoMindError::validation(
                "Session history is being cleared — wait for clear to finish before sending a new message",
            ));
        }
        let generation = agent.history_generation().await;
        let messages = agent.history().await;
        let converted = Self::agent_messages_to_session_messages(&messages);

        let _io = history_io.lock().await;
        if clearing() {
            return Err(NeoMindError::validation(
                "Session history is being cleared — wait for clear to finish before sending a new message",
            ));
        }
        if agent.history_generation().await != generation {
            return Err(NeoMindError::validation(
                "Session history was cleared during turn start — message was not saved",
            ));
        }
        store.save_history(session_id, &converted).map_err(|e| {
            tracing::error!(
                session_id = %session_id,
                error = %e,
                "turn-start history snapshot failed"
            );
            NeoMindError::Storage(format!("Failed to save user message: {e}"))
        })?;
        Ok(())
    }

    /// Persist the current history for a session to the database.
    pub async fn persist_history(&self, session_id: &str) -> Result<()> {
        if self.is_clearing(session_id) {
            tracing::debug!(
                session_id = %session_id,
                "Skipping persist_history — session clear in progress"
            );
            return Ok(());
        }

        let (messages, generation) = match self.get_session(session_id).await {
            Ok(agent) => {
                let generation = agent.history_generation().await;
                (agent.history().await, Some((agent, generation)))
            }
            _ => {
                if let Some(cached) = self.session_messages.read().await.get(session_id) {
                    (cached.clone(), None)
                } else {
                    return Ok(());
                }
            }
        };

        // Optional test pause after snapshot / before history_io so clear can
        // interleave (the production race window this fix closes).
        self.persist_clear_hooks
            .yield_after_persist_snapshot()
            .await;

        // Hold history_io across generation recheck + save_history so clear
        // cannot wipe-and-lose to a stale rewrite that checked gen unlocked.
        let _io = self.history_io.lock().await;

        if self.is_clearing(session_id) {
            tracing::debug!(
                session_id = %session_id,
                "Skipping persist_history — session clear in progress (under history_io)"
            );
            return Ok(());
        }

        // Stale stream after clear: generation bumped → refuse rewrite.
        if let Some((agent, generation)) = generation.as_ref()
            && agent.history_generation().await != *generation
        {
            tracing::debug!(
                session_id = %session_id,
                "Skipping persist_history — history generation advanced (cleared)"
            );
            return Ok(());
        }

        // Authoritative end-of-turn persist. A failure here loses the
        // exchange on crash — log at ERROR so silent durability gaps are
        // visible. Still Ok(()) on purpose: the turn already reached the
        // user, and failing it now would misreport a delivered answer; the
        // pre-side-effect write-INTENT path stays the fail-closed one.
        if let Err(e) = self.save_history(session_id, &messages) {
            tracing::error!(
                session_id = %session_id,
                error = %e,
                "DURABILITY: end-of-turn history persist failed — exchange may be lost on crash"
            );
        }

        // Persist minimal op ledger via the single versioned commit path.
        // Never snapshot-then-write out-of-band: that raced with mid-turn
        // write-intent commits and could clobber newer durable intent.
        // Untrusted sessions skip entirely so empty memory cannot replace
        // a failed on-disk ledger (explicit clear_history recovers).
        if let Some((agent, generation)) = generation {
            if agent.history_generation().await != generation {
                tracing::debug!(
                    session_id = %session_id,
                    "Skipping op ledger persist — history generation advanced (cleared)"
                );
            } else if agent.op_ledger_untrusted().await {
                tracing::debug!(
                    session_id = %session_id,
                    "Skipping op ledger persist — untrusted until clear/recover"
                );
            } else if let Err(e) = agent.commit_op_ledger_now().await {
                // Distinct from history loss above: the durable ledger is
                // now staler than memory until the next successful persist
                // (write-intent commits before side effects are unaffected).
                tracing::error!(
                    session_id = %session_id,
                    error = %e,
                    "DURABILITY: op-ledger terminal persist failed — ledger stale until next persist"
                );
            }
        }

        // Update preview from first user message if not already set
        if let Ok(mut metadata) = self.store.get_session_metadata(session_id)
            && (metadata.preview.is_none()
                || metadata.preview.as_ref().is_none_or(|p| p.is_empty()))
            && let Some(first_user_msg) = messages.iter().find(|m| m.role == "user")
        {
            let content = first_user_msg.content.trim();
            let preview = if content.chars().count() > 50 {
                format!("{}...", content.chars().take(50).collect::<String>())
            } else {
                content.to_string()
            };
            if !preview.is_empty() {
                metadata.preview = Some(preview);
                if let Err(e) = self.store.save_session_metadata(session_id, &metadata) {
                    tracing::debug!(
                        session_id = %session_id,
                        error = %e,
                        "Failed to save session preview"
                    );
                }
            }
        }

        Ok(())
    }

    /// Clean up invalid/empty sessions.
    ///
    /// Removes sessions that either:
    /// 1. Have corrupted history (can't load), or
    /// 2. Have no messages (empty sessions older than 1 hour)
    ///
    /// Returns the number of sessions cleaned up.
    pub async fn cleanup_invalid_sessions(&self) -> usize {
        let db_session_ids = match self.store.list_sessions() {
            Ok(ids) => ids,
            Err(_) => return 0,
        };

        let now = chrono::Utc::now().timestamp();
        let empty_session_threshold = 3600; // 1 hour in seconds

        let mut invalid_count = 0;
        for session_id in db_session_ids {
            // Check if session has valid history
            match self.load_history(&session_id) {
                Ok(messages) => {
                    // Session loaded successfully
                    if messages.is_empty() {
                        // Empty session - check if it's old enough to delete
                        if let Ok(Some(timestamp)) = self.store.get_session_timestamp(&session_id) {
                            let age_seconds = now - timestamp;
                            if age_seconds > empty_session_threshold {
                                tracing::debug!(session_id = %session_id, age = age_seconds, "Found empty session, removing");
                                let _ = self.delete_session_id(&session_id);
                                invalid_count += 1;
                            } else {
                                tracing::debug!(session_id = %session_id, age = age_seconds, "Skipping recent empty session");
                            }
                        }
                    }
                    // Session has messages, keep it
                }
                Err(e) => {
                    // Failed to load history. Only CORRUPTION-shaped errors
                    // delete: this handler is reachable over HTTP, and a
                    // transient IO / lock / disk-full failure used to
                    // PHYSICALLY DELETE the session and its entire history —
                    // irreversible loss from a blip. Anything not clearly a
                    // deserialization failure is kept and re-checked next
                    // cycle.
                    let msg = e.to_string().to_lowercase();
                    let corrupt = [
                        "deserialize",
                        "serde",
                        "json",
                        "corrupt",
                        "bincode",
                        "utf-8",
                        "invalid data",
                    ]
                    .iter()
                    .any(|k| msg.contains(k));
                    if corrupt {
                        tracing::warn!(session_id = %session_id, error = %e, "Found corrupted session, removing");
                        let _ = self.delete_session_id(&session_id);
                        invalid_count += 1;
                    } else {
                        tracing::warn!(session_id = %session_id, error = %e, "Session temporarily unreadable — keeping, will re-check next cycle");
                    }
                }
            }
        }

        invalid_count
    }

    /// Evict inactive sessions (older than specified seconds) from the in-memory cache.
    ///
    /// Preserves persistent session history in `SessionStore` (disk retention is
    /// controlled separately by `session_retention_hours`); evicted sessions are
    /// restored on-demand by `get_session()`. Sessions with an active in-flight
    /// stream are skipped.
    pub async fn cleanup_inactive(&self, max_age_seconds: i64) -> usize {
        let now = chrono::Utc::now().timestamp();
        let active_streams: std::collections::HashSet<String> =
            self.cancel_senders.read().await.keys().cloned().collect();
        let mut sessions = self.sessions.write().await;
        let mut to_remove = Vec::new();

        for (id, agent) in sessions.iter() {
            if active_streams.contains(id) {
                continue;
            }
            let state = agent.state().await;
            if now - state.last_activity > max_age_seconds {
                to_remove.push(id.clone());
            }
        }

        for id in &to_remove {
            sessions.remove(id);
            self.session_messages.write().await.remove(id);
        }

        to_remove.len()
    }
}

impl Default for SessionManager {
    fn default() -> Self {
        Self::new().unwrap_or_else(|e| {
            tracing::error!(error = %e, "Failed to create SessionManager, using in-memory only");
            Self {
                sessions: Arc::new(RwLock::new(HashMap::new())),
                session_messages: Arc::new(RwLock::new(HashMap::new())),
                store: SessionStore::open(":memory:").unwrap_or_else(|_| {
                    // Fallback to temp file if :memory: fails
                    let temp_path = std::env::temp_dir()
                        .join(format!("sessions_fallback_{}.redb", uuid::Uuid::new_v4()));
                    SessionStore::open(&temp_path).expect("Failed to create fallback session store")
                }),
                session_owners: Arc::new(std::sync::RwLock::new(HashMap::new())),
                default_config: AgentConfig::default(),
                default_llm_backend: Arc::new(RwLock::new(None)),
                tool_registry: Arc::new(RwLock::new(None)),
                skill_registry: crate::skills::create_shared_registry(None),
                cancel_senders: Arc::new(RwLock::new(HashMap::new())),
                cancel_notify: Arc::new(tokio::sync::Notify::new()),
                clearing_sessions: Arc::new(std::sync::Mutex::new(HashMap::new())),
                compacting_sessions: Arc::new(std::sync::Mutex::new(HashMap::new())),
                history_io: Arc::new(tokio::sync::Mutex::new(())),
                persist_clear_hooks: Arc::new(PersistClearHooks::default()),
                event_subscribers: Arc::new(RwLock::new(HashMap::new())),
                task_manager: Arc::new(crate::toolkit::shell::SessionTaskManager::new()),
            }
        })
    }
}

/// MIME subtype → file extension for persisted chat images. Mirrors the
/// images handler's allowed-extension list.
fn mime_to_ext(mime: &str) -> &'static str {
    match mime {
        "image/jpeg" | "image/jpg" => "jpg",
        "image/webp" => "webp",
        "image/gif" => "gif",
        "image/bmp" => "bmp",
        "image/tiff" => "tiff",
        _ => "png",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Real stream: cancel before first assistant → stamp terminal → save →
    /// reload keeps panel goalStatus/endReason (not lost when stamp would
    /// previously no-op with no assistant row).
    #[cfg(feature = "test-utils")]
    #[tokio::test]
    async fn early_interrupt_stream_save_reload_keeps_goal_status() {
        use crate::agent::StreamSafeguards;
        use crate::agent::task_continuity::StreamEndReason;
        use crate::agent::types::AgentInternalState;
        use crate::testing_helpers::mock_llm::{MockLlmRuntime, MockResponse};
        use crate::toolkit::registry::ToolRegistry;
        use futures::StreamExt;
        use neomind_core::llm::backend::LlmRuntime;

        let rt = MockLlmRuntime::new(vec![MockResponse::text(
            "should not land — cancel precedes first token",
        )]);
        let iface = crate::llm::LlmInterface::default();
        futures::executor::block_on(iface.set_llm(Arc::new(rt) as Arc<dyn LlmRuntime>));
        let state = Arc::new(tokio::sync::RwLock::new(AgentInternalState::new(
            "early-end-session".into(),
        )));
        state
            .write()
            .await
            .push_message(AgentMessage::user("please start the task"));

        let (cancel_tx, cancel_rx) = tokio::sync::watch::channel(false);
        cancel_tx.send(true).expect("pre-cancel");

        let stream = crate::agent::streaming::process_stream_events_with_safeguards(
            Arc::new(iface),
            state.clone(),
            Arc::new(ToolRegistry::new()),
            "please start the task",
            StreamSafeguards::default().with_interrupt_signal(cancel_rx),
            None,
            None,
            0,
        )
        .await
        .expect("stream");
        let mut saw_interrupted_end = false;
        let mut stream = stream;
        while let Some(ev) = stream.next().await {
            if let crate::agent::AgentEvent::End {
                end_reason: Some(StreamEndReason::Interrupted),
                goal_status: Some(_),
                ..
            } = ev
            {
                saw_interrupted_end = true;
            }
        }
        assert!(
            saw_interrupted_end,
            "live End must carry Interrupted + goal_status"
        );

        let memory = state.read().await.memory.clone();
        let last_live = memory
            .iter()
            .rev()
            .find(|m| m.role == "assistant")
            .expect("terminal assistant in memory");
        assert_eq!(last_live.end_reason, Some(StreamEndReason::Interrupted));
        assert!(last_live.goal_status.is_some());

        let manager = create_temp_manager();
        let sid = manager.create_session().await.unwrap();
        manager.save_history(&sid, &memory).unwrap();
        manager.sessions.write().await.remove(&sid);
        manager.session_messages.write().await.remove(&sid);

        let client = manager.get_history_for_client(&sid).await.unwrap();
        let last = client
            .iter()
            .rev()
            .find(|m| m.role == "assistant")
            .expect("terminal assistant after early End");
        assert_eq!(last.end_reason.as_deref(), Some("interrupted"));
        assert!(
            last.goal_status
                .as_ref()
                .and_then(|v| v.get("status"))
                .is_some(),
            "reload must keep stored goalStatus: {:?}",
            last.goal_status
        );
        let wire = serde_json::to_value(last).unwrap();
        assert_eq!(wire["endReason"], "interrupted");
        assert!(wire.get("goalStatus").is_some());
    }

    /// End → save → reload: stored goalStatus/endReason come back as-is.
    /// History must NOT recompute from live TaskState (fresh session has
    /// empty TaskState that would otherwise claim not_applicable).
    #[tokio::test]
    async fn goal_status_end_reason_persist_across_reload_as_is() {
        use crate::agent::task_continuity::{StreamEndReason, SystemGoalStatus};

        let manager = create_temp_manager();
        let sid = manager.create_session().await.unwrap();

        let stored = SystemGoalStatus::Incomplete {
            reason: "missing delivery".into(),
            operation_id: Some("op-42".into()),
        };
        let mut assistant = AgentMessage::assistant("done for now");
        assistant.goal_status = Some(stored.clone());
        assistant.end_reason = Some(StreamEndReason::Normal);

        manager
            .save_history(
                &sid,
                &[AgentMessage::user("please complete the task"), assistant],
            )
            .unwrap();

        // Evict so get_history restores from DB (empty live TaskState).
        manager.sessions.write().await.remove(&sid);
        manager.session_messages.write().await.remove(&sid);

        let client = manager.get_history_for_client(&sid).await.unwrap();
        let last = client.last().expect("assistant message");
        assert_eq!(last.role, "assistant");
        assert_eq!(last.end_reason.as_deref(), Some("normal"));
        let gs = last.goal_status.as_ref().expect("goalStatus stored");
        assert_eq!(gs["status"], "incomplete");
        assert_eq!(gs["reason"], "missing delivery");
        assert!(gs.get("level").is_none());
        assert_eq!(gs["operation_id"], "op-42");

        let wire = serde_json::to_value(last).unwrap();
        assert!(
            wire.get("goalStatus").is_some(),
            "history wire key must be camelCase goalStatus"
        );
        assert!(wire.get("endReason").is_some());
        assert!(wire.get("goal_status").is_none());

        let agent_msgs = manager.get_history(&sid).await.unwrap();
        let am = agent_msgs.last().unwrap();
        assert_eq!(am.goal_status.as_ref(), Some(&stored));
        assert_eq!(am.end_reason, Some(StreamEndReason::Normal));

        // Reloaded TaskState is default — must NOT overwrite stored message fields.
        let agent = manager.get_session(&sid).await.unwrap();
        let live = agent.history().await;
        assert_eq!(
            live.last().and_then(|m| m.goal_status.clone()),
            Some(stored),
            "reload must echo stored goalStatus, not recompute from TaskState"
        );
    }

    /// [crash window] The user's message must be on disk at TURN START —
    /// before any stream events are consumed. Pre-fix, everything lived in
    /// RAM until the end-of-turn persist: a kill -9 mid-turn (a window up to
    /// the 1200s stream timeout) silently dropped the exchange.
    #[tokio::test]
    async fn user_message_persists_at_turn_start_not_stream_end() {
        let manager = SessionManager::memory();
        let session_id = manager.create_session().await.unwrap();

        // No LLM configured: the stream falls back, but the user message is
        // pushed into memory BEFORE the stream is created — the snapshot must
        // have captured it by the time process_message_events returns.
        let stream = manager
            .process_message_events(&session_id, "冷库最近怎么样")
            .await
            .expect("stream must start");
        drop(stream); // do NOT consume the stream — crash right here

        let persisted = manager.store.load_history(&session_id).unwrap();
        assert!(
            persisted
                .iter()
                .any(|m| m.role == "user" && m.content.contains("冷库最近怎么样")),
            "user message must be durable at turn start, got {} messages: {:?}",
            persisted.len(),
            persisted.iter().map(|m| m.role.clone()).collect::<Vec<_>>()
        );
    }

    /// Helper to create a temporary SessionManager for tests
    fn create_temp_manager() -> SessionManager {
        let temp_dir = std::env::temp_dir();
        let test_path = temp_dir.join(format!("neomind_test_{}", uuid::Uuid::new_v4()));
        SessionManager::with_path(test_path).unwrap()
    }

    /// Isolated file-backed manager (no process singleton) for kill/reopen tests.
    fn create_isolated_file_manager(db_path: &std::path::Path) -> SessionManager {
        if let Some(parent) = db_path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let store = SessionStore::open_isolated(db_path).expect("open_isolated session store");
        SessionManager {
            sessions: Arc::new(RwLock::new(HashMap::new())),
            session_messages: Arc::new(RwLock::new(HashMap::new())),
            store,
            session_owners: Arc::new(std::sync::RwLock::new(HashMap::new())),
            default_config: AgentConfig::default(),
            default_llm_backend: Arc::new(RwLock::new(None)),
            tool_registry: Arc::new(RwLock::new(None)),
            skill_registry: crate::skills::create_shared_registry(None),
            cancel_senders: Arc::new(RwLock::new(HashMap::new())),
            cancel_notify: Arc::new(tokio::sync::Notify::new()),
            clearing_sessions: Arc::new(std::sync::Mutex::new(HashMap::new())),
            compacting_sessions: Arc::new(std::sync::Mutex::new(HashMap::new())),
            history_io: Arc::new(tokio::sync::Mutex::new(())),
            persist_clear_hooks: Arc::new(PersistClearHooks::default()),
            event_subscribers: Arc::new(RwLock::new(HashMap::new())),
            task_manager: Arc::new(crate::toolkit::shell::SessionTaskManager::new()),
        }
    }

    #[tokio::test]
    async fn test_session_manager_creation() {
        let manager = create_temp_manager();
        assert_eq!(manager.session_count().await, 0);
    }

    #[tokio::test]
    async fn test_create_session() {
        let manager = create_temp_manager();
        let session_id = manager.create_session().await.unwrap();

        assert_eq!(manager.session_count().await, 1);
        assert!(manager.get_session(&session_id).await.is_ok());
    }

    #[tokio::test]
    async fn test_get_or_create_session() {
        let manager = create_temp_manager();

        // Create a session with an ID that doesn't exist - should create new
        let new_id = manager
            .get_or_create_session(Some("non-existent-id".to_string()))
            .await;
        assert!(manager.get_session(&new_id).await.is_ok());

        // Get existing session
        let existing_id = manager.get_or_create_session(Some(new_id.clone())).await;
        assert_eq!(existing_id, new_id);
    }

    #[tokio::test]
    async fn test_create_session_with_options_overrides_only_provided_fields() {
        // Verify that CreateSessionOptions acts as a patch on top of
        // default_config: only Some(_) fields override, the rest inherits.
        let manager = create_temp_manager();

        let opts = CreateSessionOptions {
            system_prompt: Some("voice-assistant mode: short replies".to_string()),
            temperature: Some(0.1),
            model: None,        // inherit default
            enable_tools: None, // inherit default
            ..Default::default()
        };

        let session_id = manager.create_session_with_options(opts).await.unwrap();
        let agent = manager.get_session(&session_id).await.unwrap();
        let llm = agent.llm_interface();
        let sp = llm.get_system_prompt().await;

        assert_eq!(sp, "voice-assistant mode: short replies");
        // We don't have a direct temperature getter on the agent's LLM here
        // without poking at backend internals; the override is exercised
        // end-to-end in the API integration tests. The system_prompt check
        // above is the load-bearing assertion for the patch mechanism.
    }

    #[tokio::test]
    async fn test_create_session_with_options_suffix_appends_to_default() {
        // system_prompt_suffix appends to the platform default instead of
        // replacing it — page-scoped focus without losing the base prompt.
        let manager = create_temp_manager();
        let default_prompt = manager.default_config.system_prompt.clone();

        let opts = CreateSessionOptions {
            system_prompt_suffix: Some("## Current page focus: devices".to_string()),
            ..Default::default()
        };
        let session_id = manager.create_session_with_options(opts).await.unwrap();
        let agent = manager.get_session(&session_id).await.unwrap();
        let sp = agent.llm_interface().get_system_prompt().await;

        assert!(
            sp.starts_with(&default_prompt),
            "suffix must keep the platform default as the base"
        );
        assert!(sp.ends_with("## Current page focus: devices"));
        // And the merge must not mutate the manager default
        assert_eq!(manager.default_config.system_prompt, default_prompt);
    }

    #[tokio::test]
    async fn test_suffix_survives_into_streaming_chat_prompt() {
        // Regression (0.9.20): the streaming chat path builds its own
        // slim-template prompt and never read `system_prompt` — the
        // page-scoped suffix silently died in tool-enabled sessions. The
        // dedicated suffix slot must be appended by the streaming builder.
        let manager = create_temp_manager();
        let opts = CreateSessionOptions {
            system_prompt_suffix: Some("## Current page focus: dashboards".to_string()),
            ..Default::default()
        };
        let session_id = manager.create_session_with_options(opts).await.unwrap();
        let agent = manager.get_session(&session_id).await.unwrap();

        let streaming_prompt = agent
            .llm_interface()
            .build_system_prompt_with_tools(Some("list my boards"))
            .await;
        assert!(
            streaming_prompt.contains("## Current page focus: dashboards"),
            "streaming chat prompt must carry the session suffix"
        );
    }

    #[tokio::test]
    async fn test_restore_session_from_db_preserves_suffix_and_allowed_tools() {
        let manager = create_temp_manager();
        let opts = CreateSessionOptions {
            system_prompt_suffix: Some("## Current page focus: ext:vision-hub".to_string()),
            allowed_tools: vec!["shell".to_string(), "vision".to_string()],
            ..Default::default()
        };
        let session_id = manager.create_session_with_options(opts).await.unwrap();
        // Seed one persisted message so the redb `history` table exists as in real sessions.
        manager
            .store
            .save_history(
                &session_id,
                &[neomind_storage::SessionMessage::user("hello")],
            )
            .unwrap();
        let persisted = manager.store.get_session_metadata(&session_id).unwrap();
        assert_eq!(
            persisted.allowed_tools,
            vec!["shell".to_string(), "vision".to_string()]
        );
        assert_eq!(
            persisted.system_prompt_suffix.as_deref(),
            Some("## Current page focus: ext:vision-hub")
        );
        // Evict in-memory agent to force DB restore on next get_session().
        manager.sessions.write().await.remove(&session_id);

        let restored = manager.get_session(&session_id).await.unwrap();
        let streaming_prompt = restored
            .llm_interface()
            .build_system_prompt_with_tools(Some("hi"))
            .await;
        assert!(
            streaming_prompt.contains("Current page focus: ext:vision-hub"),
            "restored session streaming prompt must preserve system_prompt_suffix"
        );
    }

    #[tokio::test]
    async fn test_create_session_with_options_full_override_wins_over_suffix() {
        // An explicit system_prompt replaces wholesale; the suffix is ignored.
        let manager = create_temp_manager();
        let opts = CreateSessionOptions {
            system_prompt: Some("full override".to_string()),
            system_prompt_suffix: Some("appended?".to_string()),
            ..Default::default()
        };
        let session_id = manager.create_session_with_options(opts).await.unwrap();
        let agent = manager.get_session(&session_id).await.unwrap();
        assert_eq!(
            agent.llm_interface().get_system_prompt().await,
            "full override"
        );
    }

    #[tokio::test]
    async fn test_create_session_default_unchanged() {
        // Regression guard: callers using the original create_session()
        // path must observe identical behavior — default_config flows
        // through to the agent's system prompt.
        let manager = create_temp_manager();
        let session_id = manager.create_session().await.unwrap();
        let agent = manager.get_session(&session_id).await.unwrap();
        let sp = agent.llm_interface().get_system_prompt().await;
        // AgentConfig::default() hardcodes this string in agent/types.rs.
        assert_eq!(sp, AgentConfig::default().system_prompt);
    }

    #[tokio::test]
    async fn test_get_or_create_session_with_options_ignores_opts_for_existing() {
        // Critical safety property: when an existing session_id is passed,
        // opts MUST be ignored — otherwise a client retrying an open()
        // handshake could silently overwrite a long-running session's
        // system_prompt.
        let manager = create_temp_manager();

        // First call: create with custom prompt
        let sid = manager
            .get_or_create_session_with_options(
                None,
                CreateSessionOptions {
                    system_prompt: Some("original prompt".to_string()),
                    ..Default::default()
                },
            )
            .await;

        // Second call: same id, DIFFERENT prompt. Must NOT override.
        let sid_again = manager
            .get_or_create_session_with_options(
                Some(sid.clone()),
                CreateSessionOptions {
                    system_prompt: Some("different prompt".to_string()),
                    ..Default::default()
                },
            )
            .await;

        assert_eq!(sid, sid_again);
        let agent = manager.get_session(&sid).await.unwrap();
        let sp = agent.llm_interface().get_system_prompt().await;
        assert_eq!(sp, "original prompt");
    }

    #[tokio::test]
    async fn test_remove_session() {
        let manager = create_temp_manager();
        let session_id = manager.create_session().await.unwrap();

        manager.remove_session(&session_id).await.unwrap();
        assert_eq!(manager.session_count().await, 0);
        assert!(manager.get_session(&session_id).await.is_err());
    }

    #[tokio::test]
    async fn test_list_sessions() {
        let manager = create_temp_manager();

        manager.create_session().await.unwrap();
        manager.create_session().await.unwrap();

        let sessions = manager.list_sessions().await;
        assert_eq!(sessions.len(), 2);
    }

    #[tokio::test]
    async fn test_process_message() {
        let manager = create_temp_manager();
        let session_id = manager.create_session().await.unwrap();

        let response = manager
            .process_message(&session_id, "列出设备")
            .await
            .unwrap();
        assert!(!response.message.content.is_empty());
    }

    #[tokio::test]
    async fn test_get_history() {
        let manager = create_temp_manager();
        let session_id = manager.create_session().await.unwrap();

        manager
            .process_message(&session_id, "列出设备")
            .await
            .unwrap();

        let history = manager.get_history(&session_id).await.unwrap();
        assert!(history.len() >= 2); // user + assistant
    }

    #[tokio::test]
    async fn test_clear_history() {
        let manager = create_temp_manager();
        let session_id = manager.create_session().await.unwrap();

        manager
            .process_message(&session_id, "列出设备")
            .await
            .unwrap();
        manager.clear_history(&session_id).await.unwrap();

        let history = manager.get_history(&session_id).await.unwrap();
        assert_eq!(history.len(), 0);
    }

    #[tokio::test]
    async fn test_cleanup_inactive() {
        let manager = create_temp_manager();

        let _session_id = manager.create_session().await.unwrap();

        // Cleanup sessions older than 1 second (shouldn't remove active session)
        let removed = manager.cleanup_inactive(1).await;
        assert_eq!(removed, 0);
        assert_eq!(manager.session_count().await, 1);
    }

    #[tokio::test]
    async fn test_multiple_sessions_independent() {
        let manager = create_temp_manager();

        let session1 = manager.create_session().await.unwrap();
        let session2 = manager.create_session().await.unwrap();

        // Two different sessions should have distinct IDs
        assert_ne!(session1, session2);

        // Both should be retrievable independently
        let agent1 = manager.get_session(&session1).await.unwrap();
        let agent2 = manager.get_session(&session2).await.unwrap();

        // Histories should start empty and be independent
        let history1 = agent1.history().await;
        let history2 = agent2.history().await;
        assert_eq!(history1.len(), 0);
        assert_eq!(history2.len(), 0);

        // Verify session count reflects both sessions
        assert_eq!(manager.session_count().await, 2);

        // Removing one session should not affect the other
        manager.remove_session(&session1).await.unwrap();
        assert!(manager.get_session(&session2).await.is_ok());
        assert_eq!(manager.session_count().await, 1);
    }

    #[tokio::test]
    async fn test_cancel_session_mechanism() {
        let manager = create_temp_manager();

        // 1. No active stream → cancel returns false
        let cancelled = manager.cancel_session("nonexistent").await;
        assert!(
            !cancelled,
            "Canceling nonexistent session should return false"
        );

        // 2. Register a cancel sender, then cancel it
        let (tx, rx) = tokio::sync::watch::channel(false);
        manager.register_cancel_sender("test-session", tx).await;

        // Receiver should initially be false
        assert!(!*rx.borrow(), "Initial value should be false");

        // Cancel the session
        let cancelled = manager.cancel_session("test-session").await;
        assert!(cancelled, "Canceling registered session should return true");

        // Receiver should now be true
        assert!(*rx.borrow(), "After cancel, receiver should be true");

        // 3. Second cancel should return false (sender was removed)
        let cancelled = manager.cancel_session("test-session").await;
        assert!(
            !cancelled,
            "Second cancel should return false (sender removed)"
        );
    }

    #[tokio::test]
    async fn test_cancel_sender_cleanup_on_stream_end() {
        let manager = create_temp_manager();

        // Simulate: register sender, then cancel it
        let (tx, _rx) = tokio::sync::watch::channel(false);
        let token1 = manager
            .register_cancel_sender("stream-session", tx)
            .await
            .expect("register");

        // Verify registered and cancellable
        let cancelled = manager.cancel_session("stream-session").await;
        assert!(cancelled, "Should be able to cancel registered session");

        // While the cancelled stream has not yet finished unwinding (guard not dropped),
        // a concurrent second turn MUST NOT be allowed to register.
        let (tx_race, _rx_race) = tokio::sync::watch::channel(false);
        assert!(
            manager
                .register_cancel_sender("stream-session", tx_race)
                .await
                .is_none(),
            "Concurrent registration must be blocked until cancelled stream unwinds"
        );

        // Once the cancelled stream finishes and removes its token, a new turn can register.
        manager.remove_cancel_sender("stream-session", token1).await;

        let (tx2, _rx2) = tokio::sync::watch::channel(false);
        let token2 = manager
            .register_cancel_sender("stream-session", tx2)
            .await
            .expect("re-register after stream end");
        manager.remove_cancel_sender("stream-session", token2).await;

        // Now cancel should return false
        let cancelled = manager.cancel_session("stream-session").await;
        assert!(!cancelled, "After removal, cancel should return false");
    }

    /// Regression: if a stream wrapper is dropped WITHOUT being fully drained
    /// (client disconnect, downstream error), the cancel sender must still be
    /// removed from the map so a later `cancel_session` doesn't see a stale
    /// entry. Before the `CancelSenderGuard` fix, the cleanup code lived at
    /// the tail of `async_stream::stream! { ... }` and never ran on early drop.
    /// Regression: two concurrent `get_session` calls for the same session
    /// that's in the DB but not in memory MUST return the SAME `Arc<Agent>`.
    ///
    /// Before the double-checked-locking fix in `restore_session_from_db`,
    /// both calls would pass the read-lock check (session not present),
    /// both would build separate Agents, and both would insert. The second
    /// insert would win — the loser's caller would be left with a stale Arc
    /// whose subsequent state changes (memory updates, history appends)
    /// silently never reached the canonical map entry.
    #[tokio::test]
    async fn test_get_session_concurrent_restore_returns_same_arc() {
        let manager = create_temp_manager();

        // 1. Create a session so it's in the DB
        let session_id = manager.create_session().await.unwrap();

        // 2. Seed the history table (otherwise load_history fails on never-
        //    used sessions — unrelated to the race we're testing)
        manager
            .save_history(&session_id, &[AgentMessage::user("seed")])
            .unwrap();

        // 3. Evict it from the in-memory cache so the next get_session hits
        //    the restore path
        manager.sessions.write().await.remove(&session_id);

        // 3. Spawn N concurrent get_session calls — they'll all race through
        //    the read-lock miss and into restore_session_from_db
        let manager_arc = std::sync::Arc::new(manager);
        let mut handles = Vec::new();
        for _ in 0..8 {
            let m = manager_arc.clone();
            let sid = session_id.clone();
            handles.push(tokio::spawn(async move {
                m.get_session(&sid).await.expect("session must restore")
            }));
        }

        let mut agents = Vec::new();
        for h in handles {
            agents.push(h.await.unwrap());
        }

        // 4. All callers MUST have gotten the same Arc — race-condition-free
        let first_addr = Arc::as_ptr(&agents[0]);
        for (i, a) in agents.iter().enumerate() {
            assert_eq!(
                Arc::as_ptr(a),
                first_addr,
                "concurrent get_session caller {i} got a different Arc — TOCTOU regression",
            );
        }

        // 5. The map must hold that same Arc as the canonical entry
        let canonical = manager_arc
            .sessions
            .read()
            .await
            .get(&session_id)
            .cloned()
            .expect("session must be cached after restore");
        assert_eq!(
            Arc::as_ptr(&canonical),
            first_addr,
            "canonical map entry differs from what callers received",
        );
    }

    #[tokio::test]
    async fn test_cancel_sender_guard_removes_on_drop() {
        let manager = create_temp_manager();

        // Register a sender
        let (tx, _rx) = tokio::sync::watch::channel(false);
        let token = manager
            .register_cancel_sender("dropped-session", tx)
            .await
            .expect("register");

        // Drop a guard WITHOUT calling mark_cleaned_up — simulating early drop
        {
            let _guard = CancelSenderGuard::new(
                manager.cancel_senders.clone(),
                manager.cancel_notify.clone(),
                "dropped-session".to_string(),
                token,
            );
            // _guard goes out of scope here → Drop spawns a removal task
        }

        // Give the spawned cleanup task a chance to run
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;

        // The sender should have been removed by the Drop handler
        let cancelled = manager.cancel_session("dropped-session").await;
        assert!(
            !cancelled,
            "After guard drop, sender should be removed (cancel returns false)"
        );
    }

    /// Regression (identity-scoped cancel senders): a zombie wrapper left
    /// over from a timed-out clear holds an OLD token. When it finally ends,
    /// its cleanup must NOT evict a newer stream's registration — removal is
    /// owner-checked. Before the token fix both removed by bare session key,
    /// so the zombie could delete the next turn's sender (making it
    /// uncancellable) and let a third stream register concurrently.
    #[tokio::test]
    async fn test_stale_cancel_guard_cannot_evict_newer_registration() {
        let manager = create_temp_manager();

        // Stream 1 registers, then a timed-out clear force-drops the entry.
        let (tx1, _rx1) = tokio::sync::watch::channel(false);
        let stale_token = manager
            .register_cancel_sender("race-session", tx1)
            .await
            .expect("first registration");
        manager.cancel_senders.write().await.remove("race-session");

        // Stream 2 (the next turn) registers while stream 1's wrapper is
        // still alive.
        let (tx2, rx2) = tokio::sync::watch::channel(false);
        manager
            .register_cancel_sender("race-session", tx2)
            .await
            .expect("newer registration must succeed after force-drop");

        // Stream 1's wrapper finally ends: identity-checked cleanup runs with
        // the STALE token. It must leave stream 2's registration alone.
        SessionManager::remove_cancel_sender_if_token(
            &manager.cancel_senders,
            Some(&manager.cancel_notify),
            "race-session",
            stale_token,
        )
        .await;
        assert!(
            manager
                .cancel_senders
                .read()
                .await
                .contains_key("race-session"),
            "stale-token cleanup must not evict the newer registration"
        );

        // The newer stream stays cancellable.
        assert!(manager.cancel_session("race-session").await);
        assert!(*rx2.borrow());

        // And the matching token still removes normally.
        manager.cancel_senders.write().await.remove("race-session");
        assert!(
            !manager
                .cancel_senders
                .read()
                .await
                .contains_key("race-session"),
            "force/unconditional removal (clear path) still evicts"
        );
    }

    /// Regression: when the stream completes naturally and we call
    /// `mark_cleaned_up`, the Drop handler must NOT double-spawn a removal.
    #[tokio::test]
    async fn test_cancel_sender_guard_mark_cleaned_up_is_noop_on_drop() {
        let manager = create_temp_manager();

        let (tx, _rx) = tokio::sync::watch::channel(false);
        let token = manager
            .register_cancel_sender("clean-session", tx)
            .await
            .expect("register");

        // Simulate natural stream end: explicit removal + mark_cleaned_up
        {
            let mut guard = CancelSenderGuard::new(
                manager.cancel_senders.clone(),
                manager.cancel_notify.clone(),
                "clean-session".to_string(),
                token,
            );
            manager.remove_cancel_sender("clean-session", token).await;
            guard.mark_cleaned_up();
            // guard drops here — Drop should be a no-op
        }

        // Map should remain empty for this session
        assert!(
            !manager
                .cancel_senders
                .read()
                .await
                .contains_key("clean-session"),
            "mark_cleaned_up should suppress the Drop-spawned removal"
        );
    }

    /// GPT tip e328cf9f P1: `load_op_ledger` must Err on non-missing table
    /// errors; `restore_session_from_db` must mark untrusted (not silent empty).
    ///
    /// Needs `neomind-storage/test-utils` (via this crate's `test-utils`) for
    /// the corrupt-table seam — never available in release builds.
    #[cfg(feature = "test-utils")]
    #[tokio::test]
    async fn op_ledger_load_table_error_marks_untrusted_via_get_session() {
        let manager = create_temp_manager();
        let session_id = manager.create_session().await.unwrap();
        manager
            .save_history(&session_id, &[AgentMessage::user("seed")])
            .unwrap();

        // Force a non-missing table error (type mismatch). Pre-fix this was
        // swallowed as Ok(None) and restore trusted an empty ledger.
        manager
            .session_store()
            .debug_corrupt_op_ledger_table_type()
            .unwrap();

        // Evict so the next get_session hits restore_session_from_db → load_op_ledger.
        manager.sessions.write().await.remove(&session_id);

        let agent = manager.get_session(&session_id).await.unwrap();
        assert!(
            agent.op_ledger_untrusted().await,
            "non-missing load_op_ledger error must fail closed via real restore path"
        );
    }

    /// GPT tip af5e3548: clear blocks new turns while in flight.
    #[tokio::test]
    async fn clear_history_blocks_new_turns_while_clearing() {
        let manager = create_temp_manager();
        let session_id = manager.create_session().await.unwrap();
        manager
            .clearing_sessions
            .lock()
            .unwrap()
            .insert(session_id.clone(), ());
        match manager
            .process_message_events(&session_id, "hello during clear")
            .await
        {
            Err(err) => assert!(
                err.to_string().to_lowercase().contains("clear"),
                "got: {err}"
            ),
            Ok(_) => panic!("new turns must refuse mid-clear"),
        }
        manager
            .clearing_sessions
            .lock()
            .unwrap()
            .remove(&session_id);
    }

    /// MessageReceived reject path: session busy (active cancel sender).
    #[tokio::test]
    async fn process_events_rejects_when_session_busy() {
        let manager = create_temp_manager();
        let session_id = manager.create_session().await.unwrap();
        let (tx, _rx) = tokio::sync::watch::channel(false);
        manager
            .register_cancel_sender(&session_id, tx)
            .await
            .expect("first registration");
        match manager
            .process_message_events(&session_id, "second turn")
            .await
        {
            Err(err) => assert!(
                err.to_string().contains("already being generated"),
                "got: {err}"
            ),
            Ok(_) => panic!("busy session must reject new turns"),
        }
    }

    /// MessageReceived reject path: turn-start save failure (injected).
    #[tokio::test]
    async fn process_events_rejects_when_turn_start_save_fails() {
        let manager = create_temp_manager();
        let session_id = manager.create_session().await.unwrap();
        manager.persist_clear_hooks.arm_fail_next_turn_start_save();
        match manager.process_message_events(&session_id, "hello").await {
            Err(err) => {
                let msg = err.to_string().to_lowercase();
                assert!(
                    msg.contains("save") || msg.contains("storage"),
                    "expected save/storage failure, got: {err}"
                );
            }
            Ok(_) => panic!("turn-start save failure must reject"),
        }
    }

    /// Save fail → reject rolls back accept; retry must not duplicate the user msg.
    #[tokio::test]
    async fn turn_start_save_fail_retry_does_not_duplicate_user_message() {
        let manager = create_temp_manager();
        let session_id = manager.create_session().await.unwrap();
        let agent = manager.get_session(&session_id).await.unwrap();

        manager.persist_clear_hooks.arm_fail_next_turn_start_save();
        let err = match manager
            .process_message_events(&session_id, "hello once")
            .await
        {
            Err(e) => e,
            Ok(_) => panic!("injected save failure must reject"),
        };
        let msg = err.to_string().to_lowercase();
        assert!(
            msg.contains("save") || msg.contains("storage"),
            "got: {err}"
        );

        let after_fail = agent.history().await;
        assert!(
            after_fail
                .iter()
                .all(|m| m.content.as_ref() != "hello once"),
            "rolled-back accept must leave no user message: {after_fail:?}"
        );
        let disk_empty = manager
            .load_history(&session_id)
            .map(|h| h.is_empty())
            .unwrap_or(true);
        assert!(disk_empty, "DB must stay empty when save failed");

        // Hook is one-shot; retry persists exactly one user message.
        let _stream = manager
            .process_message_events(&session_id, "hello once")
            .await
            .expect("retry after save fail");
        drop(_stream);

        let hist = agent.history().await;
        let user_hits: Vec<_> = hist
            .iter()
            .filter(|m| m.role == "user" && m.content.as_ref() == "hello once")
            .collect();
        assert_eq!(
            user_hits.len(),
            1,
            "retry must not duplicate user message: {hist:?}"
        );
    }

    /// Confirm submit + save fail must restore pending confirm / clear grant;
    /// retry consumes confirm once (no double-exec grant).
    #[tokio::test]
    async fn confirm_save_fail_retry_keeps_auth_no_double_exec() {
        use crate::agent::task_continuity::{
            AuthorizeNewOpSubmit, StructuredResult, write_fingerprint,
        };

        let manager = create_temp_manager();
        let session_id = manager.create_session().await.unwrap();
        let agent = manager.get_session(&session_id).await.unwrap();

        let (op, fp, submit, turns_before) = agent
            .test_with_task_state_mut(|ts| {
                let fp = write_fingerprint("run_now", r#"{"agent_id":"A"}"#);
                let op = ts.begin_new_operation(
                    "run_now",
                    None,
                    r#"{"agent_id":"A"}"#,
                    Some(fp.clone()),
                );
                ts.mark_operation_running(&op);
                ts.complete_operation_unknown(
                    &op,
                    StructuredResult {
                        success: false,
                        summary: "interrupted".into(),
                        body: String::new(),
                        details_ref: None,
                    },
                );
                let req = ts.issue_or_reuse_confirm_request(&op, &fp, "run_now", None);
                let submit = AuthorizeNewOpSubmit {
                    request_id: req.request_id,
                    prior_operation_id: req.prior_operation_id,
                    write_fingerprint: req.write_fingerprint,
                };
                let turns = ts.turn_count;
                (op, fp, submit, turns)
            })
            .await;

        manager.persist_clear_hooks.arm_fail_next_turn_start_save();
        let err = match manager
            .process_message_events_with_authorize(
                &session_id,
                "confirm re-run",
                Some(submit.clone()),
                None,
            )
            .await
        {
            Err(e) => e,
            Ok(_) => panic!("injected save failure must reject"),
        };
        assert!(
            err.to_string().to_lowercase().contains("save")
                || err.to_string().to_lowercase().contains("storage"),
            "got: {err}"
        );

        agent
            .test_with_task_state_mut(|ts| {
                assert_eq!(ts.turn_count, turns_before, "Turn must roll back");
                assert!(
                    ts.user_authorized_new_op.is_none(),
                    "grant must not stick after rejected save"
                );
                assert!(
                    ts.pending_confirm(&submit.request_id).is_some(),
                    "pending confirm restored for retry"
                );
                assert_eq!(ts.pending_confirm_requests.len(), 1);
            })
            .await;
        assert!(
            agent
                .history()
                .await
                .iter()
                .all(|m| m.content.as_ref() != "confirm re-run"),
            "confirm user message rolled back"
        );

        // Retry: confirm consumed once → single grant (no double-exec).
        let _stream = manager
            .process_message_events_with_authorize(
                &session_id,
                "confirm re-run",
                Some(submit.clone()),
                None,
            )
            .await
            .expect("retry after save fail");
        drop(_stream);

        agent
            .test_with_task_state_mut(|ts| {
                assert_eq!(ts.turn_count, turns_before + 1);
                assert!(
                    ts.pending_confirm(&submit.request_id).is_none(),
                    "confirm consumed exactly once on successful retry"
                );
                let grant = ts
                    .user_authorized_new_op
                    .as_ref()
                    .expect("single grant after one successful accept");
                assert_eq!(grant.prior_operation_id, op);
                assert_eq!(grant.write_fingerprint, fp);
            })
            .await;
        let user_hits = agent
            .history()
            .await
            .iter()
            .filter(|m| m.role == "user" && m.content.as_ref() == "confirm re-run")
            .count();
        assert_eq!(user_hits, 1);
    }

    /// accept confirm → clear history → save-fail rollback must leave
    /// history/ops/auth cleared (generation-bound AcceptRollback).
    #[tokio::test]
    async fn accept_clear_save_fail_rollback_stays_cleared() {
        use crate::agent::task_continuity::{
            AuthorizeNewOpSubmit, StructuredResult, write_fingerprint,
        };

        let manager = create_temp_manager();
        let session_id = manager.create_session().await.unwrap();
        let agent = manager.get_session(&session_id).await.unwrap();

        let submit = agent
            .test_with_task_state_mut(|ts| {
                let fp = write_fingerprint("run_now", r#"{"agent_id":"A"}"#);
                let op = ts.begin_new_operation(
                    "run_now",
                    None,
                    r#"{"agent_id":"A"}"#,
                    Some(fp.clone()),
                );
                ts.mark_operation_running(&op);
                ts.complete_operation_unknown(
                    &op,
                    StructuredResult {
                        success: false,
                        summary: "interrupted".into(),
                        body: String::new(),
                        details_ref: None,
                    },
                );
                let req = ts.issue_or_reuse_confirm_request(&op, &fp, "run_now", None);
                AuthorizeNewOpSubmit {
                    request_id: req.request_id,
                    prior_operation_id: req.prior_operation_id,
                    write_fingerprint: req.write_fingerprint,
                }
            })
            .await;

        agent
            .test_accept_user_message(AgentMessage::user("confirm re-run"), Some(submit))
            .await;
        agent
            .test_with_task_state_mut(|ts| {
                assert!(ts.user_authorized_new_op.is_some());
                assert!(!ts.operations.is_empty());
            })
            .await;
        assert_eq!(agent.history().await.len(), 1);

        manager.clear_history(&session_id).await.unwrap();
        assert!(agent.history().await.is_empty());

        // Save-fail path after clear: rollback must refuse / stay cleared.
        assert!(
            !agent.rollback_pending_accept().await,
            "clear invalidates accept rollback"
        );
        assert!(agent.history().await.is_empty());
        agent
            .test_with_task_state_mut(|ts| {
                assert!(ts.operations.is_empty(), "ops stay cleared");
                assert!(ts.user_authorized_new_op.is_none(), "auth stay cleared");
                assert!(ts.pending_confirm_requests.is_empty());
                assert_eq!(ts.turn_count, 0);
            })
            .await;
    }

    /// GPT tip af5e3548: clear cancels + awaits stream; stale persist cannot
    /// rewrite history/ledger after generation bump.
    #[tokio::test]
    async fn clear_history_cancels_stream_and_rejects_stale_persist() {
        let manager = create_temp_manager();
        let session_id = manager.create_session().await.unwrap();
        manager
            .save_history(&session_id, &[AgentMessage::user("before clear")])
            .unwrap();
        let agent = manager.get_session(&session_id).await.unwrap();
        // Put a durable ledger byte so clear must delete it.
        let ledger = br#"{"version":1,"operations":[],"write_ledger":[],"current_operation_id":"","turn_count":0}"#;
        manager
            .session_store()
            .save_op_ledger(&session_id, ledger)
            .unwrap();

        let (tx, mut rx) = tokio::sync::watch::channel(false);
        let token = manager
            .register_cancel_sender(&session_id, tx)
            .await
            .expect("register");

        let mgr = SessionManager {
            sessions: manager.sessions.clone(),
            session_messages: manager.session_messages.clone(),
            store: manager.store.clone(),
            session_owners: manager.session_owners.clone(),
            default_config: manager.default_config.clone(),
            default_llm_backend: manager.default_llm_backend.clone(),
            tool_registry: manager.tool_registry.clone(),
            skill_registry: manager.skill_registry.clone(),
            cancel_senders: manager.cancel_senders.clone(),
            cancel_notify: manager.cancel_notify.clone(),
            clearing_sessions: manager.clearing_sessions.clone(),
            compacting_sessions: manager.compacting_sessions.clone(),
            history_io: manager.history_io.clone(),
            persist_clear_hooks: manager.persist_clear_hooks.clone(),
            event_subscribers: manager.event_subscribers.clone(),
            task_manager: manager.task_manager.clone(),
        };
        let sid = session_id.clone();
        let clear_task = tokio::spawn(async move { mgr.clear_history(&sid).await });

        // Stream observes cancel, then removes its sender (stream end).
        tokio::time::timeout(std::time::Duration::from_secs(2), rx.changed())
            .await
            .expect("clear must cancel the active stream")
            .expect("watch channel");
        assert!(*rx.borrow());
        manager.remove_cancel_sender(&session_id, token).await;

        clear_task
            .await
            .expect("join")
            .expect("clear_history must succeed");

        assert!(agent.history().await.is_empty(), "memory wiped after clear");
        assert!(
            manager.load_history(&session_id).unwrap().is_empty(),
            "DB history cleared"
        );
        assert!(
            manager
                .session_store()
                .load_op_ledger(&session_id)
                .unwrap()
                .is_none(),
            "op ledger deleted on clear"
        );
        assert!(agent.history_generation().await >= 1);

        // Stale persist: generation already advanced — even if we re-inject
        // messages into the session_messages cache, live agent gen gate +
        // empty agent history means persist writes empty, not the old turn.
        manager.session_messages.write().await.insert(
            session_id.clone(),
            vec![AgentMessage::user("stale rewrite attempt")],
        );
        manager.persist_history(&session_id).await.unwrap();
        let disk = manager.load_history(&session_id).unwrap();
        assert!(
            disk.iter().all(|m| {
                let c = m.content.as_ref();
                c != "stale rewrite attempt" && c != "before clear"
            }),
            "post-clear persist must not resurrect pre-clear or stale cache text: {disk:?}"
        );
    }

    /// Workstream 2: real interleave — persist snapshots pre-clear generation,
    /// clear runs in the unlock gap, persist must not resurrect after recheck
    /// under `history_io` (not merely clear-then-persist).
    #[tokio::test]
    async fn persist_clear_interleaved_snapshot_does_not_resurrect() {
        let manager = create_temp_manager();
        let session_id = manager.create_session().await.unwrap();
        let seed = AgentMessage::user("before clear race");
        manager
            .save_history(&session_id, std::slice::from_ref(&seed))
            .unwrap();

        // Live agent memory holds the pre-clear turn (persist will snapshot it).
        let agent = manager.get_session(&session_id).await.unwrap();
        agent.restore_history(vec![seed.clone()]).await;
        assert_eq!(agent.history_generation().await, 0);

        let (entered, resume) = manager.persist_clear_hooks.install_persist_pause();
        let mgr = SessionManager {
            sessions: manager.sessions.clone(),
            session_messages: manager.session_messages.clone(),
            store: manager.store.clone(),
            session_owners: manager.session_owners.clone(),
            default_config: manager.default_config.clone(),
            default_llm_backend: manager.default_llm_backend.clone(),
            tool_registry: manager.tool_registry.clone(),
            skill_registry: manager.skill_registry.clone(),
            cancel_senders: manager.cancel_senders.clone(),
            cancel_notify: manager.cancel_notify.clone(),
            clearing_sessions: manager.clearing_sessions.clone(),
            compacting_sessions: manager.compacting_sessions.clone(),
            history_io: manager.history_io.clone(),
            persist_clear_hooks: manager.persist_clear_hooks.clone(),
            event_subscribers: manager.event_subscribers.clone(),
            task_manager: manager.task_manager.clone(),
        };
        let sid = session_id.clone();
        let persist_task = tokio::spawn(async move { mgr.persist_history(&sid).await });

        tokio::time::timeout(std::time::Duration::from_secs(2), entered.notified())
            .await
            .expect("persist must reach post-snapshot pause");

        // Clear runs while persist holds a stale snapshot outside history_io.
        manager.clear_history(&session_id).await.unwrap();
        assert!(agent.history().await.is_empty());
        assert!(manager.load_history(&session_id).unwrap().is_empty());
        assert!(agent.history_generation().await >= 1);

        resume.notify_one();
        persist_task
            .await
            .expect("join")
            .expect("persist_history must succeed (as no-op)");

        let disk = manager.load_history(&session_id).unwrap();
        assert!(
            disk.iter()
                .all(|m| m.content.as_ref() != "before clear race"),
            "interleaved stale persist must not resurrect pre-clear history: {disk:?}"
        );
        assert!(disk.is_empty(), "disk must stay cleared: {disk:?}");
    }

    /// Workstream 2: clearing mark is Drop-safe — abort mid-clear unmarks.
    #[tokio::test]
    async fn clear_history_mark_drop_safe_on_future_cancel() {
        let manager = create_temp_manager();
        let session_id = manager.create_session().await.unwrap();
        manager
            .save_history(&session_id, &[AgentMessage::user("seed")])
            .unwrap();

        let (entered, _resume) = manager.persist_clear_hooks.install_clear_hold();
        let mgr = SessionManager {
            sessions: manager.sessions.clone(),
            session_messages: manager.session_messages.clone(),
            store: manager.store.clone(),
            session_owners: manager.session_owners.clone(),
            default_config: manager.default_config.clone(),
            default_llm_backend: manager.default_llm_backend.clone(),
            tool_registry: manager.tool_registry.clone(),
            skill_registry: manager.skill_registry.clone(),
            cancel_senders: manager.cancel_senders.clone(),
            cancel_notify: manager.cancel_notify.clone(),
            clearing_sessions: manager.clearing_sessions.clone(),
            compacting_sessions: manager.compacting_sessions.clone(),
            history_io: manager.history_io.clone(),
            persist_clear_hooks: manager.persist_clear_hooks.clone(),
            event_subscribers: manager.event_subscribers.clone(),
            task_manager: manager.task_manager.clone(),
        };
        let sid = session_id.clone();
        let clear_task = tokio::spawn(async move { mgr.clear_history(&sid).await });

        tokio::time::timeout(std::time::Duration::from_secs(2), entered.notified())
            .await
            .expect("clear must arm mark then hold");
        assert!(
            manager.is_clearing(&session_id),
            "mark must be armed during mid-clear hold"
        );

        clear_task.abort();
        let join = clear_task.await;
        assert!(join.is_err(), "aborted clear Future must report cancel");

        assert!(
            !manager.is_clearing(&session_id),
            "ClearingGuard Drop must release mark after Future cancel"
        );

        // New turns must not see a leaked mid-clear refusal.
        if let Err(e) = manager
            .process_message_events(&session_id, "after aborted clear")
            .await
        {
            assert!(
                !e.to_string().to_lowercase().contains("being cleared"),
                "leaked clearing mark: {e}"
            )
        }
    }

    /// GPT tip af5e3548 P1: stale snapshot-then-write must not clobber a newer
    /// durable write-intent (store version gate + single commit path).
    #[tokio::test]
    async fn persist_history_interleaved_stale_snapshot_keeps_newer_intent() {
        use crate::agent::task_continuity::{OperationStatus, PersistedOpLedger, TaskState};

        let manager = create_temp_manager();
        let session_id = manager.create_session().await.unwrap();

        // Newer mid-turn write intent already on disk (version 2).
        let mut live = TaskState::default();
        let fp = "shell|neomind device command send --id cam-race";
        let op = live.begin_new_operation_for_owner(
            "shell",
            Some("cam-race".into()),
            r#"{"command":"neomind device command send --id cam-race"}"#,
            Some(fp.into()),
            Some("owner-race"),
        );
        live.mark_operation_running(&op);
        let mut newer = live.snapshot_op_ledger();
        newer.version = 2;
        assert_eq!(
            newer.operations.last().unwrap().status,
            OperationStatus::Unknown
        );
        let newer_bytes = serde_json::to_vec(&newer).unwrap();
        manager
            .session_store()
            .save_op_ledger(&session_id, &newer_bytes)
            .unwrap();

        // Stale empty persist_history snapshot (version 1) — pre-fix overwrite.
        let stale = PersistedOpLedger {
            version: 1,
            ..PersistedOpLedger::default()
        };
        let stale_bytes = serde_json::to_vec(&stale).unwrap();
        let err = manager
            .session_store()
            .save_op_ledger(&session_id, &stale_bytes)
            .expect_err("stale version must be rejected");
        assert!(
            err.to_string().contains("stale op ledger write rejected"),
            "got: {err}"
        );

        let loaded = manager
            .session_store()
            .load_op_ledger(&session_id)
            .unwrap()
            .unwrap();
        let kept: PersistedOpLedger = serde_json::from_slice(&loaded).unwrap();
        assert_eq!(kept.version, 2);
        assert_eq!(kept.operations.len(), 1);
        assert_eq!(kept.operations[0].status, OperationStatus::Unknown);
    }

    /// GPT tip af5e3548: DB op-ledger delete failure must surface to caller.
    #[cfg(feature = "test-utils")]
    #[tokio::test]
    async fn clear_history_propagates_op_ledger_delete_failure() {
        let manager = create_temp_manager();
        let session_id = manager.create_session().await.unwrap();
        manager
            .save_history(&session_id, &[AgentMessage::user("seed")])
            .unwrap();
        manager
            .session_store()
            .debug_corrupt_op_ledger_table_type()
            .unwrap();

        let err = manager
            .clear_history(&session_id)
            .await
            .expect_err("corrupt op_ledgers delete must not look like success");
        assert!(
            err.to_string().contains("op ledger") || err.to_string().contains("op_ledgers"),
            "got: {err}"
        );
        // Clearing flag must be released even on failure.
        assert!(!manager.is_clearing(&session_id));
        // New turns allowed again after failed clear unmarks.
        let stream = manager.process_message_events(&session_id, "after failed clear");
        // May succeed or fail on LLM — must not be the mid-clear refusal.
        if let Err(e) = stream.await {
            assert!(
                !e.to_string().to_lowercase().contains("being cleared"),
                "clearing flag leaked: {e}"
            );
        }
    }

    /// GPT tip af5e3548 P1: load-fail → chat (`persist_history`) → restart
    /// must still block writes; empty untrusted memory must not clear disk.
    #[cfg(feature = "test-utils")]
    #[tokio::test]
    async fn untrusted_persist_history_keeps_corrupt_ledger_across_restart() {
        use crate::agent::task_continuity::{MutatingGateOutcome, write_fingerprint};

        let manager = create_temp_manager();
        let session_id = manager.create_session().await.unwrap();
        manager
            .save_history(&session_id, &[AgentMessage::user("seed")])
            .unwrap();

        manager
            .session_store()
            .debug_write_op_ledger_raw(&session_id, b"not-json{{{")
            .unwrap();

        // load-fail → untrusted
        manager.sessions.write().await.remove(&session_id);
        let agent = manager.get_session(&session_id).await.unwrap();
        assert!(agent.op_ledger_untrusted().await);

        // chat end would call persist_history — must not replace corrupt bytes
        manager.persist_history(&session_id).await.unwrap();
        let disk = manager
            .session_store()
            .load_op_ledger(&session_id)
            .unwrap()
            .unwrap();
        assert_eq!(
            disk, b"not-json{{{",
            "persist_history must not write empty ledger over corrupt bytes"
        );

        // restart
        manager.sessions.write().await.remove(&session_id);
        let agent2 = manager.get_session(&session_id).await.unwrap();
        assert!(
            agent2.op_ledger_untrusted().await,
            "restart must still see untrusted after skipped persist"
        );

        // Writes still blocked (same gate the stream path uses).
        let mut state = crate::agent::types::AgentInternalState::new(session_id.clone());
        state.mark_op_ledger_untrusted();
        let args = serde_json::json!({"command":"neomind device command send --id cam-u"});
        let fp = write_fingerprint("shell", &args.to_string());
        match state.evaluate_mutating_gate_durable("shell", &args, &fp, None, 1) {
            MutatingGateOutcome::Block { .. } => {}
            other => panic!("untrusted after restart must Block writes, got {other:?}"),
        }
    }

    /// GPT tip Task3: kill mid-write-intent → drop DB handle → reopen → durable
    /// gate blocks auto-replay (production StoreOpLedgerCommit + restore path).
    #[tokio::test]
    async fn process_kill_mid_write_intent_reopen_db_blocks_auto_replay() {
        use crate::agent::task_continuity::{
            MutatingGateOutcome, OperationStatus, PersistedOpLedger, WriteDispatch,
            write_fingerprint,
        };

        let dir =
            std::env::temp_dir().join(format!("neomind_op_ledger_reopen_{}", uuid::Uuid::new_v4()));
        let db_path = dir.join("sessions.redb");
        let args = serde_json::json!({
            "command": "neomind device control cam-kill reboot"
        });
        let fp = write_fingerprint("shell", args["command"].as_str().unwrap());

        // Phase 1: live manager commits durable write-intent, then "dies".
        let session_id = {
            let manager = create_isolated_file_manager(&db_path);
            let session_id = manager.create_session().await.unwrap();
            // Ensure history table exists so reopen restore does not Err on
            // a missing table (create_session alone only stamps session id).
            manager
                .save_history(&session_id, &[AgentMessage::user("pre-kill seed")])
                .unwrap();
            let agent = manager.get_session(&session_id).await.unwrap();

            match agent
                .evaluate_mutating_gate_durable("shell", &args, &fp, Some("owner-kill"), 1)
                .await
            {
                MutatingGateOutcome::Proceed { .. } => {}
                other => panic!("intent commit must Proceed, got {other:?}"),
            }

            let bytes = manager
                .session_store()
                .load_op_ledger(&session_id)
                .unwrap()
                .expect("write intent must be on disk before side-effect");
            let snap: PersistedOpLedger = serde_json::from_slice(&bytes).unwrap();
            assert_eq!(
                snap.operations.last().unwrap().status,
                OperationStatus::Unknown,
                "persisted intent sanitizes Running → Unknown"
            );
            // Process kill: drop all handles (release redb file lock).
            drop(agent);
            drop(manager);
            session_id
        };

        // Phase 2: reopen same DB file (new process shape).
        let manager2 = create_isolated_file_manager(&db_path);
        let agent2 = manager2.get_session(&session_id).await.unwrap();
        assert!(
            !agent2.op_ledger_untrusted().await,
            "clean Unknown restore must be trusted"
        );
        assert!(
            !agent2.may_execute_write(&fp).await,
            "reopen must not auto-allow the interrupted write"
        );
        assert!(
            matches!(
                agent2.dispatch_mutating_write(&fp).await,
                WriteDispatch::InquireStatus { .. }
            ),
            "crash-window reopen must inquire — never auto re-side-effect"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// GPT tip Task3: clear deletes ledger; reopen must not resurrect intent.
    #[tokio::test]
    async fn clear_history_then_reopen_has_no_op_ledger_to_replay() {
        let dir = std::env::temp_dir().join(format!(
            "neomind_op_ledger_clear_reopen_{}",
            uuid::Uuid::new_v4()
        ));
        let db_path = dir.join("sessions.redb");
        let session_id = {
            let manager = create_isolated_file_manager(&db_path);
            let session_id = manager.create_session().await.unwrap();
            manager
                .save_history(&session_id, &[AgentMessage::user("pre-clear seed")])
                .unwrap();
            let agent = manager.get_session(&session_id).await.unwrap();
            let args = serde_json::json!({
                "command": "neomind device delete cam-clear"
            });
            let fp = crate::agent::task_continuity::write_fingerprint(
                "shell",
                args["command"].as_str().unwrap(),
            );
            let _ = agent
                .evaluate_mutating_gate_durable("shell", &args, &fp, Some("owner-clear"), 1)
                .await;
            assert!(
                manager
                    .session_store()
                    .load_op_ledger(&session_id)
                    .unwrap()
                    .is_some()
            );
            manager.clear_history(&session_id).await.unwrap();
            assert!(
                manager
                    .session_store()
                    .load_op_ledger(&session_id)
                    .unwrap()
                    .is_none()
            );
            drop(agent);
            drop(manager);
            session_id
        };
        let manager2 = create_isolated_file_manager(&db_path);
        let agent2 = manager2.get_session(&session_id).await.unwrap();
        assert!(!agent2.op_ledger_untrusted().await);
        assert!(
            manager2
                .session_store()
                .load_op_ledger(&session_id)
                .unwrap()
                .is_none()
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[cfg(test)]
mod extraction_parse_tests {
    use super::*;

    #[test]
    fn parses_standard_tagged_bullets() {
        let (u, k) = parse_extracted_facts(
            "- [user] prefers concise answers\n- [knowledge] MQTT broker runs on port 1883",
        );
        assert_eq!(u, vec!["prefers concise answers"]);
        assert_eq!(k, vec!["MQTT broker runs on port 1883"]);
    }

    #[test]
    fn strips_doubled_and_fullwidth_separators() {
        // The incident entry (2026-10-14): model doubled the separator and a
        // literal "- : 平台名称：" landed in KNOWLEDGE.md.
        let (_, k) = parse_extracted_facts("- [knowledge]: : 平台名称是 NeoMind 边缘平台");
        assert_eq!(k, vec!["平台名称是 NeoMind 边缘平台"]);
        let (u, _) = parse_extracted_facts("- [user]：喜欢深色主题");
        assert_eq!(u, vec!["喜欢深色主题"]);
    }

    #[test]
    fn template_word_fact_strips_only_standalone() {
        // The prompt's format table shows "[user] fact" — models copy it.
        let (u, _) = parse_extracted_facts("- [user] fact 用户偏好中文交流");
        assert_eq!(u, vec!["用户偏好中文交流"]);
        // ... but real words starting with "fact" must survive intact
        // (strip_prefix("fact") mangled "factory" → "ory").
        let (_, k) = parse_extracted_facts("- [knowledge] factory floor has 3 production lines");
        assert_eq!(k, vec!["factory floor has 3 production lines"]);
        let (_, k2) = parse_extracted_facts("- [knowledge] fact-checking workflow is manual");
        assert_eq!(k2, vec!["fact-checking workflow is manual"]);
    }

    #[test]
    fn tags_match_case_insensitively() {
        let (u, _) = parse_extracted_facts("- [USER] prefers dark mode\n- [Knowledge] uses MQTT");
        assert_eq!(u, vec!["prefers dark mode"]);
        let (_, k) = parse_extracted_facts("- [Knowledge] uses MQTT");
        assert_eq!(k, vec!["uses MQTT"]);
    }

    #[test]
    fn rejects_short_and_meta_facts() {
        let (u, k) = parse_extracted_facts(
            "- [user] 好\n\
             - [user] The assistant mentions weather forecasts\n\
             - [knowledge] assistant can help with dashboards\n\
             - [knowledge] The model uses MiniCPM\n\
             - [knowledge] devices report over MQTT every 20 seconds",
        );
        assert!(u.is_empty(), "short + meta user facts must be dropped");
        // CJK floor is 2: single-char interjections stay junk, a real
        // short Chinese fact survives the gate.
        let (u2, _) = parse_extracted_facts("- [user] 住上海\n- [user] 嗯");
        assert_eq!(u2, vec!["住上海"], "2+ char CJK facts must survive");
        assert_eq!(
            k,
            vec!["devices report over MQTT every 20 seconds"],
            "only the real fact survives"
        );
    }

    #[test]
    fn ignores_untagged_and_empty_lines() {
        let (u, k) = parse_extracted_facts(
            "Here are the facts:\n- untagged bullet\n- [user]\nrandom prose\n\n",
        );
        assert!(u.is_empty());
        assert!(k.is_empty());
    }

    /// Regression: "[knowledge]" is 11 BYTES; byte 11 lands mid-character
    /// on a 4th CJK char, and the old raw[..tag.len()] PANICKED — killing
    /// the spawned extraction task and losing every fact of that turn
    /// (the recurring "user_facts=1 persisted 0" signature).
    #[test]
    fn unlabeled_chinese_bullet_does_not_panic() {
        assert_eq!(strip_tag("- 今天天气很不错的样子哦", "[user]"), None);
        assert_eq!(strip_tag("• 四个汉字的行也安全", "[knowledge]"), None);
        assert!(strip_tag("- [user] 喜欢喝茶", "[user]").is_some());
        assert!(strip_tag("- [KNOWLEDGE] 温度阈值 25 度", "[knowledge]").is_some());
    }

    #[test]
    fn bullet_dot_variant_accepted() {
        let (u, _) = parse_extracted_facts("• [user] likes sailing on weekends");
        assert_eq!(u, vec!["likes sailing on weekends"]);
    }
}

#[cfg(test)]
mod companion_delegation_tests {
    use super::delegate_images_to_companion;
    use crate::llm_backends::{LlmBackendInstanceManager, set_instance_manager};
    use neomind_storage::{LlmBackendInstance, LlmBackendStore, LlmBackendType};
    use std::sync::Arc;

    fn test_store(tag: &str) -> Arc<LlmBackendStore> {
        let path =
            std::env::temp_dir().join(format!("neomind-deleg-{}-{}.redb", tag, std::process::id()));
        let _ = std::fs::remove_file(&path);
        LlmBackendStore::open(&path).expect("open test store")
    }

    /// Fake OpenAI-compatible /v1/chat/completions answering with a fixed
    /// description (raw-socket HTTP — this crate has no axum dependency;
    /// same pattern as the instance_manager auto-register test). Proves the
    /// companion runtime is actually queried and its text lands verbatim in
    /// the combined prompt.
    #[cfg(feature = "llamacpp")]
    async fn fake_vlm_server() -> (String, tokio::task::JoinHandle<()>) {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let body = r#"{"choices":[{"message":{"role":"assistant","content":"a red square and a green circle"},"finish_reason":"stop"}],"usage":{"prompt_tokens":1,"completion_tokens":1,"total_tokens":2},"created":0,"model":"fake-vlm","id":"x","object":"chat.completion"}"#;
        let h = tokio::spawn(async move {
            loop {
                let Ok((mut socket, _)) = listener.accept().await else {
                    break;
                };
                let mut buf = [0u8; 4096];
                let _ = socket.read(&mut buf).await;
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                let _ = socket.write_all(resp.as_bytes()).await;
            }
        });
        (format!("http://127.0.0.1:{}", addr.port()), h)
    }

    fn data_url() -> String {
        use base64::Engine;
        format!(
            "data:image/png;base64,{}",
            base64::engine::general_purpose::STANDARD.encode(b"fake-png-bytes")
        )
    }

    #[cfg(feature = "llamacpp")]
    #[serial_test::serial]
    #[tokio::test]
    async fn companion_descriptions_are_injected_into_the_prompt() {
        let (ep, _h) = fake_vlm_server().await;
        let manager = Arc::new(LlmBackendInstanceManager::new(test_store("ok")));
        let mut inst = LlmBackendInstance::new(
            "builtin-vlm-fake".into(),
            "FakeVLM".into(),
            LlmBackendType::LlamaCpp,
        );
        inst.endpoint = Some(ep);
        inst.capabilities.supports_multimodal = true;
        // Same protection the real spawn stamps: without runtime_api the
        // name-heuristic in ensure_instance_capabilities flips the flag back
        // to false on read (model name is not in its vision tables).
        inst.capabilities.multimodal_source = Some("runtime_api".to_string());
        manager.upsert_instance(inst).await.unwrap();
        set_instance_manager(manager);

        let combined = delegate_images_to_companion("what is in this picture?", &[data_url()])
            .await
            .expect("delegation must succeed with a healthy companion");
        assert!(combined.prompt.contains("what is in this picture?"));
        assert!(
            combined.prompt.contains("a red square and a green circle"),
            "companion text must land verbatim: {}",
            combined.prompt
        );
        assert!(combined.prompt.contains("[Image 1"));
        assert_eq!(combined.captions.len(), 1);
        assert!(
            combined.prompt.contains("/api/images/")
                || combined.prompt.contains("Pass the /api/images"),
            "delegated turns must expose durable paths for tools: {}",
            combined.prompt
        );
        assert!(
            combined.prompt.contains("annotate=true"),
            "delegated turns must guide one-step localization + annotation via vision(locate=..., annotate=true): {}",
            combined.prompt
        );
        assert!(
            !combined.prompt.contains("Do NOT call the vision tool"),
            "must not forbid vision/OCR when paths are available: {}",
            combined.prompt
        );
    }

    #[cfg(feature = "llamacpp")]
    #[serial_test::serial]
    #[tokio::test]
    async fn delegation_skips_decision_only_and_prefers_verified_companion_with_fallback() {
        let (endpoint, _h) = fake_vlm_server().await;
        let manager = Arc::new(LlmBackendInstanceManager::new(test_store(
            "companion-fallback",
        )));

        // 1. Decision-only d1-2b with supports_multimodal=true must NEVER be picked for captioning.
        let mut d1 =
            LlmBackendInstance::new("aaa-d1-2b".into(), "d1-2b".into(), LlmBackendType::LlamaCpp);
        d1.endpoint = Some("http://127.0.0.1:1".into());
        d1.model = "d1-2b".into();
        d1.capabilities.supports_multimodal = true;
        d1.capabilities.decision = Some(neomind_storage::llm_backends::DecisionCapabilities {
            decision_only: true,
            supports_vision: true,
            max_ctx: Some(8192),
            primitives: vec!["noul".into(), "boxes".into()],
        });
        manager.upsert_instance(d1).await.unwrap();

        // 2. Unverified dead Ollama backend (sorts alphabetically before healthy companion).
        let mut dead_ollama = LlmBackendInstance::new(
            "bbb-dead-ollama".into(),
            "Dead Ollama".into(),
            LlmBackendType::Ollama,
        );
        dead_ollama.endpoint = Some("http://127.0.0.1:1".into());
        dead_ollama.model = "missing:4b".into();
        dead_ollama.capabilities.supports_multimodal = true;
        manager.upsert_instance(dead_ollama).await.unwrap();

        // 3. Verified healthy external VLM companion.
        let mut healthy = LlmBackendInstance::new(
            "zzz-healthy-vlm".into(),
            "Healthy VLM".into(),
            LlmBackendType::LlamaCpp,
        );
        healthy.endpoint = Some(endpoint);
        healthy.model = "fake-vlm".into();
        healthy.capabilities.supports_multimodal = true;
        healthy.capabilities.multimodal_source = Some("runtime_api".into());
        manager.upsert_instance(healthy).await.unwrap();
        set_instance_manager(manager);

        let delegated = delegate_images_to_companion("describe", &[data_url()])
            .await
            .expect("delegation must skip decision_only and prefer healthy verified VLM");
        assert!(delegated.prompt.contains("a red square and a green circle"));
    }

    #[serial_test::serial]
    #[tokio::test]
    async fn no_companion_or_text_only_companion_means_no_delegation() {
        // No companion at all.
        let manager = Arc::new(LlmBackendInstanceManager::new(test_store("none")));
        set_instance_manager(manager.clone());
        assert!(
            delegate_images_to_companion("hi", &[data_url()])
                .await
                .is_none()
        );

        // A companion-lookalike WITHOUT the multimodal flag is skipped —
        // the flag is the vision contract, the id alone is not.
        let mut inst = LlmBackendInstance::new(
            "builtin-vlm-blind".into(),
            "Blind".into(),
            LlmBackendType::LlamaCpp,
        );
        inst.endpoint = Some("http://127.0.0.1:1".into());
        inst.capabilities.supports_multimodal = false;
        manager.upsert_instance(inst).await.unwrap();
        assert!(
            delegate_images_to_companion("hi", &[data_url()])
                .await
                .is_none()
        );
    }

    #[serial_test::serial]
    #[tokio::test]
    async fn env_off_restores_legacy_rejection() {
        // SAFETY: Test-scoped environment override serialized within the test harness.
        unsafe { std::env::set_var("NEOMIND_BUILTIN_VLM_DELEGATE", "off") };
        let manager = Arc::new(LlmBackendInstanceManager::new(test_store("off")));
        set_instance_manager(manager);
        let r = delegate_images_to_companion("hi", &[data_url()]).await;
        // SAFETY: Test-scoped environment override serialized within the test harness.
        unsafe { std::env::remove_var("NEOMIND_BUILTIN_VLM_DELEGATE") };
        assert!(
            r.is_none(),
            "kill switch must short-circuit before any call"
        );
    }

    #[serial_test::serial]
    #[tokio::test]
    async fn companion_selection_prefers_builtin_vlm_and_falls_back_to_non_active_multimodal() {
        use super::select_companion_instance;

        let manager = Arc::new(LlmBackendInstanceManager::new(test_store("fallback")));
        let mut active_text = LlmBackendInstance::new(
            "llamacpp-spark".into(),
            "Spark".into(),
            LlmBackendType::LlamaCpp,
        );
        active_text.is_active = true;
        active_text.capabilities.supports_multimodal = false;
        manager.upsert_instance(active_text).await.unwrap();

        let mut ext_vlm = LlmBackendInstance::new(
            "llamacpp-minicpm".into(),
            "MiniCPM".into(),
            LlmBackendType::LlamaCpp,
        );
        ext_vlm.model = "minicpm-v-4.7-1b".into();
        ext_vlm.endpoint = Some("http://127.0.0.1:1".into());
        ext_vlm.capabilities.supports_multimodal = true;
        ext_vlm.capabilities.multimodal_user_override = Some(true);
        manager.upsert_instance(ext_vlm).await.unwrap();

        let pick_fallback = select_companion_instance(&manager).map(|i| i.id);
        assert_eq!(pick_fallback.as_deref(), Some("llamacpp-minicpm"));

        let mut builtin_vlm = LlmBackendInstance::new(
            "builtin-vlm-minicpm-v-4.7-1b".into(),
            "Builtin VLM".into(),
            LlmBackendType::LlamaCpp,
        );
        builtin_vlm.model = "minicpm-v-4.7-1b".into();
        builtin_vlm.endpoint = Some("http://127.0.0.1:1".into());
        builtin_vlm.capabilities.supports_multimodal = true;
        builtin_vlm.capabilities.multimodal_source = Some("runtime_api".to_string());
        manager.upsert_instance(builtin_vlm).await.unwrap();

        let pick_builtin = select_companion_instance(&manager).map(|i| i.id);
        assert_eq!(
            pick_builtin.as_deref(),
            Some("builtin-vlm-minicpm-v-4.7-1b")
        );
    }

    #[cfg(feature = "llamacpp")]
    #[serial_test::serial]
    #[tokio::test]
    async fn companion_delegation_disables_thinking_and_retries_empty_caption() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let captured = Arc::new(tokio::sync::Mutex::new(Vec::<serde_json::Value>::new()));
        let captured_srv = captured.clone();
        let _h = tokio::spawn(async move {
            let mut chat_attempt = 0usize;
            loop {
                let Ok((mut socket, _)) = listener.accept().await else {
                    break;
                };
                let mut raw = Vec::new();
                let mut buf = [0u8; 4096];
                let mut content_len: Option<usize> = None;
                let mut header_end: Option<usize> = None;
                loop {
                    let Ok(n) = socket.read(&mut buf).await else {
                        break;
                    };
                    if n == 0 {
                        break;
                    }
                    raw.extend_from_slice(&buf[..n]);
                    if header_end.is_none()
                        && let Some(pos) = raw.windows(4).position(|w| w == b"\r\n\r\n")
                    {
                        header_end = Some(pos + 4);
                        let hdr = String::from_utf8_lossy(&raw[..pos]);
                        for line in hdr.lines() {
                            if let Some((k, v)) = line.split_once(':')
                                && k.eq_ignore_ascii_case("content-length")
                            {
                                content_len = v.trim().parse::<usize>().ok();
                            }
                        }
                    }
                    if let Some(end) = header_end
                        && raw.len() >= end + content_len.unwrap_or(0)
                    {
                        break;
                    }
                }
                let req_line = header_end
                    .and_then(|end| {
                        String::from_utf8_lossy(&raw[..end])
                            .lines()
                            .next()
                            .map(str::to_string)
                    })
                    .unwrap_or_default();
                let body = if req_line.contains("/v1/chat/completions") {
                    if let Some(end) = header_end
                        && let Ok(val) = serde_json::from_slice::<serde_json::Value>(&raw[end..])
                    {
                        captured_srv.lock().await.push(val);
                    }
                    chat_attempt += 1;
                    if chat_attempt == 1 {
                        r#"{"choices":[{"message":{"role":"assistant","content":"","reasoning_content":"still thinking..."},"finish_reason":"length"}],"usage":{"prompt_tokens":10,"completion_tokens":384,"total_tokens":394},"created":0,"model":"fake-vlm","id":"x1","object":"chat.completion"}"#
                    } else {
                        r#"{"choices":[{"message":{"role":"assistant","content":"an orange tabby cat"},"finish_reason":"stop"}],"usage":{"prompt_tokens":10,"completion_tokens":8,"total_tokens":18},"created":0,"model":"fake-vlm","id":"x2","object":"chat.completion"}"#
                    }
                } else {
                    r#"{"status":"ok","modalities":{"vision":true},"default_generation_settings":{"n_ctx":8192}}"#
                };
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                let _ = socket.write_all(resp.as_bytes()).await;
            }
        });

        let manager = Arc::new(LlmBackendInstanceManager::new(test_store("retry-thinking")));
        let mut inst = LlmBackendInstance::new(
            "builtin-vlm-thinking".into(),
            "ThinkingVLM".into(),
            LlmBackendType::LlamaCpp,
        );
        inst.endpoint = Some(format!("http://127.0.0.1:{}", addr.port()));
        inst.capabilities.supports_multimodal = true;
        inst.capabilities.multimodal_source = Some("runtime_api".to_string());
        manager.upsert_instance(inst).await.unwrap();
        set_instance_manager(manager);

        let delegated = delegate_images_to_companion("box the cat", &[data_url()])
            .await
            .expect("empty thinking-truncated caption must retry and succeed");
        assert!(delegated.prompt.contains("an orange tabby cat"));

        let reqs = captured.lock().await;
        assert_eq!(reqs.len(), 2, "must retry once on empty caption");
        assert_eq!(
            reqs[0]["chat_template_kwargs"]["enable_thinking"],
            serde_json::json!(false),
            "companion caption request must disable thinking: {}",
            reqs[0]
        );
        assert!(
            reqs[1]["max_tokens"].as_u64().unwrap_or(0) >= 1024,
            "retry must expand max_tokens to >= 1024: {}",
            reqs[1]
        );
    }
}

#[cfg(all(test, feature = "llamacpp"))]
#[path = "session_backend_request_tests.rs"]
mod backend_request_tests;

#[cfg(test)]
mod on_demand_memory_tests {
    use super::*;
    use crate::toolkit::{MemoryTool, ToolRegistry};
    use serde_json::json;

    #[tokio::test]
    async fn memory_toggle_is_session_local_and_survives_restore() {
        let dir = tempfile::tempdir().unwrap();
        let store = neomind_storage::MarkdownMemoryStore::new(dir.path());
        store.init().unwrap();
        store
            .write_file("user", "prefers Chinese responses")
            .await
            .unwrap();
        let store = Arc::new(RwLock::new(store));
        let mut registry = ToolRegistry::new();
        registry.register(Arc::new(MemoryTool::new(store.clone())));
        let registry = Arc::new(registry);
        let manager = SessionManager::memory();
        manager.set_tool_registry(registry.clone()).await;
        let a_id = manager.create_session().await.unwrap();
        let b_id = manager.create_session().await.unwrap();
        let a = manager.get_session(&a_id).await.unwrap();
        let b = manager.get_session(&b_id).await.unwrap();
        let read = json!({"action":"read", "target":"user"});
        assert!(
            a.execute_tool("memory", &read)
                .await
                .unwrap()
                .contains("Chinese")
        );
        manager.toggle_memory(&a_id, false).await.unwrap();
        assert!(
            a.execute_tool("memory", &read).await.is_err(),
            "cached read must also be blocked"
        );
        assert!(
            a.execute_tool(
                "memory",
                &json!({"action":"add", "target":"user", "content":"bad write"})
            )
            .await
            .is_err()
        );
        assert!(
            !a.llm_interface()
                .get_tool_definitions()
                .await
                .iter()
                .any(|d| d.name == "memory")
        );
        assert!(
            b.execute_tool("memory", &read)
                .await
                .unwrap()
                .contains("Chinese")
        );
        assert!(
            !registry.is_disabled("memory"),
            "shared registry must not be disabled"
        );
        manager
            .save_history(&a_id, &[AgentMessage::user("current chat task")])
            .unwrap();
        manager.sessions.write().await.remove(&a_id);
        let restored = manager.get_session(&a_id).await.unwrap();
        assert!(restored.execute_tool("memory", &read).await.is_err());
        manager.toggle_memory(&a_id, true).await.unwrap();
        assert!(
            restored
                .execute_tool("memory", &read)
                .await
                .unwrap()
                .contains("Chinese")
        );
        restored
            .execute_tool(
                "memory",
                &json!({"action":"add", "target":"session", "content":"session A task"}),
            )
            .await
            .unwrap();
        b.execute_tool(
            "memory",
            &json!({"action":"add", "target":"session", "content":"session B task"}),
        )
        .await
        .unwrap();
        let notes = json!({"action":"read", "target":"session"});
        let a_notes = restored.execute_tool("memory", &notes).await.unwrap();
        let b_notes = b.execute_tool("memory", &notes).await.unwrap();
        assert!(a_notes.contains("session A task") && !a_notes.contains("session B task"));
        assert!(b_notes.contains("session B task") && !b_notes.contains("session A task"));
        assert!(
            !store
                .read()
                .await
                .read_file("user")
                .await
                .unwrap()
                .contains("bad write")
        );
        registry.disable("memory");
        assert!(
            restored.execute_tool("memory", &read).await.is_err(),
            "global policy still applies"
        );
    }

    /// Count and preview come from the store without loading the history.
    /// The listing used to deserialize every session's whole history twice
    /// for them; on T4 that meant 81 sessions, 300KB tool results included,
    /// on every chat-input suggestion request.
    #[tokio::test]
    async fn listing_counts_and_previews_a_stored_history_without_loading_it() {
        use neomind_storage::SessionMessage;

        let manager = SessionManager::memory();
        // Registered and written straight to the store, so the manager holds
        // no in-memory copy of either session (as after a restart).
        let with_tool_output = "listing-with-tool-output".to_string();
        manager.store.save_session_id(&with_tool_output).unwrap();
        let history = vec![
            SessionMessage::user("把 200366 的照片发到墨水屏"),
            SessionMessage::assistant(""),
            SessionMessage::tool("call-1", "x".repeat(300_000)),
            SessionMessage::assistant("done"),
        ];
        manager
            .store
            .save_history(&with_tool_output, &history)
            .unwrap();
        let brief = "listing-brief".to_string();
        manager.store.save_session_id(&brief).unwrap();
        manager
            .store
            .save_history(&brief, &[SessionMessage::user("你好")])
            .unwrap();

        let infos = manager.list_sessions_with_info().await;
        let tool_session = infos
            .iter()
            .find(|i| i.session_id == with_tool_output)
            .expect("listed");
        assert_eq!(tool_session.message_count, 4);
        assert_eq!(
            tool_session.preview.as_deref(),
            Some("把 200366 的照片发到墨水屏")
        );
        let brief_info = infos
            .iter()
            .find(|i| i.session_id == brief)
            .expect("listed");
        assert_eq!(brief_info.message_count, 1);
        assert_eq!(brief_info.preview.as_deref(), Some("你好"));
    }

    /// A session that does not open with a user message (restored, imported)
    /// still gets its preview from further in.
    #[tokio::test]
    async fn listing_preview_finds_a_user_message_past_the_opening() {
        use neomind_storage::SessionMessage;

        let manager = SessionManager::memory();
        let session_id = "listing-late-user-message".to_string();
        manager.store.save_session_id(&session_id).unwrap();
        let mut history: Vec<SessionMessage> = (0..8)
            .map(|i| SessionMessage::assistant(format!("a{i}")))
            .collect();
        history.push(SessionMessage::user("第九条才是用户的话"));
        manager.store.save_history(&session_id, &history).unwrap();

        let infos = manager.list_sessions_with_info().await;
        assert_eq!(infos[0].message_count, 9);
        assert_eq!(infos[0].preview.as_deref(), Some("第九条才是用户的话"));
    }

    #[tokio::test]
    async fn compacting_guard_blocks_overlap_chat_and_clear_until_drop() {
        let manager = SessionManager::memory();
        let session_id = manager.create_session().await.unwrap();

        let guard = manager
            .try_begin_compacting(&session_id)
            .expect("first compacting lock must succeed");
        assert!(manager.is_compacting(&session_id));
        // Concurrent compaction must be rejected.
        assert!(manager.try_begin_compacting(&session_id).is_none());

        // Sending a new chat turn or clearing history must fail while compacting.
        let chat_err = manager.refuse_if_clearing(&session_id).await.unwrap_err();
        assert!(
            chat_err.to_string().to_lowercase().contains("compacting"),
            "unexpected refuse error: {chat_err}"
        );
        let clear_err = manager.clear_history(&session_id).await.unwrap_err();
        assert!(
            clear_err.to_string().to_lowercase().contains("compacting"),
            "unexpected clear error: {clear_err}"
        );

        drop(guard);
        assert!(!manager.is_compacting(&session_id));
        assert!(manager.refuse_if_clearing(&session_id).await.is_ok());
        assert!(manager.try_begin_compacting(&session_id).is_some());
    }

    #[tokio::test]
    async fn wait_for_compaction_unblocks_when_guard_drops() {
        let manager = SessionManager::memory();
        let session_id = manager.create_session().await.unwrap();

        let guard = manager
            .try_begin_compacting(&session_id)
            .expect("compacting lock must succeed");
        tokio::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
            drop(guard);
        });

        manager
            .wait_for_compaction_if_active(&session_id, std::time::Duration::from_secs(2))
            .await;
        assert!(!manager.is_compacting(&session_id));
        assert!(manager.refuse_if_clearing(&session_id).await.is_ok());
    }

    #[tokio::test]
    async fn wait_for_compaction_times_out_when_guard_held() {
        let manager = SessionManager::memory();
        let session_id = manager.create_session().await.unwrap();

        let _guard = manager
            .try_begin_compacting(&session_id)
            .expect("compacting lock must succeed");
        manager
            .wait_for_compaction_if_active(&session_id, std::time::Duration::from_millis(50))
            .await;
        let err = manager.refuse_if_clearing(&session_id).await.unwrap_err();
        assert!(
            err.to_string().to_lowercase().contains("compacting"),
            "unexpected error after wait timeout: {err}"
        );
    }

    #[test]
    fn clearing_and_compacting_guards_are_mutually_exclusive() {
        let manager = SessionManager::memory();
        let sid = "guard-mutex-test";
        let clearing = ClearingGuard::try_arm(
            manager.clearing_sessions.clone(),
            &manager.compacting_sessions,
            sid,
        )
        .expect("clearing guard must acquire when idle");
        assert!(manager.try_begin_compacting(sid).is_none());
        drop(clearing);

        let compacting = manager
            .try_begin_compacting(sid)
            .expect("compacting guard must acquire after clear finishes");
        assert!(
            ClearingGuard::try_arm(
                manager.clearing_sessions.clone(),
                &manager.compacting_sessions,
                sid,
            )
            .is_none()
        );
        drop(compacting);
    }

    #[tokio::test]
    async fn arm_stream_cancel_and_resume_after_compaction_keep_memory_clean() {
        let manager = SessionManager::memory();
        let session_id = manager.create_session().await.unwrap();
        let agent = manager.get_session(&session_id).await.unwrap();

        let (guard, rx) = manager
            .arm_stream_cancel(&session_id)
            .await
            .expect("must register cancel sender");
        assert!(manager.is_streaming(&session_id).await);
        assert!(!*rx.borrow());

        // Attempting resume without a configured LLM fails cleanly, without
        // inserting a synthetic "continue" user message into agent memory.
        let mem_before = agent.history().await.len();
        let res = manager
            .resume_message_events_after_compaction(&session_id, guard, rx)
            .await;
        assert!(res.is_err());
        assert_eq!(agent.history().await.len(), mem_before);

        // Guard was moved into resume_message_events_after_compaction and dropped on Err;
        // once spawned Drop cleanup runs, is_streaming clears.
        tokio::task::yield_now().await;
        for _ in 0..20 {
            if !manager.is_streaming(&session_id).await {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
        assert!(!manager.is_streaming(&session_id).await);
    }

    #[tokio::test]
    async fn busy_session_reject_does_not_overwrite_pinned_skills() {
        let manager = SessionManager::memory();
        let session_id = manager.create_session().await.unwrap();
        let agent = manager.get_session(&session_id).await.unwrap();

        agent
            .set_pinned_skills(vec!["weather-query".to_string()])
            .await;

        let (guard, _rx) = manager
            .arm_stream_cancel(&session_id)
            .await
            .expect("must acquire busy lock");

        // Concurrent text turn with empty selected_skills must reject and keep existing pin.
        let err_text = match manager
            .process_message_events_with_backend_and_skills(
                &session_id,
                "hi",
                None,
                Some(&[]),
                None,
                None,
            )
            .await
        {
            Err(e) => e,
            Ok(_) => panic!("busy session must reject concurrent text turn"),
        };
        assert!(err_text.to_string().contains("already being generated"));
        assert_eq!(
            agent.llm_interface().get_pinned_skills().await,
            vec!["weather-query".to_string()],
            "rejected busy text turn must NOT wipe active pinned skills"
        );

        // Concurrent multimodal turn with empty selected_skills must reject and keep existing pin.
        let err_mm = match manager
            .process_message_multimodal_with_backend_and_skills_stream_authorize(
                &session_id,
                "hi",
                vec![],
                None,
                Some(&[]),
                None,
                None,
            )
            .await
        {
            Err(e) => e,
            Ok(_) => panic!("busy session must reject concurrent multimodal turn"),
        };
        assert!(err_mm.to_string().contains("already being generated"));
        assert_eq!(
            agent.llm_interface().get_pinned_skills().await,
            vec!["weather-query".to_string()],
            "rejected busy multimodal turn must NOT wipe active pinned skills"
        );

        // Concurrent text/multimodal turn carrying another backend_id while busy must reject
        // BEFORE calling `configure_agent_by_backend_id`.
        let err_busy_backend = match manager
            .process_message_events_with_backend_and_skills(
                &session_id,
                "hi",
                Some("nonexistent-backend-while-busy"),
                Some(&[]),
                None,
                None,
            )
            .await
        {
            Err(e) => e,
            Ok(_) => panic!("busy session must reject concurrent turn with backend_id"),
        };
        assert!(
            err_busy_backend
                .to_string()
                .contains("already being generated")
        );

        drop(guard);
        // Wait for async drop cleanup of cancel_token before testing multimodal validation failure.
        for _ in 0..20 {
            if !manager.is_streaming(&session_id).await {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
        assert!(!manager.is_streaming(&session_id).await);

        // Multimodal validation failure (text-only model with image and no companion) must:
        // (1) leave `pinned_skills` untouched, and (2) synchronously clear the busy lock.
        let mm_err = match manager
            .process_message_multimodal_with_backend_and_skills_stream_authorize(
                &session_id,
                "inspect this",
                vec!["data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+X2eoAAAAASUVORK5CYII=".to_string()],
                None,
                Some(&[]),
                None,
                None,
            )
            .await
        {
            Err(e) => e,
            Ok(_) => panic!("unconfigured text-only session must reject multimodal images"),
        };
        assert!(
            mm_err.to_string().contains("does not support image input"),
            "unexpected error: {mm_err}"
        );
        assert_eq!(
            agent.llm_interface().get_pinned_skills().await,
            vec!["weather-query".to_string()],
            "failed multimodal validation must NOT overwrite pinned_skills"
        );
        assert!(
            !manager.is_streaming(&session_id).await,
            "failed multimodal validation must synchronously release busy lock"
        );
    }

    #[tokio::test]
    async fn initial_llm_setup_failure_rolls_back_accept_and_clears_delegation() {
        use neomind_core::llm::backend::{
            BackendCapabilities, BackendId, LlmError, LlmInput, LlmOutput, LlmRuntime, StreamChunk,
        };
        use std::pin::Pin;

        struct OverflowLlmRuntime;

        #[async_trait::async_trait]
        impl LlmRuntime for OverflowLlmRuntime {
            fn backend_id(&self) -> BackendId {
                BackendId::new("overflow-mock")
            }

            fn model_name(&self) -> &str {
                "overflow-model"
            }

            fn capabilities(&self) -> BackendCapabilities {
                BackendCapabilities {
                    streaming: true,
                    multimodal: true,
                    function_calling: false,
                    multiple_models: false,
                    max_context: Some(1),
                    modalities: vec!["text".to_string(), "image".to_string()],
                    reasoning: Default::default(),
                    supports_images: true,
                    thinking_display: false,
                }
            }

            async fn generate(&self, _input: LlmInput) -> std::result::Result<LlmOutput, LlmError> {
                Err(LlmError::Network("unexpected call".into()))
            }

            async fn generate_stream(
                &self,
                _input: LlmInput,
            ) -> std::result::Result<
                Pin<Box<dyn futures::Stream<Item = StreamChunk> + Send>>,
                LlmError,
            > {
                Err(LlmError::Network("unexpected stream call".into()))
            }

            fn max_context_length(&self) -> usize {
                1
            }
        }

        let manager = SessionManager::memory();
        let session_id = manager.create_session().await.unwrap();
        let agent = manager.get_session(&session_id).await.unwrap();
        agent.set_custom_llm(Arc::new(OverflowLlmRuntime)).await;

        // 1. Text turn-start save failure must roll back accept_user_message.
        manager.persist_clear_hooks.arm_fail_next_turn_start_save();
        let text_err = manager
            .process_message_events_with_backend_and_skills(
                &session_id,
                "hello rollback",
                None,
                None,
                None,
                None,
            )
            .await;
        assert!(text_err.is_err(), "turn-start save failure must return Err");
        assert!(
            agent.history().await.is_empty(),
            "failed text turn-start save must roll back accepted user message"
        );

        // 2. Multimodal turn-start save failure on context-overflow path must both
        //    roll back accept_user_message AND consume/clear staged image delegation.
        agent
            .llm_interface()
            .set_image_delegation_prompt("stale delegated prompt".into())
            .await;
        agent
            .llm_interface()
            .set_image_delegation_captions(vec!["stale caption".into()])
            .await;
        manager.persist_clear_hooks.arm_fail_next_turn_start_save();
        let mm_err = manager
            .process_message_multimodal_with_backend_and_skills_stream_authorize(
                &session_id,
                "mm rollback",
                vec![],
                None,
                None,
                None,
                None,
            )
            .await;
        assert!(
            mm_err.is_err(),
            "multimodal turn-start save failure must return Err"
        );
        assert!(
            agent.history().await.is_empty(),
            "failed multimodal turn-start save must roll back accepted user message"
        );
        assert!(
            agent
                .llm_interface()
                .take_image_delegation_prompt()
                .await
                .is_none(),
            "failed/overflow multimodal setup must clear staged delegation prompt"
        );
        assert!(
            agent
                .llm_interface()
                .take_image_delegation_captions()
                .await
                .is_none(),
            "failed/overflow multimodal setup must clear staged delegation captions"
        );

        // 3. Even when turn-start save succeeds on context-overflow early return,
        //    stream_multimodal.rs must eagerly clear staged delegation prompt/captions.
        agent
            .llm_interface()
            .set_image_delegation_prompt("overflow prompt".into())
            .await;
        agent
            .llm_interface()
            .set_image_delegation_captions(vec!["overflow caption".into()])
            .await;
        let overflow_res = manager
            .process_message_multimodal_with_backend_and_skills_stream_authorize(
                &session_id,
                "mm overflow",
                vec![],
                None,
                None,
                None,
                None,
            )
            .await;
        assert!(
            overflow_res.is_ok(),
            "context-overflow early return yields structured error stream"
        );
        assert!(
            agent
                .llm_interface()
                .take_image_delegation_prompt()
                .await
                .is_none(),
            "context-overflow multimodal early return must consume staged delegation prompt"
        );
        assert!(
            agent
                .llm_interface()
                .take_image_delegation_captions()
                .await
                .is_none(),
            "context-overflow multimodal early return must consume staged delegation captions"
        );
    }

    #[tokio::test]
    async fn continue_after_background_tasks_guards_budget_drain_and_pending_cleanup() {
        let manager = SessionManager::memory();
        let session_id = manager.create_session().await.unwrap();
        let tm = manager.task_manager();

        // No completions -> Ok(None) without touching budget or leaving pending snapshot.
        let empty = manager
            .continue_after_background_tasks(&session_id)
            .await
            .unwrap();
        assert!(empty.is_none());
        assert!(
            matches!(manager.store.get_pending_stream(&session_id), Ok(None)),
            "empty auto-wake must not write a pending stream snapshot"
        );

        // Adopt a fast exiting task and wait for it to finish with unnotified completion.
        #[cfg(unix)]
        let mut cmd = tokio::process::Command::new("/bin/sh");
        #[cfg(unix)]
        cmd.arg("-c").arg("echo auto-wake-ok");
        #[cfg(windows)]
        let mut cmd = tokio::process::Command::new("cmd");
        #[cfg(windows)]
        cmd.arg("/C").arg("echo auto-wake-ok");
        cmd.stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped());
        let mut child = cmd.spawn().unwrap();
        let out_ring = std::sync::Arc::new(std::sync::Mutex::new(
            crate::toolkit::shell::tasks::ByteRing::new(1024),
        ));
        let err_ring = std::sync::Arc::new(std::sync::Mutex::new(
            crate::toolkit::shell::tasks::ByteRing::new(1024),
        ));
        let oh = {
            let mut pipe = child.stdout.take().unwrap();
            let ring = std::sync::Arc::clone(&out_ring);
            tokio::spawn(async move {
                use tokio::io::AsyncReadExt;
                let mut buf = [0u8; 256];
                while let Ok(n) = pipe.read(&mut buf).await {
                    if n == 0 {
                        break;
                    }
                    ring.lock().unwrap().push(&buf[..n]);
                }
            })
        };
        let eh = {
            let mut pipe = child.stderr.take().unwrap();
            let ring = std::sync::Arc::clone(&err_ring);
            tokio::spawn(async move {
                use tokio::io::AsyncReadExt;
                let mut buf = [0u8; 256];
                while let Ok(n) = pipe.read(&mut buf).await {
                    if n == 0 {
                        break;
                    }
                    ring.lock().unwrap().push(&buf[..n]);
                }
            })
        };
        tm.enable_session_handoff(&session_id);
        let adopted = tm.adopt_running_process(
            &session_id,
            "echo auto-wake-ok".to_string(),
            child,
            out_ring,
            err_ring,
            Some(oh),
            Some(eh),
            std::time::Instant::now(),
            0,
            std::time::Duration::from_secs(5),
        );
        assert!(
            matches!(
                adopted,
                crate::toolkit::shell::tasks::AdoptOutcome::Adopted(_)
            ),
            "expected task adoption to succeed once session handoff is enabled"
        );
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        while !tm.has_unconsumed_completions(&session_id) && std::time::Instant::now() < deadline {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        assert!(tm.has_unconsumed_completions(&session_id));

        // Exhaust auto-wake budget -> Ok(None) while keeping completion intact.
        for _ in 0..crate::toolkit::shell::tasks::MAX_CONSECUTIVE_AUTO_WAKES {
            assert!(tm.try_consume_auto_wake_budget(&session_id));
        }
        let capped = manager
            .continue_after_background_tasks(&session_id)
            .await
            .unwrap();
        assert!(capped.is_none());
        assert!(
            tm.has_unconsumed_completions(&session_id),
            "budget-exhausted auto-wake must leave completions unconsumed for Path A"
        );

        // Reset budget on unconfigured session (no LLM) -> returns Err, deletes pending
        // snapshot, refunds budget, and requeues completion with preserved stdout.
        tm.reset_auto_wake_budget(&session_id);
        let err = match manager.continue_after_background_tasks(&session_id).await {
            Ok(_) => panic!("expected LLM error when no working backend is configured"),
            Err(e) => e,
        };
        assert!(
            !err.to_string().is_empty(),
            "expected non-empty error: {err}"
        );
        assert!(
            matches!(manager.store.get_pending_stream(&session_id), Ok(None)),
            "failed auto-wake must clean up pre-created pending snapshot"
        );
        assert!(tm.has_unconsumed_completions(&session_id));
        // Budget must be refunded (still has all MAX_CONSECUTIVE_AUTO_WAKES slots).
        for _ in 0..crate::toolkit::shell::tasks::MAX_CONSECUTIVE_AUTO_WAKES {
            assert!(tm.try_consume_auto_wake_budget(&session_id));
        }
        let drained = tm.drain_unconsumed_completions(&session_id);
        assert_eq!(drained.len(), 1);
        assert!(drained[0].stdout.contains("auto-wake-ok"));
    }

    #[tokio::test]
    async fn user_stream_preempts_active_auto_continue_stream() {
        let manager = SessionManager::memory();
        let sid = manager.create_session().await.unwrap();

        let (guard, mut auto_rx) = manager
            .arm_stream_cancel_with_kind(&sid, true)
            .await
            .expect("arm auto_continue cancel");
        let preempted = manager
            .cancel_senders
            .read()
            .await
            .get(&sid)
            .map(|entry| std::sync::Arc::clone(&entry.preempted))
            .expect("active auto_continue entry must exist");
        assert!(
            !preempted.load(std::sync::atomic::Ordering::Acquire),
            "preempted must start false"
        );
        let releaser = tokio::spawn(async move {
            let _guard = guard;
            tokio::time::timeout(std::time::Duration::from_secs(2), auto_rx.changed())
                .await
                .expect("auto_continue must receive preempt interrupt")
                .expect("watch open");
            assert!(*auto_rx.borrow(), "preempt signal must set rx=true");
            // Explicitly drop guard (its Drop removes cancel_senders and notifies waiters).
        });

        let (user_tx, _user_rx) = tokio::sync::watch::channel(false);
        let user_token = tokio::time::timeout(
            std::time::Duration::from_secs(2),
            manager.acquire_user_stream_cancel_sender(&sid, user_tx),
        )
        .await
        .expect("acquire_user_stream_cancel_sender must not hang")
        .expect("user turn must preempt active auto_continue stream");

        releaser.await.expect("releaser join");
        assert!(
            preempted.load(std::sync::atomic::Ordering::Acquire),
            "preempted flag must become true when user stream preempts auto_continue"
        );
        assert!(
            !manager.task_manager().is_auto_wake_suppressed(&sid),
            "preempting auto_continue for a new user turn must NOT suppress future auto-wake"
        );
        manager.remove_cancel_sender(&sid, user_token).await;

        // Explicit cancel via cancel_session_stream must NOT mark preempted=true.
        let (guard2, _rx2) = manager
            .arm_stream_cancel_with_kind(&sid, true)
            .await
            .expect("re-arm auto_continue cancel");
        let preempted2 = manager
            .cancel_senders
            .read()
            .await
            .get(&sid)
            .map(|entry| std::sync::Arc::clone(&entry.preempted))
            .expect("second auto_continue entry");
        assert!(manager.cancel_session(&sid).await);
        assert!(
            !preempted2.load(std::sync::atomic::Ordering::Acquire),
            "explicit cancel_session must leave preempted=false"
        );
        drop(guard2);
    }

    #[tokio::test]
    async fn user_stream_does_not_preempt_another_user_stream() {
        let manager = SessionManager::memory();
        let sid = manager.create_session().await.unwrap();

        let (tx1, rx1) = tokio::sync::watch::channel(false);
        let token1 = manager
            .register_cancel_sender(&sid, tx1)
            .await
            .expect("register first user stream");

        let (tx2, _rx2) = tokio::sync::watch::channel(false);
        let acquired = tokio::time::timeout(
            std::time::Duration::from_millis(200),
            manager.acquire_user_stream_cancel_sender(&sid, tx2),
        )
        .await
        .expect("must return immediately without waiting for preempt timeout");

        assert!(acquired.is_none(), "concurrent user turn must be rejected");
        assert!(
            !*rx1.borrow(),
            "in-flight user turn must NOT receive an interrupt from a concurrent user request"
        );
        manager.remove_cancel_sender(&sid, token1).await;
    }

    #[tokio::test]
    async fn auto_continue_does_not_preempt_user_stream() {
        let manager = SessionManager::memory();
        let sid = manager.create_session().await.unwrap();

        let (tx1, rx1) = tokio::sync::watch::channel(false);
        let token1 = manager
            .register_cancel_sender(&sid, tx1)
            .await
            .expect("register user stream");

        let auto_arm = manager.arm_stream_cancel_with_kind(&sid, true).await;
        assert!(
            auto_arm.is_none(),
            "background auto_continue must not preempt active user stream"
        );
        assert!(!*rx1.borrow());
        manager.remove_cancel_sender(&sid, token1).await;
    }

    #[tokio::test]
    async fn session_owner_cache_tracks_claim_list_and_remove() {
        let manager = SessionManager::memory();
        let sid = manager.create_session().await.unwrap();

        // First read populates cache with None (unclaimed).
        assert_eq!(manager.session_owner(&sid), None);
        assert_eq!(
            manager.session_owners.read().unwrap().get(&sid).cloned(),
            Some(None)
        );

        // Claim updates both disk and cache.
        assert!(manager.claim_session_owner(&sid, "user:alice"));
        assert_eq!(manager.session_owner(&sid).as_deref(), Some("user:alice"));
        assert_eq!(
            manager.session_owners.read().unwrap().get(&sid).cloned(),
            Some(Some("user:alice".to_string()))
        );

        // Second claim by another principal is refused and does not clobber cache.
        assert!(!manager.claim_session_owner(&sid, "user:bob"));
        assert_eq!(manager.session_owner(&sid).as_deref(), Some("user:alice"));

        // Cold list_sessions_with_info_light primes cache from a single metadata scan.
        manager.session_owners.write().unwrap().clear();
        let listed = manager.list_sessions_with_info_light().await;
        assert!(listed.iter().any(|s| s.session_id == sid));
        assert_eq!(
            manager.session_owners.read().unwrap().get(&sid).cloned(),
            Some(Some("user:alice".to_string()))
        );

        // Removing the session evicts its owner cache entry.
        manager.remove_session(&sid).await.unwrap();
        assert!(!manager.session_owners.read().unwrap().contains_key(&sid));
    }
}

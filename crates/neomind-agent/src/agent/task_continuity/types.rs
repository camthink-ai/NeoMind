use super::*;
use serde::{Deserialize, Serialize};

/// Stable Operation ID (UUID string).
pub type OperationId = String;

/// How a confirmed step was evidenced.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum StepSource {
    ToolResult {
        tool: String,
        /// Stable call fingerprint: `tool|canonical_args`.
        call_fingerprint: String,
    },
}

/// A step that has tool-result evidence (never from model prose alone).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConfirmedStep {
    pub id: String,
    pub summary: String,
    pub evidence_fingerprint: String,
    pub source: StepSource,
}

/// Suggested next action with provenance.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NextAction {
    pub description: String,
    pub source: String,
}

/// Task lifecycle.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum TaskStatus {
    #[default]
    Idle,
    Active,
    Cancelled,
    /// Halted by loop guard / budget — not a successful completion.
    Halted {
        reason: String,
    },
    /// Completed only when evidence_id is present.
    Completed {
        evidence_id: String,
    },
}

/// One successful mutating write kept as an execution fact (ledger).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WriteFact {
    pub operation_id: OperationId,
    pub fingerprint: String,
}

/// Operation lifecycle status (Round 2).
///
/// Device delivery / physical ACK stay in [`OperationRecord::evidence`] and
/// must not be inferred from `Succeeded` alone.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OperationStatus {
    Prepared,
    Running,
    Succeeded,
    Failed,
    /// Pre-submission client/parse/validation rejection or connect refuse
    /// before reaching backend side effects. Terminal for this attempt, but
    /// does not lock behind PreferKnown or require `_new_operation` to retry.
    Rejected,
    /// Timeout / indeterminate outcome — not success; do not auto-replay.
    Unknown,
    /// Cancelled before execution (e.g. Correct of a not-yet-executed op).
    Cancelled,
}

impl OperationStatus {
    pub fn is_terminal(&self) -> bool {
        matches!(
            self,
            Self::Succeeded | Self::Failed | Self::Rejected | Self::Unknown | Self::Cancelled
        )
    }

    /// Terminal outcomes that must not be auto-replayed.
    pub fn blocks_auto_replay(&self) -> bool {
        matches!(
            self,
            Self::Succeeded | Self::Failed | Self::Unknown | Self::Cancelled
        )
    }

    /// Canonical status string exposed by the operations HTTP API / CLI.
    pub fn as_api_str(&self) -> &'static str {
        match self {
            Self::Prepared | Self::Running => "in_progress",
            Self::Succeeded => "succeeded",
            Self::Failed => "failed",
            Self::Rejected => "rejected",
            Self::Unknown => "unknown",
            Self::Cancelled => "cancelled",
        }
    }
}

/// How a tool may be retried after a terminal outcome (Round 3).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RetryPolicy {
    /// Read-only / replay-safe: interrupt retry is harmless.
    AlwaysSafe,
    /// Failed writes may retry up to `max_attempts` (via new Operation).
    OnFailure { max_attempts: u32 },
    /// Unknown / unsafe after interrupt — inquire only; never blind replay.
    Never,
}

/// Declared tool capabilities for loop / retry policy (Round 3).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolCapability {
    pub read_only: bool,
    pub idempotent: bool,
    pub retry_policy: RetryPolicy,
    /// NM-240: classify-time PreparedInvoke id for this dispatch (if any).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prepared_operation_id: Option<String>,
}

impl ToolCapability {
    pub fn read_query() -> Self {
        Self {
            read_only: true,
            idempotent: true,
            retry_policy: RetryPolicy::AlwaysSafe,
            prepared_operation_id: None,
        }
    }

    pub fn mutating_write() -> Self {
        Self {
            read_only: false,
            idempotent: false,
            // One automatic retry after a clear failure (not after Unknown).
            retry_policy: RetryPolicy::OnFailure { max_attempts: 2 },
            prepared_operation_id: None,
        }
    }

    pub fn mutating_unknown_sensitive() -> Self {
        Self {
            read_only: false,
            idempotent: false,
            retry_policy: RetryPolicy::Never,
            prepared_operation_id: None,
        }
    }

    pub fn with_prepared_operation_id(mut self, operation_id: Option<String>) -> Self {
        self.prepared_operation_id = operation_id;
        self
    }
}

/// Structured tool/operation result (Round 2/3).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StructuredResult {
    /// Effective tool success (never true for timeout / unknown).
    pub success: bool,
    /// Short structured summary — **not** a raw body prefix.
    pub summary: String,
    /// Full body kept on the execution record (length-capped).
    pub body: String,
    /// Large-payload handle for the model (`$cached:op:<id>`). Full body
    /// remains on the record; model must not treat a char prefix as fact.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub details_ref: Option<String>,
}

impl StructuredResult {
    pub fn with_body(
        success: bool,
        summary: impl Into<String>,
        body: impl Into<String>,
        details_ref: Option<String>,
    ) -> Self {
        Self {
            success,
            summary: summary.into(),
            body: body.into(),
            details_ref,
        }
    }
}

/// Immutable owner of a stream/batch that acquires mutating leases.
///
/// Interrupt / timeout / Drop cleanup must only abandon operations tagged
/// with this id — never sibling streams or newer turns on the same session.
pub type StreamOwnerId = String;

/// Allocate a fresh stream owner token.
pub fn new_stream_owner() -> StreamOwnerId {
    uuid::Uuid::new_v4().to_string()
}

/// One tool invocation attempt with stable Operation ID (Round 2/3).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OperationRecord {
    pub operation_id: OperationId,
    pub origin_turn_id: u64,
    pub tool_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub domain: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub action: Option<String>,
    pub target: Option<String>,
    pub arguments: String,
    pub status: OperationStatus,
    pub result: Option<StructuredResult>,
    pub evidence: Vec<String>,
    /// Mutating write fingerprint when applicable (ties to [`WriteFact`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub write_fingerprint: Option<String>,
    /// True when a failed workspace shell command was invalidated by a subsequent file edit.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub replay_invalidated: bool,
    /// Round 3 capability snapshot at begin time.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub capability: Option<ToolCapability>,
    /// Stream/batch that began this operation (owner-scoped teardown).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner_id: Option<StreamOwnerId>,
    /// Creation timestamp (epoch milliseconds).
    #[serde(default)]
    pub created_at_ms: u64,
    /// Last status transition timestamp (epoch milliseconds).
    #[serde(default)]
    pub updated_at_ms: u64,
}

impl OperationRecord {
    /// Convert this ledger entry into a storage/API-facing [`neomind_storage::PersistedOperationRecord`].
    pub fn to_persisted_record(
        &self,
        session_id: &str,
    ) -> neomind_storage::PersistedOperationRecord {
        let (domain, action) = if self.domain.is_some() || self.action.is_some() {
            (self.domain.clone(), self.action.clone())
        } else {
            let parsed_args =
                serde_json::from_str::<serde_json::Value>(&self.arguments).unwrap_or_default();
            extract_operation_domain_action(&self.tool_name, &parsed_args)
        };
        let (result_summary, error_summary) = match (&self.status, &self.result) {
            (OperationStatus::Succeeded, Some(r)) => (Some(r.summary.clone()), None),
            (
                OperationStatus::Failed
                | OperationStatus::Rejected
                | OperationStatus::Unknown
                | OperationStatus::Cancelled,
                Some(r),
            ) => (None, Some(r.summary.clone())),
            (_, Some(r)) if r.success => (Some(r.summary.clone()), None),
            (_, Some(r)) => (None, Some(r.summary.clone())),
            (_, None) => (None, None),
        };
        neomind_storage::PersistedOperationRecord {
            operation_id: self.operation_id.clone(),
            session_id: session_id.to_string(),
            domain,
            action,
            tool_name: self.tool_name.clone(),
            target: self.target.clone(),
            status: self.status.as_api_str().to_string(),
            result_summary,
            error_summary,
            evidence: self.evidence.clone(),
            origin_turn_id: self.origin_turn_id,
            created_at_ms: self.created_at_ms,
            updated_at_ms: self.updated_at_ms,
        }
    }
}

/// Compact per-target receipt aggregated by `(target, operation_id)` for
/// multi-target / multi-step write tasks (E4).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TargetReceipt {
    pub target: String,
    pub operation_id: OperationId,
    pub status: OperationStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delivery: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

impl TargetReceipt {
    /// Compact one-item summary, e.g. `device_a: adapter_accepted` or
    /// `device_b: failed(offline)`.
    pub fn format_compact(&self) -> String {
        match self.status {
            OperationStatus::Succeeded => {
                if let Some(delivery) = self.delivery.as_deref().filter(|s| !s.is_empty()) {
                    format!("{}: {}", self.target, delivery)
                } else {
                    format!("{}: succeeded", self.target)
                }
            }
            OperationStatus::Failed => match self.detail.as_deref().filter(|s| !s.is_empty()) {
                Some(d) => format!("{}: failed({d})", self.target),
                None => format!("{}: failed", self.target),
            },
            OperationStatus::Unknown => match self.detail.as_deref().filter(|s| !s.is_empty()) {
                Some(d) => format!("{}: unknown({d})", self.target),
                None => format!("{}: unknown", self.target),
            },
            OperationStatus::Rejected => match self.detail.as_deref().filter(|s| !s.is_empty()) {
                Some(d) => format!("{}: rejected({d})", self.target),
                None => format!("{}: rejected", self.target),
            },
            OperationStatus::Prepared | OperationStatus::Running => {
                format!("{}: in_progress", self.target)
            }
            OperationStatus::Cancelled => format!("{}: cancelled", self.target),
        }
    }
}

/// How the stream path should treat a mutating write (Round 2 + prod lease).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WriteDispatch {
    /// Prepared op ready for the atomic execution lease (Prepared → Running).
    Execute { operation_id: OperationId },
    /// Another caller already holds the Running lease — wait / in-progress;
    /// do **not** execute the tool again.
    InProgress { operation_id: OperationId },
    /// Same-op resume: return the known structured result; do not re-exec.
    PreferKnown {
        operation_id: OperationId,
        result: StructuredResult,
    },
    /// Outcome unknown (e.g. timeout): inquire status; do not auto-replay;
    /// do not pretend success.
    InquireStatus { operation_id: OperationId },
    /// Task cancelled — all writes refused.
    BlockedCancelled,
    /// Prior success on this fingerprint without a reusable body — blocked.
    BlockedSucceeded { operation_id: OperationId },
}

/// Tool-arg key for the production new-op protocol (not a phrase whitelist).
///
/// Exposed on mutating tool schemas via [`inject_new_operation_protocol`].
/// When `true` on a mutating call whose latest same-args Operation is a
/// **known** terminal (Succeeded/Failed), [`evaluate_mutating_gate`] calls
/// [`TaskState::begin_new_operation_for_owner`] so the same args may re-run
/// under a fresh Operation ID. Absent / false → resume PreferKnown / block —
/// never auto-replay.
///
/// After **Unknown**, a model-added boolean alone is **not** sufficient —
/// a confirm request must be consumed and an operation-scoped
/// [`NewOpAuthorization`] granted for that prior Operation + fingerprint
/// (host button by `request_id`, or unique-pending phrase via
/// [`TaskState::consume_unique_pending_confirm`]).
pub const NEW_OPERATION_ARG: &str = "_new_operation";

/// Chat-bound PreparedInvoke id injected into extension-tool args (NM-240).
/// Stripped before the extension process sees parameters.
pub const PREPARED_OPERATION_ARG: &str = "_prepared_operation_id";

/// Host-managed PreparedInvoke id on shell args (NM-247).
/// Not model-visible: stripped before history / prompt persistence.
pub const HOST_PREPARED_OPERATION_ARG: &str = "_host_prepared_operation_id";

/// Host-only attach failure reason (NM-302): when `extension invoke` cannot
/// resolve business params at classify, Shell must surface this tip instead of
/// a misleading "PreparedInvoke missing (case-c)" bind error.
pub const HOST_ATTACH_ERROR_ARG: &str = "_host_attach_error";

/// Host-only marker: classify minted a ticket that execute canonicalize
/// dropped without restore (NM-247 case-c diagnostics for Shell bind).
pub const HOST_TICKET_STRIPPED_ARG: &str = "_host_ticket_stripped";

/// One-shot user grant to begin a new same-args Operation after Unknown.
///
/// Bound to the **confirmed** prior Unknown Operation, its business write
/// fingerprint, and the confirming Turn. Not a session-global sticky flag —
/// cross-op / cross-Turn / concurrent consumers cannot reuse another op's
/// grant. Consume must pass the call-site Turn ID captured when that stream
/// started — never re-read shared [`TaskState::turn_count`]. Runtime-only
/// (not persisted).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewOpAuthorization {
    /// Prior Unknown [`OperationRecord::operation_id`] this grant re-runs.
    pub prior_operation_id: OperationId,
    /// Business write fingerprint that must match on consume.
    pub write_fingerprint: String,
    /// Confirming Turn ID at grant time (immutable binding).
    pub confirming_turn: u64,
}

/// Host/UI submit payload for an Unknown re-run confirm (request-id keyed).
///
/// Fingerprints travel as **JSON fields** on this struct / WS events — never
/// via whitespace-splitting text parse (`\\S+` / `split_whitespace`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AuthorizeNewOpSubmit {
    pub request_id: String,
    pub prior_operation_id: OperationId,
    pub write_fingerprint: String,
}

/// Server-side confirm-request lifecycle record (runtime-only).
///
/// Issued (or reused) when a mutating gate returns InquireStatus. Host/UI
/// submits [`AuthorizeNewOpSubmit::request_id`]; the server atomically
/// validates + consumes before granting [`NewOpAuthorization`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConfirmRequest {
    pub request_id: String,
    pub prior_operation_id: OperationId,
    pub write_fingerprint: String,
    pub tool_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<String>,
    pub valid_until_ms: u64,
}

/// Why a pending confirm was removed (emitted to the host/UI).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConfirmRemoveReason {
    Consumed,
    Expired,
    Cancelled,
    /// Structured authorize submit was refused (expired already emitted
    /// separately; use for not-found / incomplete visibility).
    Rejected,
}

/// Queued confirm-lifecycle notice for the next stream emission.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConfirmLifecycleNotice {
    Requested(ConfirmRequest),
    Removed {
        request_id: String,
        reason: ConfirmRemoveReason,
    },
}

/// Minimal Operation + write ledger persisted across process restart.
///
/// Auth grants, pending confirm requests, and stream owner leases are
/// **never** part of this snapshot — they are runtime-only. On restore,
/// [`TaskState::restore_op_ledger`] maps `Running → Unknown` and cancels
/// orphaned `Prepared` ops so a cold start cannot auto-replay side effects.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct PersistedOpLedger {
    /// Monotonic commit generation. `save_op_ledger` rejects writes whose
    /// version is not strictly newer than the bytes already on disk, so a
    /// stale `persist_history` snapshot cannot clobber a newer write intent.
    #[serde(default)]
    pub version: u64,
    #[serde(default)]
    pub operations: Vec<OperationRecord>,
    #[serde(default)]
    pub write_ledger: Vec<WriteFact>,
    #[serde(default)]
    pub current_operation_id: OperationId,
    #[serde(default)]
    pub turn_count: u64,
}

/// Durable commit sink for [`PersistedOpLedger`] bytes (session store, test
/// memory, …). Side-effect tools must not run unless a configured sink
/// accepts the pre-tool write-intent snapshot (`fail closed`).
pub trait OpLedgerCommit: Send + Sync {
    fn commit(&self, ledger_json: &[u8]) -> Result<(), String>;
}

/// Message when restore deserialize/load fails — mutating writes refuse.
pub const OP_LEDGER_UNTRUSTED_MESSAGE: &str = "Write blocked: op ledger restore failed — \
    mutating tools refuse until the session ledger is repaired (fail closed; \
    empty in-memory ledger is not treated as authoritative)";

/// Message when pre-tool intent commit fails — tool must not run.
pub const WRITE_INTENT_COMMIT_FAILED_PREFIX: &str =
    "Write blocked: durable write-intent commit failed — side-effect tool not executed";

/// How the user wants the goal delivered (structured; not product keywords).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExecutionMethod {
    /// Use a command the target device's type template supports
    /// (`device_command` / `neomind device control`), not notify/push/webhook.
    DeviceNativeCommand,
}

/// Delivery routes the user rejected for the current task.
///
/// General classes only — never product-specific (eink / weather / …).
/// Negation is scoped to the **rejected** side of an explicit relation
/// (“don’t use X, use Y”) — preferring webhook must not ban webhook.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExcludedRoute {
    /// Notification, data-push, or webhook configuration/delivery paths.
    NotificationOrWebhook,
    /// Device-native command path (`device_command` / device control).
    DeviceNativeCommand,
}

/// Provenance ladder for goal results (config ≠ dispatch ≠ ACK ≠ physical).
///
/// Ordered: higher means stronger proof. `queued` / adapter accept stop at
/// [`CommandDispatched`]; they never imply physical effect.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum GoalEvidenceLevel {
    #[default]
    None = 0,
    /// Webhook / push / channel config succeeded — not a device command.
    ConfigSuccess = 1,
    /// Target device command accepted by adapter/extension (broker publish /
    /// extension Ok). Device ACK and physical effect still unverified.
    CommandDispatched = 2,
    /// Device explicitly acknowledged receipt.
    DeviceAcknowledged = 3,
    /// Physical effect verified via state feedback.
    PhysicalEffectVerified = 4,
}

/// Structured claim kinds checked against per-operation goal evidence.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GoalClaimKind {
    /// "sent" / "command issued" / "dispatched to device".
    CommandSent,
    /// "screen refreshed" / "device updated" / physical effect done.
    PhysicalEffect,
    /// Mark the task Completed.
    TaskComplete,
}

/// Why the stream ended (orthogonal to [`SystemGoalStatus`] evidence).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StreamEndReason {
    /// Normal final reply after tools / text.
    Normal,
    /// User interrupt / cancel mid-stream.
    Interrupted,
    /// Wall-clock / stream timeout.
    Timeout,
    /// Fatal error path (still emits End after Error).
    Error,
    /// Explicit cancel acknowledgement path.
    Cancelled,
    /// Loop / budget / cannot-continue forced summary.
    CannotContinue,
}

impl StreamEndReason {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Normal => "normal",
            Self::Interrupted => "interrupted",
            Self::Timeout => "timeout",
            Self::Error => "error",
            Self::Cancelled => "cancelled",
            Self::CannotContinue => "cannot_continue",
        }
    }
}

/// System-judged goal status for the final response (not model NL).
///
/// Structured completion is decided only from execution evidence via
/// [`TaskState::evaluate_goal_claim`] / [`TaskState::complete_with_evidence`].
/// Assistant prose is display-only within this limit — never scanned for
/// success keywords. [`Self::NotApplicable`] is **not** verified success.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum SystemGoalStatus {
    /// No device-native / constrained goal — system does not gate completion.
    NotApplicable,
    /// Constrained goal; evidence for the bound operation is insufficient.
    Incomplete {
        reason: String,
        level: GoalEvidenceLevel,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        operation_id: Option<String>,
        task_complete_ok: bool,
        physical_ok: bool,
    },
    /// Bound operation has enough evidence for structured TaskComplete.
    /// Physical claims still require [`GoalEvidenceLevel::PhysicalEffectVerified`].
    CompleteEligible {
        level: GoalEvidenceLevel,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        operation_id: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        device_id: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        command: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        delivery: Option<String>,
        task_complete_ok: bool,
        physical_ok: bool,
    },
    /// Already marked Completed via [`TaskState::complete_with_evidence`].
    Completed {
        evidence_id: String,
    },
    Halted {
        reason: String,
    },
    Cancelled,
}

/// Goal-relevant evidence from one Operation's tool results (not model prose).
///
/// Level is derived **only** from a structured exact `delivery` enum
/// (plus config-route classification). `delivery_note` / free text is
/// display-only and must never raise the level. Entries are keyed by
/// [`Self::operation_id`] — a later queued op must not inherit an earlier
/// physical-verified level.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GoalEvidence {
    pub level: GoalEvidenceLevel,
    pub device_id: Option<String>,
    pub command: Option<String>,
    /// Exact delivery enum tag when known (`adapter_accepted`, …).
    pub delivery: Option<String>,
    /// Bound Operation id for this observation (required for claim matching).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub operation_id: Option<String>,
    /// Human-readable note (display-only; not used for level).
    pub summary: String,
}

/// Lightweight cross-turn task state (G2) + Round 2 operation ledger.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaskState {
    pub goal: Option<String>,
    pub object: Option<String>,
    pub content: Option<String>,
    /// Preferred execution method after a user correction (kept across Continue).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub method: Option<ExecutionMethod>,
    /// Routes the user rejected; additive across corrections; kept on Continue.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub excluded_routes: Vec<ExcludedRoute>,
    /// Per-operation tool-proven goal evidence (not a global max across ops).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub goal_evidences: Vec<GoalEvidence>,
    pub confirmed_steps: Vec<ConfirmedStep>,
    pub next_action: Option<NextAction>,
    pub status: TaskStatus,
    /// Active Operation ID (UUID). Empty until the first
    /// [`Self::begin_new_operation`].
    pub current_operation_id: OperationId,
    /// Full Operation history — never wiped to authorize re-run.
    pub operations: Vec<OperationRecord>,
    /// Full write ledger — never wiped to authorize re-run.
    pub write_ledger: Vec<WriteFact>,
    /// Count of user Turns observed (each user message).
    pub turn_count: u64,
    /// One-shot, operation-scoped user authorization after Unknown.
    /// Runtime-only — not persisted. Consumed by
    /// [`Self::take_user_authorized_new_op`].
    #[serde(skip)]
    pub user_authorized_new_op: Option<NewOpAuthorization>,
    /// Pending Unknown re-run confirm requests (runtime-only).
    #[serde(skip)]
    pub pending_confirm_requests: Vec<ConfirmRequest>,
    /// Notices to emit on the next stream (requested / removed).
    #[serde(skip)]
    pub confirm_lifecycle_notices: Vec<ConfirmLifecycleNotice>,
    /// User-visible SystemNote bodies queued for the next stream (e.g.
    /// malformed authorize — never silent downgrade).
    #[serde(skip)]
    pub pending_system_notes: Vec<String>,
    /// One-turn-TTL pending bulk-delete confirmation (behavior-based guardrail).
    #[serde(skip)]
    pub pending_bulk_delete: Option<PendingBulkDelete>,
}

impl Default for TaskState {
    fn default() -> Self {
        Self {
            goal: None,
            object: None,
            content: None,
            method: None,
            excluded_routes: Vec::new(),
            goal_evidences: Vec::new(),
            confirmed_steps: Vec::new(),
            next_action: None,
            status: TaskStatus::Idle,
            current_operation_id: String::new(),
            operations: Vec::new(),
            write_ledger: Vec::new(),
            turn_count: 0,
            user_authorized_new_op: None,
            pending_confirm_requests: Vec::new(),
            confirm_lifecycle_notices: Vec::new(),
            pending_system_notes: Vec::new(),
            pending_bulk_delete: None,
        }
    }
}

/// User / system directives that mutate [`TaskState`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TaskDirective {
    /// Establish or replace the working goal fields (does **not** change
    /// operation scope or wipe write facts). Clears prior method /
    /// excluded-route constraints (new charter).
    SetGoal {
        goal: String,
        object: Option<String>,
        content: Option<String>,
    },
    /// Correction overwrites the prior goal (and optional fields). Keeps
    /// prior facts when a field is omitted. Does **not** lift anti-replay.
    /// May bind [`ExecutionMethod`] / [`ExcludedRoute`] from the correction.
    Correct {
        goal: String,
        object: Option<String>,
        content: Option<String>,
        method: Option<ExecutionMethod>,
        /// Additive exclusions (union with existing); empty = leave as-is.
        exclude_routes: Vec<ExcludedRoute>,
    },
    Cancel,
    /// Resume without replaying writes recorded on the current operation.
    Continue,
    /// Grant one-shot, operation-scoped user authorization for a new
    /// same-args Operation after Unknown. Both `prior_operation_id` +
    /// `write_fingerprint` **must** be set (from a consumed confirm
    /// request) — binds **exactly** that Unknown op. `None`/`None` is
    /// refused (`confirm_request_required`); there is no Unique-Unknown
    /// op-level fallback. Does **not** begin the Operation — the model
    /// must still set [`NEW_OPERATION_ARG`] via the registered tool schema.
    AuthorizeNewOperation {
        prior_operation_id: Option<OperationId>,
        write_fingerprint: Option<String>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ApplyOutcome {
    Applied,
    Ignored { reason: &'static str },
}

//! Cross-turn task continuity (G2), execution-state Round 3, and loop-halt
//! honesty (G3).
//!
//! ## Execution-state Round 3
//! - Stable model context pack: current user (+ structured @ refs upstream),
//!   relevant ops with proven status, recent complete tool call/result,
//!   older history summary, needed skills — under
//!   [`budget_pressure_order`].
//! - Full tool bodies stay on [`OperationRecord`]; the model sees a
//!   structured [`StructuredResult::summary`] plus optional
//!   [`StructuredResult::details_ref`] for large payloads (never “first 120
//!   chars” as fact).
//! - Progress-based loop policy: identical no-progress → limit; status
//!   polling with changing evidence → timed allow; write fail →
//!   [`RetryPolicy`]; write unknown → inquire, no blind replay.
//! - Tool capability declarations: [`ToolCapability`]
//!   (`read_only` / `idempotent` / `retry_policy`), including CLI-derived
//!   shell classification.
//!
//! ## Round 2 (kept)
//! - Real [`OperationRecord`]s + status lifecycle
//!   `prepared → running → succeeded | failed | unknown` (+ `cancelled`).
//! - Same-op resume prefers known result; authorized re-run →
//!   [`TaskState::begin_new_operation`].
//! - Timeout / unknown ≠ success; no auto-replay.
//!
//! ## G2 — lightweight task state
//! Tracks goal / object / content / confirmed steps / next action from
//! **evidence** (tool results), not from assistant self-narration. User
//! directives (explicit control words only):
//! - **Correct** updates goal fields; cancels Prepared ops; does **not** lift
//!   anti-replay on executed facts.
//! - **Cancel** stops the task; further writes are refused.
//! - **Continue** resumes without replaying writes already recorded on the
//!   current operation.
//! - **AuthorizeNewOperation** grants a one-shot, **operation-scoped** user
//!   re-run after Unknown (bound to the **confirmed** prior Operation ID +
//!   business fingerprint + confirming Turn). Every entry **consumes a
//!   confirm request** first (button by `request_id`; phrase only when
//!   exactly one valid pending confirm exists). No request / expired /
//!   consumed / incomplete structured fields → refuse — never an op-level
//!   Unique-Unknown grant fallback. Consume compares the immutable
//!   call-site Turn ID (not a shared `turn_count` hop). The model must
//!   still set `_new_operation` via the registered tool schema.
//!
//! ## Transient skills vs TaskState (plan §12 P1)
//! Each **new user turn** clears temporary skill bodies on the LLM interface
//! ([`begin_user_turn_clear_transient_skills`]) so 15+ guides cannot ride into
//! the next turn. [`TaskState`] is **not** cleared by that call — it lives on
//! `AgentInternalState` and is updated only via [`TaskDirective`] when the user
//! message is pushed. Order of operations:
//! 1. `accept_user_message(user, auth?, content_nodes?)` → note Turn + apply auth/nodes under one lock; return local TurnContext
//! 2. Stream entry → clear transient skills
//! 3. Within the turn, the skill tool may reload guides under the total body budget
//!
//! ## G3 — loop halt ≠ success
//! Classifies rounds as progress vs no-progress repeat (identical tool result
//! sets). A forced stop after repeated no-progress rounds is recorded as a
//! halt with `counts_as_task_success = false`.

mod confirm;
mod directives;
mod evidence;
mod gate;
mod op_ledger;
mod protocol;
mod receipts;
mod state;
mod types;

#[cfg(test)]
mod tests;

pub use confirm::*;
pub use directives::*;
pub use evidence::*;
pub use gate::*;
pub use op_ledger::*;
pub use protocol::*;
pub use receipts::*;
pub use types::*;

pub(crate) use directives::is_continuation_phrase;

#[cfg(test)]
use directives::{extract_object, route_polarity, RoutePolarity, NOTIFY_WEBHOOK_TERMS};
#[cfg(test)]
use evidence::{parse_exact_delivery, ExactDelivery};
#[cfg(test)]
use protocol::attach_shell_prepared_invoke;

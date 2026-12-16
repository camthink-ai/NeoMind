use super::*;
use serde::{Deserialize, Serialize};

/// Progress-loop decision (Round 3) on top of identical-round counting.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProgressDecision {
    /// New information or allowed status-poll change.
    Allow,
    /// Same query + same result hit the no-progress limit.
    HaltNoProgress { identical_rounds: usize },
    /// Write ended unknown — inquire; do not blind replay.
    InquireUnknown { operation_id: OperationId },
}

/// Timed allowance for status-poll rounds with **changing** evidence.
pub const STATUS_POLL_TIMED_ALLOW_ROUNDS: usize = 6;

/// Decide progress vs halt vs inquire.
///
/// - Identical no-progress rounds ≥ `identical_limit` → halt (unless this
///   round looks like a status poll **and** results changed — then allow
///   while under [`STATUS_POLL_TIMED_ALLOW_ROUNDS`]).
/// - `write_unknown_op` set → inquire, never treat as success / auto-replay.
pub fn progress_loop_decision(
    identical_rounds: usize,
    identical_limit: usize,
    call_fingerprints: &[String],
    results_changed: bool,
    status_poll_rounds: usize,
    write_unknown_op: Option<&str>,
) -> ProgressDecision {
    if let Some(op) = write_unknown_op {
        return ProgressDecision::InquireUnknown {
            operation_id: op.to_string(),
        };
    }
    let all_status = !call_fingerprints.is_empty()
        && call_fingerprints
            .iter()
            .all(|fp| looks_like_status_poll(fp));
    if all_status && results_changed {
        if status_poll_rounds < STATUS_POLL_TIMED_ALLOW_ROUNDS {
            return ProgressDecision::Allow;
        }
        // Timed allow exhausted — endless status polling is still a loop.
        return ProgressDecision::HaltNoProgress {
            identical_rounds: status_poll_rounds.max(identical_limit),
        };
    }
    if let Some(halt) = loop_halt_decision(identical_rounds, identical_limit) {
        let _ = halt;
        return ProgressDecision::HaltNoProgress { identical_rounds };
    }
    ProgressDecision::Allow
}

/// Budget pressure order under assemble constraints (Round 3).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BudgetPressureStep {
    /// Drop / truncate nonessential transient skills first.
    CompressNonessentialSkills,
    /// Summarize older history groups (keep refs / details_ref stubs).
    CompressOldHistory,
    /// Keep current user + @refs + TaskState ops + newest tool pair.
    KeepMandatoryContext,
    /// Still cannot fit current-op feedback → stop or compress-retry;
    /// never continue with tools after losing feedback (ZeroBudget path).
    StopOrCompressRetryNoTools,
}

/// Canonical Round 3 pressure order for assemble / tests.
pub fn budget_pressure_order() -> &'static [BudgetPressureStep] {
    &[
        BudgetPressureStep::CompressNonessentialSkills,
        BudgetPressureStep::CompressOldHistory,
        BudgetPressureStep::KeepMandatoryContext,
        BudgetPressureStep::StopOrCompressRetryNoTools,
    ]
}

/// Whether tools may continue after budget selection (aligns with ZeroBudget).
pub fn tools_allowed_under_budget_pressure(
    current_op_feedback_fits: bool,
    history_select_zero_budget: bool,
    history_was_nonempty: bool,
) -> bool {
    if !current_op_feedback_fits {
        return false;
    }
    if history_was_nonempty && history_select_zero_budget {
        return false;
    }
    true
}

/// Resolve a mutating write to an Operation ID ready for the execution lease.
///
/// - First attempt: dispatch Execute with empty id →
///   [`TaskState::begin_new_operation_for_owner`] (owner from this stream).
/// - Known terminal + schema `_new_operation: true` → fresh Operation.
/// - Unknown + `_new_operation` alone → still InquireStatus (need user grant).
/// - Prepared: returns that id for lease acquire.
/// - Running / terminal: `Err(WriteDispatch)` — InProgress / PreferKnown / inquire.
///
/// `call_site_turn` is the immutable Turn ID of this stream/tool loop —
/// passed into grant consume, never via a shared `turn_count` hop.
pub fn prepare_mutating_dispatch(
    state: &mut TaskState,
    tool_name: &str,
    arguments: &serde_json::Value,
    write_fingerprint: &str,
    stream_owner: Option<&str>,
    call_site_turn: u64,
) -> Result<OperationId, WriteDispatch> {
    let authorize_new = wants_new_operation(arguments);
    let dispatch = state.dispatch_mutating_write(write_fingerprint);

    // Production new-op entry: terminal same-args + explicit `_new_operation`
    // → begin a fresh Operation (resume without the flag never replays).
    // Source constraints: PreferKnown/BlockedSucceeded accept the model
    // protocol bit; InquireStatus (Unknown) also requires a consumed user grant.
    if authorize_new {
        match &dispatch {
            WriteDispatch::PreferKnown {
                operation_id,
                result,
            } => {
                // Retry cap (wires the declared capability policy in):
                // a Failed write may re-open only while its retry budget
                // allows — OnFailure{max_attempts} counts prior Failed ops,
                // Never/unknown capability never retries a failure.
                // Exhausted → resume the known failed result instead of
                // silently re-executing a non-idempotent write.
                let latest_failed = state
                    .latest_op_for_fingerprint(write_fingerprint)
                    .is_some_and(|o| o.status == OperationStatus::Failed);
                if latest_failed && !state.write_failure_may_retry(write_fingerprint) {
                    tracing::warn!(
                        fingerprint = write_fingerprint,
                        "new-operation re-run refused: retry policy exhausted for failed write"
                    );
                    return Err(WriteDispatch::PreferKnown {
                        operation_id: operation_id.clone(),
                        result: result.clone(),
                    });
                }
                let mut clean = arguments.clone();
                strip_new_operation_flag(&mut clean);
                let args = serde_json::to_string(&clean).unwrap_or_else(|_| "{}".into());
                let id = state.begin_new_operation_for_owner(
                    tool_name,
                    extract_operation_target(&clean),
                    args,
                    Some(write_fingerprint.to_string()),
                    stream_owner,
                );
                return Ok(id);
            }
            WriteDispatch::BlockedSucceeded { operation_id } => {
                let latest_failed = state
                    .latest_op_for_fingerprint(write_fingerprint)
                    .is_some_and(|o| o.status == OperationStatus::Failed);
                if latest_failed && !state.write_failure_may_retry(write_fingerprint) {
                    tracing::warn!(
                        fingerprint = write_fingerprint,
                        "new-operation re-run refused: retry policy exhausted for blocked failed write"
                    );
                    return Err(WriteDispatch::BlockedSucceeded {
                        operation_id: operation_id.clone(),
                    });
                }
                let mut clean = arguments.clone();
                strip_new_operation_flag(&mut clean);
                let args = serde_json::to_string(&clean).unwrap_or_else(|_| "{}".into());
                let id = state.begin_new_operation_for_owner(
                    tool_name,
                    extract_operation_target(&clean),
                    args,
                    Some(write_fingerprint.to_string()),
                    stream_owner,
                );
                return Ok(id);
            }
            WriteDispatch::InquireStatus { operation_id } => {
                if state.take_user_authorized_new_op(
                    operation_id,
                    write_fingerprint,
                    call_site_turn,
                ) {
                    let mut clean = arguments.clone();
                    strip_new_operation_flag(&mut clean);
                    let args = serde_json::to_string(&clean).unwrap_or_else(|_| "{}".into());
                    let id = state.begin_new_operation_for_owner(
                        tool_name,
                        extract_operation_target(&clean),
                        args,
                        Some(write_fingerprint.to_string()),
                        stream_owner,
                    );
                    return Ok(id);
                }
                return Err(WriteDispatch::InquireStatus {
                    operation_id: operation_id.clone(),
                });
            }
            WriteDispatch::InProgress { operation_id } => {
                return Err(WriteDispatch::InProgress {
                    operation_id: operation_id.clone(),
                });
            }
            WriteDispatch::BlockedCancelled => return Err(WriteDispatch::BlockedCancelled),
            WriteDispatch::Execute { .. } => { /* fall through — first attempt */ }
        }
    }

    match dispatch {
        WriteDispatch::Execute { operation_id } if operation_id.is_empty() => {
            let mut clean = arguments.clone();
            strip_new_operation_flag(&mut clean);
            let args = serde_json::to_string(&clean).unwrap_or_else(|_| "{}".into());
            let id = state.begin_new_operation_for_owner(
                tool_name,
                extract_operation_target(&clean),
                args,
                Some(write_fingerprint.to_string()),
                stream_owner,
            );
            Ok(id)
        }
        WriteDispatch::Execute { operation_id } => Ok(operation_id),
        other => Err(other),
    }
}

/// Wall-clock validity window for a UI confirm request (15 minutes).
///
/// Server-side grants still expire on turn advance; this bound is for the
/// host/UI button so stale confirm chips cannot be clicked forever.
pub const UNKNOWN_RERUN_CONFIRM_VALIDITY_MS: u64 = 15 * 60 * 1000;

/// Model-facing prose for an Unknown Operation re-run confirm.
///
/// Does **not** embed `write_fingerprint=` KV tokens — fingerprints with
/// spaces (e.g. `shell|neomind device control …`) must travel via
/// [`ConfirmRequest`] / WS JSON fields, never whitespace-split text parse.
pub fn unknown_rerun_confirm_message(confirm: &ConfirmRequest) -> String {
    let target = confirm
        .target
        .as_deref()
        .filter(|t| !t.is_empty())
        .map(|t| format!(" target={t}"))
        .unwrap_or_default();
    format!(
        "Write blocked: operation {op}{target} ended with unknown outcome (e.g. timeout). \
         Inquire status; do not auto-replay; do not pretend success. A model-added \
         `{flag}=true` alone is not user-authorized replay. Ask the user to confirm \
         a re-run of THIS operation (confirm request {req}), then set `{flag}` \
         from the tool schema.",
        op = confirm.prior_operation_id,
        target = target,
        req = confirm.request_id,
        flag = NEW_OPERATION_ARG,
    )
}

/// Stream-path outcome for a mutating write gate (Round 2 + prod lease).
#[derive(Debug)]
pub enum MutatingGateOutcome {
    /// Proceed to execute; caller holds the Running lease.
    Proceed { operation_id: OperationId },
    /// Same fingerprint already Running — wait; do not re-exec the tool.
    InProgress { operation_id: OperationId },
    /// Same-op resume — return known structured result without re-exec.
    ResumeKnown {
        operation_id: OperationId,
        output: crate::toolkit::tool::ToolOutput,
    },
    /// Blocked (cancelled / unknown / succeeded without body).
    ///
    /// When `confirm` is set, the host/UI must render a button from the
    /// structured fields (and the matching WS event) — never by parsing
    /// fingerprint tokens out of `message` text.
    Block {
        message: String,
        confirm: Option<ConfirmRequest>,
    },
}

/// Evaluate + prepare the mutating write gate for stream_core / multimodal.
///
/// Acquires the atomic Prepared→Running lease; concurrent same-args callers
/// get [`MutatingGateOutcome::InProgress`] so the tool runs once.
///
/// `stream_owner` is the calling stream's immutable token — passed into
/// create/lease, never via a shared session hop.
/// `call_site_turn` is the calling stream's immutable Turn ID — passed into
/// grant consume vs `confirming_turn`, never via shared `turn_count`.
pub fn evaluate_mutating_gate(
    state: &mut TaskState,
    tool_name: &str,
    arguments: &serde_json::Value,
    write_fingerprint: &str,
    stream_owner: Option<&str>,
    call_site_turn: u64,
) -> MutatingGateOutcome {
    // Structured correction constraints bind before Operation lease — prompt
    // alone is not enough when the model still reaches for excluded routes.
    if let Some(message) = state.constraint_block_reason(tool_name, arguments) {
        return MutatingGateOutcome::Block {
            message,
            confirm: None,
        };
    }
    match prepare_mutating_dispatch(
        state,
        tool_name,
        arguments,
        write_fingerprint,
        stream_owner,
        call_site_turn,
    ) {
        Ok(op_id) => {
            if state.try_acquire_execution_lease(&op_id) {
                MutatingGateOutcome::Proceed {
                    operation_id: op_id,
                }
            } else {
                // Race: another holder transitioned Prepared→Running first.
                MutatingGateOutcome::InProgress {
                    operation_id: op_id,
                }
            }
        }
        Err(WriteDispatch::InProgress { operation_id }) => {
            MutatingGateOutcome::InProgress { operation_id }
        }
        Err(WriteDispatch::PreferKnown {
            operation_id,
            result,
        }) => {
            let body = serde_json::from_str::<serde_json::Value>(&result.body)
                .unwrap_or_else(|_| serde_json::json!({ "body": result.body }));
            // NM-247: PreferKnown means the prior result is reused — not a new
            // execution. Spell that out so models do not invent prepared ids or
            // treat the resume as a fresh attempt.
            let not_reexecuted = true;
            let is_cancelled = state
                .operation(&operation_id)
                .is_some_and(|o| o.status == OperationStatus::Cancelled);
            let summary = if is_cancelled {
                format!(
                    "Prior cancelled operation reused — not re-executed: {}. \
                     Pass `{NEW_OPERATION_ARG}: true` only if you intentionally want a new attempt.",
                    result.summary
                )
            } else if !result.success {
                if state.write_failure_may_retry(write_fingerprint) {
                    format!(
                        "PreferKnown: prior failure reused — not re-executed. \
                         Last error: {}. To retry the same business call set \
                         `{NEW_OPERATION_ARG}: true` (see tool schema); do not invent \
                         prepared-operation tickets.",
                        result.summary
                    )
                } else {
                    format!(
                        "PreferKnown: prior failure reused — not re-executed. \
                         Last error: {}. No workspace file edit was recorded since this failure, so repeating the identical failing command unchanged is blocked. \
                         Fix the underlying code/file with `file_edit`/`file_write` (which automatically unlocks re-running this command) or adjust the command, arguments, or quoting before retrying.",
                        result.summary
                    )
                }
            } else {
                format!(
                    "Already executed and succeeded earlier (not re-executed): {}. \
                     Proceed to the next step or answer the user; pass `{NEW_OPERATION_ARG}: true` \
                     only if you intentionally want a second execution.",
                    result.summary
                )
            };
            let mut data = serde_json::json!({
                "_operation_resume": true,
                "_not_reexecuted": not_reexecuted,
                "operation_id": operation_id,
                "success": result.success,
                "summary": summary,
                "data": body,
            });
            if let Some(r) = &result.details_ref {
                data["_details_ref"] = serde_json::Value::String(r.clone());
            }
            // Outer success must match the Operation outcome — never mark
            // pending/failed resumes as ToolOutput.success (effective_success
            // and confirm_step_from_tool key on the outer flag).
            let output = operation_envelope_tool_output(result.success, data, &summary);
            MutatingGateOutcome::ResumeKnown {
                operation_id: operation_id.clone(),
                output,
            }
        }
        Err(WriteDispatch::InquireStatus { operation_id }) => {
            let target = state
                .operation(&operation_id)
                .and_then(|op| op.target.clone())
                .or_else(|| extract_operation_target(arguments));
            let confirm = state.issue_or_reuse_confirm_request(
                &operation_id,
                write_fingerprint,
                tool_name,
                target,
            );
            MutatingGateOutcome::Block {
                message: unknown_rerun_confirm_message(&confirm),
                confirm: Some(confirm),
            }
        }
        Err(WriteDispatch::BlockedCancelled) => MutatingGateOutcome::Block {
            message: "Write blocked: the task was cancelled. Do not replay mutations.".into(),
            confirm: None,
        },
        Err(WriteDispatch::BlockedSucceeded { operation_id }) => {
            let status = state.operation(&operation_id).map(|o| o.status.clone());
            let message = match status {
                Some(OperationStatus::Cancelled) => format!(
                    "Write blocked: prior operation {operation_id} was cancelled and will not \
                     auto-replay. Authorized re-run: set `{NEW_OPERATION_ARG}=true` (see tool schema)."
                ),
                Some(OperationStatus::Failed) => {
                    if state.write_failure_may_retry(write_fingerprint) {
                        format!(
                            "Write blocked: prior operation {operation_id} failed and will not \
                             auto-replay. Authorized retry: set `{NEW_OPERATION_ARG}=true` (see tool schema)."
                        )
                    } else {
                        format!(
                            "Write blocked: prior operation {operation_id} failed and retries are \
                             exhausted. Fix the command or arguments before retrying."
                        )
                    }
                }
                _ => format!(
                    "Write blocked: mutation already succeeded on operation {operation_id}. Do not \
                     replay it; report status or wait for evidence. Authorized re-run: set \
                     `{NEW_OPERATION_ARG}=true` (see tool schema)."
                ),
            };
            MutatingGateOutcome::Block {
                message,
                confirm: None,
            }
        }
        Err(WriteDispatch::Execute { .. }) => MutatingGateOutcome::Block {
            message: "Write blocked: unable to prepare operation.".into(),
            confirm: None,
        },
    }
}

/// Build a gate envelope [`ToolOutput`] whose outer `success` matches the
/// Operation outcome (inner `data.success` stays for the model).
pub fn operation_envelope_tool_output(
    succeeded: bool,
    data: serde_json::Value,
    summary: &str,
) -> crate::toolkit::tool::ToolOutput {
    if succeeded {
        crate::toolkit::tool::ToolOutput::success(data)
    } else {
        crate::toolkit::tool::ToolOutput {
            success: false,
            data,
            error: Some(summary.to_string()),
            metadata: None,
        }
    }
}

/// In-progress gate result as a tool output (no second execution).
///
/// Outer `success` is false — pending is not a confirmed success step.
pub fn in_progress_tool_output(operation_id: &str) -> crate::toolkit::tool::ToolOutput {
    let summary = format!("operation {operation_id} already running — wait; do not re-exec");
    let data = serde_json::json!({
        "_operation_in_progress": true,
        "operation_id": operation_id,
        "success": false,
        "summary": summary,
        "message": format!(
            "Operation {operation_id} is already in progress for these args. Wait for its result; do not start a duplicate execution."
        ),
    });
    operation_envelope_tool_output(false, data, &summary)
}

/// Build a structured result and, when large, store the full body in
/// [`crate::agent::types::LargeDataCache`] under `op:<id>` **before**
/// publishing `details_ref=$cached:op:<id>`.
#[allow(clippy::too_many_arguments)]
pub fn build_structured_result_with_cache(
    cache: &mut crate::agent::types::LargeDataCache,
    operation_id: &str,
    tool_name: &str,
    status_label: &str,
    success: bool,
    body: &str,
    target: Option<&str>,
    error: Option<&str>,
) -> StructuredResult {
    let summary = build_structured_summary(tool_name, status_label, body, target, error);
    let details_ref = if body.len() > DETAILS_REF_BODY_THRESHOLD {
        Some(cache.store_operation_body(operation_id, body))
    } else {
        None
    };
    StructuredResult::with_body(success, summary, cap_result_body(body), details_ref)
}

/// Apply a tool execution outcome onto the Operation record.
///
/// Large bodies are stored in `cache` under `$cached:op:<id>` before the
/// model-facing `details_ref` is published (session-scoped; eviction → clear
/// fail on read — never treat a truncated body as the sole fact).
pub fn finalize_operation_from_tool_result(
    state: &mut TaskState,
    cache: &mut crate::agent::types::LargeDataCache,
    operation_id: &str,
    tool_name: &str,
    result: &Result<crate::toolkit::tool::ToolOutput, crate::toolkit::error::ToolError>,
) {
    if operation_id.is_empty() {
        return;
    }
    let (target, non_unknown_host_shell) = match state.operation(operation_id) {
        Some(op) => {
            let is_local = crate::tools::resolve_tool_name(tool_name) == "shell"
                && serde_json::from_str::<serde_json::Value>(&op.arguments)
                    .ok()
                    .is_some_and(|v| {
                        crate::toolkit::shell::is_proven_readonly_host_shell_args(&v)
                            || crate::toolkit::shell::is_local_script_invocation_args(&v)
                    });
            (op.target.clone(), is_local)
        }
        None => (None, false),
    };
    if outcome_is_unknown(result) {
        if non_unknown_host_shell {
            let (body, err) = match result {
                Ok(out) => (
                    out.data.to_string(),
                    out.error
                        .clone()
                        .unwrap_or_else(|| "Local host shell command timed out".into()),
                ),
                Err(e) => {
                    let s = e.to_string();
                    (s.clone(), s)
                }
            };
            state.complete_operation_failed(
                operation_id,
                build_structured_result_with_cache(
                    cache,
                    operation_id,
                    tool_name,
                    "failed",
                    false,
                    &body,
                    target.as_deref(),
                    Some(&err),
                ),
            );
            return;
        }
        let body = match result {
            Ok(out) => out.data.to_string(),
            Err(e) => e.to_string(),
        };
        state.complete_operation_unknown(
            operation_id,
            build_structured_result_with_cache(
                cache,
                operation_id,
                tool_name,
                "unknown",
                false,
                &body,
                target.as_deref(),
                None,
            ),
        );
        return;
    }
    match result {
        Ok(out)
            if crate::toolkit::tool::effective_success(
                &crate::tools::resolve_tool_name(tool_name),
                out,
            ) =>
        {
            let body = out.data.to_string();
            state.complete_operation_succeeded(
                operation_id,
                build_structured_result_with_cache(
                    cache,
                    operation_id,
                    tool_name,
                    "succeeded",
                    true,
                    &body,
                    target.as_deref(),
                    None,
                ),
                None::<String>,
            );
        }
        Ok(out) => {
            let body = out.data.to_string();
            let err = extract_diagnostic_error(out);
            let rejected = outcome_is_pre_submission_rejection(tool_name, result);
            let structured = build_structured_result_with_cache(
                cache,
                operation_id,
                tool_name,
                if rejected { "rejected" } else { "failed" },
                false,
                &body,
                target.as_deref(),
                Some(&err),
            );
            if rejected {
                state.complete_operation_rejected(operation_id, structured);
            } else {
                state.complete_operation_failed(operation_id, structured);
            }
        }
        Err(e) => {
            let err = e.to_string();
            let rejected = outcome_is_pre_submission_rejection(tool_name, result);
            let structured = build_structured_result_with_cache(
                cache,
                operation_id,
                tool_name,
                if rejected { "rejected" } else { "failed" },
                false,
                &err,
                target.as_deref(),
                Some(&err),
            );
            if rejected {
                state.complete_operation_rejected(operation_id, structured);
            } else {
                state.complete_operation_failed(operation_id, structured);
            }
        }
    }
}

fn extract_diagnostic_error(out: &crate::toolkit::tool::ToolOutput) -> String {
    if let Some(err) = out
        .error
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return err.to_string();
    }
    if let Some(stderr_str) = out.data.get("stderr").and_then(|v| v.as_str()) {
        let stderr_tail = stderr_str
            .lines()
            .rev()
            .map(str::trim)
            .find(|l| !l.is_empty() && !l.starts_with("[Hint:") && !l.starts_with("[Note:"))
            .or_else(|| {
                stderr_str
                    .lines()
                    .rev()
                    .map(str::trim)
                    .find(|l| !l.is_empty())
            });
        if let Some(tail) = stderr_tail {
            return tail.chars().take(160).collect();
        }
    }
    if let Some(msg) = out
        .data
        .get("error")
        .or_else(|| out.data.get("message"))
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return msg.chars().take(160).collect();
    }
    "tool reported failure".to_string()
}

/// True when a non-unknown failure is guaranteed to have been rejected BEFORE
/// reaching backend side-effect execution:
/// - tool argument validation (`ToolError::InvalidArguments`)
/// - clap syntax/parse rejection (`exit_code == 2` on `shell`)
/// - local JSON/param validation or unbound `PreparedInvoke` ("not executed")
/// - API 422 / 400 validation preflight ("was NOT sent", schema/field errors)
/// - localhost `http_connect` / connection refused ("not submitted")
///
/// Always called AFTER [`outcome_is_unknown`] so timeouts / ambiguous transport
/// remain `OperationStatus::Unknown`. Real server execution errors (5xx,
/// adapter runtime send failures, etc.) return `false` and stay `Failed`.
pub fn outcome_is_pre_submission_rejection(
    tool_name: &str,
    result: &Result<crate::toolkit::tool::ToolOutput, crate::toolkit::error::ToolError>,
) -> bool {
    if outcome_is_unknown(result) {
        return false;
    }
    match result {
        Err(crate::toolkit::error::ToolError::InvalidArguments(_)) => true,
        Err(e) => {
            let l = e.to_string().to_lowercase();
            l.contains("http_connect:")
                || l.contains("not submitted")
                || l.contains("was not sent")
                || (l.contains("connection refused") && l.contains("not reached"))
        }
        Ok(out) => {
            let resolved = crate::tools::resolve_tool_name(tool_name);
            if resolved == "shell" && out.data.get("exit_code").and_then(|v| v.as_i64()) == Some(2)
            {
                return true;
            }
            let mut blob = String::new();
            if let Some(e) = out.error.as_deref() {
                blob.push_str(e);
                blob.push('\n');
            }
            if let Some(s) = out.data.get("stderr").and_then(|v| v.as_str()) {
                blob.push_str(s);
                blob.push('\n');
            }
            if let Some(s) = out.data.get("stdout").and_then(|v| v.as_str()) {
                blob.push_str(s);
            }
            text_indicates_pre_submission_rejection(&blob)
        }
    }
}

fn text_indicates_pre_submission_rejection(text: &str) -> bool {
    let l = text.to_lowercase();
    // Explicit connect-refuse / never reached server.
    if l.contains("http_connect:")
        || l.contains("not submitted")
        || (l.contains("connection refused") && l.contains("not reached"))
    {
        return true;
    }
    // Local pre-dispatch / JSON / argument / PreparedInvoke rejection.
    if l.contains("invalid json")
        || l.contains("is not valid json")
        || l.contains("\"code\":\"invalid_json\"")
        || l.contains("\"code\": \"invalid_json\"")
        || l.contains("\"code\":\"missing_name\"")
        || l.contains("\"code\": \"missing_name\"")
        || l.contains("\"code\":\"missing_type\"")
        || l.contains("\"code\": \"missing_type\"")
        || l.contains("\"code\":\"missing_fields\"")
        || l.contains("\"code\": \"missing_fields\"")
        || l.contains("\"code\":\"unknown_type\"")
        || l.contains("\"code\": \"unknown_type\"")
        || l.contains("\"code\":\"invalid_schedule_config\"")
        || l.contains("\"code\": \"invalid_schedule_config\"")
        || l.contains("conflict: pass json via shell")
        || l.contains("preparedinvoke missing")
        || l.contains("preparedinvoke stale")
        || l.contains("fabricated tool output refused")
    {
        return true;
    }
    // Server preflight explicitly declaring command was NOT sent.
    if l.contains("was not sent") || l.contains("not sent:") {
        return true;
    }
    // HTTP 422 Unprocessable Entity is validation before execution.
    if l.contains("api error (422") {
        return true;
    }
    // HTTP 404 Not Found performs no mutation (missing target or prerequisite
    // such as a device type template not yet created). Allow immediate retry once
    // the missing prerequisite is created without requiring `_new_operation: true`.
    if l.contains("api error (404") {
        return true;
    }
    // HTTP 400 Bad Request when paired with validation/schema/parse markers
    // (excludes runtime adapter send errors wrapped in 400 like "no adapter connected").
    if l.contains("api error (400")
        && (l.contains("missing field")
            || l.contains("unknown field")
            || l.contains("missing required")
            || l.contains("validation")
            || l.contains("invalid")
            || l.contains("params_example")
            || l.contains("input_schema")
            || l.contains("unknown command")
            || l.contains("command not found")
            || l.contains("cannot be empty")
            || l.contains("must be")
            || l.contains("failed to deserialize"))
    {
        return true;
    }
    false
}

/// Apply a progress-loop stop to TaskState (all entry points: text + image).
///
/// Writes a halt reason so status is [`TaskStatus::Halted`] — never leaves
/// the task [`TaskStatus::Active`] after a stop decision.
pub fn apply_progress_stop(state: &mut TaskState, decision: &ProgressDecision) -> bool {
    match decision {
        ProgressDecision::HaltNoProgress { identical_rounds } => {
            let reason =
                format!("progress loop halt after {identical_rounds} identical no-progress rounds");
            let _ = state.halt(reason);
            true
        }
        ProgressDecision::InquireUnknown { operation_id } => {
            // Not a success; pin Halted so Active cannot be mistaken for progress.
            let _ = state.halt(format!(
                "write outcome unknown on operation {operation_id} — inquire, do not auto-replay"
            ));
            // `halt` clears next_action; re-attach the inquire directive.
            state.next_action = Some(NextAction {
                description: format!(
                    "Inquire status of operation {operation_id} (outcome unknown)"
                ),
                source: "progress_loop".into(),
            });
            true
        }
        ProgressDecision::Allow => false,
    }
}

/// True when a tool outcome is timeout / indeterminate (→ Operation Unknown).
///
/// Aligned with shell transport staging (NM-247): `http_timeout` /
/// ambiguous `http_transport` / "result unknown" → Unknown even when the
/// text has no "timeout" substring. Connection refuse / `http_connect` /
/// "not submitted" stays Failed (known not executed).
pub fn outcome_is_unknown(
    result: &Result<crate::toolkit::tool::ToolOutput, crate::toolkit::error::ToolError>,
) -> bool {
    match result {
        Ok(out) => {
            if out
                .data
                .get("timed_out")
                .and_then(|v| v.as_bool())
                .unwrap_or(false)
            {
                return true;
            }
            // Shell put transport text in data.stderr (success envelope with
            // exit_code != 0); also scan out.error for guidance markers.
            let mut blob = String::new();
            if let Some(e) = out.error.as_deref() {
                blob.push_str(e);
                blob.push('\n');
            }
            if let Some(s) = out.data.get("stderr").and_then(|v| v.as_str()) {
                blob.push_str(s);
            }
            text_indicates_outcome_unknown(&blob)
        }
        Err(e) => {
            matches!(e, crate::toolkit::error::ToolError::Timeout)
                || text_indicates_outcome_unknown(&e.to_string())
        }
    }
}

/// Shared markers for ledger Unknown vs Failed (shell + Err paths).
fn text_indicates_outcome_unknown(text: &str) -> bool {
    let l = text.to_lowercase();
    // Known-not-submitted transport → Failed (do not inquire / auto-treat as
    // maybe-landed). Prefer explicit connect tags / "not submitted".
    if l.contains("http_connect:")
        || l.contains("not submitted")
        || (l.contains("connection refused") && l.contains("not reached"))
    {
        return false;
    }
    l.contains("result unknown")
        || l.contains("outcome unknown")
        || l.contains("http_timeout:")
        || l.contains("http_transport:")
        || l.contains("timed out")
        || l.contains("request timeout")
        || l.contains("gateway timeout")
        || l.contains("read timeout")
        || l.contains("deadline elapsed")
}

// ─── G3: loop classification / halt honesty ───────────────────────────────

/// Classification of one tool round relative to recent fingerprints.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum RoundClass {
    /// First time we see this result set, or new calls were introduced.
    Progress,
    /// Same calls + identical results as a recent round (no new information).
    NoProgressRepeat { identical_rounds: usize },
}

/// Why the tool loop was force-stopped.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum LoopHaltReason {
    NoProgressRepeat,
    WallClock,
    ReadOnlyStreak,
    SkillExplorationExhausted,
    IterationCap,
}

/// Forced loop stop — never a successful task completion by itself.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LoopHalt {
    pub reason: LoopHaltReason,
    pub detail: String,
    /// Always false for G3 force-stops.
    pub counts_as_task_success: bool,
}

impl LoopHalt {
    pub fn no_progress(identical_rounds: usize) -> Self {
        Self {
            reason: LoopHaltReason::NoProgressRepeat,
            detail: format!("identical tool result sets for {identical_rounds} consecutive rounds"),
            counts_as_task_success: false,
        }
    }
}

/// Default identical-round limit matching chat stream (`CHAT_IDENTICAL_ROUNDS_LIMIT`).
pub const DEFAULT_IDENTICAL_ROUNDS_LIMIT: usize = 3;

/// Classify a round given the consecutive identical-set counter from the
/// existing [`ChatLoopProgress`]-style observer.
pub fn classify_round(identical_rounds: usize) -> RoundClass {
    if identical_rounds == 0 {
        RoundClass::Progress
    } else {
        RoundClass::NoProgressRepeat { identical_rounds }
    }
}

/// Decide whether to halt. Halt never counts as task success.
pub fn loop_halt_decision(identical_rounds: usize, limit: usize) -> Option<LoopHalt> {
    if identical_rounds >= limit {
        Some(LoopHalt::no_progress(identical_rounds))
    } else {
        None
    }
}

/// Status-like call signatures: repeating them with **changed** results is
/// legitimate polling (handled upstream by resetting identical_rounds).
/// Repeating with **identical** results is no-progress (see [`classify_round`]).
pub fn looks_like_status_poll(call_fingerprint: &str) -> bool {
    let f = call_fingerprint.to_lowercase();
    let (tool, body) = f.split_once('|').unwrap_or(("", f.as_str()));
    if matches!(
        tool.trim(),
        "file_write" | "file_edit" | "file_read" | "memory" | "web_search" | "web_fetch"
    ) {
        return false;
    }
    let body = body.trim();
    if body.is_empty() {
        return false;
    }
    if tool.trim() == "task" {
        if let Ok(v) = serde_json::from_str::<serde_json::Value>(body) {
            return matches!(
                v.get("action")
                    .or_else(|| v.get("task_action"))
                    .and_then(|s| s.as_str()),
                Some("wait" | "status" | "list")
            );
        }
        return body
            .split(|c: char| !c.is_ascii_alphanumeric() && c != '-' && c != '_')
            .any(|t| matches!(t, "wait" | "status" | "list"));
    }
    let first_word = body.split_whitespace().next().unwrap_or("");
    if matches!(
        first_word,
        "python" | "python3" | "node" | "sh" | "bash" | "zsh" | "ruby" | "perl"
    ) {
        return false;
    }
    let tokens: Vec<&str> = body
        .split_whitespace()
        .filter(|w| !w.contains('/') && !w.contains('.'))
        .flat_map(|w| w.split(|c: char| !c.is_ascii_alphanumeric() && c != '-' && c != '_'))
        .filter(|t| !t.is_empty())
        .collect();
    if tokens.iter().any(|t| {
        matches!(
            *t,
            "create"
                | "delete"
                | "remove"
                | "update"
                | "set"
                | "control"
                | "invoke"
                | "send"
                | "write"
                | "edit"
        )
    }) {
        return false;
    }
    if body == "get" || body.starts_with("get ") || body.starts_with("get|") {
        return true;
    }
    tokens.iter().any(|t| {
        matches!(
            *t,
            "status" | "list" | "sysinfo" | "health" | "system-info" | "get"
        )
    })
}

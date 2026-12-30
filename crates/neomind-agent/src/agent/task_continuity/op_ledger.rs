use super::*;

impl TaskState {
    /// Record a user Turn. Does **not** advance the operation or lift
    /// anti-replay — the model interprets the utterance from context.
    ///
    /// Returns the **immutable** Turn ID allocated for this user message.
    /// Callers must capture and pass that ID into the stream / tool gate —
    /// never re-read shared [`Self::turn_count`] inside a lazy stream.
    ///
    /// Expires any outstanding new-op grant from a prior Turn (confirming
    /// Turn binding). A directive on *this* message may grant again after.
    pub fn note_user_turn(&mut self) -> u64 {
        self.turn_count = self.turn_count.saturating_add(1);
        self.pending_llm_directives.clear();
        if let Some(grant) = &self.user_authorized_new_op
            && grant.confirming_turn < self.turn_count
        {
            self.user_authorized_new_op = None;
        }
        self.turn_count
    }

    /// Open a **new** Operation with a fresh UUID (no stream owner).
    ///
    /// Prefer [`Self::begin_new_operation_for_owner`] on stream paths so the
    /// owner is an explicit parameter — never a session-level shared hop.
    pub fn begin_new_operation(
        &mut self,
        tool_name: impl Into<String>,
        target: Option<String>,
        arguments: impl Into<String>,
        write_fingerprint: Option<String>,
    ) -> OperationId {
        self.begin_new_operation_for_owner(tool_name, target, arguments, write_fingerprint, None)
    }

    /// Open a **new** Operation tagged with the current stream's owner.
    ///
    /// Keeps write ledger + confirmed steps + prior Operation records.
    /// `owner` must come from the active stream token — do not read a
    /// shared session variable.
    pub fn begin_new_operation_for_owner(
        &mut self,
        tool_name: impl Into<String>,
        target: Option<String>,
        arguments: impl Into<String>,
        write_fingerprint: Option<String>,
        owner: Option<&str>,
    ) -> OperationId {
        let tool_name = tool_name.into();
        let arguments = arguments.into();
        let parsed_args =
            serde_json::from_str::<serde_json::Value>(&arguments).unwrap_or(serde_json::json!({}));
        let capability = Some(derive_tool_capability(&tool_name, &parsed_args));
        let (domain, action) = extract_operation_domain_action(&tool_name, &parsed_args);
        let now = Self::now_ms();
        let id = uuid::Uuid::new_v4().to_string();
        self.current_operation_id = id.clone();
        self.operations.push(OperationRecord {
            operation_id: id.clone(),
            origin_turn_id: self.turn_count,
            tool_name,
            domain,
            action,
            target,
            arguments,
            status: OperationStatus::Prepared,
            result: None,
            evidence: Vec::new(),
            write_fingerprint,
            replay_invalidated: false,
            capability,
            owner_id: owner.map(|o| o.to_string()),
            created_at_ms: now,
            updated_at_ms: now,
        });
        if !matches!(self.status, TaskStatus::Cancelled) {
            self.status = TaskStatus::Active;
        }
        id
    }

    /// Cancel Prepared (not-yet-executed) operations; keep executed facts.
    ///
    /// Session-wide (Cancel directives). Stream teardown must use
    /// [`Self::abandon_owned_operations_on_interrupt`] instead.
    pub fn cancel_prepared_operations(&mut self) {
        for op in &mut self.operations {
            if op.status == OperationStatus::Prepared {
                op.status = OperationStatus::Cancelled;
            }
        }
    }

    /// Owner-scoped cleanup when a stream/batch is interrupted mid-flight.
    ///
    /// Only Prepared/Running operations tagged with `owner` are touched.
    /// Sibling streams / newer turns keep their leases. Running → Unknown
    /// (honest terminal — effect may already have applied; do not auto-replay).
    pub fn abandon_owned_operations_on_interrupt(
        &mut self,
        owner: &str,
        reason: impl Into<String>,
    ) {
        let reason = reason.into();
        for op in &mut self.operations {
            if op.owner_id.as_deref() != Some(owner) {
                continue;
            }
            match op.status {
                OperationStatus::Prepared => {
                    op.status = OperationStatus::Cancelled;
                }
                OperationStatus::Running => {
                    let prior = op.evidence.clone();
                    op.status = OperationStatus::Unknown;
                    op.result = Some(StructuredResult {
                        success: false,
                        summary: format!("interrupted — outcome unknown ({reason})"),
                        body: reason.clone(),
                        details_ref: None,
                    });
                    op.evidence = prior;
                    if !op
                        .evidence
                        .iter()
                        .any(|e| e.contains("interrupted") || e.contains("OUTCOME UNKNOWN"))
                    {
                        op.evidence.push(format!("interrupted: {reason}"));
                    }
                }
                _ => {}
            }
        }
    }
}

/// RAII guard: when a stream consumer aborts / drops / times out without an
/// explicit interrupt signal, **this stream's** Running leases become Unknown
/// so a later `_new_operation` is not stuck on InProgress — without touching
/// sibling streams' leases.
///
/// Held inside `async_stream::stream!` so generator Drop (consumer.abort,
/// HTTP outer-timeout dropping the stream) triggers cleanup. `Drop` cannot
/// await `RwLock`, so cleanup is spawned when try_write contends.
pub struct StreamLeaseGuard {
    state: std::sync::Arc<tokio::sync::RwLock<crate::agent::types::AgentInternalState>>,
    owner_id: StreamOwnerId,
    reason: &'static str,
}

impl StreamLeaseGuard {
    pub fn new(
        state: std::sync::Arc<tokio::sync::RwLock<crate::agent::types::AgentInternalState>>,
        owner_id: StreamOwnerId,
        reason: &'static str,
    ) -> Self {
        Self {
            state,
            owner_id,
            reason,
        }
    }

    pub fn owner_id(&self) -> &str {
        &self.owner_id
    }
}

impl Drop for StreamLeaseGuard {
    fn drop(&mut self) {
        let state = self.state.clone();
        let owner = self.owner_id.clone();
        let reason = self.reason;
        // Prefer synchronous try_write so probes that abort then immediately
        // inspect task_state see Unknown without waiting on a spawned task.
        if let Ok(mut guard) = state.try_write() {
            guard
                .task_state
                .abandon_owned_operations_on_interrupt(&owner, reason);
            return;
        }
        // Contended: defer to a spawned task — but only when a Tokio runtime
        // exists. Dropping outside a runtime (shutdown teardown, sync test
        // harnesses holding the last Arc) would panic inside Drop and abort
        // the process; instead leave the op Running — the restore path
        // already sanitizes stale Running ops to Unknown on next load.
        match tokio::runtime::Handle::try_current() {
            Ok(handle) => {
                handle.spawn(async move {
                    let mut guard = state.write().await;
                    guard
                        .task_state
                        .abandon_owned_operations_on_interrupt(&owner, reason);
                });
            }
            Err(extracted) => {
                tracing::error!(
                    error = %extracted,
                    owner = %owner,
                    "StreamLeaseGuard dropped outside a Tokio runtime — deferring abandon \
                     to restore-time Running→Unknown sanitization"
                );
            }
        }
    }
}

// Re-open TaskState impl block for methods that follow abandon helper.
impl TaskState {
    /// Sanitize in-flight ops for durable storage / cold restore.
    ///
    /// - `Running` → `Unknown` (effect may already have applied; never auto-replay)
    /// - `Prepared` → `Cancelled` (no live executor after restart)
    /// - Strip `owner_id` leases (stream tokens die with the process)
    fn sanitize_ops_for_persist(ops: &mut [OperationRecord]) {
        for op in ops.iter_mut() {
            match op.status {
                OperationStatus::Running => {
                    let prior = op.evidence.clone();
                    op.status = OperationStatus::Unknown;
                    op.result = Some(StructuredResult {
                        success: false,
                        summary: "process restart — outcome unknown".into(),
                        body: "restored while Running; treated as Unknown".into(),
                        details_ref: None,
                    });
                    op.evidence = prior;
                    if !op.evidence.iter().any(|e| e.contains("process restart")) {
                        op.evidence
                            .push("process restart: Running → Unknown".into());
                    }
                }
                OperationStatus::Prepared => {
                    op.status = OperationStatus::Cancelled;
                }
                _ => {}
            }
            op.owner_id = None;
        }
    }

    /// Snapshot the minimal op ledger for persistence (no auth / leases).
    ///
    /// `version` is filled by [`crate::agent::types::AgentInternalState`] on
    /// durable commit (monotonic generation). Snapshots default to 0.
    pub fn snapshot_op_ledger(&self) -> PersistedOpLedger {
        let mut operations = self.operations.clone();
        Self::sanitize_ops_for_persist(&mut operations);
        PersistedOpLedger {
            version: 0,
            operations,
            write_ledger: self.write_ledger.clone(),
            current_operation_id: self.current_operation_id.clone(),
            turn_count: self.turn_count,
        }
    }

    /// After cold restore the in-process large-data cache is gone — drop
    /// stale `$cached:op:…` handles and mark details unavailable (no new
    /// cache system).
    fn sanitize_details_ref_after_restore(ops: &mut [OperationRecord]) {
        for op in ops.iter_mut() {
            let Some(result) = op.result.as_mut() else {
                continue;
            };
            let Some(details) = result.details_ref.as_deref() else {
                continue;
            };
            if !details.starts_with("$cached:op:") {
                continue;
            }
            result.details_ref = None;
            if !result.summary.contains("details unavailable") {
                result.summary = format!("{} (details unavailable after restore)", result.summary);
            }
            if !op
                .evidence
                .iter()
                .any(|e| e.contains("details unavailable after restore"))
            {
                op.evidence
                    .push("details unavailable after restore ($cached:op cleared)".into());
            }
        }
    }

    /// Restore a persisted op ledger after process restart / session reload.
    ///
    /// Re-sanitizes Running→Unknown / Prepared→Cancelled, strips leases,
    /// drops stale `$cached:op` details_ref handles, and **never** restores
    /// auth grants or pending confirm requests.
    pub fn restore_op_ledger(&mut self, ledger: PersistedOpLedger) {
        self.user_authorized_new_op = None;
        self.pending_confirm_requests.clear();
        self.confirm_lifecycle_notices.clear();

        let mut operations = ledger.operations;
        Self::sanitize_ops_for_persist(&mut operations);
        Self::sanitize_details_ref_after_restore(&mut operations);
        let mut write_ledger = ledger.write_ledger;
        Self::migrate_fingerprints_to_sorted(&mut operations, &mut write_ledger);
        self.operations = operations;
        self.write_ledger = write_ledger;
        self.current_operation_id = ledger.current_operation_id;
        self.turn_count = ledger.turn_count;
    }

    /// One-time upgrade seam for the sorted-fingerprint format.
    ///
    /// Fingerprints persisted before key-sorting (`stable_json_string`) were
    /// serialized in JSON insertion order, so a post-upgrade live lookup for
    /// the same logical call would MISS the persisted op — turning a durable
    /// Unknown/Failed into "no prior op" and re-executing it without the
    /// Unknown-inquire user gate. Recompute every op's fingerprint from its
    /// stored arguments through the canonicalizer, then rewrite ledger facts
    /// via the op-id → new-fingerprint map so `WriteFact`s stay aligned.
    /// Idempotent: already-sorted fingerprints recompute to themselves.
    fn migrate_fingerprints_to_sorted(
        operations: &mut [OperationRecord],
        write_ledger: &mut [WriteFact],
    ) {
        let mut remap: std::collections::HashMap<String, String> = std::collections::HashMap::new();
        for op in operations.iter_mut() {
            if op.write_fingerprint.as_deref().unwrap_or("").is_empty() {
                continue;
            }
            let Some(args) = serde_json::from_str::<serde_json::Value>(&op.arguments).ok() else {
                // Unparseable stored args: keep the old fingerprint rather
                // than dropping the record's replay protection entirely.
                continue;
            };
            let Some(new) =
                crate::agent::streaming::mutating_write_fingerprint(&op.tool_name, &args)
            else {
                continue;
            };
            if new != op.write_fingerprint.as_deref().unwrap_or("") {
                remap.insert(op.operation_id.clone(), new.clone());
                op.write_fingerprint = Some(new);
            }
        }
        if remap.is_empty() {
            return;
        }
        for fact in write_ledger.iter_mut() {
            if let Some(new) = remap.get(&fact.operation_id)
                && &fact.fingerprint != new
            {
                fact.fingerprint = new.clone();
            }
        }
    }

    /// Latest operation whose write fingerprint matches (if any).
    pub fn latest_op_for_fingerprint(&self, write_fingerprint: &str) -> Option<&OperationRecord> {
        self.operations
            .iter()
            .rev()
            .find(|op| op.write_fingerprint.as_deref() == Some(write_fingerprint))
    }

    pub fn operation(&self, operation_id: &str) -> Option<&OperationRecord> {
        self.operations
            .iter()
            .find(|op| op.operation_id == operation_id)
    }

    pub fn operation_mut(&mut self, operation_id: &str) -> Option<&mut OperationRecord> {
        self.operations
            .iter_mut()
            .find(|op| op.operation_id == operation_id)
    }

    /// Same-op resume: prefer a known structured result when the latest op
    /// for this fingerprint already terminated (incl. Unknown).
    pub fn prefer_known_result(&self, write_fingerprint: &str) -> Option<&StructuredResult> {
        let op = self.latest_op_for_fingerprint(write_fingerprint)?;
        if op.replay_invalidated {
            return None;
        }
        if op.status.blocks_auto_replay() {
            op.result.as_ref()
        } else {
            None
        }
    }

    /// True when a shell `OperationRecord` targets a `neomind` platform CLI command,
    /// checking both the stored command arguments and structured JSON fingerprint formats.
    fn is_neomind_shell_operation(op: &OperationRecord) -> bool {
        if let Ok(args_v) = serde_json::from_str::<serde_json::Value>(&op.arguments)
            && let Some(cmd) = args_v.get("command").and_then(|v| v.as_str())
        {
            let trimmed = cmd.trim();
            if trimmed == "neomind"
                || trimmed.starts_with("neomind ")
                || !crate::toolkit::shell::parse::parse_all_neomind_actions(trimmed).is_empty()
            {
                return true;
            }
        }
        if let Some(body) = op
            .write_fingerprint
            .as_deref()
            .and_then(|fp| fp.strip_prefix("shell|"))
        {
            let trimmed = body.trim();
            if trimmed == "neomind" || trimmed.starts_with("neomind ") {
                return true;
            }
            if let Ok(v) = serde_json::from_str::<serde_json::Value>(trimmed) {
                let first_argv = v
                    .pointer("/argv/0")
                    .or_else(|| v.get(0))
                    .and_then(|x| x.as_str());
                if first_argv
                    .is_some_and(|head| head.rsplit('/').next().unwrap_or(head) == "neomind")
                {
                    return true;
                }
            }
        }
        false
    }

    /// Mark failed workspace `shell` runs as replay-invalidated after a file edit/write so
    /// re-running scripts (e.g. `python3 test_*.py`) reflects the modified files
    /// rather than replaying a stale `PreferKnown` failure. Keeps `operations` append-only,
    /// succeeded operations intact, and `neomind` platform writes protected.
    pub fn invalidate_failed_shell_operations(&mut self) {
        for op in &mut self.operations {
            if op.status == OperationStatus::Failed
                && op.tool_name == "shell"
                && !Self::is_neomind_shell_operation(op)
            {
                op.replay_invalidated = true;
            }
        }
    }

    /// Mark all succeeded non-`neomind` workspace `shell` runs as replay-invalidated
    /// after any workspace file edit or host-mutating shell command so re-running
    /// scripts or dependency chains executes freshly instead of replaying stale stdout.
    pub fn invalidate_succeeded_workspace_shell_operations(&mut self) {
        for op in &mut self.operations {
            if op.status == OperationStatus::Succeeded
                && op.tool_name == "shell"
                && !Self::is_neomind_shell_operation(op)
            {
                op.replay_invalidated = true;
            }
        }
    }

    /// Decide how the tool path should treat a mutating write.
    pub fn dispatch_mutating_write(&self, write_fingerprint: &str) -> WriteDispatch {
        if matches!(self.status, TaskStatus::Cancelled) {
            return WriteDispatch::BlockedCancelled;
        }
        match self.latest_op_for_fingerprint(write_fingerprint) {
            None => {
                // No op yet — caller should begin_new_operation then Execute.
                // Without an id we cannot Execute; treat as blocked-succeeded
                // only if ledger has a fact on the current scope (legacy).
                if !self.current_operation_id.is_empty()
                    && self.write_ledger.iter().any(|w| {
                        w.operation_id == self.current_operation_id
                            && w.fingerprint == write_fingerprint
                    })
                {
                    WriteDispatch::BlockedSucceeded {
                        operation_id: self.current_operation_id.clone(),
                    }
                } else {
                    // Signal: need begin_new_operation. Use empty Execute id
                    // is wrong — return BlockedSucceeded with empty only as
                    // "caller must begin". Prefer a dedicated path in stream:
                    // if may_execute_write, begin then mark_running.
                    WriteDispatch::Execute {
                        operation_id: String::new(),
                    }
                }
            }
            Some(op) => match op.status {
                // Only Prepared may take the execution lease. Running means
                // another concurrent caller already holds it.
                OperationStatus::Prepared => WriteDispatch::Execute {
                    operation_id: op.operation_id.clone(),
                },
                OperationStatus::Running => WriteDispatch::InProgress {
                    operation_id: op.operation_id.clone(),
                },
                OperationStatus::Unknown => WriteDispatch::InquireStatus {
                    operation_id: op.operation_id.clone(),
                },
                OperationStatus::Succeeded => {
                    if op.replay_invalidated {
                        WriteDispatch::Execute {
                            operation_id: String::new(),
                        }
                    } else if let Some(result) = op.result.clone() {
                        WriteDispatch::PreferKnown {
                            operation_id: op.operation_id.clone(),
                            result,
                        }
                    } else {
                        WriteDispatch::BlockedSucceeded {
                            operation_id: op.operation_id.clone(),
                        }
                    }
                }
                OperationStatus::Cancelled => {
                    if let Some(result) = op.result.clone() {
                        WriteDispatch::PreferKnown {
                            operation_id: op.operation_id.clone(),
                            result,
                        }
                    } else {
                        WriteDispatch::BlockedSucceeded {
                            operation_id: op.operation_id.clone(),
                        }
                    }
                }
                OperationStatus::Failed => {
                    if op.replay_invalidated {
                        WriteDispatch::Execute {
                            operation_id: String::new(),
                        }
                    } else if let Some(result) = op.result.clone() {
                        WriteDispatch::PreferKnown {
                            operation_id: op.operation_id.clone(),
                            result,
                        }
                    } else {
                        WriteDispatch::BlockedSucceeded {
                            operation_id: op.operation_id.clone(),
                        }
                    }
                }
                OperationStatus::Rejected => {
                    // Never bypass a prior Unknown on the same fingerprint.
                    if let Some(prev_unknown) = self
                        .operations
                        .iter()
                        .rev()
                        .find(|o| {
                            o.write_fingerprint.as_deref() == Some(write_fingerprint)
                                && o.status != OperationStatus::Rejected
                        })
                        .filter(|o| o.status == OperationStatus::Unknown)
                    {
                        WriteDispatch::InquireStatus {
                            operation_id: prev_unknown.operation_id.clone(),
                        }
                    } else {
                        WriteDispatch::Execute {
                            operation_id: String::new(),
                        }
                    }
                }
            },
        }
    }

    /// Atomic Prepared → Running lease. Only the holder may run the tool.
    /// Returns `false` if missing, already Running, or terminal.
    pub fn try_acquire_execution_lease(&mut self, operation_id: &str) -> bool {
        let now = Self::now_ms();
        let Some(op) = self.operation_mut(operation_id) else {
            return false;
        };
        if op.status == OperationStatus::Prepared {
            op.status = OperationStatus::Running;
            op.updated_at_ms = now;
            true
        } else {
            false
        }
    }

    /// Mark Prepared → Running. Prefer [`Self::try_acquire_execution_lease`]
    /// for concurrent-safe dispatch (Running is not re-acquired).
    pub fn mark_operation_running(&mut self, operation_id: &str) -> bool {
        self.try_acquire_execution_lease(operation_id)
    }

    /// Record Succeeded + structured result; append write ledger when fingerprint set.
    pub fn complete_operation_succeeded(
        &mut self,
        operation_id: &str,
        result: StructuredResult,
        evidence: impl IntoIterator<Item = String>,
    ) {
        let now = Self::now_ms();
        let meta = {
            let Some(op) = self.operation_mut(operation_id) else {
                return;
            };
            if op.status.is_terminal() {
                return;
            }
            op.status = OperationStatus::Succeeded;
            op.result = Some(result);
            op.evidence.extend(evidence);
            op.updated_at_ms = now;
            (
                op.write_fingerprint.clone(),
                op.tool_name.clone(),
                op.domain.clone(),
                op.target.clone(),
                op.capability.as_ref().is_some_and(|c| c.read_only),
            )
        };
        let (fp, new_tool, new_domain, new_target, new_is_read_only) = meta;
        if let Some(fp) = fp.clone() {
            // Attribute the write fact to the COMPLETING operation, not the
            // shared current_operation_id pointer (concurrent sibling writes
            // in one batch would otherwise mis-file facts).
            self.record_successful_write(operation_id, fp);
        }
        // When a mutating operation succeeds, invalidate earlier *different*
        // succeeded operations on the same stateful target/domain so reverting
        // `A -> B -> A` or re-checking after a domain mutation executes freshly
        // instead of replaying stale `_operation_resume` results.
        let is_mutating_success = !new_is_read_only && fp.is_some();
        if is_mutating_success {
            let is_file_op = |t: &str| matches!(t, "file_write" | "file_edit");
            for prev in &mut self.operations {
                if prev.operation_id == operation_id
                    || prev.status != OperationStatus::Succeeded
                    || prev.write_fingerprint == fp
                {
                    continue;
                }
                let same_file = is_file_op(&prev.tool_name)
                    && is_file_op(&new_tool)
                    && prev.target.is_some()
                    && prev.target == new_target;
                let same_memory = prev.tool_name == "memory"
                    && new_tool == "memory"
                    && (prev.target == new_target || prev.target.is_none() || new_target.is_none());
                let same_shell_domain = prev.tool_name == "shell"
                    && new_tool == "shell"
                    && prev.domain.as_deref().is_some_and(|d| {
                        d != "shell" && !d.is_empty() && Some(d) == new_domain.as_deref()
                    });
                if same_file || same_memory || same_shell_domain {
                    prev.replay_invalidated = true;
                }
            }
        }
        self.clear_progress_loop_next_action();
    }

    pub(super) fn clear_progress_loop_next_action(&mut self) {
        if self
            .next_action
            .as_ref()
            .is_some_and(|n| n.source == "progress_loop")
        {
            self.next_action = None;
        }
    }

    pub fn complete_operation_failed(&mut self, operation_id: &str, result: StructuredResult) {
        let now = Self::now_ms();
        let Some(op) = self.operation_mut(operation_id) else {
            return;
        };
        if op.status.is_terminal() {
            return;
        }
        op.status = OperationStatus::Failed;
        op.updated_at_ms = now;
        op.result = Some(StructuredResult {
            success: false,
            summary: result.summary,
            body: result.body,
            details_ref: result.details_ref,
        });
        self.clear_progress_loop_next_action();
    }

    /// Pre-submission rejection (parse/validation/connect-refuse) — terminal
    /// for this attempt without recording a write fact or locking PreferKnown.
    pub fn complete_operation_rejected(&mut self, operation_id: &str, result: StructuredResult) {
        let now = Self::now_ms();
        let Some(op) = self.operation_mut(operation_id) else {
            return;
        };
        if op.status.is_terminal() {
            return;
        }
        op.status = OperationStatus::Rejected;
        op.updated_at_ms = now;
        op.result = Some(StructuredResult {
            success: false,
            summary: result.summary,
            body: result.body,
            details_ref: result.details_ref,
        });
        self.clear_progress_loop_next_action();
    }

    /// Timeout / indeterminate — not success; do not ledger a write fact.
    pub fn complete_operation_unknown(&mut self, operation_id: &str, result: StructuredResult) {
        let now = Self::now_ms();
        let Some(op) = self.operation_mut(operation_id) else {
            return;
        };
        if op.status.is_terminal() {
            return;
        }
        op.status = OperationStatus::Unknown;
        op.updated_at_ms = now;
        op.result = Some(StructuredResult {
            success: false,
            summary: result.summary,
            body: result.body,
            details_ref: result.details_ref,
        });
    }

    /// Reconcile a previously `Unknown` (or still `Running`/`Prepared`)
    /// operation when `neomind operation get <op_id>` confirms a terminal
    /// server outcome (`succeeded` or `failed`).
    ///
    /// Returns `true` if `TaskState` was updated (so callers can persist the
    /// ledger and refresh `llm_interface.set_new_operation_protocol_tools`).
    pub fn reconcile_operation_from_lookup(
        &mut self,
        operation_id: &str,
        remote_status: &str,
        result_summary: Option<&str>,
        error_summary: Option<&str>,
        extra_evidence: Vec<String>,
    ) -> bool {
        let normalized = remote_status.trim().to_ascii_lowercase();
        let target_status = match normalized.as_str() {
            "succeeded" => OperationStatus::Succeeded,
            "failed" => OperationStatus::Failed,
            _ => return false,
        };
        let now = Self::now_ms();
        let (changed, fp_to_record) = {
            let Some(op) = self.operation_mut(operation_id) else {
                return false;
            };
            if !matches!(
                op.status,
                OperationStatus::Unknown | OperationStatus::Running | OperationStatus::Prepared
            ) {
                return false;
            }
            let prev = op.status.as_api_str();
            op.status = target_status.clone();
            op.updated_at_ms = now;
            let summary = match target_status {
                OperationStatus::Succeeded => result_summary
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or("confirmed succeeded via operation get")
                    .to_string(),
                OperationStatus::Failed => error_summary
                    .or(result_summary)
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or("confirmed failed via operation get")
                    .to_string(),
                _ => unreachable!(),
            };
            op.result = Some(StructuredResult::with_body(
                target_status == OperationStatus::Succeeded,
                summary.clone(),
                summary,
                None,
            ));
            op.evidence.push(format!(
                "reconciled via operation get: {prev} -> {}",
                op.status.as_api_str()
            ));
            for ev in extra_evidence {
                if !ev.is_empty() && !op.evidence.contains(&ev) {
                    op.evidence.push(ev);
                }
            }
            let fp = if target_status == OperationStatus::Succeeded {
                op.write_fingerprint.clone()
            } else {
                None
            };
            (true, fp)
        };
        if !changed {
            return false;
        }
        if let Some(fp) = fp_to_record {
            self.record_successful_write(operation_id, fp);
        }
        self.clear_progress_loop_next_action();
        // Clear any pending Unknown-re-run confirm request bound to this op.
        let (keep, removed): (Vec<_>, Vec<_>) = self
            .pending_confirm_requests
            .drain(..)
            .partition(|c| c.prior_operation_id != operation_id);
        self.pending_confirm_requests = keep;
        for c in removed {
            self.confirm_lifecycle_notices
                .push(ConfirmLifecycleNotice::Removed {
                    request_id: c.request_id,
                    reason: ConfirmRemoveReason::Cancelled,
                });
        }
        true
    }

    /// Inspect a successful `shell` tool result for `neomind operation get <id>`
    /// and reconcile any matching `Unknown` operation in this [`TaskState`].
    pub fn reconcile_operation_lookup_tool_result(
        &mut self,
        tool_name: &str,
        arguments: &serde_json::Value,
        result_data: &serde_json::Value,
    ) -> bool {
        if crate::tools::resolve_tool_name(tool_name) != "shell" {
            return false;
        }
        let Some(cmd) = arguments.get("command").and_then(|v| v.as_str()) else {
            return false;
        };
        let argv = crate::toolkit::shell::tokenize_neomind_command(cmd.trim())
            .unwrap_or_else(|_| cmd.split_whitespace().map(str::to_string).collect());
        let argv = crate::toolkit::shell::strip_host_meta_from_argv(argv);
        let argv = neomind_cli_ops::json_arg::strip_global_cli_flags(&argv);
        if argv.first().map(String::as_str) != Some("neomind")
            || argv.get(1).map(String::as_str) != Some("operation")
            || argv.get(2).map(String::as_str) != Some("get")
        {
            return false;
        }
        let payload = extract_cli_stdout_json(result_data);
        let root = payload
            .as_ref()
            .and_then(|v| v.get("data"))
            .or(payload.as_ref())
            .unwrap_or(result_data);
        let Some(op_id) = root
            .get("operation_id")
            .and_then(|v| v.as_str())
            .or_else(|| argv.get(3).map(String::as_str))
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            return false;
        };
        let Some(status) = root.get("status").and_then(|v| v.as_str()) else {
            return false;
        };
        let result_summary = root.get("result_summary").and_then(|v| v.as_str());
        let error_summary = root.get("error_summary").and_then(|v| v.as_str());
        let evidence = root
            .get("evidence")
            .and_then(|v| v.as_array())
            .map(|arr| {
                arr.iter()
                    .filter_map(|v| v.as_str().map(str::to_string))
                    .collect()
            })
            .unwrap_or_default();
        self.reconcile_operation_from_lookup(op_id, status, result_summary, error_summary, evidence)
    }

    fn remove_running_operation(&mut self, operation_id: &str) -> bool {
        if operation_id.is_empty() {
            return false;
        }
        let Some(pos) = self.operations.iter().position(|op| {
            op.operation_id == operation_id && op.status == OperationStatus::Running
        }) else {
            return false;
        };
        self.operations.remove(pos);
        if self.current_operation_id == operation_id {
            self.current_operation_id = self
                .operations
                .last()
                .map(|op| op.operation_id.clone())
                .unwrap_or_default();
        }
        true
    }

    /// Release a still-`Running` background-handoff shell operation instead of
    /// finalizing it as `Succeeded` before the subprocess actually completes.
    ///
    /// Removing the uncommitted `Running` entry prevents both false
    /// `PreferKnown` locks (blocking retries when the background task later
    /// exits non-zero) and `StreamLeaseGuard` converting an intentionally
    /// detached background process into `OperationStatus::Unknown`.
    pub fn release_background_handoff_operation(&mut self, operation_id: &str) -> bool {
        self.remove_running_operation(operation_id)
    }

    /// Discard a failed/rejected fail-closed `Running` entry when post-execution
    /// inspection proves the shell call was a non-mutating read-only probe or a
    /// pre-execution clap/shell parse failure (e.g. `unrecognized subcommand`,
    /// missing subcommand usage dump, or `cd: too many arguments` before any
    /// trailing command ran). Prevents benign probes from leaving `goalStatus: incomplete`.
    pub fn discard_non_mutating_probe_operation(&mut self, operation_id: &str) -> bool {
        self.remove_running_operation(operation_id)
    }

    /// Whether a failed write may open a new Operation under its capability.
    pub fn write_failure_may_retry(&self, write_fingerprint: &str) -> bool {
        let Some(op) = self.latest_op_for_fingerprint(write_fingerprint) else {
            return true;
        };
        if op.status != OperationStatus::Failed {
            return false;
        }
        match op
            .capability
            .as_ref()
            .map(|c| &c.retry_policy)
            .unwrap_or(&RetryPolicy::Never)
        {
            RetryPolicy::AlwaysSafe => true,
            RetryPolicy::OnFailure { max_attempts } => {
                let fails = self
                    .operations
                    .iter()
                    .filter(|o| {
                        o.write_fingerprint.as_deref() == Some(write_fingerprint)
                            && o.status == OperationStatus::Failed
                            && !o.replay_invalidated
                    })
                    .count() as u32;
                fails < *max_attempts
            }
            RetryPolicy::Never => false,
        }
    }
}

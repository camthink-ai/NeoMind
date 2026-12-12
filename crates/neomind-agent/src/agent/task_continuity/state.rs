use super::evidence::evidence_id_suggests_physical;
use super::*;

impl TaskState {
    pub fn apply_directive(&mut self, directive: TaskDirective) -> ApplyOutcome {
        match directive {
            TaskDirective::SetGoal {
                goal,
                object,
                content,
            } => {
                self.goal = Some(goal);
                if let Some(o) = object {
                    // Keep caller form; verdicts compare via goal_objects_equivalent.
                    self.object = Some(o);
                }
                if content.is_some() {
                    self.content = content;
                }
                // New charter — drop prior method / route exclusions / evidence.
                self.method = None;
                self.excluded_routes.clear();
                self.goal_evidences.clear();
                self.next_action = None;
                // Target / goal change invalidates a pending Unknown re-run grant.
                self.clear_user_authorized_new_op();
                self.cancel_all_confirm_requests();
                self.status = TaskStatus::Active;
                ApplyOutcome::Applied
            }
            TaskDirective::Correct {
                goal,
                object,
                content,
                method,
                exclude_routes,
            } => {
                // Correction updates the charter; write ledger + executed
                // operation anti-replay stay. Cancel not-yet-executed ops.
                // Omitted fields keep prior facts (object / content / method).
                let prior_object = self.object.clone();
                self.goal = Some(goal);
                if let Some(o) = object {
                    self.object = Some(o);
                }
                if let Some(c) = content {
                    self.content = Some(c);
                }
                if let Some(m) = method {
                    self.method = Some(m);
                }
                for route in exclude_routes {
                    if !self.excluded_routes.contains(&route) {
                        self.excluded_routes.push(route);
                    }
                }
                // Target device change invalidates prior goal evidence
                // (compare canonical type+id, not display wrappers).
                let object_changed = match (&prior_object, &self.object) {
                    (Some(a), Some(b)) => !goal_objects_equivalent(a, b),
                    (None, Some(_)) | (Some(_), None) => true,
                    (None, None) => false,
                };
                if object_changed {
                    self.goal_evidences.clear();
                }
                self.next_action = None;
                self.cancel_prepared_operations();
                // Target change invalidates a pending Unknown re-run grant.
                self.clear_user_authorized_new_op();
                self.cancel_all_confirm_requests();
                if !matches!(self.status, TaskStatus::Cancelled) {
                    self.status = TaskStatus::Active;
                }
                ApplyOutcome::Applied
            }
            TaskDirective::Cancel => {
                self.status = TaskStatus::Cancelled;
                self.next_action = None;
                self.method = None;
                self.confirmed_steps.clear();
                self.excluded_routes.clear();
                self.goal_evidences.clear();
                self.cancel_prepared_operations();
                self.clear_user_authorized_new_op();
                self.cancel_all_confirm_requests();
                ApplyOutcome::Applied
            }
            TaskDirective::Continue => {
                if matches!(self.status, TaskStatus::Cancelled) {
                    return ApplyOutcome::Ignored {
                        reason: "cancelled",
                    };
                }
                if matches!(self.status, TaskStatus::Completed { .. }) {
                    return ApplyOutcome::Ignored {
                        reason: "already_completed",
                    };
                }
                // Resume same operation: keep ledger + confirmed steps.
                if self.goal.is_some() {
                    self.status = TaskStatus::Active;
                }
                ApplyOutcome::Applied
            }
            TaskDirective::AuthorizeNewOperation {
                prior_operation_id,
                write_fingerprint,
            } => {
                if matches!(self.status, TaskStatus::Cancelled) {
                    return ApplyOutcome::Ignored {
                        reason: "cancelled",
                    };
                }
                // One-shot op-scoped grant only — does not begin an Operation
                // or wipe gates. Model must still pass `_new_operation` via
                // schema. Requires op+fp from a consumed confirm request.
                if let Err(reason) = self.grant_user_authorized_new_op(
                    prior_operation_id.as_deref(),
                    write_fingerprint.as_deref(),
                ) {
                    return ApplyOutcome::Ignored { reason };
                }
                if !matches!(self.status, TaskStatus::Completed { .. }) {
                    self.status = TaskStatus::Active;
                }
                ApplyOutcome::Applied
            }
        }
    }

    /// Exit `TaskStatus::Cancelled` back to `TaskStatus::Idle` when the user
    /// sends a brand-new ordinary request (not `Continue` / `Cancel` /
    /// `Correct` / `AuthorizeNewOperation`).
    ///
    /// Clears the cancelled charter (`goal` / `object` / `content` /
    /// `next_action`) while preserving historical `operations` and
    /// `write_ledger` anti-replay facts so subsequent unrelated writes in the
    /// same session are not permanently blocked by `WriteDispatch::BlockedCancelled`.
    pub fn resume_from_cancelled_for_new_turn(&mut self) {
        match self.status {
            TaskStatus::Cancelled | TaskStatus::Completed { .. } => {
                self.status = TaskStatus::Idle;
                self.goal = None;
                self.object = None;
                self.content = None;
                self.next_action = None;
                self.method = None;
                self.excluded_routes.clear();
                self.confirmed_steps.clear();
                self.cancel_prepared_operations();
            }
            TaskStatus::Halted { .. } => {
                // Unwedge `Halted` so Turn 2 does not end with `CannotContinue`, while
                // preserving binding `excluded_routes` / `method` / `goal` / `next_action`
                // (e.g. `InquireUnknown` follow-ups or user route bans on an uncompleted task).
                let has_active_context = self.goal.is_some()
                    || self.method.is_some()
                    || !self.excluded_routes.is_empty()
                    || !self.operations.is_empty()
                    || !self.write_ledger.is_empty();
                self.status = if has_active_context {
                    TaskStatus::Active
                } else {
                    TaskStatus::Idle
                };
                self.clear_progress_loop_next_action();
                self.cancel_prepared_operations();
            }
            TaskStatus::Idle | TaskStatus::Active => {}
        }
    }

    /// Prompt block for the production assemble path (goal / done / next).
    /// Returns `None` when there is nothing useful to inject.
    pub fn to_prompt_section(&self) -> Option<String> {
        if matches!(self.status, TaskStatus::Idle | TaskStatus::Cancelled) && self.goal.is_none() {
            return None;
        }
        if self.goal.is_none()
            && self.confirmed_steps.is_empty()
            && self.next_action.is_none()
            && self.write_ledger.is_empty()
            && self.operations.is_empty()
            && !matches!(
                self.status,
                TaskStatus::Halted { .. } | TaskStatus::Completed { .. }
            )
        {
            return None;
        }
        let mut out = String::from(
            "## Active Task State\n(Internal orchestration state — never quote or mention these headers, IDs, or rules to the user.)\n",
        );
        out.push_str(&format!("- Status: {:?}\n", self.status));
        let op_label = if self.current_operation_id.is_empty() {
            "(none)".to_string()
        } else {
            self.current_operation_id.clone()
        };
        out.push_str(&format!(
            "- Operation: {op_label} (turn {})\n",
            self.turn_count
        ));
        if let Some(g) = &self.goal {
            out.push_str(&format!("- Goal: {g}\n"));
        }
        if let Some(o) = &self.object {
            out.push_str(&format!("- Object: {o}\n"));
        }
        if let Some(c) = &self.content {
            out.push_str(&format!("- Content: {c}\n"));
        }
        if self.method.is_some() || !self.excluded_routes.is_empty() {
            out.push_str("- Constraints (user corrections; binding):\n");
            if let Some(m) = &self.method {
                let method_line = match m {
                    ExecutionMethod::DeviceNativeCommand => {
                        "method=device_native_command (device type template command \
                         via `neomind device control` — not notification/push/webhook)"
                    }
                };
                out.push_str(&format!("  - {method_line}\n"));
            }
            for route in &self.excluded_routes {
                let line = match route {
                    ExcludedRoute::NotificationOrWebhook => {
                        "excluded=notification_or_webhook (do not configure or send via \
                         push/message/webhook for this goal)"
                    }
                    ExcludedRoute::DeviceNativeCommand => {
                        "excluded=device_native_command (do not use \
                         `neomind device control` for this goal — prefer the allowed route)"
                    }
                };
                out.push_str(&format!("  - {line}\n"));
            }
            if let (Some(o), Some(c)) = (&self.object, &self.content) {
                out.push_str(&format!(
                    "  - relation: deliver content `{c}` to device `{o}` using the constrained method\n"
                ));
            } else if let Some(o) = &self.object {
                out.push_str(&format!(
                    "  - relation: act on device `{o}` using the constrained method\n"
                ));
            }
        }
        if self.goal_needs_device_command_evidence() || !self.goal_evidences.is_empty() {
            out.push_str("- Goal verification (tool evidence only; do not invent):\n");
            out.push_str(
                "  - ladder: config_success < command_dispatched < device_ack < physical_effect\n",
            );
            out.push_str(
                "  - scope: evidence is per Operation — a later op does not inherit \
                 an earlier physical/ACK level\n",
            );
            match self.current_goal_evidence() {
                Some(ev) => {
                    out.push_str(&format!(
                        "  - proven (current op): level={:?} device={} command={} delivery={} op={}\n",
                        ev.level,
                        ev.device_id.as_deref().unwrap_or("-"),
                        ev.command.as_deref().unwrap_or("-"),
                        ev.delivery.as_deref().unwrap_or("-"),
                        ev.operation_id.as_deref().unwrap_or("-"),
                    ));
                    out.push_str(&format!("  - note (display-only): {}\n", ev.summary));
                }
                None => {
                    out.push_str(
                        "  - proven (current op): none — no target device command on this Operation\n",
                    );
                }
            }
            out.push_str(
                "  - claims: do NOT say sent/updated without command_dispatched to the \
                 goal device on the current Operation; queued/adapter_accepted/\
                 extension_accepted ≠ device ACK ≠ physical effect (screen refresh unproven)\n",
            );
            out.push_str(
                "  - completion: structured status is system-judged from evidence; \
                 your prose is display-only and cannot raise completion\n",
            );
            if self.goal_needs_device_command_evidence() {
                if self
                    .evaluate_goal_claim(GoalClaimKind::CommandSent)
                    .is_err()
                {
                    out.push_str(
                        "  - status: CommandSent NOT allowed yet (need device command to goal object on this op)\n",
                    );
                }
                if self
                    .evaluate_goal_claim(GoalClaimKind::PhysicalEffect)
                    .is_err()
                {
                    out.push_str(
                        "  - status: PhysicalEffect NOT allowed (need physical_effect_verified on this op)\n",
                    );
                }
            }
        }
        if !self.confirmed_steps.is_empty() {
            out.push_str("- Confirmed steps (tool evidence):\n");
            for step in self.confirmed_steps.iter().rev().take(8) {
                out.push_str(&format!("  - {}\n", step.summary));
            }
        }
        if let Some(next) = &self.next_action {
            out.push_str(&format!(
                "- Next: {} (source: {})\n",
                next.description, next.source
            ));
        }
        if !self.operations.is_empty() {
            out.push_str("- Recent operations (proven status; details_ref for large bodies):\n");
            for op in self.operations.iter().rev().take(5) {
                let tgt = op.target.as_deref().unwrap_or("-");
                let status = format!("{:?}", op.status).to_ascii_lowercase();
                let mut line = format!(
                    "  - {} [{status}] {} target={tgt}",
                    short_op_id(&op.operation_id),
                    op.tool_name
                );
                if let Some(cap) = &op.capability {
                    line.push_str(&format!(
                        " read_only={} idempotent={}",
                        cap.read_only, cap.idempotent
                    ));
                }
                if let Some(res) = &op.result {
                    line.push_str(&format!(" — {}", res.summary));
                    if let Some(r) = &res.details_ref {
                        line.push_str(&format!(" details_ref={r}"));
                    }
                }
                line.push('\n');
                out.push_str(&line);
            }
        }
        let gated_here = self
            .write_ledger
            .iter()
            .filter(|w| w.operation_id == self.current_operation_id)
            .count();
        if !self.write_ledger.is_empty() {
            out.push_str(&format!(
                "- Write ledger: {} facts ({} gated on current operation — Continue must not replay)\n",
                self.write_ledger.len(),
                gated_here
            ));
        }
        out.push_str(&format!(
            "- New execution protocol: set `{NEW_OPERATION_ARG}: true` on a mutating \
             tool (advertised in that tool's schema) to begin a fresh Operation after \
             a known terminal result. After Unknown, the model boolean alone is not \
             enough — ask the user to authorize a re-run first.\n"
        ));
        if let Some(grant) = &self.user_authorized_new_op {
            out.push_str(&format!(
                "- User authorized a new Operation (one-shot, op {} fingerprint-bound, \
                 turn {}); combine with `_new_operation: true` on the next matching \
                 mutating call.\n",
                short_op_id(&grant.prior_operation_id),
                grant.confirming_turn
            ));
        }
        Some(out)
    }

    /// Confirm a step only from a tool result fingerprint (not narration).
    pub fn confirm_step_from_tool(
        &mut self,
        tool: &str,
        call_fingerprint: &str,
        result_fingerprint: &str,
        summary: impl Into<String>,
    ) {
        if matches!(self.status, TaskStatus::Cancelled) {
            return;
        }
        let id = format!("{tool}:{result_fingerprint}");
        if self.confirmed_steps.iter().any(|s| s.id == id) {
            return;
        }
        self.confirmed_steps.push(ConfirmedStep {
            id,
            summary: summary.into(),
            evidence_fingerprint: result_fingerprint.to_string(),
            source: StepSource::ToolResult {
                tool: tool.to_string(),
                call_fingerprint: call_fingerprint.to_string(),
            },
        });
        if !matches!(self.status, TaskStatus::Completed { .. }) {
            self.status = TaskStatus::Active;
        }
    }

    /// Record a successful mutating write on the named operation.
    /// Facts are appended to the ledger and never wiped for re-authorization.
    ///
    /// Attribution is explicit: `operation_id` must be the operation that
    /// actually completed the write (complete_operation_succeeded passes its
    /// own id) — never the shared current_operation_id pointer, which a
    /// concurrent sibling write may have overwritten.
    pub fn record_successful_write(
        &mut self,
        operation_id: &str,
        write_fingerprint: impl Into<String>,
    ) {
        let fingerprint = write_fingerprint.into();
        if operation_id.is_empty() {
            return;
        }
        if self
            .write_ledger
            .iter()
            .any(|w| w.operation_id == operation_id && w.fingerprint == fingerprint)
        {
            return;
        }
        self.write_ledger.push(WriteFact {
            operation_id: operation_id.to_string(),
            fingerprint,
        });
    }

    /// Whether a write with this fingerprint may still be executed.
    ///
    /// Blocked when the task is cancelled, when the latest Operation for the
    /// fingerprint already terminated (Succeeded / Failed / Unknown /
    /// Cancelled — Unknown must inquire, never auto-replay), or when the
    /// current-scope write ledger already recorded the fingerprint.
    pub fn may_execute_write(&self, write_fingerprint: &str) -> bool {
        if matches!(self.status, TaskStatus::Cancelled) {
            return false;
        }
        for op in self
            .operations
            .iter()
            .rev()
            .filter(|op| op.write_fingerprint.as_deref() == Some(write_fingerprint))
        {
            match op.status {
                // Only Prepared may take the execution lease. Running means
                // another concurrent caller already holds it.
                OperationStatus::Prepared => return true,
                OperationStatus::Rejected => {
                    let prior_unknown = self
                        .operations
                        .iter()
                        .rev()
                        .find(|o| {
                            o.write_fingerprint.as_deref() == Some(write_fingerprint)
                                && o.status != OperationStatus::Rejected
                        })
                        .is_some_and(|o| o.status == OperationStatus::Unknown);
                    return !prior_unknown;
                }
                OperationStatus::Failed if op.replay_invalidated => continue,
                OperationStatus::Running
                | OperationStatus::Succeeded
                | OperationStatus::Failed
                | OperationStatus::Unknown
                | OperationStatus::Cancelled => return false,
            }
        }
        if self.current_operation_id.is_empty() {
            return true;
        }
        !self.write_ledger.iter().any(|w| {
            w.operation_id == self.current_operation_id && w.fingerprint == write_fingerprint
        })
    }

    /// Mark completed only with an evidence id (device ACK, metric, etc.).
    ///
    /// When the task requires a target device command, refuses completion
    /// until [`GoalEvidenceLevel::CommandDispatched`] (or stronger) is proven
    /// for that device. Physical-sounding evidence ids still cannot complete
    /// without [`GoalEvidenceLevel::PhysicalEffectVerified`].
    ///
    /// Returns `true` when Completed; `false` when refused (status unchanged).
    pub fn complete_with_evidence(&mut self, evidence_id: impl Into<String>) -> bool {
        if matches!(self.status, TaskStatus::Cancelled) {
            return false;
        }
        let id = evidence_id.into();
        if self
            .evaluate_goal_claim(GoalClaimKind::TaskComplete)
            .is_err()
        {
            return false;
        }
        if evidence_id_suggests_physical(&id)
            && self
                .evaluate_goal_claim(GoalClaimKind::PhysicalEffect)
                .is_err()
        {
            return false;
        }
        self.status = TaskStatus::Completed { evidence_id: id };
        self.next_action = None;
        true
    }

    /// Record a loop/budget halt — never counts as task success.
    pub fn halt(&mut self, reason: impl Into<String>) -> LoopHalt {
        let reason = reason.into();
        self.status = TaskStatus::Halted {
            reason: reason.clone(),
        };
        self.next_action = None;
        LoopHalt {
            reason: LoopHaltReason::NoProgressRepeat,
            detail: reason,
            counts_as_task_success: false,
        }
    }

    pub fn set_next_action(&mut self, description: impl Into<String>, source: impl Into<String>) {
        if matches!(
            self.status,
            TaskStatus::Cancelled | TaskStatus::Completed { .. } | TaskStatus::Halted { .. }
        ) {
            return;
        }
        self.next_action = Some(NextAction {
            description: description.into(),
            source: source.into(),
        });
    }

    /// Mutating tools that currently have a terminal write operation
    /// (`Succeeded` / `Failed` / `Unknown`) in the ledger and therefore may
    /// legitimately need explicit `_new_operation: true` schema exposure.
    ///
    /// Pre-submission `Rejected` operations are intentionally excluded because
    /// they never lock behind `PreferKnown` and do not require `_new_operation`.
    pub fn tools_needing_new_operation_protocol(&self) -> std::collections::HashSet<String> {
        let mut tools = std::collections::HashSet::new();
        for op in &self.operations {
            if op.write_fingerprint.is_none() {
                continue;
            }
            if matches!(
                op.status,
                OperationStatus::Succeeded | OperationStatus::Failed | OperationStatus::Unknown
            ) {
                let real = crate::tools::resolve_tool_name(&op.tool_name);
                if NEW_OPERATION_PROTOCOL_TOOLS.contains(&real.as_str()) {
                    tools.insert(real);
                }
            }
        }
        tools
    }
}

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
                // New charter — drop prior method.
                self.method = None;
                self.next_action = None;
                // Target / goal change invalidates a pending Unknown re-run grant.
                self.clear_user_authorized_new_op();
                self.cancel_all_confirm_requests();
                self.status = TaskStatus::Active;
                ApplyOutcome::Applied
            }
            TaskDirective::Cancel => {
                self.status = TaskStatus::Cancelled;
                self.next_action = None;
                self.method = None;
                self.confirmed_steps.clear();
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
    /// `AuthorizeNewOperation`).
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
                self.confirmed_steps.clear();
                self.cancel_prepared_operations();
            }
            TaskStatus::Halted { .. } => {
                let has_active_context = self.goal.is_some()
                    || self.method.is_some()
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
        if let Some(m) = &self.method {
            out.push_str("- Constraints:\n");
            let method_line = match m {
                ExecutionMethod::DeviceNativeCommand => {
                    "method=device_native_command (device type template command \
                     via `neomind device control` — not notification/push/webhook)"
                }
            };
            out.push_str(&format!("  - {method_line}\n"));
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
        matches!(
            self.dispatch_mutating_write(write_fingerprint),
            crate::agent::task_continuity::WriteDispatch::Execute { .. }
        )
    }

    /// Mark completed with an explicit evidence id (device ACK, metric, etc.).
    ///
    /// Returns `true` when Completed; `false` when cancelled/halted.
    pub fn complete_with_evidence(&mut self, evidence_id: impl Into<String>) -> bool {
        if matches!(
            self.status,
            TaskStatus::Cancelled | TaskStatus::Halted { .. }
        ) {
            return false;
        }
        self.status = TaskStatus::Completed {
            evidence_id: evidence_id.into(),
        };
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

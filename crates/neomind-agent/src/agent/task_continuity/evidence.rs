use super::*;

impl TaskState {
    /// If this mutating call violates bound exclusions, return a block reason.
    pub fn constraint_block_reason(
        &self,
        tool_name: &str,
        arguments: &serde_json::Value,
    ) -> Option<String> {
        if self.excluded_routes.is_empty() {
            return None;
        }
        let route = mutating_call_excluded_route(tool_name, arguments)?;
        if !self.excluded_routes.contains(&route) {
            return None;
        }
        match route {
            ExcludedRoute::NotificationOrWebhook => {
                let method_hint = match self.method {
                    Some(ExecutionMethod::DeviceNativeCommand) => {
                        " Use `neomind device control` for the goal device instead."
                    }
                    None => " Follow the Active Task State constraints.",
                };
                Some(format!(
                    "Write blocked: user correction excluded notification/webhook/push routes \
                     for this task.{method_hint}"
                ))
            }
            ExcludedRoute::DeviceNativeCommand => Some(
                "Write blocked: user correction excluded device-native command routes \
                 for this task. Use the preferred non-device path (e.g. webhook/push) instead."
                    .into(),
            ),
        }
    }

    /// Whether claims/completion must be backed by a target device command.
    ///
    /// True when the charter constrains delivery **or** structured
    /// `device_command` evidence was already observed (ordinary NL turns —
    /// no hand-seeded SetGoal required).
    pub fn goal_needs_device_command_evidence(&self) -> bool {
        if self
            .goal_evidences
            .iter()
            .any(|e| e.level >= GoalEvidenceLevel::CommandDispatched)
        {
            return true;
        }
        if self.goal.is_none() {
            return false;
        }
        matches!(self.method, Some(ExecutionMethod::DeviceNativeCommand))
            || self
                .excluded_routes
                .contains(&ExcludedRoute::NotificationOrWebhook)
            || self.object.is_some()
    }

    /// Evidence stored for a specific Operation (no cross-op fallback).
    pub fn goal_evidence_for(&self, operation_id: Option<&str>) -> Option<&GoalEvidence> {
        let op = operation_id.filter(|s| !s.is_empty())?;
        self.goal_evidences
            .iter()
            .find(|e| e.operation_id.as_deref() == Some(op))
    }

    /// Whether `ev` belongs to the goal's device-command Operation set.
    fn evidence_in_goal_device_command_set(&self, ev: &GoalEvidence) -> bool {
        if ev.level < GoalEvidenceLevel::CommandDispatched {
            return false;
        }
        match (&self.object, ev.device_id.as_deref()) {
            (Some(need), Some(got)) => goal_objects_equivalent(need, got),
            (Some(_), None) => false,
            (None, _) => true,
        }
    }

    /// Best evidence among the goal device-command Operation set (not
    /// last [`Self::current_operation_id`]).
    pub fn primary_goal_evidence(&self) -> Option<&GoalEvidence> {
        self.goal_evidences
            .iter()
            .enumerate()
            .filter(|(_, e)| self.evidence_in_goal_device_command_set(e))
            .max_by(|(ia, a), (ib, b)| {
                // Highest level wins; later entry preferred on ties.
                a.level.cmp(&b.level).then_with(|| ia.cmp(ib))
            })
            .map(|(_, e)| e)
    }

    /// Evidence for the current Operation only (prompt / per-op diagnostics).
    pub fn current_goal_evidence(&self) -> Option<&GoalEvidence> {
        let id = self.current_operation_id.as_str();
        if id.is_empty() {
            None
        } else {
            self.goal_evidence_for(Some(id))
        }
    }

    /// Whether `claim` is allowed for the **goal device-command Operation set**.
    ///
    /// Does **not** key off last [`Self::current_operation_id`] alone — a later
    /// config/queued op must not hide prior device-command evidence for the
    /// goal device. Per-op checks use [`Self::evaluate_goal_claim_for`].
    pub fn evaluate_goal_claim(&self, claim: GoalClaimKind) -> Result<(), String> {
        if !self.goal_needs_device_command_evidence() {
            return Ok(());
        }
        let set: Vec<&GoalEvidence> = self
            .goal_evidences
            .iter()
            .filter(|e| self.evidence_in_goal_device_command_set(e))
            .collect();
        if set.is_empty() {
            // Fall back: maybe only config evidence exists on current op.
            if self
                .goal_evidences
                .iter()
                .any(|e| e.level == GoalEvidenceLevel::ConfigSuccess)
            {
                return Err(
                    "config/push/webhook success is not a target device command — \
                     cannot claim sent or complete this goal"
                        .into(),
                );
            }
            return Err(
                "need command_dispatched (or stronger) to the goal device on a \
                 device-command Operation before claiming sent / completing"
                    .into(),
            );
        }
        let best = set
            .iter()
            .map(|e| e.level)
            .max()
            .unwrap_or(GoalEvidenceLevel::None);
        match claim {
            GoalClaimKind::CommandSent | GoalClaimKind::TaskComplete => {
                if best >= GoalEvidenceLevel::CommandDispatched {
                    Ok(())
                } else {
                    Err(
                        "need command_dispatched (or stronger) to the goal device on a \
                         device-command Operation before claiming sent / completing"
                            .into(),
                    )
                }
            }
            GoalClaimKind::PhysicalEffect => {
                if best >= GoalEvidenceLevel::PhysicalEffectVerified {
                    Ok(())
                } else {
                    Err(
                        "queued / adapter_accepted / device_ack ≠ physical effect — \
                         cannot claim screen refreshed or physical update for this goal"
                            .into(),
                    )
                }
            }
        }
    }

    /// Whether `claim` is allowed for evidence bound to `operation_id`.
    ///
    /// Does **not** fall back to another Operation's higher level. A prior
    /// physical-verified op never authorizes claims for a later queued-only op.
    pub fn evaluate_goal_claim_for(
        &self,
        claim: GoalClaimKind,
        operation_id: Option<&str>,
    ) -> Result<(), String> {
        if !self.goal_needs_device_command_evidence() {
            return Ok(());
        }
        let ev = self.goal_evidence_for(operation_id);
        let level = ev.map(|e| e.level).unwrap_or(GoalEvidenceLevel::None);
        let device_ok = match (&self.object, ev.and_then(|e| e.device_id.as_deref())) {
            (Some(need), Some(got)) => goal_objects_equivalent(need, got),
            (Some(_), None) => false,
            (None, _) => true,
        };
        // When an op id was requested, require the evidence entry to match it.
        if let Some(need_op) = operation_id.filter(|s| !s.is_empty()) {
            match ev.and_then(|e| e.operation_id.as_deref()) {
                Some(got) if got == need_op => {}
                Some(_) => {
                    return Err(format!(
                        "goal evidence operation_id mismatch (need {need_op})"
                    ));
                }
                None => {
                    // No evidence for this op — fall through to level checks
                    // (level is None → fail below).
                }
            }
        }
        match claim {
            GoalClaimKind::CommandSent | GoalClaimKind::TaskComplete => {
                if level >= GoalEvidenceLevel::CommandDispatched && device_ok {
                    Ok(())
                } else if level == GoalEvidenceLevel::ConfigSuccess {
                    Err(
                        "config/push/webhook success is not a target device command — \
                         cannot claim sent or complete this goal"
                            .into(),
                    )
                } else if !device_ok {
                    Err(format!(
                        "no command_dispatched evidence for goal device '{}' on this Operation",
                        self.object.as_deref().unwrap_or("?")
                    ))
                } else {
                    Err(
                        "need command_dispatched (or stronger) to the goal device on this \
                         Operation before claiming sent / completing"
                            .into(),
                    )
                }
            }
            GoalClaimKind::PhysicalEffect => {
                if level >= GoalEvidenceLevel::PhysicalEffectVerified && device_ok {
                    Ok(())
                } else {
                    Err(
                        "queued / adapter_accepted / device_ack ≠ physical effect — \
                         cannot claim screen refreshed or physical update for this Operation"
                            .into(),
                    )
                }
            }
        }
    }

    /// System-judged goal status for the final response (evidence only).
    ///
    /// Does **not** inspect assistant prose. Model NL may describe outcomes
    /// only within this structured limit. Status binds to the goal
    /// device-command Operation set (not last current_operation_id alone).
    pub fn system_goal_status(&self) -> SystemGoalStatus {
        match &self.status {
            TaskStatus::Cancelled => return SystemGoalStatus::Cancelled,
            TaskStatus::Halted { reason } => {
                return SystemGoalStatus::Halted {
                    reason: reason.clone(),
                };
            }
            TaskStatus::Completed { evidence_id } => {
                return SystemGoalStatus::Completed {
                    evidence_id: evidence_id.clone(),
                };
            }
            TaskStatus::Idle | TaskStatus::Active => {}
        }
        if !self.goal_needs_device_command_evidence() {
            return SystemGoalStatus::NotApplicable;
        }
        // Claims bind to the goal device-command set; display level may fall
        // back to best any evidence (e.g. ConfigSuccess-only Incomplete).
        let primary = self.primary_goal_evidence();
        let task_complete_ok = self
            .evaluate_goal_claim(GoalClaimKind::TaskComplete)
            .is_ok();
        let physical_ok = self
            .evaluate_goal_claim(GoalClaimKind::PhysicalEffect)
            .is_ok();
        if task_complete_ok {
            let ev = primary;
            SystemGoalStatus::CompleteEligible {
                level: ev.map(|e| e.level).unwrap_or(GoalEvidenceLevel::None),
                operation_id: ev.and_then(|e| e.operation_id.clone()),
                device_id: ev.and_then(|e| e.device_id.clone()),
                command: ev.and_then(|e| e.command.clone()),
                delivery: ev.and_then(|e| e.delivery.clone()),
                task_complete_ok,
                physical_ok,
            }
        } else {
            let display = primary.or_else(|| {
                self.goal_evidences
                    .iter()
                    .max_by(|a, b| a.level.cmp(&b.level))
            });
            let reason = self
                .evaluate_goal_claim(GoalClaimKind::TaskComplete)
                .err()
                .unwrap_or_else(|| "incomplete".into());
            SystemGoalStatus::Incomplete {
                reason,
                level: display.map(|e| e.level).unwrap_or(GoalEvidenceLevel::None),
                operation_id: display.and_then(|e| e.operation_id.clone()),
                task_complete_ok: false,
                physical_ok,
            }
        }
    }

    /// Whether structured TaskComplete is allowed for the goal Operation set.
    pub fn structured_completion_allowed(&self) -> bool {
        self.evaluate_goal_claim(GoalClaimKind::TaskComplete)
            .is_ok()
    }

    /// Aggregate per-target write receipts for a turn, keyed by `(target, operation_id)`.
    ///
    /// Preserves chronological order and joins each operation with its exact
    /// delivery tag (`adapter_accepted`, `queued`, `device_ack`,
    /// `physical_effect_verified`) or compact failure/unknown reason.
    ///
    /// Pre-submission `Rejected` attempts that are later superseded by a real
    /// terminal/in-flight outcome for the same business identity
    /// (`domain`/`action` + compatible target) are folded out of the summary
    /// so `SystemGoalStatus` does not report a false `partial_failure` after a
    /// successful lock-free retry (L3 Spark E4 finding).
    pub fn turn_write_receipts(&self, turn_id: u64) -> Vec<TargetReceipt> {
        let mut receipts: Vec<(TargetReceipt, Option<String>, Option<String>)> = Vec::new();
        let mut index_by_key: std::collections::HashMap<(String, String), usize> =
            std::collections::HashMap::new();

        for op in &self.operations {
            let is_write = op.write_fingerprint.is_some()
                || op.capability.as_ref().is_some_and(|c| !c.read_only);
            if !is_write {
                continue;
            }
            if turn_id > 0 && op.origin_turn_id != turn_id {
                continue;
            }

            let matching_ev = self
                .goal_evidences
                .iter()
                .rev()
                .find(|e| e.operation_id.as_deref() == Some(op.operation_id.as_str()));

            let target = op
                .target
                .clone()
                .or_else(|| matching_ev.and_then(|e| e.device_id.clone()))
                .or_else(|| {
                    serde_json::from_str::<serde_json::Value>(&op.arguments)
                        .ok()
                        .and_then(|v| extract_operation_target(&v))
                })
                .or_else(|| match (&op.domain, &op.action) {
                    (Some(d), Some(a)) => Some(format!("{d}:{a}")),
                    _ => None,
                })
                .unwrap_or_else(|| op.tool_name.clone());

            let delivery = matching_ev.and_then(|e| e.delivery.clone()).or_else(|| {
                op.result
                    .as_ref()
                    .and_then(|r| extract_delivery_tag_from_body(&r.body))
            });

            let detail = if matches!(
                op.status,
                OperationStatus::Failed | OperationStatus::Unknown | OperationStatus::Rejected
            ) {
                op.result.as_ref().and_then(extract_compact_failure_reason)
            } else {
                None
            };

            let receipt = TargetReceipt {
                target: target.clone(),
                operation_id: op.operation_id.clone(),
                status: op.status.clone(),
                delivery,
                detail,
            };
            let key = (target, op.operation_id.clone());
            if let Some(&idx) = index_by_key.get(&key) {
                receipts[idx] = (receipt, op.domain.clone(), op.action.clone());
            } else {
                index_by_key.insert(key, receipts.len());
                receipts.push((receipt, op.domain.clone(), op.action.clone()));
            }
        }
        collapse_superseded_rejected_receipts(receipts)
    }

    /// Format this turn's per-target write receipts as one compact line, e.g.
    /// `device_a: adapter_accepted; device_b: failed(offline)`.
    pub fn format_per_target_receipts_line(&self, turn_id: u64) -> Option<String> {
        let receipts = self.turn_write_receipts(turn_id);
        if receipts.is_empty() {
            return None;
        }
        Some(
            receipts
                .iter()
                .map(TargetReceipt::format_compact)
                .collect::<Vec<_>>()
                .join("; "),
        )
    }

    /// Build a compact structured `SystemGoalStatus` hard-fact block for final
    /// summary prompts whenever the current turn has failures, partial failures,
    /// unknown/indeterminate operations, or an incomplete/halted goal status (E4).
    ///
    /// Returns `None` on completely clean turns so normal replies incur zero
    /// extra prompt tokens.
    pub fn build_summary_goal_status_fact_block(
        &self,
        turn_id: u64,
        any_failed_tool_call: bool,
    ) -> Option<String> {
        let goal_status = self.system_goal_status();
        let receipts = self.turn_write_receipts(turn_id);

        let mut succeeded = 0usize;
        let mut failed = 0usize;
        let mut unknown = 0usize;
        let mut rejected = 0usize;
        let mut in_progress = 0usize;
        let mut cancelled = 0usize;
        for r in &receipts {
            match r.status {
                OperationStatus::Succeeded => succeeded += 1,
                OperationStatus::Failed => failed += 1,
                OperationStatus::Unknown => unknown += 1,
                OperationStatus::Rejected => rejected += 1,
                OperationStatus::Prepared | OperationStatus::Running => in_progress += 1,
                OperationStatus::Cancelled => cancelled += 1,
            }
        }

        let has_receipt_issues =
            failed > 0 || unknown > 0 || rejected > 0 || in_progress > 0 || cancelled > 0;
        let goal_is_incomplete = matches!(
            goal_status,
            SystemGoalStatus::Incomplete { .. }
                | SystemGoalStatus::Halted { .. }
                | SystemGoalStatus::Cancelled
        );

        if !has_receipt_issues && !goal_is_incomplete && (!any_failed_tool_call || succeeded > 0) {
            return None;
        }

        let overall_tag = match &goal_status {
            SystemGoalStatus::Halted { .. } => "halted",
            SystemGoalStatus::Cancelled => "cancelled",
            _ if succeeded > 0 && has_receipt_issues => "partial_failure",
            _ if unknown > 0 && failed == 0 => "unknown",
            _ if failed > 0 || rejected > 0 => "failed",
            _ if goal_is_incomplete => "incomplete",
            _ => "failed",
        };

        let mut out = String::from(
            "[SystemGoalStatus — Authoritative Execution Facts (DO NOT contradict)]\n",
        );
        out.push_str(&format!("- status: {overall_tag}\n"));
        if !receipts.is_empty() {
            let line = receipts
                .iter()
                .map(TargetReceipt::format_compact)
                .collect::<Vec<_>>()
                .join("; ");
            out.push_str(&format!("- receipts: {line}\n"));
        }
        match &goal_status {
            SystemGoalStatus::Incomplete {
                reason,
                level,
                physical_ok,
                ..
            } => {
                out.push_str(&format!(
                    "- goal_status: incomplete(level={level:?}, physical_ok={physical_ok}, reason={reason})\n"
                ));
            }
            SystemGoalStatus::CompleteEligible {
                level,
                delivery,
                physical_ok,
                ..
            } => {
                out.push_str(&format!(
                    "- goal_status: complete_eligible(level={level:?}, delivery={}, physical_ok={physical_ok})\n",
                    delivery.as_deref().unwrap_or("none")
                ));
            }
            SystemGoalStatus::Halted { reason } => {
                out.push_str(&format!("- goal_status: halted(reason={reason})\n"));
            }
            SystemGoalStatus::Cancelled => {
                out.push_str("- goal_status: cancelled\n");
            }
            SystemGoalStatus::Completed { evidence_id } => {
                out.push_str(&format!(
                    "- goal_status: completed(evidence_id={evidence_id})\n"
                ));
            }
            SystemGoalStatus::NotApplicable => {}
        }
        out.push_str(
            "- reporting_rule: Report EVERY target's actual outcome separately based strictly on `receipts` and tool results. \
             NEVER claim \"all succeeded\" or \"completed\" when any item is failed, rejected, unknown, or incomplete. \
             For unknown items, state that the outcome is unconfirmed (suggest checking with `neomind operation get <op_id>`). \
             For `adapter_accepted`/`queued`, state dispatched only (no device ACK or physical effect verified).",
        );
        Some(out)
    }

    /// Fold a successful tool result into per-operation goal evidence.
    ///
    /// Updates are monotonic **within the same Operation id only**. A new
    /// Operation starts at its own level and never inherits a prior op's
    /// physical/ACK evidence. Config-only routes never raise above
    /// [`GoalEvidenceLevel::ConfigSuccess`]. Wrong-device commands do not
    /// satisfy a constrained goal object.
    pub fn observe_tool_result_for_goal(
        &mut self,
        tool_name: &str,
        arguments: &serde_json::Value,
        result_data: &serde_json::Value,
        operation_id: Option<&str>,
    ) {
        if matches!(self.status, TaskStatus::Cancelled) {
            return;
        }
        let Some(mut obs) = classify_goal_evidence(tool_name, arguments, result_data) else {
            return;
        };
        // Explicit Operation id only — never fall back to current_operation_id.
        // Without an explicit id, do not raise write-op (CommandDispatched+)
        // evidence that would upgrade the active write lease.
        let explicit_op = operation_id
            .filter(|s| !s.is_empty())
            .map(|s| s.to_string());
        if obs.level >= GoalEvidenceLevel::CommandDispatched && explicit_op.is_none() {
            return;
        }
        if let Some(op) = explicit_op {
            obs.operation_id = Some(op);
        } else {
            obs.operation_id = None;
        }
        // Constrained target: ignore evidence for a different device (type+id).
        if let (Some(need), Some(got)) = (&self.object, &obs.device_id) {
            if !goal_objects_equivalent(need, got)
                && obs.level >= GoalEvidenceLevel::CommandDispatched
            {
                return;
            }
        }
        // Ordinary NL → executed device_command: bind a lightweight charter so
        // End.goalStatus is useful without hand-seeded SetGoal / TaskState.
        if obs.level >= GoalEvidenceLevel::CommandDispatched {
            if self.goal.is_none() {
                let cmd = obs.command.as_deref().unwrap_or("command");
                self.goal = Some(format!("device_command:{cmd}"));
            }
            if self.object.is_none() {
                if let Some(ref id) = obs.device_id {
                    self.object = Some(id.clone());
                }
            }
            if self.method.is_none()
                && !self
                    .excluded_routes
                    .contains(&ExcludedRoute::DeviceNativeCommand)
            {
                self.method = Some(ExecutionMethod::DeviceNativeCommand);
            }
            if matches!(self.status, TaskStatus::Idle) {
                self.status = TaskStatus::Active;
            }
        }
        // Per-operation slot — never reuse another op's higher level.
        let op_key = obs.operation_id.clone();
        if let Some(idx) = self
            .goal_evidences
            .iter()
            .position(|e| e.operation_id == op_key)
        {
            let cur = &self.goal_evidences[idx];
            let replace = obs.level > cur.level
                || (obs.level == cur.level && obs.device_id.is_some() && cur.device_id.is_none());
            if replace {
                self.goal_evidences[idx] = obs;
            }
        } else {
            self.goal_evidences.push(obs);
        }
    }
}

pub(super) fn evidence_id_suggests_physical(evidence_id: &str) -> bool {
    let lower = evidence_id.to_lowercase();
    lower.contains("physical")
        || lower.contains("refreshed")
        || lower.contains("screen")
        || lower.contains("rendered")
        || lower.contains("display")
}

/// Classify a tool result into goal-evidence (or None if irrelevant).
///
/// Delivery ladder levels come **only** from exact structured enum tags
/// (`adapter_accepted` / `extension_accepted` / `device_acknowledged` /
/// `physical_effect_verified`). Descriptive `delivery_note` / prose /
/// unknown enum strings never raise the level.
pub fn classify_goal_evidence(
    tool_name: &str,
    arguments: &serde_json::Value,
    result_data: &serde_json::Value,
) -> Option<GoalEvidence> {
    let real = crate::tools::resolve_tool_name(tool_name);
    let canonical = canonicalize_tool_arguments(tool_name, arguments);

    // Structured device_command success.
    if real == "device_command" {
        return evidence_from_device_command_result(&canonical, result_data);
    }

    let cmd = canonical
        .get("command")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_lowercase();

    // Notify/push/webhook mutations → config only.
    if mutating_call_excluded_route(tool_name, arguments)
        == Some(ExcludedRoute::NotificationOrWebhook)
        || (!cmd.is_empty() && is_notification_or_webhook_mutation(&cmd))
    {
        return Some(GoalEvidence {
            level: GoalEvidenceLevel::ConfigSuccess,
            device_id: extract_operation_target(&canonical),
            command: None,
            delivery: Some("config_or_notify".into()),
            operation_id: None,
            summary: "config/push/webhook path succeeded — not a device command".into(),
        });
    }

    // Shell device control: only structured JSON delivery (stdout or body).
    // Natural-language CLI prose never upgrades the evidence level.
    if real == "shell" && cmd.contains("neomind device control") {
        return evidence_from_device_control_shell(&cmd, result_data);
    }
    // Structured delivery payload without a device_command tool name
    // (e.g. nested CLI JSON) — still requires exact enum + bound ids.
    if result_data.get("delivery").is_some()
        && (result_data.get("sent").and_then(|v| v.as_bool()) == Some(true)
            || result_data.get("device_id").is_some())
    {
        return evidence_from_device_command_result(&canonical, result_data);
    }
    None
}

fn evidence_from_device_command_result(
    arguments: &serde_json::Value,
    result_data: &serde_json::Value,
) -> Option<GoalEvidence> {
    let device_id = result_data
        .get("device_id")
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .or_else(|| extract_operation_target(arguments));
    let command = result_data
        .get("command")
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .or_else(|| {
            arguments
                .get("command")
                .and_then(|v| v.as_str())
                .filter(|s| !s.is_empty())
                .map(str::to_string)
        });

    let exact = parse_exact_delivery(result_data.get("delivery"));
    // Display-only note — never consulted for level.
    let note = result_data
        .get("delivery_note")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim();

    let (level, delivery_tag) = match exact {
        ExactDelivery::PhysicalEffectVerified => (
            GoalEvidenceLevel::PhysicalEffectVerified,
            Some("physical_effect_verified".into()),
        ),
        ExactDelivery::DeviceAcknowledged => (
            GoalEvidenceLevel::DeviceAcknowledged,
            Some("device_acknowledged".into()),
        ),
        ExactDelivery::AdapterAccepted => (
            GoalEvidenceLevel::CommandDispatched,
            Some("adapter_accepted".into()),
        ),
        ExactDelivery::ExtensionAccepted => (
            GoalEvidenceLevel::CommandDispatched,
            Some("extension_accepted".into()),
        ),
        ExactDelivery::Unknown(tag) => {
            // Unknown enum stays at None for ladder purposes — do not
            // invent a higher level from the tag string or from notes.
            // If the payload clearly sent a command with bound ids, keep
            // a floor of CommandDispatched only when `sent: true` is set
            // AND device+command are bound; otherwise stay None.
            if result_data.get("sent").and_then(|v| v.as_bool()) == Some(true)
                && device_id.is_some()
                && command.is_some()
            {
                (GoalEvidenceLevel::CommandDispatched, Some(tag))
            } else {
                return None;
            }
        }
        ExactDelivery::Missing => {
            // No structured delivery: require sent+bound ids → dispatched only.
            if result_data.get("sent").and_then(|v| v.as_bool()) == Some(true)
                && device_id.is_some()
                && command.is_some()
            {
                (GoalEvidenceLevel::CommandDispatched, None)
            } else {
                return None;
            }
        }
    };

    // CommandDispatched+ always requires bound device + command.
    if level >= GoalEvidenceLevel::CommandDispatched && (device_id.is_none() || command.is_none()) {
        return None;
    }

    let summary = if note.is_empty() {
        match level {
            GoalEvidenceLevel::PhysicalEffectVerified => {
                "physical effect verified via structured delivery".into()
            }
            GoalEvidenceLevel::DeviceAcknowledged => {
                "device acknowledged receipt; physical effect unverified".into()
            }
            GoalEvidenceLevel::CommandDispatched => {
                "command dispatched (adapter/extension accept); device ACK and \
                 physical effect unverified"
                    .into()
            }
            GoalEvidenceLevel::ConfigSuccess => "config success only".into(),
            GoalEvidenceLevel::None => return None,
        }
    } else {
        // Preserve operator-facing note as display text only.
        note.to_string()
    };

    Some(GoalEvidence {
        level,
        device_id,
        command,
        delivery: delivery_tag,
        operation_id: None,
        summary,
    })
}

fn evidence_from_device_control_shell(
    cmd_lower: &str,
    result_data: &serde_json::Value,
) -> Option<GoalEvidence> {
    // Prefer structured JSON delivery fields on the tool result body.
    if result_data.get("delivery").is_some() || result_data.get("sent").is_some() {
        let mut args = serde_json::json!({});
        if let Some(id) = device_id_from_control_cmd(cmd_lower) {
            args["device"] = serde_json::json!(id);
        }
        if let Some(c) = command_from_control_cmd(cmd_lower) {
            args["command"] = serde_json::json!(c);
        }
        if let Some(ev) = evidence_from_device_command_result(&args, result_data) {
            return Some(ev);
        }
    }
    // CLI stdout must be parseable JSON with an exact delivery enum —
    // natural-language substrings ("physical effect verified", …) are ignored.
    if let Some(stdout) = result_data.get("stdout").and_then(|v| v.as_str()) {
        if let Ok(v) = serde_json::from_str::<serde_json::Value>(stdout) {
            let mut args = serde_json::json!({});
            if let Some(id) = device_id_from_control_cmd(cmd_lower) {
                args["device"] = serde_json::json!(id);
            }
            if let Some(c) = command_from_control_cmd(cmd_lower) {
                args["command"] = serde_json::json!(c);
            }
            if let Some(ev) = evidence_from_device_command_result(&args, &v) {
                return Some(ev);
            }
        }
    }
    // exit 0 with no structured delivery → at most dispatched, and only
    // when device+command can be bound from the CLI argv.
    if result_data.get("exit_code").and_then(|v| v.as_i64()) == Some(0) {
        let device_id = device_id_from_control_cmd(cmd_lower)?;
        let command = command_from_control_cmd(cmd_lower)?;
        return Some(GoalEvidence {
            level: GoalEvidenceLevel::CommandDispatched,
            device_id: Some(device_id),
            command: Some(command),
            delivery: None,
            operation_id: None,
            summary: "device control exited 0; physical effect unverified".into(),
        });
    }
    None
}

/// Exact CommandDelivery tags accepted for goal-evidence upgrades.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum ExactDelivery {
    AdapterAccepted,
    ExtensionAccepted,
    DeviceAcknowledged,
    PhysicalEffectVerified,
    /// Present but not one of the four known tags (kept lower / unknown).
    Unknown(String),
    Missing,
}

/// Parse only structured exact delivery enums.
///
/// Accepts:
/// - string: `"adapter_accepted"` / `"extension_accepted"` /
///   `"device_acknowledged"` / `"physical_effect_verified"`
/// - single-key object: `{"adapter_accepted": …}` (serde-tagged style)
///
/// Rejects / does not upgrade from:
/// - descriptive prose / delivery_note
/// - substring matches (`physical_effect_unverified`, `"…physical effect…"`)
/// - unknown enum tags (returned as [`ExactDelivery::Unknown`])
pub(super) fn parse_exact_delivery(raw: Option<&serde_json::Value>) -> ExactDelivery {
    let Some(v) = raw else {
        return ExactDelivery::Missing;
    };
    if let Some(s) = v.as_str() {
        return match s.trim() {
            "adapter_accepted" => ExactDelivery::AdapterAccepted,
            "extension_accepted" => ExactDelivery::ExtensionAccepted,
            "device_acknowledged" => ExactDelivery::DeviceAcknowledged,
            "physical_effect_verified" => ExactDelivery::PhysicalEffectVerified,
            "" => ExactDelivery::Missing,
            other => ExactDelivery::Unknown(other.to_string()),
        };
    }
    if let Some(obj) = v.as_object() {
        if obj.len() == 1 {
            let key = obj.keys().next().map(|s| s.as_str()).unwrap_or("");
            return match key {
                "adapter_accepted" => ExactDelivery::AdapterAccepted,
                "extension_accepted" => ExactDelivery::ExtensionAccepted,
                "device_acknowledged" => ExactDelivery::DeviceAcknowledged,
                "physical_effect_verified" => ExactDelivery::PhysicalEffectVerified,
                "" => ExactDelivery::Missing,
                other => ExactDelivery::Unknown(other.to_string()),
            };
        }
    }
    // Non-string / multi-key / number → treat as unknown, not Missing,
    // so callers don't invent a level from `sent` alone without a tag
    // when delivery was present but unparseable.
    ExactDelivery::Unknown(v.to_string())
}

fn device_id_from_control_cmd(cmd_lower: &str) -> Option<String> {
    // `neomind device control <id> <command> ...`
    let mut parts = cmd_lower.split_whitespace();
    while let Some(p) = parts.next() {
        if p == "control" {
            return parts.next().map(str::to_string);
        }
    }
    None
}

fn command_from_control_cmd(cmd_lower: &str) -> Option<String> {
    let mut parts = cmd_lower.split_whitespace();
    while let Some(p) = parts.next() {
        if p == "control" {
            let _id = parts.next()?;
            return parts.next().map(str::to_string);
        }
    }
    None
}

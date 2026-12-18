use super::*;

fn targets_compatible(a: Option<&str>, b: Option<&str>) -> bool {
    match (a, b) {
        (Some(x), Some(y)) => x == y,
        _ => true,
    }
}

fn is_file_mutation_tool(tool_name: &str) -> bool {
    matches!(tool_name, "file_write" | "file_edit")
}

fn file_targets_compatible(a: Option<&str>, b: Option<&str>) -> bool {
    match (a, b) {
        (Some(x), Some(y)) => {
            if x == y {
                return true;
            }
            let fa = std::path::Path::new(x).file_name().and_then(|s| s.to_str());
            let fb = std::path::Path::new(y).file_name().and_then(|s| s.to_str());
            matches!((fa, fb), (Some(a_name), Some(b_name)) if !a_name.is_empty() && a_name == b_name)
        }
        _ => true,
    }
}

fn is_recovered_by_later_success(op: &OperationRecord, later_ops: &[OperationRecord]) -> bool {
    later_ops.iter().any(|later| {
        if later.origin_turn_id != op.origin_turn_id || later.status != OperationStatus::Succeeded {
            return false;
        }
        let is_file_recovery = is_file_mutation_tool(&op.tool_name)
            && (later.tool_name == op.tool_name
                || (op.tool_name == "file_edit" && later.tool_name == "file_write"));
        if is_file_recovery {
            if !file_targets_compatible(op.target.as_deref(), later.target.as_deref()) {
                return false;
            }
        } else if later.tool_name != op.tool_name
            || !targets_compatible(op.target.as_deref(), later.target.as_deref())
        {
            return false;
        }
        match op.status {
            OperationStatus::Failed => {
                op.replay_invalidated
                    || is_file_recovery
                    || (op.domain == later.domain && op.action == later.action)
            }
            OperationStatus::Rejected => {
                is_file_recovery
                    || (op.domain == later.domain && op.action == later.action)
                    || (op.tool_name == "shell" && op.domain.as_deref() == Some("shell"))
            }
            _ => false,
        }
    })
}

impl TaskState {
    /// Domain-agnostic goal status derived from `self.status` and `self.operations`.
    pub fn system_goal_status(&self) -> SystemGoalStatus {
        match &self.status {
            TaskStatus::Cancelled => SystemGoalStatus::Cancelled,
            TaskStatus::Halted { reason } => SystemGoalStatus::Halted {
                reason: reason.clone(),
            },
            TaskStatus::Idle | TaskStatus::Active => {
                if let Some(op) = self.operations.iter().rev().find(|op| {
                    matches!(
                        op.status,
                        OperationStatus::Prepared | OperationStatus::Running
                    )
                }) {
                    return SystemGoalStatus::Incomplete {
                        reason: "operation_in_progress".to_string(),
                        operation_id: Some(op.operation_id.clone()),
                    };
                }

                let unresolved_unknown = self
                    .operations
                    .iter()
                    .rev()
                    .find(|op| {
                        op.origin_turn_id == self.turn_count
                            && op.status == OperationStatus::Unknown
                    })
                    .or_else(|| {
                        self.operation(&self.current_operation_id)
                            .filter(|op| op.status == OperationStatus::Unknown)
                    });
                if let Some(op) = unresolved_unknown {
                    return SystemGoalStatus::Incomplete {
                        reason: "operation_unknown".to_string(),
                        operation_id: Some(op.operation_id.clone()),
                    };
                }

                for (idx, op) in self.operations.iter().enumerate().rev() {
                    if op.origin_turn_id != self.turn_count {
                        continue;
                    }
                    if !matches!(
                        op.status,
                        OperationStatus::Failed | OperationStatus::Rejected
                    ) {
                        continue;
                    }
                    if is_recovered_by_later_success(op, &self.operations[idx + 1..]) {
                        continue;
                    }
                    let reason = match op.status {
                        OperationStatus::Failed => "operation_failed",
                        OperationStatus::Rejected => "operation_rejected",
                        _ => "incomplete",
                    };
                    return SystemGoalStatus::Incomplete {
                        reason: reason.to_string(),
                        operation_id: Some(op.operation_id.clone()),
                    };
                }

                SystemGoalStatus::NotApplicable
            }
        }
    }
}

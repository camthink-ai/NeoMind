use super::*;

impl TaskState {
    /// Domain-agnostic goal status derived from `self.status` and `self.operations`.
    pub fn system_goal_status(&self) -> SystemGoalStatus {
        match &self.status {
            TaskStatus::Cancelled => SystemGoalStatus::Cancelled,
            TaskStatus::Halted { reason } => SystemGoalStatus::Halted {
                reason: reason.clone(),
            },
            TaskStatus::Completed { evidence_id } => SystemGoalStatus::Completed {
                evidence_id: evidence_id.clone(),
            },
            TaskStatus::Idle | TaskStatus::Active => {
                let pending = self.operations.iter().rev().find(|op| {
                    matches!(
                        op.status,
                        OperationStatus::Unknown
                            | OperationStatus::Failed
                            | OperationStatus::Rejected
                            | OperationStatus::Prepared
                            | OperationStatus::Running
                    )
                });
                if let Some(op) = pending {
                    let reason = match op.status {
                        OperationStatus::Unknown => "operation_unknown",
                        OperationStatus::Failed => "operation_failed",
                        OperationStatus::Rejected => "operation_rejected",
                        OperationStatus::Prepared | OperationStatus::Running => {
                            "operation_in_progress"
                        }
                        _ => "incomplete",
                    };
                    SystemGoalStatus::Incomplete {
                        reason: reason.to_string(),
                        level: GoalEvidenceLevel::None,
                        operation_id: Some(op.operation_id.clone()),
                        task_complete_ok: false,
                        physical_ok: false,
                    }
                } else if self.status == TaskStatus::Active && self.goal.is_some() {
                    SystemGoalStatus::Incomplete {
                        reason: "active_goal_uncompleted".to_string(),
                        level: GoalEvidenceLevel::None,
                        operation_id: (!self.current_operation_id.is_empty())
                            .then(|| self.current_operation_id.clone()),
                        task_complete_ok: false,
                        physical_ok: false,
                    }
                } else {
                    SystemGoalStatus::NotApplicable
                }
            }
        }
    }
}

//! Pure CAS status transition helpers.

use crate::model::AgentStatus;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CasOutcome {
    Applied,
    Conflict { current: AgentStatus },
    Missing,
}

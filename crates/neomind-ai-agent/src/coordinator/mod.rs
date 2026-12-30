//! ExecutionCoordinator — sole admission point.

pub mod quota;
mod runtime_state;
pub mod scheduler;

pub use runtime_state::AgentRuntimeState;
pub use scheduler::AgentScheduler;

use std::sync::Arc;

use async_trait::async_trait;

use crate::error::{AgentError, Result};
use crate::model::{AgentStatus, CallerInput, RunResponse};
use crate::ports::ClockPort;
use crate::service::AgentApplicationService;
use crate::store::InMemoryAgentStore;

pub struct ExecutionCoordinator {
    pub service: Arc<AgentApplicationService>,
    pub state: AgentRuntimeState,
    pub store: InMemoryAgentStore,
    pub clock: Arc<dyn ClockPort>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SubmitSource {
    Schedule,
    Event,
    Manual,
    Rule,
    Extension,
}

impl SubmitSource {
    /// Wire value persisted on execution rows / exposed as `trigger_type`.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Schedule => "schedule",
            Self::Event => "event",
            Self::Manual => "manual",
            Self::Rule => "rule",
            Self::Extension => "extension",
        }
    }
}

/// Shared post-submit path used by the scheduler and host wrappers.
///
/// Host implements this so Cron/Interval ticks go through the same
/// `mirror_after_run` persistence as manual/event/rule submits.
#[async_trait]
pub trait AgentSubmitPort: Send + Sync {
    async fn submit(&self, agent_id: &str, source: SubmitSource) -> Result<RunResponse>;
}

#[async_trait]
impl AgentSubmitPort for ExecutionCoordinator {
    async fn submit(&self, agent_id: &str, source: SubmitSource) -> Result<RunResponse> {
        ExecutionCoordinator::submit(self, agent_id, source).await
    }
}

impl ExecutionCoordinator {
    pub fn new(
        service: Arc<AgentApplicationService>,
        store: InMemoryAgentStore,
        clock: Arc<dyn ClockPort>,
    ) -> Self {
        let state = store.runtime_state().clone();
        Self {
            service,
            state,
            store,
            clock,
        }
    }

    pub async fn submit(&self, agent_id: &str, source: SubmitSource) -> Result<RunResponse> {
        self.submit_with_options(agent_id, source, crate::service::RunOptions::default())
            .await
    }

    pub async fn submit_with_caller(
        &self,
        agent_id: &str,
        source: SubmitSource,
        caller: Option<CallerInput>,
    ) -> Result<RunResponse> {
        self.submit_with_options(
            agent_id,
            source,
            crate::service::RunOptions {
                caller,
                ..Default::default()
            },
        )
        .await
    }

    pub async fn submit_with_options(
        &self,
        agent_id: &str,
        source: SubmitSource,
        mut options: crate::service::RunOptions,
    ) -> Result<RunResponse> {
        let runtime = self.store.get_runtime(agent_id)?;
        if matches!(runtime.status, AgentStatus::Paused | AgentStatus::Stopped) {
            return Err(AgentError::NotRunnable(format!("{:?}", runtime.status)));
        }
        if !self.state.try_enter(agent_id) {
            return Err(AgentError::Busy);
        }
        let _guard = InflightGuard {
            state: &self.state,
            id: agent_id.to_string(),
        };

        // Daily limit (auto triggers only) — business day in config TZ.
        // Side-effect-free periodic Error recovery probes bypass the daily quota
        // so an agent that hit max_runs_per_day before entering Error can still
        // probe recovery cleanly instead of spinning every 60s.
        let mut runtime = self.store.get_runtime(agent_id)?;
        let spec = self.store.get_spec(agent_id)?;
        let tz = quota::quota_timezone(&spec.pacing, &spec.trigger);
        let now = self.clock.now_ms();
        quota::roll_quota_day(&mut runtime.stats, now, &tz);
        let is_periodic_recovery_probe = matches!(source, SubmitSource::Schedule)
            && matches!(
                spec.trigger,
                crate::model::TriggerSpec::Interval { .. } | crate::model::TriggerSpec::Cron { .. }
            )
            && runtime.status == AgentStatus::Error;
        if let Some(max) = spec.pacing.max_runs_per_day
            && runtime.stats.runs_today >= max as u64
            && !matches!(source, SubmitSource::Manual)
            && !is_periodic_recovery_probe
        {
            let day = runtime
                .stats
                .quota_day
                .clone()
                .unwrap_or_else(|| "unknown".into());
            runtime.stats.skipped_daily_limit += 1;
            runtime.updated_at = now;
            self.store.set_runtime(runtime)?;
            return Err(AgentError::Other(format!(
                "daily limit ({max}/day, day={day}, tz={tz})"
            )));
        }
        // Persist rolled quota_day even when under the limit so restart sees it.
        runtime.updated_at = now;
        let status = runtime.status;
        let next_probe_at = runtime.next_probe_at;
        self.store.set_runtime(runtime)?;

        // Error probe backoff applies only to periodic `Schedule` probes; Rule,
        // Extension, Event, and Manual runs remain full executions.
        if matches!(source, SubmitSource::Schedule)
            && status == AgentStatus::Error
            && let Some(next) = next_probe_at
            && self.clock.now_ms() < next
        {
            return Err(AgentError::Other("probe backoff".into()));
        }

        // Scheduled timer submits never carry ask text, while Manual, Event
        // (`SameReport` anchor metadata), and Rule (`TriggerAgent` context) may.
        if matches!(source, SubmitSource::Schedule) {
            options.caller = None;
        }
        self.service
            .invoke_with_options(agent_id, source, options)
            .await
    }
}

struct InflightGuard<'a> {
    state: &'a AgentRuntimeState,
    id: String,
}

impl Drop for InflightGuard<'_> {
    fn drop(&mut self) {
        self.state.leave(&self.id);
    }
}

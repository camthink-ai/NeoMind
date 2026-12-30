//! Pure Cron / Interval ticker — only submits when due.

use std::collections::{HashMap, HashSet};
use std::str::FromStr;
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Arc, Mutex};

use chrono::{TimeZone, Utc};
use cron::Schedule;
use tokio::time::{Duration, interval};
use tokio_util::sync::CancellationToken;

use super::{AgentSubmitPort, SubmitSource};
use crate::model::{AgentStatus, TriggerSpec};
use crate::ports::ClockPort;
use crate::store::InMemoryAgentStore;

/// Maximum deterministic startup stagger (ms) for overdue Interval agents on
/// process restart, preventing a thundering herd against the LLM concurrency
/// pool while keeping direct `tick_once()` unit tests deterministic.
const STARTUP_STAGGER_MAX_MS: i64 = 5_000;

/// 1s tick loop that submits Active Cron/Interval agents via the shared submit port.
pub struct AgentScheduler {
    submit: Arc<dyn AgentSubmitPort>,
    store: InMemoryAgentStore,
    clock: Arc<dyn ClockPort>,
    /// Last fire timestamp (ms) per `{agent_id}:{config_version}` — used for
    /// Interval spacing and Cron window.
    last_fired: Mutex<HashMap<String, i64>>,
    /// Timestamp (ms) when `start()` began ticking (0 for direct `tick_once()` calls).
    started_at_ms: AtomicI64,
    cancel: CancellationToken,
}

impl AgentScheduler {
    pub fn new(
        submit: Arc<dyn AgentSubmitPort>,
        store: InMemoryAgentStore,
        clock: Arc<dyn ClockPort>,
    ) -> Self {
        Self {
            submit,
            store,
            clock,
            last_fired: Mutex::new(HashMap::new()),
            started_at_ms: AtomicI64::new(0),
            cancel: CancellationToken::new(),
        }
    }

    /// Spawn the 1s tick loop. Idempotent cancel via [`Self::stop`].
    pub fn start(self: Arc<Self>) {
        self.started_at_ms
            .store(self.clock.now_ms(), Ordering::Relaxed);
        let cancel = self.cancel.clone();
        tokio::spawn(async move {
            tracing::info!("clean-slate agent scheduler started (1s tick)");
            let mut ticker = interval(Duration::from_secs(1));
            ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            ticker.tick().await; // first tick completes immediately
            loop {
                tokio::select! {
                    _ = cancel.cancelled() => {
                        tracing::info!("clean-slate agent scheduler stopped");
                        break;
                    }
                    _ = ticker.tick() => {
                        self.tick_once().await;
                    }
                }
            }
        });
    }

    pub fn stop(&self) {
        self.cancel.cancel();
    }

    /// Run one due-check pass (also used by persistence regression tests).
    pub async fn tick_once(&self) {
        let now = self.clock.now_ms();
        let specs = self.store.list_specs();

        // Prune stale `last_fired` entries for deleted agents or superseded
        // `config_version`s so memory stays bounded over long uptimes.
        {
            let live_keys: HashSet<String> = specs
                .iter()
                .map(|s| format!("{}:{}", s.id, s.config_version))
                .collect();
            let mut g = self.last_fired.lock().expect("last_fired");
            if !g.is_empty() {
                g.retain(|k, _| live_keys.contains(k));
            }
        }

        for spec in specs {
            let Ok(runtime) = self.store.get_runtime(&spec.id) else {
                continue;
            };
            let is_periodic = matches!(
                spec.trigger,
                TriggerSpec::Interval { .. } | TriggerSpec::Cron { .. }
            );
            let is_recovery_probe = is_periodic
                && matches!(runtime.status, AgentStatus::Error)
                && runtime.next_probe_at.is_some_and(|t| now >= t);
            if !matches!(runtime.status, AgentStatus::Active) && !is_recovery_probe {
                continue;
            }
            let fire_key = format!("{}:{}", spec.id, spec.config_version);
            let probe_key = format!("probe:{fire_key}");
            let due = if is_recovery_probe {
                // Track probe cadence under a separate key so recovering Error -> Active
                // never suppresses the real scheduled Cron/Interval cycle.
                let last_probe = self
                    .last_fired
                    .lock()
                    .expect("last_fired")
                    .get(&probe_key)
                    .copied()
                    .unwrap_or(0);
                now.saturating_sub(last_probe) >= 60_000
            } else {
                match &spec.trigger {
                    TriggerSpec::Interval { every_secs } => {
                        self.interval_due(&spec.id, &fire_key, *every_secs, now, &runtime)
                    }
                    TriggerSpec::Cron { expr, timezone } => {
                        self.cron_due(&fire_key, expr, timezone, now, &runtime)
                    }
                    TriggerSpec::Event { .. } | TriggerSpec::Manual => false,
                }
            };
            if !due {
                continue;
            }
            {
                let mut g = self.last_fired.lock().expect("last_fired");
                g.insert(
                    if is_recovery_probe {
                        probe_key
                    } else {
                        fire_key
                    },
                    now,
                );
            }
            let id = spec.id.clone();
            let submit = self.submit.clone();
            // Await persistence on the shared submit path (host mirrors v2).
            // Spawn so one slow run does not block the tick loop for others.
            tokio::spawn(async move {
                if let Err(e) = submit.submit(&id, SubmitSource::Schedule).await {
                    tracing::debug!(
                        agent_id = %id,
                        error = %e,
                        "clean-slate schedule submit skipped/failed"
                    );
                }
            });
        }
    }

    fn interval_due(
        &self,
        agent_id: &str,
        fire_key: &str,
        every_secs: u64,
        now: i64,
        runtime: &crate::model::AgentRuntimeRecord,
    ) -> bool {
        if every_secs == 0 {
            return false;
        }
        let period_ms = (every_secs as i64).saturating_mul(1000);
        let in_mem_last = self
            .last_fired
            .lock()
            .expect("last_fired")
            .get(fire_key)
            .copied();

        // On cold start (`start()` set `started_at_ms` and this agent has not
        // fired in this process yet), spread overdue Interval agents across
        // `[0, min(STARTUP_STAGGER_MAX_MS, period_ms))` deterministically by
        // agent_id so dozens of overdue agents do not storm the LLM backend on
        // the exact first tick. Guard `now >= started_at` so a backward NTP
        // wall-clock step never freezes un-fired agents.
        if in_mem_last.is_none() {
            let started_at = self.started_at_ms.load(Ordering::Relaxed);
            if started_at > 0 && now >= started_at {
                let stagger_ms = startup_stagger_ms(agent_id).min(period_ms);
                if now - started_at < stagger_ms {
                    return false;
                }
            }
        }

        let last = in_mem_last.or(runtime.stats.last_execution_at).unwrap_or(0);
        now.saturating_sub(last) >= period_ms
    }

    fn cron_due(
        &self,
        fire_key: &str,
        expr: &str,
        timezone: &str,
        now_ms: i64,
        runtime: &crate::model::AgentRuntimeRecord,
    ) -> bool {
        /// Bounded restart catch-up window (5 minutes): if the process restarted
        /// across a scheduled cron boundary for an already-running agent, fire once
        /// instead of silently dropping the slot, without replaying stale old runs.
        const CRON_RESTART_CATCHUP_WINDOW_MS: i64 = 300_000;

        let normalized = neomind_core::cron::normalize(expr);
        let Ok(schedule) = Schedule::from_str(&normalized) else {
            tracing::warn!(fire_key, expr, "invalid cron expression");
            return false;
        };
        let in_mem_last = self
            .last_fired
            .lock()
            .expect("last_fired")
            .get(fire_key)
            .copied();
        let last = match in_mem_last {
            Some(ts) => ts,
            None => match runtime.stats.last_execution_at {
                Some(persisted) if persisted <= now_ms => {
                    persisted.max(now_ms.saturating_sub(CRON_RESTART_CATCHUP_WINDOW_MS))
                }
                _ => now_ms.saturating_sub(1000),
            },
        };

        let Some(from) = Utc.timestamp_millis_opt(last).single() else {
            return false;
        };
        let Some(until) = Utc.timestamp_millis_opt(now_ms).single() else {
            return false;
        };

        // Prefer the agent timezone when parseable; fall back to UTC.
        if let Ok(tz) = timezone.parse::<chrono_tz::Tz>() {
            let from_tz = from.with_timezone(&tz);
            if let Some(next) = schedule.after(&from_tz).take(1).next() {
                let next_utc = next.with_timezone(&Utc);
                return next_utc <= until;
            }
            return false;
        }

        if let Some(next) = schedule.after(&from).take(1).next() {
            return next <= until;
        }
        false
    }
}

/// Deterministic `0..STARTUP_STAGGER_MAX_MS` startup offset derived from `agent_id`.
fn startup_stagger_ms(agent_id: &str) -> i64 {
    let mut hash: u64 = 14695981039346656037;
    for b in agent_id.as_bytes() {
        hash ^= *b as u64;
        hash = hash.wrapping_mul(1099511628211);
    }
    (hash % (STARTUP_STAGGER_MAX_MS as u64)) as i64
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{AgentRuntimeRecord, AgentStats, AgentStatus};
    use crate::ports::FixedClock;

    struct NoopSubmit;
    #[async_trait::async_trait]
    impl AgentSubmitPort for NoopSubmit {
        async fn submit(
            &self,
            _agent_id: &str,
            _source: SubmitSource,
        ) -> crate::error::Result<crate::model::RunResponse> {
            unreachable!()
        }
    }

    #[test]
    fn startup_stagger_is_deterministic_and_bounded() {
        let a1 = startup_stagger_ms("agent-alpha");
        let a2 = startup_stagger_ms("agent-alpha");
        assert_eq!(a1, a2);
        assert!((0..STARTUP_STAGGER_MAX_MS).contains(&a1));
    }

    #[test]
    fn cron_due_recovers_missed_slot_within_restart_catchup_window() {
        let store = InMemoryAgentStore::new();
        // 2026-06-01 09:00:10 UTC (10 seconds after 09:00:00 cron boundary).
        let now_ms = chrono::DateTime::parse_from_rfc3339("2026-06-01T09:00:10Z")
            .unwrap()
            .timestamp_millis();
        let prev_hour_ms = chrono::DateTime::parse_from_rfc3339("2026-06-01T08:00:00Z")
            .unwrap()
            .timestamp_millis();
        let scheduler = AgentScheduler::new(
            Arc::new(NoopSubmit),
            store,
            Arc::new(FixedClock::new(now_ms)),
        );

        // Agent that ran previously at 08:00 catches up on the 09:00 slot after restart.
        let mut rt_ran = AgentRuntimeRecord {
            agent_id: "agt_cron".into(),
            status: AgentStatus::Active,
            stats: AgentStats {
                last_execution_at: Some(prev_hour_ms),
                ..Default::default()
            },
            error_message: None,
            next_probe_at: None,
            updated_at: prev_hour_ms,
        };
        assert!(scheduler.cron_due("agt_cron:1", "0 9 * * *", "UTC", now_ms, &rt_ran));

        // Brand-new agent (no prior execution) must NOT fire retroactively 10s past the slot.
        rt_ran.stats.last_execution_at = None;
        assert!(!scheduler.cron_due("agt_cron:1", "0 9 * * *", "UTC", now_ms, &rt_ran));

        // Slot missed 10 minutes ago (outside 5-minute catch-up window) must NOT replay.
        let late_ms = chrono::DateTime::parse_from_rfc3339("2026-06-01T09:10:00Z")
            .unwrap()
            .timestamp_millis();
        rt_ran.stats.last_execution_at = Some(prev_hour_ms);
        assert!(!scheduler.cron_due("agt_cron:1", "0 9 * * *", "UTC", late_ms, &rt_ran));
    }
}

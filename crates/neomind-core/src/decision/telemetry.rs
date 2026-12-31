//! In-memory telemetry accumulator for System One (`/v1/systemone`) decisions.
//!
//! Tracks per-pillar call counts, applied/skipped/error counts, cumulative latency,
//! action breakdown, and a bounded ring buffer of recent trace entries so live
//! operators can verify that System One is firing cleanly via `GET /api/stats/systemone`.

use std::collections::{BTreeMap, VecDeque};
use std::sync::{Mutex, OnceLock};

use serde::Serialize;

const MAX_RECENT_TRACES: usize = 64;
const MAX_LATENCY_WINDOW: usize = 256;
const MAX_ACTION_KEYS_PER_PILLAR: usize = 64;

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct DecisionTraceEntry {
    pub timestamp_ms: i64,
    pub pillar: String,
    pub model: String,
    pub action: String,
    pub applied: bool,
    pub latency_ms: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub confidence: Option<f32>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct DecisionPillarStats {
    pub calls: u64,
    pub applied: u64,
    pub skipped: u64,
    pub errors: u64,
    pub total_latency_ms: u64,
    pub avg_latency_ms: f64,
    pub p50_latency_ms: u64,
    pub p95_latency_ms: u64,
    pub action_counts: BTreeMap<String, u64>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct DecisionTelemetrySnapshot {
    pub total_calls: u64,
    pub total_applied: u64,
    pub total_skipped: u64,
    pub total_errors: u64,
    pub avg_latency_ms: f64,
    pub by_pillar: BTreeMap<String, DecisionPillarStats>,
    pub recent: Vec<DecisionTraceEntry>,
}

#[derive(Default)]
struct PillarAccum {
    calls: u64,
    applied: u64,
    skipped: u64,
    errors: u64,
    total_latency_ms: u64,
    recent_latencies: VecDeque<u64>,
    action_counts: BTreeMap<String, u64>,
}

impl PillarAccum {
    fn push_latency(&mut self, latency_ms: u64) {
        if self.recent_latencies.len() >= MAX_LATENCY_WINDOW {
            self.recent_latencies.pop_front();
        }
        self.recent_latencies.push_back(latency_ms);
    }

    fn record_action(&mut self, key: String) {
        if self.action_counts.contains_key(&key)
            || self.action_counts.len() < MAX_ACTION_KEYS_PER_PILLAR
        {
            *self.action_counts.entry(key).or_insert(0) += 1;
        } else {
            *self.action_counts.entry("other".to_string()).or_insert(0) += 1;
        }
    }

    fn percentiles(&self) -> (u64, u64) {
        if self.recent_latencies.is_empty() {
            return (0, 0);
        }
        let mut sorted: Vec<u64> = self.recent_latencies.iter().copied().collect();
        sorted.sort_unstable();
        let len = sorted.len();
        let idx50 = ((len * 50).div_ceil(100)).saturating_sub(1).min(len - 1);
        let idx95 = ((len * 95).div_ceil(100)).saturating_sub(1).min(len - 1);
        (sorted[idx50], sorted[idx95])
    }
}

#[derive(Default)]
struct TelemetryState {
    by_pillar: BTreeMap<String, PillarAccum>,
    recent: VecDeque<DecisionTraceEntry>,
}

static TELEMETRY: OnceLock<Mutex<TelemetryState>> = OnceLock::new();

fn telemetry() -> &'static Mutex<TelemetryState> {
    TELEMETRY.get_or_init(|| Mutex::new(TelemetryState::default()))
}

fn now_ms() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

fn push_recent(state: &mut TelemetryState, entry: DecisionTraceEntry) {
    if state.recent.len() >= MAX_RECENT_TRACES {
        state.recent.pop_front();
    }
    state.recent.push_back(entry);
}

/// Record a completed System One decision invocation.
pub fn record_decision(
    pillar: &str,
    model: &str,
    action: &str,
    applied: bool,
    latency_ms: u64,
    confidence: Option<f32>,
) {
    let clean_model = if model.trim().is_empty() {
        String::new()
    } else {
        super::sanitize_decision_model_name(model, None)
    };
    let clean_conf = confidence.filter(|c| c.is_finite());
    let mut state = telemetry().lock().unwrap_or_else(|e| e.into_inner());
    let acc = state.by_pillar.entry(pillar.to_string()).or_default();
    acc.calls += 1;
    if applied {
        acc.applied += 1;
    }
    acc.total_latency_ms = acc.total_latency_ms.saturating_add(latency_ms);
    acc.push_latency(latency_ms);
    acc.record_action(action.to_string());
    push_recent(
        &mut state,
        DecisionTraceEntry {
            timestamp_ms: now_ms(),
            pillar: pillar.to_string(),
            model: clean_model,
            action: action.to_string(),
            applied,
            latency_ms,
            confidence: clean_conf,
        },
    );
}

/// Record a skipped System One decision (mode off, unsupported model, fast-path, etc.).
pub fn record_decision_skip(pillar: &str, reason: &str) {
    // On zero-model deployments where no decision gateway is registered, do not
    // continuously inflate skip telemetry on every turn/event.
    if matches!(reason, "no_runtime" | "structured_no_runtime")
        && !super::gateway::has_registered_gateway()
    {
        return;
    }
    let mut state = telemetry().lock().unwrap_or_else(|e| e.into_inner());
    let acc = state.by_pillar.entry(pillar.to_string()).or_default();
    acc.skipped += 1;
    acc.record_action(format!("skip:{reason}"));
}

/// Record a System One decision error/timeout/parse failure (fail-open).
pub fn record_decision_error(pillar: &str, reason: &str, latency_ms: u64) {
    let mut state = telemetry().lock().unwrap_or_else(|e| e.into_inner());
    let acc = state.by_pillar.entry(pillar.to_string()).or_default();
    acc.calls += 1;
    acc.errors += 1;
    acc.total_latency_ms = acc.total_latency_ms.saturating_add(latency_ms);
    acc.push_latency(latency_ms);
    acc.record_action(format!("error:{reason}"));
    push_recent(
        &mut state,
        DecisionTraceEntry {
            timestamp_ms: now_ms(),
            pillar: pillar.to_string(),
            model: String::new(),
            action: format!("error:{reason}"),
            applied: false,
            latency_ms,
            confidence: None,
        },
    );
}

/// Record a System One error unless it is an intentional gateway bypass
/// (`gateway_load_shed_p2`, `circuit_breaker_open`, or `global_disabled`),
/// which [`DecisionGateway`](super::DecisionGateway) already accounts under `skipped`.
pub fn record_decision_error_unless_bypass(
    pillar: &str,
    err: &super::DecisionError,
    reason: &str,
    latency_ms: u64,
) {
    if err.is_gateway_bypass() {
        return;
    }
    record_decision_error(pillar, reason, latency_ms);
}

/// Return a point-in-time snapshot of all System One decision telemetry.
pub fn snapshot_decision_telemetry() -> DecisionTelemetrySnapshot {
    let state = telemetry().lock().unwrap_or_else(|e| e.into_inner());
    let mut total_calls = 0u64;
    let mut total_applied = 0u64;
    let mut total_skipped = 0u64;
    let mut total_errors = 0u64;
    let mut total_latency_ms = 0u64;
    let mut by_pillar = BTreeMap::new();

    for (pillar, acc) in &state.by_pillar {
        total_calls += acc.calls;
        total_applied += acc.applied;
        total_skipped += acc.skipped;
        total_errors += acc.errors;
        total_latency_ms = total_latency_ms.saturating_add(acc.total_latency_ms);
        let avg_latency_ms = if acc.calls > 0 {
            (acc.total_latency_ms as f64) / (acc.calls as f64)
        } else {
            0.0
        };
        let (p50_latency_ms, p95_latency_ms) = acc.percentiles();
        by_pillar.insert(
            pillar.clone(),
            DecisionPillarStats {
                calls: acc.calls,
                applied: acc.applied,
                skipped: acc.skipped,
                errors: acc.errors,
                total_latency_ms: acc.total_latency_ms,
                avg_latency_ms,
                p50_latency_ms,
                p95_latency_ms,
                action_counts: acc.action_counts.clone(),
            },
        );
    }

    let avg_latency_ms = if total_calls > 0 {
        (total_latency_ms as f64) / (total_calls as f64)
    } else {
        0.0
    };

    DecisionTelemetrySnapshot {
        total_calls,
        total_applied,
        total_skipped,
        total_errors,
        avg_latency_ms,
        by_pillar,
        recent: state.recent.iter().cloned().collect(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn records_and_snapshots_deltas_across_calls_skips_and_errors() {
        let pillar = "unit_test_telemetry_delta";
        let before = snapshot_decision_telemetry();
        let bp = before.by_pillar.get(pillar).cloned().unwrap_or_default();

        record_decision(pillar, "d1-2b", "suppress", true, 40, Some(0.92));
        record_decision(pillar, "d1-2b", "pass", false, 20, Some(0.61));
        record_decision_skip(pillar, "mode_off");
        record_decision_error(pillar, "timeout", 50);

        let after = snapshot_decision_telemetry();
        let ap = after.by_pillar.get(pillar).expect("pillar stats present");

        assert_eq!(ap.calls - bp.calls, 3);
        assert_eq!(ap.applied - bp.applied, 1);
        assert_eq!(ap.skipped - bp.skipped, 1);
        assert_eq!(ap.errors - bp.errors, 1);
        assert_eq!(ap.total_latency_ms - bp.total_latency_ms, 110);
        assert_eq!(ap.action_counts.get("suppress").copied().unwrap_or(0), 1);
        assert_eq!(
            ap.action_counts.get("skip:mode_off").copied().unwrap_or(0),
            1
        );
        assert_eq!(
            ap.action_counts.get("error:timeout").copied().unwrap_or(0),
            1
        );
        assert!(after.recent.len() <= MAX_RECENT_TRACES);
        assert!(after.recent.iter().any(|e| e.pillar == pillar));
    }
}
